//! 安全 Win32 业务 API 门面（全部基于 winsafe / 安全 crate，零 unsafe）。

#![allow(non_snake_case)]
// FFI 表逐字镜像 Win32 参数列表，拆 type alias 反而降低可核对性。
#![allow(clippy::type_complexity)]

pub mod dialog;
pub mod io;
pub mod system;
pub mod task;

pub use dialog::*;
pub use io::*;
pub use system::*;
// `task` 不参与 glob 重导出：以 `kf_win::api::task::*` 显式路径调用，
// 避免将来与其他模块的同名符号（`register`/`run`）冲突。
