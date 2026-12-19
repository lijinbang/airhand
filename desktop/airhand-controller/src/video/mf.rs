//! Windows Media Foundation 原生低延迟视频解码器（支持 H.264 / H.265 / AV1，输出 NV12）。
//!
//! * 通过 `MFTEnumEx` 优先选择硬件/同步 MFT；
//! * 启用 `CODECAPI_AVLowLatencyMode` 降低帧重排延迟；
//! * 阶段一输出 CPU NV12 双平面（供 `wgpu::Queue::write_texture` 上传），后续可无缝扩展 D3D11 共享句柄零拷贝。

use std::sync::OnceLock;

use tracing::debug;
use windows::Win32::Foundation::{E_NOTIMPL, S_OK};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::core::{GUID, Interface};

use super::{
    ColorSpace, CpuPlanes, DecodeError, DecodedFrame, FrameData, PixelFormat, VideoCodec,
    VideoDecoder,
};

fn subtype(codec: VideoCodec) -> GUID {
    match codec {
        VideoCodec::H264 => MFVideoFormat_H264,
        VideoCodec::Hevc => MFVideoFormat_HEVC,
        VideoCodec::Av1 => MFVideoFormat_AV1,
    }
}

fn mf_available() -> bool {
    static OK: OnceLock<bool> = OnceLock::new();
    *OK.get_or_init(|| unsafe {
        LoadLibraryExW(
            windows::core::w!("mfplat.dll"),
            None,
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
        .is_ok()
    })
}

fn ensure_mf_init() -> Result<(), DecodeError> {
    static MF: OnceLock<bool> = OnceLock::new();
    if !mf_available() {
        return Err(DecodeError::InitFailed("mfplat.dll is missing".into()));
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    if *MF.get_or_init(|| unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE).is_ok() }) {
        Ok(())
    } else {
        Err(DecodeError::InitFailed("MFStartup failed".into()))
    }
}

fn pack_u64(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | (lo as u64)
}

fn unpack_u64(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, v as u32)
}

/// Windows Media Foundation `IMFTransform` 解码器。
pub struct MfDecoder {
    codec: VideoCodec,
    transform: IMFTransform,
    /// 编码缓冲区对齐后的尺寸（用于计算 NV12 UV 平面起始行偏移）
    width: u32,
    height: u32,
    /// 实际可视显示尺寸（来自 `MF_MT_MINIMUM_DISPLAY_APERTURE`，如 1920x1080）
    display_width: u32,
    display_height: u32,
    stride: u32,
    streaming: bool,
    is_hardware: bool,
}

// `IMFTransform` 实例仅在单解码线程内独占使用（`VideoDecoder: Send`）。
unsafe impl Send for MfDecoder {}

impl MfDecoder {
    pub fn new(codec: VideoCodec) -> Result<Self, DecodeError> {
        ensure_mf_init()?;
        let (transform, is_hardware) = create_decoder_mft(codec)?;

        // 开启低延迟模式（忽略不支持该属性的解码器）
        unsafe {
            if let Ok(attrs) = transform.GetAttributes() {
                let _ = attrs.SetUINT32(&CODECAPI_AVLowLatencyMode, 1);
            }
        }

        let mut dec = Self {
            codec,
            transform,
            width: 0,
            height: 0,
            display_width: 0,
            display_height: 0,
            stride: 0,
            streaming: false,
            is_hardware,
        };
        dec.configure(codec, 1280, 720)?;
        Ok(dec)
    }

