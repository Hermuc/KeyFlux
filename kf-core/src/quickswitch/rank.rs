//! 文件夹排序与相对时间。移植自 `FolderRanker.ahk`（142 行）。
//!
//! # 评分公式（照抄 AHK）
//!
//! ```text
//! score = 2.0 * e^(-age/半衰期) + 0.5 * ln(1+次数) + 上下文加权
//! ```
//!
//! - **最近性** `e^(-age/半衰期)`：指数衰减，半衰期 3 天
//! - **频率** `ln(1+次数)`：取对数抑制长尾（访问 100 次不该比 10 次强 10 倍）
//! - **上下文**：路径等于当前 Explorer 目录时 +6.0（强烈优先，用户大概率想去同一个地方）
//!
//! # 总序必须确定
//!
//! AHK 注释写明：「总序 = (score 降序, path 升序, lastAccess 降序), 与输入遍历顺序无关，
//! 因此同一输入两次调用输出逐字节一致」。
//!
//! 🔴 这很重要：不确定的排序会让 UI 每次刷新时列表跳动。

use super::history::{Entry, Store};

/// 索引衰减半衰期（秒）：3 天。
///
/// 越大越「怀旧」，越小越「健忘」。
pub const HALF_LIFE_SEC: f64 = 3.0 * 86400.0;

/// 当前 Explorer 目录的加权值。
///
/// 6.0 远大于 `2*recency + 0.5*freq` 的典型值（约 0~2.5），
/// 所以「就在当前目录」的条目几乎必然排第一。
pub const EXPLORER_BOOST: f64 = 6.0;

/// 一个候选。
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub path: String,
    pub count: u64,
    pub last_access: i64,
    pub score: f64,
    /// 相对时间文案（「刚刚」/「5 分钟前」/「昨天」/「11-28」）。
    pub relative_time: String,
    /// 是否来自收藏（置顶显示）。
    pub favorite: bool,
    /// 是否来自「当前已打开的文件夹」（置顶显示）。
    pub opened: bool,
}

/// 相对时间的文案来源。
///
/// AHK 走 `translation.ahk`（文案真源）。这里注入而不是硬编码，
/// 便于测试用固定文案断言，也便于将来接真正的翻译表。
pub trait TimeText {
    fn just_now(&self) -> String;
    /// `%d` 会被替换成分钟数。
    fn minutes_ago(&self, n: i64) -> String;
    /// `%d` 会被替换成小时数。
    fn hours_ago(&self, n: i64) -> String;
    fn yesterday(&self) -> String;
}

/// 默认中文文案（与生产 `translation.ahk` 一致）。
pub struct ZhText;

impl TimeText for ZhText {
    fn just_now(&self) -> String {
        "刚刚".into()
    }
    fn minutes_ago(&self, n: i64) -> String {
        format!("{n} 分钟前")
    }
    fn hours_ago(&self, n: i64) -> String {
        format!("{n} 小时前")
    }
    fn yesterday(&self) -> String {
        "昨天".into()
    }
}

/// 按界面语言取相对时间文案（接 `crate::translation` 的 `qs_time_*` 键）。
pub struct LocalizedText<'a> {
    pub translation: &'a crate::translation::Translation,
}

impl TimeText for LocalizedText<'_> {
    fn just_now(&self) -> String {
        self.translation
            .get("qs_time_just_now")
            .unwrap_or("just now")
            .to_string()
    }
    fn minutes_ago(&self, n: i64) -> String {
        self.translation
            .get_with("qs_time_min_ago", &n.to_string())
            .unwrap_or_else(|| format!("{n} min ago"))
    }
    fn hours_ago(&self, n: i64) -> String {
        self.translation
            .get_with("qs_time_hour_ago", &n.to_string())
            .unwrap_or_else(|| format!("{n} h ago"))
    }
    fn yesterday(&self) -> String {
        self.translation
            .get("qs_time_yesterday")
            .unwrap_or("yesterday")
            .to_string()
    }
}

