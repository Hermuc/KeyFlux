//! 键盘/鼠标输入与光标原语表与安全封装。

use std::sync::LazyLock;

use windows::Win32::UI::Input::KeyboardAndMouse as km;
use windows::Win32::UI::Input::KeyboardAndMouse::{INPUT, KEYBD_EVENT_FLAGS, VIRTUAL_KEY};
use windows::Win32::UI::WindowsAndMessaging as um;

pub(crate) struct Api {
    pub(crate) send_input: fn(&[INPUT], i32) -> u32,
    pub(crate) keybd_event: fn(u8, u8, KEYBD_EVENT_FLAGS, usize),
    pub(crate) get_key_state: fn(i32) -> i16,
    pub(crate) get_async_key_state: fn(i32) -> i16,
    pub(crate) get_keyboard_state: fn(&mut [u8; 256]) -> windows::core::Result<()>,
    pub(crate) get_keyboard_layout: fn(u32) -> km::HKL,
    pub(crate) to_unicode_ex: fn(u32, u32, &[u8; 256], &mut [u16], u32, Option<km::HKL>) -> i32,
    pub(crate) set_cursor_pos: fn(i32, i32) -> windows::core::Result<()>,
    pub(crate) attach_thread_input: fn(u32, u32, bool) -> windows::core::BOOL,
    pub(crate) set_capture:
        fn(windows::Win32::Foundation::HWND) -> windows::Win32::Foundation::HWND,
    pub(crate) release_capture: fn() -> windows::core::Result<()>,
    pub(crate) set_focus: fn(
        Option<windows::Win32::Foundation::HWND>,
    ) -> windows::core::Result<windows::Win32::Foundation::HWND>,
}

// SAFETY: `windows` crate 的输入/光标调用签名逐字镜像到函数指针表；表只装载函数指针，
// 参数有效性由本模块的安全封装按 Win32 契约保证。
pub(crate) static API: LazyLock<Api> = LazyLock::new(|| unsafe {
    Api {
        send_input: |inputs, cb| km::SendInput(inputs, cb),
        keybd_event: |vk, scan, flags, extra| km::keybd_event(vk, scan, flags, extra),
        get_key_state: |vk| km::GetKeyState(vk),
        get_async_key_state: |vk| km::GetAsyncKeyState(vk),
        get_keyboard_state: |state| km::GetKeyboardState(state),
        get_keyboard_layout: |tid| km::GetKeyboardLayout(tid),
        to_unicode_ex: |vk, scan, state, buf, flags, hkl| {
            km::ToUnicodeEx(vk, scan, state, buf, flags, hkl)
        },
        set_cursor_pos: |x, y| um::SetCursorPos(x, y),
        attach_thread_input: |a, b, attach| {
            windows::Win32::System::Threading::AttachThreadInput(a, b, attach)
        },
        set_capture: |hwnd| km::SetCapture(hwnd),
        release_capture: || km::ReleaseCapture(),
        set_focus: |hwnd| km::SetFocus(hwnd),
    }
});

/// `VIRTUAL_KEY` 常量辅助。
pub const fn vk(code: u16) -> VIRTUAL_KEY {
    VIRTUAL_KEY(code)
}

pub fn SendInput(pinputs: &[INPUT], cbsize: i32) -> u32 {
    (API.send_input)(pinputs, cbsize)
}
pub fn keybd_event(bvk: u8, bscan: u8, dwflags: KEYBD_EVENT_FLAGS, dwextrainfo: usize) {
    (API.keybd_event)(bvk, bscan, dwflags, dwextrainfo)
}
pub fn GetKeyState(nvirtkey: i32) -> i16 {
    (API.get_key_state)(nvirtkey)
}
pub fn GetAsyncKeyState(vkey: i32) -> i16 {
    (API.get_async_key_state)(vkey)
}
pub fn GetKeyboardState(lpkeystate: &mut [u8; 256]) -> windows::core::Result<()> {
    (API.get_keyboard_state)(lpkeystate)
}
pub fn GetKeyboardLayout(idthread: u32) -> km::HKL {
    (API.get_keyboard_layout)(idthread)
}
pub fn ToUnicodeEx(
    wvirtkey: u32,
    wscancode: u32,
    lpkeystate: &[u8; 256],
    pwszbuff: &mut [u16],
    wflags: u32,
    dwhkl: Option<km::HKL>,
) -> i32 {
    (API.to_unicode_ex)(wvirtkey, wscancode, lpkeystate, pwszbuff, wflags, dwhkl)
}
pub fn SetCursorPos(x: i32, y: i32) -> windows::core::Result<()> {
    (API.set_cursor_pos)(x, y)
}
pub fn AttachThreadInput(idattach: u32, idattachto: u32, fattach: bool) -> windows::core::BOOL {
    (API.attach_thread_input)(idattach, idattachto, fattach)
}
pub fn SetCapture(hwnd: windows::Win32::Foundation::HWND) -> windows::Win32::Foundation::HWND {
    (API.set_capture)(hwnd)
}
pub fn ReleaseCapture() -> windows::core::Result<()> {
    (API.release_capture)()
}
pub fn SetFocus(
    hwnd: Option<windows::Win32::Foundation::HWND>,
) -> windows::core::Result<windows::Win32::Foundation::HWND> {
    (API.set_focus)(hwnd)
}
