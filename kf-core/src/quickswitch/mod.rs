//! QuickSwitch 插件的纯逻辑层。
//!
//! 移植自 `plugins/examples/quick_switch/src/`：
//!
//! | AHK | 行数 | 本模块 |
//! |---|---|---|
//! | `HistoryStore.ahk` | 201 | [`history`] |
//! | `FolderRanker.ahk` | 142 | [`rank`] |
//! | `FolderHistory.ahk` | 61 | 留在引擎层（Shell COM） |
//! | `DialogInspector.ahk` | 270 | 留在引擎层（Win32） |
//! | `QuickSwitch.ahk` | 457 | 引擎层（轮询状态机） |
//! | `QuickSwitchUI.ahk` | 236 | 引擎层（浮层绘制） |
//!
//! # 分层
//!
//! 这里是**纯函数层**（历史存储与排序），可脱离 Win32 单测；
//! 轮询、浮层与 COM 层在 `kf-engine`。

pub mod history;
pub mod rank;
