//! Win32 FFI 原语表与安全导出面。
//!
//! 各子模块的 `Api`/`API` 表为 crate 私有（`pub(crate)`），闭包内部完成
//! `windows` crate 的原始 `unsafe` 调用；跨 crate 只导出**安全函数**与 RAII
//! 类型（`DibSection`/`MemoryMapping`/`Dxva2`/`PhysicalMonitor` 等），调用方无法
//! 绕过包装函数的前置条件检查（如空切片短路）。主仓 `kf-win` 的 `api::*` 模块
//! 重新导出这些安全函数并保留业务组合封装。

pub mod audio;
pub mod clipboard;
pub mod com;
pub mod gdi;
pub mod hook;
pub mod input;
pub mod io;
pub mod menu;
pub mod registry;
pub mod system;
pub mod task;
pub mod window;
