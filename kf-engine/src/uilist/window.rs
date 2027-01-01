//! 列表控件的窗口与交互层。
//!
//! # 四条实测结论（都是踩坑换来的）
//!
//! 1. **`WS_EX_NOACTIVATE` 不能去掉。** 用户选完就要粘回原窗口，
//!    抢焦点会让粘贴目标消失。这也是剪贴板与 quick_switch 共用同一约束的原因。
//! 2. **窗口外壳圆角用 `SetWindowRgn`，且高度变化后必须重设。**
//!    不重设的话，过滤后窗口变矮，底部圆角消失变直角。
//! 3. **位置修正必须写回。** 每次 `place_near` 都基于记录的位置算，
//!    不写回会累积漂移（每打一个字窗口挪一次）。
//! 4. **刷新内容必须重置滚动。** 过滤后行数骤减，留着旧 scroll 会整屏空白。
//!
//! # 与本控件的新增
//!
//! 参考图有分类页签，所以多了「点击命中页签」这一路；行点击命中要扣除
//! 页签栏与分组标题的高度。

use std::sync::Mutex;

use kf_win::winhost::{self, WindowOpts};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDBLCLK,
    WM_LBUTTONDOWN, WM_MOUSEWHEEL, WM_PAINT, WM_SYSKEYDOWN, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use winsafe::{self as w, co};

use super::model::ListModel;
use super::paint;
use super::theme;

const CLASS_NAME: &str = "KeyFlux_UiList";

/// 无操作多久自动关闭。
///
/// 30 秒：浮层挂在屏幕上不动会让用户以为程序卡了。
pub const IDLE_TIMEOUT_SECS: u64 = 30;

/// 用户的一次决定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// 选中某行（返回该行在 `model.rows` 里的下标，不是可见位置）。
    Confirm(usize),
    /// 取消（Esc / 点空白 / 超时）。
    Cancel,
    /// 切换了分类页签（返回页签下标）。调用方应更新模型后继续等待。
    TabChanged(usize),
    /// 搜索串变了。调用方不需要做什么（过滤在控件内），仅用于持久化。
    QueryChanged(String),
}

/// 全局 UI 状态。
///
/// # 为什么是全局静态
///
/// `wndproc` 是 C 回调，拿不到 `self`，所以状态放在模块级静态量里。
struct UiState {
    model: ListModel,
    /// 选中项：可见列表里的位置（不是 `model.rows` 下标）。
    selected: usize,
    scroll: i32,
    /// 窗口位置与宽度，供刷新时保持不跳。
    panel: Option<(i32, i32, i32)>,
    /// 点击命中结果（`Some(None)` = 点了空白）。
    clicked: Option<Option<usize>>,
    /// 页签点击结果。
    tab_clicked: Option<usize>,
    /// 点了顶部「×」—— 请求关闭。
    close_requested: bool,
    /// 双击命中的行（可见位置）—— 双击 = 直接确认。
    double_clicked: Option<usize>,
    /// 是否正在等待输入。
    visible: bool,
}

static STATE: Mutex<Option<UiState>> = Mutex::new(None);

/// 在锁内改状态。锁中毒时静默忽略（UI 不该因一次 panic 彻底停摆）。
fn with_state<R>(f: impl FnOnce(&mut UiState) -> R) -> Option<R> {
    let mut g = STATE.lock().ok()?;
    g.as_mut().map(f)
}

/// 列表窗口句柄。
pub struct ListWindow {
    hwnd: Option<HWND>,
    /// 键盘钩子。`show` 时装、`hide` 时卸。
    ///
    /// 🔴 必须在 `show` **之前**装：否则浮层刚出现时用户按的键可能已经被
    /// 下面的窗口吃掉，控件收不到。
    hook: Option<super::hook::ListHook>,
}

impl Default for ListWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl ListWindow {
    pub fn new() -> Self {
        Self {
            hwnd: None,
            hook: None,
        }
    }

