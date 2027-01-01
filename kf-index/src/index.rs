//! 索引外壳：后台线程首扫各卷（或加载快照）、USN 追尾 / 回退监听；`search` 持读锁查询。
//!
//! 每卷一个 [`FileTable`]：只存名字 arena 与父记录号，完整路径只在返回 top-K 命中时现拼。
//! 每卷构建顺序：读快照（校验卷序列号与 USN 日志 ID/游标）→ 有效则只从快照游标追 USN；
//! 无效则：管理员且 NTFS 用 `ntfs_scan` 首扫（随后从首扫时的 `next_usn` 追尾）；
//! 非管理员 / 非 NTFS / 原始卷失败用 `walkdir` 扫并标记 Degraded（`notify` 事件更新）。
//!
//! 快照文件：`<data_dir>\<DRIVE>.kfi`（`snapshot.rs` 二进制格式）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use crate::model::{IndexStatus, SearchReply, SearchRequest};
use crate::query::search_tables;
use crate::snapshot::{self, SnapshotHeader};
use crate::table::FileTable;

/// 一个本地卷的根（盘符 + 显示根路径）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    /// 盘符（`C`），用于打开原始卷与 USN 日志。
    pub drive: char,
    /// 显示根路径（`C:\`）。
    pub label: String,
}

