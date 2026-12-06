//! 历史条目的显示格式化（给命令框候选或浮层用）。
//!
//! 纯函数，不依赖任何 UI 类型。输出的两栏对应 KFR3 的 `title` / `sub`。

use super::model::{ClipItem, SubKind};

/// 标题最大显示字符数（按 Unicode 标量，不是字节）。
pub const TITLE_MAX_CHARS: usize = 80;

/// 副标题里时间之后最多再带多少个字符的预览。
const SUB_PREVIEW_CHARS: usize = 60;

/// 把条目渲染成 `(title, sub)` 两栏。
///
/// - `title`：单行化的正文摘要（换行折成空格）；
/// - `sub`：`<相对时间> · <类型>`，类型为普通文本时省略。
pub fn row(item: &ClipItem, now: i64) -> (String, String) {
    let title = one_line(&item.text, TITLE_MAX_CHARS);
    let mut sub = relative_time(item.updated.max(item.created), now);
    if let Some(kind) = item.sub {
        sub.push_str(" · ");
        sub.push_str(sub_kind_label(kind));
    }
    if item.pinned {
        sub.insert_str(0, "📌 ");
    }
    if item.count > 1 {
        sub.push_str(&format!(" · ×{}", item.count));
    }
    (title, sub)
}

/// 把多行文本压成单行并截断。
/// # 长度语义
///
/// `max_chars` 是**内容字符数上限**，不含末尾的省略号：
/// 截断时输出 `max_chars` 个内容字符 + `…`，总共 `max_chars + 1` 个字符。
///
/// 这是刻意的（原测试 `one_line("abcdef", 3) == "abc…"` 已固化该语义）：
/// 用户看到的是「3 个字符的内容，说明后面还有」，比「2 个字符 + 省略号」
/// 多保留了 50% 的有效信息。调用方若需严格限宽，自己再留 1 个字符位。
pub fn one_line(text: &str, max_chars: usize) -> String {
    // 🔴 max_chars = 0 必须返回空串。
    //    不加这条会走进截断分支直接 push '…'，返回一个只有省略号的字符串 ——
    //    0 个内容字符不该产生任何可见内容（实测发现：返回 1 字符 "…"）。
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(text.len().min(max_chars * 4));
    let mut count = 0usize;
    let mut last_was_space = false;
    for c in text.chars() {
        if count >= max_chars {
            out.push('…');
            break;
        }
        let c = if c == '\n' || c == '\r' || c == '\t' {
            ' '
        } else {
            c
        };
        if c == ' ' {
            if last_was_space {
                continue;
            }
            last_was_space = true;
        } else {
            last_was_space = false;
        }
        out.push(c);
        count += 1;
    }
    out.trim().to_string()
}

/// 副标题里的一段预览（用于需要显示更多上下文时）。
pub fn preview(text: &str) -> String {
    one_line(text, SUB_PREVIEW_CHARS)
}

/// 相对时间：刚刚 / N 分钟前 / N 小时前 / N 天前 / YYYY-MM-DD。
pub fn relative_time(ts: i64, now: i64) -> String {
    let delta = now.saturating_sub(ts);
    if delta < 0 {
        // 时钟回拨：不显示"未来"，退化成绝对日期
        return absolute_date(ts);
    }
    match delta {
        0..=59 => "刚刚".to_string(),
        60..=3599 => format!("{} 分钟前", delta / 60),
        3600..=86399 => format!("{} 小时前", delta / 3600),
        86400..=2_591_999 => format!("{} 天前", delta / 86400),
        _ => absolute_date(ts),
    }
}

/// 把 unix 秒格式化成 `YYYY-MM-DD`。
///
/// 自己算而不是引 chrono：KeyFlux 没有该依赖，而这里只需要日期。
pub fn absolute_date(ts: i64) -> String {
    let days = ts.div_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Howard Hinnant 的 `civil_from_days` 算法（公历，1970-01-01 起算）。
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// 子类型的中文标签。
pub fn sub_kind_label(kind: SubKind) -> &'static str {
    match kind {
        SubKind::Url => "链接",
        SubKind::Email => "邮箱",
        SubKind::Color => "颜色",
        SubKind::Path => "路径",
        SubKind::Code => "代码",
        // 来自更新版本的子类型：本版本不认识，按普通文本展示。
        SubKind::Unknown => "文本",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_line_collapses_whitespace_and_truncates() {
        assert_eq!(one_line("a\n\nb\tc", 80), "a b c");
        assert_eq!(one_line("abcdef", 3), "abc…");
        // 中文按字符截断，不是字节
        assert_eq!(one_line("中文内容很长", 3), "中文内…");
    }

    #[test]
    fn relative_time_buckets() {
        let now = 1_000_000i64;
        assert_eq!(relative_time(now, now), "刚刚");
        assert_eq!(relative_time(now - 90, now), "1 分钟前");
        assert_eq!(relative_time(now - 7200, now), "2 小时前");
        assert_eq!(relative_time(now - 86400 * 3, now), "3 天前");
    }

    #[test]
    fn relative_time_future_falls_back_to_date() {
        // 时钟回拨不该显示"未来"
        assert!(relative_time(2_000_000, 1_000_000).contains('-'));
    }

    #[test]
    fn absolute_date_known_values() {
        assert_eq!(absolute_date(0), "1970-01-01");
        assert_eq!(absolute_date(1_700_000_000), "2023-11-14");
        assert_eq!(absolute_date(1_796_348_433), "2026-12-04");
    }

    #[test]
    fn row_shows_pin_and_count() {
        let mut it = ClipItem::new(1, "hello", 1_000_000);
        it.pinned = true;
        it.count = 3;
        let (title, sub) = row(&it, 1_000_000);
        assert_eq!(title, "hello");
        assert!(sub.contains("📌"));
        assert!(sub.contains("×3"));
    }

    #[test]
    fn row_marks_sub_kind() {
        let mut it = ClipItem::new(1, "https://a.com", 1_000_000);
        it.sub = Some(SubKind::Url);
        let (_, sub) = row(&it, 1_000_000);
        assert!(sub.contains("链接"));
    }

    /// 守护（2026-12-04 实测发现）：`max_chars = 0` 必须返回空串。
    ///
    /// 症状（修复前）：返回一个只有省略号的字符串 `…` ——
    /// 0 个内容字符不该产生任何可见内容。
    ///
    /// 注意不要误改「超长时输出 max_chars + 1 个字符」的语义：
    /// 原测试 `one_line("abcdef", 3) == "abc…"` 已固化它，
    /// 且这是刻意的（多保留 1 个有效字符）。
    #[test]
    fn one_line_zero_max_is_empty() {
        assert_eq!(one_line("hello", 0), "");
        assert_eq!(one_line("中文", 0), "");
        assert_eq!(one_line("", 0), "");
    }
}
