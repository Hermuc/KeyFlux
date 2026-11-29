//! 动作契约与注册表。
//!
//! 对应 `docs/CONTRACTS.md` §3.2（`IAction`）与 §3.4（`ActionRegistry`）。
//!
//! ## 与 AHK 版的语义对应
//!
//! | AHK | Rust |
//! |---|---|
//! | `IAction.Validate()` 返回错误串 | [`Action::validate`] 返回 `Result` |
//! | `ActionRegistry.Register` 重复 Type 先到者胜 | [`ActionRegistry::register`] 返回 `Err`，不覆盖 |
//! | `ActionRegistry.Execute` 统一 try/catch | [`ActionRegistry::execute`] 返回 `Result`，未知动作不 panic |

use std::collections::HashMap;

/// 动作执行上下文（只读数据袋）。对应 CONTRACTS §3.2 的 `ActionContext`。
///
/// 执行期不查表、不改配置 —— 这是快路径红线的一部分（`CONTRACTS.md:18-19`）。
#[derive(Debug, Default, Clone)]
pub struct ActionContext {
    /// 选中文本或文件路径（多文件以 `\n` 分隔）；未获取为 `None`
    pub selected: Option<String>,
    /// `selected` 是否为文件（对应 AHK `CF_HDROP` 判定）
    pub is_file: bool,
    /// 触发时的窗口标题
    pub win_title: Option<String>,
    /// 动作参数（来自 `config.json` 的纯数据）
    pub params: HashMap<String, String>,
    /// 触发来源
    pub source: ActionSource,
}

/// 动作触发来源。对应 AHK `ActionContext.source`。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ActionSource {
    /// 热键触发
    #[default]
    Hotkey,
    /// 缩写命令触发
    Abbr,
    /// 选中动作触发
    Selection,
    /// 插件调用
    Plugin,
}

/// 动作执行错误。
///
/// 契约要求「错误隔离」：单个动作失败**不得**冒泡到分发循环
/// （`CONTRACTS.md:30`：L1 插件 try/catch + 日志 + 总线广播）。
#[derive(Debug, PartialEq, Eq)]
pub enum ActionError {
    /// 前置条件不满足（如目标程序未运行）
    NotApplicable(String),
    /// 平台调用失败（Send 失败、窗口不存在等）
    Platform(String),
    /// 参数非法（配置层错误）
    BadParams(String),
}

impl std::fmt::Display for ActionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotApplicable(m) => write!(f, "not applicable: {m}"),
            Self::Platform(m) => write!(f, "platform error: {m}"),
            Self::BadParams(m) => write!(f, "bad params: {m}"),
        }
    }
}

impl std::error::Error for ActionError {}

/// 执行型动作契约。对应 CONTRACTS §3.2 `IAction`。
///
/// # 🔴 `Preview` 有意不移植（FW-02，2026-11-29 审计）
///
/// AHK 的 `IAction.ahk:34-36` 声明了 `Preview`，但：
///
/// | 事实 | 来源 |
/// |---|---|
/// | 只有默认空实现 | `IAction.ahk:34-36` |
/// | **没有任何动作实现它** | 全仓 grep 无实现方 |
/// | 没有任何调用点 | 设置面板的「模拟测试」走的是别的路径 |
///
/// 也就是说 AHK 侧它就是个**从未被使用过的空壳**。照搬过来会多一个
/// 永远返回「无预览」的 trait 方法，让后来者以为「实现了就能预览」。
///
/// 这里**刻意不声明**它，并把理由写在这里 —— 审计原话是「不要留空缺口
/// 让人误判」。将来真要做动作预览，先确定预览的数据形态（是文本？是
/// 窗口截图？是执行计划？），再加方法，而不是先占一个名字。
pub trait Action: Send + Sync {
    /// 唯一标识，如 `activateOrRun` / `sendKeys` / `plugin:quick_switch:goto`
    fn type_id(&self) -> &str;

