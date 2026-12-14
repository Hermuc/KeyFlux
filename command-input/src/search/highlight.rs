//! 匹配片段高亮（**纯函数，零 Win32**）。
//!
//! ## 为什么在命令框本地算，而不是让 Everything 返高亮
//!
//! Everything 的 IPC3 有 `FORMAT|HIGHLIGHT` 标志（`query.rs:52` 的
//! `PREQUEST_FORMATTED`），返回的字符串里用控制字符标记命中段。
//! 但**那套标记的具体格式没有可依据的权威文档**，靠猜实现等于
//! 「看起来对、边界错」。而命令框**本来就知道检索词**（`FrameState.text`），
//! 自己找子串即可 —— 这也是 Flow Launcher 的做法
//! （它的 `FuzzySearch(...).MatchData` 同样是客户端算，见 `ResultManager.cs:149`）。
//!
//! ## 口径
//!
//! - **大小写不敏感**（与 Everything 的默认行为一致）；
//! - 返回的是**字符索引**区间（不是字节！中文按字符算）；
//! - 多个不重叠命中全部返回，按出现顺序；
//! - 检索词为空 / 无命中 → 空 Vec。

/// 一段高亮区间：`[start, end)`，单位是**字符**下标。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

/// 在 `text` 里找出 `query` 的全部出现位置（大小写不敏感、不重叠）。
///
/// # 例
///
/// ```text
/// spans("KeyFlux.exe", "keyflux") → [Span{0,7}]
/// spans("config.json", "cfg")   → []            (不连续，不匹配)
/// spans("测试文件.txt", "文件")   → [Span{2,4}]     (字符下标，不是字节)
/// ```
/// 🔴 Everything 按**空格分词 AND**（`ipc/query.rs` 的 `FLAG_IGNORE_*` + 分词），
///   所以 `keyflux source` 会命中 `source-keyflux.txt`。
///   本函数原本按整串精确匹配，这种情况返回空 —— 用户看到「搜到了却不亮」，
///   而高亮的目的正是回答「为什么这条被搜到」（2026-12-05 审查发现）。
///
///   改成逐词匹配后合并区间。**仍未支持** Everything 的
///   `FLAG_IGNORE_PUNCTUATION` / `FLAG_IGNORE_WHITESPACE`：
///   `we-sync` 命中 `wesync`、`myconfig` 命中 `my.config.json` 这类
///   「忽略标点/空白」的模糊匹配需要按字符逐位对齐，实现复杂度与
///   错位风险都高（错位高亮比不高亮更糟），故留作已知限制。
pub fn spans(text: &str, query: &str) -> Vec<Span> {
    let q = query.trim();
    if q.is_empty() || text.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<Span> = Vec::new();
    for word in q.split_whitespace() {
        out.extend(spans_one(text, word));
    }
    merge_overlapping(&mut out);
    out
}

/// 单个词的精确子串匹配（不重叠）。
fn spans_one(text: &str, word: &str) -> Vec<Span> {
    // 统一小写后按字符收集：这样下标天然是**字符**下标。
    // 注意 `to_lowercase` 可能改变字符数（如 İ → i̇），
    // 为保证下标与原文一致，这里只对 ASCII 做大小写折叠，
    // 非 ASCII 原样比较 —— 中文没有大小写，不受影响。
    let hay: Vec<char> = text.chars().map(fold_ascii).collect();
    let needle: Vec<char> = word.chars().map(fold_ascii).collect();
    if needle.is_empty() || needle.len() > hay.len() {
        return Vec::new();
    }

    let mut out = Vec::new();
    let mut i = 0usize;
    while i + needle.len() <= hay.len() {
        if hay[i..i + needle.len()] == needle[..] {
            out.push(Span {
                start: i,
                end: i + needle.len(),
            });
            i += needle.len(); // 不重叠：跳过整个命中段
        } else {
            i += 1;
        }
    }
    out
}

