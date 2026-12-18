//! 主窗口的外观：跟随系统 / 浅色 / 深色（默认）。记在 `config.toml` 的 `theme` 里。

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    System,
    Light,
    #[default]
    Dark,
}

impl Theme {
    pub fn code(self) -> &'static str {
        match self {
            Theme::System => "system",
            Theme::Light => "light",
            Theme::Dark => "dark",
        }
    }

    pub fn from_code(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "system" | "auto" => Some(Theme::System),
            "light" => Some(Theme::Light),
            "dark" => Some(Theme::Dark),
            _ => None,
        }
    }

    /// 实际是不是深色。跟随系统时问系统，问不到（macOS、Linux）时为 `None`。
    pub fn dark(self) -> Option<bool> {
        match self {
            Theme::System => system_dark(),
            Theme::Light => Some(false),
            Theme::Dark => Some(true),
        }
    }
}

/// 窗口默认底色（RGBA8）：与界面的 `--bg` 保持一致。
pub fn background_rgba(dark: bool) -> [u8; 4] {
    if dark {
        [5, 15, 29, 255]
    } else {
        [231, 241, 252, 255]
    }
}

/// Windows：应用用深色还是浅色（设置 → 个性化 → 颜色 → 选择默认应用模式）
#[cfg(windows)]
fn system_dark() -> Option<bool> {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;
    let key = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .ok()?;
    let light: u32 = key.get_value("AppsUseLightTheme").ok()?;
    Some(light == 0)
}

#[cfg(not(windows))]
fn system_dark() -> Option<bool> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_round_trip() {
        for t in [Theme::System, Theme::Light, Theme::Dark] {
            assert_eq!(Theme::from_code(t.code()), Some(t));
        }
        assert_eq!(Theme::from_code(" Dark "), Some(Theme::Dark));
        assert_eq!(Theme::from_code("auto"), Some(Theme::System));
        assert_eq!(Theme::from_code("blue"), None);
        assert_eq!(serde_json::to_string(&Theme::Light).unwrap(), "\"light\"");
    }
}
