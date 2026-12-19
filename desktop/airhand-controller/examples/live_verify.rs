//! 真实跨端联调验证工具：从本机通过指定中转服务器连接远端被控端，验证 E2E 握手、视频硬解/软解帧输出与键鼠输入。
//! 用法：
//! `cargo run -p airhand-controller --example live_verify -- <server> <fp_hex> <code> <pairing>`

use std::time::{Duration, Instant};

use airhand_controller::input;
use airhand_controller::{
    ControllerEvent, FrameData, Identity, NativeController, QualitySettings, ServerState,
};

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter("info,quinn=warn")
        .init();

    let args: Vec<String> = std::env::args().collect();
    if args.len() < 5 {
        eprintln!("Usage: live_verify <server> <fp_hex> <code> <pairing>");
        std::process::exit(2);
    }
    let server = args[1].clone();
    let fp_hex = args[2].clone();
    let code = args[3].clone();
    let pairing = args[4].clone();

    let fp = airhand_link::net::parse_fingerprint(&fp_hex)
        .expect("parse fp")
        .expect("non-empty fp");

    let (controller, mut rx) = NativeController::start(
        server.clone(),
        Some(fp),
        "Windows-Native-Verify".into(),
        Identity::generate(),
        tokio::runtime::Handle::current(),
        true,
    );

    println!("Connecting to official relay {server} ...");
    let t0 = Instant::now();

    // 等待连上中转服务器
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            eprintln!("TIMEOUT waiting for relay server");
            std::process::exit(1);
        }
        if let Ok(Some(ev)) = tokio::time::timeout(rem, rx.recv()).await {
            if let ControllerEvent::ServerState(ServerState::Connected) = ev {
                println!(
                    "Relay Connected in {} ms!",
                    t0.elapsed().as_millis()
                );
                break;
            }
        }
    }

    // 发起连接 Linux 被控端
    let connect_start = Instant::now();
    controller.connect(
        code.clone(),
        Some(pairing),
        None,
        None,
        QualitySettings::default(),
        false,
    );

    let mut connected = false;
    let mut active_sid = 0u32;
    let mut active_slot: Option<std::sync::Arc<airhand_controller::FrameSlot>> = None;
    let mut frames_received = 0u32;
    let mut last_decoder = "-";
    let mut last_res = (0u32, 0u32);
    let mut sent_input = false;
    let test_end = Instant::now() + Duration::from_secs(18);

    while Instant::now() < test_end {
        let rem = test_end.saturating_duration_since(Instant::now());
        match tokio::time::timeout(rem.min(Duration::from_millis(500)), rx.recv()).await {
            Ok(Some(ControllerEvent::Connected { info, frame_slot, .. })) => {
                connected = true;
                active_sid = info.sid;
                active_slot = Some(frame_slot);
                println!(
                    "E2E CONNECTED in {} ms! host_name={} host_os={} safety={}",
                    connect_start.elapsed().as_millis(),
                    info.host_name,
                    info.host_os,
                    info.safety
                );
            }
            Ok(Some(ControllerEvent::ConnectFailed { code, failure })) => {
                eprintln!("CONNECT FAILED ({code}): {failure:?}");
                std::process::exit(1);
            }
            Ok(Some(ControllerEvent::VideoFrame {
                width,
                height,
                decoder,
                generation,
                ..
            })) => {
                frames_received += 1;
                last_decoder = decoder;
                last_res = (width, height);
                if frames_received == 1 {
                    println!(
                        "FIRST DECODED FRAME in {} ms! decoder={decoder} res={width}x{height} gen={generation}",
                        connect_start.elapsed().as_millis()
                    );
                    if let Some(slot) = &active_slot {
                        let (_, frame) = slot.latest();
                        if let Some(f) = frame {
                            if let FrameData::Cpu(planes) = &f.data {
                                let cx = (planes.width / 2) as usize;
                                let cy = (planes.height / 2) as usize;
                                let y = planes.y_plane[cy * planes.y_stride as usize + cx];
                                let uv_idx = (cy / 2) * planes.uv_stride as usize + (cx / 2) * 2;
                                let u = planes.uv_plane[uv_idx];
                                let v = planes.uv_plane[uv_idx + 1];
                                println!("Center NV12 pixel: Y={y}, U={u}, V={v}");
                            }
                        }
                    }
                }
                if !sent_input && connected {
                    controller.send_input(
                        active_sid,
                        vec![
                            input::mouse_move(0.5, 0.5, 0),
                            input::key("ShiftLeft", true),
                            input::key("ShiftLeft", false),
                        ],
                    );
                    sent_input = true;
                    println!("Sent MouseMove(0.5,0.5) + Key(ShiftLeft) to remote host.");
                }
                if frames_received >= 3 {
                    break;
                }
            }
            Ok(Some(ControllerEvent::SessionEvent { event, .. })) => {
                println!("SessionEvent: {event:?}");
            }
            _ => {}
        }
    }

    controller.disconnect_all();
    println!(
        "SUMMARY: connected={connected} frames={frames_received} decoder={last_decoder} res={}x{} input_sent={sent_input}",
        last_res.0, last_res.1
    );
    if !connected || frames_received == 0 {
        std::process::exit(1);
    }
}
