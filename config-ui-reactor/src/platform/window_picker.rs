//! 窗口拾取「准星」机制 —— 移植自旧 Avalonia 面板 `WindowPickerSession.cs`。
//!
//! 点击准星 → 鼠标变十字光标 → 移动时高亮指向窗口 (3px 空心框) → 左键提交、
//! Esc / 右键取消。Win32 调用全部由 [`kf_win::api`] 的安全封装完成，本模块只维护
//! 会话状态、钩子回调与探测逻辑。
//!
//! 两条铁律：
//! * 钩子回调严格 O(1)：只做原子写 + 一次 `PostThreadMessageW` 后交给 `CallNextHookEx`；
//!   探测只发生在 WM_TIMER 与提交处理里。
//! * 钩子不泄漏：会话资源收进 [`PickGuard`]，在 Drop 中先做有界排空，再摘钩、杀定时器、
//!   销毁高亮窗并恢复系统光标。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU32, AtomicU64, Ordering};
use std::thread::sleep;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{
    COLORREF, ERROR_ACCESS_DENIED, ERROR_INSUFFICIENT_BUFFER, HANDLE, HINSTANCE, HWND, LPARAM,
    LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{HGDIOBJ, RGN_DIFF};
use windows::Win32::System::Threading::{PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::WindowsAndMessaging::{
    GA_ROOT, HCURSOR, HHOOK, IDC_CROSS, IMAGE_CURSOR, LR_COPYRETURNORG, LWA_ALPHA, MSG, OCR_NORMAL,
    PM_REMOVE, SW_HIDE, SWP_NOACTIVATE, SWP_SHOWWINDOW, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_APP,
    WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_QUIT,
    WM_RBUTTONDBLCLK, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_SYSKEYUP, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    SPI_SETCURSORS, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};
use windows::core::{BOOL, PCWSTR, PWSTR};

/// 泵线程自定义消息: 提交 (左键)。
const PUMP_COMMIT: u32 = WM_APP + 1;
/// 泵线程自定义消息: 取消 (Esc / 右键)。
const PUMP_CANCEL: u32 = WM_APP + 2;
/// 高亮框空心边宽 (px)。
const FRAME_THICKNESS: i32 = 3;
/// 高亮窗类名 "KF.Pick" (UTF-16 + NUL)。
const CLASS_NAME: &[u16] = &[
    0x004B, 0x0046, 0x002E, 0x0050, 0x0069, 0x0063, 0x006B, 0x0000,
];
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

static PUMP_TID: AtomicU32 = AtomicU32::new(0);
static CUR_X: AtomicI32 = AtomicI32::new(0);
static CUR_Y: AtomicI32 = AtomicI32::new(0);
static COMMIT_X: AtomicI32 = AtomicI32::new(0);
static COMMIT_Y: AtomicI32 = AtomicI32::new(0);
static DIRTY: AtomicBool = AtomicBool::new(false);
static SWALLOW_L_UP: AtomicBool = AtomicBool::new(false);
static SWALLOW_R_UP: AtomicBool = AtomicBool::new(false);
static SWALLOW_ESC_UP: AtomicBool = AtomicBool::new(false);
static COMMIT_POST_FAILED: AtomicBool = AtomicBool::new(false);
static CANCEL_POST_FAILED: AtomicBool = AtomicBool::new(false);
static DRAINING: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicBool = AtomicBool::new(false);
static LAST_ROOT: AtomicIsize = AtomicIsize::new(0);
static LAST_PROBE_MS: AtomicU64 = AtomicU64::new(0);
static HIGHLIGHT_HWND: AtomicIsize = AtomicIsize::new(0);
static CLASS_REGISTERED: std::sync::Once = std::sync::Once::new();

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
    COMMIT_POST_FAILED.store(false, Ordering::Relaxed);
    CANCEL_POST_FAILED.store(false, Ordering::Relaxed);
    DRAINING.store(false, Ordering::Relaxed);
    LAST_ROOT.store(0, Ordering::Relaxed);
    LAST_PROBE_MS.store(0, Ordering::Relaxed);
    HIGHLIGHT_HWND.store(0, Ordering::Relaxed);
    PATH_CACHE.with(|cache| cache.borrow_mut().clear());

    let mut guard = PickGuard::default();

    let mut probe_msg = MSG::default();
    let _ = kf_win::api::PeekMessageW(&mut probe_msg, None, 0, 0, PM_REMOVE);
    PUMP_TID.store(kf_win::api::GetCurrentThreadId(), Ordering::SeqCst);

    guard.mouse_hook =
        kf_win::api::SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), None, 0).unwrap_or_default();
    guard.kb_hook =
        kf_win::api::SetWindowsHookExW(WH_KEYBOARD_LL, Some(kb_proc), None, 0).unwrap_or_default();
    if guard.mouse_hook.0.is_null() || guard.kb_hook.0.is_null() {
        return PickOutcome::cancelled();
    }

    create_highlight(highlight);
    guard.cursor_applied = apply_cross_cursor().is_some();

    let throttle = throttle_ms.max(THROTTLE_MIN);
    guard.timer = kf_win::api::SetTimer(None, 1, throttle, Some(timer_proc));

    let mut outcome: Option<PickOutcome> = None;
    let mut msg = MSG::default();
    loop {
        // GetMessageW 返回 0(WM_QUIT)或 -1(错误)都必须退出,不能当成功处理。
        if kf_win::api::GetMessageW(&mut msg, None, 0, 0).0 <= 0 {
            break;
        }
        if msg.message == PUMP_CANCEL {
            outcome = Some(PickOutcome::cancelled());
            break;
        }
        if msg.message == PUMP_COMMIT {
            outcome = Some(handle_commit(kind));
            break;
        }
        let _ = kf_win::api::TranslateMessage(&msg);
        let _ = kf_win::api::DispatchMessageW(&msg);
    }

    drop(guard);
    outcome.unwrap_or_else(PickOutcome::cancelled)
}

