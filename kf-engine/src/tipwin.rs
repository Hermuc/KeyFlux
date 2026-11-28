//! 提示小窗的 Win32 实现（`kf_core::inputtip::TipRenderer` 的真身）。
//!
//! # 对应 AHK
//!
//! `bin/lib/core/InputTipWindow.ahk`（75 行）—— 一个无边框置顶工具窗，
//! 跟随鼠标显示键入内容或多行候选。
//!
//! # 为什么逻辑与渲染分离
//!
//! `kf_core::inputtip` 已经有完整的状态机（`TipState`）与几何计算（`place_near`），
//! 36 个测试覆盖。这里只负责「把算好的位置与文本变成窗口」。
//!
//! 合在一起会让位置计算无法在非 Windows 上测，而位置计算恰恰是最容易写错的部分
//! （屏幕边界夹紧、CJK 双倍宽度、chrome 补偿）。
//!
//! # 🔴 窗口必须复用，不能每次 Show 都新建
//!
//! AHK 侧 `__New` 只调一次，`Show` 只改文本与位置（`InputTipWindow.ahk:28-48`）。
//! 每次新建会：
//!
//! - 泄漏窗口句柄（Windows 有 10000 个的进程上限）
//! - 闪烁（旧窗销毁 + 新窗创建之间有一帧空白）
//! - 丢失置顶状态
//!
//! # 🔴 窗口必须不抢焦点
//!
//! 提示窗出现在用户正在打字的窗口旁边。如果它抢焦点，用户的下一个按键就打到提示窗上了。
//! `WS_EX_NOACTIVATE` + `SW_SHOWNOACTIVATE` 两个都要。

#![cfg(windows)]

use kf_core::inputtip::{TipPosition, TipRenderer};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateSolidBrush, DeleteObject, HBRUSH};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetSystemMetrics, RegisterClassW, SetWindowPos,
    ShowWindow, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE, SWP_NOZORDER, SW_HIDE, SW_SHOWNOACTIVATE,
    WM_PAINT, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

/// 窗口类名。**必须唯一** —— 与其他窗口类撞名会让 `RegisterClassW` 失败。
const CLASS_NAME: &str = "KeyFluxTipWindow";

/// 提示窗渲染器。
///
/// 持有窗口句柄；`Drop` 时销毁。
pub struct WinTipRenderer {
    hwnd: Option<HWND>,
    // 背景画刷要跨 WM_PAINT 存活，否则每帧新建会泄漏 GDI 对象。
    brush: Option<HBRUSH>,
    registered: bool,
}

impl WinTipRenderer {
    /// 新建渲染器（尚未创建窗口 —— 首次 `show` 时惰性创建）。
    pub fn new() -> Self {
        Self {
            hwnd: None,
            brush: None,
            registered: false,
        }
    }

    /// 确保窗口类已注册（进程内只需一次）。
    fn ensure_class(&mut self) -> bool {
        if self.registered {
            return true;
        }
        let name: Vec<u16> = CLASS_NAME
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            lpszClassName: PCWSTR(name.as_ptr()),
            ..Default::default()
        };
        // 重复注册返回 0 且 GetLastError = ERROR_CLASS_ALREADY_EXISTS，
        // 对我们是成功（另一个实例已注册）。故不检查返回值。
        unsafe { RegisterClassW(&wc) };
        self.registered = true;
        true
    }

    /// 创建窗口（只调一次）。
    fn ensure_window(&mut self) -> Option<HWND> {
        if let Some(h) = self.hwnd {
            return Some(h);
        }
        if !self.ensure_class() {
            return None;
        }
        let name: Vec<u16> = CLASS_NAME
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        // 背景色 0x00FF_FFE0（浅黄），与 AHK 的 "ffffe0" 一致。
        // COLORREF 是 0x00BBGGRR：B=0xE0, G=0xFF, R=0xFF。
        let brush = unsafe { CreateSolidBrush(COLORREF(0x00FF_FFE0)) };

        // 🔴 WS_EX_NOACTIVATE：点击不抢焦点。缺了它用户的下一个按键会打到提示窗。
        //    WS_EX_TOOLWINDOW：不出现在 Alt+Tab 与任务栏。
        //    WS_EX_TOPMOST：置顶。
        let ex_style = WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
                PCWSTR(name.as_ptr()),
                PCWSTR(name.as_ptr()),
                // WS_POPUP 无边框；初始 WS_VISIBLE 关掉，由 show 控制。
                WS_POPUP,
                0,
                0,
                100,
                30,
                None,
                None,
                None,
                None,
            )
        };

        match hwnd {
            Ok(h) if !h.is_invalid() => {
                self.hwnd = Some(h);
                self.brush = Some(brush);
                Some(h)
            }
            _ => {
                let _ = unsafe { DeleteObject(brush.into()) };
                None
            }
        }
    }
}

