//! 选中动作的分发核心：行序分组匹配（`bin/lib/rules/SelectedAction/Dispatch.ahk`）。
//!
//! # 这是什么
//!
//! 用户选中一段文字或几个文件，按主快捷键，系统要决定「该执行哪一条预设动作」。
//! 配置是一张扁平表，每行 8 列，**数组顺序就是优先级**。
//!
//! ```text
//! matchType  matchValue   key  behavior    action      actionValue  workingDir  name
//! textType   url          1    open_url    open_url    ""           ""          open_url
//! textType   url          2    copy        copy        ""           ""          copy
//! textType   bilibili     1    open_bili   open_url    "...%selected%"  ""     open_bilibili
//! fileExt    "txt,md"     1    open        activateOrRun ""         ""         open_file
//! ```
//!
//! # 分组规则（本模块唯一的核心）
//!
//! **连续且 `(matchType, matchValue)` 相同的行构成一个组**。
//!
//! 上面那张表分成三组：
//!
//! | 组 | 行 | key |
//! |---|---|---|
//! | 1 | `url` 两行 | 1, 2 |
//! | 2 | `bilibili` 一行 | 1 |
//! | 3 | `fileExt "txt,md"` 一行 | 1 |
//!
//! 组内 `key` 就是菜单序号（`Dispatch.ahk:33-38`）。
//!
//! # 为什么必须按「连续」而不是「相同就归一组」
//!
//! 因为配置允许**同一个 `(matchType, matchValue)` 出现在不连续的位置**：
//!
//! ```text
//! textType url      1  open_url
//! textType bilibili 1  open_bili
//! textType url      2  copy        ← 同一个 url，但不连续
//! ```
//!
//! 如果按「相同就合并」，第三行会被并进第一组，`url` 就变成一个 2 项菜单。
//! 而按连续分组，它是**独立的第三组**，永远匹配不到（因为前面已经有 `url` 组了）。
//!
//! 这不是理论情况 —— 用户改配置顺序就会造出来。AHK 的实现是连续分组
//! （`Dispatch.ahk:63` 的 `while` 只看 `entries[j+1]`），本模块必须一致。
//!
//! # 匹配优先级
//!
//! **首个匹配的组胜出，后面的组不再看**（`Dispatch.ahk:53` 注释「行序即优先级」）。
//! 所以用户把 `url` 放在 `bilibili` 前面时，bilibili 链接会命中 `url` 组 ——
//! 这是配置作者的排序责任，不是本模块的 bug。

use crate::selection::SelectionKind;
use crate::textmatch;

/// 一行配置（对应 AHK 的 8 列 entry）。
///
/// 只保留**分发决策**用得到的字段。`behavior` / `action` / `actionValue` /
/// `workingDir` / `name` 属于执行层，本模块不看。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// `"textType"` 或 `"fileExt"`。
    pub match_type: MatchType,
    /// 条件值：文本特征名（`"url"`/`"bilibili"`…）或后缀列表（`"txt,md"`）。
    pub match_value: String,
    /// 菜单序号（组内从 1 起）。
    pub key: u8,
}

/// 匹配类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchType {
    /// 内置文本特征（`textType`）。只认**文本**选中。
    TextType,
    /// 文件后缀（`fileExt`）。只认**文件**选中。
    FileExt,
}

impl MatchType {
    /// 从配置字符串解析。未知值返回 `None`（该行被跳过，不参与匹配）。
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "textType" => Some(Self::TextType),
            "fileExt" => Some(Self::FileExt),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::TextType => "textType",
            Self::FileExt => "fileExt",
        }
    }
}

/// 分组的判定结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dispatch {
    /// 没有组匹配 —— 调用方应提示「未识别的类型」。
    NoMatch,
    /// 恰好一组，且组内只有一条 —— **直接执行**，不弹菜单。
    Single(Entry),
    /// 一组多条 —— 弹菜单让用户按序号选。
    Menu(Vec<Entry>),
}

