//! 剪贴板 / 全局内存原语表与安全封装。

use std::sync::LazyLock;

use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange as dx;
use windows::Win32::System::Memory as mem;
use windows::Win32::System::Memory::GLOBAL_ALLOC_FLAGS;

pub(crate) struct Api {
    pub(crate) open_clipboard: fn(Option<HWND>) -> windows::core::Result<()>,
    pub(crate) close_clipboard: fn() -> windows::core::Result<()>,
    pub(crate) empty_clipboard: fn() -> windows::core::Result<()>,
    pub(crate) enum_clipboard_formats: fn(u32) -> u32,
    pub(crate) get_clipboard_data: fn(u32) -> windows::core::Result<HANDLE>,
    pub(crate) set_clipboard_data: fn(u32, Option<HANDLE>) -> windows::core::Result<HANDLE>,
    pub(crate) is_clipboard_format_available: fn(u32) -> windows::core::Result<()>,
    pub(crate) add_clipboard_format_listener: fn(HWND) -> windows::core::Result<()>,
    pub(crate) remove_clipboard_format_listener: fn(HWND) -> windows::core::Result<()>,
    pub(crate) global_alloc: fn(GLOBAL_ALLOC_FLAGS, usize) -> windows::core::Result<HGLOBAL>,
    pub(crate) global_free: fn(Option<HGLOBAL>) -> windows::core::Result<HGLOBAL>,
    pub(crate) global_lock: fn(HGLOBAL) -> *mut core::ffi::c_void,
    pub(crate) global_size: fn(HGLOBAL) -> usize,
    pub(crate) global_unlock: fn(HGLOBAL) -> windows::core::Result<()>,
    pub(crate) read_global: fn(HGLOBAL) -> Option<Vec<u8>>,
    pub(crate) write_global_bytes: fn(&[u8]) -> Option<HGLOBAL>,
}

// SAFETY: `windows` crate 的 Win32 调用签名逐字镜像到函数指针表；表只装载函数指针，
// 参数有效性由本模块的安全封装按 Win32 契约保证。
pub(crate) static API: LazyLock<Api> = LazyLock::new(|| unsafe {
    Api {
        open_clipboard: |hwnd| dx::OpenClipboard(hwnd),
        close_clipboard: || dx::CloseClipboard(),
        empty_clipboard: || dx::EmptyClipboard(),
        enum_clipboard_formats: |fmt| dx::EnumClipboardFormats(fmt),
        get_clipboard_data: |fmt| dx::GetClipboardData(fmt),
        set_clipboard_data: |fmt, h| dx::SetClipboardData(fmt, h),
        is_clipboard_format_available: |fmt| dx::IsClipboardFormatAvailable(fmt),
        add_clipboard_format_listener: |hwnd| dx::AddClipboardFormatListener(hwnd),
        remove_clipboard_format_listener: |hwnd| dx::RemoveClipboardFormatListener(hwnd),
        global_alloc: |flags, len| mem::GlobalAlloc(flags, len),
        global_free: |h| windows::Win32::Foundation::GlobalFree(h),
        global_lock: |h| mem::GlobalLock(h),
        global_size: |h| mem::GlobalSize(h),
        global_unlock: |h| mem::GlobalUnlock(h),
        read_global: |h| {
            let size = mem::GlobalSize(h);
            if size == 0 {
                return None;
            }
            let p = mem::GlobalLock(h);
            if p.is_null() {
                return None;
            }
            // SAFETY: GlobalLock 返回指向 size 字节有效全局内存的指针，读取后立即解锁。
            let bytes = core::slice::from_raw_parts(p as *const u8, size).to_vec();
            let _ = mem::GlobalUnlock(h);
            Some(bytes)
        },
        write_global_bytes: |data| {
            let Ok(h) = mem::GlobalAlloc(mem::GMEM_MOVEABLE, data.len()) else {
                return None;
            };
            let p = mem::GlobalLock(h);
            if p.is_null() {
                let _ = windows::Win32::Foundation::GlobalFree(Some(h));
                return None;
            }
            // SAFETY: p 指向 data.len() 字节的可写全局内存，目标与 data 不重叠。
            core::ptr::copy_nonoverlapping(data.as_ptr(), p as *mut u8, data.len());
            let _ = mem::GlobalUnlock(h);
            Some(h)
        },
    }
});

pub fn OpenClipboard(hwndnewowner: Option<HWND>) -> windows::core::Result<()> {
    (API.open_clipboard)(hwndnewowner)
}
pub fn CloseClipboard() -> windows::core::Result<()> {
    (API.close_clipboard)()
}
pub fn EmptyClipboard() -> windows::core::Result<()> {
    (API.empty_clipboard)()
}
pub fn EnumClipboardFormats(format: u32) -> u32 {
    (API.enum_clipboard_formats)(format)
}
pub fn GetClipboardData(uformat: u32) -> windows::core::Result<HANDLE> {
    (API.get_clipboard_data)(uformat)
}
pub fn SetClipboardData(uformat: u32, hmem: Option<HANDLE>) -> windows::core::Result<HANDLE> {
    (API.set_clipboard_data)(uformat, hmem)
}
pub fn IsClipboardFormatAvailable(format: u32) -> windows::core::Result<()> {
    (API.is_clipboard_format_available)(format)
}
pub fn AddClipboardFormatListener(hwnd: HWND) -> windows::core::Result<()> {
    (API.add_clipboard_format_listener)(hwnd)
}
pub fn RemoveClipboardFormatListener(hwnd: HWND) -> windows::core::Result<()> {
    (API.remove_clipboard_format_listener)(hwnd)
}
pub fn GlobalAlloc(uflags: GLOBAL_ALLOC_FLAGS, dwbytes: usize) -> windows::core::Result<HGLOBAL> {
    (API.global_alloc)(uflags, dwbytes)
}
pub fn GlobalFree(hmem: Option<HGLOBAL>) -> windows::core::Result<HGLOBAL> {
    (API.global_free)(hmem)
}
pub fn GlobalLock(hmem: HGLOBAL) -> *mut core::ffi::c_void {
    (API.global_lock)(hmem)
}
pub fn GlobalSize(hmem: HGLOBAL) -> usize {
    (API.global_size)(hmem)
}
pub fn GlobalUnlock(hmem: HGLOBAL) -> windows::core::Result<()> {
    (API.global_unlock)(hmem)
}

/// 复制一个 `HGLOBAL` 的全部字节（GlobalLock → copy → GlobalUnlock）。
pub fn read_global_bytes(hglob: HGLOBAL) -> Option<Vec<u8>> {
    (API.read_global)(hglob)
}

/// 把字节复制进新的 `GMEM_MOVEABLE` 全局内存块；失败返回 `None`。
pub fn alloc_global_bytes(data: &[u8]) -> Option<HGLOBAL> {
    (API.write_global_bytes)(data)
}
