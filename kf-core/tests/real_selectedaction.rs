//! SelectedAction 的解析与分发：稳定夹具（行为契约）+ 生产配置结构 smoke。
//!
//! # 两类测试
//!
//! 1. **内联夹具**（[`FIXTURE_SELECTED_ACTION`]）：固化一组与出厂/生产同形的
//!    5 条 mapping（url / path / magnet / bilibili / plain→插件翻译），
//!    精确断言解析顺序与 `decide` 行为。数据在仓库内，CI 可跑、不依赖用户状态。
//! 2. **生产配置结构 smoke**：读 `KF_TEST_CONFIG`（缺省 = 本机部署树配置），
//!    只验证「能解析、规则非空、decide 不 panic」这类**结构**不变量；
//!    不写死条数、行为名、缩写备注或热键值 —— 那些是用户状态，不是契约。
//!    读不到配置时 `eprintln!` 跳过（CI 无部署树）。
//!
//! 历史教训：此前把生产配置里的 5 条 mapping / `sd` 备注 / 热键值写死为断言，
//! 用户每改一次配置本机测试就红。内容断言已移到夹具测试。

#![cfg(windows)]

use kf_core::selectedaction::{decide, expand_rules, parse_mappings, Decision};
use kf_core::selection::SelectionKind;

/// 与生产同形的 5 条 mapping 夹具（顺序 = 匹配优先级）。
const FIXTURE_SELECTED_ACTION: &str = r#"{
  "hotkey": "RShift",
  "enable": true,
  "mappings": [
    {"matchType": "textType", "matchValue": "url", "entries": [{"behavior": "open_url"}]},
    {"matchType": "textType", "matchValue": "path", "entries": [{"behavior": "open_path"}]},
    {"matchType": "textType", "matchValue": "magnet", "entries": [{"behavior": "magnet_download"}]},
    {"matchType": "textType", "matchValue": "bilibili",
     "entries": [{"behavior": "open_bilibili", "actionValue": "https://www.bilibili.com/video/%selected%"}]},
    {"matchType": "textType", "matchValue": "plain",
     "entries": [{"behavior": "plugin:translate:translate"}]}
  ]
}"#;

/// 生产配置路径（与 `kf-engine` 的默认一致）；可用 `KF_TEST_CONFIG` 覆盖。
const PROD_CONFIG: &str = r"D:\PortableApps\KeyFlux-compiled\data\config.json";

fn load_prod_selected_action() -> Option<serde_json::Value> {
    let path = std::env::var("KF_TEST_CONFIG").unwrap_or_else(|_| PROD_CONFIG.to_string());
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("跳过：读不到 {path}（{e}）");
            return None;
        }
    };
    let root: serde_json::Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("跳过：配置不是合法 JSON（{e}）");
            return None;
        }
    };
    root.get("selectedAction").cloned()
}

fn fixture() -> serde_json::Value {
    serde_json::from_str(FIXTURE_SELECTED_ACTION).expect("夹具必须是合法 JSON")
}

#[test]
fn fixture_rules_preserve_priority_and_behaviors() {
    let mappings = parse_mappings(&fixture());
    assert_eq!(mappings.len(), 5, "夹具含 5 条 mapping");
    let rules = expand_rules(&mappings);
    assert_eq!(rules.len(), 5, "每组 1 条 entry ⇒ 5 条规则");
    let behaviors: Vec<&str> = rules.iter().map(|r| r.action.as_str()).collect();
    assert_eq!(
        behaviors,
        vec![
            "open_url",
            "open_path",
            "magnet_download",
            "open_bilibili",
            "plugin:translate:translate"
        ],
        "顺序 = 配置顺序 = 匹配优先级；翻译兜底是插件动作 id"
    );
}

#[test]
fn fixture_rules_dispatch_on_typical_content() {
    let rules = expand_rules(&parse_mappings(&fixture()));

    // URL → open_url（url 组在 bilibili 前，B 站链接也先命中 url）
    match decide(
        &rules,
        SelectionKind::Text,
        "https://www.bilibili.com/video/BV1xx",
    ) {
        Decision::Run(r) => assert_eq!(r.action, "open_url"),
        other => panic!("应为直接执行，实际 {other:?}"),
    }

    match decide(&rules, SelectionKind::Text, r"D:\some\path.txt") {
        Decision::Run(r) => assert_eq!(r.action, "open_path"),
        other => panic!("路径应为直接执行，实际 {other:?}"),
    }

    match decide(&rules, SelectionKind::Text, "magnet:?xt=urn:btih:abc") {
        Decision::Run(r) => assert_eq!(r.action, "magnet_download"),
        other => panic!("磁力链应为直接执行，实际 {other:?}"),
    }

    match decide(&rules, SelectionKind::Text, "just some words") {
        Decision::Run(r) => assert_eq!(r.action, "plugin:translate:translate"),
        other => panic!("普通文本应走划词翻译插件，实际 {other:?}"),
    }
}

#[test]
fn fixture_rules_never_produce_a_menu() {
    let rules = expand_rules(&parse_mappings(&fixture()));
    for content in [
        "https://example.com",
        r"C:\x.txt",
        "magnet:?xt=urn:btih:abc",
        "https://www.bilibili.com/video/BV1xx",
    ] {
        let d = decide(&rules, SelectionKind::Text, content);
        assert!(
            !matches!(d, Decision::Menu(_)),
            "{content} 不该弹菜单，实际 {d:?}"
        );
    }
}

#[test]
fn fixture_hotkey_field_is_well_formed() {
    let sa = fixture();
    assert!(
        sa.get("hotkey").and_then(|v| v.as_str()).is_some(),
        "hotkey 应为字符串"
    );
    assert!(
        sa.get("enable").and_then(|v| v.as_bool()).is_some(),
        "enable 应为布尔"
    );
}

/// 生产配置结构 smoke：能解析、规则非空、典型内容 decide 不 panic。
/// 不写死条数/行为/备注/热键（那些是用户状态）；读不到配置时跳过。
#[test]
fn production_config_structure_smoke() {
    let Some(sa) = load_prod_selected_action() else {
        return;
    };
    let mappings = parse_mappings(&sa);
    let rules = expand_rules(&mappings);
    assert!(!rules.is_empty(), "生产配置的 mappings 应能展开出规则");
    for r in &rules {
        assert!(!r.action.is_empty(), "规则 action 不应为空");
    }
    for content in [
        "https://example.com",
        r"C:\x.txt",
        "magnet:?xt=urn:btih:abc",
        "just some words",
    ] {
        let _ = decide(&rules, SelectionKind::Text, content);
    }
    assert!(
        sa.get("hotkey").and_then(|v| v.as_str()).is_some(),
        "生产配置的 selectedAction 应含字符串 hotkey 字段"
    );
    assert!(
        sa.get("enable").and_then(|v| v.as_bool()).is_some(),
        "生产配置的 selectedAction 应含布尔 enable 字段"
    );
}
