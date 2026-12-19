//! COM / Shell / Core Audio / WIC / 预览处理器安全封装。
//!
//! 函数指针表位于 `kf-win-ffi`；本模块保留 `ComVariant` 安全类型与映射，
//! 其余安全函数通过 re-export 对外提供。

use windows::Win32::System::Com::IDispatch;
use windows::Win32::System::Variant::VARIANT;

pub use kf_win_ffi::api::com::*;

/// 拥有所有权的 `VARIANT`：Drop 时调用 `VariantClear`，避免 BSTR/IDispatch 泄漏。
pub struct ComVariant(VARIANT);

impl Drop for ComVariant {
    fn drop(&mut self) {
        variant_clear(&mut self.0);
    }
}

impl ComVariant {
    /// 仅当 `vt == VT_I4` 时读取整数值。
    pub fn as_i4(&self) -> Option<i32> {
        variant_lval(&self.0)
    }
    /// 仅当 `vt == VT_DISPATCH` 时克隆接口指针。
    pub fn as_dispatch(&self) -> Option<IDispatch> {
        variant_disp_clone(&self.0)
    }
    /// 仅当 `vt == VT_BSTR` 时转成 Rust 字符串。
    pub fn as_bstr(&self) -> Option<String> {
        variant_bstr_to_string(&self.0)
    }
}

pub fn dispatch_get_property(disp: &IDispatch, name: &str) -> Option<ComVariant> {
    kf_win_ffi::api::com::dispatch_get_property_variant(disp, name).map(ComVariant)
}
