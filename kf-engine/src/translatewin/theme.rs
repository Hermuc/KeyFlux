//! 翻译窗口的主题令牌。
//!
//! 只包含颜色常量与系统主题探测，不依赖窗口/绘制代码——方便单测与后续换肤。

use windows::core::PCWSTR;
use windows::Win32::Foundation::WIN32_ERROR;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};

/// 一套完整配色。
#[derive(Clone, Copy)]
pub struct Theme {
    pub bg: u32,
    pub card: u32,
    pub card2: u32,
    pub border: u32,
    pub text: u32,
    pub muted: u32,
    pub accent: u32,
    pub accent_text: u32,
    pub hover: u32,
    pub chip: u32,
}

/// 浅色（默认）。
pub const LIGHT: Theme = Theme {
    bg: 0x00F7F7F8,
    card: 0x00FFFFFF,
    card2: 0x00F0F0F1,
    border: 0x00E6E6E8,
    text: 0x001F1F1F,
    muted: 0x007A7A7A,
    accent: 0x00DE6000,
    accent_text: 0x00FFFFFF,
    hover: 0x00EDEDEF,
    chip: 0x00ECECEE,
};

/// 深色。
pub const DARK: Theme = Theme {
    bg: 0x001F1F1F,
    card: 0x002B2B2B,
    card2: 0x00333333,
    border: 0x003A3A3A,
    text: 0x00F2F2F2,
    muted: 0x009A9A9A,
    accent: 0x00FF9A4C,
    accent_text: 0x00FFFFFF,
    hover: 0x003A3A3A,
    chip: 0x003A3A3A,
};

/// 按布尔取主题。
pub fn of(dark: bool) -> &'static Theme {
    if dark {
        &DARK
    } else {
        &LIGHT
    }
}

/// 读 Windows「应用主题」：HKCU\...\Personalize\AppsUseLightTheme，0 = 深色。
///
/// 读不到时返回 false（浅色），与旧版行为一致。
pub fn system_prefers_dark() -> bool {
    unsafe {
        let sub: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let name: Vec<u16> = "AppsUseLightTheme"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut value: u32 = 1;
        let mut size: u32 = 4;
        let status = RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            PCWSTR(name.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut _ as *mut std::ffi::c_void),
            Some(&mut size),
        );
        status == WIN32_ERROR(0) && value == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_and_dark_are_distinct() {
        assert_ne!(of(false).bg, of(true).bg);
        assert_ne!(of(false).text, of(true).text);
        assert_ne!(of(false).accent, of(true).accent);
    }
}