    fn ensure_class() {
        use std::sync::Once;
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            // 🔴 必须带 CS_DBLCLKS：不带的话系统只送两次 WM_LBUTTONDOWN，
            //    永远不会有 WM_LBUTTONDBLCLK —— 双击确认功能会「代码写了但不生效」。
            let _ = winhost::register_class(CLASS_NAME, (CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS).0);
        });
    }

    /// 计算窗口应有的高度。
    ///
    /// 🔴 必须与 `paint::paint_all` 的纵向排布**逐项对应**，
    /// 否则窗口高度与实际绘制内容会错位（表现为底部被裁或大片空白）。
    /// 尤其是「有 group」与「无 group」的二选一分支：
    /// 早先这里漏了 `LIST_TOP_GAP`，窗口比绘制内容矮 22px。
    fn layout_height(model: &ListModel) -> i32 {
        let mut h = theme::list_top_y(model.group.is_empty());
        let n = model.visible_indices().len().min(theme::MAX_ROWS);
        if n == 0 {
            // 🔴 空列表必须单独给高度（2026-12-05 自查第 1 轮发现）。
            //
            // paint 把「还没有记录 / 没有匹配项」画在 list_top+24、高 20，
            // 也就是要占到 list_top+44。早先空列表只加 6px 底部留白，
            // 算出来 112 再被 clamp 到 120 —— 提示文字整行落在窗口外，
            // 用户切到「文本」页签只会看到一片空白，不知道是没数据还是坏了。
            //
            // 50 = 文字顶端偏移 24 + 文字高 20 + 底部余量 6
            h += 50;
        } else {
            h += (n as i32) * theme::ROW_H;
        }
        h += 6; // 底部留白
        h.clamp(120, theme::MAX_H)
    }

    /// 把窗口放在鼠标附近，且不越出屏幕。
    ///
    /// 返回实际使用的 (x, y)。
    fn place_near(anchor: (i32, i32), w: i32, h: i32) -> (i32, i32) {
        let pt = w::GetCursorPos().unwrap_or_default();
        let _ = anchor;
        let mon = w::HMONITOR::MonitorFromPoint(pt, co::MONITOR::DEFAULTTONEAREST);
        let (l, t, r, b) = match mon.GetMonitorInfo() {
            Ok(mi) => (
                mi.rcWork.left,
                mi.rcWork.top,
                mi.rcWork.right,
                mi.rcWork.bottom,
            ),
            Err(_) => (0, 0, 1920, 1080),
        };

        // 默认放在鼠标右下 12px，越界则翻到另一侧
        let mut x = pt.x + 12;
        let mut y = pt.y + 12;
        if x + w > r {
            x = pt.x - w - 12;
        }
        if y + h > b {
            y = b - h;
        }
        (x.max(l), y.max(t))
    }

    /// 显示列表。返回实际使用的窗口矩形。
    pub fn show(&mut self, model: ListModel) -> Option<(i32, i32, i32, i32)> {
        Self::ensure_class();
        // 钩子先装（见字段注释）
        //
        // 🔴 装不上必须留痕：没有钩子时窗口能正常显示、鼠标能点，
        //    但**键盘完全无响应**（上下键选不了、打字搜不了、Esc 关不掉）。
        //    用户只会觉得「这窗口是死的」，而日志里一个字都没有。
        self.hook = super::hook::ListHook::install();
        if self.hook.is_none() {
            eprintln!("uilist: 键盘钩子安装失败 —— 本窗口将无法响应键盘");
        }
        let h = Self::layout_height(&model);
        let (x, y) = Self::place_near((0, 0), theme::WIN_W, h);

        let ex_style = (WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST).0;
        let hwnd = match self.hwnd {
            Some(h) => h,
            None => {
                let opts = WindowOpts {
                    class_name: CLASS_NAME,
                    title: CLASS_NAME,
                    visible: false,
                    style: WS_POPUP.0,
                    ex_style,
                    x,
                    y,
                    width: theme::WIN_W,
                    height: h,
                };
                match winhost::create_window(opts, list_proc) {
                    Ok(h) => h,
                    Err(error) => {
                        eprintln!("uilist: 窗口创建失败: {error}");
                        return None;
                    }
                }
            }
        };
        if hwnd.0.is_null() {
            return None;
        }
        self.hwnd = Some(hwnd);

        // 首行默认可选：用户唤出后最常做的是「选第一条」
        let first = if model.visible_indices().is_empty() {
            None
        } else {
            Some(0usize)
        };
        if let Ok(mut g) = STATE.lock() {
            *g = Some(UiState {
                model,
                selected: first.unwrap_or(0),
                scroll: 0,
                panel: Some((x, y, theme::WIN_W)),
                clicked: None,
                tab_clicked: None,
                close_requested: false,
                double_clicked: None,
                visible: true,
            });
        }
        // 每次显示都重置空闲计时 —— 否则第二次打开会继承上一次的时间戳而立刻超时。
        reset_activity();

        if let Some(ws) = winhost::to_winsafe(hwnd) {
            apply_round_region(&ws, theme::WIN_W + 1, h + 1);
            let _ = ws.SetLayeredWindowAttributes(kf_win::paint::colorref(0), 255, co::LWA::ALPHA);
            let _ = ws.SetWindowPos(
                w::HwndPlace::Place(co::HWND_PLACE::TOPMOST),
                w::POINT::with(x, y),
                w::SIZE::with(theme::WIN_W, h),
                co::SWP::NOACTIVATE,
            );
            ws.ShowWindow(co::SW::SHOWNOACTIVATE);
            let _ = ws.UpdateWindow();
        }
        Some((x, y, theme::WIN_W, h))
    }

    /// 用新模型刷新内容，保持位置不跳。
    pub fn set_model(&mut self, model: ListModel) -> bool {
        let Some(hwnd) = self.hwnd else {
            return false;
        };
        let new_h = Self::layout_height(&model);
        let changed = with_state(|st| {
            st.model = model;
            // 🔴 刷新必须重置滚动（见模块注释第 4 条）
            st.scroll = 0;
            // 列表空了、或选中项越界（过滤后行数变少）都回到第一行。
            let n = st.model.visible_indices().len();
            if n == 0 || st.selected >= n {
                st.selected = 0;
            }
        });
        if changed.is_none() {
            return false;
        }

        {
            let Some(ws) = winhost::to_winsafe(hwnd) else {
                return false;
            };
            let rc = ws.GetClientRect().unwrap_or_default();
            let (mut x, mut y, w) = (0, 0, rc.right);
            if let Some(p) = with_state(|st| st.panel).flatten() {
                x = p.0;
                y = p.1;
            }
            // 高度变了要重新做边界修正，并写回（见模块注释第 3 条）
            let (nx, ny) = Self::place_near((x - 12, y - 12), w, new_h);
            let _ = with_state(|st| st.panel = Some((nx, ny, w)));
            let _ = ws.SetWindowPos(
                w::HwndPlace::Place(co::HWND_PLACE::TOPMOST),
                w::POINT::with(nx, ny),
                w::SIZE::with(w, new_h),
                co::SWP::NOACTIVATE,
            );
            apply_round_region(&ws, w + 1, new_h + 1);
            let _ = ws.InvalidateRect(None, false);
        }
        true
    }

    /// 轮询一次用户输入。返回决定或 `None`（继续等）。
    pub fn poll_action(&mut self) -> Option<Action> {
        let visible = with_state(|st| st.visible).unwrap_or(false);
        if !visible {
            return None;
        }
        pump_messages();

        // 顶部「×」：直接取消（关闭浮层，不返回条目）
        if with_state(|st| st.close_requested).unwrap_or(false) {
            with_state(|st| st.close_requested = false);
            touch_activity();
            return Some(Action::Cancel);
        }

        // 双击行：等同「确认这一行」
        //
        // 🔴 必须**在页签判定之前**消费：双击是一条独立通道
        //    （WM_LBUTTONDBLCLK → double_clicked），与单击的 selected 互不干扰。
        if let Some(vis_pos) = with_state(|st| st.double_clicked.take()).flatten() {
            touch_activity();
            let row_idx =
                with_state(|st| st.model.visible_indices().get(vis_pos).copied()).flatten();
            if let Some(idx) = row_idx {
                return Some(Action::Confirm(idx));
            }
        }

        // 页签点击
        let tab = with_state(|st| st.tab_clicked.take()).flatten();
        if let Some(i) = tab {
            touch_activity();
            with_state(|st| {
                st.model.active_tab = i;
            });
            return Some(Action::TabChanged(i));
        }

        // 行点击
        // 🔴 clicked 本身是 Option<Option<usize>>，with_state 又包一层，
        //    必须 flatten 两次才能拿到「点没点 / 点了哪行」。
        let click = with_state(|st| st.clicked.take()).flatten();
        if let Some(c) = click {
            touch_activity();
            match c {
                Some(vis_pos) => {
                    let row_idx =
                        with_state(|st| st.model.visible_indices().get(vis_pos).copied()).flatten();
                    if let Some(idx) = row_idx {
                        return Some(Action::Confirm(idx));
                    }
                    return Some(Action::Cancel);
                }
                None => return Some(Action::Cancel),
            }
        }

        // 键盘
        if let Some(key) = poll_nav_key() {
            touch_activity();
            match key {
                NavKey::Up => {
                    with_state(|st| {
                        st.selected = st.selected.saturating_sub(1);
                        ensure_visible(st);
                    });
                }
                NavKey::Down => {
                    with_state(|st| {
                        let n = st.model.visible_indices().len();
                        if n > 0 && st.selected + 1 < n {
                            st.selected += 1;
                        }
                        ensure_visible(st);
                    });
                }
                NavKey::Enter => {
                    let row_idx =
                        with_state(|st| st.model.visible_indices().get(st.selected).copied())
                            .flatten();
                    if let Some(idx) = row_idx {
                        return Some(Action::Confirm(idx));
                    }
                }
                NavKey::Esc => return Some(Action::Cancel),
                NavKey::Backspace => {
                    // 🔴 空搜索词时退格必须**什么都不做**（2026-12-05 自查第 4 轮）。
                    //
                    // 早先无条件返回 `QueryChanged("")`，即使 query 本来就是空的。
                    // 宿主收到 QueryChanged 会 set_model，而 set_model 会
                    // **把 selected 和 scroll 一起重置**。于是：用户在长列表里
                    // 选到第 10 行，随手按一下退格（搜索框本来就是空的），
                    // 选中项立刻跳回第一行 —— 一个「无效键」产生了副作用。
                    let q = with_state(|st| {
                        let next = backspace_query(&st.model.query);
                        if let Some(ref s) = next {
                            st.model.query = s.clone();
                        }
                        next
                    })
                    .flatten();
                    if let Some(q) = q {
                        return Some(Action::QueryChanged(q));
                    }
                }
                NavKey::Digit(n) => {
                    let vis = if n == 0 { 9 } else { (n - 1) as usize };
                    let row_idx =
                        with_state(|st| st.model.visible_indices().get(vis).copied()).flatten();
                    if let Some(idx) = row_idx {
                        return Some(Action::Confirm(idx));
                    }
                }
            }
        }

        // 可打印字符 → 追加到搜索串
        let chars = drain_chars();
        if !chars.is_empty() {
            touch_activity();
            let q = with_state(|st| {
                st.model.query.push_str(&chars);
                st.scroll = 0;
                st.selected = 0;
                st.model.query.clone()
            })?;
            return Some(Action::QueryChanged(q));
        }

        // 滚轮
        let dy = take_wheel();
        if dy != 0 {
            touch_activity();
            let hwnd = self.hwnd;
            with_state(|st| {
                let n = st.model.visible_indices().len();
                let total = n as i32;
                let max = (total - view_rows(n, st.model.group.is_empty())).max(0) * theme::ROW_H;
                st.scroll = (st.scroll - dy).clamp(0, max);
            });
            if let Some(h) = hwnd {
                if let Some(ws) = winhost::to_winsafe(h) {
                    let _ = ws.InvalidateRect(None, false);
                }
            }
        }

        // 超时
        if shown_too_long() {
            return Some(Action::Cancel);
        }
        None
    }

    /// 隐藏并清理。
    pub fn hide(&mut self) {
        // 先卸钩子：窗口还没消失时钩子继续吞键会「吃掉」用户的正常输入
        self.hook = None;
        if let Some(hwnd) = self.hwnd {
            if let Some(ws) = winhost::to_winsafe(hwnd) {
                ws.ShowWindow(co::SW::HIDE);
            }
        }
        if let Ok(mut g) = STATE.lock() {
            *g = None;
        }
    }

    /// 销毁窗口（进程退出前调用）。
    pub fn destroy(&mut self) {
        if let Some(hwnd) = self.hwnd.take() {
            let _ = winhost::destroy_window(hwnd);
        }
        if let Ok(mut g) = STATE.lock() {
            *g = None;
        }
    }

    /// 窗口当前是否可见。
    ///
    /// 供调用方在「用户已手动关闭」时避免重复 `hide()`（重复 hide 会重置状态，
    /// 让 `shown_too_long` 的计时重新开始）。
    #[expect(dead_code, reason = "对外查询接口，当前调用方直接用返回值判断")]
    pub fn is_visible(&self) -> bool {
        with_state(|st| st.visible).unwrap_or(false)
    }
}

