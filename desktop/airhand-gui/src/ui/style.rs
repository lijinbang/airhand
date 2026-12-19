//! Airhand 桌面端视觉风格体系（暗色深海极光毛玻璃 / 亮色冰蓝双主题）。

use iced::border::Radius;
use iced::gradient::Linear;
use iced::widget::{button, container, text_input};
use iced::{Background, Border, Color, Radians, Shadow, Theme, Vector};

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub bg_top: Color,
    pub bg_bottom: Color,
    pub card_bg: Color,
    pub titlebar_bg: Color,
    pub pill_bg: Color,
    pub border: Color,
    pub border_strong: Color,
    pub text_primary: Color,
    pub text_muted: Color,
    pub accent: Color,
    pub accent_hover: Color,
    pub danger: Color,
    pub success: Color,
    pub warning: Color,
}

pub fn palette(dark: bool) -> Palette {
    if dark {
        Palette {
            bg_top: Color::from_rgb8(6, 17, 34),
            bg_bottom: Color::from_rgb8(3, 10, 21),
            card_bg: Color::from_rgba8(14, 29, 54, 0.84),
            titlebar_bg: Color::from_rgba8(8, 18, 36, 0.96),
            pill_bg: Color::from_rgba8(11, 22, 42, 0.90),
            border: Color::from_rgba8(148, 185, 255, 0.14),
            border_strong: Color::from_rgba8(148, 185, 255, 0.26),
            text_primary: Color::from_rgb8(238, 245, 255),
            text_muted: Color::from_rgb8(148, 163, 184),
            accent: Color::from_rgb8(14, 165, 233),
            accent_hover: Color::from_rgb8(56, 189, 248),
            danger: Color::from_rgb8(239, 68, 68),
            success: Color::from_rgb8(34, 197, 94),
            warning: Color::from_rgb8(245, 158, 11),
        }
    } else {
        Palette {
            bg_top: Color::from_rgb8(234, 243, 254),
            bg_bottom: Color::from_rgb8(219, 234, 252),
            card_bg: Color::from_rgba8(255, 255, 255, 0.90),
            titlebar_bg: Color::from_rgba8(244, 249, 255, 0.97),
            pill_bg: Color::from_rgba8(255, 255, 255, 0.92),
            border: Color::from_rgba8(15, 23, 42, 0.10),
            border_strong: Color::from_rgba8(15, 23, 42, 0.20),
            text_primary: Color::from_rgb8(15, 23, 42),
            text_muted: Color::from_rgb8(100, 116, 139),
            accent: Color::from_rgb8(2, 132, 199),
            accent_hover: Color::from_rgb8(14, 165, 233),
            danger: Color::from_rgb8(220, 38, 38),
            success: Color::from_rgb8(22, 163, 74),
            warning: Color::from_rgb8(217, 119, 6),
        }
    }
}

pub fn page_container(dark: bool) -> impl Fn(&Theme) -> container::Style {
    let p = palette(dark);
    move |_| {
        let grad = Linear::new(Radians(std::f32::consts::FRAC_PI_4))
            .add_stop(0.0, p.bg_top)
            .add_stop(1.0, p.bg_bottom);
        container::Style {
            background: Some(Background::Gradient(grad.into())),
            text_color: Some(p.text_primary),
            ..Default::default()
        }
    }
}

pub fn titlebar(dark: bool) -> impl Fn(&Theme) -> container::Style {
    let p = palette(dark);
    move |_| container::Style {
        background: Some(Background::Color(p.titlebar_bg)),
        text_color: Some(p.text_primary),
        border: Border {
            color: p.border,
            width: 1.0,
            radius: Radius::from(0.0),
        },
        ..Default::default()
    }
}

pub fn glass_card(dark: bool) -> impl Fn(&Theme) -> container::Style {
    let p = palette(dark);
    move |_| container::Style {
        background: Some(Background::Color(p.card_bg)),
        text_color: Some(p.text_primary),
        border: Border {
            color: p.border,
            width: 1.0,
            radius: Radius::from(16.0),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, if dark { 0.42 } else { 0.08 }),
            offset: Vector::new(0.0, 10.0),
            blur_radius: 26.0,
        },
        ..Default::default()
    }
}

pub fn floating_pill(dark: bool) -> impl Fn(&Theme) -> container::Style {
    let p = palette(dark);
    move |_| container::Style {
        background: Some(Background::Color(p.pill_bg)),
        text_color: Some(p.text_primary),
        border: Border {
            color: p.border_strong,
            width: 1.0,
            radius: Radius::from(999.0),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.45),
            offset: Vector::new(0.0, 6.0),
            blur_radius: 18.0,
        },
        ..Default::default()
    }
}

