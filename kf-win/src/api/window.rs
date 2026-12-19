//! 窗口 / 消息 / 菜单循环的安全封装。

use std::cell::RefCell;
use std::sync::LazyLock;

use windows::core::{BOOL, PCWSTR};
use windows::Win32::Foundation::{HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{HMONITOR, MONITORINFO, MONITOR_FROM_FLAGS};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT;
use windows::Win32::UI::WindowsAndMessaging::{
    GET_ANCESTOR_FLAGS, GET_CLASS_LONG_INDEX, GUITHREADINFO, GWLP_USERDATA, GWLP_WNDPROC, HCURSOR,
    MESSAGEBOX_RESULT, MESSAGEBOX_STYLE, MSG, PEEK_MESSAGE_REMOVE_TYPE, SET_WINDOW_POS_FLAGS,
    SHOW_WINDOW_CMD, SYSTEM_METRICS_INDEX, TIMERPROC, WINDOWPLACEMENT, WINDOW_EX_STYLE,
    WINDOW_LONG_PTR_INDEX, WINDOW_STYLE, WNDCLASSW, WNDENUMPROC, WNDPROC,
};

/// `WM_COPYDATA` 的只读拷贝（避免上层持有系统临时指针）。
#[derive(Debug, Clone)]
pub struct CopyData {
    pub dw_data: usize,
    pub cb_data: usize,
    pub bytes: Vec<u8>,
}

/// 低级键盘钩子的必要字段拷贝。
#[derive(Debug, Clone, Copy)]
pub struct HookKey {
    pub vk_code: u32,
    pub time: u32,
    /// `KBDLLHOOKSTRUCT.flags`（含 `LLKHF_INJECTED`）。
    pub flags: u32,
}

/// 低级鼠标钩子的必要字段拷贝。
#[derive(Debug, Clone, Copy)]
pub struct HookMouse {
    pub x: i32,
    pub y: i32,
    pub mouse_data: u32,
    /// `MSLLHOOKSTRUCT.flags`（含 `LLMHF_INJECTED`）。
    pub flags: u32,
}

struct Api {
    get_foreground_window: fn() -> HWND,
    show_window: fn(HWND, SHOW_WINDOW_CMD) -> BOOL,
    set_foreground_window: fn(HWND) -> BOOL,
    destroy_window: fn(HWND) -> windows::core::Result<()>,
    set_window_pos: fn(
        HWND,
        Option<HWND>,
        i32,
        i32,
        i32,
        i32,
        SET_WINDOW_POS_FLAGS,
    ) -> windows::core::Result<()>,
    get_client_rect: fn(HWND, &mut RECT) -> windows::core::Result<()>,
    get_window_rect: fn(HWND, &mut RECT) -> windows::core::Result<()>,
    get_window_text_w: fn(HWND, &mut [u16]) -> i32,
    set_window_text_w: fn(HWND, PCWSTR) -> windows::core::Result<()>,
    get_window_text_length_w: fn(HWND) -> i32,
    get_class_name_w: fn(HWND, &mut [u16]) -> i32,
    get_window_thread_process_id: fn(HWND, Option<*mut u32>) -> u32,
    get_window_long_ptr_w: fn(HWND, WINDOW_LONG_PTR_INDEX) -> isize,
    set_window_long_ptr_w: fn(HWND, WINDOW_LONG_PTR_INDEX, isize) -> isize,
    get_window_long_w: fn(HWND, WINDOW_LONG_PTR_INDEX) -> i32,
    get_class_long_ptr_w: fn(HWND, GET_CLASS_LONG_INDEX) -> usize,
    get_parent: fn(HWND) -> windows::core::Result<HWND>,
    get_ancestor: fn(HWND, GET_ANCESTOR_FLAGS) -> HWND,
    is_window: fn(Option<HWND>) -> BOOL,
    is_window_visible: fn(HWND) -> BOOL,
    is_iconic: fn(HWND) -> BOOL,
    is_zoomed: fn(HWND) -> BOOL,
    find_window_w: fn(PCWSTR, Option<PCWSTR>) -> windows::core::Result<HWND>,
    window_from_point: fn(POINT) -> HWND,
    client_to_screen: fn(HWND, &mut POINT) -> BOOL,
    screen_to_client: fn(HWND, &mut POINT) -> BOOL,
    get_cursor_pos: fn(&mut POINT) -> windows::core::Result<()>,
    get_system_metrics: fn(SYSTEM_METRICS_INDEX) -> i32,
    load_cursor_w: fn(Option<HINSTANCE>, PCWSTR) -> windows::core::Result<HCURSOR>,
    set_cursor: fn(Option<HCURSOR>) -> HCURSOR,
    track_mouse_event: fn(&mut TRACKMOUSEEVENT) -> windows::core::Result<()>,
    register_class_w: fn(*const WNDCLASSW) -> u16,
    create_window_ex_w: fn(
        WINDOW_EX_STYLE,
        PCWSTR,
        PCWSTR,
        WINDOW_STYLE,
        i32,
        i32,
        i32,
        i32,
        Option<HWND>,
        Option<windows::Win32::UI::WindowsAndMessaging::HMENU>,
        Option<HINSTANCE>,
        Option<*const core::ffi::c_void>,
    ) -> windows::core::Result<HWND>,
    def_window_proc_w: fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
    get_message_w: fn(&mut MSG, Option<HWND>, u32, u32) -> BOOL,
    peek_message_w: fn(&mut MSG, Option<HWND>, u32, u32, PEEK_MESSAGE_REMOVE_TYPE) -> BOOL,
    translate_message: fn(&MSG) -> BOOL,
    dispatch_message_w: fn(&MSG) -> LRESULT,
    post_message_w: fn(Option<HWND>, u32, WPARAM, LPARAM) -> windows::core::Result<()>,
    post_thread_message_w: fn(u32, u32, WPARAM, LPARAM) -> windows::core::Result<()>,
    copy_image: fn(
        HANDLE,
        windows::Win32::UI::WindowsAndMessaging::GDI_IMAGE_TYPE,
        i32,
        i32,
        windows::Win32::UI::WindowsAndMessaging::IMAGE_FLAGS,
    ) -> windows::core::Result<HANDLE>,
    set_system_cursor: fn(
        HCURSOR,
        windows::Win32::UI::WindowsAndMessaging::SYSTEM_CURSOR_ID,
    ) -> windows::core::Result<()>,
    destroy_cursor: fn(HCURSOR) -> windows::core::Result<()>,
    get_open_file_name_w: fn(*mut windows::Win32::UI::Controls::Dialogs::OPENFILENAMEW) -> BOOL,
    send_message_w: fn(HWND, u32, Option<WPARAM>, Option<LPARAM>) -> LRESULT,
    send_message_a: fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
    send_message_timeout_w: fn(
        HWND,
        u32,
        WPARAM,
        LPARAM,
        windows::Win32::UI::WindowsAndMessaging::SEND_MESSAGE_TIMEOUT_FLAGS,
        u32,
        Option<*mut usize>,
    ) -> LRESULT,
    post_quit_message: fn(i32),
    get_window_placement: fn(HWND, &mut WINDOWPLACEMENT) -> windows::core::Result<()>,
    get_gui_thread_info: fn(u32, &mut GUITHREADINFO) -> windows::core::Result<()>,
    get_dlg_ctrl_id: fn(HWND) -> i32,
    bring_window_to_top: fn(HWND) -> windows::core::Result<()>,
    message_box_w: fn(Option<HWND>, PCWSTR, PCWSTR, MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT,
    set_timer: fn(Option<HWND>, usize, u32, TIMERPROC) -> usize,
    kill_timer: fn(Option<HWND>, usize) -> windows::core::Result<()>,
    enum_windows: fn(WNDENUMPROC, LPARAM) -> windows::core::Result<()>,
    enum_child_windows: fn(Option<HWND>, WNDENUMPROC, LPARAM) -> BOOL,
    monitor_from_window: fn(HWND, MONITOR_FROM_FLAGS) -> HMONITOR,
    monitor_from_point: fn(POINT, MONITOR_FROM_FLAGS) -> HMONITOR,
    get_monitor_info_w: fn(HMONITOR, &mut MONITORINFO) -> BOOL,
    enum_display_monitors: fn(
        Option<windows::Win32::Graphics::Gdi::HDC>,
        Option<*const RECT>,
        windows::Win32::Graphics::Gdi::MONITORENUMPROC,
        LPARAM,
    ) -> BOOL,
    copy_data: fn(LPARAM, usize) -> Option<CopyData>,
    in_send_message: fn() -> BOOL,
    hook_key: fn(LPARAM) -> Option<HookKey>,
    hook_mouse: fn(LPARAM) -> Option<HookMouse>,
    call_window_proc_w: fn(WNDPROC, HWND, u32, WPARAM, LPARAM) -> LRESULT,
    get_wndproc: fn(HWND) -> isize,
    set_wndproc: fn(HWND, WNDPROC) -> isize,
    call_wndproc_addr: fn(isize, HWND, u32, WPARAM, LPARAM) -> LRESULT,
    write_utf16_raw: fn(*mut u16, usize, &[u16]) -> usize,
}

static API: LazyLock<Api> = LazyLock::new(|| unsafe {
    use windows::Win32::Graphics::Gdi as gd;
    use windows::Win32::UI::Input::KeyboardAndMouse as k;
    use windows::Win32::UI::WindowsAndMessaging as um;
    Api {
        get_foreground_window: || um::GetForegroundWindow(),
        show_window: |hwnd, cmd| um::ShowWindow(hwnd, cmd),
        set_foreground_window: |hwnd| um::SetForegroundWindow(hwnd),
        destroy_window: |hwnd| um::DestroyWindow(hwnd),
        set_window_pos: |hwnd, after, x, y, cx, cy, flags| {
            um::SetWindowPos(hwnd, after, x, y, cx, cy, flags)
        },
        get_client_rect: |hwnd, rc| um::GetClientRect(hwnd, rc),
        get_window_rect: |hwnd, rc| um::GetWindowRect(hwnd, rc),
        get_window_text_w: |hwnd, buf| um::GetWindowTextW(hwnd, buf),
        set_window_text_w: |hwnd, text| um::SetWindowTextW(hwnd, text),
        get_window_text_length_w: |hwnd| um::GetWindowTextLengthW(hwnd),
        get_class_name_w: |hwnd, buf| um::GetClassNameW(hwnd, buf),
        get_window_thread_process_id: |hwnd, pid| um::GetWindowThreadProcessId(hwnd, pid),
        get_window_long_ptr_w: |hwnd, idx| um::GetWindowLongPtrW(hwnd, idx),
        set_window_long_ptr_w: |hwnd, idx, val| um::SetWindowLongPtrW(hwnd, idx, val),
        get_window_long_w: |hwnd, idx| um::GetWindowLongW(hwnd, idx),
        get_class_long_ptr_w: |hwnd, idx| um::GetClassLongPtrW(hwnd, idx),
        get_parent: |hwnd| um::GetParent(hwnd),
        get_ancestor: |hwnd, flags| um::GetAncestor(hwnd, flags),
        is_window: |hwnd| um::IsWindow(hwnd),
        is_window_visible: |hwnd| um::IsWindowVisible(hwnd),
        is_iconic: |hwnd| um::IsIconic(hwnd),
        is_zoomed: |hwnd| um::IsZoomed(hwnd),
        find_window_w: |class, title| um::FindWindowW(class, title.unwrap_or(PCWSTR::null())),
        window_from_point: |pt| um::WindowFromPoint(pt),
        client_to_screen: |hwnd, pt| gd::ClientToScreen(hwnd, pt),
        screen_to_client: |hwnd, pt| gd::ScreenToClient(hwnd, pt),
        get_cursor_pos: |pt| um::GetCursorPos(pt),
        get_system_metrics: |idx| um::GetSystemMetrics(idx),
        load_cursor_w: |inst, name| um::LoadCursorW(inst, name),
        set_cursor: |cursor| um::SetCursor(cursor),
        track_mouse_event: |ev| k::TrackMouseEvent(ev),
        register_class_w: |wc| um::RegisterClassW(wc),
        create_window_ex_w: |ex, class, title, style, x, y, w, h, parent, menu, inst, param| {
            um::CreateWindowExW(
                ex, class, title, style, x, y, w, h, parent, menu, inst, param,
            )
        },
        def_window_proc_w: |hwnd, msg, wp, lp| um::DefWindowProcW(hwnd, msg, wp, lp),
        get_message_w: |msg, hwnd, min, max| um::GetMessageW(msg, hwnd, min, max),
        peek_message_w: |msg, hwnd, min, max, remove| um::PeekMessageW(msg, hwnd, min, max, remove),
        translate_message: |msg| um::TranslateMessage(msg),
        dispatch_message_w: |msg| um::DispatchMessageW(msg),
        post_message_w: |hwnd, msg, wp, lp| um::PostMessageW(hwnd, msg, wp, lp),
        post_thread_message_w: |tid, msg, wp, lp| um::PostThreadMessageW(tid, msg, wp, lp),
        copy_image: |h, ty, cx, cy, flags| um::CopyImage(h, ty, cx, cy, flags),
        set_system_cursor: |hcur, id| um::SetSystemCursor(hcur, id),
        destroy_cursor: |hcur| um::DestroyCursor(hcur),
        get_open_file_name_w: |params| {
            windows::Win32::UI::Controls::Dialogs::GetOpenFileNameW(params)
        },
        send_message_w: |hwnd, msg, wp, lp| um::SendMessageW(hwnd, msg, wp, lp),
        send_message_a: |hwnd, msg, wp, lp| um::SendMessageA(hwnd, msg, wp, lp),
        send_message_timeout_w: |hwnd, msg, wp, lp, flags, timeout, result| {
            um::SendMessageTimeoutW(hwnd, msg, wp, lp, flags, timeout, result)
        },
        post_quit_message: |code| um::PostQuitMessage(code),
        get_window_placement: |hwnd, pl| um::GetWindowPlacement(hwnd, pl),
        get_gui_thread_info: |tid, info| um::GetGUIThreadInfo(tid, info),
        get_dlg_ctrl_id: |hwnd| um::GetDlgCtrlID(hwnd),
        bring_window_to_top: |hwnd| um::BringWindowToTop(hwnd),
        message_box_w: |hwnd, text, caption, style| um::MessageBoxW(hwnd, text, caption, style),
        set_timer: |hwnd, id, elapse, func| um::SetTimer(hwnd, id, elapse, func),
        kill_timer: |hwnd, id| um::KillTimer(hwnd, id),
        enum_windows: |func, lp| um::EnumWindows(func, lp),
        enum_child_windows: |hwnd, func, lp| um::EnumChildWindows(hwnd, func, lp),
        monitor_from_window: |hwnd, flags| gd::MonitorFromWindow(hwnd, flags),
        monitor_from_point: |pt, flags| gd::MonitorFromPoint(pt, flags),
        get_monitor_info_w: |mon, info| gd::GetMonitorInfoW(mon, info),
        enum_display_monitors: |hdc, clip, func, data| {
            gd::EnumDisplayMonitors(hdc, clip, func, data)
        },
        call_window_proc_w: |proc_, hwnd, msg, wparam, lparam| {
            um::CallWindowProcW(proc_, hwnd, msg, wparam, lparam)
        },
        get_wndproc: |hwnd| um::GetWindowLongPtrW(hwnd, GWLP_WNDPROC),
        set_wndproc: |hwnd, proc_| {
            let raw = proc_.map(|f| f as usize as isize).unwrap_or(0);
            um::SetWindowLongPtrW(hwnd, GWLP_WNDPROC, raw)
        },
        call_wndproc_addr: |addr, hwnd, msg, wparam, lparam| {
            if addr == 0 {
                um::DefWindowProcW(hwnd, msg, wparam, lparam)
            } else {
                let proc_: WNDPROC = std::mem::transmute(addr);
                um::CallWindowProcW(proc_, hwnd, msg, wparam, lparam)
            }
        },
        write_utf16_raw: |dst, cap, src| {
            let n = src.len().min(cap.saturating_sub(1));
            if !dst.is_null() && cap > 0 {
                for (i, &u) in src.iter().take(n).enumerate() {
                    *dst.add(i) = u;
                }
                *dst.add(n) = 0;
            }
            n
        },
        copy_data: |lp, max_bytes| {
            if lp.0 == 0 {
                return None;
            }
            let cds = &*(lp.0 as *const COPYDATASTRUCT);
            let cb_data = cds.cbData as usize;
            if cb_data > max_bytes {
                return None;
            }
            let bytes = if cb_data == 0 {
                Vec::new()
            } else {
                if cds.lpData.is_null() {
                    return None;
                }
                core::slice::from_raw_parts(cds.lpData as *const u8, cb_data).to_vec()
            };
            Some(CopyData {
                dw_data: cds.dwData,
                cb_data,
                bytes,
            })
        },
        in_send_message: || um::InSendMessage(),
        hook_key: |lp| {
            if lp.0 == 0 {
                return None;
            }
            let kb = &*(lp.0 as *const um::KBDLLHOOKSTRUCT);
            Some(HookKey {
                vk_code: kb.vkCode,
                time: kb.time,
                flags: kb.flags.0,
            })
        },
        hook_mouse: |lp| {
            if lp.0 == 0 {
                return None;
            }
            let ms = &*(lp.0 as *const um::MSLLHOOKSTRUCT);
            Some(HookMouse {
                x: ms.pt.x,
                y: ms.pt.y,
                mouse_data: ms.mouseData,
                flags: ms.flags,
            })
        },
    }
});

pub fn GetForegroundWindow() -> HWND {
    (API.get_foreground_window)()
}
pub fn ShowWindow(hwnd: HWND, ncmdshow: SHOW_WINDOW_CMD) -> BOOL {
    (API.show_window)(hwnd, ncmdshow)
}
pub fn SetForegroundWindow(hwnd: HWND) -> BOOL {
    (API.set_foreground_window)(hwnd)
}
pub fn DestroyWindow(hwnd: HWND) -> windows::core::Result<()> {
    (API.destroy_window)(hwnd)
}
#[allow(clippy::too_many_arguments)]
pub fn SetWindowPos(
    hwnd: HWND,
    hwndinsertafter: Option<HWND>,
    x: i32,
    y: i32,
    cx: i32,
    cy: i32,
    uflags: SET_WINDOW_POS_FLAGS,
) -> windows::core::Result<()> {
    (API.set_window_pos)(hwnd, hwndinsertafter, x, y, cx, cy, uflags)
}
pub fn GetClientRect(hwnd: HWND, lprect: &mut RECT) -> windows::core::Result<()> {
    (API.get_client_rect)(hwnd, lprect)
}
pub fn GetWindowRect(hwnd: HWND, lprect: &mut RECT) -> windows::core::Result<()> {
    (API.get_window_rect)(hwnd, lprect)
}
pub fn GetWindowTextW(hwnd: HWND, lpstring: &mut [u16]) -> i32 {
    (API.get_window_text_w)(hwnd, lpstring)
}
pub fn SetWindowTextW(hwnd: HWND, lpstring: PCWSTR) -> windows::core::Result<()> {
    (API.set_window_text_w)(hwnd, lpstring)
}
pub fn GetWindowTextLengthW(hwnd: HWND) -> i32 {
    (API.get_window_text_length_w)(hwnd)
}
pub fn GetClassNameW(hwnd: HWND, lpclassname: &mut [u16]) -> i32 {
    (API.get_class_name_w)(hwnd, lpclassname)
}
pub fn GetWindowThreadProcessId(hwnd: HWND, lpdwprocessid: Option<*mut u32>) -> u32 {
    (API.get_window_thread_process_id)(hwnd, lpdwprocessid)
}
pub fn GetWindowLongPtrW(hwnd: HWND, nindex: WINDOW_LONG_PTR_INDEX) -> isize {
    (API.get_window_long_ptr_w)(hwnd, nindex)
}
pub fn SetWindowLongPtrW(hwnd: HWND, nindex: WINDOW_LONG_PTR_INDEX, dwnewlong: isize) -> isize {
    (API.set_window_long_ptr_w)(hwnd, nindex, dwnewlong)
}
pub fn GetWindowLongW(hwnd: HWND, nindex: WINDOW_LONG_PTR_INDEX) -> i32 {
    (API.get_window_long_w)(hwnd, nindex)
}
pub fn GetClassLongPtrW(hwnd: HWND, nindex: GET_CLASS_LONG_INDEX) -> usize {
    (API.get_class_long_ptr_w)(hwnd, nindex)
}
pub fn GetParent(hwnd: HWND) -> windows::core::Result<HWND> {
    (API.get_parent)(hwnd)
}
pub fn GetAncestor(hwnd: HWND, gaflags: GET_ANCESTOR_FLAGS) -> HWND {
    (API.get_ancestor)(hwnd, gaflags)
}
pub fn IsWindow(hwnd: Option<HWND>) -> BOOL {
    (API.is_window)(hwnd)
}
pub fn IsWindowVisible(hwnd: HWND) -> BOOL {
    (API.is_window_visible)(hwnd)
}
pub fn IsIconic(hwnd: HWND) -> BOOL {
    (API.is_iconic)(hwnd)
}
pub fn IsZoomed(hwnd: HWND) -> BOOL {
    (API.is_zoomed)(hwnd)
}
pub fn FindWindowW(
    lpclassname: PCWSTR,
    lpwindowname: Option<PCWSTR>,
) -> windows::core::Result<HWND> {
    (API.find_window_w)(lpclassname, lpwindowname)
}
pub fn WindowFromPoint(point: POINT) -> HWND {
    (API.window_from_point)(point)
}
pub fn ClientToScreen(hwnd: HWND, lppoint: &mut POINT) -> BOOL {
    (API.client_to_screen)(hwnd, lppoint)
}
pub fn ScreenToClient(hwnd: HWND, lppoint: &mut POINT) -> BOOL {
    (API.screen_to_client)(hwnd, lppoint)
}
pub fn GetCursorPos(lppoint: &mut POINT) -> windows::core::Result<()> {
    (API.get_cursor_pos)(lppoint)
}
pub fn GetSystemMetrics(nindex: SYSTEM_METRICS_INDEX) -> i32 {
    (API.get_system_metrics)(nindex)
}
pub fn LoadCursorW(
    hinstance: Option<HINSTANCE>,
    lpcursorname: PCWSTR,
) -> windows::core::Result<HCURSOR> {
    (API.load_cursor_w)(hinstance, lpcursorname)
}
pub fn SetCursor(hcursor: Option<HCURSOR>) -> HCURSOR {
    (API.set_cursor)(hcursor)
}
pub fn TrackMouseEvent(lpeventtrack: &mut TRACKMOUSEEVENT) -> windows::core::Result<()> {
    (API.track_mouse_event)(lpeventtrack)
}
pub fn RegisterClassW(lpwndclass: *const WNDCLASSW) -> u16 {
    (API.register_class_w)(lpwndclass)
}
#[allow(clippy::too_many_arguments)]
pub fn CreateWindowExW(
    dwexstyle: WINDOW_EX_STYLE,
    lpclassname: PCWSTR,
    lpwindowname: PCWSTR,
    dwstyle: WINDOW_STYLE,
    x: i32,
    y: i32,
    nwidth: i32,
    nheight: i32,
    hwndparent: Option<HWND>,
    hmenu: Option<windows::Win32::UI::WindowsAndMessaging::HMENU>,
    hinstance: Option<HINSTANCE>,
    lpparam: Option<*const core::ffi::c_void>,
) -> windows::core::Result<HWND> {
    (API.create_window_ex_w)(
        dwexstyle,
        lpclassname,
        lpwindowname,
        dwstyle,
        x,
        y,
        nwidth,
        nheight,
        hwndparent,
        hmenu,
        hinstance,
        lpparam,
    )
}
pub fn DefWindowProcW(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    (API.def_window_proc_w)(hwnd, msg, wparam, lparam)
}
pub fn GetMessageW(
    lpmsg: &mut MSG,
    hwnd: Option<HWND>,
    wmsgfiltermin: u32,
    wmsgfiltermax: u32,
) -> BOOL {
    (API.get_message_w)(lpmsg, hwnd, wmsgfiltermin, wmsgfiltermax)
}
pub fn PeekMessageW(
    lpmsg: &mut MSG,
    hwnd: Option<HWND>,
    wmsgfiltermin: u32,
    wmsgfiltermax: u32,
    wremovemsg: PEEK_MESSAGE_REMOVE_TYPE,
) -> BOOL {
    (API.peek_message_w)(lpmsg, hwnd, wmsgfiltermin, wmsgfiltermax, wremovemsg)
}
pub fn TranslateMessage(lpmsg: &MSG) -> BOOL {
    (API.translate_message)(lpmsg)
}
pub fn DispatchMessageW(lpmsg: &MSG) -> LRESULT {
    (API.dispatch_message_w)(lpmsg)
}
pub fn PostMessageW(
    hwnd: Option<HWND>,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> windows::core::Result<()> {
    (API.post_message_w)(hwnd, msg, wparam, lparam)
}
pub fn PostThreadMessageW(
    idthread: u32,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> windows::core::Result<()> {
    (API.post_thread_message_w)(idthread, msg, wparam, lparam)
}
pub fn CopyImage(
    h: HANDLE,
    r#type: windows::Win32::UI::WindowsAndMessaging::GDI_IMAGE_TYPE,
    cx: i32,
    cy: i32,
    flags: windows::Win32::UI::WindowsAndMessaging::IMAGE_FLAGS,
) -> windows::core::Result<HANDLE> {
    (API.copy_image)(h, r#type, cx, cy, flags)
}
pub fn SetSystemCursor(
    hcur: HCURSOR,
    id: windows::Win32::UI::WindowsAndMessaging::SYSTEM_CURSOR_ID,
) -> windows::core::Result<()> {
    (API.set_system_cursor)(hcur, id)
}
pub fn DestroyCursor(hcursor: HCURSOR) -> windows::core::Result<()> {
    (API.destroy_cursor)(hcursor)
}
pub(crate) fn get_open_file_name_w(
    params: *mut windows::Win32::UI::Controls::Dialogs::OPENFILENAMEW,
) -> BOOL {
    (API.get_open_file_name_w)(params)
}
pub fn SendMessageW(
    hwnd: HWND,
    msg: u32,
    wparam: Option<WPARAM>,
    lparam: Option<LPARAM>,
) -> LRESULT {
    (API.send_message_w)(hwnd, msg, wparam, lparam)
}
pub fn SendMessageA(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    (API.send_message_a)(hwnd, msg, wparam, lparam)
}
#[allow(clippy::too_many_arguments)]
pub fn SendMessageTimeoutW(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    fuflags: windows::Win32::UI::WindowsAndMessaging::SEND_MESSAGE_TIMEOUT_FLAGS,
    utimeout: u32,
    lpdwresult: Option<*mut usize>,
) -> LRESULT {
    (API.send_message_timeout_w)(hwnd, msg, wparam, lparam, fuflags, utimeout, lpdwresult)
}
pub fn PostQuitMessage(nexitcode: i32) {
    (API.post_quit_message)(nexitcode)
}
pub fn GetWindowPlacement(hwnd: HWND, lpwndpl: &mut WINDOWPLACEMENT) -> windows::core::Result<()> {
    (API.get_window_placement)(hwnd, lpwndpl)
}
pub fn GetGUIThreadInfo(idthread: u32, pgui: &mut GUITHREADINFO) -> windows::core::Result<()> {
    (API.get_gui_thread_info)(idthread, pgui)
}
pub fn GetDlgCtrlID(hwnd: HWND) -> i32 {
    (API.get_dlg_ctrl_id)(hwnd)
}
pub fn BringWindowToTop(hwnd: HWND) -> windows::core::Result<()> {
    (API.bring_window_to_top)(hwnd)
}
pub fn MessageBoxW(
    hwnd: Option<HWND>,
    lptext: PCWSTR,
    lpcaption: PCWSTR,
    utype: MESSAGEBOX_STYLE,
) -> MESSAGEBOX_RESULT {
    (API.message_box_w)(hwnd, lptext, lpcaption, utype)
}
/// 弹一个「错误 + 置顶」消息框；字符串在内部转成宽字符。
pub fn message_box_error(text: &str, caption: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MB_TOPMOST};
    let t = crate::strings::wide(text);
    let c = crate::strings::wide(caption);
    MessageBoxW(
        None,
        PCWSTR(t.as_ptr()),
        PCWSTR(c.as_ptr()),
        MB_OK | MB_ICONERROR | MB_TOPMOST,
    );
}

pub fn SetTimer(
    hwnd: Option<HWND>,
    nidevent: usize,
    uelapse: u32,
    lptimerfunc: TIMERPROC,
) -> usize {
    (API.set_timer)(hwnd, nidevent, uelapse, lptimerfunc)
}
pub fn KillTimer(hwnd: Option<HWND>, uidevent: usize) -> windows::core::Result<()> {
    (API.kill_timer)(hwnd, uidevent)
}
pub fn EnumWindows(lpenumfunc: WNDENUMPROC, lparam: LPARAM) -> windows::core::Result<()> {
    (API.enum_windows)(lpenumfunc, lparam)
}
pub fn EnumChildWindows(hwndparent: Option<HWND>, lpenumfunc: WNDENUMPROC, lparam: LPARAM) -> BOOL {
    (API.enum_child_windows)(hwndparent, lpenumfunc, lparam)
}
pub fn MonitorFromWindow(hwnd: HWND, dwflags: MONITOR_FROM_FLAGS) -> HMONITOR {
    (API.monitor_from_window)(hwnd, dwflags)
}
pub fn MonitorFromPoint(pt: POINT, dwflags: MONITOR_FROM_FLAGS) -> HMONITOR {
    (API.monitor_from_point)(pt, dwflags)
}
pub fn GetMonitorInfoW(hmonitor: HMONITOR, lpmi: &mut MONITORINFO) -> BOOL {
    (API.get_monitor_info_w)(hmonitor, lpmi)
}
pub fn EnumDisplayMonitors(
    hdc: Option<windows::Win32::Graphics::Gdi::HDC>,
    lprcclip: Option<*const RECT>,
    lpfnenum: windows::Win32::Graphics::Gdi::MONITORENUMPROC,
    dwdata: LPARAM,
) -> BOOL {
    (API.enum_display_monitors)(hdc, lprcclip, lpfnenum, dwdata)
}
/// 解析 `WM_COPYDATA` 的系统编组指针（拷贝出字节，不保留指针）。
/// `max_bytes` 为业务允许的最大载荷；空指针或超限返回 `None`。
/// 调用方必须确认消息经 `SendMessage` 编组（见 [`in_send_message`]），
/// 拒绝 `PostMessage` 投递的未编组指针。
pub fn copy_data(lparam: LPARAM, max_bytes: usize) -> Option<CopyData> {
    (API.copy_data)(lparam, max_bytes)
}

/// 当前窗口过程是否正在处理经 `SendMessage` 发送的消息（`PostMessage` 为 false）。
pub fn in_send_message() -> bool {
    (API.in_send_message)().as_bool()
}

/// 把对象指针绑到 `GWLP_USERDATA` 槽（用于窗口生命周期内的状态挂载）。
pub fn bind_window_state(hwnd: HWND, params: *mut core::ffi::c_void) {
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, params as isize);
}

thread_local! {
    /// 当前线程正在被 `with_window_user_data` / `with_lparam_mut` 借用的指针。
    /// 同步重入时直接返回 `None`，避免同时构造重叠的 `&mut T`。
    static ACTIVE_PTRS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

struct PtrBorrowGuard(usize);

impl PtrBorrowGuard {
    fn enter(ptr: *const ()) -> Option<Self> {
        let key = ptr as usize;
        let entered = ACTIVE_PTRS.with(|stack| {
            let mut stack = stack.borrow_mut();
            if stack.contains(&key) {
                false
            } else {
                stack.push(key);
                true
            }
        });
        entered.then_some(Self(key))
    }
}

impl Drop for PtrBorrowGuard {
    fn drop(&mut self) {
        ACTIVE_PTRS.with(|stack| {
            let mut stack = stack.borrow_mut();
            if let Some(pos) = stack.iter().rposition(|&x| x == self.0) {
                stack.remove(pos);
            }
        });
    }
}

/// 取回 `bind_window_state` 绑定的状态并执行闭包。
///
/// 同步消息重入同一状态时返回 `None`（由调用方回退到默认窗口过程），
/// 避免同一裸指针同时产生两个 `&mut T`。
pub fn with_window_user_data<T, R>(hwnd: HWND, f: impl FnOnce(&mut T) -> R) -> Option<R> {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut T;
    if ptr.is_null() {
        return None;
    }
    let _guard = PtrBorrowGuard::enter(ptr as *const ())?;
    // SAFETY: 调用方约定该槽由 bind_window_state 写入指向 T 的有效指针，
    // 且生命周期覆盖当前窗口消息处理；PtrBorrowGuard 阻止同步重入。
    Some(f(unsafe { &mut *ptr }))
}

/// 按 `WM_GETTEXT` 语义把 `src` 写入调用方缓冲（NUL 结尾），返回写入码元数（不含 NUL）。
/// `dst == NULL` 或 `cap == 0` 时不写入并返回 0。
pub fn write_utf16_raw(dst: *mut u16, cap: usize, src: &[u16]) -> usize {
    if dst.is_null() || cap == 0 {
        return 0;
    }
    (API.write_utf16_raw)(dst, cap, src)
}
/// 读取低级键盘钩子的字段（仅在 `WH_KEYBOARD_LL` 回调内调用）；空指针返回 `None`。
pub fn hook_key(lparam: LPARAM) -> Option<HookKey> {
    (API.hook_key)(lparam)
}
/// 读取低级鼠标钩子的字段（仅在 `WH_MOUSE_LL` 回调内调用）；空指针返回 `None`。
pub fn hook_mouse(lparam: LPARAM) -> Option<HookMouse> {
    (API.hook_mouse)(lparam)
}
/// 调用窗口类的原始窗口过程。
pub fn CallWindowProcW(
    lpprevwndfunc: WNDPROC,
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    (API.call_window_proc_w)(lpprevwndfunc, hwnd, msg, wparam, lparam)
}
pub fn get_wndproc(hwnd: HWND) -> isize {
    (API.get_wndproc)(hwnd)
}
pub fn set_wndproc(hwnd: HWND, proc_: WNDPROC) -> isize {
    (API.set_wndproc)(hwnd, proc_)
}
pub fn call_wndproc_addr(
    addr: isize,
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    (API.call_wndproc_addr)(addr, hwnd, msg, wparam, lparam)
}

/// 把回调 `LPARAM` 里的指针当作 `&mut T` 执行闭包（空指针返回 `None`）。
pub fn with_lparam_mut<T, R>(lparam: LPARAM, f: impl FnOnce(&mut T) -> R) -> Option<R> {
    let ptr = lparam.0 as *mut T;
    if ptr.is_null() {
        return None;
    }
    let _guard = PtrBorrowGuard::enter(ptr as *const ())?;
    // SAFETY: 回调约定 lParam 指向调用方在回调期间存活的 T；PtrBorrowGuard 阻止重入。
    Some(f(unsafe { &mut *ptr }))
}
