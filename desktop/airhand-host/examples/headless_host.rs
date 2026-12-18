//! 无界面被控端（零 Tauri 依赖，开发调试与验收用）：`cargo run --example headless_host`
use std::sync::Arc;

use airhand_host::host::HostCode;
use airhand_host::{HostRuntime, LogEventSink};

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter("info,quinn=warn")
        .init();
    // 和正式的被控端一样：双显卡电脑上桌面复制要找对显卡，在用到 DXGI 之前
    #[cfg(windows)]
    airhand_host::host::capture::ignore_gpu_preference();

    let runtime = HostRuntime::start_in_process(HostCode::default(), Some(Arc::new(LogEventSink)));
    let mut rx = runtime.subscribe();
    loop {
        let st = rx.borrow_and_update().clone();
        println!(
            "server: {:?} code: {:?} pairing: {:?} controllers: {:?}",
            st.host.server, st.host.code, st.host.pairing, st.host.controllers
        );
        if rx.changed().await.is_err() {
            break;
        }
    }
}
