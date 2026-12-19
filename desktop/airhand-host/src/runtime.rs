//! UI 无关的被控端运行时封装：供 Iced GUI、托盘或无头进程直接驱动，不依赖任何 Tauri/WebView 类型。

use std::sync::Arc;

use tokio::sync::{mpsc, watch};
use tracing::info;

use crate::host::{HostCmd, HostCode, HostService};
use crate::status::{self, AppStatus, StatusHub};

/// 对配对的操作
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingCmd {
    /// 换一个配对码（暂停了的配对随之恢复）
    NewCode,
    /// 忘掉所有配对过的控制端
    Forget,
}

/// 被控端事件接收器（替代原 Tauri `app.emit`）。
///
/// * `airhand-gui` 可使用 [`ChannelEventSink`] 将事件接入 Iced `Subscription`；
/// * `headless_host` 或集成测试可使用 [`LogEventSink`] 直接输出日志。
pub trait HostEventSink: Send + Sync + 'static {
    fn on_status_changed(&self, status: AppStatus);
}

/// 基于 `tokio::sync::mpsc::UnboundedSender` 的事件接收器，便于直接接入 Iced `Subscription`。
#[derive(Clone)]
pub struct ChannelEventSink {
    tx: mpsc::UnboundedSender<AppStatus>,
}

impl ChannelEventSink {
    pub fn new() -> (Self, mpsc::UnboundedReceiver<AppStatus>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Self { tx }, rx)
    }
}

impl HostEventSink for ChannelEventSink {
    fn on_status_changed(&self, status: AppStatus) {
        let _ = self.tx.send(status);
    }
}

/// 将状态变化输出到 tracing 日志的默认接收器（适合无头运行与测试）。
#[derive(Debug, Default, Clone, Copy)]
pub struct LogEventSink;

impl HostEventSink for LogEventSink {
    fn on_status_changed(&self, status: AppStatus) {
        info!(
            server = ?status.host.server,
            code = ?status.host.code,
            pairing = ?status.host.pairing,
            controllers = status.host.controllers.len(),
            "host status changed"
        );
    }
}

/// 被控端运行位置
pub enum Hosting {
    /// 在本进程内运行
    InProcess(HostService),
    /// Windows 为所有用户安装：系统服务模式，通过命名管道通信
    #[cfg(windows)]
    Service(crate::winsvc::ipc::AgentLink),
}

impl Hosting {
    pub fn send(&self, cmd: HostCmd) {
        match self {
            Hosting::InProcess(h) => h.send(cmd),
            #[cfg(windows)]
            Hosting::Service(link) => link.send(match cmd {
                HostCmd::KickAll => crate::winsvc::ipc::ToAgent::KickAll,
                HostCmd::NewCode => crate::winsvc::ipc::ToAgent::NewCode,
            }),
        }
    }

    pub fn set_lock_on_end(&self, hub: &StatusHub, on: bool) {
        match self {
            Hosting::InProcess(_) => {
                let hub = hub.clone();
                std::thread::spawn(move || crate::host::set_lock_on_end(&hub, on));
            }
            #[cfg(windows)]
            Hosting::Service(link) => {
                link.send(crate::winsvc::ipc::ToAgent::SetLockOnEnd { on })
            }
        }
    }

    pub fn set_remote_terminal(&self, hub: &StatusHub, on: bool) {
        match self {
            Hosting::InProcess(_) => {
                let hub = hub.clone();
                std::thread::spawn(move || crate::host::terminal::save_allowed(&hub, on));
            }
            #[cfg(windows)]
            Hosting::Service(link) => {
                link.send(crate::winsvc::ipc::ToAgent::SetRemoteTerminal { on })
            }
        }
    }

    pub fn set_prevent_sleep(&self, hub: &StatusHub, on: bool) {
        match self {
            Hosting::InProcess(_) => {
                let hub = hub.clone();
                std::thread::spawn(move || crate::host::set_prevent_sleep(&hub, on));
            }
            #[cfg(windows)]
            Hosting::Service(_) => {}
        }
    }

    pub fn pairing(&self, cmd: PairingCmd) {
        match self {
            Hosting::InProcess(h) => {
                let gate = h.gate().clone();
                std::thread::spawn(move || match cmd {
                    PairingCmd::NewCode => gate.new_pairing_code(),
                    PairingCmd::Forget => gate.forget_paired(),
                });
            }
            #[cfg(windows)]
            Hosting::Service(link) => link.send(match cmd {
                PairingCmd::NewCode => crate::winsvc::ipc::ToAgent::NewPairingCode,
                PairingCmd::Forget => crate::winsvc::ipc::ToAgent::ForgetPaired,
            }),
        }
    }
}

/// 顶层被控端运行时句柄，持有状态中心与本进程/服务模式被控端。
pub struct HostRuntime {
    hub: StatusHub,
    hosting: Hosting,
    _watcher: Option<tokio::task::JoinHandle<()>>,
}

impl HostRuntime {
    /// 启动本进程被控端（可选绑定事件接收器；须在 Tokio runtime 内调用）。
    pub fn start_in_process(
        code: HostCode,
        sink: Option<Arc<dyn HostEventSink>>,
    ) -> Self {
        let hub = status::new_hub();
        let watcher = sink.map(|s| spawn_watcher(hub.subscribe(), s));
        let host = HostService::start(hub.clone(), code);
        Self {
            hub,
            hosting: Hosting::InProcess(host),
            _watcher: watcher,
        }
    }

    /// 获取状态中心句柄。
    pub fn hub(&self) -> &StatusHub {
        &self.hub
    }

    /// 订阅状态变化（`tokio::sync::watch::Receiver`）。
    pub fn subscribe(&self) -> watch::Receiver<AppStatus> {
        self.hub.subscribe()
    }

    /// 当前快照。
    pub fn status(&self) -> AppStatus {
        self.hub.borrow().clone()
    }

    pub fn send(&self, cmd: HostCmd) {
        self.hosting.send(cmd);
    }

    pub fn pairing(&self, cmd: PairingCmd) {
        self.hosting.pairing(cmd);
    }

    pub fn set_lock_on_end(&self, on: bool) {
        self.hosting.set_lock_on_end(&self.hub, on);
    }

    pub fn set_remote_terminal(&self, on: bool) {
        self.hosting.set_remote_terminal(&self.hub, on);
    }

    pub fn set_prevent_sleep(&self, on: bool) {
        self.hosting.set_prevent_sleep(&self.hub, on);
    }
}

impl Drop for HostRuntime {
    fn drop(&mut self) {
        if let Some(watcher) = self._watcher.take() {
            watcher.abort();
        }
    }
}

fn spawn_watcher(
    mut rx: watch::Receiver<AppStatus>,
    sink: Arc<dyn HostEventSink>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let snapshot = rx.borrow_and_update().clone();
            sink.on_status_changed(snapshot);
            if rx.changed().await.is_err() {
                break;
            }
        }
    })
}
