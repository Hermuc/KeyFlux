//! 快照持久化（标准库自定义小端二进制格式，KFI v3）。
//!
//! 单卷一个文件：`[magic "KFI1"][version u32][serial u64][journal_id u64][next_usn i64]
//! [count u32]`，每条存活条目：`[file_id u64][parent u32][is_dir u8][name_len u16][name UTF-8]`。
//! 只落名字与父记录号，路径不落盘（由 [`FileTable::path_of`] 现拼）。
//! 写盘走 `BufWriter` 流式写出，不构造整块缓冲；加载同样流式。

use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use crate::table::FileTable;

pub const MAGIC: &[u8; 4] = b"KFI1";
/// 3：条目 = file_id/parent/is_dir/name（name+parent 模型，无完整路径）。
pub const VERSION: u32 = 3;

/// 快照头（卷序列号 + USN 游标）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SnapshotHeader {
    pub serial: u64,
    pub journal_id: u64,
    pub next_usn: i64,
}

/// 加载后的快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedSnapshot {
    pub header: SnapshotHeader,
    pub table: FileTable,
}

/// 编码快照到内存（测试用）。
pub fn encode(header: &SnapshotHeader, table: &FileTable) -> Vec<u8> {
    let mut out = Vec::with_capacity(40 + table.alive_count() * 40);
    // 写 Vec 不会失败。
    let _ = write_header(&mut out, header, table.alive_count() as u32);
    for i in 0..table.len() {
        if table.is_alive(i) {
            let _ = write_entry(&mut out, table, i);
        }
    }
    out
}

/// 解码快照；任何结构错误返回 `Err`。
pub fn decode(bytes: &[u8], root_label: &str) -> io::Result<LoadedSnapshot> {
    let mut cur = Cursor { bytes, pos: 0 };
    if cur.take(4)? != MAGIC {
        return Err(bad("bad magic"));
    }
    let version = cur.u32()?;
    if version != VERSION {
        return Err(bad("unsupported version"));
    }
    let header = SnapshotHeader {
        serial: cur.u64()?,
        journal_id: cur.u64()?,
        next_usn: cur.u64()? as i64,
    };
    let count = cur.u32()? as usize;
    let mut table = FileTable::new(root_label);
    for _ in 0..count {
        let file_id = cur.u64()?;
        let parent = cur.u32()?;
        let is_dir = cur.take(1)?[0] != 0;
        let name_len = u16::from_le_bytes(cur.take(2)?.try_into().unwrap()) as usize;
        let name = std::str::from_utf8(cur.take(name_len)?)
            .map_err(|_| bad("invalid utf8"))?
            .to_string();
        if table.insert(file_id, parent, &name, is_dir).is_none() {
            return Err(bad("duplicate or invalid entry"));
        }
    }
    table.refresh_depths();
    Ok(LoadedSnapshot { header, table })
}

