//! 控制端音频解码（Opus 48kHz 立体声）、抖动缓冲、AVSync 时钟与 `cpal` 低延迟播放。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};

use airhand_proto::media::{AUDIO_CHANNELS, AUDIO_FRAME_MS, AUDIO_SAMPLE_RATE, AudioHeader};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use opus::{Channels, Decoder as OpusDecoder};
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};
use tracing::{debug, warn};

/// 单包 20ms 48kHz 立体声 PCM 采样点数（960 * 2 = 1920）。
pub const SAMPLES_PER_FRAME: usize =
    (AUDIO_SAMPLE_RATE as usize * AUDIO_FRAME_MS as usize / 1000) * AUDIO_CHANNELS as usize;

/// 环形缓冲容量：200ms 48kHz 立体声，防止突发网络抖动时溢出，同时保持极低延迟上限。
const RING_CAPACITY_SAMPLES: usize = SAMPLES_PER_FRAME * 10;

/// 音画同步状态（以音频时钟为基准）。
#[derive(Debug, Default)]
pub struct AvSyncClock {
    audio_capture_us: AtomicU64,
    video_capture_us: AtomicU64,
    /// 最新测得的音画偏移（毫秒，正数表示画面领先声音）
    drift_ms: AtomicI64,
}

impl AvSyncClock {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn record_audio(&self, capture_us: u64) {
        self.audio_capture_us.store(capture_us, Ordering::Release);
        self.update_drift();
    }

    pub fn record_video(&self, capture_us: u64) {
        self.video_capture_us.store(capture_us, Ordering::Release);
        self.update_drift();
    }

    pub fn drift_ms(&self) -> i64 {
        self.drift_ms.load(Ordering::Acquire)
    }

    fn update_drift(&self) {
        let a = self.audio_capture_us.load(Ordering::Acquire);
        let v = self.video_capture_us.load(Ordering::Acquire);
        if a > 0 && v > 0 {
            let diff_us = (v as i128) - (a as i128);
            self.drift_ms
                .store((diff_us / 1000) as i64, Ordering::Release);
        }
    }
}

/// Opus 解码与丢包补偿（PLC）抖动处理器。
pub struct AudioDecoderPipeline {
    opus: OpusDecoder,
    last_seq: Option<u32>,
    pcm_scratch: Vec<f32>,
    clock: Arc<AvSyncClock>,
}

impl AudioDecoderPipeline {
    pub fn new(clock: Arc<AvSyncClock>) -> Result<Self, opus::Error> {
        let opus = OpusDecoder::new(AUDIO_SAMPLE_RATE, Channels::Stereo)?;
        Ok(Self {
            opus,
            last_seq: None,
            pcm_scratch: vec![0.0f32; SAMPLES_PER_FRAME * 2],
            clock,
        })
    }

    pub fn reset(&mut self) {
        self.last_seq = None;
    }

    /// 解码一个音频包（含静音恢复与缺失包 PLC），将 48kHz 立体声 f32 PCM 追加到 `out`。
    pub fn push(&mut self, header: AudioHeader, payload: &[u8], out: &mut Vec<f32>) -> usize {
        if header.start {
            self.last_seq = None;
        }

        let mut produced = 0usize;

        if let Some(prev) = self.last_seq {
            let diff = header.seq.wrapping_sub(prev);
            if diff == 0 || diff > 0x8000_0000 {
                // 重复包或乱序迟到包，丢弃
                return 0;
            }
            if diff > 1 {
                // 丢失 1~3 包时执行 Opus PLC，超过 3 包说明大段断流，直接跳过避免累积延迟
                let plc_frames = (diff - 1).min(3);
                for _ in 0..plc_frames {
                    if let Ok(samples_per_ch) =
                        self.opus
                            .decode_float(&[], &mut self.pcm_scratch[..SAMPLES_PER_FRAME], false)
                    {
                        let n = samples_per_ch * AUDIO_CHANNELS as usize;
                        out.extend_from_slice(&self.pcm_scratch[..n]);
                        produced += n;
                    }
                }
            }
        }

        if let Ok(samples_per_ch) = self
            .opus
            .decode_float(payload, &mut self.pcm_scratch, false)
        {
            let n = samples_per_ch * AUDIO_CHANNELS as usize;
            out.extend_from_slice(&self.pcm_scratch[..n]);
            produced += n;
            self.last_seq = Some(header.seq);
            self.clock.record_audio(header.capture_us);
        }

        produced
    }
}

/// 跨平台 `cpal` + 无锁 SPSC 环形缓冲低延迟音频播放器。
pub struct AudioPlayer {
    decoder: AudioDecoderPipeline,
    producer: Option<HeapProd<f32>>,
    _stream: Option<cpal::Stream>,
    muted: Arc<AtomicBool>,
    scratch: Vec<f32>,
}

// `cpal::Stream` 在各平台上的生命周期仅由主控制会话持有；我们不跨线程并发访问它。
unsafe impl Send for AudioPlayer {}