    /// 是否允许出现在缩写命令上下文（对应 AHK `CanRunInAbbr`）
    fn can_run_in_abbr(&self) -> bool {
        false
    }

    /// 注册/加载时校验；返回 `Err` 表示拒绝注册。
    fn validate(&self) -> Result<(), String> {
        Ok(())
    }

    /// 执行动作。
    fn execute(&self, ctx: &ActionContext) -> Result<(), ActionError>;
}

/// 动作注册表。对应 CONTRACTS §3.4。
///
/// 语义要点：**先到者胜** —— 重复注册不覆盖，返回 `Err` 交由上层记日志。
#[derive(Default)]
pub struct ActionRegistry {
    actions: HashMap<String, Box<dyn Action>>,
}

impl ActionRegistry {
    /// 创建空注册表。
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册动作。
    ///
    /// # Errors
    ///
    /// - `type_id` 为空
    /// - `type_id` 重复（先到者胜，不覆盖）
    /// - `validate()` 返回错误
    pub fn register(&mut self, action: Box<dyn Action>) -> Result<(), String> {
        let id = action.type_id().to_string();
        if id.is_empty() {
            return Err("empty action type".into());
        }
        if self.actions.contains_key(&id) {
            return Err(format!("duplicate action type: {id}"));
        }
        action.validate()?;
        self.actions.insert(id, action);
        Ok(())
    }

    /// 按类型取动作（只读）。
    pub fn get(&self, id: &str) -> Option<&dyn Action> {
        self.actions.get(id).map(|b| b.as_ref())
    }

    /// 统一执行入口。
    ///
    /// 未知动作返回 `Err` 而非 panic（对应 AHK「未注册动作日志 + 静默」）。
    pub fn execute(&self, id: &str, ctx: &ActionContext) -> Result<(), ActionError> {
        match self.actions.get(id) {
            Some(a) => a.execute(ctx),
            None => Err(ActionError::NotApplicable(format!(
                "unregistered action: {id}"
            ))),
        }
    }

    /// 已注册动作数。
    pub fn len(&self) -> usize {
        self.actions.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.actions.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoopAction {
        id: String,
    }
    impl Action for NoopAction {
        fn type_id(&self) -> &str {
            &self.id
        }
        fn execute(&self, _ctx: &ActionContext) -> Result<(), ActionError> {
            Ok(())
        }
    }

    fn noop(id: &str) -> Box<dyn Action> {
        Box::new(NoopAction { id: id.to_string() })
    }

    #[test]
    fn register_then_execute_succeeds() {
        let mut reg = ActionRegistry::new();
        reg.register(noop("open")).unwrap();
        assert!(reg.execute("open", &ActionContext::default()).is_ok());
    }

    #[test]
    fn duplicate_registration_is_rejected_and_first_wins() {
        let mut reg = ActionRegistry::new();
        reg.register(noop("open")).unwrap();
        assert!(reg.register(noop("open")).is_err());
        assert_eq!(reg.len(), 1);
    }

    #[test]
    fn unknown_action_returns_error_not_panic() {
        let reg = ActionRegistry::new();
        let err = reg
            .execute("missing", &ActionContext::default())
            .unwrap_err();
        assert!(matches!(err, ActionError::NotApplicable(_)));
    }

    #[test]
    fn empty_type_is_rejected() {
        let mut reg = ActionRegistry::new();
        assert!(reg.register(noop("")).is_err());
    }

    #[test]
    fn validate_failure_prevents_registration() {
        struct Bad;
        impl Action for Bad {
            fn type_id(&self) -> &str {
                "bad"
            }
            fn validate(&self) -> Result<(), String> {
                Err("invalid config".into())
            }
            fn execute(&self, _: &ActionContext) -> Result<(), ActionError> {
                Ok(())
            }
        }
        let mut reg = ActionRegistry::new();
        assert!(reg.register(Box::new(Bad)).is_err());
        assert_eq!(reg.len(), 0);
    }
}
