//! 跨平台系统托盘模块：
//! * Windows / macOS：使用 `tray-icon`（原生 Win32 `Shell_NotifyIconW` / AppKit `NSStatusItem`）；
//! * Linux：使用纯 Rust D-Bus `ksni`（StatusNotifierItem，兼容 Kylin UKUI / KDE / GNOME / Wayland，零 GTK 依赖）。

use airhand_host::status::AppStatus;

/// 用户点击托盘菜单或托盘图标触发的动作，通过 Iced `Subscription` 转成 `Message`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    ShowMain,
    OpenPopout,
    OpenTerminal,
    NewPairingCode,
    KickAll,
    ToggleLockOnEnd(bool),
    ToggleRemoteTerminal(bool),
    Quit,
}

/// 格式化托盘中展示的本机状态摘要（跨平台共用，便于单测）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraySummary {
    pub code_line: String,
    pub pairing_line: String,
    pub controllers_line: String,
    pub has_controllers: bool,
    pub lock_on_end: Option<bool>,
    pub remote_terminal: Option<bool>,
}

impl TraySummary {
    pub fn from_status(status: &AppStatus) -> Self {
        let code_line = match status.host.code {
            Some(c) => format!("Host Code: {:03} {:03} {:03}", c / 1_000_000, (c / 1_000) % 1_000, c % 1_000),
            None => format!("Host: {:?}", status.host.server),
        };
        let pairing_line = match &status.host.pairing {
            Some(p) if status.host.pairing_locked => format!("Pairing: {p} (Locked)"),
            Some(p) => format!("Pairing: {p}"),
            None => "Pairing: -".into(),
        };
        let n = status.host.controllers.len();
        let controllers_line = if n == 0 {
            "Controllers: none".into()
        } else {
            format!("Controllers: {n} active")
        };
        Self {
            code_line,
            pairing_line,
            controllers_line,
            has_controllers: n > 0,
            lock_on_end: status.host.lock_on_end,
            remote_terminal: status.host.remote_terminal,
        }
    }
}

/// 生成 32×32 RGBA8 托盘图标像素（蓝青色圆角徽章 + 白色菱形核心，无需外部图片路径）。
pub fn default_icon_rgba() -> (Vec<u8>, u32, u32) {
    let size = 32u32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let center = (size as f32 - 1.0) * 0.5;
    let radius = 14.5f32;
    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let dist = (dx * dx + dy * dy).sqrt();
            let idx = ((y * size + x) * 4) as usize;
            if dist <= radius {
                let manhattan = dx.abs() + dy.abs();
                if manhattan <= 6.5 && manhattan >= 3.2 {
                    // 白色核心环
                    rgba[idx] = 248;
                    rgba[idx + 1] = 250;
                    rgba[idx + 2] = 252;
                    rgba[idx + 3] = 255;
                } else {
                    // 蓝青渐变底色
                    let t = (y as f32 / size as f32).clamp(0.0, 1.0);
                    rgba[idx] = (14.0 + t * 24.0) as u8;
                    rgba[idx + 1] = (165.0 - t * 45.0) as u8;
                    rgba[idx + 2] = (233.0 - t * 20.0) as u8;
                    rgba[idx + 3] = 255;
                }
            }
        }
    }
    (rgba, size, size)
}

#[cfg(any(windows, target_os = "macos"))]
mod imp {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use airhand_host::status::AppStatus;
    use tokio::sync::mpsc;
    use tracing::warn;
    use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

    use super::{TrayAction, TraySummary, default_icon_rgba};

    const ID_SHOW: &str = "show_main";
    const ID_POPOUT: &str = "open_popout";
    const ID_TERMINAL: &str = "open_terminal";
    const ID_NEW_PAIRING: &str = "new_pairing";
    const ID_KICK_ALL: &str = "kick_all";
    const ID_LOCK_ON_END: &str = "lock_on_end";
    const ID_REMOTE_TERM: &str = "remote_terminal";
    const ID_QUIT: &str = "quit";

