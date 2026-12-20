//! 从 `data/plugins/<id>/plugin.json` 解析插件清单。
//!
//! # 职责边界
//!
//! 本模块**只做解析**：读文件 → 得到 [`PluginManifest`] + 原始入口字段。
//! 不注册、不执行、不碰 `PluginManager`。
//!
//! # 现行与兼容形态
//!
//! 现行清单是 `builtin`（编译进主程序的入口）或 `exe`（独立进程插件）：
//!
//! ```json
//! {"kind": "builtin", "file": "builtin", "func": "EverythingSearchMain"}
//! {"kind": "exe", "file": "bin/hello_rust.exe"}
//! ```
//!
//! AHK 时代的 `"kind": "script", "file": "main.ahk"` 与已移除的
//! `"kind": "lua"` 仍会被**如实解析**（`entry_kind` / `entry_file` /
//! `entry_late` 保留原文）：面板靠它列出旧清单，引擎注册时再映射或拒绝 ——
//! 拒绝与否是调用方的事，不是解析层的。

use serde_json::Value;

use crate::pluginmgr::{EntryKind, PluginActionDecl, PluginEntry, PluginManifest, PluginRuntime};

/// 一个插件的完整解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedPlugin {
    /// 交给 `PluginManager::register` 的清单。
    pub manifest: PluginManifest,
    /// 入口的 `kind`（`"script"` / 其它）。缺失为空串。
    pub entry_kind: String,
    /// 入口文件（相对插件目录）。缺失为空串。
    pub entry_file: String,
    /// 延迟初始化函数名。缺失为空串。
    ///
    /// `quick_switch` 用了这个字段：`"late": "InitQuickSwitch"`。
    /// 它与 `func` 的区别是**执行时机**，不是内容。
    ///
    /// # 🔴 解析但不消费 —— 有意留白，不是遗漏
    ///
    /// 引擎侧（`kf-engine/src/pluginhost.rs` 的 `load_all`）**不调用**这个字段，
    /// 也没有 `run_late` 钩子。原因：
    ///
    /// `kind = script` 意味着入口是 AHK 脚本文件。C6 说 AHK 必须完全退场，
    /// 所以这个形状无法原样存活。`PluginEntry` 只有 `func` —— 没有位置放
    /// `kind`/`file`/`late`，硬塞进去等于顺手把架构定了。
    ///
    /// 实测 AHK 侧同样没有消费该字段。**两侧都没实现。**
    ///
    /// 契约见 `docs/CONTRACTS.md` §4 的 `late` 条目（2026-11-29 登记）。
    pub entry_late: String,
    /// 插件目录的绝对路径。
    pub dir: String,
    /// HTTP host 白名单（`plugin.json` 的 `httpHosts`）。
    ///
    /// 🔴 与 `permissions` 分开：`permissions` 里的 `network` 只是**开关**，
    /// 真正允许访问哪些 host 由这个列表决定。两者缺一不可 ——
    /// 只给 network 不给 httpHosts，等于允许访问任意地址。
    pub http_hosts: Vec<String>,
    /// 插件图标：`plugin.json` 的 `icon`（插件目录内的相对路径）。空 = 未声明。
    ///
    /// # 解析但不消费 —— 与 `entry_late` 同一留白口径
    ///
    /// 图标是**纯展示字段**：唯一消费方是设置面板，它读的是自己的目录扫描
    /// (`config-ui-reactor` 的 `services::plugin_icon`)，不经过本结构。
    /// 引擎侧仍然把它解析出来，是为了让 `tests/real_plugins.rs` 能用**真实清单**
    /// 守住"字段名没写错"—— 单测里的 JSON 是手抄的，抄错一个字母测试照样绿。
    ///
    /// 解析宽容：非字符串 / 空白 / 非 `icon` 键名一律回落空串，**绝不**让
    /// 一个装饰字段的笔误导致插件加载失败。
    pub icon: String,
    /// 图标的**深色主题变体**（`plugin.json` 的 `iconDark`）。空 = 未声明。
    ///
    /// 与 [`Self::icon`] 完全同一留白口径：解析但不消费，唯一消费方是设置面板的
    /// 主题选路（`services::plugin_icon::select`）。
    pub icon_dark: String,
}

