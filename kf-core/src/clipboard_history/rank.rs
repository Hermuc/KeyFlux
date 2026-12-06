//! 历史条目的排序与关键词过滤。
//!
//! # 排序规则（照 EcoPaste `db/items.rs:468-479`）
//!
//! `pinned DESC` → 用户可选维度（默认 `updated DESC`）→ `seq DESC` 兜底稳定。
//!
//! 加 `seq DESC` 兜底是必要的：同一秒内复制多条时 `updated` 相同，
//! 没有兜底就会因排序不稳定而"跳来跳去"。

use super::model::ClipItem;

/// 排序维度。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortBy {
    /// 最近使用优先（默认，照 EcoPaste `query_default_sorts_by_updated_at`）。
    #[default]
    Updated,
    /// 最近创建优先。
    Created,
    /// 使用次数优先。
    UseCount,
}

/// 就地排序。置顶恒在最前。
pub fn sort(items: &mut [ClipItem], by: SortBy) {
    items.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| match by {
                SortBy::Updated => b.updated.cmp(&a.updated),
                SortBy::Created => b.created.cmp(&a.created),
                SortBy::UseCount => b.count.cmp(&a.count),
            })
            .then_with(|| b.seq.cmp(&a.seq))
    });
}

/// 关键词过滤（大小写不敏感的子串匹配）。
///
/// 空关键词返回全部。返回的是原下标的引用列表，调用方自行排序/渲染。
pub fn filter<'a>(items: &'a [ClipItem], keyword: &str) -> Vec<&'a ClipItem> {
    let kw = keyword.trim();
    if kw.is_empty() {
        return items.iter().collect();
    }
    let kw_lower = kw.to_lowercase();
    items
        .iter()
        .filter(|it| it.text.to_lowercase().contains(&kw_lower))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(
        seq: u64,
        text: &str,
        created: i64,
        updated: i64,
        count: u32,
        pinned: bool,
    ) -> ClipItem {
        let mut it = ClipItem::new(seq, text, created);
        it.updated = updated;
        it.count = count;
        it.pinned = pinned;
        it
    }

    #[test]
    fn pinned_always_first() {
        let mut v = vec![
            item(1, "a", 100, 300, 1, false),
            item(2, "b", 200, 200, 1, true),
            item(3, "c", 300, 100, 1, false),
        ];
        sort(&mut v, SortBy::Updated);
        assert_eq!(v[0].text, "b", "置顶优先，哪怕 updated 不是最新");
        assert_eq!(v[1].text, "a");
        assert_eq!(v[2].text, "c");
    }

    #[test]
    fn default_sort_is_updated_desc() {
        let mut v = vec![
            item(1, "old", 100, 100, 9, false),
            item(2, "new", 200, 500, 1, false),
        ];
        sort(&mut v, SortBy::Updated);
        assert_eq!(v[0].text, "new", "默认按 updated，不按 count");
    }

    #[test]
    fn ties_broken_by_seq_desc() {
        let mut v = vec![
            item(1, "first", 100, 100, 1, false),
            item(2, "second", 100, 100, 1, false),
        ];
        sort(&mut v, SortBy::Updated);
        assert_eq!(v[0].text, "second", "同 updated 时 seq 大的在前，排序稳定");
    }

    #[test]
    fn filter_is_case_insensitive_and_handles_empty() {
        let v = vec![
            item(1, "Hello World", 1, 1, 1, false),
            item(2, "中文内容", 1, 1, 1, false),
        ];
        assert_eq!(filter(&v, "").len(), 2);
        assert_eq!(filter(&v, "hello").len(), 1);
        assert_eq!(filter(&v, "WORLD").len(), 1);
        assert_eq!(filter(&v, "中文").len(), 1);
        assert_eq!(filter(&v, "不存在").len(), 0);
    }
}
