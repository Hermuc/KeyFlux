//! 全局钩子与 WinEvent 钩子封装。
//!
//! 安全封装：实现在 `kf-win-ffi`，本模块仅 re-export。

pub use kf_win_ffi::api::hook::*;