/// 向泵线程投递一次消息（不在低级钩子回调里重试或睡眠，保持回调 O(1)）。
fn post_once(msg: u32) -> bool {
    let tid = PUMP_TID.load(Ordering::SeqCst);
    if tid == 0 {
        return false;
    }
    kf_win::api::PostThreadMessageW(tid, msg, WPARAM(0), LPARAM(0)).is_ok()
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

extern "system" fn mouse_proc(ncode: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if ncode >= 0
        && let Some(data) = kf_win::api::hook_mouse(lparam)
    {
        match wparam.0 as u32 {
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
                if !post_once(PUMP_COMMIT) {
                    COMMIT_POST_FAILED.store(true, Ordering::Relaxed);
                }
                return LRESULT(1);
            }
            WM_LBUTTONUP => {
                if SWALLOW_L_UP.swap(false, Ordering::Relaxed) {
                    return LRESULT(1);
                }
            }
            WM_RBUTTONDOWN | WM_RBUTTONDBLCLK => {
                SWALLOW_R_UP.store(true, Ordering::Relaxed);
                if !post_once(PUMP_CANCEL) {
                    CANCEL_POST_FAILED.store(true, Ordering::Relaxed);
                }
                return LRESULT(1);
            }
            WM_RBUTTONUP if SWALLOW_R_UP.swap(false, Ordering::Relaxed) => {
                return LRESULT(1);
            }
            _ => {}
        }
    }
    kf_win::api::CallNextHookEx(None, ncode, wparam, lparam)
}

extern "system" fn kb_proc(ncode: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if ncode >= 0
        && let Some(data) = kf_win::api::hook_key(lparam)
        && data.vk_code == 0x1B
    {
        match wparam.0 as u32 {
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                SWALLOW_ESC_UP.store(true, Ordering::Relaxed);
                if !post_once(PUMP_CANCEL) {
                    CANCEL_POST_FAILED.store(true, Ordering::Relaxed);
                }
                return LRESULT(1);
            }
            WM_KEYUP | WM_SYSKEYUP if SWALLOW_ESC_UP.swap(false, Ordering::Relaxed) => {
                return LRESULT(1);
            }
            _ => {}
        }
    }
    kf_win::api::CallNextHookEx(None, ncode, wparam, lparam)
}

