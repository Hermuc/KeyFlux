//! KeyFlux 的 Win32 FFI 原语层（唯一允许 `unsafe` 的 crate）。
//!
//! # 定位
//!
//! 本 crate 只放两类东西：
//!   1. 各 Win32 API 的 `LazyLock` 函数指针表（`api::*::API`；表为 crate 私有，
//!      跨 crate 不可见，只能由本 crate 内带 `// SAFETY:` 论证的包装函数访问）；
//!   2. 跨 crate 公共面只有安全函数（Win32 签名的逐字包装，以及
//!      `with_window_user_data`、`with_lparam_mut` 等裸指针桥）与 RAII 类型
//!      （`DibSection`、`MemoryMapping`、`Dxva2`、`PhysicalMonitor` 等）。
//!
//! 所有业务逻辑都在主仓 `kf-win`（该 crate 以 `unsafe_code = "forbid"`
//! 编译期锁死零 unsafe）；`kf-win` 是本 crate 的唯一消费方。
//!
//! # 约束
//!
//! - 每处 `unsafe` 必须带 `// SAFETY:` 论证；
//! - 原语层只降不升：`tools/unsafe-audit.ps1` 将本 crate 纳入基线白名单。

#![cfg(windows)]
#![allow(non_snake_case)]
// FFI 表逐字镜像 Win32 参数列表，拆 type alias 反而降低可核对性。
#![allow(clippy::type_complexity)]
#![forbid(unsafe_op_in_unsafe_fn)]

pub mod api;
pub mod dxva2;

mod strings;