    pub struct SystemTray {
        _tray: TrayIcon,
        code_item: MenuItem,
        pairing_item: MenuItem,
        controllers_item: MenuItem,
        kick_item: MenuItem,
        lock_item: CheckMenuItem,
        term_item: CheckMenuItem,
        lock_state: Arc<AtomicBool>,
        term_state: Arc<AtomicBool>,
    }

    impl SystemTray {
        pub fn start() -> (Option<Self>, mpsc::UnboundedReceiver<TrayAction>) {
            let (tx, rx) = mpsc::unbounded_channel();

            let menu = Menu::new();
            let code_item = MenuItem::new("Host: Connecting…", false, None);
            let pairing_item = MenuItem::new("Pairing: -", false, None);
            let controllers_item = MenuItem::new("Controllers: none", false, None);

            let show_item = MenuItem::with_id(ID_SHOW, "Open Airhand", true, None);
            let popout_item = MenuItem::with_id(ID_POPOUT, "New Popout Window", true, None);
            let terminal_item = MenuItem::with_id(ID_TERMINAL, "Remote Terminal", true, None);

            let new_pairing_item =
                MenuItem::with_id(ID_NEW_PAIRING, "New Pairing Code", true, None);
            let kick_item = MenuItem::with_id(ID_KICK_ALL, "Disconnect All Controllers", false, None);
            let lock_item =
                CheckMenuItem::with_id(ID_LOCK_ON_END, "Lock Screen on End", true, false, None);
            let term_item =
                CheckMenuItem::with_id(ID_REMOTE_TERM, "Allow Remote Terminal", true, false, None);
            let quit_item = MenuItem::with_id(ID_QUIT, "Quit Airhand", true, None);

            let _ = menu.append_items(&[
                &code_item,
                &pairing_item,
                &controllers_item,
                &PredefinedMenuItem::separator(),
                &show_item,
                &popout_item,
                &terminal_item,
                &PredefinedMenuItem::separator(),
                &new_pairing_item,
                &kick_item,
                &lock_item,
                &term_item,
                &PredefinedMenuItem::separator(),
                &quit_item,
            ]);

            let (rgba, w, h) = default_icon_rgba();
            let icon = match Icon::from_rgba(rgba, w, h) {
                Ok(i) => i,
                Err(e) => {
                    warn!("failed to build tray icon: {e}");
                    return (None, rx);
                }
            };

            let tray = match TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_tooltip("Airhand")
                .with_icon(icon)
                .build()
            {
                Ok(t) => t,
                Err(e) => {
                    warn!("failed to create system tray: {e}");
                    return (None, rx);
                }
            };

            let lock_state = Arc::new(AtomicBool::new(false));
            let term_state = Arc::new(AtomicBool::new(false));

            // 后台线程监听菜单点击事件
            {
                let tx = tx.clone();
                let lock_state = lock_state.clone();
                let term_state = term_state.clone();
                let _ = std::thread::Builder::new()
                    .name("airhand-tray-menu".into())
                    .spawn(move || {
                        let receiver = MenuEvent::receiver();
                        while let Ok(ev) = receiver.recv() {
                            let id: &MenuId = ev.id();
                            let action = match id.as_ref() {
                                ID_SHOW => Some(TrayAction::ShowMain),
                                ID_POPOUT => Some(TrayAction::OpenPopout),
                                ID_TERMINAL => Some(TrayAction::OpenTerminal),
                                ID_NEW_PAIRING => Some(TrayAction::NewPairingCode),
                                ID_KICK_ALL => Some(TrayAction::KickAll),
                                ID_LOCK_ON_END => {
                                    let next = !lock_state.load(Ordering::Acquire);
                                    lock_state.store(next, Ordering::Release);
                                    Some(TrayAction::ToggleLockOnEnd(next))
                                }
                                ID_REMOTE_TERM => {
                                    let next = !term_state.load(Ordering::Acquire);
                                    term_state.store(next, Ordering::Release);
                                    Some(TrayAction::ToggleRemoteTerminal(next))
                                }
                                ID_QUIT => Some(TrayAction::Quit),
                                _ => None,
                            };
                            if let Some(a) = action {
                                if tx.send(a).is_err() {
                                    break;
                                }
                            }
                        }
                    });
            }

            // 后台线程监听左键单击/双击托盘图标唤起主窗口
            {
                let _ = std::thread::Builder::new()
                    .name("airhand-tray-click".into())
                    .spawn(move || {
                        let receiver = TrayIconEvent::receiver();
                        while let Ok(ev) = receiver.recv() {
                            if let TrayIconEvent::Click {
                                button: MouseButton::Left,
                                button_state: MouseButtonState::Up,
                                ..
                            } = ev
                            {
                                if tx.send(TrayAction::ShowMain).is_err() {
                                    break;
                                }
                            }
                        }
                    });
            }

            (
                Some(Self {
                    _tray: tray,
                    code_item,
                    pairing_item,
                    controllers_item,
                    kick_item,
                    lock_item,
                    term_item,
                    lock_state,
                    term_state,
                }),
                rx,
            )
        }