    fn set_input_type(&mut self, width: u32, height: u32) -> Result<(), DecodeError> {
        unsafe {
            let input_type: IMFMediaType = MFCreateMediaType()
                .map_err(|e| DecodeError::InitFailed(format!("MFCreateMediaType: {e}")))?;
            input_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| DecodeError::InitFailed(e.to_string()))?;
            input_type
                .SetGUID(&MF_MT_SUBTYPE, &subtype(self.codec))
                .map_err(|e| DecodeError::InitFailed(e.to_string()))?;
            if width > 0 && height > 0 {
                let _ = input_type.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height));
            }
            let _ = input_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32);
            self.transform
                .SetInputType(0, &input_type, 0)
                .map_err(|e| DecodeError::InitFailed(format!("SetInputType: {e}")))?;
        }
        Ok(())
    }

    fn select_nv12_output_type(&mut self) -> Result<(), DecodeError> {
        unsafe {
            let mut idx = 0u32;
            loop {
                let avail = match self.transform.GetOutputAvailableType(0, idx) {
                    Ok(t) => t,
                    Err(_) => break,
                };
                idx += 1;
                if let Ok(st) = avail.GetGUID(&MF_MT_SUBTYPE) {
                    if st == MFVideoFormat_NV12 {
                        self.transform
                            .SetOutputType(0, &avail, 0)
                            .map_err(|e| DecodeError::InitFailed(format!("SetOutputType: {e}")))?;
                        self.refresh_output_geometry()?;
                        return Ok(());
                    }
                }
            }
        }
        Err(DecodeError::InitFailed(
            "no NV12 output media type offered by MFT".into(),
        ))
    }

    fn refresh_output_geometry(&mut self) -> Result<(), DecodeError> {
        unsafe {
            let out_type = self
                .transform
                .GetOutputCurrentType(0)
                .map_err(|e| DecodeError::Internal(format!("GetOutputCurrentType: {e}")))?;
            let (w, h) = out_type
                .GetUINT64(&MF_MT_FRAME_SIZE)
                .map(unpack_u64)
                .unwrap_or((self.width.max(16), self.height.max(16)));
            let stride = out_type
                .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                .map(|s| (s as i32).unsigned_abs())
                .unwrap_or(w);

            // 读取真实可视区域（避免 1080p 被 16 字节对齐成 1088 导致底部绿条）
            let mut disp_w = w;
            let mut disp_h = h;
            let mut blob = [0u8; std::mem::size_of::<MFVideoArea>()];
            if out_type
                .GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut blob, None)
                .is_ok()
            {
                let area = std::ptr::read_unaligned(blob.as_ptr() as *const MFVideoArea);
                let aw = area.Area.cx.max(0) as u32;
                let ah = area.Area.cy.max(0) as u32;
                if aw > 0 && ah > 0 && aw <= w && ah <= h {
                    disp_w = aw;
                    disp_h = ah;
                }
            }

            self.width = w;
            self.height = h;
            self.display_width = disp_w;
            self.display_height = disp_h;
            self.stride = stride.max(w);
        }
        Ok(())
    }

    fn begin_streaming(&mut self) -> Result<(), DecodeError> {
        if self.streaming {
            return Ok(());
        }
        unsafe {
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
        }
        self.streaming = true;
        Ok(())
    }

    fn drain_outputs(
        &mut self,
        seq: u32,
        stream: u8,
        pts_us: u64,
    ) -> Result<Vec<DecodedFrame>, DecodeError> {
        let mut frames = Vec::new();
        loop {
            let info = unsafe {
                self.transform
                    .GetOutputStreamInfo(0)
                    .map_err(|e| DecodeError::Internal(format!("GetOutputStreamInfo: {e}")))?
            };
            let mft_provides = (info.dwFlags
                & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32
                    | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32))
                != 0;

            let sample = if mft_provides {
                None
            } else {
                let sample_size = info
                    .cbSize
                    .max(self.stride * (self.height + self.height.div_ceil(2)))
                    .max(4096);
                let s = unsafe {
                    let s = MFCreateSample()
                        .map_err(|e| DecodeError::Internal(format!("MFCreateSample: {e}")))?;
                    let b = MFCreateMemoryBuffer(sample_size).map_err(|e| {
                        DecodeError::Internal(format!("MFCreateMemoryBuffer: {e}"))
                    })?;
                    s.AddBuffer(&b)
                        .map_err(|e| DecodeError::Internal(format!("AddBuffer: {e}")))?;
                    s
                };
                Some(s)
            };

            let mut buffers = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: std::mem::ManuallyDrop::new(sample),
                dwStatus: 0,
                pEvents: std::mem::ManuallyDrop::new(None),
            }];
            let mut status = 0u32;

            let hr = unsafe { self.transform.ProcessOutput(0, &mut buffers, &mut status) };
            match hr {
                Ok(()) => {
                    let out_sample = unsafe { std::mem::ManuallyDrop::take(&mut buffers[0].pSample) };
                    unsafe {
                        let _ = std::mem::ManuallyDrop::take(&mut buffers[0].pEvents);
                    }
                    if let Some(sample) = out_sample {
                        if let Some(planes) = self.extract_nv12(&sample)? {
                            frames.push(DecodedFrame {
                                seq,
                                stream,
                                pts_us,
                                color_space: ColorSpace::Bt709Limited,
                                data: FrameData::Cpu(planes),
                            });
                        }
                    }
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                    unsafe {
                        let _ = std::mem::ManuallyDrop::take(&mut buffers[0].pSample);
                        let _ = std::mem::ManuallyDrop::take(&mut buffers[0].pEvents);
                    }
                    break;
                }
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    unsafe {
                        let _ = std::mem::ManuallyDrop::take(&mut buffers[0].pSample);
                        let _ = std::mem::ManuallyDrop::take(&mut buffers[0].pEvents);
                    }
                    debug!("MF decoder stream format changed; re-selecting NV12 output");
                    self.select_nv12_output_type()?;
                }
                Err(e) => {
                    unsafe {
                        let _ = std::mem::ManuallyDrop::take(&mut buffers[0].pSample);
                        let _ = std::mem::ManuallyDrop::take(&mut buffers[0].pEvents);
                    }
                    return Err(DecodeError::Corrupted(format!("ProcessOutput: {e}")));
                }
            }
        }
        Ok(frames)
    }

    fn extract_nv12(&self, sample: &IMFSample) -> Result<Option<CpuPlanes>, DecodeError> {
        let aligned_h = self.height as usize;
        let disp_w = self.display_width.min(self.width) as usize;
        let disp_h = self.display_height.min(self.height) as usize;
        if disp_w == 0 || disp_h == 0 || aligned_h == 0 {
            return Ok(None);
        }
        let disp_uv_h = disp_h.div_ceil(2);
        let uv_w_bytes = disp_w.div_ceil(2) * 2;
        unsafe {
            let buf = sample
                .ConvertToContiguousBuffer()
                .map_err(|e| DecodeError::Internal(format!("ConvertToContiguousBuffer: {e}")))?;

            // 优先使用 IMF2DBuffer 读取真实正步长（仅当 pitch > 0 且长度足够时使用，避免自底向上越界）
            if let Ok(buf2d) = buf.cast::<IMF2DBuffer>() {
                let mut ptr = std::ptr::null_mut();
                let mut pitch = 0i32;
                if buf2d.Lock2D(&mut ptr, &mut pitch).is_ok() {
                    let result = if pitch > 0 && !ptr.is_null() {
                        let stride = pitch as usize;
                        let needed = stride * (aligned_h + disp_uv_h);
                        let contig_ok = buf2d
                            .GetContiguousLength()
                            .map(|l| (l as usize) >= disp_w * (disp_h + disp_uv_h))
                            .unwrap_or(true);
                        if stride >= disp_w && stride >= uv_w_bytes && contig_ok {
                            let src = std::slice::from_raw_parts(ptr, needed);
                            Some(copy_nv12_from_strided(src, disp_w, disp_h, aligned_h, stride))
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    let _ = buf2d.Unlock2D();
                    if result.is_some() {
                        return Ok(result);
                    }
                }
            }

            let mut ptr = std::ptr::null_mut();
            let mut max_len = 0u32;
            let mut cur_len = 0u32;
            buf.Lock(&mut ptr, Some(&mut max_len), Some(&mut cur_len))
                .map_err(|e| DecodeError::Internal(format!("IMFMediaBuffer::Lock: {e}")))?;
            let len = cur_len as usize;
            let stride = self.stride.max(self.width) as usize;
            let result = if !ptr.is_null()
                && stride >= disp_w
                && stride >= uv_w_bytes
                && len >= stride * (aligned_h + disp_uv_h)
            {
                let src = std::slice::from_raw_parts(ptr, len);
                Some(copy_nv12_from_strided(src, disp_w, disp_h, aligned_h, stride))
            } else if !ptr.is_null() && len >= disp_w * (disp_h + disp_uv_h) {
                let src = std::slice::from_raw_parts(ptr, len);
                Some(copy_nv12_from_strided(src, disp_w, disp_h, disp_h, disp_w))
            } else {
                None
            };
            let _ = buf.Unlock();
            Ok(result)
        }
    }
}

fn copy_nv12_from_strided(
    src: &[u8],
    w: usize,
    h: usize,
    aligned_h: usize,
    stride: usize,
) -> CpuPlanes {
    let uv_h = h.div_ceil(2);
    let uv_w_bytes = w.div_ceil(2) * 2;
    let mut y_plane = vec![0u8; w * h];
    for row in 0..h {
        let s = row * stride;
        let d = row * w;
        y_plane[d..d + w].copy_from_slice(&src[s..s + w]);
    }
    let uv_base = stride * aligned_h;
    let mut uv_plane = vec![0u8; uv_w_bytes * uv_h];
    for row in 0..uv_h {
        let s = uv_base + row * stride;
        let d = row * uv_w_bytes;
        uv_plane[d..d + uv_w_bytes].copy_from_slice(&src[s..s + uv_w_bytes]);
    }
    CpuPlanes {
        format: PixelFormat::Nv12,
        width: w as u32,
        height: h as u32,
        y_plane,
        y_stride: w as u32,
        uv_plane,
        uv_stride: uv_w_bytes as u32,
    }
}

fn create_decoder_mft(codec: VideoCodec) -> Result<(IMFTransform, bool), DecodeError> {
    let input = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: subtype(codec),
    };
    let output = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_NV12,
    };

    // 先尝试同步 MFT（含 Microsoft 内置低延迟 H.264/HEVC 解码器），再尝试硬件 MFT
    for (flags, is_hw) in [
        (MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER, false),
        (MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER, true),
    ] {
        let mut pp: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        let res = unsafe {
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_DECODER,
                flags,
                Some(&input),
                Some(&output),
                &mut pp,
                &mut count,
            )
        };
        if res.is_err() || pp.is_null() || count == 0 {
            continue;
        }
        let slice = unsafe { std::slice::from_raw_parts_mut(pp, count as usize) };
        let mut found = None;
        for slot in slice.iter_mut() {
            if let Some(act) = slot.take() {
                if found.is_none() {
                    if let Ok(mft) = unsafe { act.ActivateObject::<IMFTransform>() } {
                        // 跳过未解锁的异步 MFT，确保同步 ProcessInput/ProcessOutput 可用
                        let is_async = unsafe {
                            mft.GetAttributes()
                                .and_then(|a| a.GetUINT32(&MF_TRANSFORM_ASYNC))
                                .unwrap_or(0)
                                != 0
                        };
                        if !is_async {
                            found = Some(mft);
                        }
                    }
                }
            }
        }
        unsafe {
            CoTaskMemFree(Some(pp as *const _));
        }
        if let Some(mft) = found {
            return Ok((mft, is_hw));
        }
    }

    Err(DecodeError::InitFailed(format!(
        "no synchronous Media Foundation decoder found for {codec:?}"
    )))
}

