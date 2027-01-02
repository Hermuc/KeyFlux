//! snake_case 窗口辅助（winsafe 安全实现）。

use windows::Win32::Foundation::HWND;
use winsafe::{self as w, co};

use crate::winhost;

fn null_hwnd() -> HWND {
    HWND(std::ptr::null_mut())
}

pub fn foreground_window() -> HWND {
    w::HWND::GetForegroundWindow()
        .map(|h| winhost::from_winsafe(&h))
        .unwrap_or_else(null_hwnd)
}

pub fn window_text(hwnd: HWND) -> String {
    if hwnd.0.is_null() {
        return String::new();
    }
    winhost::to_winsafe(hwnd)
        .and_then(|h| h.GetWindowText().ok())
        .unwrap_or_default()
}

pub fn window_class(hwnd: HWND) -> String {
    if hwnd.0.is_null() {
        return String::new();
    }
    winhost::to_winsafe(hwnd)
        .and_then(|h| h.GetClassName().ok())
        .unwrap_or_default()
}

pub fn window_rect(hwnd: HWND) -> Option<(i32, i32, i32, i32)> {
    let h = winhost::to_winsafe(hwnd)?;
    let rc = h.GetWindowRect().ok()?;
    Some((rc.left, rc.top, rc.right, rc.bottom))
}

pub fn window_visible(hwnd: HWND) -> bool {
    winhost::to_winsafe(hwnd).is_some_and(|h| h.IsWindowVisible())
}

pub fn is_window(hwnd: HWND) -> bool {
    winhost::to_winsafe(hwnd).is_some_and(|h| h.IsWindow())
}

pub fn window_thread_process_id(hwnd: HWND) -> (u32, u32) {
    winhost::to_winsafe(hwnd)
        .map(|h| h.GetWindowThreadProcessId())
        .unwrap_or((0, 0))
}

fn sw_from_i32(cmd: i32) -> Option<co::SW> {
    Some(match cmd {
        0 => co::SW::HIDE,
        1 => co::SW::SHOWNORMAL,
        2 => co::SW::SHOWMINIMIZED,
        3 => co::SW::SHOWMAXIMIZED,
        4 => co::SW::SHOWNOACTIVATE,
        5 => co::SW::SHOW,
        6 => co::SW::MINIMIZE,
        7 => co::SW::SHOWMINNOACTIVE,
        8 => co::SW::SHOWNA,
        9 => co::SW::RESTORE,
        10 => co::SW::SHOWDEFAULT,
        11 => co::SW::FORCEMINIMIZE,
        _ => return None,
    })
}

pub fn show_window(hwnd: HWND, cmd: i32) {
    let Some(sw) = sw_from_i32(cmd) else {
        return;
    };
    if let Some(h) = winhost::to_winsafe(hwnd) {
        let _ = h.ShowWindow(sw);
    }
}

pub fn show_restore(hwnd: HWND) {
    if let Some(h) = winhost::to_winsafe(hwnd) {
        let _ = h.ShowWindow(co::SW::RESTORE);
    }
}

pub fn show(hwnd: HWND) {
    if let Some(h) = winhost::to_winsafe(hwnd) {
        let _ = h.ShowWindow(co::SW::SHOW);
    }
}

pub fn destroy_window(hwnd: HWND) {
    if hwnd.0.is_null() {
        return;
    }
    let _ = winhost::destroy_window(hwnd);
}

pub fn invalidate_rect(hwnd: HWND, erase: bool) {
    if let Some(h) = winhost::to_winsafe(hwnd) {
        let _ = h.InvalidateRect(None, erase);
    }
}

pub fn set_foreground_window(hwnd: HWND) -> bool {
    winhost::to_winsafe(hwnd).is_some_and(|h| h.SetForegroundWindow())
}

/// 弹一个「错误 + 置顶」消息框。
pub fn message_box_error(text: &str, caption: &str) {
    use winsafe::prelude::*;
    let _ = w::HWND::NULL.MessageBox(
        text,
        caption,
        co::MB::OK | co::MB::ICONERROR | co::MB::TOPMOST,
    );
}

/// 一次性设置窗口 DWM 深浅色标记（属性 20）与系统背板类型（属性 38）。
///
/// `mica=true` 写 `DWMSBT_MAINWINDOW`，`false` 写 `DWMSBT_NONE`（显式关闭系统背板）。
/// 经 winsafe 安全接口写入；无效句柄或任一属性写入失败返回 `false`。
pub fn apply_window_chrome(hwnd: isize, dark: bool, mica: bool) -> bool {
    let Some(h) = winhost::to_winsafe_raw(hwnd) else {
        return false;
    };
    let dark_ok = h
        .DwmSetWindowAttribute(w::DwmAttr::UseImmersiveDarkMode(dark))
        .is_ok();
    let backdrop_type = if mica {
        co::DWMSBT::MAINWINDOW
    } else {
        co::DWMSBT::NONE
    };
    let backdrop_ok = h
        .DwmSetWindowAttribute(w::DwmAttr::SystemBackdropType(backdrop_type))
        .is_ok();
    dark_ok && backdrop_ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_hwnd_helpers_are_safe_noops() {
        let h = HWND(std::ptr::null_mut());
        assert_eq!(window_text(h), "");
        assert_eq!(window_class(h), "");
        assert!(!window_visible(h));
        assert!(!is_window(h));
        destroy_window(h);
        assert!(!apply_window_chrome(0, false, false));
        assert!(!apply_window_chrome(1, true, true));
    }
}
