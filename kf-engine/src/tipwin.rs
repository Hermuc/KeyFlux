//! 提示小窗的 Win32 实现（`kf_core::inputtip::TipRenderer` 的真身）。
//!
//! # 对应 AHK
//!
//! `bin/lib/core/InputTipWindow.ahk`（75 行）—— 一个无边框置顶工具窗，
//! 跟随鼠标显示键入内容或多行候选。
//!
//! # 外观
//!
//! 卡片样式与翻译窗共用「素笺 · Sujian」共享卡片主题 `crate::theme`（单一真源）：底色 `Theme::card`、
//! 文字 `Theme::text`、边框 `Theme::border`、圆角 `CARD_RADIUS`、字体
//! `FONT_FAMILY`，并跟随系统深浅色（卡片改版只改 `crate::theme`，这里自动复用）。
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

use crate::gdi::fill_rect;
use crate::theme::card_rect_px;
use std::sync::atomic::{AtomicBool, Ordering};

use kf_win::api::{
    BeginPaint, CreateFontW, CreateWindowExW, DefWindowProcW, DeleteObject, DestroyWindow,
    DrawTextW, EndPaint, GetClientRect, GetCursorPos, GetSystemMetrics, InvalidateRect,
    RegisterClassW, SelectObject, SetBkMode, SetTextColor, SetWindowPos, ShowWindow,
};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DT_CENTER, DT_NOPREFIX,
    DT_VCENTER, DT_WORDBREAK, FF_DONTCARE, FW_NORMAL, HFONT, HGDIOBJ, OUT_DEFAULT_PRECIS,
    TRANSPARENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DROPSHADOW, CS_HREDRAW, CS_VREDRAW, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE, SWP_NOZORDER,
    SW_HIDE, SW_SHOWNOACTIVATE, WM_PAINT, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

/// 窗口类名。**必须唯一** —— 与其他窗口类撞名会让 `RegisterClassW` 失败。
const CLASS_NAME: &str = "KeyFluxTipWindow";

/// 待绘制的文本。
///
/// # 为什么用全局而不是 `GWLP_USERDATA`
///
/// `wndproc` 是 `extern "system"` 静态函数，拿不到 `self`。
/// `GWLP_USERDATA` 是标准解法，但它要求把 `*mut WinTipRenderer` 存进窗口，
/// 于是**窗口生命周期必须严格短于渲染器**，且 `Drop` 里要先清指针 ——
/// 顺序错了就是 use-after-free。
///
/// 提示窗是**进程内单例**（主循环的 `tip_renderer`、`mouse_tip_renderer` 与
/// `--tip-test` 各自持一个，但从不同时显示）。用一把 `Mutex<String>` 换掉整个
/// 指针生命周期问题，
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

/// 当前主题是否为深色（每次 `show` 读取系统主题，下一次显示生效）。
///
/// 与 [`CURRENT_TEXT`] 同款单例前提；由 `show` 写入、`WM_PAINT` 读取。
static CURRENT_DARK: AtomicBool = AtomicBool::new(false);

/// 提示窗渲染器。
///
/// 持有窗口句柄；`Drop` 时销毁。
pub struct WinTipRenderer {
    hwnd: Option<HWND>,
    registered: bool,
    // 字号（像素）。来自 TipConfig::font_size，由调用方在 new() 时传入。
    font_px: u32,
    // 强制主题：`Some(true)` 深色 / `Some(false)` 浅色；`None` 跟随系统。
    //
    // 只给 `--tip-test --light/--dark` 验收用：系统主题只有一个，
    // 要在同一台机器上看两套配色只能强制。生产路径恒为 `None`。
    force_dark: Option<bool>,
}

impl WinTipRenderer {
    /// 新建渲染器（尚未创建窗口 —— 首次 `show` 时惰性创建）。
    pub fn new(font_px: u32) -> Self {
        Self {
            hwnd: None,
            registered: false,
            font_px,
            force_dark: None,
        }
    }

    /// 强制深浅色（仅 `--tip-test` 验收用）。
    pub fn with_theme(mut self, dark: Option<bool>) -> Self {
        self.force_dark = dark;
        self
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
            style: CS_HREDRAW | CS_VREDRAW | CS_DROPSHADOW,
            lpfnWndProc: Some(wndproc),
            lpszClassName: PCWSTR(name.as_ptr()),
            ..Default::default()
        };
        // 重复注册返回 0 且 GetLastError = ERROR_CLASS_ALREADY_EXISTS，
        // 对我们是成功（另一个实例已注册）。故不检查返回值。
        RegisterClassW(&wc);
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
        // 🔴 WS_EX_NOACTIVATE：点击不抢焦点。缺了它用户的下一个按键会打到提示窗。
        //    WS_EX_TOOLWINDOW：不出现在 Alt+Tab 与任务栏。
        //    WS_EX_TOPMOST：置顶。
        let ex_style = WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
        let hwnd = CreateWindowExW(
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
        );

