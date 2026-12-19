//! 文件 / 管道 / 共享内存原语表（crate 私有）与安全封装（含 `MemoryMapping`）。

use std::sync::LazyLock;

use windows::core::PCWSTR;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{
    FILE_CREATION_DISPOSITION, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_MODE,
};
use windows::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS;
use windows::Win32::System::Memory::{FILE_MAP, PAGE_PROTECTION_FLAGS};
use windows::Win32::System::IO::OVERLAPPED;

pub(crate) struct Api {
    pub(crate) create_file_w: fn(
        PCWSTR,
        u32,
        FILE_SHARE_MODE,
        Option<*const windows::Win32::Security::SECURITY_ATTRIBUTES>,
        FILE_CREATION_DISPOSITION,
        FILE_FLAGS_AND_ATTRIBUTES,
        Option<HANDLE>,
    ) -> windows::core::Result<HANDLE>,
    pub(crate) read_file: fn(
        HANDLE,
        Option<&mut [u8]>,
        Option<*mut u32>,
        Option<*mut OVERLAPPED>,
    ) -> windows::core::Result<()>,
    pub(crate) write_file: fn(
        HANDLE,
        Option<&[u8]>,
        Option<*mut u32>,
        Option<*mut OVERLAPPED>,
    ) -> windows::core::Result<()>,
    pub(crate) cancel_io_ex: fn(HANDLE, Option<*const OVERLAPPED>) -> windows::core::Result<()>,
    pub(crate) get_overlapped_result:
        fn(HANDLE, *const OVERLAPPED, *mut u32, bool) -> windows::core::Result<()>,
    pub(crate) create_file_mapping_w: fn(
        HANDLE,
        Option<*const windows::Win32::Security::SECURITY_ATTRIBUTES>,
        PAGE_PROTECTION_FLAGS,
        u32,
        u32,
        Option<PCWSTR>,
    ) -> windows::core::Result<HANDLE>,
    pub(crate) open_file_mapping_w: fn(u32, bool, PCWSTR) -> windows::core::Result<HANDLE>,
    pub(crate) map_view_of_file:
        fn(HANDLE, FILE_MAP, u32, u32, usize) -> MEMORY_MAPPED_VIEW_ADDRESS,
    pub(crate) unmap_view_of_file: fn(MEMORY_MAPPED_VIEW_ADDRESS) -> windows::core::Result<()>,
}

// SAFETY: `windows` crate 的文件/映射调用签名逐字镜像到函数指针表；表只装载函数指针，
// 句柄/缓冲区有效性由本 crate 的 `MemoryMapping` 与上层安全封装按 Win32 契约保证。
pub(crate) static API: LazyLock<Api> = LazyLock::new(|| unsafe {
    use windows::Win32::Storage::FileSystem::{CreateFileW, ReadFile, WriteFile};
    use windows::Win32::System::Memory::{
        CreateFileMappingW, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile,
    };
    use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult};
    Api {
        create_file_w: |name, access, share, sa, disposition, flags, template| {
            CreateFileW(name, access, share, sa, disposition, flags, template)
        },
        read_file: |h, buf, read, ov| ReadFile(h, buf, read, ov),
        write_file: |h, buf, written, ov| WriteFile(h, buf, written, ov),
        cancel_io_ex: |h, ov| CancelIoEx(h, ov),
        get_overlapped_result: |h, ov, transferred, wait| {
            GetOverlappedResult(h, ov, transferred, wait)
        },
        create_file_mapping_w: |hfile, attr, protect, hi, lo, name| {
            CreateFileMappingW(hfile, attr, protect, hi, lo, name.unwrap_or(PCWSTR::null()))
        },
        open_file_mapping_w: |access, inherit, name| OpenFileMappingW(access, inherit, name),
        map_view_of_file: |h, access, hi, lo, bytes| MapViewOfFile(h, access, hi, lo, bytes),
        unmap_view_of_file: |addr| UnmapViewOfFile(addr),
    }
});

/// 页文件支撑的命名共享内存段（RAII）。
#[derive(Debug)]
pub struct MemoryMapping {
    map: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    len: usize,
    writable: bool,
}

impl MemoryMapping {
    /// 创建（或打开已有）命名共享内存段并映射 `len` 字节。
    pub fn create(name: &str, len: usize) -> Option<Self> {
        use windows::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows::Win32::System::Memory::{FILE_MAP_ALL_ACCESS, PAGE_READWRITE};
        let name_w = crate::strings::wide(name);
        let map = (API.create_file_mapping_w)(
            INVALID_HANDLE_VALUE,
            None,
            PAGE_READWRITE,
            0,
            len as u32,
            Some(PCWSTR(name_w.as_ptr())),
        )
        .ok()?;
        let view = (API.map_view_of_file)(map, FILE_MAP_ALL_ACCESS, 0, 0, len);
        if view.Value.is_null() {
            let _ = (crate::api::system::API.close_handle)(map);
            return None;
        }
        Some(Self {
            map,
            view,
            len,
            writable: true,
        })
    }

