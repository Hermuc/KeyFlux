//! QuickSwitch 浮层的 **Win32 窗口层**。
//!
//! # 职责边界
//!
//! `quickswitchui` 里已经有纯逻辑：锚点几何（`anchor_rect`）、
//! 命中测试（`hit_test` / `row_rect`）、轮询状态机（`PollState`）。
//! 本模块只做「把这些算出来的东西画到屏幕上」以及「把点击换回行号」。
//!
//! 之所以单独一个文件：`quickswitchui.rs` 已 700 行，再塞 Win32 会难读；
//! 而且纯逻辑部分要能脱离窗口测试，混在一起容易让测试拖进 Win32 依赖。
//!
//! # 🔴 不激活是硬要求
//!
//! 浮层用 `WS_EX_NOACTIVATE` + `SW_SHOWNOACTIVATE`。显示后**对话框保持前台**，
//! 用户在文件名框里的键入全部落入对话框 —— 这样用户能边看候选边打字。
//!
//! 反过来（浮层抢焦点）会让用户打一半的文件名跑进浮层，是灾难。
//!
//! # 为什么不用子控件（ListView 之类）
//!
//! 子控件会接收焦点、参与 Tab 序，而本层要求「完全不参与焦点」。
//! 自绘 + 自己算命中，能把这条约束握在手里。

#![cfg(windows)]

use std::sync::OnceLock;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect,
    SelectObject, SetBkMode, SetTextColor, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH,
    DRAW_TEXT_FORMAT, FF_DONTCARE, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PROOF_QUALITY, TRANSPARENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, RegisterClassW,
    SetLayeredWindowAttributes, SetWindowPos, ShowWindow, CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST,
    LWA_ALPHA, SWP_NOACTIVATE, SW_HIDE, SW_SHOWNOACTIVATE, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::quickswitchui::{anchor_rect, hit_test, HitResult, LayoutSpec, PanelRect, Rect};

const CLASS_NAME: &str = "KeyFlux_QuickSwitchOverlay";

static CLASS_REGISTERED: OnceLock<()> = OnceLock::new();

// ── 配色（低对比暖色系）────────────────────────────────
//
// AHK 版用系统默认配色；这里取一组低对比、不刺眼的暖色，
// 因为浮层长时间挂在对话框旁边，纯白会很扎眼。
// 🔴 全部按 **COLORREF** 写，即 `0x00BBGGRR`（B 在高字节，R 在低字节）。
//
//    这是 `CreateSolidBrush` / `SetTextColor` / `FillRect` 要的格式。
//    早先注释把它们当 RGB（`0x00RRGGBB`）描述，导致自检拿 RGB 值
//    去比 BGR 像素，永远「背景色未命中」—— 实际绘制一直是对的。
//
//    读回验证：`BG = 0x00F5F5E8` 解出 R=E8 G=F5 B=F5，即浅米黄。
const BG: u32 = 0x00F5_F5E8; // R=E8 G=F5 B=F5 浅米黄底
const ROW_HOVER: u32 = 0x00DC_EFF5; // R=F5 G=EF B=DC 悬停行（浅蓝）
const TEXT: u32 = 0x0020_2020; // R=20 G=20 B=20 近黑文字
const TEXT_DIM: u32 = 0x0080_8080; // 灰色（当前未用，留作次要信息）

/// 当前要绘制的候选（行文本）。
///
/// # 为什么用 `Mutex<Vec<String>>` 而不是传进 wndproc
///
/// `wndproc` 是 `extern "system"` 自由函数，拿不到 `self`。
/// 与 `tipwin` 用同一套做法：模块级状态 + 锁。
/// 锁的代价在 `WM_PAINT` 里可以忽略（绘制比加锁慢几个数量级）。
static ROWS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
static HOVER: std::sync::Mutex<Option<usize>> = std::sync::Mutex::new(None);
static SPEC: std::sync::Mutex<Option<LayoutSpec>> = std::sync::Mutex::new(None);
static PANEL: std::sync::Mutex<Option<PanelRect>> = std::sync::Mutex::new(None);

/// 最近一次点击命中的行。
///
/// # 为什么用全局而不是 `&mut self`
///
/// `wndproc` 是 `extern "system"` 自由函数，拿不到 `self`。
/// 主循环每轮调 [`OverlayWindow::take_click`] 取走这个值。
static CLICKED: std::sync::Mutex<Option<Option<usize>>> = std::sync::Mutex::new(None);

