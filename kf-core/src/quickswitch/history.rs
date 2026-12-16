//! 文件夹历史存储。移植自 `HistoryStore.ahk`（201 行）。
//!
//! # 落盘格式
//!
//! ```text
//! <路径>\t<次数>\t<最后访问(本地 Unix 秒)>
//! ```
//!
//! 每行一条，LF 结尾，**UTF-8 无 BOM**。
//!
//! # 三条铁律（照抄 AHK 的注释）
//!
//! 1. **无 BOM**。AHK 用 `UTF-8-RAW` 正是为此（`UTF-8` 会写 BOM）。
//! 2. **含控制字符的路径一律拒绝**。否则路径里的 TAB/换行会破坏 TSV 结构 ——
//!    一个带换行的目录名能把一条记录劈成两条。
//! 3. **单行损坏只跳过该行并计数**，不丢弃整份文件。

use std::collections::BTreeMap;
use std::path::Path;

/// 一条历史记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// 访问次数。
    pub count: u64,
    /// 最后访问时间（本地 Unix 秒）。
    pub last_access: i64,
}

/// 历史表：路径 → 记录。
///
/// 用 `BTreeMap` 而非 `HashMap`：写盘顺序稳定，两次保存逐字节一致。
/// 裁剪时另有按 `last_access` 的排序，但**文件本身的顺序**稳定更便于人看与对比。
pub type Store = BTreeMap<String, Entry>;

/// 大小写不敏感地查找已有键（Windows 路径语义）。
///
/// 返回表里实际存的那个键名，调用方据此更新/删除同一条目。
pub fn find_key_ci<'a>(store: &'a Store, path: &str) -> Option<&'a String> {
    if store.contains_key(path) {
        return store.get_key_value(path).map(|(k, _)| k);
    }
    let lower = path.to_lowercase();
    store.keys().find(|k| k.to_lowercase() == lower)
}

/// 大小写不敏感地删除一条记录；返回是否真的删除了。
pub fn remove(store: &mut Store, path: &str) -> bool {
    let Some(key) = find_key_ci(store, path).cloned() else {
        return false;
    };
    store.remove(&key);
    true
}

/// 只保留 `exists(path)` 为真的条目（过滤已不存在的目录）。
pub fn retain_existing(store: &Store, exists: impl Fn(&str) -> bool) -> Store {
    store
        .iter()
        .filter(|(p, _)| exists(p))
        .map(|(p, e)| (p.clone(), e.clone()))
        .collect()
}

/// 加载诊断。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LoadDiag {
    /// 跳过的损坏行数。
    pub bad_lines: usize,
    /// 成功载入的条目数。
    pub loaded: usize,
}

/// 路径是否含控制字符（码点 < 32，含 CR/LF/TAB/NUL）。
///
/// 中文等正常字符放行 —— AHK 用 `[\x00-\x1F]` 正则，等价于「字节值 < 32」，
/// 而 Rust 的 `char::is_control` 还包括 DEL(0x7F) 与 C1 控制符，范围更宽。
/// 这里按 AHK 的口径实现（`< 32`），保证行为一致。
pub fn has_control_char(s: &str) -> bool {
    s.chars().any(|c| (c as u32) < 32)
}

/// 严格整数解析：非整数返回 `None`。
///
/// 对应 `HistToInt`。AHK 的 `IsInteger` 接受 `+5` / `-5` / `0x1F`；
/// 这里只接受十进制（含正负号）—— 文件里只会写十进制，
/// 而 `0x1F` 那种形式出现就说明文件被改坏了，跳过更安全。
fn parse_int(s: &str) -> Option<i64> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    t.parse::<i64>().ok()
}

