//! 动作计划的模板展开：把 `ActionPlan` 里的 `{selected}` 等占位符换成真实值。
//!
//! # 为什么单独一个模块
//!
//! `ActionPlan::from_legacy` 做的是「配置 → 意图」，那时**还没有选中内容**
//! （选中内容是运行时才拿到的）。所以展开必须分两步：
//!
//! ```text
//! 配置 ──from_legacy──> ActionPlan（含未展开的 {selected}）
//!                           │
//!                   用户按快捷键，取选中内容
//!                           │
//!                           v
//!                       expand()  ← 本模块
//!                           │
//!                           v
//!                    可执行的 ActionPlan
//! ```
//!
//! 这样做的额外好处：`from_legacy` 保持纯函数，不依赖运行时状态。
//!
//! # 哪些字段需要展开
//!
//! | 变体 | 字段 | 理由 |
//! |---|---|---|
//! | `ActivateOrRun` | `target`, `args` | `code.exe {selected}` |
//! | `SendKeys` | `keys` | `{text}{selected}` |
//! | `RemapKey` | `target` | 极少用，但语法上允许 |
//!
//! 其余变体（`SystemAction`/`WindowAction`/`MouseAction`/`TextFeature`/
//! `BuiltinCode`/`Keyflux`）的参数是**枚举或固定值**，不含模板。
//!
//! # 与 AHK 的差异
//!
//! AHK 的 `SelectionContext.Normalize()`（`:43-45`）做纯字符串替换，
//! 未定义变量替换成空串。这里**返回错误** —— 见 `execctx` 模块文档的理由。

use crate::actionplan::ActionPlan;
use crate::execctx::{ExecContext, ExpandError};

/// 展开失败。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpandPlanError {
    /// 模板里有未定义的变量。
    Expand(ExpandError),
}

impl std::fmt::Display for ExpandPlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Expand(e) => write!(f, "{e:?}"),
        }
    }
}

impl std::error::Error for ExpandPlanError {}

/// 展开 `plan` 里的所有占位符。
///
/// # 参数
///
/// - `plan`：`from_legacy` 的产物，可能含 `{selected}` 等
/// - `ctx`：运行时变量表（至少要有 `selected`）
///
/// # 错误
///
/// 模板引用了未定义变量时返回 `Err`，**不静默替换成空串**。
/// 理由见 `execctx` 模块文档：静默替换会让用户看到「动作执行了但结果不对」，
/// 且无从排查。
///
/// # 为什么 `quote_if_space` 在这里而不是 `execctx`
///
/// 加引号是**命令行语义**（路径含空格要包起来），不是变量替换语义。
/// `SendKeys` 的按键序列不能加引号（`{text}C:\Program Files` 加引号会发出
/// 真的引号字符），所以只有 `ActivateOrRun` 的 `target`/`args` 走这条路径。
pub fn expand_plan(plan: &ActionPlan, ctx: &ExecContext) -> Result<ActionPlan, ExpandPlanError> {
    use ExpandPlanError::Expand;

    match plan {
        ActionPlan::ActivateOrRun {
            target,
            args,
            win_match,
        } => {
            // 🔴 target 展开后加引号：`code.exe {selected}` 选中带空格路径时，
            //    不加引号会被拆成两个参数（`Handlers.ahk:92-98` 的 QuoteIfSpace）。
            let t = crate::execctx::quote_if_space(&ctx.expand(target).map_err(Expand)?);
            let a = match args {
                Some(s) => Some(ctx.expand(s).map_err(Expand)?),
                None => None,
            };
            Ok(ActionPlan::ActivateOrRun {
                target: t,
                args: a,
                win_match: win_match.clone(),
            })
        }
        ActionPlan::SendKeys { keys } => {
            // 🔴 按键序列**不加引号** —— 引号会被当成要发送的字符
            Ok(ActionPlan::SendKeys {
                keys: ctx.expand(keys).map_err(Expand)?,
            })
        }
        ActionPlan::RemapKey { target } => Ok(ActionPlan::RemapKey {
            target: ctx.expand(target).map_err(Expand)?,
        }),
        // 其余变体不含模板，原样返回
        other => Ok(other.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::migrate::WinMatch;
    use crate::execctx::Value;

    fn ctx() -> ExecContext {
        let mut c = ExecContext::new();
        c.set_text("selected", "hello world");
        c
    }

    fn activate(target: &str, args: Option<&str>) -> ActionPlan {
        ActionPlan::ActivateOrRun {
            target: target.to_string(),
            args: args.map(|s| s.to_string()),
            win_match: WinMatch::default(),
        }
    }

    #[test]
    fn expands_target_and_quotes_when_spaces() {
        let p = activate("{selected}", None);
        let out = expand_plan(&p, &ctx()).unwrap();
        match out {
            ActionPlan::ActivateOrRun { target, .. } => {
                // 含空格 → 加引号
                assert_eq!(target, "\"hello world\"");
            }
            _ => panic!("变体变了"),
        }
    }

    #[test]
    fn expands_target_without_quotes_when_no_spaces() {
        let mut c = ExecContext::new();
        c.set_text("selected", "C:\\a.txt");
        let out = expand_plan(&activate("{selected}", None), &c).unwrap();
        match out {
            ActionPlan::ActivateOrRun { target, .. } => assert_eq!(target, "C:\\a.txt"),
            _ => panic!(),
        }
    }

    #[test]
    fn expands_args() {
        let out = expand_plan(&activate("code.exe", Some("-g {selected}")), &ctx()).unwrap();
        match out {
            ActionPlan::ActivateOrRun { args, .. } => {
                assert_eq!(args.as_deref(), Some("-g hello world"));
            }
            _ => panic!(),
        }
    }

    #[test]
    fn send_keys_are_not_quoted() {
        // 🔴 按键序列加引号会发出真的引号字符
        let p = ActionPlan::SendKeys {
            keys: "{text}{selected}".into(),
        };
        let out = expand_plan(&p, &ctx()).unwrap();
        match out {
            ActionPlan::SendKeys { keys } => assert_eq!(keys, "{text}hello world"),
            _ => panic!(),
        }
    }

    #[test]
    fn remap_key_expands() {
        let p = ActionPlan::RemapKey {
            target: "{selected}".into(),
        };
        let out = expand_plan(&p, &ctx()).unwrap();
        match out {
            ActionPlan::RemapKey { target } => assert_eq!(target, "hello world"),
            _ => panic!(),
        }
    }

    #[test]
    fn unknown_variable_is_an_error() {
        let p = ActionPlan::SendKeys {
            keys: "{nope}".into(),
        };
        assert!(matches!(
            expand_plan(&p, &ctx()),
            Err(ExpandPlanError::Expand(ExpandError::UnknownVariable(_)))
        ));
    }

    #[test]
    fn plans_without_templates_pass_through() {
        // SystemAction / WindowAction / MouseAction 等不含模板，原样返回
        let p = ActionPlan::SystemAction {
            action: crate::sysaction::SystemAction::LockScreen,
        };
        assert_eq!(expand_plan(&p, &ctx()).unwrap(), p);
    }

    #[test]
    fn files_render_into_target() {
        let mut c = ExecContext::new();
        c.set(
            "selected",
            Value::Files(vec!["a.txt".into(), "b.txt".into()]),
        );
        let out = expand_plan(&activate("{selected}", None), &c).unwrap();
        match out {
            ActionPlan::ActivateOrRun { target, .. } => {
                // 多文件换行拼接，含空格？没有 → 不加引号
                assert_eq!(target, "a.txt\nb.txt");
            }
            _ => panic!(),
        }
    }
}