/// 解析失败的原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    /// `plugin.json` 不是合法 JSON。
    BadJson(String),
    /// 缺 `id` 或它为空串。
    MissingId,
    /// 缺 `entry`。
    MissingEntry,
}

/// 从 JSON 文本解析一个插件清单。
///
/// # 🔴 `id` 与 `entry` 的严格性
///
/// 两者任一缺失都**直接报错**，不做兜底。理由：
///
/// - `id` 为空 → `PluginManager::register` 会拒绝（`pluginmgr.rs:293`），
///   提前报错能给出「哪个目录」这个它拿不到的信息
/// - `entry` 缺失 → 同上（`:299`）
///
/// 解析层报错能带上目录路径，注册层报错只能带 id。
/// 取一个**展示用路径属性**（`icon` / `iconDark`）：去首尾空白，非字符串或空白 ⇒ 空串。
///
/// 宽容是刻意的：这两个字段只影响设置面板画不画图标，任何形态的笔误都不该
/// 让插件加载失败。路径安全由面板侧渲染前再校验（引擎不读文件）。
fn display_path_prop(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .unwrap_or("")
        .to_string()
}

pub fn parse_manifest(text: &str, dir: &str) -> Result<ParsedPlugin, ParseError> {
    let v: Value = serde_json::from_str(text).map_err(|e| ParseError::BadJson(e.to_string()))?;

    let id = v
        .get("id")
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .ok_or(ParseError::MissingId)?;

    let entry = v.get("entry").ok_or(ParseError::MissingEntry)?;

    let func = entry
        .get("func")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let entry_kind = entry
        .get("kind")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let entry_file = entry
        .get("file")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let entry_late = entry
        .get("late")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();

    // permissions 保留**原始字符串**：词表外的名字要能被报出来。
    let permissions: Vec<String> = v
        .get("permissions")
        .and_then(|x| x.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str())
                .map(|s| s.to_string())
                .collect()
        })
        .unwrap_or_default();

    // httpHosts：与 permissions 同样保留原始字符串，供宿主侧 HTTP 能力做精确匹配。
    // 缺省为空 = 一个地址都不允许（fail-closed）。
    let http_hosts: Vec<String> = v
        .get("httpHosts")
        .and_then(|x| x.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();

    // actionKeywords：前缀路由关键字。缺省为空 = 全局插件（行为与加此字段前一致）。
    //
    // 校验口径与 pluginmgr::PluginManifest 的注释一致：**去空白、丢空串**。
    // 不做「必须单字符」之类的限制 —— 多字符前缀（`kill`、`todo`）合法，
    // 只是不能紧贴（见 `kf_core::query::parse`）。
    //
    // 🔴 非数组不能降级为空（2026-12-05 审查发现的 fail-open）：
    //   原来 `as_array()` 失败就 `unwrap_or_default()` → 空列表 = **全局插件**。
    //   于是 `"actionKeywords": "="`（单值写成字符串，最常见的笔误）
    //   会让插件变成全局 provider：用户每敲一个字符都被调用，
    //   延迟叠加，还与内置 Everything 查询抢候选框 —— 且**无任何日志**。
    //
    //   `permissions` 的降级方向是 fail-closed（权限变少），这里相反。
    //   改成：字符串按**单个前缀**处理（符合笔误者的本意），
    //   其它类型（数字/对象/null）才回落空列表 —— 缺失字段仍是全局。
    let action_keywords: Vec<String> = match v.get("actionKeywords") {
        Some(serde_json::Value::Array(a)) => a
            .iter()
            .filter_map(|x| x.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        // 🔴 笔误容错：单值写成字符串时按一个前缀处理，不是变成全局。
        Some(serde_json::Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                Vec::new()
            } else {
                vec![t.to_string()]
            }
        }
        _ => Vec::new(),
    };

    // 🔴 `kind` 映射：`"script"`（AHK 遗留）与 `"builtin"` 都归到 `Builtin`，
    //    `"lua"` 归到 `Lua`，`"exe"` 归到 `Exe`。未知值回落 `Builtin`
    //    并保留原文在 `ParsedPlugin.entry_kind` 里 —— 拒绝与否是调用方的事。
    let kind = EntryKind::parse(&entry_kind).unwrap_or_default();

    // runtime 缺省按 entry.kind 推导，兼容旧清单：
    //   lua -> Lua，exe -> Rust，其它 -> Builtin。
    let runtime = match v.get("runtime").and_then(|x| x.as_str()).unwrap_or("") {
        "rust" => PluginRuntime::Rust,
        "lua" => PluginRuntime::Lua,
        "builtin" => PluginRuntime::Builtin,
        "" => match kind {
            EntryKind::Lua => PluginRuntime::Lua,
            EntryKind::Exe => PluginRuntime::Rust,
            EntryKind::Builtin => PluginRuntime::Builtin,
        },
        _ => PluginRuntime::Builtin,
    };
    let protocol = v.get("protocol").and_then(|x| x.as_u64()).unwrap_or(0) as u32;

    // icon / iconDark：纯展示字段，宽容解析 —— 只有"非空字符串"才算声明，
    // 其它形态一律视为未声明。路径安全（绝对路径 / `..`）由面板侧在渲染前再校验一次；
    // 引擎不消费，故不在此拒绝。两个字段共用同一解析口径，避免各自漂移。
    let icon = display_path_prop(&v, "icon");
    let icon_dark = display_path_prop(&v, "iconDark");

    let actions: Vec<PluginActionDecl> = v
        .get("provides")
        .and_then(|p| p.get("actions"))
        .and_then(|a| a.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| {
                    let id = x.get("id").and_then(|v| v.as_str())?.trim();
                    if id.is_empty() {
                        return None;
                    }
                    Some(PluginActionDecl {
                        id: id.to_string(),
                        label: x
                            .get("label")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        label_en: x
                            .get("labelEn")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        kind: x
                            .get("kind")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    Ok(ParsedPlugin {
        manifest: PluginManifest {
            id: id.to_string(),
            entry: Some(PluginEntry {
                kind,
                func,
                file: entry_file.clone(),
                runtime,
                protocol,
                actions,
            }),
            permissions,
            http_hosts: http_hosts.clone(),
            action_keywords,
        },
        entry_kind,
        entry_file,
        entry_late,
        dir: dir.to_string(),
        http_hosts,
        icon,
        icon_dark,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 缺省无 actionKeywords → 全局插件（空列表）。
    #[test]
    fn missing_icon_means_none() {
        let p = parse_manifest(r#"{"id":"x","entry":{"func":"F"}}"#, "/x").unwrap();
        assert_eq!(p.icon, "", "未声明 icon ⇒ 空串（面板据此显示占位图）");
    }

    /// 声明了 icon ⇒ 去首尾空白后保留原文（不解析、不校验格式）。
    #[test]
    fn parses_icon_verbatim() {
        let p = parse_manifest(
            r#"{"id":"x","entry":{"func":"F"},"icon":"  icon.svg  "}"#,
            "/x",
        )
        .unwrap();
        assert_eq!(p.icon, "icon.svg");
    }

    /// iconDark：与 icon 同一宽容口径 —— 声明则原样读出，未声明/空白/非字符串 ⇒ 空串。
    #[test]
    fn parses_icon_dark_with_same_tolerance() {
        let p = parse_manifest(
            r#"{"id":"x","entry":{"func":"F"},"icon":"a.svg","iconDark":"  a-dark.svg  "}"#,
            "/x",
        )
        .unwrap();
        assert_eq!(p.icon, "a.svg");
        assert_eq!(p.icon_dark, "a-dark.svg", "两侧空白不计入路径");

        // 未声明 ⇒ 空（面板据此回落 light）
        let p = parse_manifest(r#"{"id":"x","entry":{"func":"F"}}"#, "/x").unwrap();
        assert_eq!(p.icon_dark, "");

        // 非字符串 / 空白 ⇒ 空，且不报错
        for json in [
            r#"{"id":"x","entry":{"func":"F"},"iconDark":42}"#,
            r#"{"id":"x","entry":{"func":"F"},"iconDark":"   "}"#,
            r#"{"id":"x","entry":{"func":"F"},"iconDark":null}"#,
        ] {
            let p = parse_manifest(json, "/x").unwrap();
            assert_eq!(p.icon_dark, "", "{json} 应视为未声明");
        }
    }

    /// 非字符串 / 空白 / null ⇒ 视为未声明，**不报错**（装饰字段不得拖垮加载）。
    #[test]
    fn non_string_or_blank_icon_degrades_to_none() {
        for json in [
            r#"{"id":"x","entry":{"func":"F"},"icon":"   "}"#,
            r#"{"id":"x","entry":{"func":"F"},"icon":42}"#,
            r#"{"id":"x","entry":{"func":"F"},"icon":null}"#,
            r#"{"id":"x","entry":{"func":"F"},"icon":["a.svg"]}"#,
        ] {
            let p = parse_manifest(json, "/x").unwrap();
            assert_eq!(p.icon, "", "{json} 应视为未声明");
        }
    }

    #[test]
    fn missing_action_keywords_means_global() {
        let json = r#"{"id":"x","entry":{"func":"F"}}"#;
        let p = parse_manifest(json, "/x").unwrap();
        assert!(p.manifest.action_keywords.is_empty());
    }

    /// 声明了 actionKeywords → 按顺序保留，去空白、丢空串。
    #[test]
    fn parses_action_keywords() {
        let json = r#"{"id":"calc","entry":{"func":"F"},"actionKeywords":["="," > ","","  "]} "#;
        let p = parse_manifest(json.trim(), "/calc").unwrap();
        assert_eq!(p.manifest.action_keywords, vec!["=", ">"]);
    }

    /// 🔴 字符串按**单个前缀**处理，不是降级为全局（fail-open 修复）。
    ///
    /// 原来这里断言「降级为空」，而空 = 全局插件 —— 于是
    /// `"actionKeywords": "="` 这种最常见的笔误会让插件每次输入都被调用。
    #[test]
    fn string_action_keywords_become_single_prefix() {
        let json = r#"{"id":"x","entry":{"func":"F"},"actionKeywords":"nope"}"#;
        let p = parse_manifest(json, "/x").unwrap();
        assert_eq!(
            p.manifest.action_keywords,
            vec!["nope"],
            "🔴 字符串前缀被降级成全局了 —— 笔误会让插件每次输入都被调用"
        );
    }

    /// 空白字符串 / 其它类型才回落空列表（缺失字段也是空 = 全局）。
    #[test]
    fn blank_or_typed_action_keywords_degrade_to_global() {
        for json in [
            r#"{"id":"x","entry":{"func":"F"},"actionKeywords":"   "}"#,
            r#"{"id":"x","entry":{"func":"F"},"actionKeywords":42}"#,
            r#"{"id":"x","entry":{"func":"F"},"actionKeywords":null}"#,
            r#"{"id":"x","entry":{"func":"F"}}"#,
        ] {
            let p = parse_manifest(json, "/x").unwrap();
            assert!(
                p.manifest.action_keywords.is_empty(),
                "{json} 应回落为空（全局）"
            );
        }
    }

    /// 用**现行真实清单**的形态测（`data/plugins/everything_search/plugin.json`）。
    #[test]
    fn parses_the_everything_search_manifest() {
        let json = r#"
        {
          "id": "everything_search",
          "name": "Everything 搜索",
          "version": "1.0.1",
          "specVersion": 1,
          "entry": {"kind": "builtin", "file": "builtin", "func": "EverythingSearchMain"},
          "permissions": ["selection", "run", "settings"]
        }
        "#;
        let p = parse_manifest(json, r"D:\plugins\everything_search").unwrap();
        assert_eq!(p.manifest.id, "everything_search");
        assert_eq!(
            p.manifest.entry.as_ref().unwrap().func,
            "EverythingSearchMain"
        );
        assert_eq!(p.entry_kind, "builtin");
        assert_eq!(p.entry_file, "builtin");
        assert_eq!(p.entry_late, "", "该插件没有 late 字段");
        assert_eq!(p.manifest.permissions, vec!["selection", "run", "settings"]);
    }

    /// AHK 时代的 `kind=script` / `main.ahk` 旧清单仍可解析（面板要能列出旧插件）。
    #[test]
    fn parses_legacy_script_manifest() {
        let json = r#"
        {"id": "everything_search",
         "entry": {"kind": "script", "file": "main.ahk", "func": "EverythingSearchMain"},
         "permissions": ["selection", "run", "settings"]}
        "#;
        let p = parse_manifest(json, r"D:\plugins\everything_search").unwrap();
        assert_eq!(p.entry_kind, "script");
        assert_eq!(p.entry_file, "main.ahk");
        assert_eq!(p.manifest.entry.as_ref().unwrap().kind, EntryKind::Builtin);
    }

    /// 已移除的 Lua 旧清单仍可解析（`kind=lua` 映射到 `EntryKind::Lua` / `PluginRuntime::Lua`）；
    /// 注册阶段会拒绝它（见 `pluginmgr` 的测试）。
    #[test]
    fn parses_legacy_lua_manifest() {
        let json = r#"
        {"id": "lua_plug",
         "entry": {"kind": "lua", "file": "main.lua"},
         "permissions": []}
        "#;
        let p = parse_manifest(json, r"D:\plugins\lua_plug").unwrap();
        assert_eq!(p.entry_kind, "lua");
        assert_eq!(p.entry_file, "main.lua");
        let entry = p.manifest.entry.as_ref().unwrap();
        assert_eq!(entry.kind, EntryKind::Lua);
        assert_eq!(entry.runtime, PluginRuntime::Lua);
    }

    /// 旧清单的 `late` 字段被如实解析（兼容保留；引擎不消费它）。
    #[test]
    fn parses_the_late_field() {
        let json = r#"
        {"id": "quick_switch",
         "entry": {"kind": "script", "file": "main.ahk",
                   "func": "QuickSwitchMain", "late": "InitQuickSwitch"},
         "permissions": ["window", "settings"]}
        "#;
        let p = parse_manifest(json, r"D:\plugins\quick_switch").unwrap();
        assert_eq!(p.entry_late, "InitQuickSwitch");
    }

    #[test]
    fn missing_id_is_rejected() {
        let json = r#"{"entry": {"func": "X"}}"#;
        assert_eq!(parse_manifest(json, "d"), Err(ParseError::MissingId));
    }

    #[test]
    fn empty_id_is_rejected() {
        // 空串等同缺失 —— pluginmgr 也会拒绝，但这里要带上目录信息
        let json = r#"{"id": "", "entry": {"func": "X"}}"#;
        assert_eq!(parse_manifest(json, "d"), Err(ParseError::MissingId));
    }

    #[test]
    fn missing_entry_is_rejected() {
        let json = r#"{"id": "x"}"#;
        assert_eq!(parse_manifest(json, "d"), Err(ParseError::MissingEntry));
    }

    #[test]
    fn bad_json_is_rejected() {
        assert!(matches!(
            parse_manifest("not json", "d"),
            Err(ParseError::BadJson(_))
        ));
    }

    /// 🔴 词表外的权限**不在这里拒绝**，原样保留。
    ///
    /// 拒绝是 `PluginManager::register` 的职责（它要发 `plugin_error` 事件）。
    /// 解析层提前拒绝会让那条事件发不出来。
    #[test]
    fn unknown_permission_is_preserved_not_rejected() {
        let json = r#"{"id": "x", "entry": {"func": "F"},
                       "permissions": ["nonsense"]}"#;
        let p = parse_manifest(json, "d").unwrap();
        assert_eq!(p.manifest.permissions, vec!["nonsense"]);
    }

    #[test]
    fn missing_permissions_yields_empty() {
        let json = r#"{"id": "x", "entry": {"func": "F"}}"#;
        let p = parse_manifest(json, "d").unwrap();
        assert!(p.manifest.permissions.is_empty());
    }
}
