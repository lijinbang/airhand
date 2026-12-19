//! Airhand 纯 Rust 控制端内核（零 GUI 依赖）：
//!
//! * 直接进程内接入 [`airhand_link::controller::ControllerService`]；
//! * 平台原生低延迟视频解码（Windows Media Foundation / macOS VideoToolbox / Linux VA-API）+ OpenH264 软解兜底；
//! * Opus + `cpal` 无锁环形缓冲低延迟音频播放与 AVSync；
//! * `VideoFit` 画面适配与归一化输入映射。

pub mod audio;
pub mod input;
pub mod session;
pub mod video;

pub use airhand_link::ServerState;
pub use airhand_link::controller::{SessionEvent, SessionInfo};
pub use airhand_link::net::parse_fingerprint;
pub use airhand_link::secure::Identity;
pub use airhand_proto::session::{
    Annotation, Codec, DisplayInfo, InputEvent, MouseButton, PrivacyState, QualitySettings,
    SystemAction,
};

pub use audio::{AudioDecoderPipeline, AudioPlayer, AvSyncClock};
pub use input::VideoFit;
pub use session::{ConnectFailure, ControllerEvent, MediaSessionUi, NativeController};
pub use video::{
    ColorSpace, CpuPlanes, DecodeError, DecodedFrame, DecoderPipeline, FrameData, FrameSlot,
    PixelFormat, VideoCodec, VideoDecoder, supported_decode_codecs,
};

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::time::Duration;

    use airhand_link::controller::SessionUi;
    use airhand_proto::media::{AUDIO_SAMPLE_RATE, AudioHeader, VideoHeader};
    use airhand_proto::session::Codec;
    use openh264::encoder::Encoder as H264Encoder;
    use openh264::formats::YUVBuffer;
    use opus::{Application, Channels, Encoder as OpusEncoder};

    use super::*;

    /// 生成一帧测试用 H.264 Annex-B 码流（64×64 纯色/渐变 YUV）。
    fn encode_test_h264_frames(width: usize, height: usize, count: usize) -> Vec<Vec<u8>> {
        let mut enc = H264Encoder::new().expect("create openh264 encoder");
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let mut rgb = vec![0u8; width * height * 3];
            for y in 0..height {
                for x in 0..width {
                    let idx = (y * width + x) * 3;
                    rgb[idx] = ((x * 4 + i * 16) % 255) as u8;
                    rgb[idx + 1] = ((y * 4 + i * 8) % 255) as u8;
                    rgb[idx + 2] = 180;
                }
            }
            let yuv = YUVBuffer::from_rgb_source(openh264::formats::RgbSliceU8::new(
                &rgb,
                (width, height),
            ));
            let bitstream = enc.encode(&yuv).expect("encode h264 frame");
            out.push(bitstream.to_vec());
        }
        out
    }

    #[test]
    fn software_h264_roundtrip_produces_valid_nv12() {
        let frames = encode_test_h264_frames(128, 96, 3);
        let mut dec = video::software::SoftwareDecoder::new().unwrap();
        dec.configure(VideoCodec::H264, 128, 96).unwrap();

        let mut decoded_total = 0;
        for (i, pkt) in frames.iter().enumerate() {
            let res = dec
                .decode(pkt, i as u32, 0, (i as u64) * 16_666, i == 0)
                .unwrap();
            for f in res {
                decoded_total += 1;
                let FrameData::Cpu(planes) = f.data else {
                    panic!("expected CPU NV12 planes");
                };
                assert_eq!(planes.format, PixelFormat::Nv12);
                assert_eq!(planes.width, 128);
                assert_eq!(planes.height, 96);
                assert_eq!(planes.y_plane.len(), 128 * 96);
                assert_eq!(planes.uv_plane.len(), 128 * 48);
            }
        }
        assert!(decoded_total >= 1, "expected at least one decoded frame");
    }

    #[cfg(windows)]
    #[test]
    fn windows_mf_h264_decoder_roundtrip() {
        let frames = encode_test_h264_frames(128, 96, 4);
        let Ok(mut dec) = video::mf::MfDecoder::new(VideoCodec::H264) else {
            // Windows N/KN 等无 Media Foundation 环境直接跳过
            return;
        };
        dec.configure(VideoCodec::H264, 128, 96).unwrap();
        let mut decoded_total = 0;
        for (i, pkt) in frames.iter().enumerate() {
            let res = dec
                .decode(pkt, i as u32, 0, (i as u64) * 16_666, i == 0)
                .unwrap();
            for f in res {
                decoded_total += 1;
                let FrameData::Cpu(planes) = f.data else {
                    panic!("expected CPU NV12 planes");
                };
                assert_eq!(planes.format, PixelFormat::Nv12);
                assert_eq!(planes.width, 128);
                assert_eq!(planes.height, 96);
                assert_eq!(planes.y_plane.len(), 128 * 96);
                assert_eq!(planes.uv_plane.len(), 128 * 48);
            }
        }
        assert!(
            decoded_total >= 1,
            "MF decoder should output at least one NV12 frame"
        );
    }

    #[test]
    fn decoder_pipeline_waits_for_keyframe_and_recovers() {
        let frames = encode_test_h264_frames(64, 64, 2);
        let mut pipe = DecoderPipeline::new(false);

        // 尚未收到关键帧前，P 帧应被静默丢弃
        let o1 = pipe.push(VideoCodec::H264, 64, 64, &frames[1], 1, 0, 1000, false);
        assert!(o1.frames.is_empty());
        assert!(!o1.request_keyframe);

        // 收到关键帧后正常解码
        let o2 = pipe.push(VideoCodec::H264, 64, 64, &frames[0], 2, 0, 2000, true);
        assert!(!o2.frames.is_empty());
        assert!(!o2.request_keyframe);
    }

    #[test]
    fn audio_opus_roundtrip_with_plc_and_avsync() {
        let clock = AvSyncClock::new();
        let mut dec = AudioDecoderPipeline::new(clock.clone()).unwrap();
        let mut enc = OpusEncoder::new(AUDIO_SAMPLE_RATE, Channels::Stereo, Application::Audio)
            .unwrap();

        let pcm_in = vec![0.25f32; audio::SAMPLES_PER_FRAME];
        let mut encoded = vec![0u8; 512];
        let n = enc.encode_float(&pcm_in, &mut encoded).unwrap();
        let pkt = &encoded[..n];

        let mut pcm_out = Vec::new();
        let produced1 = dec.push(
            AudioHeader {
                seq: 1,
                start: true,
                capture_us: 100_000,
            },
            pkt,
            &mut pcm_out,
        );
        assert_eq!(produced1, audio::SAMPLES_PER_FRAME);

        // 模拟丢了 seq=2，收到 seq=3 应触发 1 帧 PLC + 1 帧正常解码
        pcm_out.clear();
        let produced2 = dec.push(
            AudioHeader {
                seq: 3,
                start: false,
                capture_us: 140_000,
            },
            pkt,
            &mut pcm_out,
        );
        assert_eq!(produced2, audio::SAMPLES_PER_FRAME * 2);

        clock.record_video(155_000);
        assert_eq!(clock.drift_ms(), 15);
    }

    #[test]
    fn video_fit_letterbox_and_normalized_coords() {
        // 16:9 视频放进 1000×1000 正方形视口 -> 上下黑边
        let fit = VideoFit::contain(1000.0, 1000.0, 1920, 1080);
        assert!((fit.x - 0.0).abs() < 0.01);
        assert!((fit.width - 1000.0).abs() < 0.01);
        assert!((fit.height - 562.5).abs() < 0.1);
        assert!((fit.y - 218.75).abs() < 0.1);

        let (cx, cy) = fit.to_normalized(500.0, 500.0).unwrap();
        assert!((cx - 0.5).abs() < 0.001);
        assert!((cy - 0.5).abs() < 0.001);

        // 黑边区域夹紧到 0..=1
        let (_, top_y) = fit.to_normalized(500.0, 0.0).unwrap();
        assert_eq!(top_y, 0.0);
    }

    #[test]
    fn media_session_ui_routes_video_and_acks() {
        let frames = encode_test_h264_frames(128, 96, 1);
        let sid = Arc::new(AtomicU32::new(7));
        let slot = FrameSlot::new();
        let avsync = AvSyncClock::new();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let acked = Arc::new(AtomicBool::new(false));
        let acked_c = acked.clone();

        let ui = MediaSessionUi::spawn(
            sid,
            slot.clone(),
            avsync,
            tx,
            true,
            Arc::new(move |s, stream, seq| {
                if s == 7 && stream == 0 && seq == 42 {
                    acked_c.store(true, Ordering::Release);
                }
            }),
            Arc::new(|_, _| {}),
        );

        let header = VideoHeader {
            seq: 42,
            stream: 0,
            key: true,
            codec: Codec::H264,
            width: 128,
            height: 96,
            capture_us: 500_000,
            reference: None,
        }
        .encode();
        let mut packet = Vec::with_capacity(header.len() + frames[0].len());
        packet.extend_from_slice(&header);
        packet.extend_from_slice(&frames[0]);

        ui.packet(packet).unwrap();
        assert!(acked.load(Ordering::Acquire), "video packet should be ACKed");

        // 等待后台解码线程产出 NV12 帧
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while slot.generation() == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(slot.generation() >= 1, "FrameSlot should receive decoded frame");
        let (_, frame) = slot.latest();
        let frame = frame.expect("decoded frame present");
        assert_eq!(frame.dimensions(), (128, 96));

        let ev = rx.try_recv().expect("VideoFrame event emitted");
        assert!(matches!(
            ev,
            ControllerEvent::VideoFrame {
                sid: 7,
                width: 128,
                height: 96,
                ..
            }
        ));
    }
}
