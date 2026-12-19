//! 剪贴板 / 全局内存封装。
//!
//! 安全封装：实现在 `kf-win-ffi`，本模块仅 re-export。

pub use kf_win_ffi::api::clipboard::*;
