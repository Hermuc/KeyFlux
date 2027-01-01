//! 配置生成器：`text` / `model` / `behaviors` / `config` / `plan` / `plugins` /
//! `template`（两模板的字节级改写）/ `scripts`（GenerateScripts/ChangeVersion）。
//!
//! 冻结对账夹具与 parity 基线即契约；语义有疑问时以它们为准。
//! 每个单元改动后跑端到端 parity；对账不过不推进。

pub mod behaviors;
pub mod config;
pub mod font;
pub mod model;
pub mod plan;
pub mod plugins;
pub mod scripts;
pub mod template;
pub mod text;