/// 取窗口的屏幕矩形。
///
/// 失败返回 `None`（窗口已销毁等）。调用方据此放弃显示浮层 ——
/// 拿不到对话框位置就没有锚点，硬猜会画到屏幕中央挡住别的东西。
pub fn window_rect(hwnd: HWND) -> Option<Rect> {
    use windows::Win32::Foundation::RECT as WRECT;
    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

    let mut r = WRECT::default();
    // SAFETY: hwnd 由调用方保证有效；r 是本栈结构。
    unsafe { GetWindowRect(hwnd, &mut r) }.ok()?;
    Some(Rect {
        x: r.left,
        y: r.top,
        w: r.right - r.left,
        h: r.bottom - r.top,
    })
}

/// 取窗口所在显示器的工作区（已排除任务栏）。
///
/// # 为什么不用 `SystemParametersInfo(SPI_GETWORKAREA)`
///
/// 那个只返回**主显示器**的工作区。多显示器时对话框可能在副屏，
/// 用主屏的矩形算锚点会把浮层放到另一块屏幕上。
///
/// `MonitorFromWindow` + `GetMonitorInfoW` 拿的是**该窗口所在**显示器的
/// 工作区，这才是正确的锚点参考系。
pub fn work_area(hwnd: HWND) -> Option<Rect> {
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };

    // SAFETY: hwnd 由调用方保证有效；MONITORINFO 按文档先设 cbSize。
    let mon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    if mon.0.is_null() {
        return None;
    }
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !unsafe { GetMonitorInfoW(mon, &mut mi) }.as_bool() {
        return None;
    }
    let r = mi.rcWork;
    Some(Rect {
        x: r.left,
        y: r.top,
        w: r.right - r.left,
        h: r.bottom - r.top,
    })
}

/// 浮层窗口。
pub struct OverlayWindow {
    hwnd: Option<HWND>,
    spec: LayoutSpec,
    panel: Option<PanelRect>,
}

