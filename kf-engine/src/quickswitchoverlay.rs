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

use std::cell::RefCell;
use std::sync::OnceLock;

use kf_win::winhost::{self, WindowOpts};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use winsafe::{self as w, co};

use crate::gdi::fill_rect;
use crate::quickswitchui::{anchor_rect, hit_test, HitResult, LayoutSpec, PanelRect, Rect};
use crate::theme::card_rect_px;

const CLASS_NAME: &str = "KeyFlux_QuickSwitchOverlay";

static CLASS_REGISTERED: OnceLock<()> = OnceLock::new();

// 配色不再本模块自持：全部取自「素笺 · Sujian」共享卡片主题 `crate::theme`
// （翻译窗 / Tip 窗 / 菜单 / 浮层共用，颜色按 COLORREF 存放，跟随系统浅色/深色）。

/// 当前要绘制的候选（行文本）。
///
/// # 为什么用 `Mutex<Vec<String>>` 而不是传进窗口过程
///
/// 窗口过程由 `winhost` 托管，回调拿不到 `self`。
/// 与 `tipwin` 用同一套做法：模块级状态 + 锁。
/// 锁的代价在 `WM_PAINT` 里可以忽略（绘制比加锁慢几个数量级）。
static ROWS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
static HOVER: std::sync::Mutex<Option<usize>> = std::sync::Mutex::new(None);
static SPEC: std::sync::Mutex<Option<LayoutSpec>> = std::sync::Mutex::new(None);
static PANEL: std::sync::Mutex<Option<PanelRect>> = std::sync::Mutex::new(None);
/// 顶部标题区文字（搜索栏样式）。
static TITLE: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
/// 底部面包屑文字（当前对话框目录）。
static FOOTER: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

/// 主题判定缓存：注册表只读一次（悬停重绘时不再每帧查询）。
static THEME_DARK: OnceLock<bool> = OnceLock::new();

/// 读取并缓存系统深色主题判定。
fn theme_dark() -> bool {
    *THEME_DARK.get_or_init(crate::theme::system_prefers_dark)
}

/// 绘制字体缓存（首次创建，之后跨帧复用；线程结束时随进程回收）。
///
/// 窗口消息在创建窗口的线程上派发，字体句柄也只在那个线程使用，
/// 因此用 thread_local 即可安全缓存 `DeleteObjectGuard<HFONT>`。
struct CachedFonts {
    font: w::guard::DeleteObjectGuard<w::HFONT>,
    small: w::guard::DeleteObjectGuard<w::HFONT>,
    title: w::guard::DeleteObjectGuard<w::HFONT>,
}

thread_local! {
    static FONT_CACHE: RefCell<Option<CachedFonts>> = const { RefCell::new(None) };
}

fn make_cached_font(height_px: i32, weight: i32) -> Option<w::guard::DeleteObjectGuard<w::HFONT>> {
    kf_win::paint::make_font(
        crate::theme::FONT_FAMILY,
        height_px,
        weight,
        co::QUALITY::CLEARTYPE,
    )
    .ok()
}

/// 最近一次点击命中的行。
///
/// # 为什么用全局而不是 `&mut self`
///
/// 窗口过程拿不到 `self`。主循环每轮调 [`OverlayWindow::take_click`] 取走这个值。
static CLICKED: std::sync::Mutex<Option<Option<usize>>> = std::sync::Mutex::new(None);

/// 取窗口的屏幕矩形。
///
/// 失败返回 `None`（窗口已销毁等）。调用方据此放弃显示浮层 ——
/// 拿不到对话框位置就没有锚点，硬猜会画到屏幕中央挡住别的东西。
pub fn window_rect(hwnd: HWND) -> Option<Rect> {
    let (l, t, r, b) = kf_win::window_rect(hwnd)?;
    Some(Rect {
        x: l,
        y: t,
        w: r - l,
        h: b - t,
    })
}

