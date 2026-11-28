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
    match first_match(entries, kind, content) {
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

        if matches_condition(mt, mv, kind, content) {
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
fn matches_condition(mt: MatchType, mv: &str, kind: SelectionKind, content: &str) -> bool {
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
/// # 语义（对应 `Matching.ahk` 的 `MatchFileExtList`）
///
/// - 逗号分隔，逐项去空白
/// - **大小写不敏感**（`.TXT` 与 `.txt` 同等）
/// - 取**第一行**路径的后缀（多选时看第一个文件）
/// - 后缀带不带前导点都接受
///
/// # 为什么只取第一行
///
/// 多选文件时，AHK 的语义是「看第一个文件的后缀决定整组规则」
/// （`Matching.ahk` 的实现即如此）。若改成「任一文件命中即算」，
/// 用户同时选 `a.txt` 和 `b.exe` 会同时命中两条规则，行为不可预测。
pub fn match_file_ext_list(list: &str, content: &str) -> bool {
    let first = content.lines().next().unwrap_or("").trim();
    if first.is_empty() {
        return false;
    }
    let Some(ext) = extension_of(first) else {
        return false;
    };

    list.split(',')
        .map(|s| s.trim().trim_start_matches('.'))
        .filter(|s| !s.is_empty())
        .any(|candidate| candidate.eq_ignore_ascii_case(ext))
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
    fn file_ext_uses_first_line_only() {
        // 🔴 多选时只看第一个文件：否则同时选 a.txt + b.exe 会命中两条规则
        assert!(match_file_ext_list("txt", "D:\\a.txt\nD:\\b.exe"));
        assert!(
            !match_file_ext_list("exe", "D:\\a.txt\nD:\\b.exe"),
            "第二个文件的后缀不该参与判定"
        );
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
}
