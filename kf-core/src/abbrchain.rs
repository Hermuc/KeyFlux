//! 缩写输入的完整判定链路（对应 `CommandResolver.ahk:174-` 的 `FuzzySuffixFire`）。
//!
//! # 三层按固定顺序询问，前一层命中就不问下一层
//!
//! ```text
//! 输入变化
//!   ↓
//! ① 精确层：后缀从长到短查表
//!      命中 → 执行（本模块返回 Exact）
//!   ↓ 未命中
//! ② 建议层：前缀/包含候选
//!      有候选 → 只显示，本次结束（本模块返回 Suggest）
//!   ↓ 零候选
//! ③ 容错层：编辑距离 + 前缀守卫
//!      唯一候选 → 静默执行；多候选 → 只提示
//! ```
//!
//! # 为什么精确层是「后缀」而不是「全串」
//!
//! 全串命中由 `InputHook MatchList` 在更早的位置处理掉了。走到这里时，
//! 缓冲区**必然带有额外前缀**（用户先打了几个字才发现是缩写，或者命令框
//! 里还留着上次的内容）。所以要从长到短截后缀，找最长的那个已注册命令。
//!
//! `CommandResolver.ahk:179-181`：
//!
//! ```ahk
//! Loop len {
//!   suffix := SubStr(input, A_Index)   ; A_Index=1 时是全长，逐次缩短
//!   if (CommandResolver.Table.Has(scope ":" suffix)) { ... }
//! }
//! ```
//!
//! 注意 `A_Index` 从 1 开始意味着**第一次试的是完整输入**，然后才逐步变短。
//! 这保证了「最长匹配优先」—— 如果 `abc` 和 `bc` 都注册了，输入 `abc` 命中
//! `abc` 而不是 `bc`。
//!
//! # 为什么建议层命中后不再问容错层
//!
//! `CommandResolver.ahk:215-224`：建议层说「我接了」就直接返回。
//! 两个显示通道（候选列表 / 容错提示）同时出现会互相打架。

use crate::abbrsuggest::{self, RegisteredCommand, SuggestOptions};
use crate::commandresolver::CommandTable;
use crate::fuzzy::{self, FuzzyDecision, FuzzyOptions};

/// 一次输入判定的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AbbrOutcome {
    /// 精确层命中：应执行这个命令
    Exact { scope: String, command: String },
    /// 建议层接管：显示候选，不执行
    Suggest {
        candidates: Vec<abbrsuggest::Candidate>,
    },
    /// 容错层唯一候选：静默执行
    FuzzyExecute { scope: String, command: String },
    /// 容错层多候选：只提示
    FuzzyHint { candidates: Vec<String> },
    /// 三层都没有结果
    Nothing,
}

/// 精确层：从长到短截后缀，返回最长的已注册命令。
///
/// 对应 `CommandResolver.ahk:180-214`。
///
/// 🔴 **必须从最长开始试**。`abc` 与 `bc` 都注册时，输入 `abc` 应命中 `abc`。
/// 从短到长会让 `bc` 抢先，行为完全相反。
///
/// 返回 owned String 而不是 &str：后缀是循环里的局部值，
/// 而 CommandTable 只暴露 steps 不暴露键，借不到。
pub fn match_suffix(table: &CommandTable, scope: &str, input: &str) -> Option<String> {
    let chars: Vec<char> = input.chars().collect();
    if chars.is_empty() {
        return None;
    }
    for start in 0..chars.len() {
        let suffix: String = chars[start..].iter().collect();
        if table.get(scope, &suffix).is_some() {
            return Some(suffix);
        }
    }
    None
}