    /// 以只读权限打开已存在的命名共享内存段并映射 `len` 字节。
    pub fn open(name: &str, len: usize) -> Option<Self> {
        use windows::Win32::System::Memory::FILE_MAP_READ;
        let name_w = crate::strings::wide(name);
        let map =
            (API.open_file_mapping_w)(FILE_MAP_READ.0, false, PCWSTR::from_raw(name_w.as_ptr()))
                .ok()?;
        let view = (API.map_view_of_file)(map, FILE_MAP_READ, 0, 0, len);
        if view.Value.is_null() {
            let _ = (crate::api::system::API.close_handle)(map);
            return None;
        }
        Some(Self {
            map,
            view,
            len,
            writable: false,
        })
    }

    /// 写入前置区域（只读映射或长度超限返回 `false`）。
    pub fn write(&mut self, data: &[u8]) -> bool {
        if !self.writable || data.len() > self.len {
            return false;
        }
        // SAFETY: view 指向 len 字节的有效映射内存，本结构独占可写映射。
        unsafe {
            core::ptr::copy(data.as_ptr(), self.view.Value as *mut u8, data.len());
        }
        true
    }

    /// 读取全部映射字节（生命周期受 `&self` 约束）。
    pub fn as_slice(&self) -> &[u8] {
        // SAFETY: view 指向 len 字节的有效映射内存，期限随本结构存活。
        unsafe { core::slice::from_raw_parts(self.view.Value as *const u8, self.len) }
    }
}

impl Drop for MemoryMapping {
    fn drop(&mut self) {
        let _ = (API.unmap_view_of_file)(self.view);
        let _ = (crate::api::system::API.close_handle)(self.map);
    }
}

#[allow(clippy::too_many_arguments)]
pub fn CreateFileW(
    lpfilename: PCWSTR,
    dwdesiredaccess: u32,
    dwsharemode: FILE_SHARE_MODE,
    lpsecurityattributes: Option<*const windows::Win32::Security::SECURITY_ATTRIBUTES>,
    dwcreationdisposition: FILE_CREATION_DISPOSITION,
    dwflagsandattributes: FILE_FLAGS_AND_ATTRIBUTES,
    htemplatefile: Option<HANDLE>,
) -> windows::core::Result<HANDLE> {
    (API.create_file_w)(
        lpfilename,
        dwdesiredaccess,
        dwsharemode,
        lpsecurityattributes,
        dwcreationdisposition,
        dwflagsandattributes,
        htemplatefile,
    )
}
pub fn ReadFile(
    hfile: HANDLE,
    lpbuffer: Option<&mut [u8]>,
    lpnumberofbytesread: Option<*mut u32>,
    lpoverlapped: Option<*mut OVERLAPPED>,
) -> windows::core::Result<()> {
    (API.read_file)(hfile, lpbuffer, lpnumberofbytesread, lpoverlapped)
}
pub fn WriteFile(
    hfile: HANDLE,
    lpbuffer: Option<&[u8]>,
    lpnumberofbyteswritten: Option<*mut u32>,
    lpoverlapped: Option<*mut OVERLAPPED>,
) -> windows::core::Result<()> {
    (API.write_file)(hfile, lpbuffer, lpnumberofbyteswritten, lpoverlapped)
}
pub fn CancelIoEx(
    hfile: HANDLE,
    lpoverlapped: Option<*const OVERLAPPED>,
) -> windows::core::Result<()> {
    (API.cancel_io_ex)(hfile, lpoverlapped)
}
pub fn GetOverlappedResult(
    hfile: HANDLE,
    lpoverlapped: *const OVERLAPPED,
    lpnumberofbytestransferred: *mut u32,
    bwait: bool,
) -> windows::core::Result<()> {
    (API.get_overlapped_result)(hfile, lpoverlapped, lpnumberofbytestransferred, bwait)
}
pub fn CreateFileMappingW(
    hfile: HANDLE,
    lpfilemappingattributes: Option<*const windows::Win32::Security::SECURITY_ATTRIBUTES>,
    flprotect: PAGE_PROTECTION_FLAGS,
    dwmaximumsizehigh: u32,
    dwmaximumsizelow: u32,
    lpname: Option<PCWSTR>,
) -> windows::core::Result<HANDLE> {
    (API.create_file_mapping_w)(
        hfile,
        lpfilemappingattributes,
        flprotect,
        dwmaximumsizehigh,
        dwmaximumsizelow,
        lpname,
    )
}
pub fn OpenFileMappingW(
    dwdesiredaccess: u32,
    binherithandle: bool,
    lpname: PCWSTR,
) -> windows::core::Result<HANDLE> {
    (API.open_file_mapping_w)(dwdesiredaccess, binherithandle, lpname)
}
pub fn MapViewOfFile(
    hfilemappingobject: HANDLE,
    dwdesiredaccess: FILE_MAP,
    dwfileoffsethigh: u32,
    dwfileoffsetlow: u32,
    dwnumberofbytestomap: usize,
) -> MEMORY_MAPPED_VIEW_ADDRESS {
    (API.map_view_of_file)(
        hfilemappingobject,
        dwdesiredaccess,
        dwfileoffsethigh,
        dwfileoffsetlow,
        dwnumberofbytestomap,
    )
}
pub fn UnmapViewOfFile(lpbaseaddress: MEMORY_MAPPED_VIEW_ADDRESS) -> windows::core::Result<()> {
    (API.unmap_view_of_file)(lpbaseaddress)
}
