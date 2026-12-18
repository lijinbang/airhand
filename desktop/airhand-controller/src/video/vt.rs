//! macOS VideoToolbox 硬件解码器占位（当前自动回退到 OpenH264 软解，后续在 macOS 真机上接入 `VTDecompressionSession`）。

use super::{DecodeError, DecodedFrame, VideoCodec, VideoDecoder};

pub struct VtDecoder;

impl VtDecoder {
    pub fn new(codec: VideoCodec) -> Result<Self, DecodeError> {
        Err(DecodeError::InitFailed(format!(
            "VideoToolbox decoder for {codec:?} pending macOS bring-up"
        )))
    }
}

impl VideoDecoder for VtDecoder {
    fn name(&self) -> &'static str {
        "vt-hw"
    }

    fn configure(&mut self, _codec: VideoCodec, _width: u32, _height: u32) -> Result<(), DecodeError> {
        Err(DecodeError::InitFailed("unimplemented".into()))
    }

    fn decode(
        &mut self,
        _packet: &[u8],
        _seq: u32,
        _stream: u8,
        _pts_us: u64,
        _is_keyframe: bool,
    ) -> Result<Vec<DecodedFrame>, DecodeError> {
        Ok(Vec::new())
    }

    fn flush(&mut self) {}

    fn reset(&mut self) -> Result<(), DecodeError> {
        Ok(())
    }
}