/// 取窗口所在显示器的工作区（已排除任务栏）。
///
/// # 为什么不用 `SystemParametersInfo(SPI_GETWORKAREA)`
///
/// 那个只返回**主显示器**的工作区。多显示器时对话框可能在副屏，
/// 用主屏的矩形算锚点会把浮层放到另一块屏幕上。
///
/// `MonitorFromWindow` + `GetMonitorInfo` 拿的是**该窗口所在**显示器的
/// 工作区，这才是正确的锚点参考系。
pub fn work_area(hwnd: HWND) -> Option<Rect> {
    let ws = winhost::to_winsafe(hwnd)?;
    let mon = ws.MonitorFromWindow(co::MONITOR::DEFAULTTONEAREST);
    let info = mon.GetMonitorInfo().ok()?;
    let r = info.rcWork;
    Some(Rect {
        x: r.left,
        y: r.top,
        w: r.right - r.left,
        h: r.bottom - r.top,
    })
}

/// 把窗口客户区截图（`gdi-capture` 安全 API）后按每 3px 采样成直方图。
///
/// 返回 COLORREF 颜色 → 采样数；抓取失败（GDI 错误/尺寸非法）返回 `None`。
/// `rect` 是窗口的物理屏幕矩形（`GetWindowRect`）。
fn capture_histogram(rect: &w::RECT) -> Option<std::collections::HashMap<u32, usize>> {
    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    if w <= 0 || h <= 0 {
        return None;
    }
    // 捕获整张窗口矩形（WS_POPUP 无边框，窗口矩形 == 客户区）。
    let capture_once = || -> Option<Vec<u8>> {
        let mut surface = gdi_capture::CaptureSurface::new(w, h).ok()?;
        let data = surface.copy_desktop(rect.left, rect.top).ok()?;
        Some(data.to_vec())
    };
    // 刚显示/重绘的窗口在桌面上可能要片刻才出现：短重试几次。
    let mut data = None;
    for attempt in 0..10 {
        if let Some(captured) = capture_once() {
            data = Some(captured);
            break;
        }
        if attempt < 9 {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    let data = data?;

    let mut hist: std::collections::HashMap<u32, usize> = std::collections::HashMap::new();
    // 每 3px 采一个点，够用且快。
    for y in (0..h).step_by(3) {
        for x in (0..w).step_by(3) {
            let idx = ((y * w + x) * 4) as usize;
            if idx + 3 > data.len() {
                continue;
            }
            // gdi-capture 输出 BGRA（字节序 B,G,R,保留）；转成 COLORREF 0x00BBGGRR。
            let b = data[idx] as u32;
            let g = data[idx + 1] as u32;
            let r = data[idx + 2] as u32;
            let c = (b << 16) | (g << 8) | r;
            *hist.entry(c).or_insert(0) += 1;
        }
    }
    Some(hist)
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
            let _ = winhost::register_class(CLASS_NAME, (CS_HREDRAW | CS_VREDRAW).0);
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
                if let Some(ws) = winhost::to_winsafe(hwnd) {
                    let _ = ws.InvalidateRect(None, false);
                }
            }
        }
    }

    /// 按设置覆盖浮层行数（`overlayRows` / `overlayRowsCompact`）。
    ///
    /// 必须在 `show` 之前调用：`show` 用 `self.spec` 算面板高度。
    pub fn set_layout_rows(&mut self, rows: i32, rows_compact: i32) {
        self.spec = self.spec.with_rows(rows, rows_compact);
    }

    /// 显示浮层：给定对话框矩形、候选列表、工作区。
    ///
    /// 返回算出的面板矩形（调用方可用于日志）。
    pub fn show(&mut self, dlg: Rect, work: Rect, rows: &[String]) -> Option<PanelRect> {
        self.show_with_chrome(dlg, work, rows, "Quick Switch", "")
    }

    /// 显示浮层并带顶部标题与底部面包屑（Listary 风格）。
    pub fn show_with_chrome(
        &mut self,
        dlg: Rect,
        work: Rect,
        rows: &[String],
        title: &str,
        footer: &str,
    ) -> Option<PanelRect> {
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
        if let Ok(mut t) = TITLE.lock() {
            *t = title.to_string();
        }
        if let Ok(mut f) = FOOTER.lock() {
            *f = footer.to_string();
        }
        // 清掉上一次的点击，避免复用时立刻触发。
        if let Ok(mut c) = CLICKED.lock() {
            *c = None;
        }

        // 🔴 不加 WS_EX_LAYERED：分层窗口拿不到 DWM 系统圆角；
        //    WS_EX_NOACTIVATE 是「不抢对话框焦点」的硬要求。
        let ex_style = (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST).0;
        let hwnd = match self.hwnd {
            Some(h) => h,
            None => {
                let opts = WindowOpts {
                    class_name: CLASS_NAME,
                    title: CLASS_NAME,
                    visible: false,
                    style: WS_POPUP.0,
                    ex_style,
                    x: panel.x,
                    y: panel.y,
                    width: panel.w,
                    height: panel.h,
                };
                let h = winhost::create_window(opts, overlay_proc).ok()?;
                self.hwnd = Some(h);
                h
            }
        };
        if let Some(ws) = winhost::to_winsafe(hwnd) {
            let _ = ws.SetWindowPos(
                w::HwndPlace::Place(co::HWND_PLACE::TOPMOST),
                w::POINT::with(panel.x, panel.y),
                w::SIZE::with(panel.w, panel.h),
                co::SWP::NOACTIVATE,
            );
            // 🔴 SW_SHOWNOACTIVATE 而不是 SW_SHOW：后者会把焦点抢过来。
            ws.ShowWindow(co::SW::SHOWNOACTIVATE);
            let _ = ws.InvalidateRect(None, true);
        }

        Some(panel)
    }

    /// 隐藏浮层（不销毁窗口，下次复用）。
    pub fn hide(&mut self) {
        if let Some(hwnd) = self.hwnd {
            if let Some(ws) = winhost::to_winsafe(hwnd) {
                ws.ShowWindow(co::SW::HIDE);
            }
        }
        if let Ok(mut h) = HOVER.lock() {
            *h = None;
        }
    }

    /// 原始窗口句柄（自检用）。
    #[allow(dead_code)]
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

    /// 安全的点击模拟入口（自检/测试用，免去跨窗口投递 `WM_LBUTTONUP`）。
    ///
    /// 参数是浮层客户区坐标，内部执行与窗口过程 `WM_LBUTTONUP` 完全相同的
    /// 命中测试并记录点击结果（`take_click` 可取走）；返回命中的行号。
    pub fn simulate_left_up(&mut self, x: i32, y: i32) -> Option<usize> {
        let row = hit_row(x, y);
        if let Ok(mut c) = CLICKED.lock() {
            *c = Some(row);
        }
        row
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

    /// 回读窗口的像素统计（自检用）。
    ///
    /// 返回像素颜色直方图（颜色 → 采样数）。
    ///
    /// # 实现说明
    ///
    /// winsafe 0.0.29 没有安全的 `GetPixel`，改用 `gdi-capture` 的安全
    /// `CaptureSurface::copy_desktop` 抓取窗口屏幕矩形（BGRA），再按每 3px
    /// 采样转回 COLORREF 累加。失败（窗口不可见/GDI 错误）返回 `None`。
    pub fn read_back_pixels(&self) -> Option<std::collections::HashMap<u32, usize>> {
        let hwnd = self.hwnd?;
        let ws = winhost::to_winsafe(hwnd)?;
        let rect = ws.GetWindowRect().ok()?;
        capture_histogram(&rect)
    }

    /// 背景色在 `GetPixel` 里的值（COLORREF = 0x00BBGGRR）。
    ///
    /// 取「素笺 · Sujian」共享卡片主题的卡片底色（与绘制同源，随系统深浅色变化）。
    pub fn bg_colorref() -> u32 {
        crate::theme::of(crate::theme::system_prefers_dark()).card
    }

    /// 诊断快照：窗口是否可见、实际屏幕矩形。
    ///
    /// 自检用。抓屏抓到别的窗口时，必须先分清「没显示」还是「显示了但在别处」。
    pub fn debug_state(&self) -> Option<(bool, Rect, bool)> {
        let hwnd = self.hwnd?;
        let ws = winhost::to_winsafe(hwnd)?;
        let visible = ws.IsWindowVisible();
        let r = window_rect(hwnd)?;
        // 是否真的「在屏幕上层」：检查窗口样式是否带 WS_VISIBLE。
        let has_style = ws.GetWindowLongPtr(co::GWLP::STYLE) as u32;
        let ws_visible = has_style & 0x1000_0000 != 0;
        Some((visible, r, ws_visible))
    }

    /// 客户区尺寸（自检用）。
    pub fn client_size(&self) -> Option<(i32, i32)> {
        let hwnd = self.hwnd?;
        let ws = winhost::to_winsafe(hwnd)?;
        let r = ws.GetClientRect().ok()?;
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
        // 🔴 必须显式销毁：系统创建的窗口不会随进程退出自动释放资源。
        if let Some(h) = self.hwnd.take() {
            let _ = winhost::destroy_window(h);
        }
    }
}