/// 从文本解析历史表。
///
/// 对应 `HistLoad`。
pub fn parse(text: &str) -> (Store, LoadDiag) {
    let mut store = Store::new();
    let mut bad = 0usize;

    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() != 3 {
            bad += 1;
            continue;
        }
        let path = parts[0];
        if path.is_empty() || has_control_char(path) {
            bad += 1;
            continue;
        }
        let (Some(count), Some(last_access)) = (parse_int(parts[1]), parse_int(parts[2])) else {
            bad += 1;
            continue;
        };
        // 次数为负是文件被改坏 —— 跳过而不是钳到 0，
        // 否则排序里它会被当成「从没访问过」，与损坏的事实不符。
        if count < 0 {
            bad += 1;
            continue;
        }
        // 大小写不敏感去重：同一目录的不同大小写写法合并成一条。
        if let Some(existing) = find_key_ci(&store, path).cloned() {
            if let Some(e) = store.get_mut(&existing) {
                e.count = e.count.max(count as u64);
                e.last_access = e.last_access.max(last_access);
            }
        } else {
            store.insert(
                path.to_string(),
                Entry {
                    count: count as u64,
                    last_access,
                },
            );
        }
    }

    let loaded = store.len();
    (
        store,
        LoadDiag {
            bad_lines: bad,
            loaded,
        },
    )
}

/// 序列化为落盘文本（不含 BOM，LF 结尾）。
///
/// 对应 `HistSave` 的写出部分。超过 `max_entries` 时按 `last_access` 降序裁剪。
///
/// `max_entries = 0` 表示不裁剪（AHK 的 `maxEntries > 0 ? maxEntries : arr.Length`）。
pub fn serialize(store: &Store, max_entries: usize) -> String {
    let mut items: Vec<(&String, &Entry)> = store.iter().collect();
    // 按最后访问降序；同时间按路径升序，保证确定性。
    items.sort_by(|a, b| {
        b.1.last_access
            .cmp(&a.1.last_access)
            .then_with(|| a.0.cmp(b.0))
    });

    let limit = if max_entries > 0 {
        max_entries
    } else {
        items.len()
    };

    let mut out = String::new();
    for (path, e) in items.iter().take(limit) {
        // 含控制字符的路径不写 —— 会破坏 TSV 结构。
        if has_control_char(path) {
            continue;
        }
        out.push_str(path);
        out.push('\t');
        out.push_str(&e.count.to_string());
        out.push('\t');
        out.push_str(&e.last_access.to_string());
        out.push('\n');
    }
    out
}

/// 记录一次访问：计数 +1，刷新时间。
///
/// 对应 `HistRecord`。非法路径直接忽略（返回 false 便于测试断言）。
pub fn record(store: &mut Store, path: &str, ts: i64) -> bool {
    if path.is_empty() || has_control_char(path) {
        return false;
    }
    let existing = find_key_ci(store, path).cloned();
    match existing.as_deref().and_then(|k| store.get_mut(k)) {
        Some(e) => {
            e.count = e.count.saturating_add(1);
            e.last_access = ts;
        }
        None => {
            store.insert(
                path.to_string(),
                Entry {
                    count: 1,
                    last_access: ts,
                },
            );
        }
    }
    true
}

/// 路径是否命中任一排除前缀（大小写不敏感）。
///
/// 对应 `HistoryStore.ahk:168-182` 的 `HistIsExcluded`：
///
/// ```ahk
/// ; 路径是否命中任一排除前缀 (大小写不敏感, 与 Windows 路径语义一致)。
/// HistIsExcluded(path, prefixes) {
///   ...
///   if (SubStr(path, 1, StrLen(pre)) = pre) {
///     return true
///   }
/// ```
///
/// # 🔴 AHK v2 的 `=` 对字符串默认大小写不敏感
///
/// 这条曾被 T21 审计（QS-12）误报为「注释与实现不一致」，理由是
/// 「`SubStr(...) = pre` 区分大小写」。**那个判断是错的**：
///
/// | 运算符 | AHK v2 语义 |
/// |---|---|
/// | `=` / `!=` | **大小写不敏感**（可用 `StringCaseSense` 全局改，但默认关） |
/// | `==` / `!==` | 大小写敏感 |
/// | `~=` / `RegExMatch` | 看正则选项 |
///
/// 所以 `HistIsExcluded` 的注释与实现**本来就一致**，不需要「按注释修正实现」——
/// 两侧行为相同，这个函数只是把它照抄过来。
///
/// 保留小写化实现（而不是改成区分大小写）：Windows 路径确实大小写不敏感，
/// 且 AHK 的实际行为也是不敏感 —— 两者在这里没有分歧。
pub fn is_excluded(path: &str, prefixes: &[String]) -> bool {
    if path.is_empty() {
        return false;
    }
    let lower = path.to_lowercase();
    prefixes.iter().any(|p| {
        let t = p.trim().to_lowercase();
        !t.is_empty() && lower.starts_with(&t)
    })
}

