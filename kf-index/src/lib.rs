//! `kf-index` —— KeyFlux 本地文件索引。
//!
//! 公开入口：[`FileIndex`]（[`FileIndex::open`] / [`FileIndex::search`] / [`FileIndex::status`]）
//! 与结果模型 [`Hit`] / [`SearchRequest`] / [`SearchReply`] / [`IndexStatus`]。
//!
//! 纯逻辑模块（跨平台可单测）：[`model`]、[`query`]、[`rank`]、[`snapshot`]、[`table`]、[`fallback`]。
//! 数据源（仅 Windows）：[`ntfs_scan`]（`usn-journal-rs` MFT 枚举首扫）、[`usn_tail`]（USN 追尾）。

pub mod fallback;
pub mod index;
pub mod model;
#[cfg(windows)]
pub mod ntfs_scan;
pub mod query;
pub mod rank;
pub mod snapshot;
pub mod table;
#[cfg(windows)]
pub mod usn_tail;
pub mod volume;

pub use index::{FileIndex, Root};
pub use model::{Hit, IndexStatus, SearchReply, SearchRequest};