/// 退格后的搜索串。返回 `None` 表示**这次按键应当被忽略**。
///
/// 空串时返回 None —— 宿主据此跳过 `QueryChanged`，从而避免
/// `set_model` 把 selected / scroll 重置（见调用点注释）。
fn backspace_query(q: &str) -> Option<String> {
    if q.is_empty() {
        return None;
    }
    let mut s = q.to_string();
    s.pop();
    Some(s)
}

/// 实际可视行数 —— 按**窗口真实高度**算，不是按 MAX_H 假设。
///
/// # 🔴 为什么不能直接用 MAX_H
///
/// 窗口高度是 `min(list_top + total*ROW_H + 6, MAX_H)`。当 total ≤ 12 时
/// 窗口比 MAX_H 矮，实际可视行数就等于 total；只有 total 大到撑满 MAX_H
/// 时才是 12 行。
///
/// 早先固定按 MAX_H 推算，在需要滚动的场景里把视口算成 12×52 = 624px，
/// 而实际是 760−106−6 = 648px —— 差 24px（约半行）。表现是：向下移动选中项时
/// 比实际需要**提前半行**开始滚动，选中项与底边总留一条缝。
fn view_rows(total: usize, group_empty: bool) -> i32 {
    let list_top = theme::list_top_y(group_empty);
    let full = list_top + total as i32 * theme::ROW_H + 6;
    let win_h = full.min(theme::MAX_H);
    ((win_h - list_top - 6) / theme::ROW_H).max(1)
}