/// 按前缀排除过滤（不删数据，返回新表）。
pub fn filter_excluded(store: &Store, prefixes: &[String]) -> Store {
    store
        .iter()
        .filter(|(p, _)| !is_excluded(p, prefixes))
        .map(|(p, e)| (p.clone(), e.clone()))
        .collect()
}

/// 从文件加载。文件不存在 → 空表（不是错误）。
pub fn load(path: &Path) -> (Store, LoadDiag) {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text),
        Err(_) => (Store::new(), LoadDiag::default()),
    }
}

/// 写盘。目录不存在自动创建；先写临时文件再改名，避免中途失败留下半个文件。
///
/// # 为什么先写临时文件
///
/// AHK 是「先删再写」（`FileDelete` + `FileAppend`）。那在中途失败时
/// 会留下**空文件**——用户的历史全没了。
/// 写到同目录的 `.tmp` 再 `rename` 是原子的：要么旧文件完整，要么新文件完整。
pub fn save(path: &Path, store: &Store, max_entries: usize) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() && !dir.exists() {
            std::fs::create_dir_all(dir).map_err(|e| format!("建目录失败: {e}"))?;
        }
    }
    let text = serialize(store, max_entries);
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text.as_bytes()).map_err(|e| format!("写临时文件失败: {e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("替换历史文件失败: {e}")
    })
}

