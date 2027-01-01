//! 查询解析与匹配（忽略大小写、标点与空白；按文件名匹配，Everything 默认口径；支持 `ext:` 与 `!` 负词）。
//!
//! 热路径（`search_tables`）只扫描名字 arena，用复用缓冲折叠名字（不分配）；
//! 完整路径仅在返回 top-K 命中时由 [`FileTable::path_of`] 沿父链拼出。

use crate::model::{IndexStatus, SearchReply, SearchRequest};
#[cfg(test)]
use crate::rank::score;
use crate::rank::{fold, fold_into, score_parts, stem_of, ScoreInput};
use crate::table::FileTable;

/// 查询解析结果。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct ParsedQuery {
    /// 正词（折叠形式，非空）。
    pub terms: Vec<String>,
    /// 负词（折叠形式，非空）。
    pub negatives: Vec<String>,
    /// `ext:` 过滤（折叠形式、去掉前导点号）。
    pub exts: Vec<String>,
    /// 是否只剩过滤条件（无正词）。
    pub filter_only: bool,
}

/// 解析查询文本：按空白分词；`!tok` 负词；`ext:a,b` 扩展名；其余正词。
///
/// 全部 token 折叠（小写、去标点空白）后进入匹配；`ext:` 与 `!` 前缀大小写不敏感。
fn parse(text: &str) -> ParsedQuery {
    let mut q = ParsedQuery::default();
    for raw in text.split_whitespace() {
        let mut token = raw;
        let mut neg = false;
        if let Some(rest) = token.strip_prefix('!') {
            if !rest.is_empty() {
                neg = true;
                token = rest;
            }
        }
        let lower = token.to_ascii_lowercase();
        if let Some(list) = lower.strip_prefix("ext:") {
            for x in list.split(',') {
                let x = x.trim_start_matches('.').trim();
                if x.is_empty() {
                    continue;
                }
                let f = fold(x);
                if !f.is_empty() && !q.exts.contains(&f) {
                    q.exts.push(f);
                }
            }
            continue;
        }
        let f = fold(token);
        if f.is_empty() {
            continue;
        }
        if neg {
            if !q.negatives.contains(&f) {
                q.negatives.push(f);
            }
        } else if !q.terms.contains(&f) {
            q.terms.push(f);
        }
    }
    q.filter_only = q.terms.is_empty() && !q.exts.is_empty();
    q
}

/// 折叠形式（`ext:` 用的扩展名折叠）。
fn ext_fold(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, e)| fold(e))
        .unwrap_or_default()
}

/// 用折叠后的文件名判定是否命中。
fn matches_folded(q: &ParsedQuery, folded_name: &str, ext: &str) -> bool {
    if q.terms.is_empty() && q.exts.is_empty() {
        return false;
    }
    if !q.exts.is_empty() && !q.exts.iter().any(|x| x == ext) {
        return false;
    }
    for t in &q.terms {
        if !folded_name.contains(t.as_str()) {
            return false;
        }
    }
    for x in &q.negatives {
        if folded_name.contains(x.as_str()) {
            return false;
        }
    }
    true
}

/// 判定一个命中项是否满足查询（`search_entries` 测试路径用；每次折叠名称）。
#[cfg(test)]
fn matches(hit: &crate::model::Hit, q: &ParsedQuery) -> bool {
    let name_fold = fold(&hit.name);
    let ext = ext_fold(&hit.name);
    matches_folded(q, &name_fold, &ext)
}

/// top-K 收集器：分数降序；同分按扫描顺序升序（稳定）。
struct TopK {
    k: usize,
    items: Vec<(i64, usize)>,
    total: usize,
}

impl TopK {
    fn new(k: usize) -> Self {
        Self {
            k,
            items: Vec::with_capacity(k.min(1024)),
            total: 0,
        }
    }

    fn better(a: (i64, usize), b: (i64, usize)) -> bool {
        a.0 > b.0 || (a.0 == b.0 && a.1 < b.1)
    }

    fn push(&mut self, sc: i64, idx: usize) {
        self.total += 1;
        if self.k == 0 {
            return;
        }
        let item = (sc, idx);
        if self.items.len() < self.k {
            self.items.push(item);
            if self.items.len() == self.k {
                self.items.sort_by(|a, b| {
                    if Self::better(*a, *b) {
                        std::cmp::Ordering::Less
                    } else {
                        std::cmp::Ordering::Greater
                    }
                });
            }
            return;
        }
        if Self::better(item, self.items[self.k - 1]) {
            self.items[self.k - 1] = item;
            let mut i = self.k - 1;
            while i > 0 && Self::better(self.items[i], self.items[i - 1]) {
                self.items.swap(i, i - 1);
                i -= 1;
            }
        }
    }