/// 按行序找出首个匹配组，并决定下一步。
///
/// # 参数
///
/// - `entries`：配置表，顺序即优先级
/// - `kind`：选中的种类（文本 / 文件）
/// - `content`：选中内容（文本正文，或换行分隔的路径列表）
///
/// # 与 AHK 的对应
///
/// `Dispatch.ahk:28-48` 的 `Trigger` 后半段 + `:56-76` 的 `_FirstMatch`。
/// 把两者合成一个函数：AHK 里 `Trigger` 只做「拿到组之后按长度分流」，
/// 那段没有独立测试价值，合并后调用方只需看一个返回值。
pub fn dispatch(entries: &[Entry], kind: SelectionKind, content: &str) -> Dispatch {
    dispatch_with_custom(
        entries,
        kind,
        content,
        &crate::custommatch::CustomMatchTable::new(),
    )
}

/// 同 [`dispatch`]，但带自定义匹配类型表（SA-12）。
pub fn dispatch_with_custom(
    entries: &[Entry],
    kind: SelectionKind,
    content: &str,
    custom: &crate::custommatch::CustomMatchTable,
) -> Dispatch {
    match first_match_with_custom(entries, kind, content, custom) {
        None => Dispatch::NoMatch,
        Some(group) => match group.len() {
            0 => Dispatch::NoMatch,
            1 => Dispatch::Single(group.into_iter().next().expect("长度已判定为 1")),
            _ => Dispatch::Menu(group),
        },
    }
}

/// 按行序找出首个匹配组（连续同 `(matchType, matchValue)` 的行）。
///
/// 返回 `None` 表示没有任何组匹配。返回的 `Vec` 永不为空。
pub fn first_match(entries: &[Entry], kind: SelectionKind, content: &str) -> Option<Vec<Entry>> {
    first_match_with_custom(
        entries,
        kind,
        content,
        &crate::custommatch::CustomMatchTable::new(),
    )
}

/// 同 [`first_match`]，但带自定义匹配类型表（SA-12）。
///
/// # 为什么单独一个函数而不是给 `first_match` 加参数
///
/// `first_match` 有 20 多个测试调用点。加一个 `&CustomMatchTable` 参数会让
/// 每个调用点都要写 `&CustomMatchTable::new()`，而绝大多数测试与自定义类型无关。
///
/// 生产路径（`kf-engine`）走本函数，把从配置装载的表传进来。
pub fn first_match_with_custom(
    entries: &[Entry],
    kind: SelectionKind,
    content: &str,
    custom: &crate::custommatch::CustomMatchTable,
) -> Option<Vec<Entry>> {
    let n = entries.len();
    let mut i = 0usize;

    while i < n {
        let mt = entries[i].match_type;
        let mv = &entries[i].match_value;

        // 向后扩张：只要下一行的 (matchType, matchValue) 与本组相同就并入
        let mut j = i;
        while j + 1 < n && entries[j + 1].match_type == mt && &entries[j + 1].match_value == mv {
            j += 1;
        }

        if matches_condition(mt, mv, kind, content, custom) {
            return Some(entries[i..=j].to_vec());
        }

        i = j + 1;
    }
    None
}