/// 判定一次输入变化该做什么。
///
/// 这是三层链路的完整实现，顺序**不可调换**。
///
/// `registry` 是扁平的 `(scope, command)` 列表，供建议层与容错层扫描；
/// `table` 是精确层用的完整表（带步骤）。
pub fn decide(
    table: &CommandTable,
    registry: &[RegisteredCommand],
    scope: &str,
    input: &str,
    suggest_opts: SuggestOptions,
    fuzzy_opts: FuzzyOptions,
) -> AbbrOutcome {
    // 空输入直接返回。
    //
    // 注：这一条是**冗余防御** —— 三层各自都有空输入守卫
    // （match_suffix 的 chars.is_empty、suggest 的 input.is_empty、
    // fuzzy::decide 的 min_input_len），去掉它结果不变（变异测试确认）。
    // 保留是因为：省掉三次调用；显式表达意图；将来某层去掉自己的守卫时仍能兜住。
    if input.is_empty() {
        return AbbrOutcome::Nothing;
    }

    // ① 精确层：后缀从长到短
    if let Some(cmd) = match_suffix(table, scope, input) {
        return AbbrOutcome::Exact {
            scope: scope.to_string(),
            command: cmd,
        };
    }

    // ② 建议层：有候选就接管，不再进容错层
    let cands = abbrsuggest::suggest(registry, scope, input, suggest_opts);
    if !cands.is_empty() {
        return AbbrOutcome::Suggest { candidates: cands };
    }

    // ③ 容错层
    let flat: Vec<(&str, &str)> = registry
        .iter()
        .map(|c| (c.scope.as_str(), c.command.as_str()))
        .collect();
    match fuzzy::decide(&flat, scope, input, fuzzy_opts) {
        FuzzyDecision::Silent => AbbrOutcome::Nothing,
        FuzzyDecision::Execute(cmd) => AbbrOutcome::FuzzyExecute {
            scope: scope.to_string(),
            command: cmd,
        },
        FuzzyDecision::HintOnly(v) => AbbrOutcome::FuzzyHint { candidates: v },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commandresolver::{CommandStep, ConditionType, StepAction};

    fn step() -> CommandStep {
        CommandStep {
            action: StepAction::SendKeys("x".into()),
            win_title: String::new(),
            condition: ConditionType::None,
        }
    }

    fn reg(cmds: &[&str]) -> Vec<RegisteredCommand> {
        cmds.iter()
            .map(|c| RegisteredCommand {
                scope: "capslock".into(),
                command: (*c).into(),
                note: String::new(),
            })
            .collect()
    }

    fn table(cmds: &[&str]) -> CommandTable {
        let mut t = CommandTable::new();
        for c in cmds {
            t.register("capslock", c, vec![step()]);
        }
        t
    }

    #[test]
    fn longest_suffix_wins() {
        // abc 与 bc 都注册，输入 abc 必须命中 abc
        let t = table(&["abc", "bc"]);
        assert_eq!(match_suffix(&t, "capslock", "abc"), Some("abc".into()));
    }

    #[test]
    fn suffix_matches_with_extra_prefix() {
        // 缓冲区带额外前缀时，后缀仍应命中
        let t = table(&["cw"]);
        assert_eq!(match_suffix(&t, "capslock", "xxcw"), Some("cw".into()));
    }

    #[test]
    fn full_input_matches_first() {
        let t = table(&["cw"]);
        assert_eq!(match_suffix(&t, "capslock", "cw"), Some("cw".into()));
    }

    #[test]
    fn single_char_command_matches() {
        let t = table(&["c"]);
        assert_eq!(match_suffix(&t, "capslock", "c"), Some("c".into()));
    }

    #[test]
    fn no_match_returns_none() {
        let t = table(&["cw"]);
        assert_eq!(match_suffix(&t, "capslock", "zz"), None);
    }

    #[test]
    fn exact_layer_beats_suggest_layer() {
        // "cw" 既在表里又能作为建议候选的前缀 —— 精确层必须先赢
        let t = table(&["cw", "cwx"]);
        let r = reg(&["cw", "cwx"]);
        match decide(
            &t,
            &r,
            "capslock",
            "cw",
            SuggestOptions::default(),
            FuzzyOptions::default(),
        ) {
            AbbrOutcome::Exact { command, .. } => assert_eq!(command, "cw"),
            other => panic!("精确层应优先，实际 {other:?}"),
        }
    }

    #[test]
    fn suggest_layer_beats_fuzzy_layer() {
        // "c" 不是任何命令（无精确命中），但 "cw"/"cwx" 以 c 为前缀 → 建议层接管
        let t = table(&["cw", "cwx"]);
        let r = reg(&["cw", "cwx"]);
        match decide(
            &t,
            &r,
            "capslock",
            "c",
            SuggestOptions::default(),
            FuzzyOptions::default(),
        ) {
            AbbrOutcome::Suggest { candidates } => {
                assert!(!candidates.is_empty(), "建议层应有候选");
            }
            other => panic!("建议层应接管，实际 {other:?}"),
        }
    }

    #[test]
    fn fuzzy_layer_runs_only_when_suggest_is_empty() {
        // "cx" 不是任何命令；"cw" 不以 cx 为前缀，也不包含 cx → 建议层零候选
        // 容错层：cx vs cw 距离 1 → 唯一候选 → 执行
        let t = table(&["cw"]);
        let r = reg(&["cw"]);
        match decide(
            &t,
            &r,
            "capslock",
            "cx",
            SuggestOptions::default(),
            // 🔴 显式开启：本测试验的是「建议层空时容错层会执行」，
            //    而默认配置已关闭容错层（对齐 AHK 部署形态）。
            FuzzyOptions {
                enabled: true,
                ..FuzzyOptions::default()
            },
        ) {
            AbbrOutcome::FuzzyExecute { command, .. } => assert_eq!(command, "cw"),
            other => panic!("容错层应执行，实际 {other:?}"),
        }
    }

    #[test]
    fn nothing_when_all_three_layers_miss() {
        let t = table(&["cw"]);
        let r = reg(&["cw"]);
        assert_eq!(
            decide(
                &t,
                &r,
                "capslock",
                "zzzz",
                SuggestOptions::default(),
                FuzzyOptions::default(),
            ),
            AbbrOutcome::Nothing
        );
    }

    #[test]
    fn empty_input_is_nothing() {
        let t = table(&["cw"]);
        assert_eq!(
            decide(
                &t,
                &[],
                "capslock",
                "",
                SuggestOptions::default(),
                FuzzyOptions::default(),
            ),
            AbbrOutcome::Nothing
        );
    }
}