/// 本地固定磁盘根列表；`ordering` 可测。Windows 用 winsafe `GetLogicalDrives`，
/// 只保留 `DRIVE::FIXED`（不含光驱/可移动盘/网络盘）。非 Windows 返回空。
pub fn fixed_roots() -> Vec<Root> {
    #[cfg(windows)]
    {
        use winsafe::co::DRIVE;
        let mask = winsafe::GetLogicalDrives();
        let mut out = Vec::new();
        for bit in 0..26u32 {
            if mask & (1 << bit) == 0 {
                continue;
            }
            let drive = (b'A' + bit as u8) as char;
            let root = format!("{drive}:\\");
            if winsafe::GetDriveType(Some(&root)) == DRIVE::FIXED {
                out.push(Root { drive, label: root });
            }
        }
        out
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

pub(crate) struct State {
    pub(crate) tables: Vec<FileTable>,
    /// 回退卷的 `path(小写全路径) → 合成记录号`（USN 卷为空）。
    pub(crate) fallback_paths: HashMap<String, u32>,
    pub(crate) status: IndexStatus,
}

/// 文件索引句柄（可克隆共享）。
#[derive(Clone)]
pub struct FileIndex {
    shared: Arc<Shared>,
}

struct Shared {
    data_dir: PathBuf,
    roots: Vec<Root>,
    state: RwLock<State>,
    /// 各卷当前 USN 游标（退出写快照用；`journal_id == 0` 表示不走 USN）。
    cursors: RwLock<HashMap<char, usn_state::JournalCursor>>,
    stop: AtomicBool,
}

impl FileIndex {
    /// 打开索引：`roots` 为空时自动枚举本地固定磁盘。后台线程立即开始工作。
    pub fn open(data_dir: &Path, roots: Vec<Root>) -> Self {
        let roots = if roots.is_empty() {
            fixed_roots()
        } else {
            roots
        };
        let shared = Arc::new(Shared {
            data_dir: data_dir.to_path_buf(),
            roots,
            state: RwLock::new(State {
                tables: Vec::new(),
                fallback_paths: HashMap::new(),
                status: IndexStatus::Starting,
            }),
            cursors: RwLock::new(HashMap::new()),
            stop: AtomicBool::new(false),
        });
        let idx = Self {
            shared: shared.clone(),
        };
        let _ = std::thread::Builder::new()
            .name("kfi-worker".into())
            .spawn(move || worker(shared));
        idx
    }

    /// 同步查询（后台查询线程调用）。
    pub fn search(&self, req: &SearchRequest) -> SearchReply {
        let Ok(state) = self.shared.state.read() else {
            return SearchReply {
                hits: Vec::new(),
                total_matches: 0,
                status: IndexStatus::Degraded {
                    reason: "索引状态锁不可用".into(),
                },
            };
        };
        search_tables(&state.tables, req, state.status.clone())
    }

    /// 当前状态。
    pub fn status(&self) -> IndexStatus {
        self.shared
            .state
            .read()
            .map(|s| s.status.clone())
            .unwrap_or(IndexStatus::Starting)
    }

    /// 当前存活条目数（测试/诊断）。
    #[cfg(test)]
    pub fn entry_count(&self) -> usize {
        self.shared
            .state
            .read()
            .map(|s| s.tables.iter().map(|t| t.alive_count()).sum())
            .unwrap_or(0)
    }

    /// 把当前条目表按卷落盘为快照（退出前调用；失败返回可读错误）。
    pub fn save_snapshot(&self) -> Result<(), String> {
        // 先让追尾线程停止，稍等其醒来退出循环后再读全表。
        self.shared.stop.store(true, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(150));
        for root in &self.shared.roots {
            // 仅对走 USN 追尾的卷写快照（回退卷无游标，快照下次也会被判失效）。
            let has_cursor = self
                .shared
                .cursors
                .read()
                .map(|c| c.contains_key(&root.drive))
                .unwrap_or(false);
            if !has_cursor {
                continue;
            }
            write_volume_snapshot(&self.shared, root, None)?;
        }
        Ok(())
    }
}

fn snapshot_path(dir: &Path, drive: char) -> PathBuf {
    dir.join(format!("{}.kfi", drive.to_ascii_uppercase()))
}

/// 卷启动结果：是否走 USN 追尾 + 快照是否需要立即重写（首扫成功）。
struct Booted {
    journal: Option<usn_state::JournalCursor>,
    rewrite_snapshot: bool,
    degraded: Option<String>,
}

mod usn_state {
    /// USN 追尾游标。
    #[derive(Debug, Clone, Copy)]
    pub struct JournalCursor {
        pub journal_id: u64,
        pub next_usn: i64,
    }
}

/// 后台线程主体：逐卷建索引 → 追尾循环。
fn worker(shared: Arc<Shared>) {
    let started = Instant::now();
    let mut booted: Vec<(Root, Booted)> = Vec::new();
    // 逐卷挂载（每卷完成即替换该卷文件表并刷新状态）。
    for root in &shared.roots {
        let b = boot_volume(&shared, root);
        // 首扫成功后立即按卷落快照（不等其它卷扫完，崩溃/被杀后已完成卷可复用）。
        if b.rewrite_snapshot {
            if let Err(e) = write_volume_snapshot(&shared, root, b.journal) {
                kf_log("warn", &format!("快照写入失败 {e}"));
            }
        }
        booted.push((root.clone(), b));
        rebuild_status(&shared, &booted);
    }
    let total = total_entries(&shared);
    let mut degraded: Vec<String> = booted
        .iter()
        .filter_map(|(_, b)| b.degraded.clone())
        .collect();
    if degraded.is_empty() {
        degraded.push(String::new());
    }
    kf_log(
        if degraded[0].is_empty() {
            "info"
        } else {
            "warn"
        },
        &format!(
            "文件索引首扫完成：{total} 条，耗时 {:?}{}",
            started.elapsed(),
            if degraded[0].is_empty() {
                String::new()
            } else {
                format!("（降级：{}）", degraded.join("; "))
            }
        ),
    );

    #[cfg(windows)]
    {
        let mut watcher: Option<crate::fallback::Watcher> = None;
        let fallback_roots: Vec<PathBuf> = booted
            .iter()
            .filter(|(_, b)| b.journal.is_none())
            .map(|(r, _)| PathBuf::from(&r.label))
            .collect();
        if !fallback_roots.is_empty() {
            watcher = crate::fallback::watch_roots(&fallback_roots);
        }
        let mut last_usn_poll = Instant::now();
        let mut last_fail: HashMap<char, Instant> = HashMap::new();
        while !shared.stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(100));
            // —— USN 追尾（每 1 秒一轮，避免空转）
            if last_usn_poll.elapsed() >= Duration::from_secs(1) {
                last_usn_poll = Instant::now();
                for (root, b) in booted.iter_mut() {
                    let Some(cursor) = b.journal.as_mut() else {
                        continue;
                    };
                    if last_fail
                        .get(&root.drive)
                        .is_some_and(|t| t.elapsed() < Duration::from_secs(3))
                    {
                        continue;
                    }
                    match crate::usn_tail::tail_once(root.drive, cursor.next_usn, 4000) {
                        Ok((events, tail)) => {
                            let changed = apply_tail_events(&shared, &root.label, &events);
                            cursor.next_usn = tail.next_usn.max(cursor.next_usn);
                            if tail.journal_id != 0 {
                                cursor.journal_id = tail.journal_id;
                            }
                            if let Ok(mut map) = shared.cursors.write() {
                                map.insert(root.drive, *cursor);
                            }
                            if changed > 0 {
                                kf_log("debug", &format!("USN 追尾：{} 条事件", events.len()));
                            }
                        }
                        Err(e) => {
                            kf_log("debug", &format!("USN 追尾失败 {}: {e}", root.drive));
                            last_fail.insert(root.drive, Instant::now());
                        }
                    }
                }
            }
            // —— 回退卷的事件（notify）
            if let Some(w) = &watcher {
                let paths = crate::fallback::collect_paths(&w.rx, Duration::from_millis(0));
                if !paths.is_empty() {
                    let mut dirty = Vec::new();
                    for p in paths {
                        let ps = p.to_string_lossy().into_owned();
                        if !is_dirty_path(&shared, &ps) {
                            continue;
                        }
                        dirty.push(p);
                    }
                    if !dirty.is_empty() {
                        for p in dirty {
                            crate::fallback::apply_path_change(&shared.state, &p);
                        }
                        rebuild_status(&shared, &booted);
                    }
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = &booted;
        while !shared.stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

fn total_entries(shared: &Shared) -> usize {
    shared
        .state
        .read()
        .map(|s| s.tables.iter().map(|t| t.alive_count()).sum())
        .unwrap_or(0)
}

/// 路径是否属于某个卷的根（用于过滤回退事件）。
fn is_dirty_path(shared: &Shared, path: &str) -> bool {
    shared.roots.iter().any(|r| {
        path.len() >= r.label.len() && path[..r.label.len()].eq_ignore_ascii_case(&r.label)
    })
}

/// 用 USN 事件更新对应卷的文件表；返回实际变更条数。
fn apply_tail_events(
    shared: &Shared,
    root_label: &str,
    events: &[crate::usn_tail::TailEvent],
) -> usize {
    if events.is_empty() {
        return 0;
    }
    let Ok(mut st) = shared.state.write() else {
        return 0;
    };
    let Some(table) = st.tables.iter_mut().find(|t| t.root_label == root_label) else {
        return 0;
    };
    let mut n = 0usize;
    for ev in events {
        if crate::usn_tail::apply_event(table, ev) {
            n += 1;
        }
    }
    n
}

/// 写一卷的快照并记录日志（首扫完成与退出落盘共用；流式写，不克隆表）。
fn write_volume_snapshot(
    shared: &Shared,
    root: &Root,
    cursor: Option<usn_state::JournalCursor>,
) -> Result<(), String> {
    let serial = crate::volume::serial_of(root.drive).unwrap_or(0);
    let cursor = cursor.or_else(|| {
        shared
            .cursors
            .read()
            .ok()
            .and_then(|c| c.get(&root.drive).copied())
    });
    let (journal_id, next_usn) = cursor.map(|c| (c.journal_id, c.next_usn)).unwrap_or((0, 0));
    let header = SnapshotHeader {
        serial,
        journal_id,
        next_usn,
    };
    let path = snapshot_path(&shared.data_dir, root.drive);
    let Ok(st) = shared.state.read() else {
        return Err("索引状态锁不可用".into());
    };
    let Some(table) = st.tables.iter().find(|t| t.root_label == root.label) else {
        return Err(format!("{}: 找不到该卷的文件表", root.label));
    };
    let count = table.alive_count();
    snapshot::save(&path, &header, table).map_err(|e| format!("{}: {e}", path.display()))?;
    drop(st);
    kf_log(
        "info",
        &format!(
            "快照已写入 {}（{count} 条，next_usn={next_usn}）",
            path.display()
        ),
    );
    Ok(())
}

/// 挂载一卷：快照 → 原始卷首扫 → 回退扫描。
fn boot_volume(shared: &Shared, root: &Root) -> Booted {
    let snap_path = snapshot_path(&shared.data_dir, root.drive);
    let mut journal = None;
    let mut rewrite = false;
    let mut degraded = None;

    // 1) 尝试快照 + 校验（卷序列号匹配 / USN 日志 ID 与游标仍在范围内）。
    #[cfg(windows)]
    if let Ok(Some(snap)) = snapshot::load(&snap_path, &root.label) {
        let header = snap.header;
        let table = snap.table;
        let serial_ok = crate::volume::serial_of(root.drive)
            .map(|s| s == header.serial)
            .unwrap_or(false);
        // 空条目快照一律视为无效：合法的 NTFS 卷至少有根目录下的条目。
        let mut use_snap = serial_ok && header.journal_id != 0 && !table.is_empty();
        if use_snap {
            match crate::usn_tail::query_journal(root.drive) {
                Ok(data) => {
                    if data.journal_id != header.journal_id
                        || header.next_usn < data.first_usn.get()
                        || header.next_usn > data.next_usn.get()
                    {
                        use_snap = false;
                    }
                }
                Err(_) => use_snap = false,
            }
        }
        if use_snap {
            let count = table.alive_count();
            merge_table(shared, table);
            journal = Some(usn_state::JournalCursor {
                journal_id: header.journal_id,
                next_usn: header.next_usn,
            });
            if let Some(c) = journal {
                if let Ok(mut map) = shared.cursors.write() {
                    map.insert(root.drive, c);
                }
            }
            kf_log(
                "info",
                &format!(
                    "快照加载 {}：{} 条，next_usn={}",
                    root.label, count, header.next_usn
                ),
            );
            return Booted {
                journal,
                rewrite_snapshot: false,
                degraded: None,
            };
        }
        kf_log("info", &format!("快照失效 {}，全量重建", root.label));
    }

    // 2) 原始卷（管理员 + NTFS）。
    #[cfg(windows)]
    if !crate::volume::is_ntfs(root.drive) {
        degraded = Some(format!("{}: 非 NTFS 卷，改回退扫描", root.label));
    } else {
        match crate::ntfs_scan::scan_ntfs_volume(root.drive, &root.label) {
            Ok(scan) => {
                let serial = scan.serial;
                let table = scan.table;
                let count = table.alive_count();
                merge_table(shared, table);
                let j = crate::usn_tail::query_journal(root.drive);
                let (journal_id, next_usn) = match &j {
                    Ok(d) => (d.journal_id, d.next_usn.get()),
                    Err(e) => {
                        kf_log(
                            "warn",
                            &format!("{}: USN 日志不可用（{e}），该卷只读索引", root.label),
                        );
                        (0, 0)
                    }
                };
                if journal_id != 0 {
                    journal = Some(usn_state::JournalCursor {
                        journal_id,
                        next_usn,
                    });
                    if let Some(c) = journal {
                        if let Ok(mut map) = shared.cursors.write() {
                            map.insert(root.drive, c);
                        }
                    }
                    rewrite = true;
                } else {
                    // 无 USN 日志：退回 notify 监听增量（标记降级原因）。
                    degraded = Some(format!("{}: USN 日志不可用，改事件监听", root.label));
                }
                let _ = serial;
                kf_log(
                    "info",
                    &format!(
                        "NTFS 首扫 {}：{} 条，序列号 {serial:#x}，日志 {}",
                        root.label,
                        count,
                        if journal_id != 0 {
                            "已接"
                        } else {
                            "不可用"
                        }
                    ),
                );
                return Booted {
                    journal,
                    rewrite_snapshot: rewrite,
                    degraded,
                };
            }
            Err(e) => {
                degraded = Some(format!("{}: 原始卷不可用（{e}）", root.label));
            }
        }
    }

    // 3) 回退扫描（walkdir）。
    let (table, paths) = crate::fallback::scan_tree(Path::new(&root.label), &root.label);
    let count = table.alive_count();
    kf_log("info", &format!("回退扫描 {}：{} 条", root.label, count));
    merge_fallback_table(shared, root, table, paths);
    Booted {
        journal: None,
        rewrite_snapshot: false,
        degraded,
    }
}

/// 替换某卷的文件表（同根标签的表先移除）。
fn merge_table(shared: &Shared, table: FileTable) {
    if let Ok(mut st) = shared.state.write() {
        st.tables
            .retain(|t| !t.root_label.eq_ignore_ascii_case(&table.root_label));
        st.tables.push(table);
    }
}

/// 替换某回退卷的文件表，并同步其 `path → 记录号` 映射。
fn merge_fallback_table(
    shared: &Shared,
    root: &Root,
    table: FileTable,
    paths: HashMap<String, u32>,
) {
    let base = root
        .label
        .trim_end_matches(['\\', '/'])
        .to_ascii_lowercase();
    let prefix = format!("{base}\\");
    if let Ok(mut st) = shared.state.write() {
        st.tables
            .retain(|t| !t.root_label.eq_ignore_ascii_case(&root.label));
        st.tables.push(table);
        st.fallback_paths
            .retain(|k, _| k != &base && !k.starts_with(&prefix));
        st.fallback_paths.extend(paths);
    }
}

/// 根据各卷状态重建全局 `IndexStatus`（Degraded 优先）。
fn rebuild_status(shared: &Shared, booted: &[(Root, Booted)]) {
    let entries = total_entries(shared);
    let reason = booted.iter().find_map(|(_, b)| b.degraded.clone()).or({
        #[cfg(not(windows))]
        {
            Some("非 Windows 平台无本地索引源".into())
        }
        #[cfg(windows)]
        {
            None
        }
    });
    if let Ok(mut st) = shared.state.write() {
        st.status = match reason {
            Some(reason) => IndexStatus::Degraded { reason },
            None => IndexStatus::Ready { entries },
        };
    }
}

/// 可选的调试日志（`KF_INDEX_LOG=1` 时打到 stderr；引擎侧默认不输出）。
fn kf_log(level: &str, msg: &str) {
    if std::env::var("KF_INDEX_LOG").as_deref() == Ok("1") {
        eprintln!("[kf-index {level}] {msg}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "manual: walkdir fallback end-to-end on temp dir"]
    fn open_and_search_non_admin_fallback() {
        // 在非管理员 Windows 上走 walkdir 回退：用临时目录作根，验证 open/search 端到端。
        let dir = std::env::temp_dir().join(format!("kf-index-open-{}", std::process::id()));
        let sub = dir.join("kf-index-sample");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("my-file.txt"), b"x").unwrap();
        let root = Root {
            drive: 'Z',
            label: dir.to_string_lossy().into_owned(),
        };
        let idx = FileIndex::open(&dir.join("snap"), vec![root]);
        let deadline = Instant::now() + Duration::from_secs(3);
        while idx.entry_count() == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(idx.entry_count() >= 1, "回退扫描应产出条目");
        let reply = idx.search(&SearchRequest {
            text: "myfile".into(),
            max_results: 10,
        });
        assert_eq!(reply.hits.len(), 1, "忽略标点空白应命中 my-file.txt");
        assert!(reply.hits[0].path.ends_with("my-file.txt"));
        let _ = idx.save_snapshot();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