/// 单个组的条件判定（`Dispatch.ahk:84-106` 的 `_MatchCondition`）。
///
/// # 类型不匹配直接 false
///
/// `fileExt` 规则**只**对文件选中生效，`textType` 规则**只**对文本选中生效。
/// 这条看起来多余（内容对不上自然不匹配），但它挡住了「选中一段文字，
/// 文字恰好长得像 `txt`」这类误命中。
fn matches_condition(
    mt: MatchType,
    mv: &str,
    kind: SelectionKind,
    content: &str,
    custom: &crate::custommatch::CustomMatchTable,
) -> bool {
    // 🔴 SA-12（2026-11-29 审计）：`type:<id>` 是**自定义匹配类型引用**。
    //
    // # 不处理会怎样
    //
    // 用户在面板建一个自定义类型（比如「网盘链接」），把映射条件写成 `type:netdisk`。
    // AHK 能匹配；Rust 把 `type:netdisk` 当成未知特征值，`match_text_type` 返回
    // false ⇒ **该映射永远不命中**。用户配了却不生效，且没有任何提示。
    //
    // # 为什么在 `mt` 分派**之前**判
    //
    // 引用的 `kind` 来自表项（`text` 或 `file`），不由 `mt` 决定。
    // 例如 `matchType=fileExt` 但引用指向一个 `kind=text` 的定义时，
    // AHK 的 `Dispatch.ahk:90-102` 会按**表项的 kind** 走文本匹配。
    // 所以先解析引用，再按它自己的 kind 分派。
    if crate::custommatch::is_custom_match_ref(mv) {
        let Some(def) = crate::custommatch::resolve(custom, mv) else {
            // 引用不命中（未定义 / 空表）⇒ 一律不匹配。
            // AHK `:39` 注释：与 Go 端 `c==nil / ok=false` 同口径。
            return false;
        };
        return match def.kind.as_str() {
            "text" => {
                if kind != SelectionKind::Text {
                    return false;
                }
                crate::custommatch::match_rules(&def.rules, content)
            }
            "file" => {
                if kind != SelectionKind::File {
                    return false;
                }
                // 后缀列表用逗号拼接后交给现成的 `match_file_ext_list`，
                // 语义与 `Matching.ahk:125-` 的 `MatchFileExtList` 一致。
                match_file_ext_list(&def.exts.join(","), content)
            }
            // 未知 kind 不匹配（与 AHK 的 switch 无 default 一致）
            _ => false,
        };
    }

    match mt {
        MatchType::FileExt => {
            if kind != SelectionKind::File {
                return false;
            }
            match_file_ext_list(mv, content)
        }
        MatchType::TextType => {
            if kind != SelectionKind::Text {
                return false;
            }
            textmatch::match_text_type(mv, content)
        }
    }
}

/// 后缀列表匹配：`"txt,md"` 表示命中任一后缀即可。
///
/// # 语义（逐字对应 `Matching.ahk:132-149` 的 `MatchFileExtList`）
///
/// - 逗号分隔，逐项去空白、去前导点
/// - **大小写不敏感**（`.TXT` 与 `.txt` 同等）—— AHK 用 `AsciiLower`
/// - **遍历每一行**，任一行命中即返回 true
///
/// # 🔴 为什么必须遍历所有行（2026-11-30 修正）
///
/// 此前本函数**只取第一行**，并在测试里把它固化成了契约，理由写的是
/// 「否则同时选 a.txt + b.exe 会命中两条规则」。那个理由**不成立**：
///
/// `Dispatch.ahk:66-72` 的匹配是「按顺序逐条检查，**第一条命中就 return group**」，
/// 永远不会命中两条。所以「只看第一行」既没有解决它声称的问题，
/// 又引入了 AHK 没有的行为差异 ——
///
/// | 选中 | 规则 `exe` | AHK | 修正前的 Rust |
/// |---|---|---|---|
/// | `a.txt` + `b.exe` | `exe` | ✅ 命中（第二行是 exe） | ❌ 不命中（只看第一行） |
///
/// AHK 原文 `Matching.ahk:136`：`for line in StrSplit(content, "`n")` —— 逐行循环。
pub fn match_file_ext_list(list: &str, content: &str) -> bool {
    list.split(',')
        .map(|s| s.trim().trim_start_matches('.'))
        .filter(|s| !s.is_empty())
        .any(|candidate| {
            content.lines().any(|line| {
                extension_of(line.trim()).is_some_and(|ext| candidate.eq_ignore_ascii_case(ext))
            })
        })
}

