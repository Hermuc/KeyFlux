//! 动作执行调度：把 [`ActionPlan`] 分派到平台执行器。
//!
//! # 为什么用 trait 抽象
//!
//! 执行器必须调用 Win32（SendInput / ShellExecute / SetForegroundWindow），
//! 那部分无法在 CI 上跑。把「**该调用什么**」与「**怎么调用**」分开之后：
//!
//! - 调度逻辑（本文件）100% 纯逻辑，可用 [`MockExecutor`] 单测
//! - 平台实现（[`crate::executor::Executor`] 的实现）只剩薄薄一层 Win32 胶水
//!
//! # 与 AHK 行为的对齐范围
//!
//! ⚠️ **诚实说明**：本机 KeyFlux 以管理员（`RunLevel: Highest`）运行，
//! 而自动化测试进程是普通权限，**无法可靠地自动化验证 AHK 的真实行为**
//! （注入按键不触发其热键已被实测确认）。因此：
//!
//! - **可自动验证**：绑定表与生成的 `bin/KeyFlux.ahk` 一致（见 `binding.rs`）
//! - **可自动验证**：调度逻辑对每个 ActionPlan 变体调用正确的 Executor 方法
//! - **需人工验证**：真实按键注入后的端到端效果

use crate::actionplan::ActionPlan;
use crate::config::migrate::WinMatch;
use crate::mouse::MouseAction;

/// 执行错误。
#[derive(Debug, PartialEq, Eq)]
pub enum ExecError {
    /// 目标窗口未找到（对应 AHK 的 `if WinExist(...)` 为假）
    WindowNotFound(String),
    /// 平台调用失败
    Platform(String),
    /// 该动作为「占位」——已知但尚未在 Rust 侧实现
    NotImplemented(&'static str),
}

impl std::fmt::Display for ExecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::WindowNotFound(w) => write!(f, "window not found: {w}"),
            Self::Platform(m) => write!(f, "platform: {m}"),
            Self::NotImplemented(what) => write!(f, "not implemented: {what}"),
        }
    }
}

impl std::error::Error for ExecError {}

/// 平台执行器。所有副作用都经此 trait。
pub trait Executor {
    /// 发送按键序列（AHK `Send` 语法）。
    fn send_keys(&mut self, keys: &str) -> Result<(), ExecError>;

    /// 激活匹配窗口。返回是否找到并激活。
    fn activate_window(&mut self, m: &WinMatch) -> Result<bool, ExecError>;

    /// 运行程序 / 打开路径 / URL。
    fn run(&mut self, target: &str, args: Option<&str>) -> Result<(), ExecError>;

    /// 窗口动作（TypeID 3）。
    fn window_action(
        &mut self,
        value_id: i64,
        width: Option<i32>,
        height: Option<i32>,
    ) -> Result<(), ExecError>;

    /// 鼠标动作（TypeID 4）。
    fn mouse_action(&mut self, action: MouseAction) -> Result<(), ExecError>;

    /// 系统动作（TypeID 2）。
    fn system_action(&mut self, value_id: i64) -> Result<(), ExecError>;

    /// KeyFlux 自身命令（TypeID 9）。
    fn keyflux(&mut self, value_id: i64) -> Result<(), ExecError>;
}