        match hwnd {
            Ok(h) if !h.is_invalid() => {
                // 外框圆角交给 DWM（与翻译窗一致；区域裁剪/分层窗口拿不到抗锯齿圆角）。
                let _ = crate::dwmround::apply_round_corners(h);
                self.hwnd = Some(h);
                Some(h)
            }
            _ => None,
        }
    }
}

impl Default for WinTipRenderer {
    fn default() -> Self {
        Self::with_defaults()
    }
}

/// 创建提示窗专用的绘制字体。
///
/// 绘制（`WM_PAINT`）与测量（[`measure_text_size`]）**必须共用**本函数，
/// 否则两处字体参数一旦漂移，测出来的宽度就又和实际绘制不一致了。
fn create_tip_font(font_px: u32) -> HFONT {
    let name: Vec<u16> = crate::theme::FONT_FAMILY
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // 负值 = 字符高度（正值是单元格高度，会让行距异常）。
    CreateFontW(
        -(font_px as i32),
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
    )
}

/// 用实际绘制字体测量文本，返回提示窗应使用的尺寸。
///
/// # 为什么不能只靠 `TipConfig::estimate_window_size`
///
/// 估算把 ASCII 当 6px、非 ASCII 当 12px；而 `Microsoft YaHei UI` 16px
/// 的汉字实际约 16px/字。长中文单行（如「程序在后台运行，请从托盘打开」）
/// 按估算算 174px、实际需要约 230px，`DrawTextW` 在窄矩形内没有省略号，
/// 直接把右侧文字裁掉。
///
/// 宽度取**逐行实测的最长行**；高度沿用 `line_height × 行数`（Round 68 已
/// 实测校准），口径由 `TipConfig::window_size_from_measured` 统一。
/// 拿不到 DC / 字体时返回 `None`，调用方回退到估算尺寸。
fn measure_text_size(text: &str, font_px: u32) -> Option<kf_core::inputtip::Size> {
    if text.is_empty() {
        return None;
    }
    let dc = kf_win::create_compatible_dc()?;
    let font = create_tip_font(font_px);
    if font.is_invalid() {
        return None;
    }
    let old = SelectObject(dc.handle(), font.into());
    let mut max_line_w: u32 = 0;
    let mut lines: u32 = 0;
    for line in text.split('\n') {
        lines = lines.saturating_add(1);
        let w = kf_win::text_width(dc.handle(), line).max(0) as u32;
        max_line_w = max_line_w.max(w);
    }
    let _ = SelectObject(dc.handle(), old);
    let _ = DeleteObject(HGDIOBJ(font.0));

    let cfg = kf_core::inputtip::TipConfig::from_ahk_defaults();
    Some(cfg.window_size_from_measured(max_line_w, lines))
}

impl TipRenderer for WinTipRenderer {
    fn show(&mut self, pos: TipPosition, text: &str) {
        let Some(hwnd) = self.ensure_window() else {
            return;
        };
        // 用真实字体度量替换字符估算：估算把全角字按 12px 算，实际 16px 字体
        // 约 16px/字，长中文单行会被裁掉右侧。实测后按新尺寸重新夹进屏幕。
        let pos = match measure_text_size(text, self.font_px) {
            Some(size) => kf_core::inputtip::TipConfig::from_ahk_defaults().fit_position(
                pos,
                size,
                screen_size(),
            ),
            None => pos,
        };
        // 🔴 SW_SHOWNOACTIVATE 而不是 SW_SHOW：后者会把焦点抢过来。
        //    AHK 的 Show("AutoSize Center NoActivate ...") 里 NoActivate 就是这个作用。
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
        let _ = InvalidateRect(Some(hwnd), None, true);
        // 写入待绘制文本，再触发重绘。顺序不能反：先 InvalidateRect 后写文本，
        // WM_PAINT 可能在文本写入前就到达，画出来是上一次的内容。
        if let Ok(mut slot) = CURRENT_TEXT.lock() {
            *slot = text.to_string();
        }
        if let Ok(mut f) = CURRENT_FONT_PX.lock() {
            *f = self.font_px;
        }
        // 系统深浅色每次显示时读取：系统主题切换后下一次提示生效。
        CURRENT_DARK.store(
            self.force_dark
                .unwrap_or_else(crate::theme::system_prefers_dark),
            Ordering::Relaxed,
        );
        let _ = InvalidateRect(Some(hwnd), None, true);
    }

