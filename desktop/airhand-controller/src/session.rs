//! 进程内多会话控制端管理器：直接驱动 `airhand_link::controller::ControllerService`，
//! 支持多台被控端并发连接，每个会话独立拥有解码线程、`FrameSlot` 与 `AvSyncClock`。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use airhand_link::controller::{
    Command, ConnectOptions, ControllerService, Frontend, SessionEvent, SessionInfo, SessionUi,
    UiClosed,
};
use airhand_link::net::{LinkConfig, MemoryTrust, Trust};
use airhand_link::secure::Identity;
use airhand_link::{Problem, ServerState};
use airhand_proto::media::{self, AudioHeader, Kind, VideoHeader};
use airhand_proto::session::{Annotation, InputEvent, QualitySettings, SystemAction};
use airhand_proto::signal::ResumeToken;
use airhand_proto::terminal::TermSize;
use tokio::runtime::Handle;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use crate::audio::{AudioPlayer, AvSyncClock};
use crate::video::{DecoderPipeline, FrameSlot, VideoCodec};

/// 结构化的连接失败原因（供 UI 精准弹出配对码输入框或公钥变更确认框）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectFailure {
    PairingRequired,
    HostKeyChanged,
    HostOffline,
    Other(String),
}

impl From<&Problem> for ConnectFailure {
    fn from(p: &Problem) -> Self {
        match p {
            Problem::PairingRequired => ConnectFailure::PairingRequired,
            Problem::HostKeyChanged => ConnectFailure::HostKeyChanged,
            Problem::HostOffline => ConnectFailure::HostOffline,
            other => ConnectFailure::Other(format!("{other:?}")),
        }
    }
}

/// 发送给 UI 层（Iced `Subscription`）的控制端事件。
#[derive(Debug, Clone)]
pub enum ControllerEvent {
    ServerState(ServerState),
    HostOnline(u32),
    Connected {
        info: SessionInfo,
        frame_slot: Arc<FrameSlot>,
        avsync: Arc<AvSyncClock>,
    },
    ConnectFailed {
        code: String,
        failure: ConnectFailure,
    },
    SessionEvent {
        sid: u32,
        event: SessionEvent,
    },
    /// 新解码帧已写入对应会话的 `FrameSlot`，通知 UI 按需重绘。
    VideoFrame {
        sid: u32,
        stream: u8,
        width: u32,
        height: u32,
        generation: u64,
        decoder: &'static str,
        codec: &'static str,
        rx_bytes_delta: u64,
    },
    CursorUpdated {
        sid: u32,
        visible: bool,
        in_frame: bool,
    },
    Disconnected {
        sid: u32,
    },
}

struct VideoJob {
    header: VideoHeader,
    payload: Vec<u8>,
}

/// 单个会话的媒体分发器：实现 `SessionUi`，把视频/音频/光标包分发至独立原生管线。
pub struct MediaSessionUi {
    sid: Arc<AtomicU32>,
    video_tx: Mutex<Option<std::sync::mpsc::SyncSender<VideoJob>>>,
    video_dropped: Arc<AtomicBool>,
    first_video_logged: AtomicBool,
    audio_tx: Mutex<Option<std::sync::mpsc::SyncSender<(AudioHeader, Vec<u8>)>>>,
    rx_bytes: Arc<AtomicU64>,
    events: mpsc::UnboundedSender<ControllerEvent>,
    ack_fn: Arc<dyn Fn(u32, u8, u32) + Send + Sync>,
    closed: AtomicBool,
}

