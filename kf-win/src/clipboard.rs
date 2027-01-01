//! 剪贴板文本读写（winsafe 安全封装）。

use winsafe::{self as w, co, prelude::*};

/// 清空剪贴板；打开失败（被其他程序占用）时静默忽略。
pub fn clear() {
    if let Ok(hclip) = w::HWND::NULL.OpenClipboard() {
        let _ = hclip.EmptyClipboard();
    }
}

/// 读取剪贴板序列号（打开剪贴板失败时返回 None）。
pub fn sequence_number() -> Option<u32> {
    let hclip = w::HWND::NULL.OpenClipboard().ok()?;
    Some(hclip.GetClipboardSequenceNumber())
}

/// 读取剪贴板 Unicode 纯文本，无内容或读取失败返回 `None`。
pub fn read_text() -> Option<String> {
    let hclip = w::HWND::NULL.OpenClipboard().ok()?;
    let bytes = hclip.GetClipboardData(co::CF::UNICODETEXT).ok()?;
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| u16::from_ne_bytes(*b))
        .take_while(|&u| u != 0)
        .collect();
    Some(String::from_utf16_lossy(&units))
}

/// 写入 Unicode 纯文本；返回是否确实写入成功。
pub fn write_text(text: &str) -> bool {
    let Ok(hclip) = w::HWND::NULL.OpenClipboard() else {
        return false;
    };
    let _ = hclip.EmptyClipboard();
    let bytes: Vec<u8> = text
        .encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(u16::to_ne_bytes)
        .collect();
    hclip.SetClipboardData(co::CF::UNICODETEXT, &bytes).is_ok()
}