/// 把选中项滚进可视区。
fn ensure_visible(st: &mut UiState) {
    let vis_top = (st.selected as i32) * theme::ROW_H;
    let vis_bottom = vis_top + theme::ROW_H;
    let n = st.model.visible_indices().len();
    let view_h = view_rows(n, st.model.group.is_empty()) * theme::ROW_H;
    if vis_top < st.scroll {
        st.scroll = vis_top;
    } else if vis_bottom > st.scroll + view_h {
        st.scroll = vis_bottom - view_h;
    }
    st.scroll = st.scroll.max(0);
}

/// 最后一次用户操作的时刻（UNIX 秒）。
///
/// 🔴 2026-12-05 自查第 3 轮：这里是**空闲**超时的锚点，不是「显示时刻」。
///
/// 早先叫 `SHOWN_AT`，只在第一次调用时写入、之后**从不刷新** ——
/// 于是语义变成「浮层显示满 30 秒就关」，与 `IDLE_TIMEOUT_SECS` 注释里写的
/// 「无操作多久自动关闭」不符。两个实际后果：
///
/// 1. 用户对着长列表慢慢滚动/思考，到 30 秒被**无条件关掉**，正在做的事被中断；
/// 2. 它是 `static`，跨次 `show` 不重置 —— **同一进程里第二次打开浮层会立刻超时**
///    （`at` 还是上一次的旧时间戳）。插件反复调 `kf.ui.list` 时必然踩到。
static LAST_ACTIVITY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 记录一次用户操作，把空闲计时清零。
fn touch_activity() {
    LAST_ACTIVITY.store(now_secs(), std::sync::atomic::Ordering::Relaxed);
}

/// 每次 `show` 都重置计时 —— 否则第二次打开会继承上一次的时间戳。
fn reset_activity() {
    touch_activity();
}

/// 纯判定：从 `last` 到 `now` 的空闲是否已达到上限。
///
/// 抽出成纯函数是为了能单测 —— 真正的判定要等 30 秒，单元测试等不起。
/// `saturating_sub` 保证时钟回拨（now < last）时不会下溢成天文数字而立即超时。
fn is_idle_timeout(last: u64, now: u64, limit: u64) -> bool {
    now.saturating_sub(last) >= limit
}

fn shown_too_long() -> bool {
    let at = LAST_ACTIVITY.load(std::sync::atomic::Ordering::Relaxed);
    if at == 0 {
        // 还没初始化（例如没走 show）—— 现在开始计时，不算超时
        touch_activity();
        return false;
    }
    is_idle_timeout(at, now_secs(), IDLE_TIMEOUT_SECS)
}

fn pump_messages() {
    let _ = winhost::pump();
}

