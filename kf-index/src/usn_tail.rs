//! USN 变更日志追尾：用 `usn-journal-rs` 0.5 读现成日志（不主动创建）。
//!
//! 事件按 USN 顺序应用（由索引线程批量喂入 [`apply_event`]）：
//! - `FILE_DELETE`：按文件引用删除；
//! - `RENAME_NEW_NAME` / `FILE_CREATE`：按 `parent_fid + name` 直接 upsert（不需要解析路径）；
//! - 其它（数据改写/属性）不改变名称与位置，忽略。
//!
//! 跳过 ReFS 的 128 位 ID（`Fid::as_u64() == None`）。

#![cfg(windows)]

use std::time::Duration;

use usn_journal_rs::journal::JournalIterOptions;
use usn_journal_rs::volume::Volume;

use crate::table::FileTable;

/// 追尾产出的事件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailEvent {
    pub file_id: u64,
    /// 父目录文件引用（USN 记录的 ParentFileReferenceNumber）。
    pub parent_id: u64,
    /// 原始 USN reason 位。
    pub reason: u32,
    pub name: String,
    pub is_dir: bool,
}

/// 这些原因位需要应用（过滤 CLOSE / 安全信息 / 数据改写等噪声）。
const INTERESTING_REASON: u32 = usn_journal_rs::UsnReason::FILE_CREATE.bits()
    | usn_journal_rs::UsnReason::FILE_DELETE.bits()
    | usn_journal_rs::UsnReason::RENAME_NEW_NAME.bits();

/// 追尾游标：当前日志实例 ID 与下一条待读 USN。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TailCursor {
    pub journal_id: u64,
    pub next_usn: i64,
}

/// 查询当前日志头（只读，不创建）。日志未激活返回 `Err(...)`。
pub fn query_journal(drive: char) -> Result<usn_journal_rs::journal::UsnJournalData, String> {
    let volume = Volume::from_drive_letter(drive).map_err(|e| format!("open {drive}: {e}"))?;
    volume
        .journal()
        .query()
        .map_err(|e| format!("journal query: {e}"))
}

/// 追一轮：从 `start_usn` 起读完当前已有记录（不等待），返回事件与下一游标。
pub fn tail_once(
    drive: char,
    start_usn: i64,
    max_events: usize,
) -> Result<(Vec<TailEvent>, TailCursor), String> {
    let volume = Volume::from_drive_letter(drive).map_err(|e| format!("open {drive}: {e}"))?;
    let journal = volume.journal();
    let data = journal.query().map_err(|e| format!("journal query: {e}"))?;
    let opts = JournalIterOptions::builder()
        .create_if_missing(false)
        .start_usn(usn_journal_rs::Usn::new(start_usn))
        .reason_mask(usn_journal_rs::UsnReason::from_bits_retain(
            INTERESTING_REASON,
        ))
        .wait_for_more(false)
        .timeout(Duration::ZERO)
        .build()
        .map_err(|e| format!("journal options: {e}"))?;
    let iter = journal
        .try_iter_with_options(opts)
        .map_err(|e| format!("journal iter: {e}"))?;
    let mut events = Vec::new();
    let mut next_usn = start_usn;
    for item in iter {
        if events.len() >= max_events {
            break;
        }
        let entry = match item {
            Ok(e) => e,
            Err(_) => break,
        };
        next_usn = entry.usn.get().max(next_usn);
        let Some(file_id) = entry.fid.as_u64() else {
            continue;
        };
        let Some(parent_id) = entry.parent_fid.as_u64() else {
            continue;
        };
        events.push(TailEvent {
            file_id,
            parent_id,
            reason: entry.reason.bits(),
            name: entry.file_name.to_string_lossy().into_owned(),
            is_dir: entry.is_dir(),
        });
    }
    Ok((
        events,
        TailCursor {
            journal_id: data.journal_id,
            next_usn,
        },
    ))
}

