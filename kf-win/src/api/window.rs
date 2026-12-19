//! 窗口 / 消息 / 菜单循环的安全封装（底层安全函数由 `kf-win-ffi` 导出）。

pub use kf_win_ffi::api::window::*;

use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA;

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

/// 把对象指针绑到 `GWLP_USERDATA` 槽（用于窗口生命周期内的状态挂载）。
pub fn bind_window_state(hwnd: HWND, params: *mut core::ffi::c_void) {
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, params as isize);
}