/// 相对时间文案。
///
/// 对应 `RankRelativeTime`：
///
/// | 距今 | 文案 |
/// |---|---|
/// | < 60 秒 | 刚刚 |
/// | < 1 小时 | N 分钟前 |
/// | < 1 天 | N 小时前 |
/// | < 2 天 | 昨天 |
/// | 更久 | MM-dd |
///
/// `fmt_month_day` 负责最后那种（`MM-dd`）。AHK 用 `FormatTime(stamp, "MM-dd")`，
/// 需要本地时区换算；Rust 侧由调用方传入已格式化好的字符串，避免在这里引入时区依赖。
pub fn relative_time<T: TimeText>(
    last_access: i64,
    now: i64,
    text: &T,
    fmt_month_day: impl Fn(i64) -> String,
) -> String {
    let d = (now - last_access).max(0);
    if d < 60 {
        return text.just_now();
    }
    if d < 3600 {
        return text.minutes_ago(d / 60);
    }
    if d < 86400 {
        return text.hours_ago(d / 3600);
    }
    if d < 172800 {
        return text.yesterday();
    }
    fmt_month_day(last_access)
}

/// 构建候选列表（未排序）。
///
/// 对应 `RankBuildCandidates`。
pub fn build_candidates(
    store: &Store,
    now: i64,
    explorer_dir: Option<&str>,
    text: &impl TimeText,
    fmt_month_day: impl Fn(i64) -> String,
) -> Vec<Candidate> {
    store
        .iter()
        .filter(|(p, _)| !p.is_empty())
        .map(|(path, Entry { count, last_access })| {
            let age = (now - last_access).max(0) as f64;
            let recency = (-age / HALF_LIFE_SEC).exp();
            let freq = (1.0 + *count as f64).ln();
            let boost = match explorer_dir {
                Some(dir) if !dir.is_empty() && path.to_lowercase() == dir.to_lowercase() => {
                    EXPLORER_BOOST
                }
                _ => 0.0,
            };
            Candidate {
                path: path.clone(),
                count: *count,
                last_access: *last_access,
                score: 2.0 * recency + 0.5 * freq + boost,
                relative_time: relative_time(*last_access, now, text, &fmt_month_day),
                favorite: false,
                opened: false,
            }
        })
        .collect()
}

/// 推荐排序：score 降序 → path 升序 → lastAccess 降序。
///
/// 对应 `RankRecent`。
pub fn rank_recent(
    store: &Store,
    explorer_dir: Option<&str>,
    now: i64,
    text: &impl TimeText,
    fmt_month_day: impl Fn(i64) -> String,
) -> Vec<Candidate> {
    let mut list = build_candidates(store, now, explorer_dir, text, fmt_month_day);
    list.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| b.last_access.cmp(&a.last_access))
    });
    list
}

/// 历史排序：纯 lastAccess 降序 → path 升序，**不加** Explorer 加权。
///
/// 对应 `RankByTime`。历史模式的语义就是「按时间」，混入上下文加权会让它名不副实。
pub fn rank_by_time(
    store: &Store,
    now: i64,
    text: &impl TimeText,
    fmt_month_day: impl Fn(i64) -> String,
) -> Vec<Candidate> {
    let mut list = build_candidates(store, now, None, text, fmt_month_day);
    list.sort_by(|a, b| {
        b.last_access
            .cmp(&a.last_access)
            .then_with(|| a.path.cmp(&b.path))
    });
    list
}

