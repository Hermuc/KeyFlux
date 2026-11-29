//! 选中动作菜单的 Win32 表面实现（`kf_core::samenu::MenuSurface` 的真身）。
//!
//! # 对应 AHK
//!
//! `bin/lib/rules/SelectedAction/Menu.ahk:52` 用 `InputTipWindow(...)` 建窗 ——
//! **复用提示窗那个类**，不是新建 GUI。这里照做：菜单窗与提示窗同款外观
//! （无边框、置顶、不抢焦点、浅黄底），只是内容是多行候选列表。
//!
//! # 为什么不复用 `WinTipRenderer`
//!
//! `WinTipRenderer` 实现的是 `inputtip::TipRenderer`（show/reposition/hide），
//! **没有透明度接口**。菜单需要淡入淡出（`FadeRun` 逐帧调 `set_alpha`），
//! 而 `TipRenderer` 的契约里没有这一项。
//!
//! 两条路：
//!   1. 给 `TipRenderer` 加 `set_alpha` —— 但提示窗本来不淡入淡出，
//!      加了就是为一个调用方污染接口，且会让 36 个 inputtip 测试面对新方法。
//!   2. 单独一个窗口 —— 菜单与提示窗不会同时出现（菜单期间键盘被接管），
//!      各管各的窗口更简单。
//!
//! 选 2。代价是两份「创建无边框工具窗」的代码，收益是两边接口都不被扭曲。

#![cfg(windows)]

use std::sync::OnceLock;

use kf_core::samenu::{MenuSurface, WindowId};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, InvalidateRect, HBRUSH, HDC, HFONT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, SetLayeredWindowAttributes,
    SetWindowPos, ShowWindow, TranslateMessage, CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST, LWA_ALPHA,
    MSG, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_SHOWNOACTIVATE, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const CLASS_NAME: &str = "KeyFlux_ActionMenu";

static CLASS_REGISTERED: OnceLock<()> = OnceLock::new();

/// 菜单窗口的 Win32 实现。
///
/// 同一时刻只有一个菜单窗（菜单期间键盘被接管），所以只存一个句柄。
pub struct WinMenuSurface {
    hwnd: Option<HWND>,
}

impl WinMenuSurface {
    pub fn new() -> Self {
        Self { hwnd: None }
    }

    fn ensure_class() {
        CLASS_REGISTERED.get_or_init(|| {
            let name: Vec<u16> = CLASS_NAME
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wndproc),
                lpszClassName: PCWSTR(name.as_ptr()),
                ..Default::default()
            };
            unsafe { RegisterClassW(&wc) };
        });
    }
}

impl Default for WinMenuSurface {
    fn default() -> Self {
        Self::new()
    }
}

impl MenuSurface for WinMenuSurface {
    fn open_window(&mut self, text: &str, initial_alpha: i32) -> Option<WindowId> {
        Self::ensure_class();

        if let Some(old) = self.hwnd.take() {
            unsafe {
                let _ = DestroyWindow(old);
            }
        }

        let name: Vec<u16> = CLASS_NAME
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        // 🔴 WS_EX_LAYERED 是 SetLayeredWindowAttributes 的前提。
        //    没有它，SetLayeredWindowAttributes 返回 ERROR_INVALID_PARAMETER，
        //    窗口以完全不透明出现 —— 淡入淡出静默失效。
        let ex_style = WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;

        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
                PCWSTR(name.as_ptr()),
                PCWSTR(name.as_ptr()),
                WS_POPUP,
                0,
                0,
                240,
                60,
                None,
                None,
                None,
                None,
            )
        };

        let Ok(h) = hwnd else {
            return None;
        };
        if h.is_invalid() {
            return None;
        }

        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let _ =
                windows::Win32::UI::WindowsAndMessaging::SetWindowTextW(h, PCWSTR(wide.as_ptr()));
        }

        // 先置透明度再显示 —— 与 AHK 顺序一致（Menu.ahk:55 在 Show() 之前）。
        unsafe {
            let _ = SetLayeredWindowAttributes(
                h,
                COLORREF(0),
                initial_alpha.clamp(0, 255) as u8,
                LWA_ALPHA,
            );
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            let _ = SetWindowPos(
                h,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            let _ = InvalidateRect(Some(h), None, true);
        }

        self.hwnd = Some(h);
        Some(h.0 as u64)
    }

    fn set_alpha(&mut self, win: WindowId, alpha: i32) {
        let h = HWND(win as usize as *mut std::ffi::c_void);
        if !unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(h)) }.as_bool() {
            return;
        }
        unsafe {
            let _ =
                SetLayeredWindowAttributes(h, COLORREF(0), alpha.clamp(0, 255) as u8, LWA_ALPHA);
        }
    }

    fn hide_window(&mut self, win: WindowId) {
        let h = HWND(win as usize as *mut std::ffi::c_void);
        if !unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(h)) }.as_bool() {
            return;
        }
        unsafe {
            // 🔴 复位透明度再隐藏（Menu.ahk:234 的 WinSetTransparent("Off")）。
            //    只隐藏不复位，下次显示会从上次的 alpha 开始 —— 淡入第一帧就是半透明。
            let _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
            let _ = ShowWindow(h, SW_HIDE);
            let _ = DestroyWindow(h);
        }
        if self.hwnd == Some(h) {
            self.hwnd = None;
        }
    }

    fn window_alive(&self, win: WindowId) -> bool {
        let h = HWND(win as usize as *mut std::ffi::c_void);
        unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(h)) }.as_bool()
    }
}

