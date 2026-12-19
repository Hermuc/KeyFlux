//! 经典 Win32 文件选择对话框（`GetOpenFileNameW`）安全封装。
//!
//! 主对话框窗口取当前前台窗口，使对话框正确居中并模态化。

use std::path::PathBuf;

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::UI::Controls::Dialogs::{
    OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};

use crate::strings::wide;

/// 文件名缓冲区长度（Windows 上限 32767 个宽字符）。
const BUFFER_LEN: usize = 32768;

/// 弹出「打开文件」对话框，返回所选路径（用户取消时为 `None`）。
///
/// `filter` 采用 Win32 双零结尾格式，例如 `"插件包 (*.zip)\0*.zip\0所有文件 (*.*)\0*.*\0\0"`。
pub fn pick_open_file(title: &str, filter: &str) -> Option<PathBuf> {
    let title_w = wide(title);
    let filter_w = wide(filter);
    let mut buffer = vec![0u16; BUFFER_LEN];

    let mut params = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: crate::api::window::GetForegroundWindow(),
        lpstrFilter: PCWSTR::from_raw(filter_w.as_ptr()),
        lpstrFile: PWSTR::from_raw(buffer.as_mut_ptr()),
        nMaxFile: BUFFER_LEN as u32,
        lpstrTitle: PCWSTR::from_raw(title_w.as_ptr()),
        Flags: OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST,
        ..Default::default()
    };

    if !crate::api::window::get_open_file_name_w(&mut params).as_bool() {
        return None;
    }

    let length = buffer.iter().position(|unit| *unit == 0)?;
    if length == 0 {
        return None;
    }
    Some(PathBuf::from(String::from_utf16_lossy(&buffer[..length])))
}