    fn reposition(&mut self, pos: TipPosition) {
        let Some(hwnd) = self.hwnd else {
            return;
        };
        // 隐藏状态下重定位不显示（与 TipState::reposition 的语义一致）。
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

    fn hide(&mut self) {
        if let Some(hwnd) = self.hwnd {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

impl Drop for WinTipRenderer {
    fn drop(&mut self) {
        // 🔴 必须显式销毁：CreateWindowExW 创建的窗口不会随进程退出自动释放资源。
        if let Some(h) = self.hwnd.take() {
            let _ = DestroyWindow(h);
        }
    }
}

/// 屏幕尺寸（`GetSystemMetrics`）。
///
/// 对应 AHK 的 `A_ScreenWidth` / `A_ScreenHeight`。
pub fn screen_size() -> kf_core::inputtip::Size {
    kf_core::inputtip::Size::new(
        GetSystemMetrics(SM_CXSCREEN) as u32,
        GetSystemMetrics(SM_CYSCREEN) as u32,
    )
}

/// 当前鼠标屏幕坐标。
///
/// 对应 `InputTipWindow.ahk:43` 的 `GetPosRelativeScreen(&xpos, &ypos, "Mouse")`。
pub fn mouse_pos() -> kf_core::inputtip::Point {
    use windows::Win32::Foundation::POINT;
    let mut p = POINT::default();
    let _ = GetCursorPos(&mut p);
    kf_core::inputtip::Point::new(p.x, p.y)
}

/// 窗口过程。
///
/// 处理 `WM_PAINT` 绘制文本，其余交给默认处理。
///
/// # 绘制流程（卡片外观复用 `crate::theme`）
///
/// 1. `BeginPaint` 取设备上下文
/// 2. 铺卡片底 + 1px 边框（`card_rect_px`，素笺原语，与翻译窗 / 菜单 / QuickSwitch 浮层共用）
/// 3. 建字体（每次绘制新建 + 删除）
/// 4. `SetBkMode(TRANSPARENT)` + `Theme::text` 作字色
/// 5. `DrawTextW` 居中绘制
/// 6. `EndPaint`
///
/// 🔴 **必须调 `BeginPaint`/`EndPaint`**，不能只用 `GetDC`。
///    缺了 `BeginPaint`，窗口的更新区域永远不被清空 ⇒ `WM_PAINT` 无限重发 ⇒
///    引擎主循环卡死（表现为整个程序假挂）。
extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    use windows::Win32::Graphics::Gdi::PAINTSTRUCT;

    if msg == WM_PAINT {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        if !hdc.is_invalid() {
            let th = crate::theme::of(CURRENT_DARK.load(Ordering::Relaxed));
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let (w, h) = (rc.right.max(1), rc.bottom.max(1));
            // 整窗先铺卡片底色：圆角外沿由 DWM 裁掉，不留未绘制区域。
            fill_rect(hdc, 0, 0, w, h, th.card);
            // 卡片底 + 1px 边框：素笺 · Sujian 共享绘制原语（与翻译窗 / 菜单 / QuickSwitch 浮层共用，改卡片只改 theme）。
            card_rect_px(
                hdc,
                0,
                0,
                w,
                h,
                crate::theme::CARD_RADIUS,
                th.card,
                th.border,
            );

            // 文字。字号 12pt ≈ 16px（96 DPI 下 1pt = 4/3 px）。
            // 与 `measure_text_size` 共用同一字体工厂，保证测量与实际绘制一致。
            let font_px = CURRENT_FONT_PX.lock().map(|f| *f).unwrap_or(16);
            let font = create_tip_font(font_px);
            let old_font = SelectObject(hdc, font.into());

            // 🔴 TRANSPARENT：不设它文字背景会盖住卡片底色
            SetBkMode(hdc, TRANSPARENT);
            SetTextColor(hdc, COLORREF(th.text));

            let text = CURRENT_TEXT.lock().map(|s| s.clone()).unwrap_or_default();
            if !text.is_empty() {
                let mut wide: Vec<u16> = text.encode_utf16().collect();
                let mut rect = rc;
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
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, w, l)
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

    /// 🔴 回归钉：长中文单行实测宽度必须大于字符估算宽度。
    ///
    /// 估算按 12px/全角字，实际 Microsoft YaHei UI 16px 约 16px/字；
    /// 若这里测出的宽度回落到估算值，说明测量用的字体或 DC 不对，
    /// 长提示会被 DrawTextW 裁掉右侧（用户实测截图）。
    #[test]
    fn measured_cjk_prompt_is_wider_than_estimate() {
        let text = "程序在后台运行，请从托盘打开";
        let cfg = kf_core::inputtip::TipConfig::from_ahk_defaults();
        let est = cfg.estimate_window_size(text);
        let measured = super::measure_text_size(text, cfg.font_size);
        let measured = measured.expect("GDI 内存 DC + 字体应可用于测量");
        assert!(
            measured.w > est.w,
            "实测宽必须超过字符估算（否则仍会裁字）：实测 {measured:?} vs 估算 {est:?}"
        );
        assert_eq!(measured.h, est.h, "单行高度口径不变");
    }

    #[test]
    fn measure_text_uses_longest_line_for_multiline() {
        let cfg = kf_core::inputtip::TipConfig::from_ahk_defaults();
        let long = "程序在后台运行，请从托盘打开";
        let multi = format!("a\n{long}\nb");
        let single = super::measure_text_size(long, cfg.font_size).expect("可测量");
        let multi_m = super::measure_text_size(&multi, cfg.font_size).expect("可测量");
        assert_eq!(multi_m.w, single.w, "宽度只看最长行，多行的短行不改变宽度");
        assert_eq!(
            multi_m.h,
            cfg.line_height * 3 + (cfg.margin_y * 2 + cfg.border * 2),
            "3 行高度按行数累加"
        );
    }
}