    fn finish(mut self) -> (Vec<usize>, usize) {
        self.items.sort_by(|a, b| {
            if a.0 != b.0 {
                b.0.cmp(&a.0)
            } else {
                a.1.cmp(&b.1)
            }
        });
        (self.items.into_iter().map(|(_, i)| i).collect(), self.total)
    }
}

/// 在多卷文件表上执行查询（引擎热路径）。
///
/// 逐条用复用缓冲折叠名字匹配、对命中项打分；只对进入 top-K 的条目构造 `Hit` 并拼路径。
pub fn search_tables(
    tables: &[FileTable],
    req: &SearchRequest,
    status: IndexStatus,
) -> SearchReply {
    let parsed = parse(&req.text);
    if (parsed.terms.is_empty() && parsed.exts.is_empty()) || req.max_results == 0 {
        return SearchReply {
            hits: Vec::new(),
            total_matches: 0,
            status,
        };
    }
    // 跨表扁平下标：offsets[ti]..offsets[ti+1] 对应 tables[ti] 的 0..len()。
    let mut offsets = Vec::with_capacity(tables.len() + 1);
    offsets.push(0usize);
    for t in tables {
        let last = offsets[offsets.len() - 1];
        offsets.push(last + t.len());
    }
    let mut top = TopK::new(req.max_results as usize);
    let need_ext = !parsed.exts.is_empty();
    let mut name_fold = String::new();
    let mut stem_fold = String::new();
    for (ti, t) in tables.iter().enumerate() {
        let base = offsets[ti];
        for i in 0..t.len() {
            if !t.is_alive(i) {
                continue;
            }
            let name = t.name(i);
            fold_into(name, &mut name_fold);
            // 绝大多数查询没有 `ext:`：跳过扩展名折叠。
            let ext = if need_ext {
                ext_fold(name)
            } else {
                String::new()
            };
            if !matches_folded(&parsed, &name_fold, &ext) {
                continue;
            }
            let sc = if parsed.filter_only {
                0
            } else {
                fold_into(stem_of(name), &mut stem_fold);
                let inp = ScoreInput {
                    name,
                    depth: u32::from(t.depth(i)),
                    run_count: 0,
                    is_dir: t.is_dir(i),
                    noise: false,
                    name_fold: &name_fold,
                    stem_fold: &stem_fold,
                };
                score_parts(&inp, &parsed.terms[0])
            };
            top.push(sc, base + i);
        }
    }
    let (order, total) = top.finish();
    let hits = order
        .into_iter()
        .map(|flat| {
            let ti = offsets.partition_point(|&o| o <= flat) - 1;
            let i = flat - offsets[ti];
            let t = &tables[ti];
            crate::model::Hit {
                name: t.name(i).to_string(),
                path: t.path_of(i),
                is_dir: t.is_dir(i),
                run_count: 0,
            }
        })
        .collect();
    SearchReply {
        hits,
        total_matches: total,
        status,
    }
}