impl MediaSessionUi {
    pub fn spawn(
        sid: Arc<AtomicU32>,
        frame_slot: Arc<FrameSlot>,
        avsync: Arc<AvSyncClock>,
        events: mpsc::UnboundedSender<ControllerEvent>,
        prefer_hardware: bool,
        ack_fn: Arc<dyn Fn(u32, u8, u32) + Send + Sync>,
        keyframe_fn: Arc<dyn Fn(u32, u8) + Send + Sync>,
    ) -> Arc<Self> {
        let (video_tx, video_rx) = std::sync::mpsc::sync_channel::<VideoJob>(4);
        let (audio_tx, audio_rx) = std::sync::mpsc::sync_channel::<(AudioHeader, Vec<u8>)>(32);
        let video_dropped = Arc::new(AtomicBool::new(false));
        let rx_bytes = Arc::new(AtomicU64::new(0));

        {
            let sid = sid.clone();
            let frame_slot = frame_slot.clone();
            let avsync = avsync.clone();
            let events = events.clone();
            let video_dropped = video_dropped.clone();
            let rx_bytes = rx_bytes.clone();
            let _ = std::thread::Builder::new()
                .name("airhand-vdec".into())
                .spawn(move || {
                    // 按 stream 隔离解码管线，避免多屏/多流并发时参考帧互相污染
                    let mut pipelines: HashMap<u8, DecoderPipeline> = HashMap::new();
                    while let Ok(job) = video_rx.recv() {
                        let Ok(codec) = VideoCodec::try_from(job.header.codec) else {
                            continue;
                        };
                        let codec_name = match codec {
                            VideoCodec::H264 => "H.264",
                            VideoCodec::Hevc => "H.265",
                            VideoCodec::Av1 => "AV1",
                        };
                        let stream_id = job.header.stream;
                        let pipeline = pipelines
                            .entry(stream_id)
                            .or_insert_with(|| DecoderPipeline::new(prefer_hardware));
                        let current_sid = sid.load(Ordering::Acquire);

                        // 上游因背压丢过帧且本帧非关键帧：重置解码状态并请求关键帧避免花屏
                        if video_dropped.swap(false, Ordering::AcqRel) && !job.header.key {
                            pipeline.reset();
                            if current_sid != 0 {
                                keyframe_fn(current_sid, stream_id);
                            }
                            continue;
                        }

                        let outcome = pipeline.push(
                            codec,
                            job.header.width as u32,
                            job.header.height as u32,
                            &job.payload,
                            job.header.seq,
                            stream_id,
                            job.header.capture_us,
                            job.header.key,
                        );
                        if outcome.request_keyframe && current_sid != 0 {
                            keyframe_fn(current_sid, stream_id);
                        }
                        let decoder_name = pipeline.decoder_name().unwrap_or("unknown");
                        for frame in outcome.frames {
                            let (w, h) = frame.dimensions();
                            let stream = frame.stream;
                            avsync.record_video(frame.pts_us);
                            let generation = frame_slot.store(frame);
                            let delta = rx_bytes.swap(0, Ordering::AcqRel);
                            let _ = events.send(ControllerEvent::VideoFrame {
                                sid: current_sid,
                                stream,
                                width: w,
                                height: h,
                                generation,
                                decoder: decoder_name,
                                codec: codec_name,
                                rx_bytes_delta: delta,
                            });
                        }
                    }
                });
        }

        {
            let avsync = avsync.clone();
            let _ = std::thread::Builder::new()
                .name("airhand-adec".into())
                .spawn(move || {
                    let mut player = match AudioPlayer::new(avsync) {
                        Ok(p) => p,
                        Err(e) => {
                            warn!("failed to initialize audio player: {e}");
                            return;
                        }
                    };
                    while let Ok((header, payload)) = audio_rx.recv() {
                        player.push_packet(header, &payload);
                    }
                });
        }

        Arc::new(Self {
            sid,
            video_tx: Mutex::new(Some(video_tx)),
            video_dropped,
            first_video_logged: AtomicBool::new(false),
            audio_tx: Mutex::new(Some(audio_tx)),
            rx_bytes,
            events,
            ack_fn,
            closed: AtomicBool::new(false),
        })
    }

    /// 立即关闭媒体通道，确保后台解码线程与音频流即时退出释放资源。
    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
        if let Ok(mut g) = self.video_tx.lock() {
            g.take();
        }
        if let Ok(mut g) = self.audio_tx.lock() {
            g.take();
        }
    }
}

impl SessionUi for MediaSessionUi {
    fn packet(&self, packet: Vec<u8>) -> Result<(), UiClosed> {
        if self.closed.load(Ordering::Acquire) {
            return Err(UiClosed);
        }
        self.rx_bytes.fetch_add(packet.len() as u64, Ordering::Relaxed);
        let Some(kind) = Kind::of(&packet) else {
            return Ok(());
        };
        let Some(payload) = media::payload(&packet) else {
            return Ok(());
        };

        match kind {
            Kind::Video => {
                if let Some(header) = VideoHeader::decode(&packet) {
                    if !self.first_video_logged.swap(true, Ordering::AcqRel) {
                        info!(
                            stream = header.stream,
                            seq = header.seq,
                            key = header.key,
                            codec = ?header.codec,
                            width = header.width,
                            height = header.height,
                            bytes = payload.len(),
                            "received first video packet from host"
                        );
                    }
                    let stream = header.stream;
                    let seq = header.seq;
                    let job = VideoJob {
                        header,
                        payload: payload.to_vec(),
                    };
                    let send_res = self
                        .video_tx
                        .lock()
                        .ok()
                        .and_then(|g| g.as_ref().map(|tx| tx.try_send(job)));
                    match send_res {
                        Some(Ok(())) => {
                            let sid = self.sid.load(Ordering::Acquire);
                            if sid != 0 {
                                (self.ack_fn)(sid, stream, seq);
                            }
                        }
                        Some(Err(e)) => {
                            self.video_dropped.store(true, Ordering::Release);
                            debug!("video decode channel saturated; dropping frame: {e}");
                        }
                        None => return Err(UiClosed),
                    }
                }
            }
            Kind::Audio => {
                if let Some(header) = AudioHeader::decode(&packet) {
                    if let Ok(g) = self.audio_tx.lock() {
                        if let Some(tx) = g.as_ref() {
                            let _ = tx.try_send((header, payload.to_vec()));
                        }
                    }
                }
            }
            Kind::Cursor => {
                if packet.len() < 2 {
                    return Ok(());
                }
                let flags = packet[1];
                let visible = (flags & 1) != 0;
                let in_frame = (flags & 8) != 0;
                let sid = self.sid.load(Ordering::Acquire);
                let _ = self.events.send(ControllerEvent::CursorUpdated {
                    sid,
                    visible,
                    in_frame,
                });
            }
        }
        Ok(())
    }

