//! SelectedAction 的装配层：配置 → 分发 → 执行。
//!
//! # 这一层补的是什么
//!
//! 三个模块各自完整，但**没有把它们串起来的东西**：
//!
//! | 模块 | 负责 |
//! |---|---|
//! | [`crate::sadispatch`] | 按行序找匹配组，决定「直接执行 / 弹菜单 / 无匹配」 |
//! | [`crate::samenu`] | 菜单的序号选择、超时、取消 |
//! | [`crate::sahandlers`] | 磁力链 / 注册表 / 命令替换 / 脚本 |
//!
//! 本模块把配置里的 `mappings` 展开成 `sadispatch::Entry` 列表，拿到分发结果，
//! 再按 `entry.action` 分派到具体执行。
//!
//! # 对应 AHK
//!
//! `rules/SelectedAction.ahk`（门面）+ `SelectedAction/Dispatch.ahk`（Trigger）
//! + `SelectedAction/Execute.ahk`（`_Execute` 的 switch）。
//!
//! # 🔴 生产配置的实际形态（实测）
//!
//! `data/config.json` 的 `selectedAction` 有 4 个 mapping，**每个只有 1 条 entry**：
//!
//! | matchValue | behavior |
//! |---|---|
//! | `url` | `open_url` |
//! | `path` | `open_path` |
//! | `magnet` | `magnet_download` |
//! | `bilibili` | `open_bilibili` |
//!
//! ⇒ **菜单路径在默认配置下永远不会触发**（每组 1 条 = 直接执行）。
//! 这不是本模块可以简化掉菜单的理由：用户加第二条 entry 就会用到，
//! 而 `samenu` 已有 54 个测试覆盖它。

use crate::sadispatch::{Dispatch, Entry, MatchType};
use crate::selection::SelectionKind;

/// 一条可执行的规则（`Entry` + 执行所需的字段）。
///
/// # 为什么与 [`Entry`] 分开
///
/// `sadispatch::Entry` 只带**分发决策**需要的三个字段（`match_type` /
/// `match_value` / `key`）。执行还需要 `action` / `action_value` / `working_dir`。
/// 把它们塞进 `Entry` 会让分发模块知道执行细节，那是反向依赖。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    /// 分发用的三字段。
    pub entry: Entry,
    /// 展开后的基础动作（`open_url` / `open_path` / `open` / `run` / ...）。
    pub action: String,
    /// 动作模板（含 `%selected%` / `{selected}`）。空串 = 不用模板。
    pub action_value: String,
    /// 工作目录。空串 = 继承引擎 cwd。
    pub working_dir: String,
    /// 显示名（日志与菜单用）。
    pub name: String,
}

/// 配置里一个 mapping 的原始形态（对应 `config.json` 的 `selectedAction.mappings[i]`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mapping {
    /// `"textType"` 或 `"fileExt"`。
    pub match_type: String,
    /// 条件值。
    pub match_value: String,
    /// 该 mapping 展开出的 entries。
    pub entries: Vec<MappingEntry>,
}

/// mapping 内的一条 entry（**配置里的原始形态**）。
///
/// # 🔴 配置里没有 `action` 字段（Round 70 修）
///
/// 第一版假设 entry 带 `action`，实测 `config.json` 只有：
///
/// ```json
/// {"behavior": "open_url", "options": {...}}
/// {"behavior": "open_bilibili", "actionValue": "...", "options": {...}}
/// ```
///
/// `action` 是**生成端展开的产物**（`SelectedAction.ahk:28-36` 的 8 列契约里
/// 两者都有，但只有 `behavior` 来自配置）。
///
/// 展开规则（`config-ui-reactor/src/generator/behaviors.rs:151-187`）：
///
/// - 内置动作 ID → **直通**（`action == behavior`）
/// - 用户行为包 `kind == "builtin"` → 展开为包里的基础动作 + 包默认模板
/// - 找不到包 / 非 builtin → 直通
///
/// 本 crate 不做行为包解析（那是 `config-ui-reactor` 的职责，且需要文件系统），
/// 所以 [`expand_rules`] 采用**直通**语义，与「无行为包」时的生成端一致。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MappingEntry {
    /// 行为库 ID（配置里的 `behavior` 字段）。
    ///
    /// 内置动作时它就是最终的基础动作名；用户行为包时需要经
    /// `resolve_rule_action` 展开（本 crate 不做）。
    pub behavior: String,
    /// 展开后的基础动作。缺省 = 直通（`action = behavior`）。
    ///
    /// 调用方若已用 `resolve_rule_action` 展开过，填这里；否则留 `None`。
    pub action: Option<String>,
    /// 动作模板，可缺省。
    pub action_value: Option<String>,
    /// 工作目录，可缺省。
    pub working_dir: Option<String>,
    /// 显示名，可缺省。
    pub name: Option<String>,
}