impl OverlayWindow {
    pub fn new() -> Self {
        Self {
            hwnd: None,
            spec: LayoutSpec::default(),
            panel: None,
        }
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
            // SAFETY: wc 是本栈结构，name 在 wc 存活期间一直有效（上面的 Vec）。
            unsafe { RegisterClassW(&wc) };
        });
    }

    /// 覆盖浮层行数，让面板高度对齐**实际条数**。
    ///
    /// # 为什么需要（2026-12-04 实测）
    ///
    /// `show` 内部按 `spec.rows`（默认 8）算高度，不看 `rows.len()`。
    /// 剪贴板历史只有 3 条时，面板会留出一半空白——截图里非常明显。
    /// quick_switch 不用它是因为那边恒为 8 条候选；剪贴板条数是变的。
    ///
    /// 同时把 `rows_compact` 设成同值：空间不足时不该再缩，否则高度会跳。
    #[allow(dead_code)]
    pub fn set_rows(&mut self, rows: i32) {
        let n = rows.max(1);
        self.spec.rows = n;
        self.spec.rows_compact = n;
    }

    /// 设置高亮行（键盘导航用）。
    ///
    /// # 为什么需要（2026-12-04）
    ///
    /// `HOVER` 原本只由 `WM_MOUSEMOVE` 更新。剪贴板选择器要用 ↑↓ 键移动，
    /// 没有这个方法就只能「键盘选了但看不出选了哪一行」。
    ///
    /// 越界值会被忽略而不是 panic —— 列表长度可能在高亮设置之后变化。
    #[allow(dead_code)]
    pub fn set_hover(&mut self, row: Option<usize>) {
        let Some(hwnd) = self.hwnd else {
            return;
        };
        let count = ROWS.lock().map(|r| r.len()).unwrap_or(0);
        let row = row.filter(|r| *r < count);
        if let Ok(mut h) = HOVER.lock() {
            if *h != row {
                *h = row;
                let _ = unsafe {
                    windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false)
                };
            }
        }
    }

    /// 显示浮层：给定对话框矩形、候选列表、工作区。
    ///
    /// 返回算出的面板矩形（调用方可用于日志）。
    pub fn show(&mut self, dlg: Rect, work: Rect, rows: &[String]) -> Option<PanelRect> {
        Self::ensure_class();

        let panel = anchor_rect(dlg, work, self.spec);
        self.panel = Some(panel);

        // 先把要画的内容写好，再建窗 —— 顺序反了会让第一帧是空的。
        if let Ok(mut r) = ROWS.lock() {
            *r = rows.to_vec();
        }
        if let Ok(mut h) = HOVER.lock() {
            *h = None;
        }
        if let Ok(mut s) = SPEC.lock() {
            *s = Some(self.spec);
        }
        if let Ok(mut p) = PANEL.lock() {
            *p = Some(panel);
        }
        // 清掉上一次的点击，避免复用时立刻触发。
        if let Ok(mut c) = CLICKED.lock() {
            *c = None;
        }

        let name: Vec<u16> = CLASS_NAME
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        // 🔴 WS_EX_LAYERED 是 SetLayeredWindowAttributes 的前提。
        //    没有它，SetLayeredWindowAttributes 返回 ERROR_INVALID_PARAMETER，
        //    窗口以完全不透明出现 —— 淡入淡出静默失效。
        let ex_style = WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;

        let hwnd = self.hwnd.unwrap_or_else(|| unsafe {
            CreateWindowExW(
                ex_style,
                PCWSTR(name.as_ptr()),
                PCWSTR(name.as_ptr()),
                WS_POPUP,
                panel.x,
                panel.y,
                panel.w,
                panel.h,
                None,
                None,
                None,
                None,
            )
            .unwrap_or(HWND(std::ptr::null_mut()))
        });

        if hwnd.0.is_null() {
            return None;
        }
        self.hwnd = Some(hwnd);

        unsafe {
            // 完全不透明：候选列表要看得清，不做半透明。
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                panel.x,
                panel.y,
                panel.w,
                panel.h,
                SWP_NOACTIVATE,
            );
            // 🔴 SW_SHOWNOACTIVATE 而不是 SW_SHOW：后者会把焦点抢过来。
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, true);
        }

        Some(panel)
    }

    /// 隐藏浮层（不销毁窗口，下次复用）。
    pub fn hide(&mut self) {
        if let Some(hwnd) = self.hwnd {
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
        if let Ok(mut h) = HOVER.lock() {
            *h = None;
        }
    }

    /// 原始窗口句柄（自检用：需要向它投递消息）。
    pub fn raw_hwnd(&self) -> Option<HWND> {
        self.hwnd
    }

    /// 窗口是否已创建。
    pub fn is_created(&self) -> bool {
        self.hwnd.is_some()
    }

    /// 取走最近一次点击（无点击返回 `None`）。
    ///
    /// 返回 `Some(Some(row))` 表示点了第 `row` 行，
    /// `Some(None)` 表示点了浮层但不是有效行（标题区/空白行）。
    ///
    /// 🔴 取走而不是只读：同一次点击只能被处理一次，
    ///    否则主循环每轮都会重复跳转。
    pub fn take_click(&mut self) -> Option<Option<usize>> {
        CLICKED.lock().ok()?.take()
    }

    /// 把客户区坐标换成命中结果。
    ///
    /// `px`/`py` 是 `WM_LBUTTONUP` 的 lParam 解出的**客户区**坐标。
    pub fn hit(&self, px: i32, py: i32) -> HitResult {
        let Some(panel) = self.panel else {
            return HitResult::Outside;
        };
        let count = ROWS.lock().map(|r| r.len()).unwrap_or(0);
        hit_test(panel, self.spec, px, py, count)
    }

    /// 取第 `row` 行的原始文本（调用方从中还原路径）。
    pub fn row_text(&self, row: usize) -> Option<String> {
        ROWS.lock().ok()?.get(row).cloned()
    }

    /// 回读窗口客户区的像素统计（自检用）。
    ///
    /// 返回 `(采样数, 背景色数, 其他色数)`。
    ///
    /// # 为什么在进程内回读，而不是外部抓屏
    ///
    /// 外部抓屏有三个坑：125% DPI 下逻辑/物理坐标换算、分层窗口需要 `CAPTUREBLT`、
    /// 以及跨进程的时序竞争（截图时窗口可能还没画完）。
    ///
    /// 进程内 `GetDC(hwnd)` 拿的是**该窗口自己的客户区**，坐标与 DPI 无关，
    /// 且调用时 `WM_PAINT` 已经跑过 —— 三个坑一次绕开。
    ///
    /// 这不是「截图给人看」的替代品（那仍需外部抓屏），
    /// 而是「证明真的画了东西」的机器可判定证据。
    pub fn read_back_pixels(&self) -> Option<std::collections::HashMap<u32, usize>> {
        use windows::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};

        let hwnd = self.hwnd?;
        let (w, h) = self.client_size()?;
        if w <= 0 || h <= 0 {
            return None;
        }
        // SAFETY: hwnd 有效；ReleaseDC 与 GetDC 成对。
        let hdc = unsafe { GetDC(Some(hwnd)) };
        if hdc.is_invalid() {
            return None;
        }
        let mut hist: std::collections::HashMap<u32, usize> = std::collections::HashMap::new();
        // 每 3px 采一个点，够用且快。
        for y in (0..h).step_by(3) {
            for x in (0..w).step_by(3) {
                let c = unsafe { GetPixel(hdc, x, y) };
                // CLR_INVALID = 0xFFFFFFFF
                if c.0 == 0xFFFF_FFFF {
                    continue;
                }
                *hist.entry(c.0).or_insert(0) += 1;
            }
        }
        unsafe {
            let _ = ReleaseDC(Some(hwnd), hdc);
        }
        Some(hist)
    }

    /// 背景色在 `GetPixel` 里的值（COLORREF = 0x00BBGGRR）。
    ///
    /// 🔴 常量 `BG` 是按 COLORREF 写的，所以这里直接返回它，
    ///    不能再做 RGB/BGR 转换 —— 早先在注释里写反过一次，
    ///    导致自检拿 RGB 值去比 BGR 像素，永远是「不匹配」。
    pub fn bg_colorref() -> u32 {
        BG
    }

    /// 诊断快照：窗口是否可见、实际屏幕矩形。
    ///
    /// 自检用。抓屏抓到别的窗口时，必须先分清「没显示」还是「显示了但在别处」。
    pub fn debug_state(&self) -> Option<(bool, Rect, bool)> {
        use windows::Win32::UI::WindowsAndMessaging::IsWindowVisible;
        let hwnd = self.hwnd?;
        let visible = unsafe { IsWindowVisible(hwnd) }.as_bool();
        let r = window_rect(hwnd)?;
        // 是否真的「在屏幕上层」：检查窗口样式是否带 WS_VISIBLE。
        let has_style = unsafe {
            windows::Win32::UI::WindowsAndMessaging::GetWindowLongW(
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::GWL_STYLE,
            )
        } as u32;
        let ws_visible = has_style & 0x1000_0000 != 0;
        Some((visible, r, ws_visible))
    }

    /// 客户区尺寸（自检用）。
    pub fn client_size(&self) -> Option<(i32, i32)> {
        let hwnd = self.hwnd?;
        let mut r = RECT::default();
        // SAFETY: hwnd 非空，r 是本栈结构。
        unsafe { GetClientRect(hwnd, &mut r) }.ok()?;
        Some((r.right - r.left, r.bottom - r.top))
    }
}

