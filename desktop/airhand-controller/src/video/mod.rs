//! 跨平台视频解码抽象层、异常恢复与无锁最新帧槽位。

pub mod software;

#[cfg(windows)]
pub mod mf;
#[cfg(target_os = "macos")]
pub mod vt;
#[cfg(target_os = "linux")]
pub mod vaapi;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use airhand_proto::session::Codec;
use thiserror::Error;
use tracing::{info, warn};

/// 解码器支持的视频编码格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VideoCodec {
    H264,
    Hevc,
    Av1,
}

impl TryFrom<Codec> for VideoCodec {
    type Error = DecodeError;

    fn try_from(value: Codec) -> Result<Self, Self::Error> {
        match value {
            Codec::H264 => Ok(VideoCodec::H264),
            Codec::H265 => Ok(VideoCodec::Hevc),
            Codec::AV1 => Ok(VideoCodec::Av1),
            Codec::Unknown(id) => Err(DecodeError::UnsupportedCodec(format!("unknown({id})"))),
        }
    }
}

/// 解码输出像素格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    /// 8-bit 4:2:0 半平面（Y 平面 + 交错 UV 平面）
    Nv12,
    /// 10-bit HDR 4:2:0 半平面
    P010,
}

/// 色彩空间与范围（供 WGSL 片元着色器选择转换矩阵）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorSpace {
    #[default]
    Bt709Limited,
    Bt709Full,
    Bt601Limited,
    Bt2020Limited,
}

/// 阶段一：CPU 内存双平面帧（通过 `wgpu::Queue::write_texture` 上传）。
#[derive(Debug, Clone)]
pub struct CpuPlanes {
    pub format: PixelFormat,
    pub width: u32,
    pub height: u32,
    pub y_plane: Vec<u8>,
    pub y_stride: u32,
    pub uv_plane: Vec<u8>,
    pub uv_stride: u32,
}

/// 统一解码帧数据：兼容阶段一（CPU 双平面上传）与阶段二（GPU 零拷贝句柄）。
#[derive(Debug)]
pub enum FrameData {
    Cpu(CpuPlanes),
    #[cfg(target_os = "windows")]
    D3d11SharedHandle {
        handle: isize,
        width: u32,
        height: u32,
        format: PixelFormat,
    },
    #[cfg(target_os = "macos")]
    IoSurface {
        surface_ptr: usize,
        width: u32,
        height: u32,
        format: PixelFormat,
    },
    #[cfg(target_os = "linux")]
    DmaBuf {
        fd: std::os::fd::OwnedFd,
        modifier: u64,
        width: u32,
        height: u32,
        format: PixelFormat,
    },
}

/// 一帧已解码的视频画面。
#[derive(Debug)]
pub struct DecodedFrame {
    pub seq: u32,
    pub stream: u8,
    pub pts_us: u64,
    pub color_space: ColorSpace,
    pub data: FrameData,
}

impl DecodedFrame {
    pub fn dimensions(&self) -> (u32, u32) {
        match &self.data {
            FrameData::Cpu(p) => (p.width, p.height),
            #[cfg(target_os = "windows")]
            FrameData::D3d11SharedHandle { width, height, .. } => (*width, *height),
            #[cfg(target_os = "macos")]
            FrameData::IoSurface { width, height, .. } => (*width, *height),
            #[cfg(target_os = "linux")]
            FrameData::DmaBuf { width, height, .. } => (*width, *height),
        }
    }
}

#[derive(Debug, Error)]
pub enum DecodeError {
    #[error("unsupported video codec: {0}")]
    UnsupportedCodec(String),
    #[error("decoder initialization failed: {0}")]
    InitFailed(String),
    #[error("bitstream corrupted or missing reference: {0}")]
    Corrupted(String),
    #[error("decoder internal error: {0}")]
    Internal(String),
}

/// 跨平台视频解码器统一接口。
pub trait VideoDecoder: Send {
    fn name(&self) -> &'static str;
    fn configure(&mut self, codec: VideoCodec, width: u32, height: u32) -> Result<(), DecodeError>;
    fn decode(
        &mut self,
        packet: &[u8],
        seq: u32,
        stream: u8,
        pts_us: u64,
        is_keyframe: bool,
    ) -> Result<Vec<DecodedFrame>, DecodeError>;
    fn flush(&mut self);
    fn reset(&mut self) -> Result<(), DecodeError>;
}