        pub fn update(&mut self, status: &AppStatus) {
            let summary = TraySummary::from_status(status);
            self.code_item.set_text(&summary.code_line);
            self.pairing_item.set_text(&summary.pairing_line);
            self.controllers_item.set_text(&summary.controllers_line);
            self.kick_item.set_enabled(summary.has_controllers);
            if let Some(on) = summary.lock_on_end {
                self.lock_state.store(on, Ordering::Release);
                self.lock_item.set_checked(on);
                self.lock_item.set_enabled(true);
            } else {
                self.lock_item.set_enabled(false);
            }
            if let Some(on) = summary.remote_terminal {
                self.term_state.store(on, Ordering::Release);
                self.term_item.set_checked(on);
                self.term_item.set_enabled(true);
            } else {
                self.term_item.set_enabled(false);
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use airhand_host::status::AppStatus;
    use ksni::blocking::TrayMethods;
    use tokio::sync::mpsc;
    use tracing::warn;

    use super::{TrayAction, TraySummary, default_icon_rgba};

    struct LinuxTray {
        summary: TraySummary,
        tx: mpsc::UnboundedSender<TrayAction>,
    }

    impl ksni::Tray for LinuxTray {
        fn id(&self) -> String {
            "app.airhand.client".into()
        }

        fn title(&self) -> String {
            "Airhand".into()
        }

        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            let (rgba, w, h) = default_icon_rgba();
            // ksni 需要 ARGB32 大端字节序
            let mut argb = Vec::with_capacity(rgba.len());
            for px in rgba.chunks_exact(4) {
                argb.push(px[3]);
                argb.push(px[0]);
                argb.push(px[1]);
                argb.push(px[2]);
            }
            vec![ksni::Icon {
                width: w as i32,
                height: h as i32,
                data: argb,
            }]
        }

        fn activate(&mut self, _x: i32, _y: i32) {
            let _ = self.tx.send(TrayAction::ShowMain);
        }

        fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
            use ksni::menu::*;
            let lock_checked = self.summary.lock_on_end.unwrap_or(false);
            let term_checked = self.summary.remote_terminal.unwrap_or(false);
            vec![
                StandardItem {
                    label: self.summary.code_line.clone(),
                    enabled: false,
                    ..Default::default()
                }
                .into(),
                StandardItem {
                    label: self.summary.pairing_line.clone(),
                    enabled: false,
                    ..Default::default()
                }
                .into(),
                StandardItem {
                    label: self.summary.controllers_line.clone(),
                    enabled: false,
                    ..Default::default()
                }
                .into(),
                MenuItem::Separator,
                StandardItem {
                    label: "Open Airhand".into(),
                    activate: Box::new(|this: &mut Self| {
                        let _ = this.tx.send(TrayAction::ShowMain);
                    }),
                    ..Default::default()
                }
                .into(),
                StandardItem {
                    label: "New Popout Window".into(),
                    activate: Box::new(|this: &mut Self| {
                        let _ = this.tx.send(TrayAction::OpenPopout);
                    }),
                    ..Default::default()
                }
                .into(),
                StandardItem {
                    label: "Remote Terminal".into(),
                    activate: Box::new(|this: &mut Self| {
                        let _ = this.tx.send(TrayAction::OpenTerminal);
                    }),
                    ..Default::default()
                }
                .into(),
                MenuItem::Separator,
                StandardItem {
                    label: "New Pairing Code".into(),
                    activate: Box::new(|this: &mut Self| {
                        let _ = this.tx.send(TrayAction::NewPairingCode);
                    }),
                    ..Default::default()
                }
                .into(),
                StandardItem {
                    label: "Disconnect All Controllers".into(),
                    enabled: self.summary.has_controllers,
                    activate: Box::new(|this: &mut Self| {
                        let _ = this.tx.send(TrayAction::KickAll);
                    }),
                    ..Default::default()
                }
                .into(),
                CheckmarkItem {
                    label: "Lock Screen on End".into(),
                    enabled: self.summary.lock_on_end.is_some(),
                    checked: lock_checked,
                    activate: Box::new(move |this: &mut Self| {
                        let _ = this.tx.send(TrayAction::ToggleLockOnEnd(!lock_checked));
                    }),
                    ..Default::default()
                }
                .into(),
                CheckmarkItem {
                    label: "Allow Remote Terminal".into(),
                    enabled: self.summary.remote_terminal.is_some(),
                    checked: term_checked,
                    activate: Box::new(move |this: &mut Self| {
                        let _ = this
                            .tx
                            .send(TrayAction::ToggleRemoteTerminal(!term_checked));
                    }),
                    ..Default::default()
                }
                .into(),
                MenuItem::Separator,
                StandardItem {
                    label: "Quit Airhand".into(),
                    activate: Box::new(|this: &mut Self| {
                        let _ = this.tx.send(TrayAction::Quit);
                    }),
                    ..Default::default()
                }
                .into(),
            ]
        }
    }

