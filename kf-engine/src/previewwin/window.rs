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
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetWindowLongPtrW, LoadCursorW,
    PostQuitMessage, RegisterClassW, SetWindowLongPtrW, SetWindowPos, ShowWindow, CS_HREDRAW,
    CS_VREDRAW, GWLP_USERDATA, IDC_ARROW, SWP_NOACTIVATE, SWP_NOZORDER, SW_SHOWNOACTIVATE,
    WM_CLOSE, WM_DESTROY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_PAINT, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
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
    dragging: bool,
    /// 系统预览处理器（PDF 等）。`None` = 当前内容不需要/无法用 COM 渲染。
    handler: Option<super::handler::ActiveHandler>,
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
        dragging: false,
        handler: None,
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
                    let vis = layout::visible_lines(
                        st.place.h,
                        super::theme::METRICS.header_h,
                        super::theme::METRICS.pad,
                        super::theme::METRICS.line_h,
                    );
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
                    let vis = layout::visible_lines(
                        st.place.h,
                        super::theme::METRICS.header_h,
                        super::theme::METRICS.pad,
                        super::theme::METRICS.line_h,
                    );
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
            WM_LBUTTONDOWN => {
                if let Some(st) = state_of(hwnd) {
                    st.dragging = true;
                }
                let _ = SetCapture(hwnd);
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                if let Some(st) = state_of(hwnd) {
                    if st.dragging {
                        // 让用户可以拖走预览窗（自建窗的一大好处：位置完全由用户/我们控制）
                        let x = (lp.0 & 0xFFFF) as i16 as i32;
                        let y = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
                        let _ = (x, y);
                    }
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                if let Some(st) = state_of(hwnd) {
                    st.dragging = false;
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
