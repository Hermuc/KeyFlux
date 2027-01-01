//! 选中动作菜单的 Win32 表面实现（`kf_core::samenu::MenuSurface` 的真身）。
//!
//! # 对应 AHK
//!
//! `bin/lib/rules/SelectedAction/Menu.ahk:52` 用 `InputTipWindow(...)` 建窗 ——
//! **复用提示窗那个类**，不是新建 GUI。这里仍是独立窗口（无边框、置顶、不抢焦点），
//! 底色与字色取「素笺 · Sujian」共享卡片主题 `crate::theme`（跟随系统深浅色）。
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

use std::ffi::c_void;
use std::sync::OnceLock;

use kf_core::samenu::{MenuSurface, WindowId};
use kf_win::winhost::{self, WindowOpts};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, WM_PAINT, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};
use winsafe::{self as w, co};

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
            let _ = winhost::register_class(CLASS_NAME, (CS_HREDRAW | CS_VREDRAW).0);
        });
    }
}

impl Default for WinMenuSurface {
    fn default() -> Self {
        Self::new()
    }
}

/// `WindowId`（句柄整数值）转回原始 `windows::HWND`。
fn hwnd_of(win: WindowId) -> HWND {
    HWND(win as usize as *mut c_void)
}

impl MenuSurface for WinMenuSurface {
    fn open_window(&mut self, text: &str, initial_alpha: i32) -> Option<WindowId> {
        Self::ensure_class();

        if let Some(old) = self.hwnd.take() {
            let _ = winhost::destroy_window(old);
        }

        // 🔴 WS_EX_LAYERED 是 SetLayeredWindowAttributes 的前提。
        //    没有它，SetLayeredWindowAttributes 返回 ERROR_INVALID_PARAMETER，
        //    窗口以完全不透明出现 —— 淡入淡出静默失效。
        let ex_style = (WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST).0;
        let opts = WindowOpts {
            class_name: CLASS_NAME,
            title: CLASS_NAME,
            visible: false,
            style: WS_POPUP.0,
            ex_style,
            x: 0,
            y: 0,
            width: 240,
            height: 60,
        };
        let h = winhost::create_window(opts, menu_proc).ok()?;
        self.hwnd = Some(h);

        if let Some(ws) = winhost::to_winsafe(h) {
            let _ = ws.SetWindowText(text);

            // 先置透明度再显示 —— 与 AHK 顺序一致（Menu.ahk:55 在 Show() 之前）。
            let _ = ws.SetLayeredWindowAttributes(
                kf_win::paint::colorref(0),
                initial_alpha.clamp(0, 255) as u8,
                co::LWA::ALPHA,
            );
            ws.ShowWindow(co::SW::SHOWNOACTIVATE);
            let _ = ws.SetWindowPos(
                w::HwndPlace::Place(co::HWND_PLACE::TOPMOST),
                w::POINT::default(),
                w::SIZE::default(),
                co::SWP::NOMOVE | co::SWP::NOSIZE | co::SWP::NOACTIVATE,
            );
            let _ = ws.InvalidateRect(None, true);
        }

        Some(h.0 as u64)
    }

    fn set_alpha(&mut self, win: WindowId, alpha: i32) {
        let h = hwnd_of(win);
        let Some(ws) = winhost::to_winsafe(h) else {
            return;
        };
        let _ = ws.SetLayeredWindowAttributes(
            kf_win::paint::colorref(0),
            alpha.clamp(0, 255) as u8,
            co::LWA::ALPHA,
        );
    }

    fn hide_window(&mut self, win: WindowId) {
        let h = hwnd_of(win);
        let Some(ws) = winhost::to_winsafe(h) else {
            return;
        };
        // 🔴 复位透明度再隐藏（Menu.ahk:234 的 WinSetTransparent("Off")）。
        //    只隐藏不复位，下次显示会从上次的 alpha 开始 —— 淡入第一帧就是半透明。
        let _ = ws.SetLayeredWindowAttributes(kf_win::paint::colorref(0), 255, co::LWA::ALPHA);
        ws.ShowWindow(co::SW::HIDE);
        let _ = ws.DestroyWindow();
        if self.hwnd == Some(h) {
            self.hwnd = None;
        }
    }

    fn window_alive(&self, win: WindowId) -> bool {
        let h = hwnd_of(win);
        winhost::to_winsafe(h).is_some()
    }
}

impl Drop for WinMenuSurface {
    fn drop(&mut self) {
        if let Some(h) = self.hwnd.take() {
            let _ = winhost::destroy_window(h);
        }
    }
}

fn menu_proc(hwnd: HWND, msg: u32, _wparam: usize, _lparam: isize) -> Option<isize> {
    if msg == WM_PAINT {
        paint(hwnd);
        Some(0)
    } else {
        None
    }
}

fn paint(hwnd: HWND) {
    let Some(ws) = winhost::to_winsafe(hwnd) else {
        return;
    };
    let Ok(guard) = ws.BeginPaint() else {
        return;
    };
    let hdc: &w::HDC = &guard;

    // 外观取「素笺 · Sujian」共享卡片主题（与翻译窗 / Tip 窗 / QuickSwitch 浮层同源，跟随系统深浅色）。
    let th = crate::theme::of(crate::theme::system_prefers_dark());
    let rect = ws.GetClientRect().unwrap_or_default();
    kf_win::paint::fill_rect(hdc, rect.left, rect.top, rect.right, rect.bottom, th.card);

    if let Ok(text) = ws.GetWindowText() {
        if !text.is_empty() {
            if let Ok(font) = w::HFONT::GetStockObject(co::STOCK_FONT::DEFAULT_GUI) {
                if let Ok(_selected) = hdc.SelectObject(&font) {
                    kf_win::paint::set_transparent_mode(hdc);
                    let _ = hdc.SetTextColor(kf_win::paint::colorref(th.text));

                    let mut y = 4;
                    for line in text.lines() {
                        let _ = hdc.TextOut(6, y, line);
                        y += 20;
                    }
                }
            }
        }
    }
}

/// 处理一轮待处理消息（非阻塞），供菜单的等待循环调用。
///
/// 菜单窗是**分层窗口**（`WS_EX_LAYERED`），只在处理 `WM_PAINT` 时才会真正画出来。
/// 如果等待循环只 sleep 不泵消息，用户会看到「菜单没出现」但按键确实被吃掉了 ——
/// 这正是 AHK 用 `ih.Wait()` 内部跑消息循环的原因。
pub fn pump_once() {
    // 抽干当前线程消息队列（不阻塞）；牺牲了旧实现「一次最多 8 条」的限额，
    // 但分层窗口只在 WM_PAINT 被泵到时才会真正画出来，行为目的保持一致。
    let _ = winhost::pump();
}
