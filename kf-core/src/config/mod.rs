//! 配置解析与迁移。
//!
//! ## 为什么用「宽容解析」
//!
//! 生产配置 `config.json` 有 **613 个叶子字段**，且随版本演进会增删。
//! 若为每个字段都建模，任何未知字段都会导致反序列化失败 —— 这是不可接受的。
//!
//! 本模块的策略：
//! 1. **原始 JSON 完整保留**（[`LegacyConfig::raw`]），未知字段不丢失
//! 2. 只强类型化**需要处理的字段**，其余用 `#[serde(default)]` 兜底
//! 3. 任何字段缺失都退化为 `None`/默认值，**永不 panic**

pub mod legacy;
pub mod migrate;

pub use legacy::{LegacyAction, LegacyConfig, LegacyKeymap, Options};
pub use migrate::{resolve_ahk_code, resolve_field, WinMatch};