impl Default for OverlayWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for OverlayWindow {
    fn drop(&mut self) {
        // 🔴 必须显式销毁：CreateWindowExW 创建的窗口不会随进程退出自动释放资源。
        if let Some(h) = self.hwnd.take() {
            unsafe {
                let _ = DestroyWindow(h);
            }
        }
    }
}

/// 窗口过程：只处理 `WM_PAINT`，其余交默认。
///
/// # 🔴 必须 `BeginPaint`/`EndPaint`
///
/// 缺了 `BeginPaint`，窗口的更新区域永远不被清空 ⇒ `WM_PAINT` 无限重发 ⇒
/// 引擎主循环卡死（表现为整个程序假挂）。`tipwin` 里记着同一条。
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::WM_PAINT;

    use windows::Win32::UI::WindowsAndMessaging::{WM_LBUTTONUP, WM_MOUSEMOVE};

    if msg == WM_PAINT {
        unsafe {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !hdc.is_invalid() {
                let w = PANEL
                    .lock()
                    .ok()
                    .and_then(|p| *p)
                    .map(|p| p.w)
                    .unwrap_or(400);
                paint(hdc, &ps, w);
                let _ = EndPaint(hwnd, &ps);
            }
        }
        return LRESULT(0);
    }

    // ── 鼠标：悬停高亮 + 点击选行
    //
    // 🔴 `WS_EX_NOACTIVATE` 只阻止窗口被**激活**，不阻止它收到鼠标消息。
    //    这正是我们要的：用户点浮层时对话框保持前台，
    //    但点击仍然落在浮层上。
    if msg == WM_MOUSEMOVE {
        // lParam 低 16 位 = x，高 16 位 = y（有符号）。
        let raw = l.0 as i32;
        let x = raw & 0xFFFF;
        let y = (raw >> 16) & 0xFFFF;
        let row = hit_row(x, y);
        if let Ok(mut h) = HOVER.lock() {
            if *h != row {
                *h = row;
                // 只重绘，不改变可见性。
                let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
            }
        }
        return LRESULT(0);
    }
    if msg == WM_LBUTTONUP {
        let raw = l.0 as i32;
        let x = raw & 0xFFFF;
        let y = (raw >> 16) & 0xFFFF;
        let row = hit_row(x, y);
        // 记录点击结果，供主循环取走（wndproc 拿不到 &mut self）。
        if let Ok(mut c) = CLICKED.lock() {
            *c = Some(row);
        }
        return LRESULT(0);
    }

    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

