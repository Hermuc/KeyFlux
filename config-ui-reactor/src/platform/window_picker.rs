//! 窗口拾取「准星」机制 —— 移植自旧 Avalonia 面板 `WindowPickerSession.cs`。
//!
//! 点击准星 → 鼠标变十字光标 → 移动时高亮指向窗口 (3px 空心框) → 左键提交、
//! Esc / 右键取消。高亮窗口与消息泵由 [`kf_win::winhost`] 提供，其余窗口/区域/
//! 光标调用走 winsafe 安全 API；本模块只维护会话状态、钩子回调与探测逻辑。
//!
//! 两条铁律：
//! * 钩子回调严格 O(1)：只做原子写，随后交给 `CallNextHookEx`；探测与提交/取消
//!   判定只发生在高亮窗的 WM_TIMER（UI 线程消息循环）里。
//! * 钩子不泄漏：会话资源收进 [`PickGuard`]，在 Drop 中先做有界排空，再摘钩、杀定时器、
//!   销毁高亮窗并恢复系统光标。

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU64, Ordering};
use std::thread::sleep;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kf_win::winhost::{self, WindowOpts};
use kf_win::winsafe::{self as w, co, prelude::*};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::WindowsAndMessaging::{
    WM_ERASEBKGND, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONDBLCLK, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN,
    WM_SYSKEYUP, WM_TIMER, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

/// 高亮窗类名 "KF.Pick"。
const CLASS_NAME: &str = "KF.Pick";
/// 高亮窗定时器 id（WM_TIMER 的 wParam）。
const TIMER_ID: usize = 1;
/// 高亮框空心边宽 (px)。
const FRAME_THICKNESS: i32 = 3;
/// 探测节流下限 (ms)。
const THROTTLE_MIN: u32 = 16;
/// root hwnd 未变时完整探测的时间兜底 (ms)。
const PROBE_FALLBACK_MS: u64 = 500;
/// 配对 UP 排空预算 (ms)。
const DRAIN_BUDGET_MS: u64 = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickStatus {
    Success,
    Cancelled,
    AccessDenied,
    NoWindow,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickOutcome {
    pub status: PickStatus,
    pub text: String,
}

impl PickOutcome {
    fn cancelled() -> Self {
        Self {
            status: PickStatus::Cancelled,
            text: String::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MatchKind {
    Exe,
    FullPath,
    Class,
    Title,
    Pid,
    HwndId,
    #[default]
    TitleAndExe,
}

struct Descriptor {
    hwnd: HWND,
    title: String,
    class_name: String,
    pid: u32,
    exe_name: String,
    full_path: String,
    bounds: RECT,
}

fn format_match(kind: MatchKind, d: &Descriptor) -> String {
    match kind {
        MatchKind::Exe => format!("ahk_exe {}", d.exe_name),
        MatchKind::FullPath => format!("ahk_exe {}", d.full_path),
        MatchKind::Class => format!("ahk_class {}", d.class_name),
        MatchKind::Title => d.title.clone(),
        MatchKind::Pid => format!("ahk_pid {}", d.pid),
        MatchKind::HwndId => format!("ahk_id {:?}", d.hwnd.0 as isize),
        MatchKind::TitleAndExe => format_title_and_exe(d),
    }
}

fn format_title_and_exe(d: &Descriptor) -> String {
    let title = d.title.trim();
    if title.is_empty() {
        format!("ahk_exe {}", d.exe_name)
    } else {
        format!("{title} ahk_exe {}", d.exe_name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

static CUR_X: AtomicI32 = AtomicI32::new(0);
static CUR_Y: AtomicI32 = AtomicI32::new(0);
static COMMIT_X: AtomicI32 = AtomicI32::new(0);
static COMMIT_Y: AtomicI32 = AtomicI32::new(0);
static DIRTY: AtomicBool = AtomicBool::new(false);
static SWALLOW_L_UP: AtomicBool = AtomicBool::new(false);
static SWALLOW_R_UP: AtomicBool = AtomicBool::new(false);
static SWALLOW_ESC_UP: AtomicBool = AtomicBool::new(false);
/// 钩子写下「左键提交」请求，UI 线程在 WM_TIMER 里消费。
static COMMIT_PENDING: AtomicBool = AtomicBool::new(false);
/// 钩子写下「Esc / 右键取消」请求，UI 线程在 WM_TIMER 里消费。
static CANCEL_PENDING: AtomicBool = AtomicBool::new(false);
static DRAINING: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicBool = AtomicBool::new(false);
static LAST_ROOT: AtomicIsize = AtomicIsize::new(0);
static LAST_PROBE_MS: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub fn pick(highlight: Rgb) -> PickOutcome {
    pick_with(MatchKind::TitleAndExe, highlight, 60)
}

pub fn pick_with(kind: MatchKind, highlight: Rgb, throttle_ms: u32) -> PickOutcome {
    if BUSY.swap(true, Ordering::SeqCst) {
        return PickOutcome::cancelled();
    }
    let outcome = std::panic::catch_unwind(|| run_session(kind, highlight, throttle_ms))
        .unwrap_or_else(|_| PickOutcome::cancelled());
    BUSY.store(false, Ordering::SeqCst);
    outcome
}

fn run_session(kind: MatchKind, highlight: Rgb, throttle_ms: u32) -> PickOutcome {
    DIRTY.store(false, Ordering::Relaxed);
    SWALLOW_L_UP.store(false, Ordering::Relaxed);
    SWALLOW_R_UP.store(false, Ordering::Relaxed);
    SWALLOW_ESC_UP.store(false, Ordering::Relaxed);
    COMMIT_PENDING.store(false, Ordering::Relaxed);
    CANCEL_PENDING.store(false, Ordering::Relaxed);
    DRAINING.store(false, Ordering::Relaxed);
    LAST_ROOT.store(0, Ordering::Relaxed);
    LAST_PROBE_MS.store(0, Ordering::Relaxed);
    PATH_CACHE.with(|cache| cache.borrow_mut().clear());

    let mut guard = PickGuard::default();

    guard.mouse_hook = kf_win::hook::Hook::set_mouse(mouse_proc).ok();
    guard.kb_hook = kf_win::hook::Hook::set_keyboard(kb_proc).ok();
    if guard.mouse_hook.is_none() || guard.kb_hook.is_none() {
        return PickOutcome::cancelled();
    }

    let outcome: Rc<RefCell<Option<PickOutcome>>> = Rc::new(RefCell::new(None));
    let Some(hwnd) = create_highlight(highlight, kind, Rc::clone(&outcome)) else {
        return PickOutcome::cancelled();
    };
    guard.highlight = Some(hwnd);
    guard.cursor_applied = apply_cross_cursor().is_some();

    let throttle = throttle_ms.max(THROTTLE_MIN);
    let Some(ws_hwnd) = winhost::to_winsafe(hwnd) else {
        return PickOutcome::cancelled();
    };
    // 定时器是高亮刷新与提交/取消检查的唯一唤醒源；装不上就没法继续会话。
    let Ok(timer_id) = ws_hwnd.SetTimer(TIMER_ID, throttle, None) else {
        return PickOutcome::cancelled();
    };
    guard.timer = timer_id;

    let _ = winhost::run_loop(|| false);

    drop(guard);
    outcome
        .borrow_mut()
        .take()
        .unwrap_or_else(PickOutcome::cancelled)
}

fn handle_commit(kind: MatchKind) -> PickOutcome {
    let x = COMMIT_X.load(Ordering::Relaxed);
    let y = COMMIT_Y.load(Ordering::Relaxed);
    match WindowProbe.probe_at(x, y) {
        Ok(d) => PickOutcome {
            status: PickStatus::Success,
            text: format_match(kind, &d),
        },
        Err(PickStatus::AccessDenied) => PickOutcome {
            status: PickStatus::AccessDenied,
            text: String::new(),
        },
        Err(_) => PickOutcome {
            status: PickStatus::NoWindow,
            text: String::new(),
        },
    }
}

extern "system" fn mouse_proc(ncode: i32, wparam: usize, lparam: isize) -> isize {
    if ncode >= 0
        && let Some(data) = kf_win::hook::hook_mouse(lparam)
    {
        match wparam as u32 {
            WM_MOUSEMOVE => {
                CUR_X.store(data.x, Ordering::Relaxed);
                CUR_Y.store(data.y, Ordering::Relaxed);
                DIRTY.store(true, Ordering::Relaxed);
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                CUR_X.store(data.x, Ordering::Relaxed);
                CUR_Y.store(data.y, Ordering::Relaxed);
                COMMIT_X.store(data.x, Ordering::Relaxed);
                COMMIT_Y.store(data.y, Ordering::Relaxed);
                SWALLOW_L_UP.store(true, Ordering::Relaxed);
                COMMIT_PENDING.store(true, Ordering::Release);
                return 1;
            }
            WM_LBUTTONUP => {
                if SWALLOW_L_UP.swap(false, Ordering::Relaxed) {
                    return 1;
                }
            }
            WM_RBUTTONDOWN | WM_RBUTTONDBLCLK => {
                SWALLOW_R_UP.store(true, Ordering::Relaxed);
                CANCEL_PENDING.store(true, Ordering::Release);
                return 1;
            }
            WM_RBUTTONUP if SWALLOW_R_UP.swap(false, Ordering::Relaxed) => {
                return 1;
            }
            _ => {}
        }
    }
    kf_win::hook::call_next(ncode, wparam, lparam)
}

extern "system" fn kb_proc(ncode: i32, wparam: usize, lparam: isize) -> isize {
    if ncode >= 0
        && let Some(data) = kf_win::hook::hook_key(lparam)
        && data.vk_code == 0x1B
    {
        match wparam as u32 {
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                SWALLOW_ESC_UP.store(true, Ordering::Relaxed);
                CANCEL_PENDING.store(true, Ordering::Release);
                return 1;
            }
            WM_KEYUP | WM_SYSKEYUP if SWALLOW_ESC_UP.swap(false, Ordering::Relaxed) => {
                return 1;
            }
            _ => {}
        }
    }
    kf_win::hook::call_next(ncode, wparam, lparam)
}

/// UI 线程的定时器节拍：消费钩子写下的提交/取消请求，刷新高亮框。
fn tick(hwnd: HWND, kind: MatchKind, outcome: &Rc<RefCell<Option<PickOutcome>>>) {
    if DRAINING.load(Ordering::Relaxed) {
        return;
    }
    if CANCEL_PENDING.swap(false, Ordering::AcqRel) {
        *outcome.borrow_mut() = Some(PickOutcome::cancelled());
        winhost::quit_message();
        return;
    }
    if COMMIT_PENDING.swap(false, Ordering::AcqRel) {
        *outcome.borrow_mut() = Some(handle_commit(kind));
        winhost::quit_message();
        return;
    }
    if !DIRTY.swap(false, Ordering::Relaxed) {
        return;
    }
    let x = CUR_X.load(Ordering::Relaxed);
    let y = CUR_Y.load(Ordering::Relaxed);
    let root = w::HWND::WindowFromPoint(w::POINT { x, y })
        .and_then(|hit| hit.GetAncestor(co::GA::ROOT))
        .map_or(0, |root| winhost::from_winsafe(&root).0 as isize);
    let now = now_ms();
    if root != 0
        && root == LAST_ROOT.load(Ordering::Relaxed)
        && now - LAST_PROBE_MS.load(Ordering::Relaxed) < PROBE_FALLBACK_MS
    {
        return;
    }
    match WindowProbe.probe_at(x, y) {
        Ok(d) => update_highlight(hwnd, d.bounds),
        Err(_) => hide_highlight(hwnd),
    }
    LAST_ROOT.store(root, Ordering::Relaxed);
    LAST_PROBE_MS.store(now, Ordering::Relaxed);
}

fn create_highlight(
    highlight: Rgb,
    kind: MatchKind,
    outcome: Rc<RefCell<Option<PickOutcome>>>,
) -> Option<HWND> {
    let _ = winhost::register_class(CLASS_NAME, 0);

    // 空心框颜色由 WM_PAINT 绘制（原类画刷路径随旧注册 API 移除）。
    let color = rgb_to_colorref(highlight);
    let handler = move |hwnd: HWND, msg: u32, _wparam: usize, _lparam: isize| -> Option<isize> {
        match msg {
            WM_TIMER => {
                tick(hwnd, kind, &outcome);
                Some(0)
            }
            WM_PAINT => {
                paint_highlight(hwnd, color);
                Some(0)
            }
            WM_ERASEBKGND => Some(1),
            _ => None,
        }
    };
    let opts = WindowOpts {
        class_name: CLASS_NAME,
        title: "",
        visible: false,
        style: WS_POPUP.0,
        ex_style: WS_EX_LAYERED.0
            | WS_EX_TRANSPARENT.0
            | WS_EX_TOOLWINDOW.0
            | WS_EX_TOPMOST.0
            | WS_EX_NOACTIVATE.0,
        x: 0,
        y: 0,
        width: 0,
        height: 0,
    };
    let hwnd = winhost::create_window(opts, handler).ok()?;
    if let Some(ws) = winhost::to_winsafe(hwnd) {
        let _ = ws.SetLayeredWindowAttributes(w::COLORREF::from_rgb(0, 0, 0), 255, co::LWA::ALPHA);
    }
    Some(hwnd)
}

/// 用高亮色填满客户区；窗口区域是 3px 空心框，合成后只露出边框。
fn paint_highlight(hwnd: HWND, color: u32) {
    let Some(ws) = winhost::to_winsafe(hwnd) else {
        return;
    };
    let Ok(paint) = ws.BeginPaint() else {
        return;
    };
    let Ok(rc) = ws.GetClientRect() else {
        return;
    };
    kf_win::paint::fill_rect(&paint, 0, 0, rc.right, rc.bottom, color);
}

fn update_highlight(hwnd: HWND, bounds: RECT) {
    let Some(ws) = winhost::to_winsafe(hwnd) else {
        return;
    };
    let x = bounds.left;
    let y = bounds.top;
    let w = (bounds.right - bounds.left).max(1);
    let h = (bounds.bottom - bounds.top).max(1);
    apply_frame_region(&ws, w, h);
    let _ = ws.SetWindowPos(
        w::HwndPlace::Place(co::HWND_PLACE::TOPMOST),
        w::POINT { x, y },
        w::SIZE { cx: w, cy: h },
        co::SWP::NOACTIVATE | co::SWP::SHOWWINDOW,
    );
}

fn apply_frame_region(hwnd: &w::HWND, w: i32, h: i32) {
    let Ok(mut outer) = w::HRGN::CreateRectRgn(w::RECT {
        left: 0,
        top: 0,
        right: w,
        bottom: h,
    }) else {
        return;
    };
    if let Ok(inner) = w::HRGN::CreateRectRgn(w::RECT {
        left: FRAME_THICKNESS,
        top: FRAME_THICKNESS,
        right: FRAME_THICKNESS.max(w - FRAME_THICKNESS),
        bottom: FRAME_THICKNESS.max(h - FRAME_THICKNESS),
    }) {
        // inner 由 DeleteObjectGuard 在块尾删除。
        let _ = outer.CombineRgn(&outer, &inner, co::RGN::DIFF);
    }
    if hwnd.SetWindowRgn(&outer, true).is_ok() {
        // SetWindowRgn 成功后区域所有权归系统，禁止 guard 再 DeleteObject。
        let _ = outer.leak();
    }
}

fn hide_highlight(hwnd: HWND) {
    if let Some(ws) = winhost::to_winsafe(hwnd) {
        let _ = ws.ShowWindow(co::SW::HIDE);
    }
}

fn apply_cross_cursor() -> Option<()> {
    let Ok(mut shared) = w::HINSTANCE::NULL.LoadCursor(w::IdIdcStr::Idc(co::IDC::CROSS)) else {
        return None;
    };
    // 预定义光标是共享句柄，不能 DestroyCursor：leak 掉 guard。
    let shared = shared.leak();
    let Ok(mut copy) = shared.CopyCursor() else {
        return None;
    };
    if copy.SetSystemCursor(co::OCR::NORMAL).is_err() {
        return None;
    }
    // SetSystemCursor 成功即把副本所有权交给系统；禁止 guard 再 DestroyCursor。
    let _ = copy.leak();
    Some(())
}

fn restore_cursors() {
    let _ = kf_win::api::restore_system_arrow_cursor();
}

#[derive(Default)]
struct PickGuard {
    mouse_hook: Option<kf_win::hook::Hook>,
    kb_hook: Option<kf_win::hook::Hook>,
    highlight: Option<HWND>,
    timer: usize,
    cursor_applied: bool,
}

impl Drop for PickGuard {
    fn drop(&mut self) {
        self.drain_paired_up();
        self.mouse_hook = None;
        self.kb_hook = None;
        let highlight = self.highlight.take();
        if self.timer != 0 {
            if let Some(ws) = highlight.and_then(winhost::to_winsafe) {
                let _ = ws.KillTimer(self.timer);
            }
            self.timer = 0;
        }
        if let Some(hwnd) = highlight {
            let _ = winhost::destroy_window(hwnd);
        }
        if self.cursor_applied {
            restore_cursors();
        }
    }
}

impl PickGuard {
    fn drain_paired_up(&mut self) {
        let pending = || {
            SWALLOW_L_UP.load(Ordering::Relaxed)
                || SWALLOW_R_UP.load(Ordering::Relaxed)
                || SWALLOW_ESC_UP.load(Ordering::Relaxed)
        };
        if !pending() {
            return;
        }
        DRAINING.store(true, Ordering::Relaxed);
        if let Some(hwnd) = self.highlight {
            hide_highlight(hwnd);
        }
        let deadline = now_ms() + DRAIN_BUDGET_MS;
        while pending() && now_ms() < deadline {
            if !winhost::pump() {
                break;
            }
            sleep(Duration::from_millis(1));
        }
        DRAINING.store(false, Ordering::Relaxed);
    }
}

thread_local! {
    static PATH_CACHE: std::cell::RefCell<HashMap<u32, String>> =
        std::cell::RefCell::new(HashMap::new());
}

struct UwpEnum {
    afh_pid: u32,
    found: Option<Result<(u32, String), PickStatus>>,
}

struct WindowProbe;

impl WindowProbe {
    fn probe_at(&mut self, x: i32, y: i32) -> Result<Descriptor, PickStatus> {
        let hit = w::HWND::WindowFromPoint(w::POINT { x, y }).ok_or(PickStatus::NoWindow)?;
        let hwnd = hit.GetAncestor(co::GA::ROOT).ok_or(PickStatus::NoWindow)?;
        let (_thread_id, mut pid) = hwnd.GetWindowThreadProcessId();
        if pid == 0 || pid == std::process::id() {
            return Err(PickStatus::NoWindow);
        }
        let title = hwnd.GetWindowText().unwrap_or_default();
        let class_name = hwnd.GetClassName().unwrap_or_default();
        let raw_hwnd = winhost::from_winsafe(&hwnd);
        let mut full_path = resolve_process_image(pid)?;

        if file_name_of(&full_path).eq_ignore_ascii_case("ApplicationFrameHost.exe") {
            match resolve_uwp_child(raw_hwnd, pid) {
                Ok((child_pid, child_path)) => {
                    pid = child_pid;
                    full_path = child_path;
                }
                Err(status) => return Err(status),
            }
        }

        let rc = hwnd.GetWindowRect().unwrap_or_default();
        let bounds = RECT {
            left: rc.left,
            top: rc.top,
            right: rc.right,
            bottom: rc.bottom,
        };
        Ok(Descriptor {
            hwnd: raw_hwnd,
            title,
            class_name,
            pid,
            exe_name: file_name_of(&full_path),
            full_path,
            bounds,
        })
    }
}

fn resolve_process_image(pid: u32) -> Result<String, PickStatus> {
    if let Some(cached) = PATH_CACHE.with(|cache| cache.borrow().get(&pid).cloned()) {
        return Ok(cached);
    }
    let process = match w::HPROCESS::OpenProcess(co::PROCESS::QUERY_LIMITED_INFORMATION, false, pid)
    {
        Ok(handle) => handle,
        Err(err) => {
            return Err(if err == co::ERROR::ACCESS_DENIED {
                PickStatus::AccessDenied
            } else {
                PickStatus::NoWindow
            });
        }
    };
    let path = process
        .QueryFullProcessImageName(co::PROCESS_NAME::WIN32)
        .unwrap_or_default();
    if path.is_empty() {
        return Err(PickStatus::NoWindow);
    }
    PATH_CACHE.with(|cache| cache.borrow_mut().insert(pid, path.clone()));
    Ok(path)
}

fn resolve_uwp_child(afh_hwnd: HWND, afh_pid: u32) -> Result<(u32, String), PickStatus> {
    let Some(afh_ws) = winhost::to_winsafe(afh_hwnd) else {
        return Err(PickStatus::NoWindow);
    };
    let mut state = UwpEnum {
        afh_pid,
        found: None,
    };
    afh_ws.EnumChildWindows(|child: w::HWND| -> bool {
        let (_thread_id, child_pid) = child.GetWindowThreadProcessId();
        if child_pid == 0 || child_pid == state.afh_pid {
            return true;
        }
        match resolve_process_image(child_pid) {
            Ok(path) => {
                state.found = Some(Ok((child_pid, path)));
                false
            }
            Err(PickStatus::AccessDenied) => {
                state.found = Some(Err(PickStatus::AccessDenied));
                false
            }
            Err(_) => true,
        }
    });
    match state.found {
        Some(Ok(pair)) => Ok(pair),
        Some(Err(status)) => Err(status),
        None => Err(PickStatus::NoWindow),
    }
}

fn file_name_of(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or(path).to_string()
}

/// RGB → `COLORREF` (0x00BBGGRR)。
fn rgb_to_colorref(c: Rgb) -> u32 {
    (c.0 as u32) | ((c.1 as u32) << 8) | ((c.2 as u32) << 16)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn descriptor(title: &str, exe: &str) -> Descriptor {
        Descriptor {
            hwnd: HWND(std::ptr::null_mut()),
            title: title.to_string(),
            class_name: "Cls".to_string(),
            pid: 42,
            exe_name: exe.to_string(),
            full_path: format!(r"C:\Apps\{exe}"),
            bounds: RECT {
                left: 0,
                top: 0,
                right: 100,
                bottom: 80,
            },
        }
    }

    #[test]
    fn colorref_layout() {
        assert_eq!(rgb_to_colorref(Rgb(0x12, 0x34, 0x56)), 0x0056_3412);
    }

    #[test]
    fn title_and_exe_format() {
        assert_eq!(
            format_match(MatchKind::TitleAndExe, &descriptor("记事本", "notepad.exe")),
            "记事本 ahk_exe notepad.exe"
        );
        assert_eq!(
            format_match(MatchKind::TitleAndExe, &descriptor("  ", "notepad.exe")),
            "ahk_exe notepad.exe"
        );
    }

    #[test]
    fn other_kinds_format() {
        let d = descriptor("Foo", "app.exe");
        assert_eq!(format_match(MatchKind::Exe, &d), "ahk_exe app.exe");
        assert_eq!(
            format_match(MatchKind::FullPath, &d),
            r"ahk_exe C:\Apps\app.exe"
        );
        assert_eq!(format_match(MatchKind::Class, &d), "ahk_class Cls");
        assert_eq!(format_match(MatchKind::Title, &d), "Foo");
        assert_eq!(format_match(MatchKind::Pid, &d), "ahk_pid 42");
        let with_hwnd = Descriptor {
            hwnd: HWND(0xFF as *mut core::ffi::c_void),
            ..descriptor("Foo", "app.exe")
        };
        assert_eq!(format_match(MatchKind::HwndId, &with_hwnd), "ahk_id 255");
    }

    #[test]
    fn file_name_extraction() {
        assert_eq!(file_name_of(r"C:\a\b\App.exe"), "App.exe");
        assert_eq!(file_name_of("C:/a/b/App.exe"), "App.exe");
        assert_eq!(file_name_of("App.exe"), "App.exe");
    }
}