/// 把一条 USN 事件应用到某卷的文件表。返回 `true` 表示文件表发生了变化。
pub fn apply_event(table: &mut FileTable, ev: &TailEvent) -> bool {
    if ev.reason & usn_journal_rs::UsnReason::FILE_DELETE.bits() != 0 {
        return table.remove_fid(ev.file_id);
    }
    let is_rename_new = ev.reason & usn_journal_rs::UsnReason::RENAME_NEW_NAME.bits() != 0;
    let is_create = ev.reason & usn_journal_rs::UsnReason::FILE_CREATE.bits() != 0;
    if !is_rename_new && !is_create {
        return false;
    }
    if ev.name.is_empty() {
        return false;
    }
    table.upsert(ev.file_id, ev.parent_id, &ev.name, ev.is_dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table::ROOT_RECORD;

    const CREATE: u32 = usn_journal_rs::UsnReason::FILE_CREATE.bits();
    const DELETE: u32 = usn_journal_rs::UsnReason::FILE_DELETE.bits();
    const RENAME_NEW: u32 = usn_journal_rs::UsnReason::RENAME_NEW_NAME.bits();
    const DATA_EXTEND: u32 = usn_journal_rs::UsnReason::DATA_EXTEND.bits();

    fn table(items: &[(u64, u32, &str, bool)]) -> FileTable {
        let mut t = FileTable::new(r"C:\");
        for &(fid, parent, name, is_dir) in items {
            t.insert(fid, parent, name, is_dir).unwrap();
        }
        t.refresh_depths();
        t
    }

    fn idx(t: &FileTable, name: &str) -> usize {
        (0..t.len())
            .find(|&i| t.is_alive(i) && t.name(i) == name)
            .unwrap()
    }

    #[test]
    fn directory_rename_moves_descendants() {
        let mut t = table(&[
            (1, ROOT_RECORD, "olddir", true),
            (2, 1, "a.txt", false),
            (3, 1, "sub", true),
            (4, 3, "b.txt", false),
        ]);
        let ev = TailEvent {
            file_id: 1,
            parent_id: u64::from(ROOT_RECORD),
            reason: RENAME_NEW,
            name: "newdir".into(),
            is_dir: true,
        };
        assert!(apply_event(&mut t, &ev));
        assert_eq!(t.path_of(idx(&t, "a.txt")), r"C:\newdir\a.txt");
        assert_eq!(t.path_of(idx(&t, "sub")), r"C:\newdir\sub");
        assert_eq!(t.path_of(idx(&t, "b.txt")), r"C:\newdir\sub\b.txt");
    }

    #[test]
    fn create_adds_entry() {
        let mut t = FileTable::new(r"C:\");
        let ev = TailEvent {
            file_id: 10,
            parent_id: u64::from(ROOT_RECORD),
            reason: CREATE,
            name: "new.txt".into(),
            is_dir: false,
        };
        assert!(apply_event(&mut t, &ev));
        assert_eq!(t.alive_count(), 1);
        assert_eq!(t.name(idx(&t, "new.txt")), "new.txt");
        assert_eq!(t.path_of(0), r"C:\new.txt");
    }

    #[test]
    fn rename_moves_path_and_name() {
        let mut t = table(&[(10, ROOT_RECORD, "old.txt", false)]);
        let ev = TailEvent {
            file_id: 10,
            parent_id: u64::from(ROOT_RECORD),
            reason: RENAME_NEW,
            name: "new.txt".into(),
            is_dir: false,
        };
        assert!(apply_event(&mut t, &ev));
        assert_eq!(t.path_of(idx(&t, "new.txt")), r"C:\new.txt");
    }

    #[test]
    fn delete_removes_entry() {
        let mut t = table(&[(10, ROOT_RECORD, "a.txt", false)]);
        let ev = TailEvent {
            file_id: 10,
            parent_id: u64::from(ROOT_RECORD),
            reason: DELETE,
            name: "a.txt".into(),
            is_dir: false,
        };
        assert!(apply_event(&mut t, &ev));
        assert_eq!(t.alive_count(), 0);
    }

    #[test]
    fn unrelated_reason_is_ignored() {
        let mut t = table(&[(10, ROOT_RECORD, "a.txt", false)]);
        let ev = TailEvent {
            file_id: 10,
            parent_id: u64::from(ROOT_RECORD),
            reason: DATA_EXTEND,
            name: "a.txt".into(),
            is_dir: false,
        };
        assert!(!apply_event(&mut t, &ev));
    }

    #[test]
    fn rename_old_without_new_is_ignored() {
        let mut t = table(&[(10, ROOT_RECORD, "a.txt", false)]);
        let ev = TailEvent {
            file_id: 10,
            parent_id: u64::from(ROOT_RECORD),
            reason: usn_journal_rs::UsnReason::RENAME_OLD_NAME.bits(),
            name: "a.txt".into(),
            is_dir: false,
        };
        assert!(!apply_event(&mut t, &ev));
    }

    #[test]
    fn create_inside_noise_is_skipped() {
        let mut t = table(&[(1, ROOT_RECORD, "node_modules", true)]);
        let ev = TailEvent {
            file_id: 20,
            parent_id: 1,
            reason: CREATE,
            name: "pkg.js".into(),
            is_dir: false,
        };
        assert!(!apply_event(&mut t, &ev));
        assert_eq!(t.alive_count(), 1);
    }
}
