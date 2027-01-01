//! 预览窗：单例窗口 + 消息循环 + 滚动。
//!
//! # 为什么是单例
//!
//! 用户在列表里上下移动，选中项一直变。每次新建窗口会闪烁、丢焦点、
//! 泄漏句柄。单例窗只换内容。
//!
//! # 不抢焦点
//!
//! `WS_EX_NOACTIVATE` + `SW_SHOWNOACTIVATE`：窗口显示但不激活，
//! 用户仍能在命令框里打字。这是预览窗的基本要求。

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Mutex;

use kf_win::winhost::{self, WindowOpts};
use windows::Win32::Foundation::HWND;
use winsafe::{self as w, co};

use super::content;
use super::layout::{self, Placement, ScreenArea};
use super::model::{header_for, PreviewContent};
use super::paint::{self, DrawCtx};
use super::theme;

pub const CLASS_NAME: &str = "KeyFlux_Preview";

/// 轮询定时器 id：负责把钩子线程标记的重绘做掉，并清理悬停路径栏。
///
/// # 为什么需要定时器
///
/// - `hook_key` 跑在钩子线程，winsafe 0.0.29 没有安全的跨线程 `PostMessage`/
///   `InvalidateRect` 入口（且钩子回调不能做 `EnumWindows`），所以只置原子标志，
///   由窗口线程的 `WM_TIMER` 消费。
/// - `TrackMouseEvent`（`WM_MOUSELEAVE`）在 winsafe 0.0.29 没有安全封装，
///   悬停离开改为定时检查鼠标是否还在标题栏。
const TIMER_ID: usize = 1;
const TIMER_INTERVAL_MS: u32 = 30;

/// 窗口状态（存在模块级 `STATE` Mutex 里，`hwnd` 用于识别所属窗口）。
struct State {
    hwnd: isize,
    path: String,
    is_folder: bool,
    content: PreviewContent,
    scroll_first: usize,
    dark: bool,
    place: Placement,
    /// 拖动状态：按下时的鼠标屏幕坐标 + 当时的窗口左上角。
    ///
    /// `None` = 未在拖动。用「起始锚点 + 累计位移」而不是「上一帧增量」，
    /// 避免累计误差（快速拖动时 `WM_MOUSEMOVE` 会丢帧）。
    dragging: Option<((i32, i32), (i32, i32))>,
    /// 鼠标捕获守卫：拖动期间持有，Drop 时自动 `ReleaseCapture`。
    capture: Option<w::guard::ReleaseCaptureGuard>,
    /// 鼠标是否悬停在标题栏区域（决定是否显示完整路径栏）。
    ///
    /// 只认标题栏，不认整个窗口：鼠标在正文里滚动时路径栏不该反复闪现。
    hover_header: bool,
}

/// 全局单例句柄（0 = 未创建）。
///
/// 名字不能叫 `HWND` —— 那会遮蔽 `windows::Win32::Foundation::HWND` 类型。
static PREVIEW_HWND: AtomicIsize = AtomicIsize::new(0);

/// 单例窗口的状态（原先挂在 `GWLP_USERDATA` 的裸 `Box<State>` 上，
/// 改为模块级 `Mutex` 后全程安全访问；销毁窗口时置 `None` 释放）。
static STATE: Mutex<Option<State>> = Mutex::new(None);

/// 钩子线程置位、窗口线程 `WM_TIMER` 消费的重绘请求。
static PENDING_REPAINT: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// 当前线程上预览窗的 winsafe 句柄（创建后填入；`WM_DESTROY` 清空）。
    static WINDOW: RefCell<Option<Rc<w::HWND>>> = const { RefCell::new(None) };
}

fn current_ws() -> Option<Rc<w::HWND>> {
    WINDOW.with(|cell| cell.borrow().clone())
}

fn clear_ws() {
    WINDOW.with(|cell| {
        let _ = cell.borrow_mut().take();
    });
}

/// 取当前预览窗的 winsafe 句柄：优先线程缓存，必要时按原始句柄反查。
fn ws_for(raw: HWND) -> Option<Rc<w::HWND>> {
    if let Some(ws) = current_ws() {
        if ws.ptr() == raw.0 {
            return Some(ws);
        }
    }
    winhost::to_winsafe(raw).map(Rc::new)
}

