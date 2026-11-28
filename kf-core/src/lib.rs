//! # kf-core —— KeyFlux 全 Rust 重构的纯逻辑层
//!
//! ## 定位
//!
//! 本 crate 只含**不依赖 Win32、不依赖 UI、不依赖进程状态**的纯逻辑，
//! 目的是让 KeyFlux 最核心的判定逻辑（热键匹配、模式栈、表达式求值、配置迁移）
//! 可以在**任何平台**上用 `cargo test` 验证 —— 这是当前 AHK 引擎完全缺失的能力。
//!
//! ## 模块
//!
//! | 模块 | 职责 | 对应 AHK 源码 |
//! |---|---|---|
//! | [`expr`] | 表达式引擎（替代 `ahkCode` / `ahk-expression`） | 无（AHK 原生语法） |
//! | [`hotkey`] | 热键表 + 模式栈 + 非阻塞单击判定 | `bin/lib/core/KeymapManager.ahk` |
//! | [`mouse`] | 鼠标动作类型（`actionTypeID 4`） | `bin/lib/actions/builtins/type4_mouse.ahk` |
//! | [`action`] | 动作契约与注册表 | `bin/lib/actions/` |
//! | [`config`] | 旧配置解析 + 字段迁移 | `data/config.json` |
//! | [`platform`] | 平台能力抽象（trait，无实现） | 无 |
//!
//! ## 设计红线
//!
//! 1. **钩子回调零阻塞**：见 [`hotkey::LeaderMachine`] —— AHK 的 `KeyWait` 是阻塞的，
//!    直接移植会让整个系统键盘卡死（`KeymapManager.ahk:338`）。
//! 2. **模式切换 O(1)**：见 [`hotkey::ModeRegistry`] —— AHK 每次进模式要遍历全部热键
//!    逐个 `Hotkey(..., "On")`（`KeymapManager.ahk:379-392`）。
//! 3. **不猜文本键**：见 [`hotkey::HookPolicy`] —— AHK 的 IME 透传方案是「全部放行，
//!    只吞结束键」，不判断某键是否产生文本（`CONTRACTS.md:910-913`）。

#![forbid(unsafe_op_in_unsafe_fn)]

pub mod abbrchain;
pub mod abbrsuggest;
pub mod action;
pub mod actionlib;
pub mod actionplan;
pub mod audiosession;
pub mod binding;
pub mod brightness;
pub mod builtincode;
pub mod chord;
pub mod clipboard;
pub mod clipboard_win;
pub mod commandresolver;
pub mod config;
pub mod enginehost;
pub mod eventbus;
pub mod execctx;
pub mod executor;
pub mod expr;
pub mod fuzzy;
pub mod gate;
pub mod hotkey;
pub mod imehost;
pub mod inject;
pub mod mouse;
pub mod mouserepeat;
pub mod planexpand;
pub mod platform;
pub mod resultpayload;
pub mod runpolicy;
pub mod selection;
pub mod selection_get;
pub mod selection_platform;
pub mod sendseq;
pub mod session;
pub mod sysaction;
pub mod textfeature;
pub mod textmatch;
pub mod translation;
pub mod winaction;
pub mod windowbind;

pub use action::{Action, ActionContext, ActionError, ActionRegistry, ActionSource};
pub use actionplan::{ActionPlan, PlanError};
pub use binding::{BindingPlan, LoadedBinding, LoadedMode, SkipReason, Skipped};
pub use builtincode::{parse_builtin_code, BuiltinCode};
pub use chord::{parse_ahk_hotkey, Device, ParsedHotkey};
pub use config::migrate::WinMatch;
pub use executor::{ExecError, Executor};
pub use expr::{eval, lex, parse, Expr, Host, Value};
pub use gate::{Decision, Gate, MouseButton};
pub use hotkey::{
    Binding, KeyEvent, KeyOutcome, LeaderMachine, ModeRegistry, ModeTable, Mods, StackChange,
};
pub use mouse::{MouseAction, MouseSpeed};
pub use mouserepeat::{
    Direction, HoldKind, HoldTracker, MoveStep, RepeatSession, RepeatSpec, ScrollDir,
};
pub use platform::{FolderResolver, KnownFolder};
pub use runpolicy::{activate_or_run, RunDecision, RunEnv};
pub use sendseq::{parse_keys_to_send, parse_send_string, InputOp, SendParseError, SendStep};
pub use sysaction::{KeyfluxAction, SystemAction};
pub use textfeature::{remap_value, send_value, TextFeatureFunc};
pub use winaction::{WindowActionId, WindowInfo};
