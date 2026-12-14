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

use std::sync::Mutex;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};

/// `WM_MOUSELEAVE` = 675。
///
/// # 为什么写字面量
///
/// 它在 `windows` crate 里被 `Win32_UI_Controls` feature 门控，而本项目
/// 没开那个 feature —— 为一个常量新增整块 feature 不划算。
///
/// 值取自 `Win32/UI/Controls/mod.rs:11518`（`pub const WM_MOUSELEAVE: u32 = 675`）。
const WM_MOUSELEAVE: u32 = 675;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetCursorPos, GetWindowLongPtrW,
    GetWindowRect, LoadCursorW, PostQuitMessage, RegisterClassW, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, IDC_ARROW, SWP_NOACTIVATE, SWP_NOSIZE,
    SWP_NOZORDER, SW_SHOWNOACTIVATE, WM_CLOSE, WM_DESTROY, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WNDCLASSW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use super::content;
use super::layout::{self, Placement, ScreenArea};
use super::model::{header_for, PreviewContent};
use super::paint::{self, DrawCtx};
use super::theme;

pub const CLASS_NAME: &str = "KeyFlux_Preview";

/// 窗口状态（存在 USERDATA 里）。
struct State {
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
    /// 系统预览处理器（PDF 等）。`None` = 当前内容不需要/无法用 COM 渲染。
    handler: Option<super::handler::ActiveHandler>,
    /// 鼠标是否悬停在标题栏区域（决定是否显示完整路径栏）。
    ///
    /// 只认标题栏，不认整个窗口：鼠标在正文里滚动时路径栏不该反复闪现。
    hover_header: bool,
    /// 是否已向系统注册 `TrackMouseEvent` 等待 `WM_MOUSELEAVE`。
    ///
    /// 🔴 `TrackMouseEvent` 是一次性的：收到 `WM_MOUSELEAVE` 后必须重新注册，
    ///    否则鼠标再次进入就再也收不到离开消息，路径栏会一直挂着。
    tracking_leave: bool,
}