/// 在 `Hit` 切片上执行一次查询（测试辅助；不预折叠，逐条折叠）。
#[cfg(test)]
fn search_entries(
    entries: &[crate::model::Hit],
    req: &SearchRequest,
    status: IndexStatus,
) -> SearchReply {
    let parsed = parse(&req.text);
    if (parsed.terms.is_empty() && parsed.exts.is_empty()) || req.max_results == 0 {
        return SearchReply {
            hits: Vec::new(),
            total_matches: 0,
            status,
        };
    }
    let mut top = TopK::new(req.max_results as usize);
    for (idx, h) in entries.iter().enumerate() {
        if !matches(h, &parsed) {
            continue;
        }
        let sc = if parsed.filter_only {
            0
        } else {
            score(h, &parsed.terms[0])
        };
        top.push(sc, idx);
    }
    let (order, total) = top.finish();
    SearchReply {
        hits: order.into_iter().map(|i| entries[i].clone()).collect(),
        total_matches: total,
        status,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Hit, IndexStatus};
    use crate::table::ROOT_RECORD;

    fn hit(name: &str, path: &str, is_dir: bool) -> Hit {
        Hit {
            name: name.into(),
            path: path.into(),
            is_dir,
            run_count: 0,
        }
    }

    fn table(items: &[(u64, u32, &str, bool)]) -> FileTable {
        let mut t = FileTable::new(r"C:\");
        for &(fid, parent, name, is_dir) in items {
            t.insert(fid, parent, name, is_dir).unwrap();
        }
        t.refresh_depths();
        t
    }

    #[test]
    fn ignores_punctuation_and_whitespace() {
        let e = vec![
            hit("my-file.txt", r"C:\docs\my-file.txt", false),
            hit("my file.txt", r"C:\docs\my file.txt", false),
            hit("other.txt", r"C:\docs\other.txt", false),
        ];
        let r = search_entries(
            &e,
            &SearchRequest {
                text: "myfile".into(),
                max_results: 10,
            },
            IndexStatus::Ready { entries: 3 },
        );
        assert_eq!(r.total_matches, 2);
        assert_eq!(r.hits.len(), 2);
    }

    #[test]
    fn matches_name_only() {
        let e = vec![hit("a.txt", r"C:\hexora\docs\a.txt", false)];
        let r = search_entries(
            &e,
            &SearchRequest {
                text: "hexora".into(),
                max_results: 10,
            },
            IndexStatus::Ready { entries: 1 },
        );
        assert!(r.hits.is_empty(), "路径关键词不再参与匹配");
    }

    #[test]
    fn ext_filter_and_negation() {
        let e = vec![
            hit("a.rs", r"C:\x\a.rs", false),
            hit("a.txt", r"C:\x\a.txt", false),
            hit("target.rs", r"C:\x\target.rs", false),
        ];
        let r = search_entries(
            &e,
            &SearchRequest {
                text: "ext:rs !target a".into(),
                max_results: 10,
            },
            IndexStatus::Ready { entries: 3 },
        );
        assert_eq!(r.hits.len(), 1);
        assert_eq!(r.hits[0].name, "a.rs");
    }

    #[test]
    fn filter_only_ext_returns_entries() {
        let e = vec![
            hit("a.rs", r"C:\x\a.rs", false),
            hit("b.txt", r"C:\x\b.txt", false),
        ];
        let r = search_entries(
            &e,
            &SearchRequest {
                text: "ext:rs".into(),
                max_results: 10,
            },
            IndexStatus::Ready { entries: 2 },
        );
        assert_eq!(r.hits.len(), 1);
        assert_eq!(r.hits[0].name, "a.rs");
    }

    #[test]
    fn top_k_truncates_with_stable_order() {
        let mut e = Vec::new();
        for i in 0..20 {
            e.push(hit(
                &format!("a{i:02}.txt"),
                &format!(r"C:\x\a{i:02}.txt"),
                false,
            ));
        }
        let r = search_entries(
            &e,
            &SearchRequest {
                text: "a".into(),
                max_results: 3,
            },
            IndexStatus::Ready { entries: 20 },
        );
        assert_eq!(r.total_matches, 20);
        assert_eq!(r.hits.len(), 3);
        assert_eq!(r.hits[0].name, "a00.txt");
        assert_eq!(r.hits[1].name, "a01.txt");
        assert_eq!(r.hits[2].name, "a02.txt");
    }

    #[test]
    fn table_search_builds_path_for_top_k() {
        let t = table(&[
            (1, ROOT_RECORD, "docs", true),
            (2, 1, "my-file.txt", false),
            (3, 1, "other.txt", false),
        ]);
        let r = search_tables(
            &[t],
            &SearchRequest {
                text: "myfile".into(),
                max_results: 10,
            },
            IndexStatus::Ready { entries: 3 },
        );
        assert_eq!(r.hits.len(), 1);
        assert_eq!(r.hits[0].name, "my-file.txt");
        assert_eq!(r.hits[0].path, r"C:\docs\my-file.txt");
    }

    #[test]
    fn table_search_scans_multiple_volumes() {
        let a = table(&[(1, ROOT_RECORD, "alpha.txt", false)]);
        let mut b = table(&[(2, ROOT_RECORD, "beta.txt", false)]);
        b.root_label = r"D:\".into();
        let r = search_tables(
            &[a, b],
            &SearchRequest {
                text: "a".into(),
                max_results: 10,
            },
            IndexStatus::Ready { entries: 2 },
        );
        assert_eq!(r.total_matches, 2);
        assert_eq!(r.hits.len(), 2);
        let paths: Vec<&str> = r.hits.iter().map(|h| h.path.as_str()).collect();
        assert!(paths.contains(&r"C:\alpha.txt"));
        assert!(paths.contains(&r"D:\beta.txt"));
    }

    #[test]
    fn empty_or_filterless_returns_nothing() {
        let e = vec![hit("a.txt", r"C:\x\a.txt", false)];
        let r = search_entries(
            &e,
            &SearchRequest {
                text: "   ".into(),
                max_results: 10,
            },
            IndexStatus::Ready { entries: 1 },
        );
        assert!(r.hits.is_empty());
        assert_eq!(r.total_matches, 0);
    }
}
