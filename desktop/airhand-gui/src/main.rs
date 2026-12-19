//! Airhand 纯 Rust 跨平台桌面客户端（控制器 + 被控端合体，无边框现代 UI + 多会话标签 + 系统托盘）。
// Windows 下彻底隐藏启动时的黑色 CMD 控制台窗口（保留 `cargo test` 终端输出）
#![cfg_attr(all(target_os = "windows", not(test)), windows_subsystem = "windows")]

mod annotation;
mod keymap;
mod terminal;
mod tray;
mod ui;
mod video_shader;

use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use airhand_controller::input;
use airhand_controller::{
    Annotation, AvSyncClock, Codec, ConnectFailure, ControllerEvent, DisplayInfo, NativeController,
    PrivacyState, ServerState, SessionEvent, SessionInfo, SystemAction, parse_fingerprint,
    supported_decode_codecs,
};
use airhand_host::config::{self, ServerChoice};
use airhand_host::devices::{self, Device};
use airhand_host::host::{HostCmd, HostCode};
use airhand_host::i18n::{self, Lang};
use airhand_host::status::AppStatus;
use airhand_host::theme::Theme as AppTheme;
use airhand_host::{BACKGROUND_ARG, ChannelEventSink, HostRuntime, PairingCmd};
use iced::futures::SinkExt;
use iced::keyboard;
use iced::widget::{canvas, column, container, shader, stack, text};
use iced::{Element, Length, Subscription, Task, Theme, window};
use tokio::sync::mpsc;

use annotation::{AnnotationMessage, AnnotationOverlay, LocalStroke};
use terminal::{TerminalCanvas, TerminalState};
use tray::{SystemTray, TrayAction};
use ui::ViewCtx;
use video_shader::{RemoteVideoProgram, VideoInputMessage};

static ACTIVATE_RX: OnceLock<Mutex<Option<mpsc::UnboundedReceiver<()>>>> = OnceLock::new();

