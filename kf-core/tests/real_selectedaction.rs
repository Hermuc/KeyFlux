//! 用**真实生产配置**验证 SelectedAction 的解析与分发。
//!
//! # 为什么要有这个测试
//!
//! 单元测试里的 JSON 是我自己手写的 —— 那只能证明「我写的 JSON 能解析」，
//! **证明不了「生产配置能解析」**。
//!
//! 前面几轮我已经在这上面栽过两次：
//!
//! - Round 68 假设 `font_size` 是像素（实际 AHK 的 `s12` 是磅）
//! - Round 69 假设 entry 有 `action` 字段（实际只有 `behavior`）
//!
//! 两次都是「名字听起来对」而不是「读过数据」。这个测试读真文件。
//!
//! # 跳过条件
//!
//! 生产树不存在时跳过（CI 或另一台机器上没有部署树）。
//! 用 `eprintln!` 说明跳过原因，不静默通过。

#![cfg(windows)]

use kf_core::selectedaction::{decide, expand_rules, parse_mappings, Decision};
use kf_core::selection::SelectionKind;

/// 生产配置路径（与 `kf-engine` 的默认一致）。
const PROD_CONFIG: &str = r"D:\PortableApps\KeyFlux-compiled\data\config.json";

fn load_selected_action() -> Option<serde_json::Value> {
    let text = match std::fs::read_to_string(PROD_CONFIG) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("跳过：读不到 {PROD_CONFIG}（{e}）");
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

#[test]
fn production_config_parses_all_rules() {
    let Some(sa) = load_selected_action() else {
        return;
    };
    let mappings = parse_mappings(&sa);
    // 原有 4 条 + 新增的 plain→translate 兜底（2026-12-04 划词翻译）
    assert_eq!(mappings.len(), 5, "生产配置有 5 个 mapping");

    let rules = expand_rules(&mappings);
    assert_eq!(rules.len(), 5, "每组 1 条 entry ⇒ 5 条规则");

    // 逐条核对 behavior（顺序 = 配置顺序 = 匹配优先级）
    //
    // 🔴 最后一条是 `plugin:translate:translate` 而不是 `translate`：
    //    划词翻译在 T66 从「引擎内置动作」改成了「Lua 插件动作」
    //    （动作 id 形如 `plugin:<插件id>:<动作id>`）。本测试读的是**真实
    //    生产配置**，期望值必须跟着配置走 —— 写死旧的 `translate` 会在
    //    插件化之后恒红，而它本该是「生产配置能解析」的护栏。
    let behaviors: Vec<&str> = rules.iter().map(|r| r.action.as_str()).collect();
    assert_eq!(
        behaviors,
        vec![
            "open_url",
            "open_path",
            "magnet_download",
            "open_bilibili",
            "plugin:translate:translate"
        ]
    );
}

/// 生产配置里 `sd` 的动作描述应能解析出来 —— 这是备注链路的**引擎侧终点**。
///
/// 上面两个测试只证明 selectedAction 结构可解析；这条往下追一层，证明
/// `build_abbr_tables` 取 note 的那条路（`abbr_mode_hotkeys` + `display_note`）
/// 在真实配置上确实拿得到文案。拿不到就不是渲染问题。
#[test]
fn production_sd_note_resolves_from_abbr_actions() {
    let text = match std::fs::read_to_string(PROD_CONFIG) {
        Ok(t) => t,
        Err(_) => return,
    };
    let cfg = kf_core::config::legacy::LegacyConfig::from_json(&text).expect("配置应可解析");
    let abbrs = cfg.abbr_mode_hotkeys();
    let Some((_, _, actions)) = abbrs.iter().find(|(_, cmd, _)| cmd == "sd") else {
        eprintln!("跳过：生产配置里没有 sd 缩写");
        return;
    };
    assert_eq!(
        actions.first().and_then(|action| action.display_note()),
        Some("关机"),
        "sd 的动作描述应解析为「关机」（label:19 已由面板消解）"
    );
}

/// 生产配置的 selectedAction 热键字段应**结构正确**。
///
/// 🔴 这个测试踩过两次「把用户状态当契约」的坑：
///    1. 最初写死 `Some("RShift")` —— 用户把热键换成 `^C` 就恒红；
///    2. 改成「能解析出非空键值」仍红 —— `parse_hotkey` 在 `enable=false` 时
///       **故意**返回 `None`（引擎不注册热键），而关掉开关是正常的用户状态。
///
/// 本文件顶部写明它要守的是「生产配置能被解析」，所以这里只校验字段形状：
/// hotkey 是字符串、enable 是布尔。与具体键值、与开关状态都无关。
#[test]
fn production_hotkey_field_is_well_formed() {
    let Some(sa) = load_selected_action() else {
        return;
    };
    assert!(
        sa.get("hotkey").and_then(|v| v.as_str()).is_some(),
        "生产配置的 selectedAction 应含字符串 hotkey 字段"
    );
    assert!(
        sa.get("enable").and_then(|v| v.as_bool()).is_some(),
        "生产配置的 selectedAction 应含布尔 enable 字段"
    );
}

#[test]
fn production_rules_dispatch_on_real_looking_content() {
    let Some(sa) = load_selected_action() else {
        return;
    };
    let rules = expand_rules(&parse_mappings(&sa));

    // URL → open_url（单条 ⇒ 直接执行，不弹菜单）
    match decide(
        &rules,
        SelectionKind::Text,
        "https://www.bilibili.com/video/BV1xx",
    ) {
        Decision::Run(r) => {
            // 🔴 注意：bilibili 的 matchValue 是 \"bilibili\"，而 url 排在前面，
            //    所以一个 B 站链接会先命中 url 组。这是配置顺序决定的，不是 bug。
            assert_eq!(r.action, "open_url", "url 组在前，B 站链接也走 open_url");
        }
        other => panic!("应为直接执行，实际 {other:?}"),
    }

    // 路径 → open_path
    match decide(&rules, SelectionKind::Text, r"D:\some\path.txt") {
        Decision::Run(r) => assert_eq!(r.action, "open_path"),
        other => panic!("应为直接执行，实际 {other:?}"),
    }

    // 磁力链 → magnet_download
    match decide(&rules, SelectionKind::Text, "magnet:?xt=urn:btih:abc") {
        Decision::Run(r) => assert_eq!(r.action, "magnet_download"),
        other => panic!("应为直接执行，实际 {other:?}"),
    }

    // 普通文本 → 兜底的划词翻译（2026-12-04 起；T66 插件化后动作 id 变了）
    match decide(&rules, SelectionKind::Text, "just some words") {
        Decision::Run(r) => assert_eq!(r.action, "plugin:translate:translate"),
        other => panic!("普通文本应走划词翻译插件，实际 {other:?}"),
    }
}

#[test]
fn production_config_never_produces_a_menu() {
    // 每组只有 1 条 entry ⇒ 菜单路径在出厂配置下不可达
    let Some(sa) = load_selected_action() else {
        return;
    };
    let rules = expand_rules(&parse_mappings(&sa));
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
