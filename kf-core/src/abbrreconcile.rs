//! 缩写注册表对账（替代 `tools/oracle.ps1` 的核心验证）。
//!
//! # 原来的 oracle 做什么
//!
//! `tools/oracle.ps1` 生成 `KeyFlux.ahk`，用 `AutoHotkey64.exe` 跑它，
//! 导出 AHK 运行时 `CommandResolver` 的注册表，再与 `DumpPlan` 的 `abbr` 段比对。
//!
//! 它验证的是「**AHK 解释 register 行的结果** 与 DumpPlan 投影一致」。
//!
//! # 为什么需要替代品
//!
//! AHK 引擎已退场：`kf-engine` 从 `config.json` 直接构建 `CommandResolver`
//! （`kf-core/src/commandresolver.rs`），**不读任何 `.ahk` 文件**。
//!
//! 于是 oracle 的第 2 步（用 AHK 解释）失去了运行时意义，但它保护的**问题**
//! 仍然真实存在：**引擎注册的缩写集合，与 config 声明的集合是否一致？**
//!
//! 不一致的典型后果：用户在设置面板加了一条缩写，面板显示成功，
//! 但按键时没有反应 —— 因为引擎根本没注册它。
//!
//! # 这里的做法
//!
//! 直接用 `kf-core` 的同一套代码路径构建注册表（`LegacyConfig::command_mode_hotkeys`
//! → `CommandTable::register`），与 `DumpPlan` 的 `abbr.capslock` 比对：
//!
//! * 集合相同（不多不少）；
//! * 条数相同。
//!
//! 不需要 AHK，不需要生成 `.ahk`，因此 `bin\lib\**\*.ahk` 的最后一处依赖
//! 可以从门禁里摘掉。
//!
//! # 与 oracle 的差别（诚实记录）
//!
//! oracle 还能发现「生成器写出的 AHK 语法错误」和「AHK 解释器与 DumpPlan 的
//! 语义差异」。本模块**不能** —— 它不涉及 AHK。
//!
//! 但前者已被 `make parity` 覆盖（12 份逐字节基线，产物不同即红）；
//! 后者在 AHK 退场后不再影响产品。

use std::collections::BTreeSet;

use crate::config::legacy::LegacyConfig;

/// 对账结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbbrReconcile {
    /// 引擎侧注册的命令集合。
    pub engine: BTreeSet<String>,
    /// `DumpPlan` 声明的命令集合。
    pub declared: BTreeSet<String>,
}

impl AbbrReconcile {
    /// 只在引擎侧存在（config 没声明，却注册了）。
    pub fn only_in_engine(&self) -> Vec<&String> {
        self.engine.difference(&self.declared).collect()
    }

    /// 只在 config 侧存在（声明了，却没注册 —— 用户按键会没反应）。
    pub fn only_in_declared(&self) -> Vec<&String> {
        self.declared.difference(&self.engine).collect()
    }

    /// 是否一致。
    pub fn is_consistent(&self) -> bool {
        self.engine == self.declared
    }
}

/// 从 `config.json` 原文构建引擎侧的缩写命令集合。
///
/// 走的是**与引擎完全相同的代码路径**（`command_mode_hotkeys` +
/// `CommandTable::register`），所以它报的就是引擎实际注册的。
///
/// 🔴 不在这里另写一份「读 config 取 hotkeys」的逻辑：那会引入第二份真相，
///    对账就失去意义（两边都用同一份错误逻辑时永远绿）。
pub fn engine_commands(config_json: &str) -> Result<BTreeSet<String>, String> {
    use crate::commandresolver::{CommandStep, ConditionType, StepAction};

    let cfg = LegacyConfig::from_json(config_json).map_err(|e| format!("解析 config 失败: {e}"))?;
    let mut table = crate::commandresolver::CommandTable::new();
    let mut set = BTreeSet::new();

    for (cmd, _actions) in cfg.command_mode_hotkeys() {
        let step = CommandStep {
            action: StepAction::Custom(cmd.clone()),
            win_title: String::new(),
            condition: ConditionType::None,
        };
        // `register` 返回 false 表示重复（同 scope 同命令），那不算新条目。
        if table.register("capslock", &cmd, vec![step]) {
            set.insert(cmd);
        }
    }
    Ok(set)
}

/// 从 `DumpPlan` 的 `abbr.capslock` 段取命令集合。
///
/// `plan_json` 是 `settings.exe DumpPlan` 的产物。
pub fn declared_commands(plan_json: &str) -> Result<BTreeSet<String>, String> {
    let v: serde_json::Value =
        serde_json::from_str(plan_json).map_err(|e| format!("解析 plan 失败: {e}"))?;
    let arr = v
        .get("abbr")
        .and_then(|a| a.get("capslock"))
        .and_then(|c| c.as_array())
        .ok_or_else(|| "plan 里没有 abbr.capslock 数组".to_string())?;

    let mut set = BTreeSet::new();
    for entry in arr {
        if let Some(abbr) = entry.get("abbr").and_then(|a| a.as_str()) {
            set.insert(abbr.to_string());
        }
    }
    Ok(set)
}

