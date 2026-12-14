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
//! | `QuickSwitch.ahk` | 457 | 待移植（UI 状态机） |
//! | `QuickSwitchUI.ahk` | 236 | 待移植（Win32 绘制） |
//!
//! # 为什么先做这两个
//!
//! 它们是**纯函数层**（AHK 自己的注释就写着「本文件是纯函数层, 绝不触碰外部世界」），
//! 可以完整移植并逐条对照测试。UI 与 COM 层依赖 Win32，留在引擎侧。

pub mod history;
pub mod rank;