impl ActionPlan {
    /// 按计划执行。
    ///
    /// # 语义对应（AHK 生成器）
    ///
    /// | ActionPlan | AHK 侧 |
    /// |---|---|
    /// | `ActivateOrRun` | 有 `winTitle` 时先 `WinActivate`，再 `Run` |
    /// | `SendKeys` | `Send(keys)` |
    /// | `RemapKey` | `Send("{blind}{target}")` |
    /// | `MouseAction` | `MouseMove` / `Click` / `Scroll` |
    /// | `WindowAction` | `WinMinimize` 等 |
    pub fn execute<E: Executor>(&self, ex: &mut E) -> Result<(), ExecError> {
        match self {
            ActionPlan::ActivateOrRun {
                target,
                args,
                win_match,
            } => {
                // AHK `activateOrRun1`：给了窗口条件就先尝试激活，
                // 激活成功就不再 Run（避免重复拉起）。
                if !win_match.is_empty() && ex.activate_window(win_match)? {
                    return Ok(());
                }
                ex.run(target, args.as_deref())
            }
            ActionPlan::SendKeys { keys } => ex.send_keys(keys),
            ActionPlan::RemapKey { target } => ex.send_keys(&format!("{{blind}}{{{target}}}")),
            ActionPlan::MouseAction { action } => ex.mouse_action(*action),
            ActionPlan::WindowAction {
                value_id,
                width,
                height,
            } => ex.window_action(*value_id, *width, *height),
            ActionPlan::SystemAction { value_id } => ex.system_action(*value_id),
            ActionPlan::Keyflux { value_id } => ex.keyflux(*value_id),
            ActionPlan::TextFeature { .. } => {
                // TypeID 7 依赖「选中文本」上下文，等 SelectionContext 落地后再实现
                Err(ExecError::NotImplemented(
                    "TextFeature (needs SelectionContext)",
                ))
            }
            ActionPlan::BuiltinCode { .. } => {
                // TypeID 8 是内联 AHK 代码，全 Rust 后必须逐个改写为 Rust 函数
                Err(ExecError::NotImplemented(
                    "BuiltinCode (needs per-case port)",
                ))
            }
        }
    }
}

#[cfg(test)]
pub mod mock {
    //! 测试用执行器：记录所有调用，不产生副作用。

    use super::*;

    /// 一次执行器调用。
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum Call {
        /// 发送按键
        SendKeys(String),
        /// 激活窗口（记录匹配条件）
        ActivateWindow(WinMatch),
        /// 运行程序
        Run(String, Option<String>),
        /// 窗口动作
        WindowAction(i64, Option<i32>, Option<i32>),
        /// 鼠标动作
        MouseAction(MouseAction),
        /// 系统动作
        SystemAction(i64),
        /// KeyFlux 命令
        Keyflux(i64),
    }

    /// 记录型执行器。
    #[derive(Default)]
    pub struct MockExecutor {
        /// 已发生的调用
        pub calls: Vec<Call>,
        /// 下一次 `activate_window` 是否返回「找到」
        pub window_found: bool,
    }

    impl MockExecutor {
        /// 新建，默认窗口找不到。
        pub fn new() -> Self {
            Self::default()
        }
    }

