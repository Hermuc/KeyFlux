//! 安全 Win32 API 门面。
//!
//! 本模块内的函数名与 Win32 API 同名（允许 non_snake_case），参数签名尽量与
//! `windows` crate 保持一致，方便上层把 `use windows::...` 换成
//! `use kf_win::api::*` 并去掉 `unsafe`。
//!
//! 原始 FFI 调用（`LazyLock` 函数指针表与裸指针桥）全部位于外部依赖
//! `kf-win-ffi`；本 crate 只做安全转调与业务封装，并以 `unsafe_code = "forbid"`
//! 编译期禁止新增 unsafe。调用方传入的 HWND/HDC/HANDLE 按 Win32 契约视为有效
//! （来自系统回调或 `kf-win` 自建的 RAII 对象）。

#![allow(non_snake_case)]
// FFI 表逐字镜像 Win32 参数列表，拆 type alias 反而降低可核对性。
#![allow(clippy::type_complexity)]

pub mod audio;
pub mod clipboard;
pub mod com;
pub mod dialog;
pub mod gdi;
pub mod hook;
pub mod input;
pub mod io;
pub mod menu;
pub mod registry;
pub mod system;
pub mod task;
pub mod window;

pub use audio::*;
pub use clipboard::*;
pub use com::*;
pub use dialog::*;
pub use gdi::*;
pub use hook::*;
pub use input::*;
pub use io::*;
pub use menu::*;
pub use registry::*;
pub use system::*;
// `task` 不参与 glob 重导出：其函数以 `task_` 前缀经 `pub mod task` 暴露，
// 避免与 `system` 等模块的同名符号（`register`/`run`）冲突。
pub use window::*;
