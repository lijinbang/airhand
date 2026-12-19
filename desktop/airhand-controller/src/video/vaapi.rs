//! Linux 原生硬件视频解码器（基于系统 GStreamer：VA-API / NVDEC，与 `airhand-host::host::encoder::linux` 共用同一套运行时）。
//!
//! * 优先选择硬件解码插件（`vah264dec`/`nvh264dec`/`vah265dec`/`nvh265dec`/`vaav1dec`/`nvav1dec`），
//!   输出标准 NV12 `CpuPlanes`；
//! * 若系统缺少硬件插件或驱动，返回 `DecodeError::InitFailed`，由 `DecoderPipeline` 自动回退到 OpenH264 软解。

use std::sync::OnceLock;
use std::time::Duration;

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use gstreamer_video::VideoFrameExt;
use tracing::info;

use super::{
    ColorSpace, CpuPlanes, DecodeError, DecodedFrame, FrameData, PixelFormat, VideoCodec,
    VideoDecoder,
};

fn ensure_gst_init() -> Result<(), DecodeError> {
    static INIT: OnceLock<Result<(), String>> = OnceLock::new();
    match INIT.get_or_init(|| gst::init().map_err(|e| e.to_string())) {
        Ok(()) => Ok(()),
        Err(e) => Err(DecodeError::InitFailed(format!("gst::init failed: {e}"))),
    }
}

/// 按编码格式返回优先尝试的 GStreamer 硬件解码器工厂名列表。
fn candidate_factories(codec: VideoCodec) -> (&'static str, &'static str, &'static [&'static str]) {
    match codec {
        VideoCodec::H264 => (
            "video/x-h264,stream-format=byte-stream,alignment=au",
            "h264parse",
            &["vah264dec", "nvh264dec", "vaapih264dec"],
        ),
        VideoCodec::Hevc => (
            "video/x-h265,stream-format=byte-stream,alignment=au",
            "h265parse",
            &["vah265dec", "nvh265dec", "vaapih265dec"],
        ),
        VideoCodec::Av1 => (
            "video/x-av1,stream-format=obu-stream,alignment=tu",
            "av1parse",
            &["vaav1dec", "nvav1dec", "vaapiav1dec"],
        ),
    }
}

pub struct VaapiDecoder {
    codec: VideoCodec,
    factory_name: &'static str,
    pipeline: gst::Pipeline,
    appsrc: gst_app::AppSrc,
    appsink: gst_app::AppSink,
}

impl VaapiDecoder {
    pub fn new(codec: VideoCodec) -> Result<Self, DecodeError> {
        ensure_gst_init()?;
        let (in_caps_str, parser_name, factories) = candidate_factories(codec);

        let factory_name = factories
            .iter()
            .copied()
            .find(|name| gst::ElementFactory::find(name).is_some())
            .ok_or_else(|| {
                DecodeError::InitFailed(format!(
                    "no GStreamer hardware decoder plugin found for {codec:?}"
                ))
            })?;

        let (pipeline, appsrc, appsink) =
            build_pipeline(in_caps_str, parser_name, factory_name)?;

        info!(decoder = factory_name, ?codec, "Linux GStreamer hardware decoder initialized");
        Ok(Self {
            codec,
            factory_name,
            pipeline,
            appsrc,
            appsink,
        })
    }
}

fn build_pipeline(
    in_caps_str: &str,
    parser_name: &str,
    decoder_name: &str,
) -> Result<(gst::Pipeline, gst_app::AppSrc, gst_app::AppSink), DecodeError> {
    let pipeline = gst::Pipeline::new();
    let appsrc = gst_app::AppSrc::builder()
        .name("src")
        .is_live(true)
        .format(gst::Format::Time)
        .build();
    let in_caps: gst::Caps = in_caps_str
        .parse()
        .map_err(|e| DecodeError::InitFailed(format!("invalid input caps: {e}")))?;
    appsrc.set_caps(Some(&in_caps));

    let parser = gst::ElementFactory::make(parser_name)
        .build()
        .map_err(|e| DecodeError::InitFailed(format!("missing {parser_name}: {e}")))?;
    let decoder = gst::ElementFactory::make(decoder_name)
        .build()
        .map_err(|e| DecodeError::InitFailed(format!("missing {decoder_name}: {e}")))?;
    let convert = gst::ElementFactory::make("videoconvert")
        .build()
        .map_err(|e| DecodeError::InitFailed(format!("missing videoconvert: {e}")))?;

    let out_caps = gst_video::VideoCapsBuilder::new()
        .format(gst_video::VideoFormat::Nv12)
        .build();
    let appsink = gst_app::AppSink::builder()
        .name("sink")
        .caps(&out_caps)
        .sync(false)
        .max_buffers(2)
        .drop(true)
        .build();

    pipeline
        .add_many([
            appsrc.upcast_ref(),
            &parser,
            &decoder,
            &convert,
            appsink.upcast_ref(),
        ])
        .map_err(|e| DecodeError::InitFailed(format!("add_many: {e}")))?;
    gst::Element::link_many([
        appsrc.upcast_ref(),
        &parser,
        &decoder,
        &convert,
        appsink.upcast_ref(),
    ])
    .map_err(|e| DecodeError::InitFailed(format!("link_many: {e}")))?;

    pipeline
        .set_state(gst::State::Playing)
        .map_err(|e| DecodeError::InitFailed(format!("set_state(Playing): {e}")))?;

    Ok((pipeline, appsrc, appsink))
}