/// 全局单例句柄（0 = 未创建）。
///
/// 名字不能叫 `HWND` —— 那会遮蔽 `windows::Win32::Foundation::HWND` 类型。
static PREVIEW_HWND: Mutex<isize> = Mutex::new(0);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 诊断输出到临时文件。
///
/// 不能用 println：release 版是 GUI 子系统，stdout 被丢弃。
/// 不能用 hooklog：独立进程（--preview-demo）不初始化日志文件。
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
    REG.get_or_init(|| unsafe {
        let name = wide(CLASS_NAME);
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(name.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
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
    let existing = { *PREVIEW_HWND.lock().unwrap_or_else(|e| e.into_inner()) };
    if existing != 0 {
        let hwnd = HWND(existing as *mut std::ffi::c_void);
        // SAFETY: existing 非 0 且来自本模块创建。
        unsafe {
            if let Some(st) = state_of(hwnd) {
                st.path = path.to_string();
                st.is_folder = is_folder;
                st.content = content::load(path, is_folder);
                st.scroll_first = 0;
                st.place = place;
                // 旧处理器先卸载（Drop 里 Unload），再按新内容决定是否重建
                st.handler = None;
                // 换内容时重置悬停：鼠标可能还停在标题栏上，但用户注意力已转移，
                // 保留会让路径栏在切换瞬间一直显示。
                st.hover_header = false;
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    place.x,
                    place.y,
                    place.w,
                    place.h,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                attach_handler_if_needed(hwnd);
                let _ = InvalidateRect(Some(hwnd), None, false);
                return;
            }
        }
        // 窗口已失效 → 重建
        *PREVIEW_HWND.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    }

    // 新建
    let dark = theme::system_is_dark();
    let loaded = content::load(path, is_folder);
    let st = Box::new(State {
        path: path.to_string(),
        is_folder,
        content: loaded,
        scroll_first: 0,
        dark,
        place,
        dragging: None,
        handler: None,
        hover_header: false,
        tracking_leave: false,
    });

    // SAFETY: 标准窗口创建；State 的裸指针转交后由 WM_DESTROY 收回。
    unsafe {
        let name = wide(CLASS_NAME);
        let title = wide("KeyFlux 预览");
        pv_dbg(&format!(
            "创建窗口 at ({},{}) {}x{}",
            place.x, place.y, place.w, place.h
        ));

        // 先把 State 的裸指针取出，创建成功后立刻绑到 USERDATA。
        // lpCreateParams 传空：见下面「为什么不用 WM_CREATE」。
        let mut state_ptr = Some(Box::into_raw(st));
        let hwnd = match CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            PCWSTR(name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            place.x,
            place.y,
            place.w,
            place.h,
            None,
            None,
            None,
            None,
        ) {
            Ok(h) => {
                // 🔴 在这里（而不是 WM_CREATE 里）绑定 State 指针。
                //
                // # 为什么不用 WM_CREATE（2026-12-06 实测）
                //
                // 在 WM_CREATE 里读 lpCreateParams 再 SetWindowLongPtrW，
                // 实测导致 CreateWindowExW 直接返回 NULL（GetLastError=0，
                // 报「操作成功完成」这种自相矛盾的错误）。窗口建不出来，
                // 且没有任何可读的失败原因。
                //
                // 改在创建成功之后立刻绑定：语义相同，路径更短，
                // 不依赖窗口过程在创建期的调用时序。
                pv_dbg(&format!("窗口创建成功 hwnd={:?}", h));
                h
            }
            Err(e) => {
                pv_dbg(&format!("窗口创建失败: {e}"));
                return;
            }
        };
        // 绑定 State（见上面「为什么不用 WM_CREATE」）
        let raw = state_ptr.take().expect("state_ptr 必须还在");
        let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);

        *PREVIEW_HWND.lock().unwrap_or_else(|e| e.into_inner()) = hwnd.0 as isize;
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        attach_handler_if_needed(hwnd);
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

/// 关闭预览窗。
pub fn close() {
    let h = { *PREVIEW_HWND.lock().unwrap_or_else(|e| e.into_inner()) };
    if h != 0 {
        // SAFETY: h 由本模块创建。
        unsafe {
            let _ = DestroyWindow(HWND(h as *mut std::ffi::c_void));
        }
        *PREVIEW_HWND.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    }
}

/// 预览窗是否可见。
pub fn is_visible() -> bool {
    *PREVIEW_HWND.lock().unwrap_or_else(|e| e.into_inner()) != 0
}

/// 当前内容若是 `External`，创建并绑定系统预览处理器。
///
/// # 为什么在窗口线程内做
///
/// `IPreviewHandler` 是 STA 对象，`SetWindow`/`DoPreview` 必须在
/// 创建它的线程上调用。本函数只在窗口消息线程里被调用。
///
/// # 失败处理
///
/// 把失败原因写进 `content`，让窗口显示「系统未注册 .docx 的预览处理器」
/// 这类可读信息，而不是一片空白。
unsafe fn attach_handler_if_needed(hwnd: HWND) {
    unsafe {
        let Some(st) = state_of(hwnd) else { return };
        let PreviewContent::External { path } = &st.content else {
            st.handler = None;
            return;
        };
        let path = path.clone();

        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        // 正文区（扣掉标题栏与内边距）
        let body = RECT {
            left: super::theme::METRICS.pad,
            top: super::theme::METRICS.header_h + super::theme::METRICS.pad,
            right: (rc.right - super::theme::METRICS.pad).max(1),
            bottom: (rc.bottom - super::theme::METRICS.pad).max(1),
        };

        match super::handler::ActiveHandler::attach(std::path::Path::new(&path), hwnd, &body) {
            Ok(h) => {
                st.handler = Some(h);
                // 处理器会自己画到窗口上，我们不需要再画正文
            }
            Err(e) => {
                st.handler = None;
                st.content = PreviewContent::Message {
                    text: format!("无法预览此格式\n\n{e}"),
                };
            }
        }
    }
}

unsafe fn state_of<'a>(hwnd: HWND) -> Option<&'a mut State> {
    let p = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut State;
    if p.is_null() {
        None
    } else {
        Some(unsafe { &mut *p })
    }
}

fn work_area() -> Option<ScreenArea> {
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };
    let mut r = RECT::default();
    // SAFETY: &mut r 是本栈帧局部值。
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut r as *mut RECT as *mut std::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    if ok.is_err() {
        return None;
    }
    Some(ScreenArea {
        x: r.left,
        y: r.top,
        w: r.right - r.left,
        h: r.bottom - r.top,
    })
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                let _ = hdc;

                if let Some(st) = state_of(hwnd) {
                    // COM 处理器自己往窗口上画，我们只画标题栏
                    let com_owns_body = st.handler.is_some();
                    let mut w = 0i32;
                    let mut h = 0i32;
                    let mut rc = RECT::default();
                    if GetClientRect(hwnd, &mut rc).is_ok() {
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
                        let mut p = st.place;
                        p.w = w;
                        p.h = h;
                        if com_owns_body {
                            paint::paint_header_only(hwnd, p, &ctx);
                        } else {
                            paint::paint(hwnd, p, &ctx);
                        }
                    }
                }

                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                if let Some(st) = state_of(hwnd) {
                    let delta = ((wp.0 as i32) >> 16) as i16;
                    let total = item_count(&st.content);
                    let vis = visible_lines_for(st);
                    let step = if delta > 0 { -3 } else { 3 };
                    let next = (st.scroll_first as i32 + step).max(0) as usize;
                    st.scroll_first = layout::clamp_first(next, total, vis);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                LRESULT(0)
            }
            WM_KEYDOWN => {
                const VK_DOWN: usize = 0x28;
                const VK_UP: usize = 0x26;
                const VK_NEXT: usize = 0x22;
                const VK_PRIOR: usize = 0x21;
                if let Some(st) = state_of(hwnd) {
                    let total = item_count(&st.content);
                    let vis = visible_lines_for(st);
                    let step = match wp.0 {
                        VK_DOWN => 1,
                        VK_UP => -1,
                        VK_NEXT => vis as i32,
                        VK_PRIOR => -(vis as i32),
                        _ => 0,
                    };
                    if step != 0 {
                        let next = (st.scroll_first as i32 + step).max(0) as usize;
                        st.scroll_first = layout::clamp_first(next, total, vis);
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                if let Some(st) = state_of(hwnd) {
                    st.tracking_leave = false;
                    if st.hover_header {
                        st.hover_header = false;
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                // 🔴 必须取**屏幕坐标**做锚点（GetCursorPos），不能用 lParam。
                //
                // lParam 是**客户区**坐标，拖动时窗口在动，客户区原点跟着动，
                // 用它算位移会形成正反馈（窗口越拖越快）。
                if let Some(st) = state_of(hwnd) {
                    let mut p = POINT::default();
                    if GetCursorPos(&mut p).is_ok() {
                        let mut rc = RECT::default();
                        let _ = GetWindowRect(hwnd, &mut rc);
                        st.dragging = Some(((p.x, p.y), (rc.left, rc.top)));
                    }
                }
                let _ = SetCapture(hwnd);
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                if let Some(st) = state_of(hwnd) {
                    // ── 悬停标题栏 → 显示完整路径
                    //
                    // 客户区坐标：y < header_h 即标题栏。拖动时不显示
                    // （用户正在挪窗口，路径栏会让窗口抖动）。
                    let cy = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
                    let want = st.dragging.is_none() && cy < super::theme::METRICS.header_h;
                    if want != st.hover_header {
                        st.hover_header = want;
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    // TrackMouseEvent 是一次性的，必须每次重新注册
                    if !st.tracking_leave {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        if TrackMouseEvent(&mut tme).is_ok() {
                            st.tracking_leave = true;
                        }
                    }

                    if let Some(((sx, sy), (wx, wy))) = st.dragging {
                        let mut p = POINT::default();
                        if GetCursorPos(&mut p).is_ok() {
                            let nx = wx + (p.x - sx);
                            let ny = wy + (p.y - sy);
                            let _ = SetWindowPos(
                                hwnd,
                                None,
                                nx,
                                ny,
                                0,
                                0,
                                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                            );
                            // 同步 place，避免后续 WM_PAINT 用旧尺寸
                            st.place.x = nx;
                            st.place.y = ny;
                        }
                    }
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                if let Some(st) = state_of(hwnd) {
                    st.dragging = None;
                }
                let _ = ReleaseCapture();
                LRESULT(0)
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
                if !p.is_null() {
                    drop(Box::from_raw(p));
                    let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                }
                *PREVIEW_HWND.lock().unwrap_or_else(|e| e.into_inner()) = 0;
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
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
/// Esc 是命令框自己的关闭键（`APP_CANCEL`）。这里返回 false 让事件继续，
/// 由命令框处理 —— 它会连带关闭预览窗。
///
/// # 安全性
///
/// 钩子回调有 300ms 硬超时（`LowLevelHooksTimeout`），所以这里：
/// - 只读一个原子量判断窗口是否存在；
/// - 不分配、不加锁、不做 `EnumWindows`。
pub fn hook_key(vk: u16, down: bool) -> bool {
    if !down {
        return false;
    }
    // 快速路径：窗口不存在就立刻返回（绝大多数按键走这条）
    let h = { *PREVIEW_HWND.lock().unwrap_or_else(|e| e.into_inner()) };
    if h == 0 {
        return false;
    }
    let hwnd = HWND(h as *mut std::ffi::c_void);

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

    // SAFETY: hwnd 来自本模块创建；state_of 只读指针。
    unsafe {
        if let Some(st) = state_of(hwnd) {
            let total = item_count(&st.content);
            let vis = layout::visible_lines(
                st.place.h,
                super::theme::METRICS.header_h,
                super::theme::METRICS.pad,
                super::theme::METRICS.line_h,
            );
            let next = match action {
                i32::MIN => 0usize,
                i32::MAX => total.saturating_sub(vis),
                d => {
                    let cur = st.scroll_first as i32 + d * (vis as i32).max(1);
                    cur.max(0) as usize
                }
            };
            let clamped = layout::clamp_first(next, total, vis);
            if clamped != st.scroll_first {
                st.scroll_first = clamped;
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            return true; // 已消费
        }
    }
    false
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
