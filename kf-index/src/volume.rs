//! 卷信息辅助（安全 API：winsafe `GetVolumeInformation`）。

/// 读取盘符对应卷的序列号（如 `C` → `C:\`）。只读元数据。
#[cfg(windows)]
pub fn serial_of(drive: char) -> Option<u64> {
    let root = format!("{drive}:\\");
    let mut serial: u32 = 0;
    winsafe::GetVolumeInformation(Some(&root), None, Some(&mut serial), None, None, None)
        .ok()
        .map(|_| u64::from(serial))
}

/// 非 Windows：无卷序列号。
#[cfg(not(windows))]
pub fn serial_of(_drive: char) -> Option<u64> {
    None
}

/// 卷文件系统是否为 NTFS（MFT 枚举首扫仅对 NTFS 卷尝试）。
#[cfg(windows)]
pub fn is_ntfs(drive: char) -> bool {
    let root = format!("{drive}:\\");
    let mut fs_name = String::new();
    winsafe::GetVolumeInformation(Some(&root), None, None, None, None, Some(&mut fs_name))
        .map(|_| fs_name.eq_ignore_ascii_case("NTFS"))
        .unwrap_or(false)
}