/// 组装浮层候选：**收藏**与**当前已打开的文件夹**置顶，其后是历史推荐。
///
/// - 去重大小写不敏感（Windows 路径语义）；
/// - 收藏项无论是否在历史里都会出现（`count = 0`，`score = 0`）；
/// - 已打开文件夹排在最前（收藏之后），并标记 `opened`；
/// - 排除前缀在调用方先过滤（此处只做合并）。
pub fn compose_candidates(
    store: &Store,
    favorites: &[String],
    opened_dirs: &[String],
    explorer_dir: Option<&str>,
    now: i64,
    text: &impl TimeText,
    fmt_month_day: impl Fn(i64) -> String + Copy,
) -> Vec<Candidate> {
    let ranked = rank_recent(store, explorer_dir, now, text, fmt_month_day);
    let mut out: Vec<Candidate> = Vec::new();
    let mut seen: Vec<String> = Vec::new();

    for fav in favorites {
        let p = fav.trim();
        if p.is_empty() || seen.iter().any(|s| s == &p.to_lowercase()) {
            continue;
        }
        seen.push(p.to_lowercase());
        let from_hist = ranked
            .iter()
            .find(|c| c.path.to_lowercase() == p.to_lowercase());
        out.push(match from_hist {
            Some(c) => Candidate {
                favorite: true,
                ..c.clone()
            },
            None => Candidate {
                path: p.to_string(),
                count: 0,
                last_access: 0,
                score: 0.0,
                relative_time: String::new(),
                favorite: true,
                opened: false,
            },
        });
    }

    for dir in opened_dirs {
        let p = dir.trim();
        if p.is_empty() || seen.iter().any(|s| s == &p.to_lowercase()) {
            continue;
        }
        seen.push(p.to_lowercase());
        let from_hist = ranked
            .iter()
            .find(|c| c.path.to_lowercase() == p.to_lowercase());
        out.push(match from_hist {
            Some(c) => Candidate {
                opened: true,
                ..c.clone()
            },
            None => Candidate {
                path: p.to_string(),
                count: 0,
                last_access: 0,
                score: 0.0,
                relative_time: String::new(),
                favorite: false,
                opened: true,
            },
        });
    }

    for c in ranked {
        if seen.iter().any(|s| s == &c.path.to_lowercase()) {
            continue;
        }
        seen.push(c.path.to_lowercase());
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store_of(items: &[(&str, u64, i64)]) -> Store {
        items
            .iter()
            .map(|(p, c, t)| {
                (
                    p.to_string(),
                    Entry {
                        count: *c,
                        last_access: *t,
                    },
                )
            })
            .collect()
    }

    fn md(ts: i64) -> String {
        format!("MD{ts}")
    }

    #[test]
    fn just_now_under_a_minute() {
        assert_eq!(relative_time(1000, 1059, &ZhText, md), "刚刚");
    }

    #[test]
    fn minutes_hours_yesterday() {
        assert_eq!(relative_time(0, 120, &ZhText, md), "2 分钟前");
        assert_eq!(relative_time(0, 7200, &ZhText, md), "2 小时前");
        assert_eq!(relative_time(0, 90000, &ZhText, md), "昨天");
    }

    #[test]
    fn older_than_two_days_uses_month_day() {
        assert_eq!(relative_time(500, 500 + 200000, &ZhText, md), "MD500");
    }

    /// 未来时间（时钟回拨）当作「刚刚」，不产生负数。
    #[test]
    fn future_timestamp_clamps_to_just_now() {
        assert_eq!(relative_time(2000, 1000, &ZhText, md), "刚刚");
    }

    /// 最近的排最前。
    #[test]
    fn recent_wins() {
        let s = store_of(&[("old", 1, 0), ("new", 1, 1000)]);
        let r = rank_recent(&s, None, 1000, &ZhText, md);
        assert_eq!(r[0].path, "new");
    }

    /// 次数多在同龄时更靠前（频率项）。
    #[test]
    fn frequency_breaks_ties_at_equal_recency() {
        let s = store_of(&[("few", 1, 1000), ("many", 50, 1000)]);
        let r = rank_recent(&s, None, 1000, &ZhText, md);
        assert_eq!(r[0].path, "many");
    }

    /// 🔴 当前 Explorer 目录几乎必然排第一（+6.0 远大于其他项）。
    #[test]
    fn explorer_dir_gets_a_strong_boost() {
        // old 很旧但就是当前目录；new 很新但不在当前目录
        let s = store_of(&[("old", 1, 0), ("new", 1, 999_000)]);
        let r = rank_recent(&s, Some("old"), 1_000_000, &ZhText, md);
        assert_eq!(r[0].path, "old", "当前目录必须排第一");
    }

    /// 历史模式**不**应用 Explorer 加权。
    #[test]
    fn history_mode_ignores_explorer_dir() {
        let s = store_of(&[("old", 1, 0), ("new", 1, 999_000)]);
        let r = rank_by_time(&s, 1_000_000, &ZhText, md);
        assert_eq!(r[0].path, "new", "按时间排序，不看上下文");
    }

    /// 🔴 同分时按路径升序 —— 保证两次调用输出一致。
    #[test]
    fn equal_scores_are_ordered_by_path() {
        let s = store_of(&[("bbb", 1, 1000), ("aaa", 1, 1000)]);
        let r = rank_recent(&s, None, 1000, &ZhText, md);
        assert_eq!(r[0].path, "aaa");
        assert_eq!(r[1].path, "bbb");
    }

    /// 排序确定性：同一输入两次调用结果相同。
    #[test]
    fn ranking_is_deterministic() {
        let s = store_of(&[("c", 3, 100), ("a", 1, 100), ("b", 2, 100)]);
        let r1 = rank_recent(&s, None, 1000, &ZhText, md);
        let r2 = rank_recent(&s, None, 1000, &ZhText, md);
        assert_eq!(r1, r2);
    }

    #[test]
    fn empty_store_yields_no_candidates() {
        let s = Store::new();
        assert!(rank_recent(&s, None, 1000, &ZhText, md).is_empty());
    }

    /// 收藏置顶，其次是已打开目录，再是历史推荐；重复项大小写不敏感去重。
    #[test]
    fn compose_puts_favorites_then_opened_then_history() {
        let s = store_of(&[("D:\\hist", 5, 900), ("D:\\fav", 1, 100)]);
        let favs = vec!["d:\\fav".to_string(), "D:\\fav".to_string()];
        let opened = vec!["D:\\opened".to_string(), "D:\\hist".to_string()];
        let r = compose_candidates(&s, &favs, &opened, None, 1000, &ZhText, md);
        assert_eq!(r[0].path, "D:\\fav", "收藏排最前（命中历史时沿用历史路径）");
        assert!(r[0].favorite);
        assert_eq!(r.len(), 3, "重复的收藏与已打开目录都要去重");
        assert_eq!(r[1].path, "D:\\opened");
        assert!(r[1].opened);
        assert_eq!(r[2].path, "D:\\hist");
        assert!(r[2].opened, "已在历史里的已打开目录保留 opened 标记");
    }

    /// 收藏不在历史里也出现（count=0，score=0）。
    #[test]
    fn favorite_without_history_still_shows() {
        let s = Store::new();
        let r = compose_candidates(&s, &["D:\\fav".to_string()], &[], None, 1000, &ZhText, md);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].count, 0);
        assert_eq!(r[0].score, 0.0);
    }

    /// 本地化文案：英文/中文都取得到，且占位符被替换。
    #[test]
    fn localized_text_uses_translation() {
        use crate::translation::{Lang, Translation};
        let en = Translation::with_lang(Lang::English);
        let zh = Translation::with_lang(Lang::Chinese);
        let te = LocalizedText { translation: &en };
        let tz = LocalizedText { translation: &zh };
        assert_eq!(te.just_now(), "just now");
        assert_eq!(te.minutes_ago(5), "5 min ago");
        assert_eq!(tz.hours_ago(2), "2 小时前");
        assert_eq!(te.yesterday(), "yesterday");
    }

    /// 半衰期恰好 3 天：3 天后 recency 应为 e^-1 ≈ 0.368。
    #[test]
    fn half_life_is_three_days() {
        assert_eq!(HALF_LIFE_SEC, 259200.0);
        let s = store_of(&[("x", 0, 0)]);
        let r = rank_recent(&s, None, HALF_LIFE_SEC as i64, &ZhText, md);
        // count=0 时 freq = ln(1) = 0，score 只剩 2*recency
        let expected = 2.0 * (-1.0f64).exp();
        assert!((r[0].score - expected).abs() < 1e-9, "实际 {}", r[0].score);
    }
}
