//! Airhand 产品级页面模块：无边框自定义标题栏、主页、多会话视图（悬浮胶囊工具栏 + 多屏切换）、设置页（含中转服务器编辑）与确认弹窗。

pub mod icons;
pub mod style;

use airhand_controller::{Codec, DisplayInfo, QualitySettings, SystemAction};
use airhand_host::devices::Device;
use airhand_host::i18n::Lang;
use airhand_host::status::AppStatus;
use airhand_host::theme::Theme as AppTheme;
use airhand_host::update;
use iced::widget::{
    button, checkbox, column, container, mouse_area, row, scrollable, slider, space, stack, text,
    text_input,
};
use iced::{Alignment, Color, Element, Length, window};

use crate::tray::{TrayAction, TraySummary};
use crate::{ActiveModal, Message, PageTab, QualityPreset, SessionTabState};

/// 供视图函数读取的只读页面上下文。
pub struct ViewCtx<'a> {
    pub win_id: window::Id,
    pub dark: bool,
    pub fullscreen: bool,
    pub toolbar_visible: bool,
    pub show_stats_hud: bool,
    pub lang: Lang,
    pub app_theme: AppTheme,
    pub active_tab: PageTab,
    pub host_status: &'a AppStatus,
    pub tray_active: bool,
    pub server: &'a str,
    pub server_state: &'a str,
    pub server_edit: &'a str,
    pub server_fp_edit: &'a str,
    pub server_save_msg: Option<&'a str>,
    pub server_save_is_err: bool,
    pub code_input: &'a str,
    pub pairing_input: &'a str,
    pub audio_enabled: bool,
    pub sharpen: f32,
    pub quality_preset: QualityPreset,
    pub session_status: &'a str,
    pub sessions: &'a [SessionTabState],
    pub devices: &'a [Device],
    pub local_codecs: &'a [Codec],
    pub copy_hint: Option<&'a str>,
    pub modal_pin_input: &'a str,
}

impl<'a> ViewCtx<'a> {
    pub fn t(&self, zh: &'static str, en: &'static str) -> &'static str {
        match self.lang {
            Lang::Zh => zh,
            Lang::En => en,
        }
    }
}