impl Drop for VaapiDecoder {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

impl VideoDecoder for VaapiDecoder {
    fn name(&self) -> &'static str {
        self.factory_name
    }

    fn configure(
        &mut self,
        codec: VideoCodec,
        _width: u32,
        _height: u32,
    ) -> Result<(), DecodeError> {
        if codec != self.codec {
            return Err(DecodeError::UnsupportedCodec(format!("{codec:?}")));
        }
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
        let mut buf = gst::Buffer::from_mut_slice(packet.to_vec());
        {
            let buf_mut = buf.get_mut().unwrap();
            buf_mut.set_pts(gst::ClockTime::from_useconds(pts_us));
            if !is_keyframe {
                buf_mut.set_flags(gst::BufferFlags::DELTA_UNIT);
            }
        }
        self.appsrc
            .push_buffer(buf)
            .map_err(|e| DecodeError::Corrupted(format!("appsrc push_buffer: {e}")))?;

        let mut frames = Vec::new();
        while let Some(sample) = self
            .appsink
            .try_pull_sample(gst::ClockTime::from_mseconds(if frames.is_empty() { 4 } else { 0 }))
        {
            let Some(caps) = sample.caps() else {
                continue;
            };
            let Ok(vinfo) = gst_video::VideoInfo::from_caps(caps) else {
                continue;
            };
            let Some(buffer) = sample.buffer() else {
                continue;
            };
            let Ok(vframe) = gst_video::VideoFrameRef::from_buffer_ref_readable(buffer, &vinfo)
            else {
                continue;
            };

            let w = vframe.width();
            let h = vframe.height();
            let y_stride_raw = vframe.plane_stride()[0];
            let uv_stride_raw = vframe.plane_stride()[1];
            if y_stride_raw <= 0 || uv_stride_raw <= 0 {
                continue;
            }
            let y_stride = y_stride_raw as usize;
            let uv_stride = uv_stride_raw as usize;
            let y_src = vframe
                .plane_data(0)
                .map_err(|e| DecodeError::Internal(format!("plane 0: {e}")))?;
            let uv_src = vframe
                .plane_data(1)
                .map_err(|e| DecodeError::Internal(format!("plane 1: {e}")))?;

            let w_us = w as usize;
            let h_us = h as usize;
            let uv_h = h.div_ceil(2) as usize;
            let uv_w_bytes = w.div_ceil(2) as usize * 2;
            if y_stride < w_us
                || uv_stride < uv_w_bytes
                || y_src.len() < (h_us.saturating_sub(1)) * y_stride + w_us
                || uv_src.len() < (uv_h.saturating_sub(1)) * uv_stride + uv_w_bytes
            {
                continue;
            }

            let mut y_plane = vec![0u8; w_us * h_us];
            for row in 0..h_us {
                let s = row * y_stride;
                let d = row * w_us;
                y_plane[d..d + w_us].copy_from_slice(&y_src[s..s + w_us]);
            }

            let mut uv_plane = vec![0u8; uv_w_bytes * uv_h];
            for row in 0..uv_h {
                let s = row * uv_stride;
                let d = row * uv_w_bytes;
                uv_plane[d..d + uv_w_bytes].copy_from_slice(&uv_src[s..s + uv_w_bytes]);
            }

            let frame_pts_us = buffer.pts().map(|t| t.useconds()).unwrap_or(pts_us);

            frames.push(DecodedFrame {
                seq,
                stream,
                pts_us: frame_pts_us,
                color_space: ColorSpace::Bt709Limited,
                data: FrameData::Cpu(CpuPlanes {
                    format: PixelFormat::Nv12,
                    width: w,
                    height: h,
                    y_plane,
                    y_stride: w,
                    uv_plane,
                    uv_stride: uv_w_bytes as u32,
                }),
            });
        }
        Ok(frames)
    }

    fn flush(&mut self) {
        let _ = self.appsrc.end_of_stream();
        let _ = self.pipeline.state(Some(gst::ClockTime::from_mseconds(200)));
    }

    fn reset(&mut self) -> Result<(), DecodeError> {
        let _ = self.pipeline.set_state(gst::State::Null);
        let (in_caps_str, parser_name, _) = candidate_factories(self.codec);
        let (pipeline, appsrc, appsink) =
            build_pipeline(in_caps_str, parser_name, self.factory_name)?;
        self.pipeline = pipeline;
        self.appsrc = appsrc;
        self.appsink = appsink;
        let _ = Duration::from_millis(0);
        Ok(())
    }
}
