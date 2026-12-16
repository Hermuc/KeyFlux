//! 预览窗的配色与度量。
//!
//! 沿用翻译窗「素笺 · Sujian」同一套设计体系（用户偏好：Claude 暖色 + 中蓝强调 `#0060DE`），
//! 避免两个窗口观感割裂；本文件只放预览窗自用配色，共享卡片 token 见 `crate::theme`。
//!
//! 🔴 颜色是 **COLORREF（0x00BBGGRR）**，不是 RGB。见 `gdi/mod.rs` 的说明。

use windows::core::PCWSTR;
use windows::Win32::Foundation::WIN32_ERROR;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};

/// 一套完整配色。
#[derive(Clone, Copy)]
pub struct Theme {
    pub bg: u32,
    pub card: u32,
    pub border: u32,
    pub text: u32,
    pub muted: u32,
    pub line_no: u32,
    /// 代码/辅助信息底色（悬停路径栏用它，比标题栏深一档）。
    pub code_bg: u32,
}

/// 浅色（默认）。
pub const LIGHT: Theme = Theme {
    bg: 0x00FFFFFF,
    card: 0x00FAFAFA,
    border: 0x00E6E6E8,
    text: 0x001F1F1F,
    muted: 0x007A7A7A,
    line_no: 0x00B0B0B0,
    code_bg: 0x00F4F4F5,
};

/// 深色。
pub const DARK: Theme = Theme {
    bg: 0x002B2B2B,
    card: 0x00333333,
    border: 0x003A3A3A,
    text: 0x00F2F2F2,
    muted: 0x009A9A9A,
    line_no: 0x006E6E6E,
    code_bg: 0x00333333,
};

/// 度量（不随主题变）。
pub struct Metrics {
    /// 标题栏高度。
    pub header_h: i32,
    /// 内边距。
    pub pad: i32,
    /// 文本行高。
    pub line_h: i32,
    /// 行号栏宽度。
    pub gutter_w: i32,
    /// 悬停路径栏高度（标题栏下方临时展开的那一条）。
    pub path_bar_h: i32,
}

pub const METRICS: Metrics = Metrics {
    header_h: 34,
    pad: 12,
    line_h: 18,
    gutter_w: 44,
    path_bar_h: 26,
};

/// 按布尔取主题。
pub fn of(dark: bool) -> &'static Theme {
    if dark {
        &DARK
    } else {
        &LIGHT
    }
}

/// 系统是否处于深色模式。
pub fn system_is_dark() -> bool {
    const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
    let key: Vec<u16> = KEY.encode_utf16().chain(std::iter::once(0)).collect();
    let val: Vec<u16> = "AppsUseLightTheme"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut data = 1u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: key/val 以 NUL 结尾；data 是本栈帧局部值，size 与之匹配。
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(val.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut data as *mut u32 as *mut std::ffi::c_void),
            Some(&mut size),
        )
    };
    if rc == WIN32_ERROR(0) {
        data == 0
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 深浅两套主题必须是不同的值，否则切换没意义。
    #[test]
    fn themes_differ() {
        assert_ne!(LIGHT.bg, DARK.bg);
        assert_ne!(LIGHT.text, DARK.text);
    }
}
