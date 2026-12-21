//! snake_case 窗口辅助（旧调用点）；实现委托 `api`。

use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::DWMWA_USE_IMMERSIVE_DARK_MODE;
use windows::Win32::UI::WindowsAndMessaging::SHOW_WINDOW_CMD;

use crate::api;

pub fn foreground_window() -> HWND {
    api::GetForegroundWindow()
}

pub fn window_text(hwnd: HWND) -> String {
    if hwnd.0.is_null() {
        return String::new();
    }
    let mut buf = [0u16; 512];
    let n = api::GetWindowTextW(hwnd, &mut buf);
    let n = (n.max(0) as usize).min(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

pub fn window_class(hwnd: HWND) -> String {
    if hwnd.0.is_null() {
        return String::new();
    }
    let mut buf = [0u16; 512];
    let n = api::GetClassNameW(hwnd, &mut buf);
    let n = (n.max(0) as usize).min(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

pub fn window_rect(hwnd: HWND) -> Option<(i32, i32, i32, i32)> {
    let mut rc = RECT::default();
    api::GetWindowRect(hwnd, &mut rc).ok()?;
    Some((rc.left, rc.top, rc.right, rc.bottom))
}

pub fn window_visible(hwnd: HWND) -> bool {
    api::IsWindowVisible(hwnd).as_bool()
}

pub fn is_window(hwnd: HWND) -> bool {
    api::IsWindow(Some(hwnd)).as_bool()
}

pub fn window_thread_process_id(hwnd: HWND) -> (u32, u32) {
    let mut pid = 0u32;
    let tid = api::GetWindowThreadProcessId(hwnd, Some(&mut pid));
    (tid, pid)
}

pub fn show_window(hwnd: HWND, cmd: i32) {
    let _ = api::ShowWindow(hwnd, SHOW_WINDOW_CMD(cmd));
}

pub fn show_restore(hwnd: HWND) {
    show_window(hwnd, windows::Win32::UI::WindowsAndMessaging::SW_RESTORE.0);
}

pub fn show(hwnd: HWND) {
    show_window(hwnd, windows::Win32::UI::WindowsAndMessaging::SW_SHOW.0);
}

pub fn destroy_window(hwnd: HWND) {
    if hwnd.0.is_null() {
        return;
    }
    let _ = api::DestroyWindow(hwnd);
}

pub fn invalidate_rect(hwnd: HWND, erase: bool) {
    let _ = api::InvalidateRect(Some(hwnd), None, erase);
}

pub fn set_foreground_window(hwnd: HWND) -> bool {
    api::SetForegroundWindow(hwnd).as_bool()
}

pub fn post_message(hwnd: HWND, msg: u32, wparam: usize, lparam: isize) -> bool {
    api::PostMessageW(
        Some(hwnd),
        msg,
        windows::Win32::Foundation::WPARAM(wparam),
        windows::Win32::Foundation::LPARAM(lparam),
    )
    .is_ok()
}

/// 设置窗口深浅色标记（`DWMWA_USE_IMMERSIVE_DARK_MODE`，属性 20）。
///
/// DWM 在设置 Mica / Acrylic 背板时按该标记着色：系统为深色而应用选浅色时，
/// 必须把它写成 `false` 才能得到浅色背板；它同时决定标题栏的深浅色。
/// 失败只影响外观，返回 `false`。
///
/// 句柄用 `isize` 而不是 `HWND`，让调用方（如设置面板）无需直接依赖 `windows`
/// crate；0 表示空句柄，直接返回 `false`。
pub fn set_window_dark_mode(hwnd: isize, dark: bool) -> bool {
    if hwnd == 0 {
        return false;
    }
    let value = BOOL(dark as i32);
    let hwnd = HWND(hwnd as *mut core::ffi::c_void);
    api::DwmSetWindowAttribute(
        hwnd,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        &value as *const _ as *const core::ffi::c_void,
        std::mem::size_of::<BOOL>() as u32,
    )
    .is_ok()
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
        assert!(!set_window_dark_mode(0, false));
    }
}