    impl Executor for MockExecutor {
        fn send_keys(&mut self, keys: &str) -> Result<(), ExecError> {
            self.calls.push(Call::SendKeys(keys.to_string()));
            Ok(())
        }
        fn activate_window(&mut self, m: &WinMatch) -> Result<bool, ExecError> {
            self.calls.push(Call::ActivateWindow(m.clone()));
            Ok(self.window_found)
        }
        fn run(&mut self, target: &str, args: Option<&str>) -> Result<(), ExecError> {
            self.calls
                .push(Call::Run(target.to_string(), args.map(|s| s.to_string())));
            Ok(())
        }
        fn window_action(
            &mut self,
            value_id: i64,
            width: Option<i32>,
            height: Option<i32>,
        ) -> Result<(), ExecError> {
            self.calls.push(Call::WindowAction(value_id, width, height));
            Ok(())
        }
        fn mouse_action(&mut self, action: MouseAction) -> Result<(), ExecError> {
            self.calls.push(Call::MouseAction(action));
            Ok(())
        }
        fn system_action(&mut self, value_id: i64) -> Result<(), ExecError> {
            self.calls.push(Call::SystemAction(value_id));
            Ok(())
        }
        fn keyflux(&mut self, value_id: i64) -> Result<(), ExecError> {
            self.calls.push(Call::Keyflux(value_id));
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::mock::{Call, MockExecutor};
    use super::*;

    fn run_plan(p: &ActionPlan, window_found: bool) -> (Vec<Call>, Result<(), ExecError>) {
        let mut ex = MockExecutor::new();
        ex.window_found = window_found;
        let r = p.execute(&mut ex);
        (ex.calls.clone(), r)
    }

    #[test]
    fn activate_or_run_with_window_prefers_activation() {
        // AHK `activateOrRun1`：窗口存在 -> 激活，不 Run
        let p = ActionPlan::ActivateOrRun {
            target: "notepad.exe".into(),
            args: None,
            win_match: WinMatch::parse("ahk_exe notepad.exe"),
        };
        let (calls, r) = run_plan(&p, true);
        assert!(r.is_ok());
        assert_eq!(calls.len(), 1, "只应激活，不应 Run");
        assert!(matches!(calls[0], Call::ActivateWindow(_)));
    }

    #[test]
    fn activate_or_run_without_window_runs_target() {
        let p = ActionPlan::ActivateOrRun {
            target: "notepad.exe".into(),
            args: Some("-n".into()),
            win_match: WinMatch::parse("ahk_exe notepad.exe"),
        };
        let (calls, r) = run_plan(&p, false);
        assert!(r.is_ok());
        assert_eq!(calls.len(), 2);
        assert!(matches!(calls[0], Call::ActivateWindow(_)));
        assert_eq!(calls[1], Call::Run("notepad.exe".into(), Some("-n".into())));
    }

    #[test]
    fn activate_or_run_without_condition_skips_activation() {
        let p = ActionPlan::ActivateOrRun {
            target: "calc.exe".into(),
            args: None,
            win_match: WinMatch::default(),
        };
        let (calls, r) = run_plan(&p, true);
        assert!(r.is_ok());
        assert_eq!(calls.len(), 1);
        assert!(matches!(calls[0], Call::Run(_, _)), "无条件时直接 Run");
    }

    #[test]
    fn send_keys_dispatches_literal() {
        let p = ActionPlan::SendKeys {
            keys: "{blind}{tab}".into(),
        };
        let (calls, _) = run_plan(&p, false);
        assert_eq!(calls, vec![Call::SendKeys("{blind}{tab}".into())]);
    }

    #[test]
    fn remap_key_becomes_blind_send() {
        // AHK `RemapKey` 最终是 `Send("{blind}{target}")`
        let p = ActionPlan::RemapKey {
            target: "F10".into(),
        };
        let (calls, _) = run_plan(&p, false);
        assert_eq!(calls, vec![Call::SendKeys("{blind}{F10}".into())]);
    }

    #[test]
    fn mouse_action_dispatches() {
        let p = ActionPlan::MouseAction {
            action: MouseAction::MoveUp,
        };
        let (calls, _) = run_plan(&p, false);
        assert_eq!(calls, vec![Call::MouseAction(MouseAction::MoveUp)]);
    }

    #[test]
    fn window_action_carries_dimensions() {
        let p = ActionPlan::WindowAction {
            value_id: 3,
            width: Some(1740),
            height: Some(1000),
        };
        let (calls, _) = run_plan(&p, false);
        assert_eq!(calls, vec![Call::WindowAction(3, Some(1740), Some(1000))]);
    }

    #[test]
    fn system_and_keyflux_dispatch() {
        let (c1, _) = run_plan(&ActionPlan::SystemAction { value_id: 7 }, false);
        assert_eq!(c1, vec![Call::SystemAction(7)]);
        let (c2, _) = run_plan(&ActionPlan::Keyflux { value_id: 2 }, false);
        assert_eq!(c2, vec![Call::Keyflux(2)]);
    }

    #[test]
    fn unimplemented_variants_report_explicitly() {
        // 宁可显式报「未实现」，也不要静默什么都不做
        let (_, r1) = run_plan(&ActionPlan::TextFeature { value_id: 1 }, false);
        assert!(matches!(r1, Err(ExecError::NotImplemented(_))));
        let (_, r2) = run_plan(
            &ActionPlan::BuiltinCode {
                ahk_code: "Foo()".into(),
            },
            false,
        );
        assert!(matches!(r2, Err(ExecError::NotImplemented(_))));
    }

    #[test]
    fn execute_never_panics_on_any_plan() {
        let plans = vec![
            ActionPlan::ActivateOrRun {
                target: "x".into(),
                args: None,
                win_match: WinMatch::default(),
            },
            ActionPlan::SystemAction { value_id: 1 },
            ActionPlan::WindowAction {
                value_id: 1,
                width: None,
                height: None,
            },
            ActionPlan::MouseAction {
                action: MouseAction::LeftClick,
            },
            ActionPlan::RemapKey { target: "a".into() },
            ActionPlan::SendKeys { keys: "a".into() },
            ActionPlan::TextFeature { value_id: 1 },
            ActionPlan::BuiltinCode {
                ahk_code: "x".into(),
            },
            ActionPlan::Keyflux { value_id: 1 },
        ];
        for p in plans {
            let _ = run_plan(&p, false); // 不 panic 即通过
        }
    }
}