impl VideoDecoder for MfDecoder {
    fn name(&self) -> &'static str {
        if self.is_hardware {
            "mf-hw"
        } else {
            "mf-sync"
        }
    }

    fn configure(
        &mut self,
        codec: VideoCodec,
        width: u32,
        height: u32,
    ) -> Result<(), DecodeError> {
        if codec != self.codec {
            return Err(DecodeError::UnsupportedCodec(format!("{codec:?}")));
        }
        self.set_input_type(width, height)?;
        self.select_nv12_output_type()?;
        self.begin_streaming()?;
        Ok(())
    }

    fn decode(
        &mut self,
        packet: &[u8],
        seq: u32,
        stream: u8,
        pts_us: u64,
        is_keyframe: bool,
    ) -> Result<Vec<DecodedFrame>, DecodeError> {
        if packet.is_empty() {
            return Ok(Vec::new());
        }
        self.begin_streaming()?;

        let sample = unsafe {
            let s = MFCreateSample()
                .map_err(|e| DecodeError::Internal(format!("MFCreateSample: {e}")))?;
            let b = MFCreateMemoryBuffer(packet.len() as u32)
                .map_err(|e| DecodeError::Internal(format!("MFCreateMemoryBuffer: {e}")))?;
            let mut dst = std::ptr::null_mut();
            b.Lock(&mut dst, None, None)
                .map_err(|e| DecodeError::Internal(format!("Lock: {e}")))?;
            std::ptr::copy_nonoverlapping(packet.as_ptr(), dst, packet.len());
            b.Unlock()
                .map_err(|e| DecodeError::Internal(format!("Unlock: {e}")))?;
            b.SetCurrentLength(packet.len() as u32)
                .map_err(|e| DecodeError::Internal(format!("SetCurrentLength: {e}")))?;
            s.AddBuffer(&b)
                .map_err(|e| DecodeError::Internal(format!("AddBuffer: {e}")))?;
            // MF 时间单位是 100ns（1us = 10）
            let _ = s.SetSampleTime((pts_us as i64).saturating_mul(10));
            if is_keyframe {
                let _ = s.SetUINT32(&MFSampleExtension_CleanPoint, 1);
            }
            s
        };

        let input_res = unsafe { self.transform.ProcessInput(0, &sample, 0) };
        match input_res {
            Ok(()) => self.drain_outputs(seq, stream, pts_us),
            Err(e) if e.code() == MF_E_NOTACCEPTING => {
                let mut out = self.drain_outputs(seq, stream, pts_us)?;
                unsafe {
                    self.transform
                        .ProcessInput(0, &sample, 0)
                        .map_err(|e2| DecodeError::Corrupted(format!("ProcessInput retry: {e2}")))?;
                }
                out.extend(self.drain_outputs(seq, stream, pts_us)?);
                Ok(out)
            }
            Err(e) => Err(DecodeError::Corrupted(format!("ProcessInput: {e}"))),
        }
    }

    fn flush(&mut self) {
        unsafe {
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
        }
    }

    fn reset(&mut self) -> Result<(), DecodeError> {
        unsafe {
            let hr = self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            if let Err(e) = hr {
                if e.code() != E_NOTIMPL && e.code() != S_OK {
                    return Err(DecodeError::Internal(format!("flush: {e}")));
                }
            }
        }
        self.streaming = false;
        self.begin_streaming()
    }
}