/// 最新解码帧共享槽位：解码线程覆盖写入最新帧，渲染线程仅在 `generation()` 递增时上传纹理。
/// 彻底避免队列积压造成的延迟雪崩。
#[derive(Debug, Default)]
pub struct FrameSlot {
    generation: AtomicU64,
    latest: RwLock<Option<Arc<DecodedFrame>>>,
}

impl FrameSlot {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// 写入最新解码帧并返回递增后的版本号。
    pub fn store(&self, frame: DecodedFrame) -> u64 {
        let mut guard = self.latest.write().unwrap();
        *guard = Some(Arc::new(frame));
        self.generation.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// 清空槽位（会话断开或重连时调用）。
    pub fn clear(&self) {
        let mut guard = self.latest.write().unwrap();
        *guard = None;
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    /// 无锁读取当前帧版本号，供 WGSL Shader 判断是否需要重新上传纹理。
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// 获取最新一帧的只读引用及其版本号。
    pub fn latest(&self) -> (u64, Option<Arc<DecodedFrame>>) {
        let generation = self.generation.load(Ordering::Acquire);
        let frame = self.latest.read().unwrap().clone();
        (generation, frame)
    }
}

/// 单帧解码结果：附带是否需要向被控端请求关键帧（PLI/IDR）。
pub struct DecodeOutcome {
    pub frames: Vec<DecodedFrame>,
    pub request_keyframe: bool,
}

/// 带自动硬件/软件回退与异常恢复的视频解码管线。
pub struct DecoderPipeline {
    decoder: Option<Box<dyn VideoDecoder>>,
    codec: Option<VideoCodec>,
    width: u32,
    height: u32,
    prefer_hardware: bool,
    awaiting_keyframe: bool,
    consecutive_errors: u32,
}

impl DecoderPipeline {
    pub fn new(prefer_hardware: bool) -> Self {
        Self {
            decoder: None,
            codec: None,
            width: 0,
            height: 0,
            prefer_hardware,
            awaiting_keyframe: true,
            consecutive_errors: 0,
        }
    }

    pub fn decoder_name(&self) -> Option<&'static str> {
        self.decoder.as_deref().map(VideoDecoder::name)
    }

    pub fn reset(&mut self) {
        self.awaiting_keyframe = true;
        self.consecutive_errors = 0;
        if let Some(dec) = self.decoder.as_mut() {
            let _ = dec.reset();
        }
    }

    fn ensure_decoder(
        &mut self,
        codec: VideoCodec,
        width: u32,
        height: u32,
    ) -> Result<(), DecodeError> {
        let needs_recreate = self.decoder.is_none() || self.codec != Some(codec);
        if needs_recreate {
            let mut dec = create_decoder(codec, self.prefer_hardware)?;
            dec.configure(codec, width, height)?;
            info!(decoder = dec.name(), ?codec, width, height, "video decoder ready");
            self.decoder = Some(dec);
            self.codec = Some(codec);
            self.width = width;
            self.height = height;
            self.awaiting_keyframe = true;
            return Ok(());
        }

        if width > 0 && height > 0 && (self.width != width || self.height != height) {
            if let Some(dec) = self.decoder.as_mut() {
                dec.configure(codec, width, height)?;
            }
            self.width = width;
            self.height = height;
        }
        Ok(())
    }

    /// 输入一帧码流，返回解码帧列表及是否需要立即请求关键帧。
    pub fn push(
        &mut self,
        codec: VideoCodec,
        width: u32,
        height: u32,
        packet: &[u8],
        seq: u32,
        stream: u8,
        pts_us: u64,
        is_keyframe: bool,
    ) -> DecodeOutcome {
        if let Err(e) = self.ensure_decoder(codec, width, height) {
            warn!(?codec, "failed to create video decoder: {e}");
            self.awaiting_keyframe = true;
            return DecodeOutcome {
                frames: Vec::new(),
                request_keyframe: true,
            };
        }

        if self.awaiting_keyframe && !is_keyframe {
            // 等待下一个 IDR 关键帧，静默丢弃 P 帧避免花屏
            return DecodeOutcome {
                frames: Vec::new(),
                request_keyframe: false,
            };
        }

        let res = self
            .decoder
            .as_mut()
            .unwrap()
            .decode(packet, seq, stream, pts_us, is_keyframe);

        match res {
            Ok(frames) => {
                if is_keyframe || !frames.is_empty() {
                    self.awaiting_keyframe = false;
                }
                self.consecutive_errors = 0;
                DecodeOutcome {
                    frames,
                    request_keyframe: false,
                }
            }
            Err(e) => {
                self.consecutive_errors += 1;
                warn!(
                    seq,
                    stream,
                    errors = self.consecutive_errors,
                    "video decode error: {e}"
                );
                // 若当前是硬解且对 H.264 连续失败，自动降级到 OpenH264 软解
                if self.prefer_hardware
                    && codec == VideoCodec::H264
                    && self.consecutive_errors >= 3
                    && self.decoder_name() != Some("openh264-sw")
                {
                    warn!("hardware decoder failed repeatedly; falling back to openh264-sw");
                    self.prefer_hardware = false;
                    self.decoder = None;
                    if let Ok(mut sw) = software::SoftwareDecoder::new() {
                        if sw.configure(codec, width, height).is_ok() {
                            self.decoder = Some(Box::new(sw));
                        }
                    }
                } else if let Some(dec) = self.decoder.as_mut() {
                    let _ = dec.reset();
                }
                self.awaiting_keyframe = true;
                DecodeOutcome {
                    frames: Vec::new(),
                    request_keyframe: true,
                }
            }
        }
    }
}

/// 按平台优先创建原生硬解，失败时自动回退软解。
pub fn create_decoder(
    codec: VideoCodec,
    prefer_hardware: bool,
) -> Result<Box<dyn VideoDecoder>, DecodeError> {
    if prefer_hardware {
        #[cfg(windows)]
        match mf::MfDecoder::new(codec) {
            Ok(dec) => return Ok(Box::new(dec)),
            Err(e) => warn!(?codec, "Windows Media Foundation decoder unavailable: {e}"),
        }

        #[cfg(target_os = "macos")]
        match vt::VtDecoder::new(codec) {
            Ok(dec) => return Ok(Box::new(dec)),
            Err(e) => warn!(?codec, "macOS VideoToolbox decoder unavailable: {e}"),
        }

        #[cfg(target_os = "linux")]
        match vaapi::VaapiDecoder::new(codec) {
            Ok(dec) => return Ok(Box::new(dec)),
            Err(e) => warn!(?codec, "Linux VA-API decoder unavailable: {e}"),
        }
    }

    match codec {
        VideoCodec::H264 => Ok(Box::new(software::SoftwareDecoder::new()?)),
        other => Err(DecodeError::UnsupportedCodec(format!(
            "{other:?} has no software fallback yet"
        ))),
    }
}

/// 探测本机实际可用的视频解码格式（结果全局缓存，H.264 始终因 OpenH264 兜底而可用）。
pub fn supported_decode_codecs() -> Vec<Codec> {
    static CACHE: std::sync::OnceLock<Vec<Codec>> = std::sync::OnceLock::new();
    CACHE
        .get_or_init(|| {
            let mut list = vec![Codec::H264];
            if create_decoder(VideoCodec::Hevc, true).is_ok() {
                list.push(Codec::H265);
            }
            if create_decoder(VideoCodec::Av1, true).is_ok() {
                list.push(Codec::AV1);
            }
            info!(codecs = ?list, "detected local video decode codecs");
            list
        })
        .clone()
}

/// 将紧排或带 stride 的 I420 (Y, U, V) 转换为紧排 NV12 (Y, 交错 UV)。
pub(crate) fn i420_to_nv12(
    width: u32,
    height: u32,
    y_src: &[u8],
    y_stride: usize,
    u_src: &[u8],
    u_stride: usize,
    v_src: &[u8],
    v_stride: usize,
) -> CpuPlanes {
    let w = width as usize;
    let h = height as usize;
    let uv_w = w.div_ceil(2);
    let uv_h = h.div_ceil(2);

    let mut y_plane = vec![0u8; w * h];
    for row in 0..h {
        let src_start = row * y_stride;
        let dst_start = row * w;
        y_plane[dst_start..dst_start + w].copy_from_slice(&y_src[src_start..src_start + w]);
    }

    let uv_stride = uv_w * 2;
    let mut uv_plane = vec![0u8; uv_stride * uv_h];
    for row in 0..uv_h {
        let u_row = &u_src[row * u_stride..row * u_stride + uv_w];
        let v_row = &v_src[row * v_stride..row * v_stride + uv_w];
        let dst_row = &mut uv_plane[row * uv_stride..row * uv_stride + uv_stride];
        for col in 0..uv_w {
            dst_row[col * 2] = u_row[col];
            dst_row[col * 2 + 1] = v_row[col];
        }
    }

    CpuPlanes {
        format: PixelFormat::Nv12,
        width,
        height,
        y_plane,
        y_stride: w as u32,
        uv_plane,
        uv_stride: uv_stride as u32,
    }
}