/// 把配置展开成扁平规则表。
///
/// # 展开规则（对应 `SelectedAction.ahk:33-38`）
///
/// - 数组顺序 = mappings 配置顺序 = **匹配优先级**
/// - 同一 mapping 的多条 entry **连续排列**，`key` 从 1 递增
/// - `matchType` 无法解析的 mapping **整组跳过**（不报错，静默忽略）
///
/// # 🔴 为什么 key 从 1 起而不是 0
///
/// 菜单上按 `1`-`9` 选。`key = 0` 意味着「第一项按 0 选」，而 0 键不存在。
/// `samenu` 会把 `key = 0` 丢弃（有测试钉住）。
///
/// # 🔴 为什么未知 matchType 静默跳过
///
/// 与 `sadispatch::MatchType::parse` 返回 `None` 一致：一个写错的 matchType
/// 只让该 mapping 失效，不该让整个 SelectedAction 系统崩掉。
pub fn expand_rules(mappings: &[Mapping]) -> Vec<Rule> {
    let mut out = Vec::new();
    for m in mappings {
        let Some(mt) = MatchType::parse(&m.match_type) else {
            continue;
        };
        for (i, e) in m.entries.iter().enumerate() {
            // key 从 1 起；超过 9 的项菜单按不出来，但仍然保留（与 AHK 一致：
            // AHK 的 key 列是生成端算好的，这里按顺序推）。
            let key = (i + 1).min(255) as u8;
            out.push(Rule {
                entry: Entry {
                    match_type: mt,
                    match_value: m.match_value.clone(),
                    key,
                },
                // 未提供展开结果时直通 —— 与「无行为包」的生成端一致。
                action: e.action.clone().unwrap_or_else(|| e.behavior.clone()),
                action_value: e.action_value.clone().unwrap_or_default(),
                working_dir: e.working_dir.clone().unwrap_or_default(),
                name: e.name.clone().unwrap_or_else(|| e.behavior.clone()),
            });
        }
    }
    out
}

/// 分发结果（执行层视角）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// 没有任何组匹配 —— 应提示「未识别的类型」。
    NoMatch,
    /// 一条规则，直接执行。
    Run(Rule),
    /// 多条规则，应弹菜单让用户按序号选。
    Menu(Vec<Rule>),
}

/// 按选中内容决定该做什么。
///
/// # 参数
///
/// - `rules`：[`expand_rules`] 的产物
/// - `kind`：选中是文本还是文件
/// - `content`：选中内容
///
/// # 与 `sadispatch::dispatch` 的关系
///
/// 后者返回 `Dispatch`（带 `Entry`），本函数把它映射回 `Rule`。
/// 多一层转换是为了让调用方拿到完整规则而不是裸 `Entry` —— 执行需要 `action`。
pub fn decide(rules: &[Rule], kind: SelectionKind, content: &str) -> Decision {
    let entries: Vec<Entry> = rules.iter().map(|r| r.entry.clone()).collect();
    match crate::sadispatch::dispatch(&entries, kind, content) {
        Dispatch::NoMatch => Decision::NoMatch,
        Dispatch::Single(e) => match find_rule(rules, &e) {
            Some(r) => Decision::Run(r.clone()),
            // 理论不可达：dispatch 返回的 Entry 必然来自 rules。
            // 但宁可在运行时退化成 NoMatch，也不 unwrap 让引擎崩。
            None => Decision::NoMatch,
        },
        Dispatch::Menu(es) => {
            let group: Vec<Rule> = es
                .iter()
                .filter_map(|e| find_rule(rules, e))
                .cloned()
                .collect();
            if group.is_empty() {
                Decision::NoMatch
            } else {
                Decision::Menu(group)
            }
        }
    }
}

