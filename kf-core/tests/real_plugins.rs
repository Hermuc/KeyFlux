//! 用**真实生产插件目录**验证清单解析。
//!
//! # 为什么要有这个测试
//!
//! 单元测试里的 JSON 是我照着 `plugin.json` 抄的。
//! **抄错一个字段名，测试照样绿** —— Round 69 的 `action`/`behavior` 就是这么错的。
//!
//! 这个测试读真文件。
//!
//! # 跳过条件
//!
//! 生产树不存在时跳过，并 `eprintln!` 说明原因，不静默通过。

#![cfg(windows)]

use kf_core::pluginload::{parse_manifest, ParseError};

// 🔴 指向**仓库源码树**，不是生产树。
//
// 原来的路径是生产树（`D:\PortableApps\KeyFlux-compiled\data\plugins`），
// 但生产树的 plugin.json 是**部署时会被改写**的运行配置 ——
// 2026-11-30 把 everything_search 切成 lua 入口后，这条测试立刻红了，
// 而源码树里的清单一个字节都没动。
//
// 测试要守的是「仓库里的真实清单能被解析」，不是「当前部署的是什么入口」。
// 部署态由 kf-engine 的 real_plugin_tests 覆盖。
const PLUGINS_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "\\..\\data\\plugins");

fn read_plugin(id: &str) -> Option<(String, String)> {
    let dir = format!(r"{PLUGINS_DIR}\{id}");
    let path = format!(r"{dir}\plugin.json");
    match std::fs::read_to_string(&path) {
        Ok(t) => Some((t, dir)),
        Err(e) => {
            eprintln!("跳过：读不到 {path}（{e}）");
            None
        }
    }
}

#[test]
fn everything_search_parses_from_the_real_file() {
    let Some((text, dir)) = read_plugin("everything_search") else {
        return;
    };
    let p = parse_manifest(&text, &dir).expect("真实清单应能解析");

    assert_eq!(p.manifest.id, "everything_search");
    // 🔴 2026-12-12: 随包插件已切内置 Rust（kind = builtin + func）。
    assert_eq!(p.entry_kind, "builtin", "真实清单的 kind 是 builtin");
    assert_eq!(
        p.manifest.entry.as_ref().map(|e| e.func.as_str()),
        Some("EverythingSearchMain")
    );
    assert_eq!(p.entry_late, "", "该插件没有 late");
    // 真实权限列表
    assert_eq!(p.manifest.permissions, vec!["selection", "run", "settings"]);
    // 2026-12-14：随包清单声明了 icon（面板展示用；引擎解析但不消费）。
    assert_eq!(p.icon, "icon.svg", "真实清单应声明 icon.svg");
}

#[test]
fn quick_switch_parses_from_the_real_file() {
    let Some((text, dir)) = read_plugin("quick_switch") else {
        return;
    };
    let p = parse_manifest(&text, &dir).expect("真实清单应能解析");

    assert_eq!(p.manifest.id, "quick_switch");
    // 同上：内置 Rust 入口，有 func、没有 late 钩子。
    assert_eq!(p.entry_kind, "builtin");
    assert_eq!(
        p.manifest.entry.as_ref().map(|e| e.func.as_str()),
        Some("QuickSwitchMain")
    );
    assert_eq!(p.entry_late, "", "内置入口没有 late 钩子");
    assert_eq!(p.manifest.permissions, vec!["window", "settings"]);
}

/// 🔴 **每个**真实插件的权限都必须能通过 `Permission::parse`。
///
/// 任何一项在词表外，`PluginManager::register` 会**整包拒绝** ——
/// 插件静默不加载，用户看到的是「插件不见了」。
///
/// # 为什么改为动态扫描
///
/// 原来硬编码 `for id in ["everything_search", "quick_switch"]`。
/// 新增插件**不会**被这条测试覆盖 —— 正是 2026-12-03 `sync-plugin-mirror`
/// 硬编码 ID 的同类问题：新加的东西没人守。
///
/// 现在扫目录，新增插件自动纳入。多 agent 并行开发时，
/// 任何一方新加的插件都会被这条测试检查权限词表。
#[test]
fn all_real_permissions_are_in_the_vocabulary() {
    use kf_core::apibridge::Permission;

    let Ok(entries) = std::fs::read_dir(PLUGINS_DIR) else {
        eprintln!("跳过：读不到 {PLUGINS_DIR}");
        return;
    };
    let mut checked = 0;
    for e in entries.flatten() {
        if !e.path().is_dir() {
            continue;
        }
        let id = e.file_name().to_string_lossy().to_string();
        let Some((text, dir)) = read_plugin(&id) else {
            continue;
        };
        let p = parse_manifest(&text, &dir).unwrap();
        for perm in &p.manifest.permissions {
            assert!(
                Permission::parse(perm).is_some(),
                "插件 {id} 的权限 {perm:?} 不在词表内 —— 注册会被整包拒绝"
            );
        }
        checked += 1;
    }
    assert!(checked > 0, "至少应检查一个插件（{PLUGINS_DIR}）");
}

/// 目录里每个子目录都应有可解析的 `plugin.json`（或明确报告缺失）。
#[test]
fn every_plugin_directory_has_a_parsable_manifest() {
    let Ok(entries) = std::fs::read_dir(PLUGINS_DIR) else {
        eprintln!("跳过：读不到 {PLUGINS_DIR}");
        return;
    };
    let mut checked = 0;
    for e in entries.flatten() {
        if !e.path().is_dir() {
            continue;
        }
        let dir = e.path().to_string_lossy().to_string();
        let path = e.path().join("plugin.json");
        let Ok(text) = std::fs::read_to_string(&path) else {
            eprintln!("  注意：{dir} 没有 plugin.json，跳过");
            continue;
        };
        match parse_manifest(&text, &dir) {
            Ok(p) => {
                checked += 1;
                assert!(!p.manifest.id.is_empty());
            }
            Err(ParseError::BadJson(e)) => panic!("{path:?} 不是合法 JSON: {e}"),
            Err(e) => panic!("{path:?} 解析失败: {e:?}"),
        }
    }
    assert!(checked > 0, "至少应解析到一个插件");
}
