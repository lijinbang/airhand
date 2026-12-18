//! Airhand 纯 Rust 被控端内核（零 Tauri / WebView 依赖）。
//!
//! 承载屏幕采集、硬件编码、音频采集、键鼠/手柄注入、虚拟显示器、剪贴板与文件传输、
//! Windows 系统服务（`winsvc`）、macOS AWDL/登录项以及自动更新等全部底层能力。

// 最先声明：其它模块都要用到 `tr!`
#[macro_use]
pub mod i18n;

#[cfg(target_os = "macos")]
pub mod awdl;
pub mod clipboard;
pub mod clipfiles;
pub mod config;
pub mod devices;
#[cfg(test)]
mod e2e;
pub mod ephemeral;
pub mod host;
#[cfg(target_os = "macos")]
pub mod login_item;
pub mod runtime;
pub mod single_instance;
pub mod status;
pub mod sysinfo;
pub mod theme;
#[cfg(target_os = "macos")]
pub mod uninstall;
pub mod update;
#[cfg(windows)]
pub mod winsvc;

use std::sync::atomic::{AtomicBool, Ordering};

pub use runtime::{ChannelEventSink, HostEventSink, HostRuntime, Hosting, LogEventSink, PairingCmd};

/// 与 Tauri `async_runtime` 等价的轻量封装：
/// 若当前线程已在 Tokio runtime 中则复用，否则按需初始化全局多线程 runtime（例如 Windows 服务线程）。
pub mod async_runtime {
    use std::future::Future;
    use std::sync::OnceLock;

    pub use tokio::task::JoinHandle;

    fn fallback_runtime() -> &'static tokio::runtime::Runtime {
        static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
        RT.get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .thread_name("airhand-host-rt")
                .build()
                .expect("failed to build airhand-host tokio runtime")
        })
    }

    pub fn spawn<F>(future: F) -> JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => handle.spawn(future),
            Err(_) => fallback_runtime().spawn(future),
        }
    }
}

/// 登录时自动启动用的命令行参数：只在托盘里运行，不打开主窗口。
pub const BACKGROUND_ARG: &str = "--background";

/// 正在退出（或卸载）：不再弹提示（见 `clipfiles::macos` / `host::macos`）。
pub(crate) static EXITING: AtomicBool = AtomicBool::new(false);

/// 标记进程进入退出阶段，抑制后台弹窗。
pub fn set_exiting(exiting: bool) {
    EXITING.store(exiting, Ordering::Release);
}

/// Windows：开启每显示器 DPI 感知（Per-Monitor V2），避免坐标与物理像素错位。
pub fn enable_dpi_awareness() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::UI::HiDpi::{
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
        };
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

/// 菜单栏程序没有前台窗口，把选目录面板、提示和卸载确认带到用户面前。
#[cfg(target_os = "macos")]
pub(crate) fn front_panel(mtm: objc2::MainThreadMarker, window: &objc2_app_kit::NSWindow) {
    #[allow(deprecated)]
    objc2_app_kit::NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
    window.setLevel(objc2_app_kit::NSModalPanelWindowLevel);
}