/// 窗口过程：只处理 `WM_PAINT` 与鼠标消息，其余交默认。
///
/// # 🔴 必须 `BeginPaint`/`EndPaint`
///
/// 缺了 `BeginPaint`，窗口的更新区域永远不被清空 ⇒ `WM_PAINT` 无限重发 ⇒
/// 引擎主循环卡死（表现为整个程序假挂）。`tipwin` 里记着同一条。
///
/// 光标：默认窗口过程在 `HTCLIENT` 上设置标准箭头光标，无需自定义处理。
fn overlay_proc(hwnd: HWND, msg: u32, _w: usize, l: isize) -> Option<isize> {
    if msg == WM_PAINT {
        if let Some(ws) = winhost::to_winsafe(hwnd) {
            if let Ok(guard) = ws.BeginPaint() {
                let (w, h) = PANEL
                    .lock()
                    .ok()
                    .and_then(|p| *p)
                    .map(|p| (p.w, p.h))
                    .unwrap_or((400, 220));
                let hdc: &w::HDC = &guard;
                paint(hdc, w, h);
                // EndPaint 由 `guard` 的 Drop 自动调用。
            }
        }
        return Some(0);
    }

    // ── 鼠标：悬停高亮 + 点击选行
    //
    // 🔴 `WS_EX_NOACTIVATE` 只阻止窗口被**激活**，不阻止它收到鼠标消息。
    //    这正是我们要的：用户点浮层时对话框保持前台，
    //    但点击仍然落在浮层上。
    if msg == WM_MOUSEMOVE {
        // lParam 低 16 位 = x，高 16 位 = y（有符号）。
        let raw = l as i32;
        let x = raw & 0xFFFF;
        let y = (raw >> 16) & 0xFFFF;
        let row = hit_row(x, y);
        if let Ok(mut h) = HOVER.lock() {
            if *h != row {
                *h = row;
                // 只重绘，不改变可见性。
                if let Some(ws) = winhost::to_winsafe(hwnd) {
                    let _ = ws.InvalidateRect(None, false);
                }
            }
        }
        return Some(0);
    }
    if msg == WM_LBUTTONUP {
        let raw = l as i32;
        let x = raw & 0xFFFF;
        let y = (raw >> 16) & 0xFFFF;
        let row = hit_row(x, y);
        // 记录点击结果，供主循环取走（窗口过程拿不到 &mut self）。
        if let Ok(mut c) = CLICKED.lock() {
            *c = Some(row);
        }
        return Some(0);
    }

    None
}