extern "system" fn timer_proc(_hwnd: HWND, _msg: u32, _id: usize, _tick: u32) {
    if DRAINING.load(Ordering::Relaxed) {
        return;
    }
    if COMMIT_POST_FAILED.load(Ordering::Relaxed) && post_once(PUMP_COMMIT) {
        COMMIT_POST_FAILED.store(false, Ordering::Relaxed);
    }
    if CANCEL_POST_FAILED.load(Ordering::Relaxed) && post_once(PUMP_CANCEL) {
        CANCEL_POST_FAILED.store(false, Ordering::Relaxed);
    }
    if !DIRTY.swap(false, Ordering::Relaxed) {
        return;
    }
    let x = CUR_X.load(Ordering::Relaxed);
    let y = CUR_Y.load(Ordering::Relaxed);
    let hit = kf_win::api::WindowFromPoint(POINT { x, y });
    let root = if hit.0.is_null() {
        0
    } else {
        kf_win::api::GetAncestor(hit, GA_ROOT).0 as isize
    };
    let now = now_ms();
    if root != 0
        && root == LAST_ROOT.load(Ordering::Relaxed)
        && now - LAST_PROBE_MS.load(Ordering::Relaxed) < PROBE_FALLBACK_MS
    {
        return;
    }
    match WindowProbe.probe_at(x, y) {
        Ok(d) => update_highlight(d.bounds),
        Err(_) => hide_highlight(),
    }
    LAST_ROOT.store(root, Ordering::Relaxed);
    LAST_PROBE_MS.store(now, Ordering::Relaxed);
}