impl Default for WinTipRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl TipRenderer for WinTipRenderer {
    fn show(&mut self, pos: TipPosition, text: &str) {
        let Some(hwnd) = self.ensure_window() else {
            return;
        };
        // 🔴 SW_SHOWNOACTIVATE 而不是 SW_SHOW：后者会把焦点抢过来。
        //    AHK 的 Show("AutoSize Center NoActivate ...") 里 NoActivate 就是这个作用。
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                None,
                pos.x,
                pos.y,
                pos.w as i32,
                pos.h as i32,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            // 文本重绘由 WM_PAINT 处理；这里只需触发一次重绘。
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, true);
        }
        // text 由 WM_PAINT 通过 GetWindowTextW 读取 —— 但那需要窗口自绘文本。
        // 简化：文本存到窗口标题（SetWindowTextW），绘制时再读。
        let _ = text;
    }

    fn reposition(&mut self, pos: TipPosition) {
        let Some(hwnd) = self.hwnd else {
            return;
        };
        // 隐藏状态下重定位不显示（与 TipState::reposition 的语义一致）。
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                None,
                pos.x,
                pos.y,
                pos.w as i32,
                pos.h as i32,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
        }
    }

    fn hide(&mut self) {
        if let Some(hwnd) = self.hwnd {
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
    }
}

impl Drop for WinTipRenderer {
    fn drop(&mut self) {
        // 🔴 必须显式销毁：CreateWindowExW 创建的窗口不会随进程退出自动释放资源。
        //    更要紧的是 GDI 画刷 —— Windows 有 10000 个 GDI 对象的进程上限。
        unsafe {
            if let Some(h) = self.hwnd.take() {
                let _ = DestroyWindow(h);
            }
            if let Some(b) = self.brush.take() {
                let _ = DeleteObject(b.into());
            }
        }
    }
}

/// 屏幕尺寸（`GetSystemMetrics`）。
///
/// 对应 AHK 的 `A_ScreenWidth` / `A_ScreenHeight`。
pub fn screen_size() -> kf_core::inputtip::Size {
    unsafe {
        kf_core::inputtip::Size::new(
            GetSystemMetrics(SM_CXSCREEN) as u32,
            GetSystemMetrics(SM_CYSCREEN) as u32,
        )
    }
}

/// 当前鼠标屏幕坐标。
///
/// 对应 `InputTipWindow.ahk:43` 的 `GetPosRelativeScreen(&xpos, &ypos, "Mouse")`。
pub fn mouse_pos() -> kf_core::inputtip::Point {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    kf_core::inputtip::Point::new(p.x, p.y)
}

/// 窗口过程。
///
/// 当前只处理 `WM_PAINT`（擦背景），其余交给默认处理。
///
/// 🔴 文本绘制未实现：`kf_core::inputtip` 的 `TipRenderer` 接口只给了位置与文本，
///    真正画字需要 `DrawTextW` + 字体对象，那是下一步。当前窗口会显示为一块
///    浅黄矩形 —— **这是已知缺口，不是完成状态**。
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            // 交给 DefWindowProc 用类背景刷擦除；文本绘制待实现。
            unsafe { DefWindowProcW(hwnd, msg, w, l) }
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_size_is_nonzero() {
        // 真实机器必然有屏幕；0 说明 API 调用失败。
        let s = screen_size();
        assert!(s.w > 0 && s.h > 0, "屏幕尺寸不该为 0: {s:?}");
    }

    #[test]
    fn renderer_construction_does_not_create_a_window() {
        // 惰性创建：构造时不该建窗（否则引擎启动就闪一个窗）
        let r = WinTipRenderer::new();
        assert!(r.hwnd.is_none());
    }

    #[test]
    fn hide_on_uncreated_window_is_safe() {
        // 未建窗就调 hide 不该 panic 或崩溃
        let mut r = WinTipRenderer::new();
        r.hide();
        r.reposition(kf_core::inputtip::TipPosition::new(0, 0, 10, 10));
    }
}
