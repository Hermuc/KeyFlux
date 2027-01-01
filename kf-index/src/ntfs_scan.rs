//! NTFS 首扫：借鉴 Everything 的做法，用 `usn-journal-rs` 的 MFT 枚举
//! （`FSCTL_ENUM_USN_DATA`）一次顺序读出卷上的全部文件记录，直接写进 [`FileTable`]。
//!
//! 只读；需要管理员（`Volume::from_drive_letter` 打开 `\\.\X:`）。
//! 跳过 NTFS 保留元文件（记录号 < 16，含 `$MFT`/`$Extend`）与 ReFS 128 位 ID；
//! 最后 `prune_and_compact` 去掉噪声目录及其子孙、父子链断开的孤儿。

#![cfg(windows)]

use usn_journal_rs::mft::{MftIterOptions, UsnRecordVersion};
use usn_journal_rs::volume::Volume;

use crate::table::FileTable;

/// 首扫结果。
pub struct ScanResult {
    pub serial: u64,
    pub table: FileTable,
}

/// 读一卷的 MFT 并构建文件表。`drive` 为盘符（如 `'C'`）；`root_label` 如 `C:\`。
pub fn scan_ntfs_volume(drive: char, root_label: &str) -> Result<ScanResult, String> {
    let volume = Volume::from_drive_letter(drive).map_err(|e| format!("open {drive}: {e}"))?;
    let serial = crate::volume::serial_of(drive).unwrap_or(0);

    // 默认 `MaxMajorVersion=3` 在 NTFS 上也会返回 USN_RECORD_V3（128 位 Fid，`as_u64()` 为 None），
    // 强制 V2 才能拿到 64 位文件引用（记录号低 48 位 + 序号高 16 位）。
    let opts = MftIterOptions::builder()
        .max_usn_record_version(UsnRecordVersion::V2)
        .build()
        .map_err(|e| format!("mft options: {e}"))?;
    let mut table = FileTable::new(root_label);
    let mut ok = 0usize;
    let mut errs = 0usize;
    for item in volume.mft().iter_with_options(opts) {
        let e = match item {
            Ok(e) => {
                ok += 1;
                e
            }
            Err(_) => {
                errs += 1;
                continue;
            }
        };
        let Some(fid) = e.fid.as_u64() else {
            continue; // ReFS 128 位 ID
        };
        let Some(parent_fid) = e.parent_fid.as_u64() else {
            continue;
        };
        let rec = FileTable::record_of(fid);
        let name = e.file_name.to_string_lossy();
        if rec < 16 || name.is_empty() || name == "." {
            continue;
        }
        let _ = table.insert(fid, FileTable::record_of(parent_fid), &name, e.is_dir());
    }
    if ok == 0 || table.is_empty() {
        return Err(format!("mft 枚举无可用条目（ok={ok}, err={errs}）"));
    }
    table.prune_and_compact();
    Ok(ScanResult { serial, table })
}