/// 窗口内坐标 → 行号（窗口过程用，拿不到 `&self`）。
fn hit_row(px: i32, py: i32) -> Option<usize> {
    let spec = SPEC.lock().ok().and_then(|s| *s)?;
    let count = ROWS.lock().map(|r| r.len()).unwrap_or(0);
    let panel = PANEL.lock().ok().and_then(|p| *p)?;
    match hit_test(panel, spec, px, py, count) {
        HitResult::Row(i) => Some(i),
        _ => None,
    }
}

/// 读取对话框当前目录（供标题/面包屑显示）。
///
/// 失败返回空串（调用方显示默认标题、不画面包屑）。
pub fn dialog_dir_text(hwnd: isize) -> String {
    let h = HWND(hwnd as *mut std::ffi::c_void);
    if h.0.is_null() {
        return String::new();
    }
    crate::dialoginspector::read_dir(h).path.unwrap_or_default()
}

/// 把路径拆成（目录名, 父路径）。根目录与驱动器根的父路径为空。
fn split_name_parent(path: &str) -> (String, String) {
    let trimmed = path.trim_end_matches(['\\', '/']);
    if trimmed.is_empty() {
        return (path.to_string(), String::new());
    }
    // 驱动器根：C: 或 C:\（trim 后长度 2 且第 2 字节是 ':'）。
    if trimmed.len() == 2 && trimmed.as_bytes()[1] == b':' {
        return (path.to_string(), String::new());
    }
    match trimmed.rfind(['\\', '/']) {
        Some(pos) => {
            let name = trimmed[pos + 1..].to_string();
            let parent = trimmed[..pos].to_string();
            (name, parent)
        }
        None => (trimmed.to_string(), String::new()),
    }
}