impl AudioPlayer {
    /// 创建播放器；若系统无可用音频输出设备（如无头测试环境），自动降级为仅解码不发声。
    pub fn new(clock: Arc<AvSyncClock>) -> Result<Self, opus::Error> {
        let decoder = AudioDecoderPipeline::new(clock)?;
        let muted = Arc::new(AtomicBool::new(false));
        let (producer, stream) = match start_cpal_stream(muted.clone()) {
            Ok((prod, s)) => (Some(prod), Some(s)),
            Err(e) => {
                warn!("audio output unavailable (running in silent mode): {e}");
                (None, None)
            }
        };

        Ok(Self {
            decoder,
            producer,
            _stream: stream,
            muted,
            scratch: Vec::with_capacity(SAMPLES_PER_FRAME * 4),
        })
    }

    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Release);
    }

    pub fn reset(&mut self) {
        self.decoder.reset();
    }

    /// 喂入一个媒体层音频包，解码后写入无锁环形缓冲。
    pub fn push_packet(&mut self, header: AudioHeader, payload: &[u8]) -> usize {
        self.scratch.clear();
        let n = self.decoder.push(header, payload, &mut self.scratch);
        if n > 0 {
            if let Some(prod) = self.producer.as_mut() {
                if prod.vacant_len() < n {
                    debug!("audio ring buffer saturated; trimming input to available space");
                }
                let _ = prod.push_slice(&self.scratch);
            }
        }
        n
    }
}

fn start_cpal_stream(
    muted: Arc<AtomicBool>,
) -> anyhow::Result<(HeapProd<f32>, cpal::Stream)> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| anyhow::anyhow!("no default audio output device"))?;

    let default_cfg = device.default_output_config()?;
    let channels = default_cfg.channels() as usize;
    let preferred_config = cpal::StreamConfig {
        channels: default_cfg.channels(),
        sample_rate: cpal::SampleRate(AUDIO_SAMPLE_RATE),
        buffer_size: cpal::BufferSize::Default,
    };

    let rb = HeapRb::<f32>::new(RING_CAPACITY_SAMPLES);
    let (prod, cons) = rb.split();
    let err_fn = |err| warn!("cpal audio output error: {err}");

    let cons_cell = std::sync::Arc::new(std::sync::Mutex::new(Some(cons)));
    let cons_for_48k = cons_cell.clone();
    let muted_48k = muted.clone();

    let stream = match device.build_output_stream(
        &preferred_config,
        move |data: &mut [f32], _| {
            if let Ok(mut guard) = cons_for_48k.try_lock() {
                if let Some(cons) = guard.as_mut() {
                    fill_output_f32(
                        data,
                        channels,
                        AUDIO_SAMPLE_RATE,
                        cons,
                        muted_48k.load(Ordering::Acquire),
                    );
                    return;
                }
            }
            data.fill(0.0);
        },
        err_fn,
        None,
    ) {
        Ok(s) => s,
        Err(first_err) => {
            // 部分设备不支持 48kHz，回退到设备默认采样率并实时线性重采样
            let fallback: cpal::StreamConfig = default_cfg.clone().into();
            let fallback_rate = fallback.sample_rate.0.max(8000);
            warn!(
                rate = fallback_rate,
                "48kHz audio output unavailable ({first_err}); falling back with resampling"
            );
            let mut cons = cons_cell
                .lock()
                .unwrap()
                .take()
                .ok_or_else(|| anyhow::anyhow!("audio consumer already taken"))?;
            device.build_output_stream(
                &fallback,
                move |data: &mut [f32], _| {
                    fill_output_f32(
                        data,
                        channels,
                        fallback_rate,
                        &mut cons,
                        muted.load(Ordering::Acquire),
                    );
                },
                err_fn,
                None,
            )?
        }
    };

    stream.play()?;
    Ok((prod, stream))
}

fn fill_output_f32(
    out: &mut [f32],
    device_channels: usize,
    device_sample_rate: u32,
    cons: &mut HeapCons<f32>,
    muted: bool,
) {
    let ch = device_channels.max(1);
    let src_ch = AUDIO_CHANNELS as usize;

    // 超过 120ms（6 帧）积压时主动丢弃最旧样本，避免播放延迟越积越大
    let max_backlog = SAMPLES_PER_FRAME * 6;
    let occupied = cons.occupied_len();
    if occupied > max_backlog {
        let drop_samples = ((occupied - SAMPLES_PER_FRAME * 2) / src_ch) * src_ch;
        cons.skip(drop_samples);
    }

    if muted {
        let out_frames = out.len() / ch;
        let src_frames = ((out_frames as u64 * AUDIO_SAMPLE_RATE as u64)
            / device_sample_rate.max(1) as u64) as usize;
        cons.skip(src_frames * src_ch);
        out.fill(0.0);
        return;
    }

    if device_sample_rate == AUDIO_SAMPLE_RATE {
        if ch == src_ch {
            let read = cons.pop_slice(out);
            if read < out.len() {
                out[read..].fill(0.0);
            }
            return;
        }
        for frame in out.chunks_mut(ch) {
            let l = cons.try_pop().unwrap_or(0.0);
            let r = cons.try_pop().unwrap_or(0.0);
            write_stereo_frame(frame, ch, l, r);
        }
        return;
    }

    // 非 48kHz 设备：按采样率比例抽取/插值消费 48kHz 立体声输入
    let step = AUDIO_SAMPLE_RATE as f64 / device_sample_rate.max(1) as f64;
    let mut pos = 0.0f64;
    let mut consumed = 0usize;
    let mut cur = (
        cons.try_pop().unwrap_or(0.0),
        cons.try_pop().unwrap_or(0.0),
    );
    for frame in out.chunks_mut(ch) {
        let target_idx = pos as usize;
        while consumed < target_idx {
            cur = (
                cons.try_pop().unwrap_or(0.0),
                cons.try_pop().unwrap_or(0.0),
            );
            consumed += 1;
        }
        write_stereo_frame(frame, ch, cur.0, cur.1);
        pos += step;
    }
}

#[inline]
fn write_stereo_frame(frame: &mut [f32], device_channels: usize, l: f32, r: f32) {
    if device_channels == 1 {
        frame[0] = (l + r) * 0.5;
    } else {
        frame[0] = l;
        frame[1] = r;
        for ch in &mut frame[2..] {
            *ch = 0.0;
        }
    }
}
