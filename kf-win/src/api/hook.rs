//! 全局钩子与 WinEvent 钩子封装。

use std::sync::LazyLock;

use windows::Win32::Foundation::{HINSTANCE, HMODULE, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Accessibility as acc;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, WINEVENTPROC};
use windows::Win32::UI::WindowsAndMessaging as um;
use windows::Win32::UI::WindowsAndMessaging::{HHOOK, HOOKPROC, WINDOWS_HOOK_ID};

struct Api {
    set_windows_hook_ex_w:
        fn(WINDOWS_HOOK_ID, HOOKPROC, Option<HINSTANCE>, u32) -> windows::core::Result<HHOOK>,
    unhook_windows_hook_ex: fn(HHOOK) -> windows::core::Result<()>,
    call_next_hook_ex: fn(Option<HHOOK>, i32, WPARAM, LPARAM) -> LRESULT,
    set_win_event_hook: fn(u32, u32, Option<HMODULE>, WINEVENTPROC, u32, u32, u32) -> HWINEVENTHOOK,
    unhook_win_event: fn(HWINEVENTHOOK) -> windows::core::BOOL,
}

static API: LazyLock<Api> = LazyLock::new(|| unsafe {
    Api {
        set_windows_hook_ex_w: |id, proc_, hmod, tid| um::SetWindowsHookExW(id, proc_, hmod, tid),
        unhook_windows_hook_ex: |hook| um::UnhookWindowsHookEx(hook),
        call_next_hook_ex: |hook, code, wp, lp| um::CallNextHookEx(hook, code, wp, lp),
        set_win_event_hook: |emin, emax, hmod, proc_, pid, tid, flags| {
            acc::SetWinEventHook(emin, emax, hmod, proc_, pid, tid, flags)
        },
        unhook_win_event: |hook| acc::UnhookWinEvent(hook),
    }
});

pub fn SetWindowsHookExW(
    idhook: WINDOWS_HOOK_ID,
    lpfn: HOOKPROC,
    hmod: Option<HINSTANCE>,
    dwthreadid: u32,
) -> windows::core::Result<HHOOK> {
    (API.set_windows_hook_ex_w)(idhook, lpfn, hmod, dwthreadid)
}
pub fn UnhookWindowsHookEx(hhk: HHOOK) -> windows::core::Result<()> {
    (API.unhook_windows_hook_ex)(hhk)
}
pub fn CallNextHookEx(hhk: Option<HHOOK>, ncode: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    (API.call_next_hook_ex)(hhk, ncode, wparam, lparam)
}
#[allow(clippy::too_many_arguments)]
pub fn SetWinEventHook(
    eventmin: u32,
    eventmax: u32,
    hmodwineventproc: Option<HMODULE>,
    pfnwineventproc: WINEVENTPROC,
    idprocess: u32,
    idthread: u32,
    dwflags: u32,
) -> HWINEVENTHOOK {
    (API.set_win_event_hook)(
        eventmin,
        eventmax,
        hmodwineventproc,
        pfnwineventproc,
        idprocess,
        idthread,
        dwflags,
    )
}
pub fn UnhookWinEvent(hwineventhook: HWINEVENTHOOK) -> windows::core::BOOL {
    (API.unhook_win_event)(hwineventhook)
}