/// 合并**重叠**的区间（多词匹配可能产生重叠）。
///
/// 🔴 只合并真正重叠（`s.start < last.end`），**相接不合并**：
///   `aaaa` 配 `aa` 原本产出 `[0,2]` 与 `[2,4]` 两个区间，
///   合并成 `[0,4]` 虽然视觉等价，但会破坏「同一词的多次出现各自成段」
///   这条既有语义（且被 `multiple_occurrences_are_non_overlapping` 守护）。
fn merge_overlapping(spans: &mut Vec<Span>) {
    if spans.len() <= 1 {
        return;
    }
    spans.sort_by_key(|s| s.start);
    let mut merged: Vec<Span> = Vec::with_capacity(spans.len());
    for s in spans.iter() {
        if let Some(last) = merged.last_mut() {
            if s.start < last.end {
                last.end = last.end.max(s.end);
                continue;
            }
        }
        merged.push(*s);
    }
    *spans = merged;
}

/// 仅对 ASCII 字母做小写折叠，其余字符原样返回。
///
/// 为什么要限制 ASCII：`char::to_lowercase` 对某些字符会展开成多个字符
/// （`İ` U+0130 → `i` + U+0307），那会让字符数变化、下标与原文错位，
/// 高亮就会画到错误的位置上。
fn fold_ascii(c: char) -> char {
    if c.is_ascii_uppercase() {
        c.to_ascii_lowercase()
    } else {
        c
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_prefix_case_insensitively() {
        assert_eq!(
            spans("KeyFlux.exe", "keyflux"),
            vec![Span { start: 0, end: 7 }]
        );
        assert_eq!(
            spans("keyflux.exe", "KEYFLUX"),
            vec![Span { start: 0, end: 7 }]
        );
    }

    #[test]
    fn finds_infix() {
        assert_eq!(
            spans("my-config.json", "config"),
            vec![Span { start: 3, end: 9 }]
        );
    }

    #[test]
    fn no_match_returns_empty() {
        assert!(spans("config.json", "cfg").is_empty(), "不连续不算命中");
        assert!(spans("abc", "xyz").is_empty());
    }

    #[test]
    fn empty_query_or_text() {
        assert!(spans("abc", "").is_empty());
        assert!(spans("abc", "   ").is_empty());
        assert!(spans("", "a").is_empty());
    }

    /// 🔴 中文必须按**字符**下标，不是字节。
    #[test]
    fn cjk_uses_char_indices() {
        // "测试文件.txt"：测(0) 试(1) 文(2) 件(3) .(4) t(5) x(6) t(7)
        assert_eq!(
            spans("测试文件.txt", "文件"),
            vec![Span { start: 2, end: 4 }]
        );
    }

    #[test]
    fn multiple_occurrences_are_non_overlapping() {
        assert_eq!(
            spans("aaaa", "aa"),
            vec![Span { start: 0, end: 2 }, Span { start: 2, end: 4 }]
        );
    }

    #[test]
    fn query_is_trimmed() {
        assert_eq!(spans("abc", "  b  "), vec![Span { start: 1, end: 2 }]);
    }

    /// 🔴 空格分词 AND：Everything 命中 `source-keyflux.txt` 的两个词都要亮。
    ///
    /// `source` = 0..6，`keyflux` = 7..14 —— 中间隔着连字符（索引 6），
    /// **不相接也不重叠**，所以保持两个区间（连字符不该被高亮）。
    #[test]
    fn multi_word_query_highlights_each_word() {
        assert_eq!(
            spans("source-keyflux.txt", "keyflux source"),
            vec![Span { start: 0, end: 6 }, Span { start: 7, end: 14 }],
            "两个词各自成段"
        );
    }

    /// 不相接的多词保持各自区间。
    #[test]
    fn multi_word_query_keeps_disjoint_spans() {
        assert_eq!(
            spans("keyflux_and_source.txt", "keyflux source"),
            vec![Span { start: 0, end: 7 }, Span { start: 12, end: 18 }],
            "两段不相接，应各自保留"
        );
    }

    /// 展开型小写（İ）不得让下标错位。
    #[test]
    fn expanding_lowercase_does_not_shift_indices() {
        // 只折叠 ASCII，İ 原样保留 → 长度不变。
        let s = spans("İabc", "abc");
        assert_eq!(
            s,
            vec![Span { start: 1, end: 4 }],
            "İ 占 1 个字符，下标不能偏移"
        );
    }
}