impl Drop for WinMenuSurface {
    fn drop(&mut self) {
        if let Some(h) = self.hwnd.take() {
            unsafe {
                let _ = DestroyWindow(h);
            }
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            windows::Win32::UI::WindowsAndMessaging::WM_PAINT => {
                paint(hwnd);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

fn paint(hwnd: HWND) {
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, EndPaint, GetStockObject, SelectObject, SetBkMode, SetTextColor, TextOutW,
        DEFAULT_GUI_FONT, PAINTSTRUCT, TRANSPARENT,
    };

    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let hdc: HDC = BeginPaint(hwnd, &mut ps);
        if hdc.is_invalid() {
            return;
        }

        // 🔴 HK-16（2026-11-29 审计）：这里曾硬编码 `0x00FF_FFE0`。
        //
        // AHK 的选中动作菜单**复用** `InputTipWindow`（`Menu.ahk:52` 的
        // `win := InputTipWindow(RTrim(menuText, "`n"), 12, 6, 4, 12, 8)`），
        // 而它的底色是 `InputTipWindow.ahk:12` 的 `BackColor := "ffffe0"` = 浅黄。
        //
        // COLORREF 是 0x00BBGGRR，`0x00FF_FFE0` 解出 B=FF/G=FF/R=E0 = **浅青** ——
        // 正是用户抱怨的「天蓝色列表」。改用 kf-core 的单一真源。
        let brush: HBRUSH = CreateSolidBrush(COLORREF(kf_core::inputtip::BACK_COLOR));
        let mut rect = windows::Win32::Foundation::RECT::default();
        let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rect);
        windows::Win32::Graphics::Gdi::FillRect(hdc, &rect, brush);
        let _ = DeleteObject(brush.into());

        let len = windows::Win32::UI::WindowsAndMessaging::GetWindowTextLengthW(hwnd);
        if len > 0 {
            let mut buf = vec![0u16; (len + 1) as usize];
            let n = windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(hwnd, &mut buf);
            let text = String::from_utf16_lossy(&buf[..n as usize]);

            let font = HFONT(GetStockObject(DEFAULT_GUI_FONT).0);
            let old = SelectObject(hdc, font.into());
            let _ = SetBkMode(hdc, TRANSPARENT);
            let _ = SetTextColor(hdc, COLORREF(0x0000_0000));

            let mut y = 4;
            for line in text.lines() {
                let wide: Vec<u16> = line.encode_utf16().collect();
                let _ = TextOutW(hdc, 6, y, &wide);
                y += 20;
            }
            SelectObject(hdc, old);
        }

        let _ = EndPaint(hwnd, &ps);
    }
}

/// 处理一轮待处理消息（非阻塞），供菜单的等待循环调用。
///
/// 菜单窗是**分层窗口**（`WS_EX_LAYERED`），只在处理 `WM_PAINT` 时才会真正画出来。
/// 如果等待循环只 sleep 不泵消息，用户会看到「菜单没出现」但按键确实被吃掉了 ——
/// 这正是 AHK 用 `ih.Wait()` 内部跑消息循环的原因。
pub fn pump_once() {
    use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, PeekMessageW, PM_REMOVE};

    let mut msg = MSG::default();
    // 一次最多处理 8 条，避免菜单循环被消息洪水卡住（超时判定要准时）。
    for _ in 0..8 {
        let has = unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) };
        if !has.as_bool() {
            break;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
