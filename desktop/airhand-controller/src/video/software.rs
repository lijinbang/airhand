//! OpenH264 跨平台软件解码器（全平台保底兜底，纯静态编译，零外部动态库依赖）。

use openh264::decoder::Decoder;
use openh264::formats::YUVSource;

use super::{
    ColorSpace, DecodeError, DecodedFrame, FrameData, VideoCodec, VideoDecoder, i420_to_nv12,
};

pub struct SoftwareDecoder {
    inner: Decoder,
}

impl SoftwareDecoder {
    pub fn new() -> Result<Self, DecodeError> {
        let inner = Decoder::new().map_err(|e| DecodeError::InitFailed(e.to_string()))?;
        Ok(Self { inner })
    }
}

impl VideoDecoder for SoftwareDecoder {
    fn name(&self) -> &'static str {
        "openh264-sw"
    }

    fn configure(
        &mut self,
        codec: VideoCodec,
        _width: u32,
        _height: u32,
    ) -> Result<(), DecodeError> {
        if codec != VideoCodec::H264 {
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
        _is_keyframe: bool,
    ) -> Result<Vec<DecodedFrame>, DecodeError> {
        if packet.is_empty() {
            return Ok(Vec::new());
        }
        let maybe_yuv = self
            .inner
            .decode(packet)
            .map_err(|e| DecodeError::Corrupted(e.to_string()))?;

        let Some(yuv) = maybe_yuv else {
            return Ok(Vec::new());
        };

        let (w, h) = yuv.dimensions();
        let (y_stride, u_stride, v_stride) = yuv.strides();
        let planes = i420_to_nv12(
            w as u32,
            h as u32,
            yuv.y(),
            y_stride,
            yuv.u(),
            u_stride,
            yuv.v(),
            v_stride,
        );

        Ok(vec![DecodedFrame {
            seq,
            stream,
            pts_us,
            color_space: ColorSpace::Bt709Limited,
            data: FrameData::Cpu(planes),
        }])
    }

    fn flush(&mut self) {
        let _ = self.inner.flush_remaining();
    }

    fn reset(&mut self) -> Result<(), DecodeError> {
        self.inner = Decoder::new().map_err(|e| DecodeError::InitFailed(e.to_string()))?;
        Ok(())
    }
}
