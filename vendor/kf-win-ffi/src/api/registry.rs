//! 注册表 API 原语表与安全封装。

use std::sync::LazyLock;

use windows::core::PCWSTR;
use windows::Win32::Foundation::WIN32_ERROR;
use windows::Win32::Security::SECURITY_ATTRIBUTES;
use windows::Win32::System::Registry as reg;
use windows::Win32::System::Registry::{
    HKEY, REG_CREATE_KEY_DISPOSITION, REG_OPEN_CREATE_OPTIONS, REG_ROUTINE_FLAGS, REG_SAM_FLAGS,
    REG_VALUE_TYPE,
};

pub(crate) struct Api {
    pub(crate) reg_open_key_ex_w:
        fn(HKEY, PCWSTR, Option<u32>, REG_SAM_FLAGS, *mut HKEY) -> WIN32_ERROR,
    pub(crate) reg_query_value_ex_w: fn(
        HKEY,
        PCWSTR,
        Option<*const u32>,
        Option<*mut REG_VALUE_TYPE>,
        Option<*mut u8>,
        Option<*mut u32>,
    ) -> WIN32_ERROR,
    pub(crate) reg_set_value_ex_w:
        fn(HKEY, PCWSTR, Option<u32>, REG_VALUE_TYPE, Option<&[u8]>) -> WIN32_ERROR,
    pub(crate) reg_create_key_ex_w: fn(
        HKEY,
        PCWSTR,
        Option<u32>,
        PCWSTR,
        REG_OPEN_CREATE_OPTIONS,
        REG_SAM_FLAGS,
        Option<*const SECURITY_ATTRIBUTES>,
        *mut HKEY,
        Option<*mut REG_CREATE_KEY_DISPOSITION>,
    ) -> WIN32_ERROR,
    pub(crate) reg_delete_tree_w: fn(HKEY, PCWSTR) -> WIN32_ERROR,
    pub(crate) reg_delete_key_w: fn(HKEY, PCWSTR) -> WIN32_ERROR,
    pub(crate) reg_close_key: fn(HKEY) -> WIN32_ERROR,
    pub(crate) reg_get_value_w: fn(
        HKEY,
        PCWSTR,
        PCWSTR,
        REG_ROUTINE_FLAGS,
        Option<*mut REG_VALUE_TYPE>,
        Option<*mut core::ffi::c_void>,
        Option<*mut u32>,
    ) -> WIN32_ERROR,
}

// SAFETY: `windows` crate 的注册表调用签名逐字镜像到函数指针表；表只装载函数指针，
// 句柄/缓冲区有效性由本模块的安全封装按 Win32 契约保证。
pub(crate) static API: LazyLock<Api> = LazyLock::new(|| unsafe {
    Api {
        reg_open_key_ex_w: |hk, sub, opt, access, out| {
            reg::RegOpenKeyExW(hk, sub, opt, access, out)
        },
        reg_query_value_ex_w: |hk, name, reserved, ty, data, size| {
            reg::RegQueryValueExW(hk, name, reserved, ty, data, size)
        },
        reg_set_value_ex_w: |hk, name, reserved, ty, data| {
            reg::RegSetValueExW(hk, name, reserved, ty, data)
        },
        reg_create_key_ex_w: |hk, sub, reserved, class, options, access, attr, out, disp| {
            reg::RegCreateKeyExW(hk, sub, reserved, class, options, access, attr, out, disp)
        },
        reg_delete_tree_w: |hk, sub| reg::RegDeleteTreeW(hk, sub),
        reg_delete_key_w: |hk, sub| reg::RegDeleteKeyW(hk, sub),
        reg_close_key: |hk| reg::RegCloseKey(hk),
        reg_get_value_w: |hk, sub, value, flags, ty, data, size| {
            reg::RegGetValueW(hk, sub, value, flags, ty, data, size)
        },
    }
});

pub fn RegOpenKeyExW(
    hkey: HKEY,
    lpsubkey: PCWSTR,
    uloptions: Option<u32>,
    samdesired: REG_SAM_FLAGS,
    phkresult: *mut HKEY,
) -> WIN32_ERROR {
    (API.reg_open_key_ex_w)(hkey, lpsubkey, uloptions, samdesired, phkresult)
}
pub fn RegQueryValueExW(
    hkey: HKEY,
    lpvaluename: PCWSTR,
    lpreserved: Option<*const u32>,
    lptype: Option<*mut REG_VALUE_TYPE>,
    lpdata: Option<*mut u8>,
    lpcbdata: Option<*mut u32>,
) -> WIN32_ERROR {
    (API.reg_query_value_ex_w)(hkey, lpvaluename, lpreserved, lptype, lpdata, lpcbdata)
}
pub fn RegSetValueExW(
    hkey: HKEY,
    lpvaluename: PCWSTR,
    reserved: Option<u32>,
    dwtype: REG_VALUE_TYPE,
    lpdata: Option<&[u8]>,
) -> WIN32_ERROR {
    (API.reg_set_value_ex_w)(hkey, lpvaluename, reserved, dwtype, lpdata)
}
#[allow(clippy::too_many_arguments)]
pub fn RegCreateKeyExW(
    hkey: HKEY,
    lpsubkey: PCWSTR,
    reserved: Option<u32>,
    lpclass: PCWSTR,
    dwoptions: REG_OPEN_CREATE_OPTIONS,
    samdesired: REG_SAM_FLAGS,
    lpsecurityattributes: Option<*const SECURITY_ATTRIBUTES>,
    phkresult: *mut HKEY,
    lpdwdisposition: Option<*mut REG_CREATE_KEY_DISPOSITION>,
) -> WIN32_ERROR {
    (API.reg_create_key_ex_w)(
        hkey,
        lpsubkey,
        reserved,
        lpclass,
        dwoptions,
        samdesired,
        lpsecurityattributes,
        phkresult,
        lpdwdisposition,
    )
}
pub fn RegDeleteTreeW(hkey: HKEY, lpsubkey: PCWSTR) -> WIN32_ERROR {
    (API.reg_delete_tree_w)(hkey, lpsubkey)
}
pub fn RegDeleteKeyW(hkey: HKEY, lpsubkey: PCWSTR) -> WIN32_ERROR {
    (API.reg_delete_key_w)(hkey, lpsubkey)
}
pub fn RegCloseKey(hkey: HKEY) -> WIN32_ERROR {
    (API.reg_close_key)(hkey)
}
#[allow(clippy::too_many_arguments)]
pub fn RegGetValueW(
    hkey: HKEY,
    lpsubkey: PCWSTR,
    lpvalue: PCWSTR,
    dwflags: REG_ROUTINE_FLAGS,
    pdwtype: Option<*mut REG_VALUE_TYPE>,
    pvdata: Option<*mut core::ffi::c_void>,
    pcbdata: Option<*mut u32>,
) -> WIN32_ERROR {
    (API.reg_get_value_w)(hkey, lpsubkey, lpvalue, dwflags, pdwtype, pvdata, pcbdata)
}