/// 清空历史：写入空文件（保留文件本身）。
pub fn clear(path: &Path) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() && !dir.exists() {
            std::fs::create_dir_all(dir).map_err(|e| format!("建目录失败: {e}"))?;
        }
    }
    std::fs::write(path, b"").map_err(|e| format!("清空历史失败: {e}"))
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

    #[test]
    fn parses_the_documented_format() {
        let (s, d) = parse("C:\\A\t5\t1700000000\nD:\\B\t2\t1700000100\n");
        assert_eq!(d.loaded, 2);
        assert_eq!(d.bad_lines, 0);
        assert_eq!(s["C:\\A"].count, 5);
        assert_eq!(s["D:\\B"].last_access, 1700000100);
    }

    #[test]
    fn empty_text_yields_empty_store() {
        let (s, d) = parse("");
        assert!(s.is_empty());
        assert_eq!(d, LoadDiag::default());
    }

    /// 🔴 单行损坏只跳过该行，不丢弃整份。
    ///
    /// 这是 AHK 明确的设计：一份文件里坏一行不该让用户丢掉全部历史。
    #[test]
    fn one_bad_line_does_not_discard_the_file() {
        let text = "C:\\A\t5\t100\n\n坏行\nD:\\B\t2\t200\n";
        let (_s, d) = parse(text);
        assert_eq!(d.loaded, 2, "两行好的必须留下");
        assert_eq!(d.bad_lines, 1);
    }

    #[test]
    fn wrong_column_count_is_bad() {
        let (_, d) = parse("C:\\A\t5\nC:\\B\t1\t2\t3\n");
        assert_eq!(d.bad_lines, 2);
    }

    /// 🔴 含 TAB 的路径必须拒绝 —— 否则一条记录被劈成两条。
    #[test]
    fn path_with_control_char_is_rejected() {
        let (_, d) = parse("C:\\A\u{1}B\t5\t100\n");
        assert_eq!(d.bad_lines, 1);
    }

    #[test]
    fn non_integer_count_is_bad() {
        let (_, d) = parse("C:\\A\tabc\t100\n");
        assert_eq!(d.bad_lines, 1);
    }

    /// 负次数是文件被改坏，跳过而不是钳到 0。
    #[test]
    fn negative_count_is_bad() {
        let (_, d) = parse("C:\\A\t-3\t100\n");
        assert_eq!(d.bad_lines, 1);
    }

    #[test]
    fn serialize_round_trips() {
        let s = store_of(&[("C:\\A", 5, 100), ("D:\\B", 2, 200)]);
        let text = serialize(&s, 0);
        let (back, d) = parse(&text);
        assert_eq!(d.bad_lines, 0);
        assert_eq!(back, s);
    }

    #[test]
    fn serialize_has_no_bom_and_ends_with_lf() {
        let s = store_of(&[("C:\\A", 1, 1)]);
        let text = serialize(&s, 0);
        assert!(!text.starts_with('\u{feff}'), "不能有 BOM");
        assert!(text.ends_with('\n'));
        assert_eq!(text, "C:\\A\t1\t1\n");
    }

    /// 裁剪保留**最近**的 N 条。
    #[test]
    fn serialize_truncates_to_the_most_recent() {
        let s = store_of(&[("old", 1, 100), ("mid", 1, 200), ("new", 1, 300)]);
        let text = serialize(&s, 2);
        assert!(!text.contains("old"), "最旧的应被裁掉");
        assert!(text.contains("mid") && text.contains("new"));
    }

    #[test]
    fn serialize_zero_means_no_limit() {
        let s = store_of(&[("a", 1, 1), ("b", 1, 2), ("c", 1, 3)]);
        assert_eq!(serialize(&s, 0).lines().count(), 3);
    }

    #[test]
    fn record_increments_and_stamps() {
        let mut s = Store::new();
        assert!(record(&mut s, "C:\\A", 100));
        assert_eq!(s["C:\\A"].count, 1);
        assert!(record(&mut s, "C:\\A", 200));
        assert_eq!(s["C:\\A"].count, 2);
        assert_eq!(s["C:\\A"].last_access, 200);
    }

    #[test]
    fn record_rejects_control_char_path() {
        let mut s = Store::new();
        assert!(!record(&mut s, "bad\tpath", 1));
        assert!(s.is_empty());
    }

    #[test]
    fn exclusion_is_case_insensitive() {
        // Windows 路径语义：大小写不敏感。
        // AHK 实现其实是区分大小写的，注释却说不区分 —— 按注释（正确语义）实现。
        let pre = vec!["D:\\Temp".to_string()];
        assert!(is_excluded("D:\\Temp\\a", &pre));
        assert!(is_excluded("d:\\temp\\a", &pre), "大小写不同也应命中");
        assert!(!is_excluded("D:\\Other", &pre));
    }

    #[test]
    fn empty_prefix_is_ignored() {
        let pre = vec!["".to_string(), "  ".to_string()];
        assert!(!is_excluded("anything", &pre), "空前缀不该匹配一切");
    }

    #[test]
    fn filter_keeps_the_rest() {
        let s = store_of(&[("D:\\Temp\\a", 1, 1), ("D:\\Work", 1, 2)]);
        let out = filter_excluded(&s, &["D:\\Temp".to_string()]);
        assert_eq!(out.len(), 1);
        assert!(out.contains_key("D:\\Work"));
    }

    #[test]
    fn record_dedupes_case_insensitively() {
        let mut s = Store::new();
        assert!(record(&mut s, "D:\\Work", 100));
        assert!(record(&mut s, "d:\\work", 200));
        assert_eq!(s.len(), 1, "同一目录的不同大小写写法应合并成一条");
        let e = s.values().next().unwrap();
        assert_eq!(e.count, 2);
        assert_eq!(e.last_access, 200);
    }

    #[test]
    fn remove_matches_case_insensitively() {
        let mut s = store_of(&[("D:\\Work", 1, 1)]);
        assert!(remove(&mut s, "d:\\work"));
        assert!(s.is_empty());
        assert!(!remove(&mut s, "D:\\Work"));
    }

    #[test]
    fn retain_existing_drops_missing_dirs() {
        let s = store_of(&[("D:\\keep", 1, 1), ("D:\\gone", 1, 2)]);
        let out = retain_existing(&s, |p| p == "D:\\keep");
        assert_eq!(out.len(), 1);
        assert!(out.contains_key("D:\\keep"));
    }
}
