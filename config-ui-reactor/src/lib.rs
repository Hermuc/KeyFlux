//! KeyFlux 设置面板共享库与后端（P3 起 crate = lib + bin）。
//!
//! 旧 WinUI 面板已于 2026-12-19 彻底退役；设置面板 UI 在相邻 crate `config-ui-gpui/`
//! （Rust + GPUI / gpui-kit），本 crate 保留共享控制器、服务、生成器与 `settings.exe` 后端。
//!
//! 边界原则：**换实现，不换边界** —— `data/config.json` 真源、HTTP 协议串
//! （KEYFLUX_PORT 等）、DTO 字段名保持兼容。
//!
//! 分层：
//!   `app`       共享控制器与状态（GPUI 前端通过 `ComponentContext` 适配器驱动）
//!   `models`    DTO（字段名与既有契约逐字一致）
//!   `generator` 配置生成器（纯逻辑；零 UI 依赖，与 `settings.exe` drop-in 对齐）
//!   `server`    内嵌 localhost HTTP 服务（`settings.exe` 的路由层）
//!   `services`  HTTP 客户端 / 配置存取 / i18n / Markdown
//!   `platform`  Win32 FFI 封装的**唯一**落点（Ports & Adapters；不得反向依赖上层）
//!
//! 命名词汇（新代码一律照此；同义漂移的阅读税见 2026-10-07 代码审查报告 §2）：
//! * 从一组候选中**选中的项** = `selected`（勿写 `picked` / `chosen`）
//! * 列表中的一个**元素**   = `entry`    （勿写 `item` / `row`）
//! * 容器 / 卡片            = `card`     （勿写 `panel`）
//!
//! 例外（`pick` 作**动词**，指动作而非选中项，故不收敛）：`window_picker::pick`
//! 与 `Message::WindowPicked`（窗口拾取）、`platform::file_dialog::pick_open_file`
//! （弹出选择对话框）、`services::plugins::pick`（按语言择一标签）。
//!
//! **lib 与 bin 的边界**：
//! * `src/bin/settings.rs` = 后端/CLI 入口 `settings.exe`；
//! * `src/bin/build_tools.rs` = 发布运维 CLI `build-tools.exe`；
//! * 本 lib 承载共享逻辑，生成器必须能被 bin 与单测共享（`clippy -D warnings` 是闸门）。
//!
//! ⚠️ 本文件此前有 crate 级 `#![allow(dead_code)]`（**2026-10-01 移除**）：它让所有私有
//!   死码对 `clippy -D warnings` 永久隐身 —— 2026-10-01 清理时必须叠加
//!   `--force-warn dead_code` 压过它，才看到当时实存的 9 条死码。**不要恢复它**。
//!   确需保留的未读项（如 RAII 守卫字段）请在**该项就地**写
//!   `#[expect(dead_code, reason = "…")]`：`expect` 会在该项将来被真实消费时报
//!   `unfulfilled_lint_expectations` 迫使清理，`allow` 不会（会一直烂在那里）。

pub mod app;
pub mod generator;
/// 契约 ID / 名称词表的**单一实现**（叶层，零依赖；`generator` 与 `server` 共用）。
pub(crate) mod ids;
pub mod models;
pub mod platform;
pub mod server;
pub mod services;