    fn event(&self, event: SessionEvent) -> Result<(), UiClosed> {
        if self.closed.load(Ordering::Acquire) {
            return Err(UiClosed);
        }
        let sid = self.sid.load(Ordering::Acquire);
        self.events
            .send(ControllerEvent::SessionEvent { sid, event })
            .map_err(|_| UiClosed)
    }
}

struct ActiveSession {
    ui: Arc<MediaSessionUi>,
    frame_slot: Arc<FrameSlot>,
    avsync: Arc<AvSyncClock>,
}

/// 面向 Iced GUI 的多会话纯 Rust 控制端主句柄。
pub struct NativeController {
    service: Arc<ControllerService>,
    rt: Handle,
    events: mpsc::UnboundedSender<ControllerEvent>,
    prefer_hardware: bool,
    sessions: Arc<Mutex<HashMap<u32, ActiveSession>>>,
}

impl NativeController {
    /// 启动控制端服务并连接指定中转服务器。
    pub fn start(
        server: String,
        pinned_fingerprint: Option<[u8; 32]>,
        device_name: String,
        identity: Identity,
        rt: Handle,
        prefer_hardware: bool,
    ) -> (Self, mpsc::UnboundedReceiver<ControllerEvent>) {
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let controller = Self::start_with_channel(
            server,
            pinned_fingerprint,
            device_name,
            identity,
            rt,
            prefer_hardware,
            events_tx,
        );
        (controller, events_rx)
    }