/// 画一行文本（单行 + 垂直居中 + 可选右对齐/省略）。
#[expect(
    clippy::too_many_arguments,
    reason = "GDI 绘制 helper：参数就是坐标与颜色"
)]
fn draw_text(
    hdc: &w::HDC,
    text: &str,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    color: u32,
    flags: co::DT,
) {
    if text.is_empty() || right <= left {
        return;
    }
    let mut rc = w::RECT {
        left,
        top,
        right,
        bottom,
    };
    kf_win::paint::draw_text(hdc, text, &mut rc, color, flags);
}

/// 实际绘制：Listary V7 风格卡片（搜索栏标题 + 图标行 + 底部面包屑）。
fn paint(hdc: &w::HDC, panel_w: i32, panel_h: i32) {
    let spec = SPEC.lock().ok().and_then(|s| *s).unwrap_or_default();
    let rows = ROWS.lock().map(|r| r.clone()).unwrap_or_default();
    let hover = HOVER.lock().ok().and_then(|h| *h);
    let title = TITLE.lock().ok().map(|t| t.clone()).unwrap_or_default();
    let footer = FOOTER.lock().ok().map(|f| f.clone()).unwrap_or_default();
    // 主题跨帧缓存：悬停跨行时每帧都重绘，若每帧读注册表会拖住窗口线程。
    let th = crate::theme::of(theme_dark());

    // ① 卡片：整窗先铺卡片底色（圆角外沿由 DWM 裁掉），再画 1px 边框。
    fill_rect(hdc, 0, 0, panel_w, panel_h, th.card);
    card_rect_px(
        hdc,
        0,
        0,
        panel_w,
        panel_h,
        crate::theme::CARD_RADIUS,
        th.card,
        th.border,
    );

    // ② 字体：缓存句柄（首次创建，之后复用；线程结束时随进程回收）。
    FONT_CACHE.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            if let (Some(font), Some(small), Some(title_font)) = (
                make_cached_font(13, 400),
                make_cached_font(12, 400),
                make_cached_font(13, 600),
            ) {
                *slot = Some(CachedFonts {
                    font,
                    small,
                    title: title_font,
                });
            }
        }
        let Some(fonts) = slot.as_ref() else {
            return;
        };
        let font: &w::HFONT = &fonts.font;
        let small_font: &w::HFONT = &fonts.small;
        let title_font: &w::HFONT = &fonts.title;

        let _selected_font = hdc.SelectObject(font).ok();
        kf_win::paint::set_transparent_mode(hdc);

        // ③ 顶部搜索栏样式的标题区（圆角胶囊 + 左侧搜索图标 + 标题 + 右侧星标/时钟图标）。
        let bar_l = 8;
        let bar_t = 8;
        let bar_r = panel_w - 8;
        let bar_b = spec.chrome_h - 8;
        card_rect_px(
            hdc,
            bar_l,
            bar_t,
            bar_r,
            bar_b,
            crate::theme::CARD_RADIUS,
            th.chip,
            th.border,
        );
        // 放大镜图标（用 Unicode 符号近似）。
        draw_text(
            hdc,
            "\u{1F50D}",
            bar_l + 8,
            bar_t,
            bar_l + 30,
            bar_b,
            th.muted,
            co::DT::SINGLELINE | co::DT::VCENTER,
        );
        // 标题与右侧图标（标题字体）。
        {
            let _selected_title = hdc.SelectObject(title_font).ok();
            // 标题。
            draw_text(
                hdc,
                &title,
                bar_l + 30,
                bar_t,
                bar_r - 70,
                bar_b,
                th.text,
                co::DT::SINGLELINE | co::DT::VCENTER | co::DT::END_ELLIPSIS,
            );
            // 右侧：收藏（星标）与历史（时钟）图标。
            draw_text(
                hdc,
                "\u{2605}",
                bar_r - 64,
                bar_t,
                bar_r - 38,
                bar_b,
                th.muted,
                co::DT::SINGLELINE | co::DT::VCENTER,
            );
            draw_text(
                hdc,
                "\u{1F552}",
                bar_r - 38,
                bar_t,
                bar_r - 10,
                bar_b,
                th.muted,
                co::DT::SINGLELINE | co::DT::VCENTER,
            );
        }

        // ④ 逐行绘制：悬停浅蓝圆角底 + 文件夹图标 + 目录名 + 父路径 + 右侧附加信息。
        for (i, text) in rows.iter().enumerate() {
            if i as i32 >= spec.rows {
                break;
            }
            let y = spec.chrome_h + i as i32 * spec.row_h;
            if hover == Some(i) {
                card_rect_px(
                    hdc,
                    4,
                    y + 1,
                    panel_w - 4,
                    y + spec.row_h - 1,
                    crate::theme::CARD_RADIUS,
                    th.accent_soft,
                    th.accent_soft,
                );
            }

            let (main, extra) = match text.split_once('\t') {
                Some((a, b)) => (a, b),
                None => (text.as_str(), ""),
            };
            let (name, parent) = split_name_parent(main);

            // 文件夹图标：用 emoji 近似（📁）。
            draw_text(
                hdc,
                "\u{1F4C1}",
                10,
                y,
                30,
                y + spec.row_h,
                th.text,
                co::DT::SINGLELINE | co::DT::VCENTER,
            );

            // 目录名（主色）+ 父路径（灰字，紧跟其后）。
            let name_right = (panel_w - 110).max(120);
            draw_text(
                hdc,
                &name,
                32,
                y,
                name_right,
                y + spec.row_h,
                th.text,
                co::DT::SINGLELINE | co::DT::VCENTER | co::DT::END_ELLIPSIS,
            );
            {
                let _selected_small = hdc.SelectObject(small_font).ok();
                if !parent.is_empty() {
                    // 父路径放在右侧区域靠左，与附加信息共用右侧空间。
                    draw_text(
                        hdc,
                        &parent,
                        panel_w / 2,
                        y,
                        panel_w - 92,
                        y + spec.row_h,
                        th.muted,
                        co::DT::SINGLELINE | co::DT::VCENTER | co::DT::END_ELLIPSIS,
                    );
                }
                if !extra.is_empty() {
                    draw_text(
                        hdc,
                        extra,
                        panel_w - 92,
                        y,
                        panel_w - 6,
                        y + spec.row_h,
                        th.muted,
                        co::DT::SINGLELINE | co::DT::VCENTER | co::DT::RIGHT,
                    );
                }
            }
        }

        // ⑤ 底部面包屑：分隔线 + 当前目录路径。
        if !footer.is_empty() && spec.footer_h > 0 {
            let fy = panel_h - spec.footer_h;
            fill_rect(hdc, 1, fy, panel_w - 1, fy + 1, th.border);
            let _selected_small = hdc.SelectObject(small_font).ok();
            draw_text(
                hdc,
                &footer,
                10,
                fy + 2,
                panel_w - 8,
                panel_h - 2,
                th.muted,
                co::DT::SINGLELINE | co::DT::VCENTER | co::DT::END_ELLIPSIS,
            );
        }
    });
}
