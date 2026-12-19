//! 菜单 / 托盘图标原语表与安全封装。

use std::sync::LazyLock;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HANDLE, HINSTANCE, HWND, RECT};
use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
use windows::Win32::UI::Shell as shell;
use windows::Win32::UI::Shell::{NOTIFYICONDATAW, NOTIFY_ICON_MESSAGE, SHFILEINFOW, SHGFI_FLAGS};
use windows::Win32::UI::WindowsAndMessaging as um;
use windows::Win32::UI::WindowsAndMessaging::{
    GDI_IMAGE_TYPE, HICON, HMENU, IMAGE_FLAGS, MENU_ITEM_FLAGS, TRACK_POPUP_MENU_FLAGS,
};

pub(crate) struct Api {
    pub(crate) create_popup_menu: fn() -> windows::core::Result<HMENU>,
    pub(crate) append_menu_w:
        fn(HMENU, MENU_ITEM_FLAGS, usize, PCWSTR) -> windows::core::Result<()>,
    pub(crate) track_popup_menu: fn(
        HMENU,
        TRACK_POPUP_MENU_FLAGS,
        i32,
        i32,
        Option<i32>,
        HWND,
        Option<*const RECT>,
    ) -> windows::core::BOOL,
    pub(crate) destroy_menu: fn(HMENU) -> windows::core::Result<()>,
    pub(crate) shell_notify_icon_w:
        fn(NOTIFY_ICON_MESSAGE, *const NOTIFYICONDATAW) -> windows::core::BOOL,
    pub(crate) load_image_w: fn(
        Option<HINSTANCE>,
        PCWSTR,
        GDI_IMAGE_TYPE,
        i32,
        i32,
        IMAGE_FLAGS,
    ) -> windows::core::Result<HANDLE>,
    pub(crate) destroy_icon: fn(HICON) -> windows::core::Result<()>,
    pub(crate) sh_get_file_info_w:
        fn(PCWSTR, FILE_FLAGS_AND_ATTRIBUTES, Option<*mut SHFILEINFOW>, u32, SHGFI_FLAGS) -> usize,
}

// SAFETY: `windows` crate 的菜单/托盘调用签名逐字镜像到函数指针表；表只装载函数指针，
// 句柄/指针参数有效性由本模块的安全封装按 Win32 契约保证。
pub(crate) static API: LazyLock<Api> = LazyLock::new(|| unsafe {
    Api {
        create_popup_menu: || um::CreatePopupMenu(),
        append_menu_w: |menu, flags, id, text| um::AppendMenuW(menu, flags, id, text),
        track_popup_menu: |menu, flags, x, y, reserved, hwnd, rect| {
            um::TrackPopupMenu(menu, flags, x, y, reserved, hwnd, rect)
        },
        destroy_menu: |menu| um::DestroyMenu(menu),
        shell_notify_icon_w: |msg, data| shell::Shell_NotifyIconW(msg, data),
        load_image_w: |inst, name, ty, cx, cy, flags| um::LoadImageW(inst, name, ty, cx, cy, flags),
        destroy_icon: |icon| um::DestroyIcon(icon),
        sh_get_file_info_w: |path, attrs, info, cb, flags| {
            shell::SHGetFileInfoW(path, attrs, info, cb, flags)
        },
    }
});

pub fn CreatePopupMenu() -> windows::core::Result<HMENU> {
    (API.create_popup_menu)()
}
pub fn AppendMenuW(
    hmenu: HMENU,
    uflags: MENU_ITEM_FLAGS,
    uidnewitem: usize,
    lpnewitem: PCWSTR,
) -> windows::core::Result<()> {
    (API.append_menu_w)(hmenu, uflags, uidnewitem, lpnewitem)
}
#[allow(clippy::too_many_arguments)]
pub fn TrackPopupMenu(
    hmenu: HMENU,
    uflags: TRACK_POPUP_MENU_FLAGS,
    x: i32,
    y: i32,
    nreserved: Option<i32>,
    hwnd: HWND,
    prcrect: Option<*const RECT>,
) -> windows::core::BOOL {
    (API.track_popup_menu)(hmenu, uflags, x, y, nreserved, hwnd, prcrect)
}
pub fn DestroyMenu(hmenu: HMENU) -> windows::core::Result<()> {
    (API.destroy_menu)(hmenu)
}
pub fn Shell_NotifyIconW(
    dwmessage: NOTIFY_ICON_MESSAGE,
    lpdata: *const NOTIFYICONDATAW,
) -> windows::core::BOOL {
    (API.shell_notify_icon_w)(dwmessage, lpdata)
}
pub fn LoadImageW(
    hinst: Option<HINSTANCE>,
    name: PCWSTR,
    r#type: GDI_IMAGE_TYPE,
    cx: i32,
    cy: i32,
    fuload: IMAGE_FLAGS,
) -> windows::core::Result<HANDLE> {
    (API.load_image_w)(hinst, name, r#type, cx, cy, fuload)
}
pub fn DestroyIcon(hicon: HICON) -> windows::core::Result<()> {
    (API.destroy_icon)(hicon)
}
pub fn SHGetFileInfoW(
    pszpath: PCWSTR,
    dwfileattributes: FILE_FLAGS_AND_ATTRIBUTES,
    psfi: Option<*mut SHFILEINFOW>,
    cbfileinfo: u32,
    uflags: SHGFI_FLAGS,
) -> usize {
    (API.sh_get_file_info_w)(pszpath, dwfileattributes, psfi, cbfileinfo, uflags)
}