    /// 复用已有事件通道重启控制端（用于在设置页切换中转服务器后热重载，无需重启应用）。
    pub fn start_with_channel(
        server: String,
        pinned_fingerprint: Option<[u8; 32]>,
        device_name: String,
        identity: Identity,
        rt: Handle,
        prefer_hardware: bool,
        events_tx: mpsc::UnboundedSender<ControllerEvent>,
    ) -> Self {
        let trust = match pinned_fingerprint {
            Some(fp) => Trust::Pinned(fp),
            None => Trust::FirstUse(Arc::new(MemoryTrust::default())),
        };
        let cfg = Arc::new(LinkConfig {
            server,
            trust,
            name: device_name,
            os: std::env::consts::OS.to_string(),
        });

        let tx_state = events_tx.clone();
        let report: airhand_link::net::Report = Arc::new(move |state: ServerState| {
            let _ = tx_state.send(ControllerEvent::ServerState(state));
        });

        let tx_online = events_tx.clone();
        let host_online: airhand_link::controller::HostOnline = Arc::new(move |code: u32| {
            let _ = tx_online.send(ControllerEvent::HostOnline(code));
        });

        let service = Arc::new(ControllerService::start(
            cfg,
            rt.clone(),
            report,
            host_online,
            identity,
        ));

        Self {
            service,
            rt,
            events: events_tx,
            prefer_hardware,
            sessions: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn event_sender(&self) -> mpsc::UnboundedSender<ControllerEvent> {
        self.events.clone()
    }

    /// 发起一个新的并发远控会话（不打断已有其他会话）。
    pub fn connect(
        &self,
        code: String,
        pairing: Option<String>,
        host_key: Option<String>,
        resume: Option<ResumeToken>,
        settings: QualitySettings,
        audio: bool,
    ) {
        let sid_cell = Arc::new(AtomicU32::new(0));
        let frame_slot = FrameSlot::new();
        let avsync = AvSyncClock::new();

        let svc_ack = self.service.clone();
        let ack_fn = Arc::new(move |sid: u32, stream: u8, seq: u32| {
            let _ = svc_ack.ack(sid, stream, seq);
        });

        let svc_kf = self.service.clone();
        let keyframe_fn = Arc::new(move |sid: u32, stream: u8| {
            let _ = svc_kf.command(Command::Keyframe { sid, stream });
        });

        let ui = MediaSessionUi::spawn(
            sid_cell.clone(),
            frame_slot.clone(),
            avsync.clone(),
            self.events.clone(),
            self.prefer_hardware,
            ack_fn,
            keyframe_fn,
        );

        let service = self.service.clone();
        let events = self.events.clone();
        let sessions = self.sessions.clone();
        let opts = ConnectOptions {
            pairing,
            host_key,
            resume,
            settings,
            audio,
            ..Default::default()
        };

        self.rt.spawn(async move {
            info!(code = %code, "connecting to remote host");
            match service.connect(&code, opts, ui.clone(), Frontend::Browser).await {
                Ok(info) => {
                    sid_cell.store(info.sid, Ordering::Release);
                    let sid = info.sid;
                    sessions.lock().unwrap().insert(
                        sid,
                        ActiveSession {
                            ui,
                            frame_slot: frame_slot.clone(),
                            avsync: avsync.clone(),
                        },
                    );
                    let _ = events.send(ControllerEvent::Connected {
                        info,
                        frame_slot: frame_slot.clone(),
                        avsync,
                    });
                    // 握手完成后若尚未收到首帧，主动请求关键帧加速出图
                    if frame_slot.generation() == 0 {
                        let _ = service.command(Command::Keyframe { sid, stream: 0 });
                    }
                }
                Err(err) => {
                    ui.close();
                    let _ = events.send(ControllerEvent::ConnectFailed {
                        code,
                        failure: ConnectFailure::from(&err),
                    });
                }
            }
        });
    }

    pub fn disconnect(&self, sid: u32) {
        if let Some(sess) = self.sessions.lock().unwrap().remove(&sid) {
            sess.ui.close();
            sess.frame_slot.clear();
            let _ = sess.avsync;
        }
        self.service.disconnect(sid);
        let _ = self.events.send(ControllerEvent::Disconnected { sid });
    }

    pub fn disconnect_all(&self) {
        let sids: Vec<u32> = self.sessions.lock().unwrap().keys().copied().collect();
        for sid in sids {
            self.disconnect(sid);
        }
    }

    pub fn send_input(&self, sid: u32, events: Vec<InputEvent>) {
        if events.is_empty() {
            return;
        }
        if let Err(e) = self.service.command(Command::Input { sid, events }) {
            warn!(sid, ?e, "failed to send input command");
        }
    }

    pub fn send_system_action(&self, sid: u32, action: SystemAction) {
        self.send_input(sid, vec![InputEvent::System { action }]);
    }

    pub fn request_keyframe(&self, sid: u32, stream: u8) {
        let _ = self.service.command(Command::Keyframe { sid, stream });
    }

    pub fn select_display(&self, sid: u32, index: u8) {
        let _ = self.service.command(Command::Display { sid, index });
    }

    pub fn set_audio(&self, sid: u32, enabled: bool) {
        let _ = self.service.command(Command::Audio { sid, enabled });
    }

    pub fn set_host_mute(&self, sid: u32, on: bool) {
        let _ = self.service.command(Command::HostMute { sid, on });
    }

    pub fn set_privacy(&self, sid: u32, on: bool) {
        let _ = self.service.command(Command::Privacy { sid, on });
    }

    pub fn set_quality(&self, sid: u32, settings: QualitySettings) {
        let _ = self.service.command(Command::Settings { sid, settings });
    }

    pub fn send_annotation(&self, sid: u32, generation: u32, action: Annotation) {
        let _ = self.service.command(Command::Annotate {
            sid,
            generation,
            action,
        });
    }

    pub fn terminal_open(&self, sid: u32, term: u32, cols: u16, rows: u16) {
        let _ = self.service.command(Command::TerminalOpen {
            sid,
            term,
            size: TermSize { cols, rows },
            resume: None,
        });
    }

    pub fn terminal_input(&self, sid: u32, term: u32, data: String) {
        if data.is_empty() {
            return;
        }
        let _ = self.service.command(Command::TerminalInput { sid, term, data });
    }

    pub fn terminal_resize(&self, sid: u32, term: u32, cols: u16, rows: u16) {
        let _ = self.service.command(Command::TerminalResize {
            sid,
            term,
            size: TermSize { cols, rows },
        });
    }

    pub fn terminal_ack(&self, sid: u32, term: u32, offset: u64) {
        let _ = self.service.command(Command::TerminalAck { sid, term, offset });
    }

    pub fn terminal_close(&self, sid: u32, term: u32) {
        let _ = self.service.command(Command::TerminalClose { sid, term });
    }
}

impl Drop for NativeController {
    fn drop(&mut self) {
        self.disconnect_all();
    }
}