fn create_highlight(highlight: Rgb) -> HWND {
    CLASS_REGISTERED.call_once(|| {
        let brush = kf_win::api::CreateSolidBrush(rgb_to_colorref(highlight));
        let hinstance = module_instance();
        let wc = WNDCLASSW {
            style: windows::Win32::UI::WindowsAndMessaging::WNDCLASS_STYLES(0),
            lpfnWndProc: Some(def_wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: Default::default(),
            hCursor: Default::default(),
            hbrBackground: brush,
            lpszMenuName: PCWSTR::null(),
            lpszClassName: PCWSTR::from_raw(CLASS_NAME.as_ptr()),
        };
        kf_win::api::RegisterClassW(&wc);
    });
    let hwnd = kf_win::api::CreateWindowExW(
        WS_EX_TRANSPARENT | WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
        PCWSTR::from_raw(CLASS_NAME.as_ptr()),
        PCWSTR::null(),
        WS_POPUP,
        0,
        0,
        0,
        0,
        None,
        None,
        Some(module_instance()),
        None,
    )
    .unwrap_or_default();
    if !hwnd.0.is_null() {
        let _ = kf_win::api::SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
        HIGHLIGHT_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
    }
    hwnd
}

fn module_instance() -> HINSTANCE {
    kf_win::api::GetModuleHandleW(None)
        .map(|module| HINSTANCE(module.0))
        .unwrap_or_default()
}

extern "system" fn def_wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    kf_win::api::DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn update_highlight(bounds: RECT) {
    let raw = HIGHLIGHT_HWND.load(Ordering::Relaxed) as *mut core::ffi::c_void;
    if raw.is_null() {
        return;
    }
    let hwnd = HWND(raw);
    let x = bounds.left;
    let y = bounds.top;
    let w = (bounds.right - bounds.left).max(1);
    let h = (bounds.bottom - bounds.top).max(1);
    apply_frame_region(hwnd, w, h);
    let _ = kf_win::api::SetWindowPos(
        hwnd,
        Some(HWND(-1isize as *mut core::ffi::c_void)),
        x,
        y,
        w,
        h,
        SWP_NOACTIVATE | SWP_SHOWWINDOW,
    );
}

fn apply_frame_region(hwnd: HWND, w: i32, h: i32) {
    let outer = kf_win::api::CreateRectRgn(0, 0, w, h);
    if outer.0.is_null() {
        return;
    }
    let inner = kf_win::api::CreateRectRgn(
        FRAME_THICKNESS,
        FRAME_THICKNESS,
        FRAME_THICKNESS.max(w - FRAME_THICKNESS),
        FRAME_THICKNESS.max(h - FRAME_THICKNESS),
    );
    if !inner.0.is_null() {
        let _ = kf_win::api::CombineRgn(Some(outer), Some(outer), Some(inner), RGN_DIFF);
        let _ = kf_win::api::DeleteObject(HGDIOBJ(inner.0));
    }
    if kf_win::api::SetWindowRgn(hwnd, Some(outer), true) == 0 {
        let _ = kf_win::api::DeleteObject(HGDIOBJ(outer.0));
    }
}

fn hide_highlight() {
    let raw = HIGHLIGHT_HWND.load(Ordering::Relaxed) as *mut core::ffi::c_void;
    if !raw.is_null() {
        let _ = kf_win::api::ShowWindow(HWND(raw), SW_HIDE);
    }
}

fn apply_cross_cursor() -> Option<()> {
    let cross = kf_win::api::LoadCursorW(None, IDC_CROSS).ok()?;
    if cross.0.is_null() {
        return None;
    }
    let copy =
        kf_win::api::CopyImage(HANDLE(cross.0), IMAGE_CURSOR, 0, 0, LR_COPYRETURNORG).ok()?;
    if copy.0.is_null() || copy.0 == cross.0 {
        return None;
    }
    let cursor = HCURSOR(copy.0);
    if kf_win::api::SetSystemCursor(cursor, OCR_NORMAL).is_err() {
        let _ = kf_win::api::DestroyCursor(cursor);
        return None;
    }
    Some(())
}

fn restore_cursors() {
    let _ = kf_win::api::SystemParametersInfoW(
        SPI_SETCURSORS,
        0,
        None,
        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
    );
}

#[derive(Default)]
struct PickGuard {
    mouse_hook: HHOOK,
    kb_hook: HHOOK,
    timer: usize,
    cursor_applied: bool,
}

impl Drop for PickGuard {
    fn drop(&mut self) {
        self.drain_paired_up();
        if !self.mouse_hook.0.is_null() {
            let _ = kf_win::api::UnhookWindowsHookEx(self.mouse_hook);
            self.mouse_hook = HHOOK::default();
        }
        if !self.kb_hook.0.is_null() {
            let _ = kf_win::api::UnhookWindowsHookEx(self.kb_hook);
            self.kb_hook = HHOOK::default();
        }
        if self.timer != 0 {
            let _ = kf_win::api::KillTimer(None, self.timer);
            self.timer = 0;
        }
        let hwnd = HIGHLIGHT_HWND.swap(0, Ordering::SeqCst) as *mut core::ffi::c_void;
        if !hwnd.is_null() {
            let _ = kf_win::api::DestroyWindow(HWND(hwnd));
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
        hide_highlight();
        let deadline = now_ms() + DRAIN_BUDGET_MS;
        while pending() && now_ms() < deadline {
            let mut msg = MSG::default();
            if kf_win::api::PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    break;
                }
                let _ = kf_win::api::TranslateMessage(&msg);
                let _ = kf_win::api::DispatchMessageW(&msg);
            } else {
                sleep(Duration::from_millis(1));
            }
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
        let hit = kf_win::api::WindowFromPoint(POINT { x, y });
        if hit.0.is_null() {
            return Err(PickStatus::NoWindow);
        }
        let hwnd = kf_win::api::GetAncestor(hit, GA_ROOT);
        if hwnd.0.is_null() {
            return Err(PickStatus::NoWindow);
        }
        let mut pid: u32 = 0;
        kf_win::api::GetWindowThreadProcessId(hwnd, Some(std::ptr::from_mut(&mut pid)));
        if pid == 0 || pid == std::process::id() {
            return Err(PickStatus::NoWindow);
        }
        let title = window_text(hwnd);
        let class_name = window_class(hwnd);
        let mut full_path = resolve_process_image(pid)?;

        if file_name_of(&full_path).eq_ignore_ascii_case("ApplicationFrameHost.exe") {
            match resolve_uwp_child(hwnd, pid) {
                Ok((child_pid, child_path)) => {
                    pid = child_pid;
                    full_path = child_path;
                }
                Err(status) => return Err(status),
            }
        }

        let mut bounds = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        let _ = kf_win::api::GetWindowRect(hwnd, &mut bounds);
        Ok(Descriptor {
            hwnd,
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
    let handle = match kf_win::api::OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
        Ok(handle) => handle,
        Err(_) => {
            return Err(if kf_win::api::GetLastError() == ERROR_ACCESS_DENIED {
                PickStatus::AccessDenied
            } else {
                PickStatus::NoWindow
            });
        }
    };
    let path = query_full_image_name(handle);
    let _ = kf_win::api::CloseHandle(handle);
    if path.is_empty() {
        return Err(PickStatus::NoWindow);
    }
    PATH_CACHE.with(|cache| cache.borrow_mut().insert(pid, path.clone()));
    Ok(path)
}

fn query_full_image_name(handle: HANDLE) -> String {
    let mut capacity = 1024usize;
    loop {
        let mut buf = vec![0u16; capacity];
        let mut size = capacity as u32;
        if kf_win::api::QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0),
            PWSTR::from_raw(buf.as_mut_ptr()),
            &mut size,
        )
        .is_ok()
        {
            return String::from_utf16_lossy(&buf[..size as usize]);
        }
        let err = kf_win::api::GetLastError();
        if err == ERROR_INSUFFICIENT_BUFFER && capacity < 32768 {
            capacity = (capacity * 2).min(32768);
            continue;
        }
        return String::new();
    }
}

fn resolve_uwp_child(afh_hwnd: HWND, afh_pid: u32) -> Result<(u32, String), PickStatus> {
    let mut state = UwpEnum {
        afh_pid,
        found: None,
    };
    let lparam = LPARAM(std::ptr::from_mut(&mut state) as isize);
    let _ = kf_win::api::EnumChildWindows(Some(afh_hwnd), Some(enum_child_proc), lparam);
    match state.found {
        Some(Ok(pair)) => Ok(pair),
        Some(Err(status)) => Err(status),
        None => Err(PickStatus::NoWindow),
    }
}

extern "system" fn enum_child_proc(child: HWND, lparam: LPARAM) -> BOOL {
    let keep_going = kf_win::api::with_lparam_mut(lparam, |state: &mut UwpEnum| -> bool {
        let mut child_pid: u32 = 0;
        kf_win::api::GetWindowThreadProcessId(child, Some(std::ptr::from_mut(&mut child_pid)));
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
    })
    .unwrap_or(false);
    if keep_going { BOOL(1) } else { BOOL(0) }
}

fn window_text(hwnd: HWND) -> String {
    let len = kf_win::api::GetWindowTextLengthW(hwnd).max(0) as usize;
    if len == 0 {
        return String::new();
    }
    let mut buf = vec![0u16; len + 1];
    let copied = kf_win::api::GetWindowTextW(hwnd, &mut buf);
    if copied <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..copied as usize])
}

fn window_class(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let copied = kf_win::api::GetClassNameW(hwnd, &mut buf);
    if copied <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..copied as usize])
}

fn file_name_of(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or(path).to_string()
}

fn rgb_to_colorref(c: Rgb) -> COLORREF {
    COLORREF((c.0 as u32) | ((c.1 as u32) << 8) | ((c.2 as u32) << 16))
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
        assert_eq!(rgb_to_colorref(Rgb(0x12, 0x34, 0x56)).0, 0x0056_3412);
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