/// 按 `Entry` 找回对应的 `Rule`。
///
/// # 🔴 为什么按「三字段全等」而不是按 `key`
///
/// `key` 只在组内唯一。两个不同 mapping 都可以有 `key = 1`。
/// 只比 `key` 会取到第一个匹配的规则，可能是完全不同的行为。
fn find_rule<'a>(rules: &'a [Rule], e: &Entry) -> Option<&'a Rule> {
    rules.iter().find(|r| {
        r.entry.match_type == e.match_type
            && r.entry.match_value == e.match_value
            && r.entry.key == e.key
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mapping(mt: &str, mv: &str, behaviors: &[&str]) -> Mapping {
        Mapping {
            match_type: mt.to_string(),
            match_value: mv.to_string(),
            entries: behaviors
                .iter()
                .map(|b| MappingEntry {
                    behavior: b.to_string(),
                    action: None,
                    action_value: None,
                    working_dir: None,
                    name: None,
                })
                .collect(),
        }
    }

    /// 🔴 未提供展开结果时，`action` 直通为 `behavior`。
    ///
    /// 与「无行为包」时的生成端一致（`behaviors.rs:157-163` 的 passthrough）。
    #[test]
    fn action_passes_through_to_behavior_when_not_expanded() {
        let ms = vec![mapping("textType", "url", &["open_url"])];
        let rules = expand_rules(&ms);
        assert_eq!(rules[0].action, "open_url");
    }

    /// 提供了展开结果时，`action` 用展开值，`behavior` 保留原值。
    ///
    /// 用户行为包场景：`behavior` 是包 ID，`action` 是包里的基础动作。
    #[test]
    fn expanded_action_overrides_behavior_but_behavior_is_kept() {
        let mut m = mapping("textType", "url", &["my_pack"]);
        m.entries[0].action = Some("open_url".to_string());
        let rules = expand_rules(&[m]);
        assert_eq!(rules[0].action, "open_url", "应用展开值");
        assert_eq!(rules[0].name, "my_pack", "name 回退用 behavior 而非 action");
    }

    #[test]
    fn expands_entries_in_config_order() {
        // 数组顺序 = 匹配优先级，不能被重排
        let ms = vec![
            mapping("textType", "url", &["open_url"]),
            mapping("textType", "path", &["open_path"]),
        ];
        let rules = expand_rules(&ms);
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[0].entry.match_value, "url");
        assert_eq!(rules[1].entry.match_value, "path");
    }

    #[test]
    fn keys_start_at_one_and_increment_within_a_mapping() {
        // 菜单按 1-9 选，key=0 按不出来
        let ms = vec![mapping(
            "textType",
            "url",
            &["open_url", "copy", "send_keys"],
        )];
        let rules = expand_rules(&ms);
        assert_eq!(rules[0].entry.key, 1);
        assert_eq!(rules[1].entry.key, 2);
        assert_eq!(rules[2].entry.key, 3);
    }

    #[test]
    fn unknown_match_type_drops_the_whole_mapping() {
        // 写错的 matchType 只让该 mapping 失效，不崩
        let ms = vec![
            mapping("nonsense", "x", &["a", "b"]),
            mapping("textType", "url", &["open_url"]),
        ];
        let rules = expand_rules(&ms);
        assert_eq!(rules.len(), 1, "未知类型的两条都不该进表");
        assert_eq!(rules[0].entry.match_value, "url");
    }

    #[test]
    fn missing_name_falls_back_to_action() {
        let ms = vec![mapping("textType", "url", &["open_url"])];
        let rules = expand_rules(&ms);
        assert_eq!(rules[0].name, "open_url");
    }

    #[test]
    fn production_config_shape_yields_four_rules() {
        // 实测的生产配置：4 个 mapping，每个 1 条
        let ms = vec![
            mapping("textType", "url", &["open_url"]),
            mapping("textType", "path", &["open_path"]),
            mapping("textType", "magnet", &["magnet_download"]),
            mapping("textType", "bilibili", &["open_bilibili"]),
        ];
        let rules = expand_rules(&ms);
        assert_eq!(rules.len(), 4);
        for r in &rules {
            assert_eq!(r.entry.key, 1, "每组只有一条，key 都是 1");
        }
    }

    #[test]
    fn production_config_decides_run_not_menu() {
        // 🔴 生产配置每组 1 条 ⇒ 永不弹菜单
        let ms = vec![mapping("textType", "url", &["open_url"])];
        let rules = expand_rules(&ms);
        match decide(&rules, SelectionKind::Text, "https://example.com") {
            Decision::Run(r) => assert_eq!(r.action, "open_url"),
            other => panic!("应为直接执行，实际 {other:?}"),
        }
    }

    #[test]
    fn two_entries_in_one_mapping_decides_menu() {
        // 用户加第二条就会走菜单
        let ms = vec![mapping("textType", "url", &["open_url", "copy"])];
        let rules = expand_rules(&ms);
        match decide(&rules, SelectionKind::Text, "https://example.com") {
            Decision::Menu(g) => {
                assert_eq!(g.len(), 2);
                assert_eq!(g[0].entry.key, 1);
                assert_eq!(g[1].entry.key, 2);
            }
            other => panic!("应为菜单，实际 {other:?}"),
        }
    }

    #[test]
    fn no_matching_rule_decides_no_match() {
        let ms = vec![mapping("textType", "bilibili", &["open_bilibili"])];
        let rules = expand_rules(&ms);
        assert_eq!(
            decide(&rules, SelectionKind::Text, "https://example.com"),
            Decision::NoMatch
        );
    }

    #[test]
    fn empty_config_decides_no_match() {
        assert_eq!(
            decide(&[], SelectionKind::Text, "anything"),
            Decision::NoMatch
        );
    }

    #[test]
    fn find_rule_compares_all_three_fields_not_just_key() {
        // 🔴 只比 key 会取到另一个 mapping 的规则
        let ms = vec![
            mapping("textType", "url", &["open_url"]),
            mapping("textType", "path", &["open_path"]),
        ];
        let rules = expand_rules(&ms);
        // 两个规则 key 都是 1，但 match_value 不同
        let path_entry = rules[1].entry.clone();
        let found = find_rule(&rules, &path_entry).unwrap();
        assert_eq!(
            found.action, "open_path",
            "不能因为 key 都是 1 就取到 open_url"
        );
    }
}