/// 给窗口设置圆角区域（高度变化后必须重设，否则底部圆角变直角）。
///
/// winsafe 0.0.29 的 `HRGN::CreateRoundRectRgn` 把 `bounds.top` 误传两次
/// （区域高度恒为 0），这里用路径 API（`BeginPath` + `RoundRect` +
/// `EndPath` + `PathToRegion`）生成等价圆角区域；`SetWindowRgn` 成功后
/// 区域归窗口所有，`leak()` 防止 RAII 守卫重复删除。
fn make_round_region(w: i32, h: i32) -> Option<w::guard::DeleteObjectGuard<w::HRGN>> {
    let screen_guard = w::HWND::DESKTOP.GetDC().ok()?;
    let screen: &w::HDC = &screen_guard;
    let dc_guard = screen.CreateCompatibleDC().ok()?;
    let dc: &w::HDC = &dc_guard;
    let brush = w::HBRUSH::CreateSolidBrush(kf_win::paint::colorref(0x00FF_FFFF)).ok()?;
    let pen = w::HPEN::CreatePen(co::PS::SOLID, 1, kf_win::paint::colorref(0)).ok()?;
    let _b = dc.SelectObject(&*brush);
    let _p = dc.SelectObject(&*pen);
    dc.BeginPath().ok()?;
    dc.RoundRect(
        w::RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        },
        w::SIZE { cx: 16, cy: 16 },
    )
    .ok()?;
    dc.EndPath().ok()?;
    dc.PathToRegion().ok()
}

fn apply_round_region(ws: &w::HWND, w: i32, h: i32) {
    if let Some(mut rgn) = make_round_region(w, h) {
        if ws.SetWindowRgn(&rgn, true).is_ok() {
            let _ = rgn.leak();
        }
    }
}

/// 导航键。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavKey {
    Up,
    Down,
    Enter,
    Esc,
    Backspace,
    Digit(u8),
}

fn poll_nav_key() -> Option<NavKey> {
    let v = super::hook::take_key();
    if v == 0 {
        return None;
    }
    match v {
        super::hook::HK_UP => Some(NavKey::Up),
        super::hook::HK_DOWN => Some(NavKey::Down),
        super::hook::HK_ENTER => Some(NavKey::Enter),
        super::hook::HK_ESC => Some(NavKey::Esc),
        super::hook::HK_BACKSPACE => Some(NavKey::Backspace),
        v if v >= super::hook::HK_DIGIT_BASE => {
            // 10 → 数字 0，11 → 1 … 19 → 9
            Some(NavKey::Digit((v - super::hook::HK_DIGIT_BASE) as u8))
        }
        _ => None,
    }
}

/// 取出排队的可打印字符。
fn drain_chars() -> String {
    super::hook::take_chars()
}

/// 累计的滚轮增量（像素）。
///
/// `wndproc` 累加，`poll_action` 取走并清零。
static WHEEL: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// 取出累计的滚轮增量。
fn take_wheel() -> i32 {
    WHEEL.swap(0, std::sync::atomic::Ordering::Relaxed)
}

/// 计算每个页签的命中区间 (x0, x1)。
///
/// # 必须与 paint::paint_all 的排布完全一致
///
/// 绘制时：从 PAD 起，每个页签占 18 + 文字宽，页签之间间距 24。
/// 早先命中用的是「粗略 76px 等分」，而实际宽度随文字长度变化
/// （「全部」比「收藏」窄），点「文件」会切到别的页签。
///
/// 区间左右各外扩 6px，吃掉页签间距的一半 —— 否则两个页签之间
/// 会留下一条「点了没反应」的死区。
fn tab_bounds_of(model: &ListModel) -> Vec<(i32, i32)> {
    let mut out = Vec::with_capacity(model.tabs.len());
    let mut tx = theme::PAD;
    for tab in &model.tabs {
        let w = 18 + super::paint::measure_text(&tab.label, theme::FONT_TAB, 400);
        out.push((tx - 6, tx + w + 6));
        tx += w + 24;
    }
    out
}

/// 「剪贴板 ×」关闭叉的命中区间 (x0, x1)。
///
/// 必须与 `paint` 的胶囊布局逐项一致：
/// 左段宽 = LEAD + ICON_W + ICON_GAP + 标题宽 + 15，
/// × 起点 = 左段末端 + 13 + 副标题宽 + 5。
///
/// 命中区左右各外扩几像素，20px 的叉太小、贴着边缘点很容易点空。
/// 供自检入口打印页签真实边界（自动化点击验证用）。
pub(crate) fn tab_bounds_for_debug() -> Vec<(i32, i32)> {
    with_state(|st| tab_bounds_of(&st.model)).unwrap_or_default()
}

pub(crate) fn close_bounds_of() -> Option<(i32, i32)> {
    with_state(|st| {
        let m = &st.model;
        if m.caption_alt.is_empty() {
            return None;
        }
        let tw = super::paint::measure_text(&m.caption, theme::FONT_MAIN, 700);
        let atw = super::paint::measure_text(&m.caption_alt, theme::FONT_MAIN, 400);
        let xw = super::paint::measure_text("×", theme::FONT_MAIN, 400);
        const ICON_W: i32 = 15;
        const ICON_GAP: i32 = 7;
        const LEAD: i32 = 11;
        let chip_w = LEAD + ICON_W + ICON_GAP + tw + 15;
        let alt_x = theme::PAD + chip_w;
        let x_start = alt_x + 13 + atw + 5;
        Some((x_start - 4, x_start + xw + 6))
    })
    .flatten()
}

