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
use windows::Win32::Graphics::Gdi::{
    CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, SelectObject, SetBkMode, SetTextColor,
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DT_CENTER, DT_NOPREFIX,
    DT_VCENTER, DT_WORDBREAK, FF_DONTCARE, FW_NORMAL, HBRUSH, OUT_DEFAULT_PRECIS, TRANSPARENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetSystemMetrics, RegisterClassW, SetWindowPos,
    ShowWindow, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE, SWP_NOZORDER, SW_HIDE, SW_SHOWNOACTIVATE,
    WM_PAINT, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

/// 窗口类名。**必须唯一** —— 与其他窗口类撞名会让 `RegisterClassW` 失败。
const CLASS_NAME: &str = "KeyFluxTipWindow";

/// 提示窗背景色（COLORREF，0x00BBGGRR）。
///
/// # 🔴 为什么要有这个常量（HK-16，2026-11-29 审计）
///
/// 本文件曾把 `0x00FF_FFE0` 直接写在两处 `CreateSolidBrush` 里，注释写「浅黄」。
/// 但 COLORREF 是 **0x00BBGGRR**，`0x00FF_FFE0` 解出 B=FF / G=FF / R=E0 = **浅青**，
/// 用户看到的就是那个「天蓝色列表」。
///
/// 真源在 `kf_core::inputtip::BACK_COLOR`（`0x00E0_FFFF` ⇒ R=FF/G=FF/B=E0 = #FFFFE0），
/// 与 AHK `InputTipWindow.ahk:12` 的 `ffffe0` 一致。硬编码绕过了那个常量，
/// 所以 `inputtip.rs` 里 `back_color_is_pale_yellow_not_cyan` 那条单测**测不出来**。
///
/// 现在两处绘制都走这里，值取自 kf-core 的单一真源 —— 不再有第二份字节序解释。
const TIP_BACK_COLOR: u32 = kf_core::inputtip::BACK_COLOR;

/// 待绘制的文本。
///
/// # 为什么用全局而不是 `GWLP_USERDATA`
///
/// `wndproc` 是 `extern "system"` 静态函数，拿不到 `self`。
/// `GWLP_USERDATA` 是标准解法，但它要求把 `*mut WinTipRenderer` 存进窗口，
/// 于是**窗口生命周期必须严格短于渲染器**，且 `Drop` 里要先清指针 ——
/// 顺序错了就是 use-after-free。
///
/// 提示窗是**进程内单例**（`FuzzyStrategy` 与 `SelectedAction.Menu` 各自持一个，
/// 但从不同时显示）。用一把 `Mutex<String>` 换掉整个指针生命周期问题，
/// 代价是一次加锁 —— 这在 `WM_PAINT` 里可以忽略（绘制本就比加锁慢几个数量级）。
///
/// 🔴 这个设计**只对单例成立**。若将来出现两个提示窗同时可见，必须改回 USERDATA。
static CURRENT_TEXT: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

/// 当前字号（像素）。与 [`CURRENT_TEXT`] 同款单例前提。
///
/// 🔴 必须与 `kf_core::inputtip::TipConfig::font_size` 一致 ——
///    不一致会让 `estimate_window_size` 算出的高度与实际字体不符，
///    表现为最后一行被裁（Round 68 实测：12pt 被当 12px 用，3 行裁掉 1 行）。
static CURRENT_FONT_PX: std::sync::Mutex<u32> = std::sync::Mutex::new(16);

/// 提示窗渲染器。
///
/// 持有窗口句柄；`Drop` 时销毁。
pub struct WinTipRenderer {
    hwnd: Option<HWND>,
    // 背景画刷要跨 WM_PAINT 存活，否则每帧新建会泄漏 GDI 对象。
    brush: Option<HBRUSH>,
    registered: bool,
    // 字号（像素）。来自 TipConfig::font_size，由调用方在 new() 时传入。
    font_px: u32,
}

impl WinTipRenderer {
    /// 新建渲染器（尚未创建窗口 —— 首次 `show` 时惰性创建）。
    pub fn new(font_px: u32) -> Self {
        Self {
            hwnd: None,
            brush: None,
            registered: false,
            font_px,
        }
    }

    /// 用 AHK 默认字号新建。
    pub fn with_defaults() -> Self {
        Self::new(kf_core::inputtip::TipConfig::from_ahk_defaults().font_size)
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
        // 🔴 HK-16（2026-11-29 审计）：这里曾硬编码 `0x00FF_FFE0`，注释写「浅黄」
        //    但 COLORREF 是 0x00BBGGRR —— 该值解出 B=FF, G=FF, R=E0 = **浅青**。
        //    用户看到的就是那个「天蓝色列表」。
        //
        //    真源是 `kf_core::inputtip::BACK_COLOR = 0x00E0_FFFF`（解出 R=FF,G=FF,B=E0
        //    = #FFFFE0 浅黄，与 AHK `InputTipWindow.ahk:12` 的 `ffffe0` 一致）。
        //    硬编码绕过了常量，所以 `inputtip.rs:921` 那条单测测不出这个错。
        let brush = unsafe { CreateSolidBrush(COLORREF(TIP_BACK_COLOR)) };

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
        Self::with_defaults()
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
        // 写入待绘制文本，再触发重绘。顺序不能反：先 InvalidateRect 后写文本，
        // WM_PAINT 可能在文本写入前就到达，画出来是上一次的内容。
        if let Ok(mut slot) = CURRENT_TEXT.lock() {
            *slot = text.to_string();
        }
        if let Ok(mut f) = CURRENT_FONT_PX.lock() {
            *f = self.font_px;
        }
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, true);
        }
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
/// 处理 `WM_PAINT` 绘制文本，其余交给默认处理。
///
/// # 绘制流程（对应 `InputTipWindow.ahk:22` 的 `gui.Add("text", "Center", data)`）
///
/// 1. `BeginPaint` 取设备上下文
/// 2. 建字体（每次绘制新建 + 删除 —— 缓存在 `WinTipRenderer.font` 会与这里重复持有）
/// 3. `SetBkMode(TRANSPARENT)` —— 否则文字背景是白色方块，盖住浅黄底
/// 4. `DrawTextW` 居中绘制
/// 5. `EndPaint`
///
/// 🔴 **必须调 `BeginPaint`/`EndPaint`**，不能只用 `GetDC`。
///    缺了 `BeginPaint`，窗口的更新区域永远不被清空 ⇒ `WM_PAINT` 无限重发 ⇒
///    引擎主循环卡死（表现为整个程序假挂）。
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT};

    if msg == WM_PAINT {
        unsafe {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !hdc.is_invalid() {
                // 浅黄背景（见 TIP_BACK_COLOR 的说明）。窗口类没设 hbrBackground，
                // 所以这里必须自己填，否则更新区是随机的（未定义内容）。
                let brush = CreateSolidBrush(COLORREF(TIP_BACK_COLOR));
                let old_brush = SelectObject(hdc, brush.into());
                let _ = windows::Win32::Graphics::Gdi::FillRect(hdc, &ps.rcPaint, brush);
                SelectObject(hdc, old_brush);
                let _ = DeleteObject(brush.into());

                // 文字。字号 12pt ≈ 16px（96 DPI 下 1pt = 4/3 px）。
                let name: Vec<u16> = kf_core::inputtip::FONT_FAMILY
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect();
                let font_px = CURRENT_FONT_PX.lock().map(|f| *f).unwrap_or(16) as i32;
                let font = CreateFontW(
                    -font_px, // 负值 = 字符高度（正值是单元格高度，会让行距异常）
                    0,
                    0,
                    0,
                    FW_NORMAL.0 as i32,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET,
                    OUT_DEFAULT_PRECIS,
                    CLIP_DEFAULT_PRECIS,
                    CLEARTYPE_QUALITY,
                    // 两个都是 newtype(u8)，要先取底层值才能按位或（FF_ 高 4 位 | PITCH_ 低 4 位）。
                    u32::from(FF_DONTCARE.0 | DEFAULT_PITCH.0),
                    PCWSTR(name.as_ptr()),
                );
                let old_font = SelectObject(hdc, font.into());

                // 🔴 TRANSPARENT：不设它文字背景是白块
                SetBkMode(hdc, TRANSPARENT);
                SetTextColor(hdc, COLORREF(kf_core::inputtip::FONT_COLOR));

                let text = CURRENT_TEXT.lock().map(|s| s.clone()).unwrap_or_default();
                if !text.is_empty() {
                    let mut wide: Vec<u16> = text.encode_utf16().collect();
                    let mut rect = ps.rcPaint;
                    DrawTextW(
                        hdc,
                        &mut wide,
                        &mut rect,
                        DT_CENTER | DT_VCENTER | DT_WORDBREAK | DT_NOPREFIX,
                    );
                }

                SelectObject(hdc, old_font);
                let _ = DeleteObject(font.into());
            }
            let _ = EndPaint(hwnd, &ps);
        }
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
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
        let r = WinTipRenderer::with_defaults();
        assert!(r.hwnd.is_none());
    }

    #[test]
    fn hide_on_uncreated_window_is_safe() {
        // 未建窗就调 hide 不该 panic 或崩溃
        let mut r = WinTipRenderer::with_defaults();
        r.hide();
        r.reposition(kf_core::inputtip::TipPosition::new(0, 0, 10, 10));
    }
}
