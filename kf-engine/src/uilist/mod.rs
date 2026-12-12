//! 通用列表选择器控件（`kf.ui.list`）。
//!
//! # 目标
//!
//! 给插件一个**与业务无关**的列表界面：顶部页签 + 分类页签 + 搜索框 + 单列行。
//! 剪贴板是第一个用户，窗口切换 / 书签 / 历史都会复用。
//!
//! # 为什么不用现成的 `clipwin`
//!
//! `clipwin` 与 `ClipItem` 硬绑定（`Card { item: ClipItem, .. }`），
//! 插件拿不到那个类型，也没法让别的功能复用。参考图的布局（分类页签、
//! 来源徽章、已删除标记）也不是剪贴板专属。
//!
//! # 当前进度
//!
//! - [x] 数据模型（`model.rs`）
//! - [x] 配色与度量（`theme.rs`，数值来自 `docs/CLIPBOARD-UI-SPEC.md`）
//! - [x] 绘制（`paint.rs`）
//! - [x] 窗口与命中测试（`window.rs`）
//! - [x] 键盘钩子（`hook.rs`，低级钩子，非轮询）
//! - [x] 自检入口（`demo.rs`，`--uilist-demo`，用于与参考图逐轮对拍）
//! - [x] ~~Lua 绑定 `kf.ui.list`~~ —— Lua 运行时已于 2026-12-12 移除，
//!   绑定层（`api.rs`）随之删除；控件本身保留给引擎内建界面与 `--uilist-demo`。
//!
//! 未完成项显式列在这里，避免下一个改它的人以为「没做」等于「不做」。
//!
//! # 对拍方法
//!
//! ```text
//! kf-engine.exe --uilist-demo --hold     # 渲染样例并停留
//! ```
//!
//! 用 `FindWindowW("KeyFlux_UiList", NULL)` 拿窗口矩形精确截图，
//! 再与 `_Temp/kf-ref-clipboard.jpg` 并排比较。**不要**靠肉眼「看起来差不多」，
//! 逐项核对 `docs/CLIPBOARD-UI-SPEC.md` 的可量化项。

pub mod demo;
pub mod hook;
pub mod model;
pub mod paint;
pub mod theme;
pub mod window;

// 不做 re-export：所有类型都由窗口/绘制层内部使用，
// 对外暴露会让人以为它们是稳定 API，实际是绘制层的内部结构。