/// 鼠标穿透性能统计 HUD 卡片（低遮挡半透明暗底，高对比等宽感文字）
pub fn stats_hud() -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(Color::from_rgba8(6, 13, 26, 0.72))),
        text_color: Some(Color::from_rgb8(226, 232, 240)),
        border: Border {
            color: Color::from_rgba8(56, 189, 248, 0.28),
            width: 1.0,
            radius: Radius::from(10.0),
        },
        ..Default::default()
    }
}

pub fn modal_backdrop() -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.58))),
        ..Default::default()
    }
}

pub fn status_pill(color: Color) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(Color { a: 0.16, ..color })),
        text_color: Some(color),
        border: Border {
            color: Color { a: 0.35, ..color },
            width: 1.0,
            radius: Radius::from(999.0),
        },
        ..Default::default()
    }
}

pub fn device_row(dark: bool) -> impl Fn(&Theme) -> container::Style {
    let p = palette(dark);
    move |_| container::Style {
        background: Some(Background::Color(if dark {
            Color::from_rgba8(20, 38, 68, 0.72)
        } else {
            Color::from_rgba8(241, 245, 249, 0.92)
        })),
        text_color: Some(p.text_primary),
        border: Border {
            color: p.border,
            width: 1.0,
            radius: Radius::from(12.0),
        },
        ..Default::default()
    }
}

pub fn primary_button(dark: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    let p = palette(dark);
    move |_, status| {
        let bg = match status {
            button::Status::Hovered | button::Status::Pressed => p.accent_hover,
            _ => p.accent,
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: Color::WHITE,
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: Radius::from(10.0),
            },
            ..Default::default()
        }
    }
}

pub fn tab_button(dark: bool, active: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    let p = palette(dark);
    move |_, status| {
        let bg = if active {
            Color::from_rgba(p.accent.r, p.accent.g, p.accent.b, 0.22)
        } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
            Color::from_rgba(p.accent.r, p.accent.g, p.accent.b, 0.12)
        } else {
            Color::TRANSPARENT
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: if active { p.accent_hover } else { p.text_muted },
            border: Border {
                color: if active {
                    Color { a: 0.45, ..p.accent }
                } else {
                    Color::TRANSPARENT
                },
                width: 1.0,
                radius: Radius::from(8.0),
            },
            ..Default::default()
        }
    }
}

pub fn ghost_button(dark: bool, active: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    let p = palette(dark);
    move |_, status| {
        let bg = if active {
            Color::from_rgba(p.accent.r, p.accent.g, p.accent.b, 0.22)
        } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
            Color::from_rgba(p.accent.r, p.accent.g, p.accent.b, 0.14)
        } else {
            Color::TRANSPARENT
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: if active { p.accent_hover } else { p.text_primary },
            border: Border {
                color: if active { p.accent } else { p.border },
                width: 1.0,
                radius: Radius::from(9.0),
            },
            ..Default::default()
        }
    }
}

pub fn window_control_button(
    dark: bool,
    is_close: bool,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    let p = palette(dark);
    move |_, status| {
        let bg = match status {
            button::Status::Hovered | button::Status::Pressed if is_close => p.danger,
            button::Status::Hovered | button::Status::Pressed => {
                Color::from_rgba(p.text_primary.r, p.text_primary.g, p.text_primary.b, 0.12)
            }
            _ => Color::TRANSPARENT,
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: p.text_primary,
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: Radius::from(6.0),
            },
            ..Default::default()
        }
    }
}

pub fn danger_button(dark: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    let p = palette(dark);
    move |_, status| {
        let alpha = match status {
            button::Status::Hovered | button::Status::Pressed => 0.96,
            _ => 0.84,
        };
        button::Style {
            background: Some(Background::Color(Color {
                a: alpha,
                ..p.danger
            })),
            text_color: Color::WHITE,
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: Radius::from(9.0),
            },
            ..Default::default()
        }
    }
}

pub fn glass_input(dark: bool) -> impl Fn(&Theme, text_input::Status) -> text_input::Style {
    let p = palette(dark);
    move |_, status| {
        let border_color = match status {
            text_input::Status::Focused { .. } => p.accent,
            _ => p.border,
        };
        text_input::Style {
            background: Background::Color(if dark {
                Color::from_rgba8(7, 16, 32, 0.92)
            } else {
                Color::WHITE
            }),
            border: Border {
                color: border_color,
                width: 1.0,
                radius: Radius::from(10.0),
            },
            icon: p.text_muted,
            placeholder: p.text_muted,
            value: p.text_primary,
            selection: Color::from_rgba(p.accent.r, p.accent.g, p.accent.b, 0.35),
        }
    }
}
