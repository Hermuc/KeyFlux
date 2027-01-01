//! 回退数据源：非 NTFS / 非管理员 / 原始卷打开失败时用 `walkdir` 扫 + `notify` 监听增量。
//!
//! 回退卷没有 MFT 记录号，用合成记录号（`FileTable::insert_synth`）建同样的 name+parent 表；
//! 额外维护 `path(小写全路径) → 合成记录号` 映射（只回退卷用），供增量事件按路径定位。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::Duration;

use crate::table::{FileTable, ROOT_RECORD};

/// 整棵树扫一遍（不跟随符号链接；目录与文件都产出，根目录本身不产出）。
///
/// 返回文件表与 `path 小写全路径 → 合成记录号` 映射（回退卷增量更新用）。
pub fn scan_tree(root: &Path, root_label: &str) -> (FileTable, HashMap<String, u32>) {
    let mut table = FileTable::new(root_label);
    let mut paths: HashMap<String, u32> = HashMap::new();
    let root_lower = root
        .to_string_lossy()
        .trim_end_matches(['\\', '/'])
        .to_ascii_lowercase();
    let walker = walkdir::WalkDir::new(root)
        .follow_links(false)
        .min_depth(1)
        .into_iter();
    for entry in walker.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let lower = path.to_string_lossy().to_ascii_lowercase();
        let parent_lower = parent_lower(&lower);
        let parent_rec = if parent_lower == root_lower {
            ROOT_RECORD
        } else {
            match paths.get(&parent_lower) {
                Some(&r) => r,
                None => continue,
            }
        };
        if let Some((rec, _)) = table.insert_synth(parent_rec, name, entry.file_type().is_dir()) {
            paths.insert(lower, rec);
        }
    }
    table.prune_and_compact();
    paths.retain(|_, rec| table.find_by_rec(*rec).is_some());
    (table, paths)
}

fn parent_lower(lower: &str) -> String {
    lower
        .rsplit_once('\\')
        .map(|(p, _)| p.to_string())
        .unwrap_or_default()
}

fn root_matches(label: &str, path_lower: &str) -> bool {
    let base = label.trim_end_matches(['\\', '/']).to_ascii_lowercase();
    path_lower == base || path_lower.starts_with(&format!("{base}\\"))
}

/// `notify` 监听句柄封装：事件只投递到通道，由索引线程批量合并。
pub struct Watcher {
    _inner: notify::RecommendedWatcher,
    pub rx: Receiver<notify::Result<notify::Event>>,
}

/// 递归监听根目录（`watch` + `RecursiveMode::Recursive`）。
pub fn watch_roots(roots: &[PathBuf]) -> Option<Watcher> {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut watcher = notify::recommended_watcher(move |res| {
        let _ = tx.send(res);
    })
    .ok()?;
    use notify::Watcher as _;
    for r in roots {
        if r.is_dir() {
            let _ = watcher.watch(r, notify::RecursiveMode::Recursive);
        }
    }
    Some(Watcher {
        _inner: watcher,
        rx,
    })
}

/// 把一批 notify 事件按路径合并成「待重扫路径」。
pub fn collect_paths(
    rx: &Receiver<notify::Result<notify::Event>>,
    budget: Duration,
) -> Vec<PathBuf> {
    use notify::EventKind;
    let deadline = std::time::Instant::now() + budget;
    let mut paths = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match rx.recv_timeout(left) {
            Ok(Ok(ev)) => match ev.kind {
                EventKind::Remove(_) => {
                    for p in ev.paths {
                        if let Some(parent) = p.parent() {
                            paths.push(parent.to_path_buf());
                        }
                    }
                }
                _ => paths.extend(ev.paths),
            },
            Ok(Err(_)) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if paths.len() > 512 {
            break;
        }
    }
    paths
}

/// 把一条 notify 路径变化应用到共享状态（纯逻辑；不依赖 `notify` 类型）。
///
/// - 目录存在：重扫整棵子树并替换该路径下已有条目；
/// - 文件存在：插入/更新条目；
/// - 不存在：移除该路径及其子树。
///
/// 返回 `true` 表示发生了变化。
pub(crate) fn apply_path_change(state: &std::sync::RwLock<crate::index::State>, p: &Path) -> bool {
    let ps = p.to_string_lossy().into_owned();
    let pl = ps.trim_end_matches(['\\', '/']).to_ascii_lowercase();
    let prefix = format!("{pl}\\");
    let Ok(mut st) = state.write() else {
        return false;
    };
    let crate::index::State {
        tables,
        fallback_paths,
        ..
    } = &mut *st;
    let Some(ti) = tables.iter().position(|t| root_matches(&t.root_label, &pl)) else {
        return false;
    };
    let table = &mut tables[ti];
    let mut changed = false;

    // 移除该路径及其子树。
    let keys: Vec<String> = fallback_paths
        .keys()
        .filter(|k| **k == pl || k.starts_with(&prefix))
        .cloned()
        .collect();
    for k in keys {
        if let Some(rec) = fallback_paths.remove(&k) {
            if table.remove_rec(rec) {
                changed = true;
            }
        }
    }

    if p.exists() && !crate::model::is_noise(&ps) {
        let base = table
            .root_label
            .trim_end_matches(['\\', '/'])
            .to_ascii_lowercase();
        let parent_pl = parent_lower(&pl);
        let parent_rec = if parent_pl == base {
            ROOT_RECORD
        } else {
            fallback_paths.get(&parent_pl).copied().unwrap_or(0)
        };
        if parent_rec != 0 {
            if p.is_dir() {
                let walker = walkdir::WalkDir::new(p).follow_links(false).into_iter();
                for entry in walker.flatten() {
                    let path = entry.path();
                    let lower = path
                        .to_string_lossy()
                        .trim_end_matches(['\\', '/'])
                        .to_ascii_lowercase();
                    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                        continue;
                    };
                    if name.is_empty() {
                        continue;
                    }
                    let prec = if lower == pl {
                        parent_rec
                    } else {
                        let pp = parent_lower(&lower);
                        if pp == pl {
                            parent_rec
                        } else {
                            match fallback_paths.get(&pp) {
                                Some(&r) => r,
                                None => continue,
                            }
                        }
                    };
                    if let Some((rec, _)) =
                        table.insert_synth(prec, name, entry.file_type().is_dir())
                    {
                        fallback_paths.insert(lower, rec);
                        changed = true;
                    }
                }
            } else if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                if let Some((rec, _)) = table.insert_synth(parent_rec, name, false) {
                    fallback_paths.insert(pl.clone(), rec);
                    changed = true;
                }
            }
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_tree_lists_files_and_dirs_with_paths() {
        let dir = std::env::temp_dir().join(format!("kf-index-walk-{}", std::process::id()));
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("hello.txt"), b"x").unwrap();
        let label = dir.to_string_lossy().into_owned();
        let (table, paths) = scan_tree(&dir, &label);
        let find = |name: &str| {
            (0..table.len())
                .find(|&i| table.is_alive(i) && table.name(i) == name)
                .unwrap()
        };
        assert!(table.is_dir(find("sub")));
        let f = find("hello.txt");
        assert!(!table.is_dir(f));
        assert!(table.path_of(f).ends_with(r"sub\hello.txt"));
        assert!(paths.values().any(|rec| table.find_by_rec(*rec).is_some()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