/// 窗口内坐标 → 行号（wndproc 用，拿不到 `&self`）。
fn hit_row(px: i32, py: i32) -> Option<usize> {
    let spec = SPEC.lock().ok().and_then(|s| *s)?;
    let count = ROWS.lock().map(|r| r.len()).unwrap_or(0);
    let panel = PANEL.lock().ok().and_then(|p| *p)?;
    match hit_test(panel, spec, px, py, count) {
        HitResult::Row(i) => Some(i),
        _ => None,
    }
}

/// 实际绘制：底色 + 每行文本。
unsafe fn paint(hdc: windows::Win32::Graphics::Gdi::HDC, ps: &PAINTSTRUCT, panel_w: i32) {
    let spec = SPEC.lock().ok().and_then(|s| *s).unwrap_or_default();
    let rows = ROWS.lock().map(|r| r.clone()).unwrap_or_default();
    let hover = HOVER.lock().ok().and_then(|h| *h);

    // ① 底色。窗口类没设 hbrBackground，必须自己填，
    //    否则更新区是未定义内容（随机像素）。
    let bg = CreateSolidBrush(COLORREF(BG));
    FillRect(hdc, &ps.rcPaint, bg);
    let _ = DeleteObject(bg.into());

    // ② 字体：9pt ≈ 12px。用中文可读的无衬线。
    let face: Vec<u16> = "Microsoft YaHei UI"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let font = CreateFontW(
        -13,
        0,
        0,
        0,
        400,
        0,
        0,
        0,
        DEFAULT_CHARSET,
        OUT_DEFAULT_PRECIS,
        CLIP_DEFAULT_PRECIS,
        PROOF_QUALITY,
        u32::from(DEFAULT_PITCH.0) | u32::from(FF_DONTCARE.0),
        PCWSTR(face.as_ptr()),
    );
    let old_font = SelectObject(hdc, font.into());
    SetBkMode(hdc, TRANSPARENT);

    // ③ 逐行绘制。
    for (i, text) in rows.iter().enumerate() {
        if i as i32 >= spec.rows {
            break;
        }
        let y = spec.chrome_h + i as i32 * spec.row_h;

        // 悬停高亮：整行铺色。
        if hover == Some(i) {
            let hb = CreateSolidBrush(COLORREF(ROW_HOVER));
            let r = RECT {
                left: 0,
                top: y,
                right: 4096,
                bottom: y + spec.row_h,
            };
            FillRect(hdc, &r, hb);
            let _ = DeleteObject(hb.into());
        }

        // 🔴 行文本是 `<路径>\t<附加信息>`，必须**分开画**。
        //
        //    早先整行交给 `DrawTextW`，制表符被画成零宽，
        //    结果 `D:\UserData\Downloads30 次 · 1 小时前` ——
        //    路径和次数粘在一起，看起来像路径的一部分。
        //
        //    现在按 `\t` 切开：路径用主色画左边，附加信息用灰字画右边。
        let (main, extra) = match text.split_once('\t') {
            Some((a, b)) => (a, b),
            None => (text.as_str(), ""),
        };

        // 左侧：路径，占大头。
        SetTextColor(hdc, COLORREF(TEXT));
        let mut wide: Vec<u16> = main.encode_utf16().collect();
        let mut rc = RECT {
            left: 8,
            top: y + 2,
            right: panel_w - 96,
            bottom: y + spec.row_h,
        };
        // DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS
        DrawTextW(
            hdc,
            &mut wide,
            &mut rc,
            DRAW_TEXT_FORMAT(0x0020 | 0x0004 | 0x8000),
        );

        // 右侧：附加信息，灰字，右对齐。
        if !extra.is_empty() {
            SetTextColor(hdc, COLORREF(TEXT_DIM));
            let mut w2: Vec<u16> = extra.encode_utf16().collect();
            let mut rc2 = RECT {
                left: panel_w - 96,
                top: y + 2,
                right: panel_w - 6,
                bottom: y + spec.row_h,
            };
            // DT_SINGLELINE | DT_VCENTER | DT_RIGHT
            DrawTextW(
                hdc,
                &mut w2,
                &mut rc2,
                DRAW_TEXT_FORMAT(0x0020 | 0x0004 | 0x0002),
            );
        }
    }

    SelectObject(hdc, old_font);
    let _ = DeleteObject(font.into());
    let _ = TEXT_DIM;
}