fn main() -> iced::Result {
    // Windows GUI 子系统无控制台，将日志写入程序同目录 airhand.log 便于排查连接与键鼠注入问题
    let log_file = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("airhand.log")))
        .and_then(|p| std::fs::File::create(p).ok());
    if let Some(file) = log_file {
        let _ = tracing_subscriber::fmt()
            .with_env_filter("info,quinn=warn,wgpu=warn")
            .with_ansi(false)
            .with_writer(Mutex::new(file))
            .try_init();
    } else {
        let _ = tracing_subscriber::fmt()
            .with_env_filter("info,quinn=warn,wgpu=warn")
            .try_init();
    }

    // 单实例锁：重复启动时自动唤醒已有实例的主窗口并立即退出，避免端口/管道/配置冲突
    let start_in_background = std::env::args().any(|a| a == BACKGROUND_ARG);
    let Some(instance_guard) = airhand_host::single_instance::acquire(!start_in_background) else {
        tracing::info!("another Airhand instance is already running; exiting");
        return Ok(());
    };
    let (activate_tx, activate_rx) = mpsc::unbounded_channel::<()>();
    instance_guard.on_activate(move || {
        let _ = activate_tx.send(());
    });
    let _ = ACTIVATE_RX.set(Mutex::new(Some(activate_rx)));

    #[cfg(windows)]
    {
        airhand_host::enable_dpi_awareness();
        airhand_host::host::capture::ignore_gpu_preference();
    }

    let res = iced::daemon(AirhandApp::boot, AirhandApp::update, AirhandApp::view)
        .title(AirhandApp::title)
        .theme(AirhandApp::theme)
        .subscription(AirhandApp::subscription)
        .run();
    drop(instance_guard);
    res
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowKind {
    Main,
    Popout(u32),
    Terminal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageTab {
    Home,
    Session(u32),
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QualityPreset {
    Smooth,
    Balanced,
    Crisp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActiveModal {
    PairingRequired { code: String },
    HostKeyChanged { code: String },
}

/// 单个远程会话的完整前端状态（支持多标签并发）。
pub struct SessionTabState {
    pub sid: u32,
    pub code: String,
    pub host_name: String,
    pub video_program: RemoteVideoProgram,
    pub avsync: Arc<AvSyncClock>,
    pub displays: Vec<DisplayInfo>,
    pub current_display: u8,
    pub host_codecs: Vec<Codec>,
    pub selected_codec: Codec,
    pub host_muted: bool,
    pub privacy_on: bool,
    pub direct: bool,
    pub rtt_ms: Option<f32>,
    pub codec_name: &'static str,
    pub decoder_name: &'static str,
    pub resolution: (u32, u32),
    pub fps: f32,
    pub bitrate_kbps: f32,
    pub bytes_in_window: u64,
    pub avsync_ms: i64,
    pub frame_counter: u32,
    pub fps_window_start: Instant,
    pub annotate_mode: bool,
    pub annotation_gen: u32,
    pub strokes: Vec<LocalStroke>,
    pub host_notice: Option<String>,
}

#[derive(Clone)]
struct RxSlot<T> {
    tag: u8,
    rx: Arc<Mutex<Option<mpsc::UnboundedReceiver<T>>>>,
}

impl<T> RxSlot<T> {
    fn new(tag: u8, rx: mpsc::UnboundedReceiver<T>) -> Self {
        Self {
            tag,
            rx: Arc::new(Mutex::new(Some(rx))),
        }
    }
}

impl<T> Hash for RxSlot<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.tag.hash(state);
    }
}

struct AirhandApp {
    rt: tokio::runtime::Runtime,
    windows: BTreeMap<window::Id, WindowKind>,

    // 外观、全屏与导航
    active_tab: PageTab,
    app_theme: AppTheme,
    lang: Lang,
    fullscreen: bool,
    toolbar_visible: bool,
    show_stats_hud: bool,
    copy_hint: Option<String>,

    // 模态弹窗
    modal: Option<ActiveModal>,
    modal_pin_input: String,

    // 本机被控端 + 系统托盘 + 单实例激活通道
    host: HostRuntime,
    host_status: AppStatus,
    host_rx: RxSlot<AppStatus>,
    tray: Option<SystemTray>,
    tray_rx: RxSlot<TrayAction>,
    activate_rx: RxSlot<()>,

    // 多会话控制端
    controller: NativeController,
    event_rx: RxSlot<ControllerEvent>,
    sessions: Vec<SessionTabState>,
    devices: Vec<Device>,
    local_codecs: Vec<Codec>,

    // 连接与服务器配置表单
    server_input: String,
    server_edit: String,
    server_fp_edit: String,
    server_save_msg: Option<String>,
    server_save_is_err: bool,
    code_input: String,
    pairing_input: String,
    audio_enabled: bool,
    sharpen: f32,
    quality_preset: QualityPreset,

    // 远程终端状态
    terminal: TerminalState,
    terminal_sid: Option<u32>,
    terminal_offset: u64,

    server_state: String,
    session_status: String,
}

#[derive(Debug, Clone)]
pub enum Message {
    WindowOpened,
    WindowClosed(window::Id),
    DragWindow(window::Id),
    MinimizeWindow(window::Id),
    ToggleMaximize(window::Id),
    ToggleFullscreen(window::Id),
    ToggleToolbar,
    ToggleStatsHud,
    CloseWindowRequest(window::Id),
    SwitchTab(PageTab),
    OpenPopout,
    OpenTerminal,
    CopyHostCode,
    SetTheme(AppTheme),
    SetLang(Lang),
    ServerEditChanged(String),
    ServerFpEditChanged(String),
    SaveServerConfig,
    ResetServerConfig,
    SetQualityPreset(QualityPreset),
    SelectCodec(u32, Codec),
    ConnectSavedDevice(usize),
    RemoveSavedDevice(usize),
    SelectDisplay(u32, u8),
    ToggleHostMute(u32),
    TogglePrivacy(u32),
    SendSystemAction(u32, SystemAction),
    ModalPinChanged(String),
    SubmitPairingModal,
    TrustChangedHostKey,
    DismissModal,
    HostStatus(AppStatus),
    Tray(TrayAction),
    CodeChanged(String),
    PairingChanged(String),
    ToggleAudio(bool),
    ToggleAnnotate(u32),
    Annotation(u32, AnnotationMessage),
    AnnotationUndo(u32),
    AnnotationClear(u32),
    SharpenChanged(f32),
    ConnectPressed,
    DisconnectSession(u32),
    VideoInput(u32, VideoInputMessage),
    KeyEvent(window::Id, keyboard::Event),
    Controller(ControllerEvent),
}

impl AirhandApp {
    fn boot() -> (Self, Task<Message>) {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("airhand-rt")
            .build()
            .expect("build airhand tokio runtime");

        let settings = config::settings();
        let (identity, new_ctrl_key) = config::controller_identity();
        if let Some(sealed) = new_ctrl_key {
            if let Err(e) = config::save_controller_key(&sealed) {
                tracing::warn!("failed to save controller identity key: {e:#}");
            }
        }
        let server = settings.server.clone();
        let server_fp = settings.server_fp.clone();
        let parsed_fp = parse_fingerprint(&server_fp).ok().flatten();
        let (device_name, _) = airhand_host::sysinfo::host_identity();
        let app_theme = settings.theme;
        let lang = settings.language.unwrap_or_else(i18n::current);
        let devices = devices::load();
        let local_codecs = supported_decode_codecs();

        // 1. 启动本机被控端
        let (host_sink, host_rx) = ChannelEventSink::new();
        let host = {
            let _enter = rt.enter();
            HostRuntime::start_in_process(HostCode::default(), Some(Arc::new(host_sink)))
        };
        let host_status = host.status();

        // 2. 启动跨平台系统托盘
        let (mut tray, tray_rx) = SystemTray::start();
        if let Some(t) = tray.as_mut() {
            t.update(&host_status);
        }

        // 3. 启动多会话控制端服务
        let (controller, ctrl_rx) = NativeController::start(
            server.clone(),
            parsed_fp,
            device_name,
            identity,
            rt.handle().clone(),
            true,
        );

        // 4. 无边框主窗口（带 `--background` 且托盘可用时静默驻留）
        let start_in_background =
            std::env::args().any(|a| a == BACKGROUND_ARG) && tray.is_some();
        let mut windows = BTreeMap::new();
        let boot_task = if start_in_background {
            Task::none()
        } else {
            let (main_id, open_task) = window::open(window::Settings {
                size: iced::Size::new(1160.0, 760.0),
                decorations: false,
                ..Default::default()
            });
            windows.insert(main_id, WindowKind::Main);
            open_task.map(|_| Message::WindowOpened)
        };

        let activate_rx = ACTIVATE_RX
            .get()
            .and_then(|m| m.lock().ok().and_then(|mut g| g.take()))
            .unwrap_or_else(|| mpsc::unbounded_channel().1);

        (
            Self {
                rt,
                windows,
                active_tab: PageTab::Home,
                app_theme,
                lang,
                fullscreen: false,
                toolbar_visible: true,
                show_stats_hud: false,
                copy_hint: None,
                modal: None,
                modal_pin_input: String::new(),
                host,
                host_status,
                host_rx: RxSlot::new(1, host_rx),
                tray,
                tray_rx: RxSlot::new(2, tray_rx),
                activate_rx: RxSlot::new(4, activate_rx),
                controller,
                event_rx: RxSlot::new(3, ctrl_rx),
                sessions: Vec::new(),
                devices,
                local_codecs,
                server_input: server.clone(),
                server_edit: server,
                server_fp_edit: server_fp,
                server_save_msg: None,
                server_save_is_err: false,
                code_input: String::new(),
                pairing_input: String::new(),
                audio_enabled: settings.play_remote_sound,
                sharpen: 0.25,
                quality_preset: QualityPreset::Balanced,
                terminal: {
                    let mut t = TerminalState::new(100, 30);
                    t.feed(b"Airhand Remote Terminal ready.\r\n");
                    t
                },
                terminal_sid: None,
                terminal_offset: 0,
                server_state: "Connecting…".into(),
                session_status: "Idle".into(),
            },
            boot_task,
        )
    }

    fn is_dark(&self) -> bool {
        self.app_theme.dark().unwrap_or(true)
    }

    fn show_or_open_main(&mut self) -> Task<Message> {
        if let Some((&id, _)) = self
            .windows
            .iter()
            .find(|(_, kind)| **kind == WindowKind::Main)
        {
            return Task::batch([window::minimize(id, false), window::gain_focus(id)]);
        }
        self.fullscreen = false;
        let (id, task) = window::open(window::Settings {
            size: iced::Size::new(1160.0, 760.0),
            decorations: false,
            ..Default::default()
        });
        self.windows.insert(id, WindowKind::Main);
        task.map(|_| Message::WindowOpened)
    }

    fn restart_controller_for_server(&mut self, server: String, fp_str: &str) {
        let parsed_fp = parse_fingerprint(fp_str).ok().flatten();
        let (identity, new_ctrl_key) = config::controller_identity();
        if let Some(sealed) = new_ctrl_key {
            if let Err(e) = config::save_controller_key(&sealed) {
                tracing::warn!("failed to save controller identity key: {e:#}");
            }
        }
        let (device_name, _) = airhand_host::sysinfo::host_identity();
        let tx = self.controller.event_sender();
        self.controller.disconnect_all();
        self.sessions.clear();
        self.active_tab = PageTab::Home;
        self.server_input = server.clone();
        self.server_state = "Connecting…".into();
        self.controller = NativeController::start_with_channel(
            server,
            parsed_fp,
            device_name,
            identity,
            self.rt.handle().clone(),
            true,
            tx,
        );
    }

    fn remember_connected_device(&mut self, info: &SessionInfo) {
        let clean_code: String = info.code.chars().filter(|c| c.is_ascii_digit()).collect();
        if clean_code.is_empty() {
            return;
        }
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        if let Some(existing) = self
            .devices
            .iter_mut()
            .find(|d| d.code == clean_code && (d.server.is_empty() || d.server == self.server_input))
        {
            existing.server = self.server_input.clone();
            existing.name = info.host_name.clone();
            existing.os = info.host_os.clone();
            existing.host_key = Some(info.host_key.clone());
            existing.resume = Some(info.resume.clone());
            existing.last_used = now_ms;
        } else {
            self.devices.insert(
                0,
                Device {
                    server: self.server_input.clone(),
                    code: clean_code,
                    alias: None,
                    name: info.host_name.clone(),
                    os: info.host_os.clone(),
                    resume: Some(info.resume.clone()),
                    host_key: Some(info.host_key.clone()),
                    last_used: now_ms,
                    quality: Some(ui::preset_to_quality(self.quality_preset)),
                    mouse: None,
                    swap_ctrl_command: false,
                    auto_privacy: false,
                    view_style: None,
                    virtual_display: None,
                },
            );
            self.devices.truncate(airhand_host::devices::MAX);
        }
        let snapshot = self.devices.clone();
        std::thread::spawn(move || match devices::for_file(snapshot) {
            Ok(for_file) => {
                if let Err(e) = config::save_devices(&for_file) {
                    tracing::warn!("failed to save devices to config.toml: {e:#}");
                }
            }
            Err(e) => tracing::warn!("failed to encode devices for config.toml: {e:#}"),
        });
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::WindowOpened => Task::none(),
            Message::WindowClosed(id) => {
                let closed_kind = self.windows.remove(&id);
                if matches!(closed_kind, Some(WindowKind::Main)) {
                    self.fullscreen = false;
                } else if matches!(closed_kind, Some(WindowKind::Terminal)) {
                    if let Some(sid) = self.terminal_sid.take() {
                        self.controller.terminal_close(sid, 1);
                    }
                    self.terminal_offset = 0;
                }
                if self.tray.is_none() && self.windows.is_empty() {
                    airhand_host::set_exiting(true);
                    return iced::exit();
                }
                Task::none()
            }
            Message::DragWindow(id) => window::drag(id),
            Message::MinimizeWindow(id) => window::minimize(id, true),
            Message::ToggleMaximize(id) => window::toggle_maximize(id),
            Message::ToggleFullscreen(id) => {
                self.fullscreen = !self.fullscreen;
                window::set_mode(
                    id,
                    if self.fullscreen {
                        window::Mode::Fullscreen
                    } else {
                        window::Mode::Windowed
                    },
                )
            }
            Message::ToggleToolbar => {
                self.toolbar_visible = !self.toolbar_visible;
                Task::none()
            }
            Message::ToggleStatsHud => {
                self.show_stats_hud = !self.show_stats_hud;
                Task::none()
            }
            Message::CloseWindowRequest(id) => window::close(id),
            Message::SwitchTab(tab) => {
                self.active_tab = tab;
                self.copy_hint = None;
                Task::none()
            }
            Message::CopyHostCode => {
                if let Some(c) = self.host_status.host.code {
                    let text = format!("{c:06}");
                    self.copy_hint = Some(match self.lang {
                        Lang::Zh => format!("已复制控制码：{text}"),
                        Lang::En => format!("Copied host code: {text}"),
                    });
                    return iced::clipboard::write(text);
                }
                Task::none()
            }
            Message::SetTheme(t) => {
                self.app_theme = t;
                std::thread::spawn(move || {
                    let _ = config::save_theme(t);
                });
                Task::none()
            }
            Message::SetLang(lang) => {
                self.lang = lang;
                i18n::set(lang);
                std::thread::spawn(move || {
                    let _ = config::save_language(lang);
                });
                Task::none()
            }
            Message::ServerEditChanged(v) => {
                self.server_edit = v;
                self.server_save_msg = None;
                Task::none()
            }
            Message::ServerFpEditChanged(v) => {
                self.server_fp_edit = v;
                self.server_save_msg = None;
                Task::none()
            }
            Message::SaveServerConfig => {
                match ServerChoice::new(self.server_edit.trim(), self.server_fp_edit.trim()) {
                    Ok(choice) => match config::set_server(&choice) {
                        Ok(()) => {
                            let server = choice.server.clone();
                            let fp = choice.fingerprint.clone();
                            self.restart_controller_for_server(server, &fp);
                            self.server_save_is_err = false;
                            self.server_save_msg = Some(match self.lang {
                                Lang::Zh => "已保存并切换中转服务器".into(),
                                Lang::En => "Saved & switched relay server".into(),
                            });
                        }
                        Err(e) => {
                            self.server_save_is_err = true;
                            self.server_save_msg = Some(match self.lang {
                                Lang::Zh => format!("写入 config.toml 失败：{e:#}"),
                                Lang::En => format!("Failed to write config.toml: {e:#}"),
                            });
                        }
                    },
                    Err(e) => {
                        self.server_save_is_err = true;
                        self.server_save_msg = Some(format!("Invalid server config: {e}"));
                    }
                }
                Task::none()
            }
            Message::ResetServerConfig => {
                let def = config::server_config();
                self.server_edit = def.default_server.clone();
                self.server_fp_edit = def.default_fingerprint.clone();
                if let Ok(choice) = ServerChoice::new(&self.server_edit, &self.server_fp_edit) {
                    match config::set_server(&choice) {
                        Ok(()) => {
                            self.restart_controller_for_server(choice.server, &choice.fingerprint);
                            self.server_save_is_err = false;
                            self.server_save_msg = Some(match self.lang {
                                Lang::Zh => "已恢复默认中转服务器".into(),
                                Lang::En => "Reset to default relay server".into(),
                            });
                        }
                        Err(e) => {
                            self.server_save_is_err = true;
                            self.server_save_msg = Some(match self.lang {
                                Lang::Zh => format!("写入 config.toml 失败：{e:#}"),
                                Lang::En => format!("Failed to write config.toml: {e:#}"),
                            });
                        }
                    }
                }
                Task::none()
            }
            Message::SetQualityPreset(preset) => {
                self.quality_preset = preset;
                if let PageTab::Session(sid) = self.active_tab {
                    let codec = self
                        .sessions
                        .iter()
                        .find(|s| s.sid == sid)
                        .map(|s| s.selected_codec)
                        .unwrap_or(Codec::H264);
                    self.controller
                        .set_quality(sid, ui::preset_to_quality_with_codec(preset, codec));
                }
                Task::none()
            }
            Message::SelectCodec(sid, codec) => {
                if let Some(s) = self.sessions.iter_mut().find(|s| s.sid == sid) {
                    if s.selected_codec != codec {
                        s.selected_codec = codec;
                        let q = ui::preset_to_quality_with_codec(self.quality_preset, codec);
                        tracing::info!(sid, ?codec, "switching remote video codec");
                        self.controller.set_quality(sid, q);
                        self.controller.request_keyframe(sid, 0);
                    }
                }
                Task::none()
            }
            Message::ConnectSavedDevice(idx) => {
                if let Some(dev) = self.devices.get(idx).cloned() {
                    self.code_input = dev.code.clone();
                    self.session_status = format!("Connecting to {}…", dev.code);
                    self.controller.connect(
                        dev.code,
                        None,
                        dev.host_key,
                        dev.resume,
                        dev.quality
                            .unwrap_or_else(|| ui::preset_to_quality(self.quality_preset)),
                        self.audio_enabled,
                    );
                }
                Task::none()
            }
            Message::RemoveSavedDevice(idx) => {
                if idx < self.devices.len() {
                    self.devices.remove(idx);
                    let snapshot = self.devices.clone();
                    std::thread::spawn(move || {
                        if let Ok(for_file) = devices::for_file(snapshot) {
                            let _ = config::save_devices(&for_file);
                        }
                    });
                }
                Task::none()
            }
            Message::SelectDisplay(sid, index) => {
                if let Some(s) = self.sessions.iter_mut().find(|s| s.sid == sid) {
                    s.current_display = index;
                    // Command::Display 单屏切换模式下视频流下标恒为 0
                    s.video_program.stream = 0;
                }
                self.controller.select_display(sid, index);
                Task::none()
            }
            Message::ToggleHostMute(sid) => {
                if let Some(s) = self.sessions.iter_mut().find(|s| s.sid == sid) {
                    s.host_muted = !s.host_muted;
                    self.controller.set_host_mute(sid, s.host_muted);
                }
                Task::none()
            }
            Message::TogglePrivacy(sid) => {
                if let Some(s) = self.sessions.iter_mut().find(|s| s.sid == sid) {
                    s.privacy_on = !s.privacy_on;
                    self.controller.set_privacy(sid, s.privacy_on);
                }
                Task::none()
            }
            Message::SendSystemAction(sid, action) => {
                self.controller.send_system_action(sid, action);
                Task::none()
            }
            Message::ModalPinChanged(v) => {
                self.modal_pin_input = v;
                Task::none()
            }
            Message::SubmitPairingModal => {
                if let Some(ActiveModal::PairingRequired { code }) = self.modal.take() {
                    let pin = self.modal_pin_input.trim().to_string();
                    self.modal_pin_input.clear();
                    if !pin.is_empty() {
                        let host_key = self
                            .devices
                            .iter()
                            .find(|d| d.code == code)
                            .and_then(|d| d.host_key.clone());
                        self.session_status = format!("Pairing with {code}…");
                        self.controller.connect(
                            code,
                            Some(pin),
                            host_key,
                            None,
                            ui::preset_to_quality(self.quality_preset),
                            self.audio_enabled,
                        );
                    }
                }
                Task::none()
            }
            Message::TrustChangedHostKey => {
                if let Some(ActiveModal::HostKeyChanged { code }) = self.modal.take() {
                    self.session_status = format!("Reconnecting to {code} (trusting new key)…");
                    self.controller.connect(
                        code,
                        None,
                        None,
                        None,
                        ui::preset_to_quality(self.quality_preset),
                        self.audio_enabled,
                    );
                }
                Task::none()
            }
            Message::DismissModal => {
                self.modal = None;
                self.modal_pin_input.clear();
                Task::none()
            }
            Message::HostStatus(status) => {
                if let Some(tray) = self.tray.as_mut() {
                    tray.update(&status);
                }
                self.host_status = status;
                Task::none()
            }
            Message::Tray(action) => match action {
                TrayAction::ShowMain => self.show_or_open_main(),
                TrayAction::OpenPopout => self.update(Message::OpenPopout),
                TrayAction::OpenTerminal => self.update(Message::OpenTerminal),
                TrayAction::NewPairingCode => {
                    self.host.pairing(PairingCmd::NewCode);
                    Task::none()
                }
                TrayAction::KickAll => {
                    self.host.send(HostCmd::KickAll);
                    Task::none()
                }
                TrayAction::ToggleLockOnEnd(on) => {
                    self.host.set_lock_on_end(on);
                    Task::none()
                }
                TrayAction::ToggleRemoteTerminal(on) => {
                    self.host.set_remote_terminal(on);
                    Task::none()
                }
                TrayAction::Quit => {
                    airhand_host::set_exiting(true);
                    self.controller.disconnect_all();
                    iced::exit()
                }
            },
            Message::OpenPopout => {
                let target_sid = match self.active_tab {
                    PageTab::Session(sid) => sid,
                    _ => self.sessions.first().map(|s| s.sid).unwrap_or(0),
                };
                if target_sid == 0 {
                    return Task::none();
                }
                let (id, task) = window::open(window::Settings {
                    size: iced::Size::new(960.0, 600.0),
                    ..Default::default()
                });
                self.windows.insert(id, WindowKind::Popout(target_sid));
                task.map(|_| Message::WindowOpened)
            }
            Message::OpenTerminal => {
                let target_sid = match self.active_tab {
                    PageTab::Session(sid) => Some(sid),
                    _ => self.sessions.first().map(|s| s.sid),
                };
                if let Some(sid) = target_sid {
                    self.terminal_sid = Some(sid);
                    self.terminal_offset = 0;
                    let (cols, rows) = self.terminal.dimensions();
                    self.controller
                        .terminal_open(sid, 1, cols as u16, rows as u16);
                }
                if let Some((&id, _)) = self
                    .windows
                    .iter()
                    .find(|(_, kind)| **kind == WindowKind::Terminal)
                {
                    return window::gain_focus(id);
                }
                let (id, task) = window::open(window::Settings {
                    size: iced::Size::new(820.0, 520.0),
                    ..Default::default()
                });
                self.windows.insert(id, WindowKind::Terminal);
                task.map(|_| Message::WindowOpened)
            }
            Message::CodeChanged(v) => {
                self.code_input = v;
                Task::none()
            }
            Message::PairingChanged(v) => {
                self.pairing_input = v;
                Task::none()
            }
            Message::ToggleAudio(on) => {
                self.audio_enabled = on;
                for s in &self.sessions {
                    self.controller.set_audio(s.sid, on);
                }
                std::thread::spawn(move || {
                    let _ = config::save_play_remote_sound(on);
                });
                Task::none()
            }
            Message::ToggleAnnotate(sid) => {
                if let Some(s) = self.sessions.iter_mut().find(|s| s.sid == sid) {
                    s.annotate_mode = !s.annotate_mode;
                    s.video_program.interactive = !s.annotate_mode;
                }
                Task::none()
            }
            Message::Annotation(sid, AnnotationMessage::CommitStroke(stroke)) => {
                if let Some(s) = self.sessions.iter_mut().find(|s| s.sid == sid) {
                    let action = stroke.to_protocol(s.current_display);
                    s.strokes.push(stroke);
                    self.controller.send_annotation(sid, s.annotation_gen, action);
                }
                Task::none()
            }
            Message::AnnotationUndo(sid) => {
                if let Some(s) = self.sessions.iter_mut().find(|s| s.sid == sid) {
                    if s.strokes.pop().is_some() {
                        self.controller
                            .send_annotation(sid, s.annotation_gen, Annotation::Undo);
                    }
                }
                Task::none()
            }
            Message::AnnotationClear(sid) => {
                if let Some(s) = self.sessions.iter_mut().find(|s| s.sid == sid) {
                    if !s.strokes.is_empty() {
                        s.strokes.clear();
                        self.controller
                            .send_annotation(sid, s.annotation_gen, Annotation::Clear);
                    }
                }
                Task::none()
            }
            Message::SharpenChanged(v) => {
                self.sharpen = v;
                for s in &mut self.sessions {
                    s.video_program.sharpen = v;
                }
                Task::none()
            }
            Message::ConnectPressed => {
                let code: String = self
                    .code_input
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect();
                if !code.is_empty() {
                    let pairing = {
                        let p = self.pairing_input.trim();
                        (!p.is_empty()).then(|| p.to_string())
                    };
                    let host_key = self
                        .devices
                        .iter()
                        .find(|d| d.code == code)
                        .and_then(|d| d.host_key.clone());
                    let resume = self
                        .devices
                        .iter()
                        .find(|d| d.code == code)
                        .and_then(|d| d.resume.clone());
                    self.session_status = format!("Connecting to {code}…");
                    self.controller.connect(
                        code,
                        pairing,
                        host_key,
                        resume,
                        ui::preset_to_quality(self.quality_preset),
                        self.audio_enabled,
                    );
                }
                Task::none()
            }
            Message::DisconnectSession(sid) => {
                self.controller.disconnect(sid);
                self.sessions.retain(|s| s.sid != sid);
                if self.active_tab == PageTab::Session(sid) {
                    self.active_tab = self
                        .sessions
                        .first()
                        .map(|s| PageTab::Session(s.sid))
                        .unwrap_or(PageTab::Home);
                }
                Task::none()
            }
            Message::VideoInput(sid, VideoInputMessage::Events(events)) => {
                if events
                    .iter()
                    .any(|e| matches!(e, airhand_controller::InputEvent::MouseButton { down: true, .. }))
                {
                    tracing::info!(sid, count = events.len(), "sending mouse button input");
                }
                self.controller.send_input(sid, events);
                Task::none()
            }
            Message::KeyEvent(win_id, ev) => {
                match self.windows.get(&win_id).copied() {
                    Some(WindowKind::Terminal) => {
                        if let (Some(sid), keyboard::Event::KeyPressed { key, text, modifiers, .. }) =
                            (self.terminal_sid, ev)
                        {
                            let data = match key.as_ref() {
                                keyboard::Key::Named(keyboard::key::Named::Enter) => {
                                    Some("\r".to_string())
                                }
                                keyboard::Key::Named(keyboard::key::Named::Backspace) => {
                                    Some("\x7f".to_string())
                                }
                                keyboard::Key::Named(keyboard::key::Named::Tab) => {
                                    Some("\t".to_string())
                                }
                                keyboard::Key::Named(keyboard::key::Named::Escape) => {
                                    Some("\x1b".to_string())
                                }
                                keyboard::Key::Named(keyboard::key::Named::ArrowUp) => {
                                    Some("\x1b[A".to_string())
                                }
                                keyboard::Key::Named(keyboard::key::Named::ArrowDown) => {
                                    Some("\x1b[B".to_string())
                                }
                                keyboard::Key::Named(keyboard::key::Named::ArrowRight) => {
                                    Some("\x1b[C".to_string())
                                }
                                keyboard::Key::Named(keyboard::key::Named::ArrowLeft) => {
                                    Some("\x1b[D".to_string())
                                }
                                keyboard::Key::Character(c)
                                    if modifiers.control() && c.len() == 1 =>
                                {
                                    let b = c.as_bytes()[0].to_ascii_lowercase();
                                    if b.is_ascii_lowercase() {
                                        Some(((b - b'a' + 1) as char).to_string())
                                    } else {
                                        None
                                    }
                                }
                                _ => text.map(|t| t.to_string()).filter(|s| !s.is_empty()),
                            };
                            if let Some(d) = data {
                                self.controller.terminal_input(sid, 1, d);
                            }
                        }
                    }
                    Some(WindowKind::Popout(sid)) => {
                        if let Some(s) = self.sessions.iter().find(|s| s.sid == sid) {
                            if s.video_program.interactive {
                                self.forward_session_key(sid, ev);
                            }
                        }
                    }
                    Some(WindowKind::Main) => {
                        if self.modal.is_none() {
                            if let PageTab::Session(sid) = self.active_tab {
                                if let Some(s) = self.sessions.iter().find(|s| s.sid == sid) {
                                    if s.video_program.interactive {
                                        self.forward_session_key(sid, ev);
                                    }
                                }
                            }
                        }
                    }
                    None => {}
                }
                Task::none()
            }
            Message::Controller(ev) => {
                match ev {
                    ControllerEvent::ServerState(state) => {
                        self.server_state = match state {
                            ServerState::Connected => "Relay Connected".into(),
                            ServerState::Connecting => "Relay Connecting…".into(),
                            other => format!("Relay: {other:?}"),
                        };
                    }
                    ControllerEvent::HostOnline(code) => {
                        self.session_status = format!("Host {code} online");
                    }
                    ControllerEvent::Connected {
                        info,
                        frame_slot,
                        avsync,
                    } => {
                        self.remember_connected_device(&info);
                        let sid = info.sid;
                        let mut program = RemoteVideoProgram::new(frame_slot);
                        program.sharpen = self.sharpen;
                        program.interactive = true;
                        self.sessions.retain(|s| s.sid != sid);
                        self.sessions.push(SessionTabState {
                            sid,
                            code: info.code.clone(),
                            host_name: info.host_name.clone(),
                            video_program: program,
                            avsync,
                            displays: Vec::new(),
                            current_display: 0,
                            host_codecs: vec![Codec::H264],
                            selected_codec: Codec::H264,
                            host_muted: false,
                            privacy_on: false,
                            direct: false,
                            rtt_ms: None,
                            codec_name: "-",
                            decoder_name: "-",
                            resolution: (0, 0),
                            fps: 0.0,
                            bitrate_kbps: 0.0,
                            bytes_in_window: 0,
                            avsync_ms: 0,
                            frame_counter: 0,
                            fps_window_start: Instant::now(),
                            annotate_mode: false,
                            annotation_gen: 0,
                            strokes: Vec::new(),
                            host_notice: None,
                        });
                        self.session_status = format!("Connected: {}", info.host_name);
                        self.active_tab = PageTab::Session(sid);
                    }
                    ControllerEvent::ConnectFailed { code, failure } => match failure {
                        ConnectFailure::PairingRequired => {
                            self.modal_pin_input.clear();
                            self.modal = Some(ActiveModal::PairingRequired { code });
                        }
                        ConnectFailure::HostKeyChanged => {
                            self.modal = Some(ActiveModal::HostKeyChanged { code });
                        }
                        ConnectFailure::HostOffline => {
                            self.session_status = format!("Host {code} is offline");
                        }
                        ConnectFailure::Other(err) => {
                            self.session_status = format!("Failed ({code}): {err}");
                        }
                    },
                    ControllerEvent::VideoFrame {
                        sid,
                        width,
                        height,
                        decoder,
                        codec,
                        rx_bytes_delta,
                        ..
                    } => {
                        if let Some(s) = self.sessions.iter_mut().find(|s| s.sid == sid) {
                            s.resolution = (width, height);
                            s.decoder_name = decoder;
                            s.codec_name = codec;
                            s.avsync_ms = s.avsync.drift_ms();
                            s.frame_counter += 1;
                            s.bytes_in_window = s.bytes_in_window.saturating_add(rx_bytes_delta);
                            let elapsed = s.fps_window_start.elapsed().as_secs_f32();
                            if elapsed >= 0.5 {
                                s.fps = s.frame_counter as f32 / elapsed;
                                s.bitrate_kbps = (s.bytes_in_window as f32 * 8.0) / elapsed / 1000.0;
                                s.frame_counter = 0;
                                s.bytes_in_window = 0;
                                s.fps_window_start = Instant::now();
                            }
                        }
                    }
                    ControllerEvent::SessionEvent { sid, event } => {
                        if let Some(s) = self.sessions.iter_mut().find(|s| s.sid == sid) {
                            match event {
                                SessionEvent::Hello {
                                    displays,
                                    current,
                                    codecs,
                                    ..
                                } => {
                                    tracing::info!(
                                        sid,
                                        count = displays.len(),
                                        current,
                                        host_codecs = ?codecs,
                                        local_codecs = ?self.local_codecs,
                                        "host hello displays"
                                    );
                                    let _ = ui::format_display_list(&displays);
                                    s.displays = displays;
                                    s.current_display = current;
                                    s.host_codecs = if codecs.is_empty() {
                                        vec![Codec::H264]
                                    } else {
                                        codecs
                                    };
                                    s.video_program.stream = 0;

                                    // 双方均支持更高效编码时自动升级（AV1 > H.265 > H.264）
                                    let best = ui::best_common_codec(&self.local_codecs, &s.host_codecs);
                                    if best != s.selected_codec {
                                        s.selected_codec = best;
                                        let q = ui::preset_to_quality_with_codec(
                                            self.quality_preset,
                                            best,
                                        );
                                        tracing::info!(sid, ?best, "auto-selected best common codec");
                                        self.controller.set_quality(sid, q);
                                    }
                                }
                                SessionEvent::Displays {
                                    displays, current, ..
                                } => {
                                    tracing::info!(sid, count = displays.len(), current, "host displays changed");
                                    s.displays = displays;
                                    s.current_display = current;
                                    s.video_program.stream = 0;
                                }
                                SessionEvent::Encoder {
                                    stream,
                                    codec,
                                    name,
                                    width,
                                    height,
                                    ..
                                } => {
                                    tracing::info!(sid, stream, ?codec, %name, width, height, "host video encoder ready");
                                }
                                SessionEvent::Notice { notice } => {
                                    tracing::warn!(sid, ?notice, "host session notice");
                                    s.host_notice = Some(format!("{notice:?}"));
                                }
                                SessionEvent::Stats {
                                    direct, rtt_ms, ..
                                } => {
                                    s.direct = direct;
                                    s.rtt_ms = rtt_ms;
                                }
                                SessionEvent::HostMute { on, .. } => {
                                    s.host_muted = on;
                                }
                                SessionEvent::Privacy { state, .. } => {
                                    s.privacy_on = matches!(
                                        state,
                                        PrivacyState::On | PrivacyState::ScreenOnly
                                    );
                                }
                                SessionEvent::Annotation { generation } => {
                                    s.annotation_gen = generation;
                                }
                                SessionEvent::TerminalOpened { offset, .. } => {
                                    self.terminal_offset = offset;
                                }
                                SessionEvent::TerminalOutput { term, data, bytes } => {
                                    self.terminal.feed(data.as_bytes());
                                    self.terminal_offset =
                                        self.terminal_offset.saturating_add(bytes as u64);
                                    self.controller
                                        .terminal_ack(sid, term, self.terminal_offset);
                                }
                                SessionEvent::ViewOnly { on, locked } => {
                                    tracing::info!(sid, on, locked, "session view_only updated");
                                    if on || locked {
                                        self.session_status = "View-only mode active".into();
                                    }
                                }
                                SessionEvent::Closed { reason, .. } => {
                                    self.session_status = format!("Closed: {reason:?}");
                                    self.sessions.retain(|x| x.sid != sid);
                                    if self.active_tab == PageTab::Session(sid) {
                                        self.active_tab = PageTab::Home;
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    ControllerEvent::Disconnected { sid } => {
                        self.sessions.retain(|s| s.sid != sid);
                        if self.active_tab == PageTab::Session(sid) {
                            self.active_tab = PageTab::Home;
                        }
                    }
                    ControllerEvent::CursorUpdated { .. } => {}
                }
                Task::none()
            }
        }
    }

    fn view(&self, id: window::Id) -> Element<'_, Message> {
        match self.windows.get(&id).copied() {
            Some(WindowKind::Popout(sid)) => match self.sessions.iter().find(|s| s.sid == sid) {
                Some(sess) => self.video_surface(sess),
                None => container(text("Session closed"))
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .center_x(Length::Fill)
                    .center_y(Length::Fill)
                    .into(),
            },
            Some(WindowKind::Terminal) => canvas(TerminalCanvas {
                state: &self.terminal,
                font_size: 14.0,
            })
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
            Some(WindowKind::Main) => self.main_view(id),
            None => container(text("Closing…")).into(),
        }
    }

    fn video_surface<'a>(&'a self, sess: &'a SessionTabState) -> Element<'a, Message> {
        let sid = sess.sid;
        let base_video: Element<'a, Message> = Element::from(
            shader(&sess.video_program)
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .map(move |m| Message::VideoInput(sid, m));

        if sess.annotate_mode || !sess.strokes.is_empty() {
            let overlay: Element<'a, Message> = Element::from(
                canvas(AnnotationOverlay {
                    strokes: &sess.strokes,
                    color_rgb: 0xff3b30,
                    width: 4,
                    video_size: sess.resolution,
                    interactive: sess.annotate_mode,
                })
                .width(Length::Fill)
                .height(Length::Fill),
            )
            .map(move |m| Message::Annotation(sid, m));

            stack![base_video, overlay]
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        } else {
            base_video
        }
    }

    fn main_view(&self, win_id: window::Id) -> Element<'_, Message> {
        let dark = self.is_dark();
        let ctx = ViewCtx {
            win_id,
            dark,
            fullscreen: self.fullscreen,
            toolbar_visible: self.toolbar_visible,
            show_stats_hud: self.show_stats_hud,
            lang: self.lang,
            app_theme: self.app_theme,
            active_tab: self.active_tab,
            host_status: &self.host_status,
            tray_active: self.tray.is_some(),
            server: &self.server_input,
            server_state: &self.server_state,
            server_edit: &self.server_edit,
            server_fp_edit: &self.server_fp_edit,
            server_save_msg: self.server_save_msg.as_deref(),
            server_save_is_err: self.server_save_is_err,
            code_input: &self.code_input,
            pairing_input: &self.pairing_input,
            audio_enabled: self.audio_enabled,
            sharpen: self.sharpen,
            quality_preset: self.quality_preset,
            session_status: &self.session_status,
            sessions: &self.sessions,
            devices: &self.devices,
            local_codecs: &self.local_codecs,
            copy_hint: self.copy_hint.as_deref(),
            modal_pin_input: &self.modal_pin_input,
        };

        let page: Element<'_, Message> = match self.active_tab {
            PageTab::Home => ui::home_view(&ctx),
            PageTab::Session(sid) => match self.sessions.iter().find(|s| s.sid == sid) {
                Some(sess) => ui::session_view(&ctx, sess, self.video_surface(sess)),
                None => ui::home_view(&ctx),
            },
            PageTab::Settings => ui::settings_view(&ctx),
        };

        let root_col = if self.fullscreen && matches!(self.active_tab, PageTab::Session(_)) {
            column![page]
        } else {
            column![ui::titlebar(&ctx), page]
        }
        .width(Length::Fill)
        .height(Length::Fill);

        let base = container(root_col)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(ui::style::page_container(dark));

        if let Some(modal) = &self.modal {
            stack![base, ui::modal_overlay(&ctx, modal)]
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        } else {
            base.into()
        }
    }

    fn title(&self, id: window::Id) -> String {
        match self.windows.get(&id) {
            Some(WindowKind::Popout(sid)) => self
                .sessions
                .iter()
                .find(|s| s.sid == *sid)
                .map(|s| format!("Airhand - {}", s.host_name))
                .unwrap_or_else(|| "Airhand Popout".into()),
            Some(WindowKind::Terminal) => "Airhand Remote Terminal".into(),
            _ => "Airhand".into(),
        }
    }

    fn theme(&self, _id: window::Id) -> Theme {
        if self.is_dark() {
            Theme::Dark
        } else {
            Theme::Light
        }
    }

    fn forward_session_key(&self, sid: u32, ev: keyboard::Event) {
        match ev {
            keyboard::Event::KeyPressed { physical_key, .. } => {
                if let Some(code) = keymap::physical_to_w3c(physical_key) {
                    self.controller
                        .send_input(sid, vec![input::key(code, true)]);
                }
            }
            keyboard::Event::KeyReleased { physical_key, .. } => {
                if let Some(code) = keymap::physical_to_w3c(physical_key) {
                    self.controller
                        .send_input(sid, vec![input::key(code, false)]);
                }
            }
            _ => {}
        }
    }

    fn subscription(&self) -> Subscription<Message> {
        let host_sub = Subscription::run_with(self.host_rx.clone(), |slot| {
            let rx = slot.rx.lock().unwrap().take();
            iced::stream::channel(32, async move |mut output| {
                let Some(mut rx) = rx else {
                    std::future::pending::<()>().await;
                    return;
                };
                while let Some(st) = rx.recv().await {
                    if output.send(Message::HostStatus(st)).await.is_err() {
                        break;
                    }
                }
            })
        });

        let tray_sub = Subscription::run_with(self.tray_rx.clone(), |slot| {
            let rx = slot.rx.lock().unwrap().take();
            iced::stream::channel(32, async move |mut output| {
                let Some(mut rx) = rx else {
                    std::future::pending::<()>().await;
                    return;
                };
                while let Some(act) = rx.recv().await {
                    if output.send(Message::Tray(act)).await.is_err() {
                        break;
                    }
                }
            })
        });

        let activate_sub = Subscription::run_with(self.activate_rx.clone(), |slot| {
            let rx = slot.rx.lock().unwrap().take();
            iced::stream::channel(8, async move |mut output| {
                let Some(mut rx) = rx else {
                    std::future::pending::<()>().await;
                    return;
                };
                while rx.recv().await.is_some() {
                    if output.send(Message::Tray(TrayAction::ShowMain)).await.is_err() {
                        break;
                    }
                }
            })
        });

        let controller_sub = Subscription::run_with(self.event_rx.clone(), |slot| {
            let rx = slot.rx.lock().unwrap().take();
            iced::stream::channel(64, async move |mut output| {
                let Some(mut rx) = rx else {
                    std::future::pending::<()>().await;
                    return;
                };
                while let Some(ev) = rx.recv().await {
                    if output.send(Message::Controller(ev)).await.is_err() {
                        break;
                    }
                }
            })
        });

        let keyboard_sub = iced::event::listen_with(|ev, status, win_id| match (ev, status) {
            (iced::Event::Keyboard(k), iced::event::Status::Ignored) => {
                Some(Message::KeyEvent(win_id, k))
            }
            _ => None,
        });

        let window_sub = window::close_events().map(Message::WindowClosed);

        Subscription::batch([
            host_sub,
            tray_sub,
            activate_sub,
            controller_sub,
            keyboard_sub,
            window_sub,
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::keyboard::key::{Code, Physical};

    #[test]
    fn uniforms_layout_is_16_byte_aligned() {
        assert_eq!(std::mem::size_of::<video_shader::Uniforms>(), 48);
        assert_eq!(std::mem::size_of::<video_shader::Uniforms>() % 16, 0);
    }

    #[test]
    fn keymap_maps_common_w3c_codes() {
        assert_eq!(
            keymap::physical_to_w3c(Physical::Code(Code::KeyA)),
            Some("KeyA")
        );
        assert_eq!(
            keymap::physical_to_w3c(Physical::Code(Code::ControlLeft)),
            Some("ControlLeft")
        );
        assert_eq!(
            keymap::physical_to_w3c(Physical::Code(Code::SuperLeft)),
            Some("MetaLeft")
        );
        assert_eq!(
            keymap::physical_to_w3c(Physical::Code(Code::Enter)),
            Some("Enter")
        );
    }

    #[test]
    fn annotation_stroke_quantizes_to_protocol_u16() {
        let stroke = LocalStroke {
            color_rgb: 0xff3b30,
            width: 4,
            points: vec![(0.0, 0.5), (1.0, 1.0)],
        };
        let proto = stroke.to_protocol(1);
        assert_eq!(
            proto,
            Annotation::Stroke {
                display: 1,
                color: 0xff3b30,
                width: 4,
                points: vec![(0, 32768), (65535, 65535)],
            }
        );
    }

    #[test]
    fn quality_presets_produce_expected_targets() {
        let s = ui::preset_to_quality(QualityPreset::Smooth);
        let b = ui::preset_to_quality(QualityPreset::Balanced);
        let c = ui::preset_to_quality(QualityPreset::Crisp);
        assert_eq!((s.fps, s.max_short), (30, 720));
        assert_eq!((b.fps, b.max_short), (60, 1080));
        assert_eq!((c.fps, c.max_short), (60, 2160));
    }

    #[test]
    fn codec_negotiation_prefers_av1_then_h265_then_h264() {
        assert_eq!(
            ui::best_common_codec(
                &[Codec::H264, Codec::H265, Codec::AV1],
                &[Codec::H264, Codec::H265, Codec::AV1],
            ),
            Codec::AV1
        );
        assert_eq!(
            ui::best_common_codec(&[Codec::H264, Codec::H265], &[Codec::H264, Codec::H265, Codec::AV1]),
            Codec::H265
        );
        assert_eq!(
            ui::best_common_codec(&[Codec::H264], &[Codec::H264, Codec::H265, Codec::AV1]),
            Codec::H264
        );
        let q = ui::preset_to_quality_with_codec(QualityPreset::Balanced, Codec::H265);
        assert_eq!(q.codec, Codec::H265);
    }

    #[test]
    fn wgsl_shader_compiles_with_wgpu_device_if_available() {
        let instance = iced::wgpu::Instance::default();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ok = rt.block_on(async {
            let Some(adapter) = instance
                .request_adapter(&iced::wgpu::RequestAdapterOptions::default())
                .await
                .ok()
            else {
                return false;
            };
            let Ok((device, queue)) = adapter
                .request_device(&iced::wgpu::DeviceDescriptor::default())
                .await
            else {
                return false;
            };
            let _module = device.create_shader_module(iced::wgpu::ShaderModuleDescriptor {
                label: Some("wgsl-validation-test"),
                source: iced::wgpu::ShaderSource::Wgsl(video_shader::SHADER_SOURCE.into()),
            });

            let w = 128u32;
            let h = 64u32;
            let y_plane = vec![200u8; (w * h) as usize];
            let mut uv_plane = vec![0u8; (w * (h / 2)) as usize];
            for chunk in uv_plane.chunks_exact_mut(2) {
                chunk[0] = 80;
                chunk[1] = 210;
            }
            let frame = airhand_controller::DecodedFrame {
                seq: 1,
                stream: 0,
                pts_us: 16_666,
                color_space: airhand_controller::ColorSpace::Bt709Limited,
                data: airhand_controller::FrameData::Cpu(airhand_controller::CpuPlanes {
                    format: airhand_controller::PixelFormat::Nv12,
                    width: w,
                    height: h,
                    y_plane,
                    y_stride: w,
                    uv_plane,
                    uv_stride: w,
                }),
            };

            let pixels = video_shader::VideoGpuPipeline::render_nv12_offscreen(
                &device, &queue, &frame, 128, 128, 0.35,
            );

            let top_idx = (4 * 128 + 64) * 4;
            assert_eq!(&pixels[top_idx..top_idx + 4], &[5, 15, 29, 255]);

            let mid_idx = (64 * 128 + 64) * 4;
            let r = pixels[mid_idx];
            let g = pixels[mid_idx + 1];
            let b = pixels[mid_idx + 2];
            let a = pixels[mid_idx + 3];
            assert!(
                r > 200,
                "expected bright red channel from NV12->RGB, got ({r},{g},{b},{a})"
            );
            assert_eq!(a, 255);
            true
        });
        assert!(
            ok,
            "expected a wgpu adapter to validate and render remote_video.wgsl"
        );
    }
}
