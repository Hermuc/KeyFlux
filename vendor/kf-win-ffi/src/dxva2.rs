//! `dxva2.dll` 动态加载原语（显示器亮度 DDC/CI）。
//!
//! 用 `LoadLibraryW` + `GetProcAddress` 动态取函数指针：缺 DLL 或符号时返回 `Err`，
//! 调用方自动回落到 WMI。类型化加载与 `unsafe` 转换集中在本模块；业务枚举/归一化
//! 逻辑留在 `kf-engine::brightness`。

use std::ffi::c_void;

use windows::core::{w, BOOL, PCSTR};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Gdi::HMONITOR;

use crate::api::system::API;

/// `PHYSICAL_MONITOR`（dxva2.h）。
///
/// 字段私有：外部只能以 [`PhysicalMonitor::null`] 构造占位，并由
/// [`PhysicalMonitor::handle`] 读取系统填充后的不透明句柄。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PhysicalMonitor {
    handle: *mut c_void,
    // 仅用于保持 PHYSICAL_MONITOR 的 ABI 布局（由系统填充），外部只读句柄。
    #[allow(dead_code)]
    description: [u16; 128],
}

impl PhysicalMonitor {
    /// 空句柄占位（供 `GetPhysicalMonitorsFromHMONITOR` 填充）。
    pub fn null() -> Self {
        Self {
            handle: std::ptr::null_mut(),
            description: [0; 128],
        }
    }

    /// 物理显示器句柄（由 `GetPhysicalMonitorsFromHMONITOR` 填充）。
    pub fn handle(&self) -> *mut c_void {
        self.handle
    }
}

// 编译期断言：x64 下必须是 264 字节。布局错了这里先红。
const _: () = assert!(std::mem::size_of::<PhysicalMonitor>() == 264);

pub type GetCountFn = extern "system" fn(HMONITOR, *mut u32) -> BOOL;
pub type GetMonitorsFn = extern "system" fn(HMONITOR, u32, *mut PhysicalMonitor) -> BOOL;
pub type GetBrightnessFn = extern "system" fn(*mut c_void, *mut u32, *mut u32, *mut u32) -> BOOL;
pub type SetBrightnessFn = extern "system" fn(*mut c_void, u32) -> BOOL;
pub type DestroyFn = extern "system" fn(u32, *mut PhysicalMonitor) -> BOOL;

/// dxva2 的函数指针集合（Drop 时 `FreeLibrary`）。
pub struct Dxva2 {
    hmodule: HMODULE,
    pub get_count: GetCountFn,
    pub get_monitors: GetMonitorsFn,
    pub get_brightness: GetBrightnessFn,
    pub set_brightness: SetBrightnessFn,
    pub destroy: DestroyFn,
}

impl Dxva2 {
    pub fn load() -> Result<Self, String> {
        let h = (API.load_library_w)(w!("dxva2.dll"))
            .map_err(|e| format!("加载 dxva2.dll 失败: {e}"))?;
        let loaded = (|| {
            Ok(Self {
                hmodule: h,
                get_count: sym(h, b"GetNumberOfPhysicalMonitorsFromHMONITOR\0")?,
                get_monitors: sym(h, b"GetPhysicalMonitorsFromHMONITOR\0")?,
                get_brightness: sym(h, b"GetMonitorBrightness\0")?,
                set_brightness: sym(h, b"SetMonitorBrightness\0")?,
                destroy: sym(h, b"DestroyPhysicalMonitors\0")?,
            })
        })();
        if loaded.is_err() {
            let _ = (API.free_library)(h);
        }
        loaded
    }
}

impl Drop for Dxva2 {
    fn drop(&mut self) {
        let _ = (API.free_library)(self.hmodule);
    }
}

/// 取一个符号并转成目标函数指针类型。
///
/// 🔴 `name` 必须**以 null 结尾**：`PCSTR` 不检查长度，直接按 C 字符串读。
/// 传不带 null 的字节串会让 GetProcAddress 读到后面的垃圾字节，
/// 永远返回 NULL —— 实测踩过：5 个符号全部取不到。
fn sym<T: Copy>(h: HMODULE, name: &[u8]) -> Result<T, String> {
    // SAFETY: T 固定为 dxva2 五个导出函数之一的 ABI 签名，下面各调用点按该签名使用。
    unsafe { crate::api::system::get_proc_address_as::<T>(h, PCSTR::from_raw(name.as_ptr())) }
        .ok_or_else(|| {
            format!(
                "dxva2 缺少符号: {}",
                String::from_utf8_lossy(&name[..name.len() - 1])
            )
        })
}
