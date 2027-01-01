//! 集成测试：用**真实配置**验证解析器零 panic。
//!
//! 这是阶段 0 的核心验收项（A16）：613 个叶子字段必须 100% 可解析。
//!
//! 测试数据来源优先级：
//! 1. 环境变量 `KF_TEST_CONFIG`（可用于生产树的大配置）
//! 2. 仓库内 `data/config.json`（CI 默认，随仓库走）

use kf_core::actionplan::ActionPlan;
use kf_core::config::legacy::LegacyConfig;
use kf_core::config::migrate::{needs_eval, resolve_ahk_code, resolve_field, WinMatch};
use kf_core::expr::{EvalError, Host, Value};
use std::collections::HashMap;

/// 测试用 Host：内置变量固定值，函数调用返回空串。
struct FixedHost(HashMap<&'static str, &'static str>);

impl FixedHost {
    fn new() -> Self {
        let mut m = HashMap::new();
        m.insert("A_WorkingDir", r"D:\PortableApps\KeyFlux-compiled");
        m.insert("A_Desktop", r"D:\UserData\Desktop");
        m.insert("A_YYYY", "2026");
        m.insert("A_MM", "11");
        m.insert("A_DD", "28");
        m.insert("A_Hour", "09");
        m.insert("A_Min", "05");
        Self(m)
    }
}

impl Host for FixedHost {
    fn builtin_var(&self, name: &str) -> Option<String> {
        self.0.get(name).map(|s| s.to_string())
    }
    fn call(&self, _n: &str, _a: &[Value]) -> Result<Value, EvalError> {
        Ok(Value::Str(String::new()))
    }
}

fn load_real_config() -> Option<String> {
    if let Ok(p) = std::env::var("KF_TEST_CONFIG") {
        if let Ok(s) = std::fs::read_to_string(&p) {
            return Some(s);
        }
    }
    // 仓库内路径：kf-core/../../data/config.json → 实际是 <repo>/data/config.json
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()?
        .join("data/config.json");
    std::fs::read_to_string(p).ok()
}

#[test]
fn real_config_parses_without_panic() {
    let Some(text) = load_real_config() else {
        eprintln!("跳过：找不到真实配置");
        return;
    };

    let cfg = LegacyConfig::from_json(&text).expect("真实配置必须能解析");
    println!("叶子字段数 = {}", cfg.count_leaves());
    println!("模式数     = {}", cfg.keymaps.len());

    let n_sub: usize = cfg.keymaps.iter().map(|k| k.hotkeys.len()).sum();
    println!("子热键数   = {n_sub}");
    println!("动作条目数 = {}", cfg.all_actions().count());

    assert!(!cfg.keymaps.is_empty(), "真实配置必然有模式");
    assert!(cfg.count_leaves() > 100, "真实配置字段数应远超 100");
}

#[test]
fn every_window_title_parses() {
    let Some(text) = load_real_config() else {
        return;
    };
    let cfg = LegacyConfig::from_json(&text).expect("解析失败");

    let mut n = 0;
    for (_km, _key, act) in cfg.all_actions() {
        if let Some(wt) = &act.win_title {
            // 必须容错：脏数据（`酷安 ahk_exe`、前导空格）不能 panic
            let m = WinMatch::parse(wt);
            // 只要有 ahk_ 前缀，就应至少提取出一个字段或标题
            if wt.contains("ahk_exe") || wt.contains("ahk_class") {
                assert!(
                    !m.is_empty() || wt.trim() == "ahk_exe" || wt.trim() == "ahk_class",
                    "窗口条件无法解析: {wt:?}"
                );
            }
            n += 1;
        }
    }
    println!("已解析窗口条件 {n} 处");
}

#[test]
fn every_expression_field_resolves() {
    let Some(text) = load_real_config() else {
        return;
    };
    let cfg = LegacyConfig::from_json(&text).expect("解析失败");
    let host = FixedHost::new();

    let mut n_expr = 0;
    let mut n_ok = 0;
    let mut failures = Vec::new();

    for (km, key, act) in cfg.all_actions() {
        // 三个可能承载表达式的字段：target / keysToSend / ahkCode
        for raw in [&act.target, &act.keys_to_send].into_iter().flatten() {
            if needs_eval(raw) {
                n_expr += 1;
                match resolve_field(raw, &host) {
                    Ok(v) => {
                        n_ok += 1;
                        println!("  [{}:{}] {:?} -> {v:?}", km.name, key, raw);
                    }
                    Err(e) => failures.push(format!("{}:{} {:?} -> {e}", km.name, key, raw)),
                }
            }
        }
        // ahkCode 是裸表达式（无 ahk-expression: 前缀），必须走 resolve_ahk_code
        if let Some(raw) = &act.ahk_code {
            n_expr += 1;
            match resolve_ahk_code(raw, &host) {
                Ok(v) => {
                    n_ok += 1;
                    // 命令式调用应返回空串；若返回原文说明没求值（假绿）
                    assert!(
                        v.is_empty(),
                        "ahkCode 未被求值（原样返回了）: {raw:?} -> {v:?}"
                    );
                    println!("  [ahkCode {}:{}] {:?} -> <executed>", km.name, key, raw);
                }
                Err(e) => failures.push(format!("ahkCode {}:{} {:?} -> {e}", km.name, key, raw)),
            }
        }
    }

    println!("表达式字段 {n_expr} 处，成功 {n_ok} 处");
    assert!(
        failures.is_empty(),
        "表达式求值失败:\n{}",
        failures.join("\n")
    );
    // 实测：仓库版 7 处（3 ahkCode + 4 expr），生产版 6 处（3 + 3）
    // 不写死数字，避免换配置就失败；只要求「有」且「全部成功」
    assert!(n_expr >= 6, "表达式字段应至少 6 处，实际 {n_expr}");
    assert_eq!(n_expr, n_ok);
}