/// 对账并返回结果。
pub fn reconcile(config_json: &str, plan_json: &str) -> Result<AbbrReconcile, String> {
    Ok(AbbrReconcile {
        engine: engine_commands(config_json)?,
        declared: declared_commands(plan_json)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal_config(abbrs: &[&str]) -> String {
        // 最小 Command 模式配置：一条 keymap，hotkeys 用给定缩写。
        let hotkeys = abbrs
            .iter()
            .map(|a| format!(r#""{a}": [{{"actionTypeID": 6, "valueID": 0}}]"#))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            r#"{{"keymaps": [{{"id": 1, "name": "Command", "enable": true, "hotkeys": {{{hotkeys}}}}}]}}"#
        )
    }

    fn plan_with(abbrs: &[&str]) -> String {
        let items = abbrs
            .iter()
            .map(|a| format!(r#"{{"abbr": "{a}", "actions": [{{}}]}}"#))
            .collect::<Vec<_>>()
            .join(", ");
        format!(r#"{{"abbr": {{"capslock": [{items}]}}}}"#)
    }

    /// 两边一致时通过。
    #[test]
    fn consistent_when_sets_match() {
        let cfg = minimal_config(&["cw", "dq"]);
        let plan = plan_with(&["cw", "dq"]);
        let r = reconcile(&cfg, &plan).expect("应能对账");
        assert!(r.is_consistent(), "两边集合相同应判定一致");
        assert!(r.only_in_engine().is_empty());
        assert!(r.only_in_declared().is_empty());
    }

    /// 🔴 config 声明了但引擎没注册 —— 用户按键会没反应。
    ///
    /// 这是本对账存在的**主要理由**：设置面板显示成功、实际不生效。
    #[test]
    fn detects_declared_but_not_registered() {
        let cfg = minimal_config(&["cw"]);
        let plan = plan_with(&["cw", "dq"]);
        let r = reconcile(&cfg, &plan).expect("应能对账");
        assert!(!r.is_consistent());
        let missing = r.only_in_declared();
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0], "dq", "dq 被声明却没注册，必须报出来");
    }

    /// 引擎注册了但 config 没声明 —— 幽灵条目。
    #[test]
    fn detects_registered_but_not_declared() {
        let cfg = minimal_config(&["cw", "ghost"]);
        let plan = plan_with(&["cw"]);
        let r = reconcile(&cfg, &plan).expect("应能对账");
        assert!(!r.is_consistent());
        let extra = r.only_in_engine();
        assert_eq!(extra.len(), 1);
        assert_eq!(extra[0], "ghost");
    }

    /// plan 缺 `abbr.capslock` 时报错，而不是当成「0 条」静默通过。
    ///
    /// 🔴 静默当成空集会制造**假绿**：引擎有 42 条、plan 缺字段，
    ///    若按空集比对会报「42 条只在引擎侧」，或者反过来被当成一致。
    #[test]
    fn missing_capslock_array_is_an_error() {
        let err = declared_commands(r#"{"abbr": {}}"#).unwrap_err();
        assert!(err.contains("abbr.capslock"), "应指出缺哪个字段: {err}");
    }

    /// factory 语料上的对账闭环：engine_commands → DumpPlan 形状 → declared/reconcile。
    ///
    /// 守护两件事：语料的 Command 模式能构建出固定条目的引擎集合（30 条），
    /// 且 `declared_commands` / `reconcile` 的解析路径与引擎集合一致。
    /// 真实 `settings.exe DumpPlan` 的比对由 `make deploy` 的 DumpPlan +
    /// ABBR RECONCILE 步骤完成（需要部署产物，不宜放进单测）。
    #[test]
    fn factory_corpus_engine_commands_reconcile_round_trip() {
        let cfg = include_str!("../../tools/parity/corpus/factory/config.json");
        let set = engine_commands(cfg).expect("factory 语料应可解析");
        assert_eq!(set.len(), 30, "factory 语料的 Command 模式有 30 条命令");
        let items = set
            .iter()
            .map(|a| format!(r#"{{"abbr": "{a}"}}"#))
            .collect::<Vec<_>>()
            .join(", ");
        let plan = format!(r#"{{"abbr": {{"capslock": [{items}]}}}}"#);
        let r = reconcile(cfg, &plan).expect("应能对账");
        assert!(r.is_consistent(), "engine 与 declared 应一致");
        assert_eq!(r.engine, set);
        assert_eq!(r.declared, set);
    }

    /// 空配置 + 空 plan 视为一致（都 0 条）。
    #[test]
    fn empty_on_both_sides_is_consistent() {
        let cfg = minimal_config(&[]);
        let plan = plan_with(&[]);
        let r = reconcile(&cfg, &plan).expect("应能对账");
        assert!(r.is_consistent());
    }
}
