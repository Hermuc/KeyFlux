//! 用**真实生产配置**的缩写表跑完整链路。
//!
//! ⚠️ 容错层默认**关闭**（`FuzzyOptions::enabled`，对齐 AHK 部署版未
//! `#Include FuzzyStrategy.ahk`）。验容错层的用例会显式打开它。
//!
//! # 为什么必须有这个文件
//!
//! 三个模块各自的单元测试都通过了，但那只证明「各自内部逻辑对」。
//! 跨模块的接线错误 —— 比如建议层拿到的注册表格式不对、容错层的前缀守卫
//! 看不到解析层的注册表 —— 在各测各的时候**完全看不出来**。
//!
//! 这里用 `D:\PortableApps\KeyFlux-compiled\bin\KeyFlux.ahk` 里
//! 实际生成的 43 条 `CommandResolver.Register` 行作为数据源。
//!
//! # 实测得到的结构特征（写死为断言，改动会被发现）
//!
//! - 43 条命令，全部在 `capslock` 域
//! - 全部单步骤、无窗口守卫
//! - **任意两条命令之间没有前缀关系**（所以建议层在前缀命中时不会误伤）

use kf_core::abbrchain::{decide, match_suffix, AbbrOutcome};
use kf_core::abbrsuggest::{RegisteredCommand, SuggestOptions};
use kf_core::commandresolver::{CommandStep, CommandTable, ConditionType, StepAction};
use kf_core::fuzzy::FuzzyOptions;

/// 生产配置里实际注册的 43 条 capslock 缩写。
const PROD_COMMANDS: &[&str] = &[
    "cw", "dl", "dm", "edge", "et", "ex", "fc", "fe", "gd", "hm", "jsq", "jy", "ka", "kg", "kp",
    "kzm", "ls", "ly", "mb", "me", "mm", "nv", "os", "pd", "pp", "qd", "qq", "rb", "rd", "re",
    "rm", "sd", "se", "sl", "st", "tb", "tg", "tm", "tu", "we", "wt", "wx", "xhh",
];

fn build() -> (CommandTable, Vec<RegisteredCommand>) {
    let mut table = CommandTable::new();
    let mut reg = Vec::new();
    for c in PROD_COMMANDS {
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
fn real_config_has_43_commands() {
    // 数量变了说明生成器或配置变了，值得看一眼
    assert_eq!(PROD_COMMANDS.len(), 43);
    let (t, _) = build();
    assert_eq!(t.len(), 43);
}

#[test]
fn every_real_command_hits_the_exact_layer() {
    // 43 条命令逐个输入，全部必须走精确层（不是建议层、不是容错层）
    let (t, reg) = build();
    for cmd in PROD_COMMANDS {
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
fn no_real_command_is_a_prefix_of_another() {
    // 实测结论：43 条里没有前缀关系。这条断言把该事实固定下来 ——
    // 若将来配置里出现 "c" 与 "cw"，建议层与精确层的交互会变复杂，
    // 这个测试会失败提醒重新审视。
    for a in PROD_COMMANDS {
        for b in PROD_COMMANDS {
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
fn typing_a_prefix_of_a_real_command_goes_to_suggest_layer() {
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
        "生产配置没有 semicolon 域命令"
    );
}