#[test]
fn all_action_type_ids_are_known() {
    let Some(text) = load_real_config() else {
        return;
    };
    let cfg = LegacyConfig::from_json(&text).expect("解析失败");

    let mut seen = std::collections::BTreeSet::new();
    for (_km, _key, act) in cfg.all_actions() {
        seen.insert(act.action_type_id);
    }
    println!("出现的 actionTypeID: {seen:?}");

    // 动作类型只识别 1..=9（旧生成器口径；现行解析见 kf-core/src/actionplan.rs）
    for id in &seen {
        assert!(
            (1..=9).contains(id),
            "未知 actionTypeID {id} —— 生成器会静默跳过，需确认"
        );
    }
}

#[test]
fn all_mouse_actions_map() {
    let Some(text) = load_real_config() else {
        return;
    };
    let cfg = LegacyConfig::from_json(&text).expect("解析失败");

    let mut n = 0;
    for (_km, _key, act) in cfg.all_actions() {
        if act.action_type_id == 4 {
            let vid = act.action_value_id.unwrap_or(-1);
            assert!(
                kf_core::mouse::MouseAction::from_value_id(vid).is_some(),
                "鼠标动作 valueID {vid} 无法映射"
            );
            n += 1;
        }
    }
    println!("鼠标动作 {n} 处全部映射成功");
}

#[test]
fn parse_is_idempotent() {
    let Some(text) = load_real_config() else {
        return;
    };
    let a = LegacyConfig::from_json(&text).unwrap();
    let b = LegacyConfig::from_json(&text).unwrap();
    assert_eq!(a.keymaps.len(), b.keymaps.len());
    assert_eq!(a.count_leaves(), b.count_leaves());
}

#[test]
fn every_action_constructs_an_action_plan() {
    let Some(text) = load_real_config() else {
        return;
    };
    let cfg = LegacyConfig::from_json(&text).expect("解析失败");
    let host = FixedHost::new();

    let mut ok = 0;
    let mut failures = Vec::new();
    for (km, key, act) in cfg.all_actions() {
        match ActionPlan::from_legacy(act, &host) {
            Ok(_) => ok += 1,
            Err(e) => failures.push(format!(
                "{}:{} type={} -> {}",
                km.name, key, act.action_type_id, e
            )),
        }
    }

    println!("动作计划构造: {ok} 成功");
    assert!(
        failures.is_empty(),
        "有动作无法构造计划:\n{}",
        failures.join("\n")
    );
    assert_eq!(ok, cfg.all_actions().count());
}

#[test]
fn action_plan_type_distribution_matches_measured() {
    let Some(text) = load_real_config() else {
        return;
    };
    let cfg = LegacyConfig::from_json(&text).expect("解析失败");

    let mut by_type = std::collections::BTreeMap::new();
    for (_km, _key, act) in cfg.all_actions() {
        *by_type.entry(act.action_type_id).or_insert(0usize) += 1;
    }
    println!("actionTypeID 分布: {by_type:?}");

    // 实测仓库版配置：9 类全部出现
    for t in 1..=9 {
        assert!(
            by_type.contains_key(&t),
            "actionTypeID {t} 未出现，与实测不符"
        );
    }
}

#[test]
fn every_keys_to_send_parses() {
    let Some(text) = load_real_config() else {
        return;
    };
    let cfg = LegacyConfig::from_json(&text).expect("解析失败");
    let host = FixedHost::new();

    let mut ok = 0;
    let mut failures = Vec::new();
    for (km, key, act) in cfg.all_actions() {
        if act.action_type_id != 6 {
            continue;
        }
        match ActionPlan::from_legacy(act, &host) {
            Ok(ActionPlan::SendKeys { keys }) => {
                match kf_core::sendseq::parse_keys_to_send(&keys) {
                    Ok(_) => ok += 1,
                    Err(e) => failures.push(format!("{}:{} {keys:?} -> {e}", km.name, key)),
                }
            }
            Ok(other) => failures.push(format!("{}:{} 期望 SendKeys 得到 {other:?}", km.name, key)),
            Err(e) => failures.push(format!("{}:{} plan 失败: {e}", km.name, key)),
        }
    }
    println!("keysToSend 解析: {ok} 成功");
    assert!(failures.is_empty(), "解析失败:\n{}", failures.join("\n"));
    assert!(ok >= 50, "实测应有 50+ 条 keysToSend，实际 {ok}");
}

#[test]
fn every_remap_target_parses_as_key() {
    let Some(text) = load_real_config() else {
        return;
    };
    let cfg = LegacyConfig::from_json(&text).expect("解析失败");

    let mut ok = 0;
    let mut failures = Vec::new();
    for (km, key, act) in cfg.all_actions() {
        if act.action_type_id != 5 {
            continue;
        }
        match &act.remap_to_key {
            Some(t) => match kf_core::chord::parse_ahk_hotkey(t) {
                Ok(_) => ok += 1,
                Err(e) => failures.push(format!("{}:{} {t:?} -> {e}", km.name, key)),
            },
            None => failures.push(format!("{}:{} 缺 remapToKey", km.name, key)),
        }
    }
    println!("remapToKey 解析: {ok} 成功");
    assert!(failures.is_empty(), "失败:\n{}", failures.join("\n"));
}