/// 命中判定的**纯函数**部分：只吃几何数据，不碰全局状态。
///
/// 抽出来是为了能表驱动单测 —— 块判断依赖 `with_state`，
/// 而「点在页签间隙」「点在第 1 行上边缘」这类边界只能靠精确坐标验证。
///
/// # 坐标系
///
/// `px`/`py` 是**客户区坐标**（`WM_LBUTTONDOWN` 的 lParam 已转为有符号）。
/// `list_top` 是列表首行顶端（与 paint / layout_height 同源）。
fn hit_test_at(
    px: i32,
    py: i32,
    rows: usize,
    tabs: usize,
    list_top: i32,
    tab_bounds: &[(i32, i32)],
    close_bounds: Option<(i32, i32)>,
) -> Hit {
    // 任何坐标为负都视为「不在窗口内」——防止 (py - list_top) 为负时
    // 整除截断成 0 而误命中第 1 行。
    if px < 0 || py < 0 {
        return Hit::None;
    }

    // 顶部胶囊区：只有「×」可点（左段是当前页签，点了无动作）
    if py < theme::TOP_H {
        if let Some((x0, x1)) = close_bounds {
            if px >= x0 && px < x1 {
                return Hit::Close;
            }
        }
        return Hit::None;
    }

    // 分类页签区
    if (theme::TOP_H..theme::TOP_H + theme::TABBAR_H).contains(&py) && tabs > 0 {
        // 用**真实页签宽度**命中，不再拿固定 76px 估算：
        // 页签宽度随文字长度变化（「全部」比「收藏」窄），等宽估算会点错。
        for (i, (x0, x1)) in tab_bounds.iter().enumerate() {
            if px >= *x0 && px < *x1 {
                return Hit::Tab(i);
            }
        }
        return Hit::None;
    }

    if py < list_top {
        return Hit::None;
    }
    let vis = ((py - list_top) / theme::ROW_H) as usize;
    if vis < rows {
        Hit::Row(vis)
    } else {
        Hit::Empty
    }
}

/// 点击命中：从全局状态取几何数据，交给 `hit_test_at` 判定。
fn hit_test(px: i32, py: i32) -> Hit {
    // 🔴 起点与 paint / layout_height 同源（theme::list_top_y）：
    //    早先三处各算一遍，加 LIST_TOP_GAP 时只改了 paint，
    //    表现为「点第 2 行却选中第 1 行」，错位 22px。
    let Some((rows, tabs, list_top, tab_bounds)) = with_state(|st| {
        (
            st.model.visible_indices().len(),
            st.model.tabs.len(),
            theme::list_top_y(st.model.group.is_empty()),
            tab_bounds_of(&st.model),
        )
    }) else {
        return Hit::None;
    };
    hit_test_at(px, py, rows, tabs, list_top, &tab_bounds, close_bounds_of())
}

#[derive(Debug, PartialEq, Eq)]
enum Hit {
    Row(usize),
    Tab(usize),
    /// 顶部「剪贴板 ×」的关闭叉。
    ///
    /// 🔴 早先 hit_test 只覆盖「页签」与「行」两块区域，顶部胶囊整个不在
    /// 判定范围内 —— 参考图上明明画着 ×，点下去却什么都没发生。
    /// 这是 2026-12-05 功能自查发现的第二个缺陷。
    Close,
    Empty,
    None,
}