/// 无边框自定义标题栏：可拖拽、品牌 Logo、多会话标签栏、系统窗口控制按钮（最小化 / 最大化 / 隐藏到托盘）。
pub fn titlebar<'a>(ctx: &ViewCtx<'a>) -> Element<'a, Message> {
    let p = style::palette(ctx.dark);

    let mut tabs = row![
        row![
            icons::brand_logo(20.0),
            text("Airhand").size(15).color(p.text_primary),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
        space().width(10),
        button(
            row![
                icons::home(14.0, if ctx.active_tab == PageTab::Home { p.accent_hover } else { p.text_muted }),
                text(ctx.t("主页", "Home")).size(12),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([5, 11])
        .style(style::tab_button(ctx.dark, ctx.active_tab == PageTab::Home))
        .on_press(Message::SwitchTab(PageTab::Home)),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    for sess in ctx.sessions {
        let is_active = ctx.active_tab == PageTab::Session(sess.sid);
        let dot_color = if sess.direct { p.success } else { p.accent_hover };
        let tab_btn = button(
            row![
                text("●").size(10).color(dot_color),
                text(sess.host_name.clone()).size(12),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([5, 10])
        .style(style::tab_button(ctx.dark, is_active))
        .on_press(Message::SwitchTab(PageTab::Session(sess.sid)));

        let close_tab = button(icons::close(11.0, p.text_muted))
            .padding([5, 6])
            .style(style::window_control_button(ctx.dark, true))
            .on_press(Message::DisconnectSession(sess.sid));

        tabs = tabs.push(row![tab_btn, close_tab].spacing(2).align_y(Alignment::Center));
    }

    tabs = tabs.push(
        button(
            row![
                icons::settings(14.0, if ctx.active_tab == PageTab::Settings { p.accent_hover } else { p.text_muted }),
                text(ctx.t("设置", "Settings")).size(12),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([5, 11])
        .style(style::tab_button(ctx.dark, ctx.active_tab == PageTab::Settings))
        .on_press(Message::SwitchTab(PageTab::Settings)),
    );

    let drag_spacer = mouse_area(container(space().width(Length::Fill).height(34)))
        .on_press(Message::DragWindow(ctx.win_id));

    let win_controls = row![
        button(icons::terminal(14.0, p.text_muted))
            .padding([6, 8])
            .style(style::window_control_button(ctx.dark, false))
            .on_press(Message::OpenTerminal),
        button(icons::popout(14.0, p.text_muted))
            .padding([6, 8])
            .style(style::window_control_button(ctx.dark, false))
            .on_press(Message::OpenPopout),
        space().width(6),
        button(icons::minimize(13.0, p.text_primary))
            .padding([6, 10])
            .style(style::window_control_button(ctx.dark, false))
            .on_press(Message::MinimizeWindow(ctx.win_id)),
        button(icons::maximize(13.0, p.text_primary))
            .padding([6, 10])
            .style(style::window_control_button(ctx.dark, false))
            .on_press(Message::ToggleMaximize(ctx.win_id)),
        button(icons::close(13.0, p.text_primary))
            .padding([6, 10])
            .style(style::window_control_button(ctx.dark, true))
            .on_press(Message::CloseWindowRequest(ctx.win_id)),
    ]
    .spacing(2)
    .align_y(Alignment::Center);

    container(
        row![tabs, drag_spacer, win_controls]
            .spacing(8)
            .align_y(Alignment::Center),
    )
    .padding([4, 12])
    .width(Length::Fill)
    .style(style::titlebar(ctx.dark))
    .into()
}

/// 主页：双列玻璃卡片（本机被控端 + 远程连接）+ 下方「我的设备」列表。
pub fn home_view<'a>(ctx: &ViewCtx<'a>) -> Element<'a, Message> {
    let p = style::palette(ctx.dark);
    let summary = TraySummary::from_status(ctx.host_status);

    let (status_color, status_label) = match (&ctx.host_status.host.server, ctx.host_status.host.code) {
        (airhand_controller::ServerState::Connected, Some(_)) => (p.success, ctx.t("在线就绪", "Online")),
        (airhand_controller::ServerState::Connecting, _) => (p.warning, ctx.t("连接中", "Connecting")),
        _ => (p.danger, ctx.t("离线", "Offline")),
    };

    let code_display = match ctx.host_status.host.code {
        Some(c) => format!("{:03} {:03}", c / 1_000, c % 1_000),
        None => "--- ---".into(),
    };
    let pairing_display = ctx
        .host_status
        .host
        .pairing
        .clone()
        .unwrap_or_else(|| "------".into());

    let mut host_actions = row![
        button(
            row![icons::copy(14.0, Color::WHITE), text(ctx.t("复制控制码", "Copy Code")).size(13)]
                .spacing(6)
                .align_y(Alignment::Center),
        )
        .padding([8, 14])
        .style(style::primary_button(ctx.dark))
        .on_press(Message::CopyHostCode),
        button(
            row![icons::refresh(14.0, p.text_primary), text(ctx.t("换配对码", "New PIN")).size(13)]
                .spacing(6)
                .align_y(Alignment::Center),
        )
        .padding([8, 14])
        .style(style::ghost_button(ctx.dark, false))
        .on_press(Message::Tray(TrayAction::NewPairingCode)),
    ]
    .spacing(10);

    if summary.has_controllers {
        host_actions = host_actions.push(
            button(text(ctx.t("断开全部", "Kick All")).size(13))
                .padding([8, 14])
                .style(style::danger_button(ctx.dark))
                .on_press(Message::Tray(TrayAction::KickAll)),
        );
    }

    let mut host_col = column![
        row![
            icons::monitor(20.0, p.accent_hover),
            text(ctx.t("本机（被控端）", "This Device")).size(16).color(p.text_primary),
            space().width(Length::Fill),
            container(text(format!("● {status_label}")).size(11))
                .padding([3, 10])
                .style(style::status_pill(status_color)),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
        text(ctx.t("把下方控制码与配对码发给对方即可被远程控制", "Share your control code and pairing PIN to allow remote access"))
            .size(12)
            .color(p.text_muted),
        space().height(6),
        text(code_display).size(34).color(p.accent_hover),
        row![
            text(ctx.t("配对码：", "Pairing PIN: ")).size(13).color(p.text_muted),
            text(pairing_display).size(16).color(p.text_primary),
            space().width(18),
            text(summary.controllers_line).size(12).color(if summary.has_controllers {
                p.success
            } else {
                p.text_muted
            }),
        ]
        .align_y(Alignment::Center),
        space().height(10),
        host_actions,
    ]
    .spacing(8);

    if let Some(hint) = ctx.copy_hint {
        host_col = host_col.push(text(hint).size(12).color(p.success));
    }

    let host_card = container(host_col)
        .padding(22)
        .width(Length::FillPortion(1))
        .style(style::glass_card(ctx.dark));

    let connect_col = column![
        row![
            icons::link(20.0, p.accent_hover),
            text(ctx.t("控制其他电脑", "Connect to Remote")).size(16).color(p.text_primary),
            space().width(Length::Fill),
            text(ctx.server_state).size(11).color(p.text_muted),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
        text(format!("{} {}", ctx.t("中转：", "Relay:"), ctx.server))
            .size(12)
            .color(p.text_muted),
        space().height(6),
        text_input(
            ctx.t("输入对方 6 位控制码", "Enter 6-digit remote control code"),
            ctx.code_input,
        )
        .padding(11)
        .style(style::glass_input(ctx.dark))
        .on_input(Message::CodeChanged)
        .on_submit(Message::ConnectPressed),
        text_input(
            ctx.t("配对码（首次连接需要，已配对可留空）", "Pairing PIN (optional if already paired)"),
            ctx.pairing_input,
        )
        .padding(11)
        .style(style::glass_input(ctx.dark))
        .on_input(Message::PairingChanged)
        .on_submit(Message::ConnectPressed),
        row![
            checkbox(ctx.audio_enabled)
                .label(ctx.t("同步声音", "Play Audio"))
                .on_toggle(Message::ToggleAudio),
            space().width(Length::Fill),
            button(
                row![icons::link(14.0, Color::WHITE), text(ctx.t("发起连接", "Connect")).size(13)]
                    .spacing(6)
                    .align_y(Alignment::Center),
            )
            .padding([9, 20])
            .style(style::primary_button(ctx.dark))
            .on_press(Message::ConnectPressed),
        ]
        .align_y(Alignment::Center),
        text(ctx.session_status).size(12).color(p.text_muted),
    ]
    .spacing(10);

    let connect_card = container(connect_col)
        .padding(22)
        .width(Length::FillPortion(1))
        .style(style::glass_card(ctx.dark));

    // ── 我的设备 ──
    let mut devices_list = column![
        row![
            icons::monitor(18.0, p.accent_hover),
            text(ctx.t("我的设备", "My Devices")).size(16).color(p.text_primary),
            text(format!("({})", ctx.devices.len())).size(13).color(p.text_muted),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    ]
    .spacing(10);

    if ctx.devices.is_empty() {
        devices_list = devices_list.push(
            text(ctx.t(
                "暂无已保存设备；成功连接一次后会自动记住对方公钥与重连凭证。",
                "No saved devices yet. Successful connections are automatically saved here.",
            ))
            .size(13)
            .color(p.text_muted),
        );
    } else {
        for (idx, dev) in ctx.devices.iter().enumerate() {
            let title = dev
                .alias
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(if dev.name.is_empty() { &dev.code } else { &dev.name });
            let os_label = if dev.os.is_empty() { "Desktop" } else { &dev.os };
            let item = container(
                row![
                    icons::monitor(18.0, p.text_muted),
                    column![
                        text(title.to_string()).size(14).color(p.text_primary),
                        text(format!("{}  ·  {}", dev.code, os_label))
                            .size(12)
                            .color(p.text_muted),
                    ]
                    .spacing(2),
                    space().width(Length::Fill),
                    button(text(ctx.t("连接", "Connect")).size(12))
                        .padding([6, 16])
                        .style(style::primary_button(ctx.dark))
                        .on_press(Message::ConnectSavedDevice(idx)),
                    button(icons::trash(14.0, p.text_muted))
                        .padding([6, 9])
                        .style(style::ghost_button(ctx.dark, false))
                        .on_press(Message::RemoveSavedDevice(idx)),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .padding([11, 16])
            .width(Length::Fill)
            .style(style::device_row(ctx.dark));

            devices_list = devices_list.push(item);
        }
    }

    let devices_card = container(devices_list)
        .padding(22)
        .width(Length::Fill)
        .style(style::glass_card(ctx.dark));

    let body = column![row![host_card, connect_card].spacing(18), devices_card]
        .spacing(18)
        .padding(22);

    scrollable(body)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

/// 会话视图：全幅视频画布 + 顶部悬浮毛玻璃胶囊工具栏（支持全屏切换、多屏切换、画质预设、防窥、静音、批注、系统组合键）。
pub fn session_view<'a>(
    ctx: &ViewCtx<'a>,
    sess: &'a SessionTabState,
    video_surface: Element<'a, Message>,
) -> Element<'a, Message> {
    let p = style::palette(ctx.dark);

    let route_badge = if sess.direct {
        format!("P2P {:.1}ms", sess.rtt_ms.unwrap_or(0.0))
    } else {
        format!("Relay {:.0}ms", sess.rtt_ms.unwrap_or(0.0))
    };

    let mut pill_row = row![
        text(sess.host_name.clone()).size(12).color(p.text_primary),
        container(text(route_badge).size(11))
            .padding([2, 8])
            .style(style::status_pill(if sess.direct {
                p.success
            } else {
                p.accent_hover
            })),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    // 多显示器切换按钮
    if sess.displays.len() > 1 {
        for d in &sess.displays {
            let active = d.index == sess.current_display;
            pill_row = pill_row.push(
                button(text(format!("{} {}", ctx.t("屏", "D"), d.index + 1)).size(11))
                    .padding([4, 8])
                    .style(style::ghost_button(ctx.dark, active))
                    .on_press(Message::SelectDisplay(sess.sid, d.index)),
            );
        }
    }

    // 画质预设
    pill_row = pill_row
        .push(
            button(text(ctx.t("流畅", "Smooth")).size(11))
                .padding([4, 8])
                .style(style::ghost_button(
                    ctx.dark,
                    ctx.quality_preset == QualityPreset::Smooth,
                ))
                .on_press(Message::SetQualityPreset(QualityPreset::Smooth)),
        )
        .push(
            button(text(ctx.t("均衡", "Bal")).size(11))
                .padding([4, 8])
                .style(style::ghost_button(
                    ctx.dark,
                    ctx.quality_preset == QualityPreset::Balanced,
                ))
                .on_press(Message::SetQualityPreset(QualityPreset::Balanced)),
        )
        .push(
            button(text(ctx.t("高清", "4K")).size(11))
                .padding([4, 8])
                .style(style::ghost_button(
                    ctx.dark,
                    ctx.quality_preset == QualityPreset::Crisp,
                ))
                .on_press(Message::SetQualityPreset(QualityPreset::Crisp)),
        );

    // 编码格式切换（仅展示双方都支持的编码：H.264 / H.265 / AV1）
    let common_codecs: Vec<Codec> = [Codec::H264, Codec::H265, Codec::AV1]
        .into_iter()
        .filter(|c| *c == Codec::H264 || (ctx.local_codecs.contains(c) && sess.host_codecs.contains(c)))
        .collect();
    if common_codecs.len() > 1 {
        for codec in common_codecs {
            let label = match codec {
                Codec::H264 => "264",
                Codec::H265 => "265",
                Codec::AV1 => "AV1",
                _ => "?",
            };
            pill_row = pill_row.push(
                button(text(label).size(11))
                    .padding([4, 7])
                    .style(style::ghost_button(ctx.dark, sess.selected_codec == codec))
                    .on_press(Message::SelectCodec(sess.sid, codec)),
            );
        }
    }

    pill_row = pill_row
        .push(
            button(icons::volume(
                14.0,
                if sess.host_muted { p.danger } else { p.text_primary },
            ))
            .padding([4, 7])
            .style(style::ghost_button(ctx.dark, sess.host_muted))
            .on_press(Message::ToggleHostMute(sess.sid)),
        )
        .push(
            button(icons::shield(
                14.0,
                if sess.privacy_on { p.accent_hover } else { p.text_primary },
            ))
            .padding([4, 7])
            .style(style::ghost_button(ctx.dark, sess.privacy_on))
            .on_press(Message::TogglePrivacy(sess.sid)),
        )
        .push(
            button(icons::pen(
                14.0,
                if sess.annotate_mode { p.accent_hover } else { p.text_primary },
            ))
            .padding([4, 7])
            .style(style::ghost_button(ctx.dark, sess.annotate_mode))
            .on_press(Message::ToggleAnnotate(sess.sid)),
        )
        .push(
            button(text(ctx.t("锁屏", "Lock")).size(11))
                .padding([4, 7])
                .style(style::ghost_button(ctx.dark, false))
                .on_press(Message::SendSystemAction(
                    sess.sid,
                    SystemAction::LockScreen,
                )),
        )
        .push(
            slider(0.0..=1.0, ctx.sharpen, Message::SharpenChanged)
                .step(0.05_f32)
                .width(64),
        )
        .push(
            text(format!(
                "{} {}x{} {:.0}fps",
                sess.decoder_name, sess.resolution.0, sess.resolution.1, sess.fps
            ))
            .size(11)
            .color(p.text_muted),
        )
        .push(
            button(text(ctx.t("统计", "HUD")).size(11))
                .padding([4, 8])
                .style(style::ghost_button(ctx.dark, ctx.show_stats_hud))
                .on_press(Message::ToggleStatsHud),
        )
        .push(
            button(if ctx.fullscreen {
                icons::shrink(14.0, p.text_primary)
            } else {
                icons::expand(14.0, p.text_primary)
            })
            .padding([4, 7])
            .style(style::ghost_button(ctx.dark, ctx.fullscreen))
            .on_press(Message::ToggleFullscreen(ctx.win_id)),
        );

    if sess.annotate_mode || !sess.strokes.is_empty() {
        pill_row = pill_row
            .push(
                button(text(ctx.t("撤销", "Undo")).size(11))
                    .padding([4, 8])
                    .style(style::ghost_button(ctx.dark, false))
                    .on_press(Message::AnnotationUndo(sess.sid)),
            )
            .push(
                button(text(ctx.t("清空", "Clear")).size(11))
                    .padding([4, 8])
                    .style(style::ghost_button(ctx.dark, false))
                    .on_press(Message::AnnotationClear(sess.sid)),
            );
    }

    pill_row = pill_row
        .push(
            button(text(ctx.t("收起", "Hide")).size(11))
                .padding([4, 8])
                .style(style::ghost_button(ctx.dark, false))
                .on_press(Message::ToggleToolbar),
        )
        .push(
            button(text(ctx.t("断开", "End")).size(11))
                .padding([4, 10])
                .style(style::danger_button(ctx.dark))
                .on_press(Message::DisconnectSession(sess.sid)),
        );

    let floating_bar: Element<'a, Message> = if ctx.toolbar_visible {
        container(
            container(pill_row)
                .padding([6, 12])
                .style(style::floating_pill(ctx.dark)),
        )
        .padding(10)
        .width(Length::Fill)
        .align_x(Alignment::Center)
        .into()
    } else {
        container(
            button(text("▼ Airhand").size(10))
                .padding([2, 10])
                .style(style::ghost_button(ctx.dark, false))
                .on_press(Message::ToggleToolbar),
        )
        .padding(4)
        .width(Length::Fill)
        .align_x(Alignment::Center)
        .into()
    };

    let video_with_placeholder: Element<'a, Message> = if sess.resolution == (0, 0) {
        let wait_msg = if let Some(notice) = &sess.host_notice {
            format!(
                "{}\n{}",
                ctx.t("等待对端画面…", "Waiting for remote video…"),
                notice
            )
        } else {
            ctx.t(
                "已连接，正在等待对端首帧画面…（若对端处于锁屏或无活动桌面请先唤醒）",
                "Connected, waiting for first video frame…",
            )
            .to_string()
        };
        let placeholder = container(
            container(text(wait_msg).size(13).color(p.text_primary))
                .padding([12, 20])
                .style(style::stats_hud()),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .center_x(Length::Fill)
        .center_y(Length::Fill);

        stack![video_surface, placeholder]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    } else {
        video_surface
    };

    if ctx.show_stats_hud {
        let rate_str = if sess.bitrate_kbps >= 1000.0 {
            format!(
                "{:.2} Mbps ({:.0} KB/s)",
                sess.bitrate_kbps / 1000.0,
                sess.bitrate_kbps / 8.0
            )
        } else {
            format!(
                "{:.0} kbps ({:.1} KB/s)",
                sess.bitrate_kbps,
                sess.bitrate_kbps / 8.0
            )
        };
        let route_str = if sess.direct {
            format!("P2P · {:.1} ms", sess.rtt_ms.unwrap_or(0.0))
        } else {
            format!("Relay · {:.0} ms", sess.rtt_ms.unwrap_or(0.0))
        };

        // 纯展示层（无交互控件，mouse_interaction 为 None），在 Stack 中 100% 鼠标穿透，绝不遮挡远程点击
        let hud_card = container(
            column![
                text(format!("{}  {}", ctx.t("链路：", "Route:"), route_str))
                    .size(11)
                    .color(if sess.direct { p.success } else { p.accent_hover }),
                text(format!("{}  {}", ctx.t("网速：", "Rate:"), rate_str))
                    .size(11)
                    .color(Color::from_rgb8(241, 245, 249)),
                text(format!(
                    "{}  {} ({})",
                    ctx.t("编码：", "Codec:"),
                    sess.codec_name,
                    sess.decoder_name
                ))
                .size(11)
                .color(Color::from_rgb8(203, 213, 225)),
                text(format!(
                    "{}  {}×{} @ {:.1} fps",
                    ctx.t("画面：", "Video:"),
                    sess.resolution.0,
                    sess.resolution.1,
                    sess.fps
                ))
                .size(11)
                .color(Color::from_rgb8(203, 213, 225)),
                text(format!("AVSync  {:+} ms", sess.avsync_ms))
                    .size(11)
                    .color(Color::from_rgb8(148, 163, 184)),
            ]
            .spacing(3),
        )
        .padding([8, 12])
        .style(style::stats_hud());

        let hud_layer = container(hud_card)
            .padding(14)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Start)
            .align_y(Alignment::End);

        stack![video_with_placeholder, hud_layer, floating_bar]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    } else {
        stack![video_with_placeholder, floating_bar]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
}

/// 设置页：外观与语言、中转服务器与证书指纹热编辑、本机被控选项、版本与自更新。
pub fn settings_view<'a>(ctx: &ViewCtx<'a>) -> Element<'a, Message> {
    let p = style::palette(ctx.dark);

    let appearance_card = container(
        column![
            text(ctx.t("外观与语言", "Appearance & Language"))
                .size(16)
                .color(p.text_primary),
            row![
                text(ctx.t("主题：", "Theme:")).size(13).color(p.text_muted),
                button(text(ctx.t("深色", "Dark")).size(12))
                    .padding([6, 14])
                    .style(style::ghost_button(ctx.dark, ctx.app_theme == AppTheme::Dark))
                    .on_press(Message::SetTheme(AppTheme::Dark)),
                button(text(ctx.t("浅色", "Light")).size(12))
                    .padding([6, 14])
                    .style(style::ghost_button(
                        ctx.dark,
                        ctx.app_theme == AppTheme::Light,
                    ))
                    .on_press(Message::SetTheme(AppTheme::Light)),
                button(text(ctx.t("跟随系统", "System")).size(12))
                    .padding([6, 14])
                    .style(style::ghost_button(
                        ctx.dark,
                        ctx.app_theme == AppTheme::System,
                    ))
                    .on_press(Message::SetTheme(AppTheme::System)),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            row![
                text(ctx.t("语言：", "Language:")).size(13).color(p.text_muted),
                button(text("中文").size(12))
                    .padding([6, 14])
                    .style(style::ghost_button(ctx.dark, ctx.lang == Lang::Zh))
                    .on_press(Message::SetLang(Lang::Zh)),
                button(text("English").size(12))
                    .padding([6, 14])
                    .style(style::ghost_button(ctx.dark, ctx.lang == Lang::En))
                    .on_press(Message::SetLang(Lang::En)),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ]
        .spacing(12),
    )
    .padding(22)
    .width(Length::Fill)
    .style(style::glass_card(ctx.dark));

    // ── 中转服务器热编辑 ──
    let mut server_col = column![
        row![
            icons::server(18.0, p.accent_hover),
            text(ctx.t("中转服务器设置", "Relay Server"))
                .size(16)
                .color(p.text_primary),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
        text(ctx.t(
            "修改后点击「保存并立即生效」即可切换控制端中转连接并写入 config.toml",
            "Click Save & Apply to switch relay server immediately and persist to config.toml",
        ))
        .size(12)
        .color(p.text_muted),
        text_input("host:port (e.g. 39.105.40.56:4433)", ctx.server_edit)
            .padding(10)
            .style(style::glass_input(ctx.dark))
            .on_input(Message::ServerEditChanged),
        text_input(
            ctx.t("证书 SHA-256 指纹（留空则首次连接自动信任 TOFU）", "SHA-256 fingerprint (leave empty for TOFU)"),
            ctx.server_fp_edit,
        )
        .padding(10)
        .style(style::glass_input(ctx.dark))
        .on_input(Message::ServerFpEditChanged),
        row![
            button(text(ctx.t("保存并立即生效", "Save & Apply")).size(12))
                .padding([8, 16])
                .style(style::primary_button(ctx.dark))
                .on_press(Message::SaveServerConfig),
            button(text(ctx.t("恢复默认", "Reset Default")).size(12))
                .padding([8, 14])
                .style(style::ghost_button(ctx.dark, false))
                .on_press(Message::ResetServerConfig),
        ]
        .spacing(10),
    ]
    .spacing(10);

    if let Some(msg) = ctx.server_save_msg {
        let color = if ctx.server_save_is_err {
            p.danger
        } else {
            p.success
        };
        server_col = server_col.push(text(msg).size(12).color(color));
    }

    let server_card = container(server_col)
        .padding(22)
        .width(Length::Fill)
        .style(style::glass_card(ctx.dark));

    let lock_on_end = ctx.host_status.host.lock_on_end.unwrap_or(false);
    let remote_term = ctx.host_status.host.remote_terminal.unwrap_or(false);

    let host_card = container(
        column![
            text(ctx.t("本机被控选项", "Host Preferences"))
                .size(16)
                .color(p.text_primary),
            checkbox(lock_on_end)
                .label(ctx.t("远程控制结束后自动锁屏", "Lock screen when remote session ends"))
                .on_toggle(|on| Message::Tray(TrayAction::ToggleLockOnEnd(on))),
            checkbox(remote_term)
                .label(ctx.t("允许控制端打开远程终端", "Allow remote terminal access"))
                .on_toggle(|on| Message::Tray(TrayAction::ToggleRemoteTerminal(on))),
            text(if ctx.tray_active {
                ctx.t(
                    "系统托盘已启用：关闭主窗口时本机被控端将继续在后台运行。",
                    "System tray active: closing main window keeps the host running in background.",
                )
            } else {
                ctx.t("当前环境未检测到系统托盘。", "System tray unavailable in this environment.")
            })
            .size(12)
            .color(p.text_muted),
        ]
        .spacing(10),
    )
    .padding(22)
    .width(Length::Fill)
    .style(style::glass_card(ctx.dark));

    let cfg_path = airhand_host::config::path()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "-".into());
    let update_repo = update::REPO.unwrap_or("disabled (local build)");

    let about_card = container(
        column![
            text(ctx.t("关于 Airhand", "About Airhand")).size(16).color(p.text_primary),
            text(format!("{} {}", ctx.t("配置文件：", "Config:"), cfg_path))
                .size(12)
                .color(p.text_muted),
            text(format!(
                "v{}  ·  {} {}",
                env!("CARGO_PKG_VERSION"),
                ctx.t("更新源：", "Update source:"),
                update_repo
            ))
            .size(12)
            .color(p.text_muted),
        ]
        .spacing(8),
    )
    .padding(22)
    .width(Length::Fill)
    .style(style::glass_card(ctx.dark));

    let body = column![appearance_card, server_card, host_card, about_card]
        .spacing(16)
        .padding(22);

    scrollable(body)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

/// 模态确认弹窗（配对码输入 / 主机公钥变更安全警告）。
pub fn modal_overlay<'a>(ctx: &ViewCtx<'a>, modal: &'a ActiveModal) -> Element<'a, Message> {
    let p = style::palette(ctx.dark);

    let card_content: Element<'a, Message> = match modal {
        ActiveModal::PairingRequired { code } => column![
            row![
                icons::shield(20.0, p.accent_hover),
                text(ctx.t("需要输入配对码", "Pairing PIN Required"))
                    .size(17)
                    .color(p.text_primary),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            text(format!(
                "{} {code}",
                ctx.t("请输入对方设备上显示的 6 位配对码：", "Enter the 6-digit pairing PIN shown on host:")
            ))
            .size(13)
            .color(p.text_muted),
            text_input("000000", ctx.modal_pin_input)
                .padding(11)
                .style(style::glass_input(ctx.dark))
                .on_input(Message::ModalPinChanged)
                .on_submit(Message::SubmitPairingModal),
            row![
                space().width(Length::Fill),
                button(text(ctx.t("取消", "Cancel")).size(13))
                    .padding([8, 16])
                    .style(style::ghost_button(ctx.dark, false))
                    .on_press(Message::DismissModal),
                button(text(ctx.t("确认连接", "Connect")).size(13))
                    .padding([8, 18])
                    .style(style::primary_button(ctx.dark))
                    .on_press(Message::SubmitPairingModal),
            ]
            .spacing(10),
        ]
        .spacing(14)
        .into(),

        ActiveModal::HostKeyChanged { code } => column![
            row![
                icons::shield(20.0, p.danger),
                text(ctx.t("安全警告：对方身份已变更", "Security Warning: Host Key Changed"))
                    .size(17)
                    .color(p.danger),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            text(format!(
                "{} ({code})",
                ctx.t(
                    "该设备的端到端加密公钥与上次记录的不一致。仅在确认对方重装过系统或重置过密钥时点击信任。",
                    "The remote host's E2E public key differs from the saved key. Only trust if the host was reinstalled or reset."
                )
            ))
            .size(13)
            .color(p.text_muted),
            row![
                space().width(Length::Fill),
                button(text(ctx.t("取消", "Cancel")).size(13))
                    .padding([8, 16])
                    .style(style::ghost_button(ctx.dark, false))
                    .on_press(Message::DismissModal),
                button(text(ctx.t("信任新密钥并重连", "Trust New Key & Reconnect")).size(13))
                    .padding([8, 18])
                    .style(style::danger_button(ctx.dark))
                    .on_press(Message::TrustChangedHostKey),
            ]
            .spacing(10),
        ]
        .spacing(14)
        .into(),
    };

    let dialog = container(card_content)
        .padding(24)
        .width(Length::Fixed(420.0))
        .style(style::glass_card(ctx.dark));

    container(dialog)
        .width(Length::Fill)
        .height(Length::Fill)
        .center_x(Length::Fill)
        .center_y(Length::Fill)
        .style(style::modal_backdrop())
        .into()
}

pub fn preset_to_quality(preset: QualityPreset) -> QualitySettings {
    preset_to_quality_with_codec(preset, Codec::H264)
}

pub fn preset_to_quality_with_codec(preset: QualityPreset, codec: Codec) -> QualitySettings {
    let mut q = QualitySettings::default();
    q.codec = codec;
    match preset {
        QualityPreset::Smooth => {
            q.fps = 30;
            q.bitrate_kbps = 3_000;
            q.max_short = 720;
        }
        QualityPreset::Balanced => {
            q.fps = 60;
            q.bitrate_kbps = 8_000;
            q.max_short = 1080;
        }
        QualityPreset::Crisp => {
            q.fps = 60;
            q.bitrate_kbps = 20_000;
            q.max_short = 2160;
        }
    }
    q
}

/// 按 AV1 > H.265 > H.264 优先级挑选双方共同支持的最佳编码格式。
pub fn best_common_codec(local: &[Codec], host: &[Codec]) -> Codec {
    for c in [Codec::AV1, Codec::H265, Codec::H264] {
        if local.contains(&c) && host.contains(&c) {
            return c;
        }
    }
    Codec::H264
}

pub fn format_display_list(displays: &[DisplayInfo]) -> usize {
    displays.len()
}