/// 取路径的后缀（不含点）。无后缀返回 `None`。
fn extension_of(path: &str) -> Option<&str> {
    // 只看最后一段的文件名，避免 `C:\a.b\c` 这类目录名带点造成误判
    let name = path.rsplit(['\\', '/']).next().unwrap_or(path);
    let (stem, ext) = name.rsplit_once('.')?;
    // `.gitignore` 这类隐藏文件：点在最前，不算后缀
    if stem.is_empty() || ext.is_empty() {
        return None;
    }
    Some(ext)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(mt: MatchType, mv: &str, key: u8) -> Entry {
        Entry {
            match_type: mt,
            match_value: mv.to_string(),
            key,
        }
    }

    fn text(mv: &str, key: u8) -> Entry {
        e(MatchType::TextType, mv, key)
    }

    fn file(mv: &str, key: u8) -> Entry {
        e(MatchType::FileExt, mv, key)
    }

    #[test]
    fn skips_non_matching_group_and_finds_later_one() {
        // 🔴 这条是补的：「只看首组不循环」（i = j + 1 改成 break）最初**存活**过。
        //    原测试里要么首组就匹配，要么全都不匹配，没有一条覆盖「首组不匹配、次组匹配」。
        let entries = vec![text("bilibili", 1), text("url", 1)];
        let g = first_match(&entries, SelectionKind::Text, "https://example.com").unwrap();
        assert_eq!(
            g[0].match_value, "url",
            "应跳过 bilibili 组，命中后面的 url 组"
        );
    }

    #[test]
    fn skips_multiple_non_matching_groups() {
        // 三组，前两组都不匹配
        let entries = vec![text("bilibili", 1), text("magnet", 1), text("url", 1)];
        let g = first_match(&entries, SelectionKind::Text, "https://example.com").unwrap();
        assert_eq!(g[0].match_value, "url");
    }

    #[test]
    fn text_rule_on_file_selection_with_text_like_path() {
        // 文本门槛的真正价值：选中一个**路径字符串**作为文件时，
        // 不该被 textType 规则命中（即使那段文字看起来像 URL）
        let entries = vec![text("url", 1)];
        assert_eq!(
            dispatch(&entries, SelectionKind::File, "https://example.com"),
            Dispatch::NoMatch
        );
    }

    #[test]
    fn consecutive_same_condition_forms_one_group() {
        // 生产配置的真实形态：url 两条 → 一个 2 项菜单
        let entries = vec![text("url", 1), text("url", 2)];
        let d = dispatch(&entries, SelectionKind::Text, "https://example.com");
        match d {
            Dispatch::Menu(g) => {
                assert_eq!(g.len(), 2);
                assert_eq!(g[0].key, 1);
                assert_eq!(g[1].key, 2);
            }
            other => panic!("应为 2 项菜单，实际 {other:?}"),
        }
    }

    #[test]
    fn single_entry_group_executes_directly() {
        // 组内只有一条 → 不弹菜单，直接执行
        let entries = vec![text("url", 1)];
        assert_eq!(
            dispatch(&entries, SelectionKind::Text, "https://x.com"),
            Dispatch::Single(text("url", 1))
        );
    }

    #[test]
    fn non_consecutive_same_condition_is_a_separate_group() {
        // 🔴 本模块最容易被写错的地方。
        //    url / bilibili / url 三行：第三行是**独立组**，不是并进第一组。
        //    若按「相同就合并」实现，url 会变成 3 项菜单，行为完全不同。
        let entries = vec![text("url", 1), text("bilibili", 1), text("url", 2)];
        let g = first_match(&entries, SelectionKind::Text, "https://x.com").unwrap();
        assert_eq!(g.len(), 1, "首个 url 组只有一行，第三行不该被并进来");
    }

    #[test]
    fn first_matching_group_wins() {
        // 行序即优先级：url 在前时，bilibili 链接也会命中 url 组
        let entries = vec![text("url", 1), text("bilibili", 1)];
        let g = first_match(
            &entries,
            SelectionKind::Text,
            "https://www.bilibili.com/video/BV1xx411c7mD",
        )
        .unwrap();
        assert_eq!(g[0].match_value, "url", "行序优先，url 组先命中");
    }

    #[test]
    fn no_match_returns_none() {
        let entries = vec![text("bilibili", 1)];
        assert_eq!(
            dispatch(&entries, SelectionKind::Text, "https://example.com"),
            Dispatch::NoMatch
        );
    }

    #[test]
    fn empty_entries_is_no_match() {
        assert_eq!(
            dispatch(&[], SelectionKind::Text, "anything"),
            Dispatch::NoMatch
        );
    }

    #[test]
    fn text_rule_does_not_match_file_selection() {
        // 🔴 类型门槛：textType 规则只认文本选中
        let entries = vec![text("url", 1)];
        assert_eq!(
            dispatch(&entries, SelectionKind::File, "C:\\x.txt"),
            Dispatch::NoMatch,
            "选中文件时不该命中文本规则"
        );
    }

    #[test]
    fn file_rule_does_not_match_text_selection() {
        // 🔴 反向：fileExt 规则只认文件选中
        let entries = vec![file("txt", 1)];
        assert_eq!(
            dispatch(&entries, SelectionKind::Text, "hello.txt"),
            Dispatch::NoMatch,
            "选中文本时不该命中后缀规则"
        );
    }

    #[test]
    fn file_ext_matches_any_in_list() {
        assert!(match_file_ext_list("txt,md", "D:\\a\\b.md"));
        assert!(
            match_file_ext_list("txt, md", "D:\\a\\b.txt"),
            "逗号后空格要能处理"
        );
        assert!(!match_file_ext_list("txt,md", "D:\\a\\b.exe"));
    }

    #[test]
    fn file_ext_is_case_insensitive() {
        assert!(match_file_ext_list("txt", "D:\\A.TXT"));
        assert!(match_file_ext_list("TXT", "D:\\a.txt"));
    }

    #[test]
    fn file_ext_accepts_leading_dot_in_config() {
        // 配置里写 ".txt" 也应生效（用户可能这么写）
        assert!(match_file_ext_list(".txt", "D:\\a.txt"));
    }

    #[test]
    fn file_ext_scans_every_line_like_ahk() {
        // 🔴 逐行扫描，任一行命中即 true（`Matching.ahk:136` 的 for 循环）。
        //
        // 此前这里断言「只看第一行」，理由是「否则会命中两条规则」——
        // 但 `Dispatch.ahk:66-72` 第一条命中就 return，根本不会命中两条。
        // 那个断言把 AHK 没有的行为差异固化成了契约，2026-11-30 修正。
        assert!(match_file_ext_list("txt", "D:\\a.txt\nD:\\b.exe"));
        assert!(
            match_file_ext_list("exe", "D:\\a.txt\nD:\\b.exe"),
            "第二个文件是 exe，应当命中（AHK 逐行扫描）"
        );
        // 两行都不命中才返回 false
        assert!(!match_file_ext_list("md", "D:\\a.txt\nD:\\b.exe"));
        // 中间行命中也要算
        assert!(match_file_ext_list(
            "png",
            "D:\\a.txt\nD:\\b.png\nD:\\c.exe"
        ));
    }

    #[test]
    fn extension_of_handles_edge_cases() {
        assert_eq!(extension_of("D:\\a\\b.txt"), Some("txt"));
        assert_eq!(extension_of("b.md"), Some("md"));
        assert_eq!(extension_of("noext"), None);
        assert_eq!(extension_of(".gitignore"), None, "隐藏文件不算后缀");
        assert_eq!(extension_of("trailing."), None, "末尾点无后缀");
    }

    #[test]
    fn extension_of_ignores_dots_in_directory_names() {
        // 🔴 `C:\my.folder\file` 不该被判成后缀 `folder\\file`
        assert_eq!(extension_of("C:\\my.folder\\file"), None);
        assert_eq!(extension_of("C:\\my.folder\\file.txt"), Some("txt"));
    }

    #[test]
    fn match_type_round_trips() {
        assert_eq!(MatchType::parse("textType"), Some(MatchType::TextType));
        assert_eq!(MatchType::parse("fileExt"), Some(MatchType::FileExt));
        assert_eq!(MatchType::parse("unknown"), None);
        for t in [MatchType::TextType, MatchType::FileExt] {
            assert_eq!(MatchType::parse(t.as_str()), Some(t));
        }
    }

    // ── SA-12：自定义匹配类型引用

    /// 建一个「网盘链接」类型的表。
    fn netdisk_table() -> crate::custommatch::CustomMatchTable {
        use crate::custommatch::{CustomMatchType, CustomRule};
        let mut t = crate::custommatch::CustomMatchTable::new();
        t.insert(
            "netdisk".into(),
            CustomMatchType {
                kind: "text".into(),
                rules: vec![CustomRule {
                    op: "prefix".into(),
                    value: "https://pan.".into(),
                }],
                exts: Vec::new(),
            },
        );
        t
    }

    fn ref_entry(key: u8) -> Entry {
        Entry {
            match_type: MatchType::TextType,
            match_value: "type:netdisk".into(),
            key,
        }
    }

    /// 🔴 端到端：`type:netdisk` 在**分发层**真正生效。
    ///
    /// 修复前 `type:netdisk` 会被 `match_text_type` 当成未知特征值 ⇒ 恒 false
    /// ⇒ 该映射永远不命中。
    #[test]
    fn custom_ref_matches_through_dispatch() {
        let entries = vec![ref_entry(1)];
        let t = netdisk_table();
        let d = dispatch_with_custom(&entries, SelectionKind::Text, "https://pan.baidu.com/x", &t);
        assert!(
            matches!(d, Dispatch::Single(_)),
            "命中自定义类型应直接执行，实际 {d:?}"
        );
    }

    /// 引用不命中（内容不符）⇒ NoMatch。
    #[test]
    fn custom_ref_misses_when_content_does_not_match() {
        let entries = vec![ref_entry(1)];
        let t = netdisk_table();
        let d = dispatch_with_custom(&entries, SelectionKind::Text, "just text", &t);
        assert!(matches!(d, Dispatch::NoMatch), "实际 {d:?}");
    }

    /// 🔴 空表时引用**一律不命中**（AHK `:39` 的 `c==nil` 同口径）。
    ///
    /// 这条锁的是「未定义的类型不该意外匹配任何东西」。
    #[test]
    fn custom_ref_with_empty_table_never_matches() {
        let entries = vec![ref_entry(1)];
        let empty = crate::custommatch::CustomMatchTable::new();
        let d = dispatch_with_custom(
            &entries,
            SelectionKind::Text,
            "https://pan.baidu.com/x",
            &empty,
        );
        assert!(matches!(d, Dispatch::NoMatch), "空表 ⇒ 不命中，实际 {d:?}");
    }

    /// 引用指向 `kind=text` 但选中是文件 ⇒ 不命中。
    #[test]
    fn custom_text_ref_does_not_match_file_selection() {
        let entries = vec![ref_entry(1)];
        let t = netdisk_table();
        let d = dispatch_with_custom(&entries, SelectionKind::File, "https://pan.baidu.com/x", &t);
        assert!(
            matches!(d, Dispatch::NoMatch),
            "文本类型不匹配文件选中，实际 {d:?}"
        );
    }

    /// 引用指向 `kind=file` 时按后缀匹配。
    #[test]
    fn custom_file_ref_matches_by_extension() {
        use crate::custommatch::CustomMatchType;
        let mut t = crate::custommatch::CustomMatchTable::new();
        t.insert(
            "archive".into(),
            CustomMatchType {
                kind: "file".into(),
                rules: Vec::new(),
                exts: vec!["zip".into(), "7z".into()],
            },
        );
        let entries = vec![Entry {
            match_type: MatchType::FileExt,
            match_value: "type:archive".into(),
            key: 1,
        }];
        let d = dispatch_with_custom(&entries, SelectionKind::File, "D:\\a\\b.zip", &t);
        assert!(matches!(d, Dispatch::Single(_)), "zip 应命中，实际 {d:?}");

        let d2 = dispatch_with_custom(&entries, SelectionKind::File, "D:\\a\\b.txt", &t);
        assert!(matches!(d2, Dispatch::NoMatch), "txt 不命中，实际 {d2:?}");
    }

    /// 不带自定义表的老接口行为不变（回归保护）。
    ///
    /// 用 `url` 特征匹配一个 URL —— 与 `first_matching_group_wins` 里
    /// 已验证的用法一致，确保这条回归测试本身是有效的。
    #[test]
    fn plain_dispatch_is_unaffected_by_custom_types() {
        let entries = vec![text("url", 1)];
        let d = dispatch(&entries, SelectionKind::Text, "https://example.com/x");
        assert!(
            matches!(d, Dispatch::Single(_)),
            "内置 textType 不受影响，实际 {d:?}"
        );
    }
}
