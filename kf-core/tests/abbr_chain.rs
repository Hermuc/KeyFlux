//! 缩写三层链路回归（固定命令集夹具）。
//!
//! 用一组 43 条命令的**静态夹具**（旧 AHK 部署版生成的 `CommandResolver.Register`
//! 快照）覆盖 abbrchain / abbrsuggest / commandresolver 的三层交互：
//! 精确层 / 建议层 / 容错层。
//!
//! # 这不是「真实配置」测试
//!
//! 实时配置与引擎注册表的一致性由 `kf-core::abbrreconcile` +
//! `make deploy` 的 ABBR RECONCILE 守护；本文件只保证三层交互在固定
//! 命令集上不回归，因此不读任何配置文件。
//!
//! # 夹具的结构特征（写死为断言，改动会被发现）
//!
//! - 43 条命令，全部在 `capslock` 域
//! - 全部单步骤、无窗口守卫
//! - **任意两条命令之间没有前缀关系**（所以建议层在前缀命中时不会误伤）

use kf_core::abbrchain::{decide, match_suffix, AbbrOutcome};
use kf_core::abbrsuggest::{RegisteredCommand, SuggestOptions};
use kf_core::commandresolver::{CommandStep, CommandTable, ConditionType, StepAction};
use kf_core::fuzzy::FuzzyOptions;

/// 旧部署版实际注册的 43 条 capslock 缩写（静态快照夹具）。
const FIXTURE_COMMANDS: &[&str] = &[
    "cw", "dl", "dm", "edge", "et", "ex", "fc", "fe", "gd", "hm", "jsq", "jy", "ka", "kg", "kp",
    "kzm", "ls", "ly", "mb", "me", "mm", "nv", "os", "pd", "pp", "qd", "qq", "rb", "rd", "re",
    "rm", "sd", "se", "sl", "st", "tb", "tg", "tm", "tu", "we", "wt", "wx", "xhh",
];

fn build() -> (CommandTable, Vec<RegisteredCommand>) {
    let mut table = CommandTable::new();
    let mut reg = Vec::new();
    for c in FIXTURE_COMMANDS {
        table.register(
            "capslock",
            c,
            vec![CommandStep {
                action: StepAction::SendKeys(format!("<{c}>")),
                win_title: String::new(),
                condition: ConditionType::None,
            }],
        );
        reg.push(RegisteredCommand {
            scope: "capslock".into(),
            command: (*c).into(),
            note: String::new(),
        });
    }
    (table, reg)
}

#[test]
fn fixture_has_43_commands() {
    // 数量变了说明夹具本身被改了，值得看一眼
    assert_eq!(FIXTURE_COMMANDS.len(), 43);
    let (t, _) = build();
    assert_eq!(t.len(), 43);
}

#[test]
fn every_fixture_command_hits_the_exact_layer() {
    // 43 条命令逐个输入，全部必须走精确层（不是建议层、不是容错层）
    let (t, reg) = build();
    for cmd in FIXTURE_COMMANDS {
        match decide(
            &t,
            &reg,
            "capslock",
            cmd,
            SuggestOptions::default(),
            FuzzyOptions::default(),
        ) {
            AbbrOutcome::Exact { command, .. } => {
                assert_eq!(&command, cmd, "命令 {cmd} 应精确命中自身");
            }
            other => panic!("命令 {cmd} 应走精确层，实际 {other:?}"),
        }
    }
}

#[test]
fn fixture_commands_have_no_prefix_relation() {
    // 43 条里没有前缀关系。这条断言把夹具性质固定下来 ——
    // 若将来夹具里出现 "c" 与 "cw"，建议层与精确层的交互会变复杂，
    // 这个测试会失败提醒重新审视。
    for a in FIXTURE_COMMANDS {
        for b in FIXTURE_COMMANDS {
            if a != b {
                assert!(
                    !b.starts_with(a),
                    "{a} 是 {b} 的前缀，前缀关系会改变三层交互行为"
                );
            }
        }
    }
}

#[test]
fn typing_a_prefix_of_a_fixture_command_goes_to_suggest_layer() {
    // 打 "kz" 是 "kzm" 的前缀但自身不是命令 → 建议层接管（不执行）
    let (t, reg) = build();
    match decide(
        &t,
        &reg,
        "capslock",
        "kz",
        SuggestOptions::default(),
        FuzzyOptions::default(),
    ) {
        AbbrOutcome::Suggest { candidates } => {
            assert!(
                candidates.iter().any(|c| c.command == "kzm"),
                "建议层应列出 kzm，实际 {:?}",
                candidates.iter().map(|c| &c.command).collect::<Vec<_>>()
            );
        }
        other => panic!("kz 应走建议层，实际 {other:?}"),
    }
}

#[test]
fn suffix_matching_works_with_leading_garbage() {
    // 缓冲区带额外前缀时（用户先打了别的字），后缀仍应命中
    let (t, _) = build();
    assert_eq!(match_suffix(&t, "capslock", "xyzcw"), Some("cw".into()));
    assert_eq!(match_suffix(&t, "capslock", "qwerty"), None);
}

#[test]
fn misspelled_command_is_offered_not_executed_when_ambiguous() {
    // "sd" 打错成 "sf"：距离 1。检查是否只有 sd 在阈值内。
    let (t, reg) = build();
    let flat: Vec<(&str, &str)> = reg
        .iter()
        .map(|c| (c.scope.as_str(), c.command.as_str()))
        .collect();
    // 🔴 显式启用容错层：默认是**关**的（对齐 AHK 部署版未挂接 FuzzyStrategy）。
    //    本测试验的是「容错层开启时」的行为，所以显式打开。
    let fuzzy_on = FuzzyOptions {
        enabled: true,
        ..FuzzyOptions::default()
    };
    let cands = kf_core::fuzzy::candidates(&flat, "capslock", "sf", fuzzy_on, false);
    // 无论几个候选，decide 的行为必须与之匹配
    match decide(
        &t,
        &reg,
        "capslock",
        "sf",
        SuggestOptions::default(),
        fuzzy_on,
    ) {
        AbbrOutcome::FuzzyExecute { command, .. } => {
            assert_eq!(cands.len(), 1, "唯一候选才可执行");
            assert_eq!(command, cands[0]);
        }
        AbbrOutcome::FuzzyHint { candidates } => {
            assert!(candidates.len() > 1, "多候选只提示");
        }
        other => panic!("sf 应被容错层处理，实际 {other:?}"),
    }
}

#[test]
fn unknown_scope_yields_nothing() {
    let (t, reg) = build();
    assert_eq!(
        decide(
            &t,
            &reg,
            "semicolon",
            "cw",
            SuggestOptions::default(),
            FuzzyOptions::default(),
        ),
        AbbrOutcome::Nothing,
        "夹具没有 semicolon 域命令"
    );
}
