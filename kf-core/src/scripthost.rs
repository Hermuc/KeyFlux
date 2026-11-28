//! `ScriptHost` 的归属说明 —— **本模块不移植，能力已在别处**。
//!
//! 这个文件存在是为了记录一个结论，而不是提供代码。删掉它会让下一个人
//! 重新评估一遍「ScriptHost 要不要移植」，而那是一次不必要的往返。
//!
//! # `ScriptHost.ahk`（30 行）做了什么
//!
//! 全部内容就是一个方法：
//!
//! ```ahk
//! static Run(scriptPath, args := "", inBackground := true) {
//!   cmd := '"' scriptPath '"'
//!   if (args != "")
//!     cmd .= " " args
//!   try {
//!     if (inBackground)
//!       Run(cmd)          ; 异步
//!     else
//!       RunWait(cmd)      ; 同步等待
//!     return true
//!   } catch as e {
//!     EngineLogWarn("ScriptHost.Run", e.Message)
//!     return false
//!   }
//! }
//! ```
//!
//! # 为什么不需要移植
//!
//! 三个能力都已经存在于 Rust 侧，且分工更清楚：
//!
//! | AHK 的职责 | Rust 已有实现 |
//! |---|---|
//! | `'"' scriptPath '"'` 加引号 | [`crate::execctx::quote_if_space`] |
//! | `Run(cmd)` 启动进程 | [`crate::executor::Executor::run`]（`ShellExecuteW`） |
//! | `catch` + 记日志 + 返回 false | `run` 返回 `Result<(), ExecError>`，由调用方决定记不记 |
//!
//! `kf-engine/src/winexec.rs:1348-1385` 的 `run` 实现调用 `ShellExecuteW`，
//! 失败时返回 `ExecError::Platform` 并带上 `SE_ERR` 码 —— **比 AHK 的 `catch`
//! 更具体**（AHK 只能拿到异常消息，Rust 能拿到 Win32 错误码）。
//!
//! # 唯一的语义缺口：`RunWait`
//!
//! AHK 的 `inBackground := false` 走 `RunWait`（**同步等待进程结束**）。
//! Rust 侧的 `Executor::run` 只做 `ShellExecuteW`，**不等**。
//!
//! 🔴 但这不构成缺口，理由是**没有任何生产调用方需要同步等待**：
//!
//! - `ScriptHost.Run` 的唯一调用点是 `APIBridge.RunScript`，
//!   而它传的是 `ScriptHost.Run(scriptPath, args, true)` —— **恒为 `true`**
//!   （`APIBridge.ahk:180`，第三个实参写死）
//! - `SelectedAction/Handlers.ahk` 的 `RunScriptWithSelected` 走的是
//!   另一条路径（`Run`，不是 `RunWait`）
//!
//! 所以 `RunWait` 分支在 AHK 里**从未被调用过**。移植一个死分支只会增加
//! 需要维护的代码。
//!
//! # 如果将来真的需要同步等待
//!
//! 不要在这里加。正确做法是给 `Executor` 加一个 `run_and_wait`，
//! 因为「等待进程结束」是执行器的职责，不是脚本宿主的。放进 `kf-core`
//! 的纯逻辑层会引入 `WaitForSingleObject` 的 Win32 依赖，破坏「本 crate
//! 可在任何平台单测」的约束。

/// `ScriptHost` 已被覆盖，无需移植。
///
/// 保留这个常量是为了让 `grep ScriptHost kf-core/src` 能找到本文件的说明。
pub const COVERED_BY: &str = "crate::executor::Executor::run + crate::execctx::quote_if_space";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documents_where_the_capability_lives() {
        // 这不是行为测试，是文档完整性检查：
        // 有人删掉常量时，这条会失败并指向说明的位置。
        assert!(COVERED_BY.contains("Executor::run"));
        assert!(COVERED_BY.contains("quote_if_space"));
    }
}