    pub struct SystemTray {
        handle: ksni::blocking::Handle<LinuxTray>,
    }

    impl SystemTray {
        pub fn start() -> (Option<Self>, mpsc::UnboundedReceiver<TrayAction>) {
            let (tx, rx) = mpsc::unbounded_channel();
            let tray = LinuxTray {
                summary: TraySummary::from_status(&AppStatus::default()),
                tx,
            };
            match tray.spawn() {
                Ok(handle) => (Some(Self { handle }), rx),
                Err(e) => {
                    warn!("Linux StatusNotifierItem tray unavailable: {e}");
                    (None, rx)
                }
            }
        }

        pub fn update(&mut self, status: &AppStatus) {
            let summary = TraySummary::from_status(status);
            let _ = self.handle.update(move |t| {
                t.summary = summary;
            });
        }
    }
}

pub use imp::SystemTray;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_summary_formats_host_code_and_pairing() {
        let mut status = AppStatus::default();
        status.host.code = Some(123_456_789);
        status.host.pairing = Some("654321".into());
        status.host.lock_on_end = Some(true);
        status.host.remote_terminal = Some(false);

        let summary = TraySummary::from_status(&status);
        assert_eq!(summary.code_line, "Host Code: 123 456 789");
        assert_eq!(summary.pairing_line, "Pairing: 654321");
        assert_eq!(summary.controllers_line, "Controllers: none");
        assert!(!summary.has_controllers);
        assert_eq!(summary.lock_on_end, Some(true));
        assert_eq!(summary.remote_terminal, Some(false));
    }

    #[test]
    fn default_icon_is_valid_32x32_rgba() {
        let (rgba, w, h) = default_icon_rgba();
        assert_eq!((w, h), (32, 32));
        assert_eq!(rgba.len(), 32 * 32 * 4);
        // 中心像素不透明
        let mid = ((16 * 32 + 16) * 4) as usize;
        assert_eq!(rgba[mid + 3], 255);
    }
}
