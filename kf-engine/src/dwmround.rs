//! 窗口圆角：用 Windows 11 的 DWM 官方接口。
//!
//! # 为什么不是自己画
//!
//! 微软文档 *Apply rounded corners in desktop apps* 明确列出**两类永远拿不到圆角**的窗口：
//!
//! > Apps that cannot ever be rounded... If your app does one of the following, it cannot be rounded:
//! > * Per-pixel alpha layering
//! > * Window regions
//!
//! 也就是说：
//!
//! * `SetWindowRgn` + `CreateRoundRectRgn`（window region）→ 区域边界是二值的，**必然台阶**，
//!   而且 DWM 不会帮你补救。
//! * `WS_EX_LAYERED` + `UpdateLayeredWindow`（per-pixel alpha）→ 自己画的 alpha 也拿不到
//!   DWM 的抗锯齿，反而把窗口从「可圆角」名单里踢出去。
//!
//! 正确做法是 `DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, ...)`：
//! 由 DWM 在合成阶段画圆角，天然抗锯齿，半径跟随系统（约 8px，随 DPI 缩放）。
//!
//! 要求 Windows Build 22000+（本机 26300）。更早的系统上调用返回错误，
//! 这里**忽略失败** —— 圆角是纯外观，拿不到就退回直角，不影响功能。

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};

/// 给窗口加系统圆角（DWM 绘制，抗锯齿）。
///
/// 失败时静默返回 false —— 见模块注释：圆角不是功能依赖。
pub fn apply_round_corners(hwnd: HWND) -> bool {
    let pref = DWMWCP_ROUND;
    // SAFETY: 句柄由调用方保证有效；pvattribute 指向栈上的枚举，
    //         cbattribute 与类型大小一致（DWM 要求传 sizeof 对应的 DWORD）。
    let ok = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &pref as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        )
    };
    ok.is_ok()
}

#[cfg(test)]
mod tests {
    /// 守护「用的是 DWM 而不是区域/分层」：
    /// 圆角偏好必须是 DWMWCP_ROUND(2)，且属性号必须是 33。
    ///
    /// 这两个常量一旦被改成别的值，圆角会静默失效（DWM 不报错，只是不画）。
    #[test]
    fn corner_preference_constants_are_the_documented_ones() {
        use windows::Win32::Graphics::Dwm::{
            DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DWMWCP_ROUNDSMALL,
        };
        assert_eq!(DWMWA_WINDOW_CORNER_PREFERENCE.0, 33, "属性号必须 33");
        assert_eq!(DWMWCP_ROUND.0, 2, "DWMWCP_ROUND 必须是 2");
        assert_eq!(DWMWCP_ROUNDSMALL.0, 3, "DWMWCP_ROUNDSMALL 必须是 3");
    }
}