/// 仅在 `hwnd` 正是当前预览窗时访问状态。
fn with_state<R>(hwnd: HWND, f: impl FnOnce(&mut State) -> R) -> Option<R> {
    let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let st = g.as_mut()?;
    if st.hwnd == 0 || st.hwnd != hwnd.0 as isize {
        return None;
    }
    Some(f(st))
}

/// 诊断输出到临时文件。
///
/// 不能用 println：release 版是 GUI 子系统，stdout 被丢弃。
/// 不能用 kf-log：独立进程（--preview-demo）不初始化日志文件。
fn pv_dbg(msg: &str) {
    use std::io::Write as _;
    if std::env::var("KF_PV_DEBUG").is_err() {
        return;
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(std::env::temp_dir().join("kf-pv-debug.log"))
    {
        let _ = writeln!(f, "{msg}");
    }
}

/// 注册窗口类（幂等）。
fn register_class() {
    use std::sync::OnceLock;
    static REG: OnceLock<()> = OnceLock::new();
    REG.get_or_init(|| {
        let style = (co::CS::HREDRAW | co::CS::VREDRAW).raw();
        let _ = winhost::register_class(CLASS_NAME, style);
    });
}

/// 显示或更新预览。
///
/// `box_rect` = 命令框矩形；`None` 表示命令框不可见，用屏幕右下角兜底。
pub fn show_or_update(path: &str, is_folder: bool, box_rect: Option<(i32, i32, i32, i32)>) {
    register_class();

    let Some(screen) = work_area() else {
        return;
    };
    let box_rect = box_rect.unwrap_or_else(|| {
        // 命令框不可见：放在屏幕右半
        let w = (screen.w / 3).max(layout::MIN_W);
        (
            screen.x + screen.w - w * 2,
            screen.y + 80,
            screen.x + screen.w - w,
            screen.y + 80 + 200,
        )
    });
    let place = layout::place_beside_box(box_rect, screen, 0, 0);

    // 已存在 → 换内容
    let existing = PREVIEW_HWND.load(Ordering::SeqCst);
    if existing != 0 {
        let hwnd = HWND(existing as *mut std::ffi::c_void);
        // 内容加载（磁盘/WIC）放在状态锁外，避免长时间占锁。
        let loaded = content::load(path, is_folder);
        let updated = with_state(hwnd, |st| {
            st.path = path.to_string();
            st.is_folder = is_folder;
            st.content = loaded;
            st.scroll_first = 0;
            st.place = place;
            // 换内容时重置悬停：鼠标可能还停在标题栏上，但用户注意力已转移，
            // 保留会让路径栏在切换瞬间一直显示。
            st.hover_header = false;
        })
        .is_some();
        if updated {
            if let Some(ws) = ws_for(hwnd) {
                let _ = ws.SetWindowPos(
                    w::HwndPlace::None,
                    w::POINT {
                        x: place.x,
                        y: place.y,
                    },
                    w::SIZE {
                        cx: place.w,
                        cy: place.h,
                    },
                    co::SWP::NOACTIVATE | co::SWP::NOZORDER,
                );
                let _ = ws.ShowWindow(co::SW::SHOWNOACTIVATE);
                let _ = ws.InvalidateRect(None, false);
            }
            return;
        }
        // 窗口已失效 → 重建
        PREVIEW_HWND.store(0, Ordering::SeqCst);
    }

    // 新建
    let dark = theme::system_is_dark();
    let loaded = content::load(path, is_folder);
    let st = State {
        hwnd: 0,
        path: path.to_string(),
        is_folder,
        content: loaded,
        scroll_first: 0,
        dark,
        place,
        dragging: None,
        capture: None,
        hover_header: false,
    };

    pv_dbg(&format!(
        "创建窗口 at ({},{}) {}x{}",
        place.x, place.y, place.w, place.h
    ));

    let opts = WindowOpts {
        class_name: CLASS_NAME,
        title: "KeyFlux 预览",
        visible: false,
        style: co::WS::POPUP.raw(),
        ex_style: (co::WS_EX::NOACTIVATE | co::WS_EX::TOOLWINDOW | co::WS_EX::TOPMOST).raw(),
        x: place.x,
        y: place.y,
        width: place.w,
        height: place.h,
    };
    let hwnd = match winhost::create_window(opts, |hwnd: HWND, msg: u32, wp: usize, lp: isize| {
        handle_message(hwnd, msg, wp, lp)
    }) {
        Ok(h) => h,
        Err(e) => {
            pv_dbg(&format!("窗口创建失败: {e}"));
            return;
        }
    };

    pv_dbg(&format!("窗口创建成功 hwnd={:?}", hwnd));
    let Some(ws) = winhost::to_winsafe(hwnd) else {
        pv_dbg("窗口创建成功但无法取得 winsafe HWND");
        let _ = winhost::destroy_window(hwnd);
        return;
    };
    let ws = Rc::new(ws);
    WINDOW.with(|cell| *cell.borrow_mut() = Some(Rc::clone(&ws)));

    let mut st = st;
    st.hwnd = hwnd.0 as isize;
    PREVIEW_HWND.store(st.hwnd, Ordering::SeqCst);
    {
        let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
        *g = Some(st);
    }
    PENDING_REPAINT.store(false, Ordering::SeqCst);
    let _ = ws.SetTimer(TIMER_ID, TIMER_INTERVAL_MS, None);
    let _ = ws.ShowWindow(co::SW::SHOWNOACTIVATE);
    let _ = ws.InvalidateRect(None, false);
}

/// 关闭预览窗。
pub fn close() {
    let h = PREVIEW_HWND.load(Ordering::SeqCst);
    if h != 0 {
        let _ = winhost::destroy_window(HWND(h as *mut std::ffi::c_void));
        PREVIEW_HWND.store(0, Ordering::SeqCst);
    }
}

/// 预览窗是否可见。
pub fn is_visible() -> bool {
    PREVIEW_HWND.load(Ordering::SeqCst) != 0
}

fn work_area() -> Option<ScreenArea> {
    let monitor =
        w::HMONITOR::MonitorFromPoint(w::POINT { x: 0, y: 0 }, co::MONITOR::DEFAULTTOPRIMARY);
    let info = monitor.GetMonitorInfo().ok()?;
    let rc = info.rcWork;
    Some(ScreenArea {
        x: rc.left,
        y: rc.top,
        w: rc.right - rc.left,
        h: rc.bottom - rc.top,
    })
}

/// `winhost` 窗口消息处理：`Some(result)` 拦截，`None` 交默认窗口过程。
fn handle_message(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> Option<isize> {
    match msg {
        m if m == co::WM::PAINT.raw() => {
            let ws = current_ws()?;
            let hdc = ws.BeginPaint().ok()?;

            let _ = with_state(hwnd, |st| {
                let mut w = 0i32;
                let mut h = 0i32;
                if let Ok(rc) = ws.GetClientRect() {
                    w = rc.right - rc.left;
                    h = rc.bottom - rc.top;
                }
                if w > 0 && h > 0 {
                    let th = theme::of(st.dark);
                    let hd = header_for(&st.path, file_size(&st.path), st.is_folder);
                    let ctx = DrawCtx {
                        theme: th,
                        content: &st.content,
                        title: &hd.name,
                        detail: &hd.detail,
                        scroll_first: st.scroll_first,
                        // 悬停标题栏时显示完整路径
                        hover_path: if st.hover_header {
                            Some(st.path.as_str())
                        } else {
                            None
                        },
                    };
                    // 保存实际客户区尺寸，供 hook_key/滚轮/键盘统一计算可见行数。
                    st.place.w = w;
                    st.place.h = h;
                    let p = st.place;
                    paint::paint(&hdc, p, &ctx);
                }
            });

            Some(0)
        }
        m if m == co::WM::MOUSEWHEEL.raw() => {
            let _ = with_state(hwnd, |st| {
                let delta = ((wp as i32) >> 16) as i16;
                let total = item_count(&st.content);
                let vis = visible_lines_for(st);
                let step = if delta > 0 { -3 } else { 3 };
                let next = (st.scroll_first as i32 + step).max(0) as usize;
                st.scroll_first = layout::clamp_first(next, total, vis);
                if let Some(ws) = current_ws() {
                    let _ = ws.InvalidateRect(None, false);
                }
            });
            Some(0)
        }
        m if m == co::WM::KEYDOWN.raw() => {
            const VK_DOWN: usize = 0x28;
            const VK_UP: usize = 0x26;
            const VK_NEXT: usize = 0x22;
            const VK_PRIOR: usize = 0x21;
            let _ = with_state(hwnd, |st| {
                let total = item_count(&st.content);
                let vis = visible_lines_for(st);
                let step = match wp {
                    VK_DOWN => 1,
                    VK_UP => -1,
                    VK_NEXT => vis as i32,
                    VK_PRIOR => -(vis as i32),
                    _ => 0,
                };
                if step != 0 {
                    let next = (st.scroll_first as i32 + step).max(0) as usize;
                    st.scroll_first = layout::clamp_first(next, total, vis);
                    if let Some(ws) = current_ws() {
                        let _ = ws.InvalidateRect(None, false);
                    }
                }
            });
            Some(0)
        }
        m if m == co::WM::LBUTTONDOWN.raw() => {
            // 🔴 必须取**屏幕坐标**做锚点（GetCursorPos），不能用 lParam。
            //
            // lParam 是**客户区**坐标，拖动时窗口在动，客户区原点跟着动，
            // 用它算位移会形成正反馈（窗口越拖越快）。
            let capture = current_ws().map(|ws| ws.SetCapture());
            let _ = with_state(hwnd, move |st| {
                if let Ok(p) = w::GetCursorPos() {
                    if let Some(rc) = current_ws().and_then(|ws| ws.GetWindowRect().ok()) {
                        st.dragging = Some(((p.x, p.y), (rc.left, rc.top)));
                    }
                }
                st.capture = capture;
            });
            Some(0)
        }
        m if m == co::WM::MOUSEMOVE.raw() => {
            let _ = with_state(hwnd, |st| {
                // ── 悬停标题栏 → 显示完整路径
                //
                // 客户区坐标：y < header_h 即标题栏。拖动时不显示
                // （用户正在挪窗口，路径栏会让窗口抖动）。
                let cy = ((lp >> 16) & 0xFFFF) as i16 as i32;
                let want = st.dragging.is_none() && cy < theme::METRICS.header_h;
                if want != st.hover_header {
                    st.hover_header = want;
                    if let Some(ws) = current_ws() {
                        let _ = ws.InvalidateRect(None, false);
                    }
                }

                if let Some(((sx, sy), (wx, wy))) = st.dragging {
                    if let Ok(p) = w::GetCursorPos() {
                        let nx = wx + (p.x - sx);
                        let ny = wy + (p.y - sy);
                        if let Some(ws) = current_ws() {
                            let _ = ws.SetWindowPos(
                                w::HwndPlace::None,
                                w::POINT { x: nx, y: ny },
                                w::SIZE::default(),
                                co::SWP::NOSIZE | co::SWP::NOZORDER | co::SWP::NOACTIVATE,
                            );
                        }
                        // 同步 place，避免后续 WM_PAINT 用旧尺寸
                        st.place.x = nx;
                        st.place.y = ny;
                    }
                }
            });
            Some(0)
        }
        m if m == co::WM::LBUTTONUP.raw() => {
            let _ = with_state(hwnd, |st| {
                st.dragging = None;
                let _ = st.capture.take();
            });
            Some(0)
        }
        m if m == co::WM::TIMER.raw() => {
            if wp != TIMER_ID {
                return None;
            }
            let pending = PENDING_REPAINT.swap(false, Ordering::SeqCst);
            let Some(ws) = current_ws() else {
                return Some(0);
            };
            // 鼠标离开窗口后不会再收到 WM_MOUSEMOVE；定时检查悬停是否还成立
            //（替代 winsafe 0.0.29 缺失安全封装的 TrackMouseEvent）。
            let mut leave_header = false;
            let _ = with_state(hwnd, |st| {
                if st.hover_header && st.dragging.is_none() {
                    let inside = match (w::GetCursorPos(), ws.GetWindowRect()) {
                        (Ok(pt), Ok(rc)) => {
                            pt.x >= rc.left
                                && pt.x < rc.right
                                && pt.y >= rc.top
                                && pt.y < rc.top + theme::METRICS.header_h
                        }
                        _ => false,
                    };
                    if !inside {
                        st.hover_header = false;
                        leave_header = true;
                    }
                }
            });
            if pending || leave_header {
                let _ = ws.InvalidateRect(None, false);
            }
            Some(0)
        }
        m if m == co::WM::CLOSE.raw() => {
            if let Some(ws) = current_ws() {
                let _ = ws.DestroyWindow();
            } else {
                let _ = winhost::destroy_window(hwnd);
            }
            Some(0)
        }
        m if m == co::WM::DESTROY.raw() => {
            if let Some(ws) = current_ws() {
                let _ = ws.KillTimer(TIMER_ID);
            }
            {
                let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
                *g = None;
            }
            PREVIEW_HWND.store(0, Ordering::SeqCst);
            PENDING_REPAINT.store(false, Ordering::SeqCst);
            clear_ws();
            winhost::quit_message();
            Some(0)
        }
        _ => None,
    }
}

/// 钩子侧按键处理：预览窗可见时接管翻页键。
///
/// # 为什么必须在钩子里
///
/// 预览窗是 `WS_EX_NOACTIVATE`（不抢焦点是硬需求），永远不是前台窗口，
/// 因此它的 `WM_KEYDOWN` **永远不会被触发** —— 实测前台窗口 != 预览窗，
/// 那段处理是死代码。
///
/// 引擎本来就有 `WH_KEYBOARD_LL` 全局钩子，在这里判断并转发是最小改动。
///
/// # 返回
///
/// `true` = 已消费，钩子应吞掉这个键（不再传给系统）。
///
/// # 🔴 不能吞 Esc
///
/// Esc 是命令框自己的关闭键（控制管道 `OP_CANCEL`）。这里返回 false 让事件继续，
/// 由命令框处理 —— 它会连带关闭预览窗。
///
/// # 安全性
///
/// 钩子回调有 300ms 硬超时（`LowLevelHooksTimeout`），所以这里：
/// - 原子读句柄判断窗口是否存在；
/// - 状态锁用 `try_lock`：主线程正在绘制/加载时直接返回 false，绝不阻塞钩子回调；
/// - 不分配、不做 `EnumWindows`；重绘交给窗口线程的 `WM_TIMER`。
pub fn hook_key(vk: u16, down: bool) -> bool {
    if !down {
        return false;
    }
    // 快速路径：窗口不存在就立刻返回（绝大多数按键走这条）
    let h = PREVIEW_HWND.load(Ordering::SeqCst);
    if h == 0 {
        return false;
    }

    const VK_NEXT: u16 = 0x22; // PageDown
    const VK_PRIOR: u16 = 0x21; // PageUp
    const VK_HOME: u16 = 0x24;
    const VK_END: u16 = 0x23;

    let action = match vk {
        VK_NEXT => 1,
        VK_PRIOR => -1,
        VK_HOME => i32::MIN, // 标记：跳到首
        VK_END => i32::MAX,  // 标记：跳到尾
        _ => return false,
    };

    let Ok(mut guard) = STATE.try_lock() else {
        return false;
    };
    let Some(st) = guard.as_mut() else {
        return false;
    };
    if st.hwnd != h {
        return false;
    }
    let total = item_count(&st.content);
    let vis = visible_lines_for(st);
    let next = match action {
        i32::MIN => 0usize,
        i32::MAX => total.saturating_sub(vis),
        d => {
            let cur = st.scroll_first as i32 + d * (vis as i32).max(1);
            cur.max(0) as usize
        }
    };
    let clamped = layout::clamp_first(next, total, vis);
    let changed = clamped != st.scroll_first;
    if changed {
        st.scroll_first = clamped;
    }
    drop(guard);
    if changed {
        // 钩子线程不能安全调 winsafe 窗口方法；置位后由窗口线程 WM_TIMER 重绘。
        PENDING_REPAINT.store(true, Ordering::SeqCst);
    }
    true
}

/// 当前可见行数（已扣掉标题栏、路径栏、内边距）。
///
/// # 为什么集中成一个函数
///
/// 路径栏是**临时出现**的：悬停时正文区变矮。如果滚轮、键盘、钩子三处
/// 各自算一遍，很容易漏掉路径栏那一档 —— 表现就是悬停时能滚到的位置
/// 和实际显示的行数对不上（底部多出或少掉几行）。
fn visible_lines_for(st: &State) -> usize {
    let m = super::theme::METRICS;
    let extra = if st.hover_header { m.path_bar_h } else { 0 };
    layout::visible_lines(st.place.h, m.header_h + extra, m.pad, m.line_h)
}

fn item_count(c: &PreviewContent) -> usize {
    match c {
        PreviewContent::Text { lines, .. } => lines.len(),
        PreviewContent::Folder { entries } => entries.len(),
        _ => 0,
    }
}

fn file_size(path: &str) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}