fn list_proc(hwnd: HWND, msg: u32, wparam: usize, lparam: isize) -> Option<isize> {
    let ws = winhost::to_winsafe(hwnd);
    match msg {
        WM_PAINT => {
            let Some(ws) = ws else {
                return Some(0);
            };
            let Ok(guard) = ws.BeginPaint() else {
                return Some(0);
            };
            let hdc: &w::HDC = &guard;
            let rc = ws.GetClientRect().unwrap_or_default();
            let snapshot = with_state(|st| (st.model.clone(), st.selected, st.scroll));
            if let Some((model, sel, scroll)) = snapshot {
                let vis = model.visible_indices().len();
                let sel_opt = if vis == 0 { None } else { Some(sel) };
                paint::paint_all(hdc, rc.right, rc.bottom, &model, sel_opt, scroll);
            }
            Some(0)
        }
        WM_ERASEBKGND => Some(1),
        // 双击 = 直接确认这一行（文件管理器的通用习惯）
        WM_LBUTTONDBLCLK => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            if let Hit::Row(i) = hit_test(x, y) {
                let _ = with_state(|st| st.double_clicked = Some(i));
            }
            if let Some(ws) = ws {
                let _ = ws.InvalidateRect(None, false);
            }
            Some(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let __hit = hit_test(x, y);
            eprintln!("uilist: click ({x},{y}) -> {:?}", __hit);
            match __hit {
                Hit::Row(i) => {
                    // 🔴 单击只「选中」，**不确认**。
                    //
                    // 早先这里是 `st.clicked = Some(Some(i))` ⇒ poll_action 立刻
                    // 返回 Confirm ⇒ 窗口关闭并把条目粘出去。用户点一下（哪怕只是
                    // 想看看）就触发了粘贴 —— 剪贴板管理器最典型的误操作。
                    //
                    // 正确交互：单击高亮选中，双击或回车才确认。参考图第 1 行
                    // 画着选中框也说明「选中」是一个独立状态、不等于执行。
                    let _ = with_state(|st| st.selected = i);
                }
                Hit::Tab(i) => {
                    let _ = with_state(|st| st.tab_clicked = Some(i));
                }
                Hit::Close => {
                    // 点「×」= 取消（关闭浮层，不返回任何条目）
                    let _ = with_state(|st| st.close_requested = true);
                }
                Hit::Empty => {
                    let _ = with_state(|st| st.clicked = Some(None));
                }
                Hit::None => {}
            }
            if let Some(ws) = ws {
                let _ = ws.InvalidateRect(None, false);
            }
            Some(0)
        }
        WM_MOUSEWHEEL => {
            // 滚轮增量：每个 notch 是 120，按 3 行折算后累加。
            // 累加而不是直接滚动：一次手势会产生多个 WM_MOUSEWHEEL，
            // 累加后由 poll_action 统一应用，避免每个消息都重算一次边界。
            let delta = ((wparam >> 16) & 0xFFFF) as u16 as i16 as i32;
            let step = (delta / 120) * theme::ROW_H * 3;
            WHEEL.fetch_add(step, std::sync::atomic::Ordering::Relaxed);
            if let Some(ws) = ws {
                let _ = ws.InvalidateRect(None, false);
            }
            Some(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => Some(0),
        WM_DESTROY => Some(0),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::uilist::model::Row;
    // ── 鼠标命中（2026-12-05 自查第 5 轮）────────────────────

    // 🔴 必须用真实函数，不能硬编码。
    //    我一开始写的是 106（自己心算 46+38+22），实际是 107 —— 少算了 page
    //    分隔线的那 1px。测试用错常量照样能"通过"，却与真实行为脱节。
    fn lt() -> i32 {
        theme::list_top_y(true)
    }
    const ROW: i32 = 52;

    fn hit(
        px: i32,
        py: i32,
        rows: usize,
        tab_bounds: &[(i32, i32)],
        close: Option<(i32, i32)>,
    ) -> Hit {
        hit_test_at(px, py, rows, 5, lt(), tab_bounds, close)
    }

    /// 负坐标一律不命中 —— 防止 (py-list_top) 为负时整除截断成 0 而误选第 1 行。
    #[test]
    fn negative_coords_hit_nothing() {
        assert_eq!(hit(-1, 200, 8, &[], None), Hit::None);
        assert_eq!(hit(100, -1, 8, &[], None), Hit::None);
        assert_eq!(hit(-1, -1, 8, &[], None), Hit::None);
    }

    /// 顶部区域只有「×」可点，其余位置不命中。
    #[test]
    fn top_area_only_close_is_clickable() {
        let close = Some((176, 198));
        assert_eq!(hit(180, 22, 8, &[], close), Hit::Close, "× 中心应命中");
        assert_eq!(hit(176, 22, 8, &[], close), Hit::Close, "× 左边界含");
        assert_eq!(hit(197, 22, 8, &[], close), Hit::Close, "× 右边界内");
        assert_eq!(hit(198, 22, 8, &[], close), Hit::None, "× 右边界外");
        assert_eq!(hit(50, 22, 8, &[], close), Hit::None, "左段胶囊不可点");
        assert_eq!(hit(400, 22, 8, &[], None), Hit::None, "没有 alt 时不命中");
    }

    /// 页签命中用真实宽度：左闭右开，间隙不命中。
    #[test]
    fn tab_bounds_are_half_open() {
        let tabs = [(18, 80), (86, 150), (156, 220)];
        assert_eq!(hit(18, 65, 8, &tabs, None), Hit::Tab(0), "左边界含");
        assert_eq!(hit(79, 65, 8, &tabs, None), Hit::Tab(0), "右边界内");
        assert_eq!(hit(80, 65, 8, &tabs, None), Hit::None, "右边界外是间隙");
        assert_eq!(hit(85, 65, 8, &tabs, None), Hit::None, "间隙不命中");
        assert_eq!(hit(86, 65, 8, &tabs, None), Hit::Tab(1));
        assert_eq!(hit(219, 65, 8, &tabs, None), Hit::Tab(2));
        assert_eq!(hit(300, 65, 8, &tabs, None), Hit::None, "页签区右侧空白");
    }

    /// 行命中：每行 ROW_H 高，首行从 list_top 开始。
    #[test]
    fn row_hit_is_row_height_based() {
        assert_eq!(hit(100, lt() - 1, 8, &[], None), Hit::None, "列表上方");
        assert_eq!(hit(100, lt(), 8, &[], None), Hit::Row(0), "第 1 行顶端");
        assert_eq!(
            hit(100, lt() + ROW - 1, 8, &[], None),
            Hit::Row(0),
            "第 1 行底端"
        );
        assert_eq!(
            hit(100, lt() + ROW, 8, &[], None),
            Hit::Row(1),
            "第 2 行顶端"
        );
        assert_eq!(
            hit(100, lt() + 7 * ROW, 8, &[], None),
            Hit::Row(7),
            "第 8 行"
        );
        assert_eq!(
            hit(100, lt() + 8 * ROW, 8, &[], None),
            Hit::Empty,
            "第 9 行位置无数据"
        );
    }

    /// 空列表：列表区任何位置都是 Empty，不会 panic 或越界。
    #[test]
    fn empty_list_never_hits_row() {
        assert_eq!(hit(100, lt(), 0, &[], None), Hit::Empty);
        assert_eq!(hit(100, lt() + 500, 0, &[], None), Hit::Empty);
    }

    /// tabs 为 0 时页签区域不拦截，坐标继续向下判定。
    #[test]
    fn no_tabs_falls_through_tab_band() {
        // py=65 本来是页签带，但没有页签 ⇒ 要看 list_top(106) 判定
        assert_eq!(hit_test_at(100, 65, 8, 0, lt(), &[], None), Hit::None);
    }

    /// 页签带下边缘之外（py = TOP_H+TABBAR_H）不属于页签。
    #[test]
    fn below_tab_band_is_not_tab() {
        let tabs = [(18, 400)];
        let y = theme::TOP_H + theme::TABBAR_H;
        assert_eq!(
            hit(100, y, 8, &tabs, None),
            Hit::None,
            "页签带下方应进入列表前判定"
        );
    }

    // ── 键盘与视口（2026-12-05 自查第 4 轮）──────────────────

    /// 空搜索词退格必须被忽略（否则会重置选中项）。
    #[test]
    fn backspace_on_empty_query_is_noop() {
        assert_eq!(backspace_query(""), None);
    }

    /// 非空搜索词退格删一个字符；单字符删成空串（这是有效的变更）。
    #[test]
    fn backspace_removes_one_char() {
        assert_eq!(backspace_query("abc"), Some("ab".to_string()));
        assert_eq!(backspace_query("a"), Some(String::new()));
    }

    /// 中文按字符退格，不是按字节。
    #[test]
    fn backspace_handles_multibyte() {
        assert_eq!(backspace_query("剪贴板"), Some("剪贴".to_string()));
    }

    /// 视口行数：行数不超过一屏就是全部行；超过则等于满屏行数。
    #[test]
    fn view_rows_matches_window_height() {
        // 空 group（list_top = 106）
        assert_eq!(view_rows(8, true), 8, "8 行全可见");
        assert_eq!(view_rows(12, true), 12, "12 行刚好");
        assert_eq!(view_rows(13, true), 12, "13 行撑满窗口，可视 12");
        assert_eq!(view_rows(60, true), 12, "60 行也是 12");
        assert_eq!(view_rows(0, true), 1, "空列表至少 1，避免除零");
    }

    /// 有 group 时 list_top 多 20px，可视行数会相应减少。
    #[test]
    fn view_rows_accounts_for_group() {
        let with_group = view_rows(60, false);
        let without = view_rows(60, true);
        assert!(with_group <= without, "有分组标题时可视行数不应更多");
    }

    /// 🔴 2026-12-05 自查第 3 轮：空闲超时的边界。
    ///
    /// 早先判定用的是「显示时刻」而非「最后操作时刻」，且 static 不重置，
    /// 导致「显示满 30 秒就关」+「第二次打开立刻超时」。
    #[test]
    fn idle_timeout_boundaries() {
        assert!(!is_idle_timeout(100, 100, 30), "刚操作过不该超时");
        assert!(!is_idle_timeout(100, 129, 30), "29 秒不该超时");
        assert!(is_idle_timeout(100, 130, 30), "整 30 秒应超时");
        assert!(is_idle_timeout(100, 200, 30), "远超上限应超时");
    }

    /// 时钟回拨（now < last）不能因下溢而立刻超时。
    #[test]
    fn clock_going_backwards_does_not_timeout() {
        assert!(!is_idle_timeout(200, 100, 30));
    }

    /// 🔴 2026-12-05 自查第 1 轮：空列表的窗口高度必须装得下空状态提示。
    ///
    /// paint 把提示画在 list_top+24、高 20 ⇒ 窗口至少要 list_top+44。
    /// 早先空列表只算到 112（clamp 到 120），提示整行在窗口外。
    #[test]
    fn empty_list_height_fits_hint() {
        let m = ListModel::default();
        let h = ListWindow::layout_height(&m);
        let need = theme::list_top_y(true) + 24 + 20;
        assert!(h >= need, "空列表高度 {h} 装不下提示文字（需要 {need}）");
    }

    /// 有行时高度按行数走，不受空状态分支影响。
    #[test]
    fn non_empty_height_is_row_based() {
        let m = ListModel {
            rows: vec![Row::default(), Row::default()],
            ..Default::default()
        };
        let h = ListWindow::layout_height(&m);
        assert_eq!(h, theme::list_top_y(true) + 2 * theme::ROW_H + 6);
    }

    /// 空列表高度不能超过 MAX_H（极端情况下也不能溢出屏幕）。
    #[test]
    fn empty_list_height_within_max() {
        let m = ListModel::default();
        assert!(ListWindow::layout_height(&m) <= theme::MAX_H);
    }

    /// 圆角窗口区域必须真正非空（路径生成失败会让 SetWindowRgn 传空区域，
    /// 窗口整体不可见 —— 这是分层浮层最隐蔽的故障）。
    #[test]
    fn round_region_is_nonempty_and_rounded() {
        let rgn = make_round_region(761, 601).expect("路径生成圆角区域失败");
        assert!(rgn.PtInRegion(380, 300), "中心必须在区域内");
        assert!(
            !rgn.PtInRegion(0, 0),
            "左上角应被圆角裁掉（说明不是空区域或矩形）"
        );
        assert!(!rgn.PtInRegion(762, 300), "右边界外不属于区域");
    }
}
