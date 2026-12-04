//! 剪贴板历史 —— 纯逻辑层。
//!
//! # 职责边界
//!
//! 本模块**不碰 Win32、不读剪贴板、不起线程**。它只做：
//! 数据模型、去重指纹、子类型判定、敏感检测、排序、显示格式化、JSONL 存储。
//!
//! 监听、写回、UI 在 `kf-engine`（`clipwatch` / `clipcmd`）。
//! 这条边界让 90% 的代码可以脱离 Windows 单测。

pub mod classify;
pub mod format;
pub mod hash;
pub mod model;
pub mod rank;
pub mod secrets;
pub mod store;

pub use model::{ClipItem, ClipKind, SubKind};