/// 原子写快照到 `path`（先写 `path.tmp` 再 rename）；流式写出，不克隆表。
pub fn save(path: &Path, header: &SnapshotHeader, table: &FileTable) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp: PathBuf = {
        let mut p = path.as_os_str().to_os_string();
        p.push(".tmp");
        PathBuf::from(p)
    };
    {
        let file = std::fs::File::create(&tmp)?;
        let mut w = BufWriter::with_capacity(256 * 1024, file);
        write_header(&mut w, header, table.alive_count() as u32)?;
        let mut buf = Vec::with_capacity(64);
        for i in 0..table.len() {
            if !table.is_alive(i) {
                continue;
            }
            buf.clear();
            write_entry(&mut buf, table, i).map_err(io::Error::other)?;
            w.write_all(&buf)?;
        }
        w.flush()?;
        w.get_ref().sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

/// 流式读快照，避免整文件载入内存后再解码的双份峰值；文件不存在返回 `Ok(None)`。
pub fn load(path: &Path, root_label: &str) -> io::Result<Option<LoadedSnapshot>> {
    let f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut r = BufReader::with_capacity(256 * 1024, f);
    let mut magic = [0u8; 4];
    r.read_exact(&mut magic)?;
    if &magic != MAGIC {
        return Err(bad("bad magic"));
    }
    let version = read_u32(&mut r)?;
    if version != VERSION {
        return Err(bad("unsupported version"));
    }
    let header = SnapshotHeader {
        serial: read_u64(&mut r)?,
        journal_id: read_u64(&mut r)?,
        next_usn: read_u64(&mut r)? as i64,
    };
    let count = read_u32(&mut r)? as usize;
    let mut table = FileTable::new(root_label);
    for _ in 0..count {
        let file_id = read_u64(&mut r)?;
        let parent = read_u32(&mut r)?;
        let mut dir = [0u8; 1];
        r.read_exact(&mut dir)?;
        let name_len = read_u16(&mut r)? as usize;
        let mut name = vec![0u8; name_len];
        r.read_exact(&mut name)?;
        let name = String::from_utf8(name).map_err(|_| bad("invalid utf8"))?;
        if table.insert(file_id, parent, &name, dir[0] != 0).is_none() {
            return Err(bad("duplicate or invalid entry"));
        }
    }
    table.refresh_depths();
    Ok(Some(LoadedSnapshot { header, table }))
}

fn write_header(out: &mut impl Write, header: &SnapshotHeader, count: u32) -> io::Result<()> {
    let mut buf = [0u8; 36];
    buf[0..4].copy_from_slice(MAGIC);
    buf[4..8].copy_from_slice(&VERSION.to_le_bytes());
    buf[8..16].copy_from_slice(&header.serial.to_le_bytes());
    buf[16..24].copy_from_slice(&header.journal_id.to_le_bytes());
    buf[24..32].copy_from_slice(&header.next_usn.to_le_bytes());
    buf[32..36].copy_from_slice(&count.to_le_bytes());
    out.write_all(&buf)
}

fn write_entry(out: &mut impl Write, table: &FileTable, i: usize) -> io::Result<()> {
    let mut buf = [0u8; 15];
    buf[0..8].copy_from_slice(&table.file_id(i).to_le_bytes());
    buf[8..12].copy_from_slice(&table.parent(i).to_le_bytes());
    buf[12] = u8::from(table.is_dir(i));
    let name = table.name(i).as_bytes();
    buf[13..15].copy_from_slice(&(name.len() as u16).to_le_bytes());
    out.write_all(&buf)?;
    out.write_all(name)
}

fn read_u16(r: &mut impl Read) -> io::Result<u16> {
    let mut b = [0u8; 2];
    r.read_exact(&mut b)?;
    Ok(u16::from_le_bytes(b))
}

fn read_u32(r: &mut impl Read) -> io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn read_u64(r: &mut impl Read) -> io::Result<u64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)?;
    Ok(u64::from_le_bytes(b))
}

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        let end = self.pos.checked_add(n).ok_or_else(|| bad("overflow"))?;
        if end > self.bytes.len() {
            return Err(bad("truncated"));
        }
        let s = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table::ROOT_RECORD;

    fn sample_table() -> FileTable {
        let mut t = FileTable::new(r"C:\");
        t.insert(1, ROOT_RECORD, "docs", true).unwrap();
        t.insert(2, 1, "a.txt", false).unwrap();
        t.insert(3, 1, "中文目录", true).unwrap();
        t.refresh_depths();
        t
    }

    fn sample_header() -> SnapshotHeader {
        SnapshotHeader {
            serial: 0x1234,
            journal_id: 0xABCD,
            next_usn: 4200,
        }
    }

    #[test]
    fn round_trip() {
        let table = sample_table();
        let bytes = encode(&sample_header(), &table);
        let back = decode(&bytes, r"C:\").unwrap();
        assert_eq!(back.header, sample_header());
        assert_eq!(back.table.alive_count(), 3);
        assert_eq!(back.table.path_of(1), r"C:\docs\a.txt");
        assert_eq!(back.table.path_of(2), r"C:\docs\中文目录");
    }

    #[test]
    fn rejects_bad_magic_and_version() {
        let mut bytes = encode(&sample_header(), &sample_table());
        bytes[0] = b'X';
        assert!(decode(&bytes, r"C:\").is_err());
        let mut bytes = encode(&sample_header(), &sample_table());
        bytes[4..8].copy_from_slice(&99u32.to_le_bytes());
        assert!(decode(&bytes, r"C:\").is_err());
    }

    #[test]
    fn rejects_truncated() {
        let bytes = encode(&sample_header(), &sample_table());
        assert!(decode(&bytes[..bytes.len() - 1], r"C:\").is_err());
    }
}
