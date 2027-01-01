//! 卷内文件表（Everything / Wox 式紧凑索引）。
//!
//! 只存名字（UTF-8 连续 arena）与父目录记录号，不存完整路径：
//! - 条目 24 字节：`file_id u64` + `name_off u32` + `parent u32` + `name_len u16` + `flags u8` + `depth u8`；
//! - `by_rec: HashMap<u32, u32>`：MFT 记录号 → 条目下标，目录改名/移动只改目录自身一个条目，
//!   子孙路径自动跟随，不重写子树；
//! - 完整路径由 [`FileTable::path_of`] 沿父链现拼（只对 top-K 命中调用）。

use std::collections::HashMap;

/// 根目录（MFT 记录 5）的父记录号哨兵；`path_of` 沿父链走到此为止。
pub const ROOT_RECORD: u32 = 5;
const RECORD_MASK: u64 = 0x0000_FFFF_FFFF_FFFF;

const FLAG_ALIVE: u8 = 1 << 0;
const FLAG_DIR: u8 = 1 << 1;

const MAX_DEPTH: u32 = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    file_id: u64,
    name_off: u32,
    parent: u32,
    name_len: u16,
    flags: u8,
    depth: u8,
}

/// 一卷的文件表。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileTable {
    pub root_label: String,
    names: Vec<u8>,
    entries: Vec<Entry>,
    by_rec: HashMap<u32, u32>,
    free: Vec<u32>,
    next_rec: u32,
}

impl FileTable {
    pub fn new(root_label: impl Into<String>) -> Self {
        Self {
            root_label: root_label.into(),
            names: Vec::new(),
            entries: Vec::new(),
            by_rec: HashMap::new(),
            free: Vec::new(),
            next_rec: 100,
        }
    }

    /// 文件引用的记录号（低 48 位）。
    pub fn record_of(fid: u64) -> u32 {
        (fid & RECORD_MASK) as u32
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn alive_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.flags & FLAG_ALIVE != 0)
            .count()
    }

    pub fn is_empty(&self) -> bool {
        self.alive_count() == 0
    }

    pub fn is_alive(&self, idx: usize) -> bool {
        self.entries[idx].flags & FLAG_ALIVE != 0
    }

    pub fn name(&self, idx: usize) -> &str {
        let e = &self.entries[idx];
        let start = e.name_off as usize;
        let end = start + e.name_len as usize;
        std::str::from_utf8(&self.names[start..end]).unwrap_or("")
    }

    pub fn is_dir(&self, idx: usize) -> bool {
        self.entries[idx].flags & FLAG_DIR != 0
    }

    pub fn parent(&self, idx: usize) -> u32 {
        self.entries[idx].parent
    }

    pub fn file_id(&self, idx: usize) -> u64 {
        self.entries[idx].file_id
    }

    pub fn depth(&self, idx: usize) -> u8 {
        self.entries[idx].depth
    }

    fn names_room(&self, name: &str) -> bool {
        name.len() <= u16::MAX as usize
            && self.names.len().saturating_add(name.len()) <= u32::MAX as usize
    }

    /// 插入一条（记录号不得与现有存活条目重复）；返回条目下标。
    pub fn insert(&mut self, file_id: u64, parent: u32, name: &str, is_dir: bool) -> Option<usize> {
        let rec = Self::record_of(file_id);
        if rec == 0 || self.by_rec.contains_key(&rec) || !self.names_room(name) {
            return None;
        }
        let idx = self.push_entry(file_id, parent, name, is_dir);
        self.by_rec.insert(rec, idx as u32);
        Some(idx)
    }

    /// 回退卷用：分配合成记录号插入，返回（记录号，下标）。
    pub fn insert_synth(&mut self, parent: u32, name: &str, is_dir: bool) -> Option<(u32, usize)> {
        if !self.names_room(name) {
            return None;
        }
        let rec = loop {
            let r = self.next_rec;
            self.next_rec = r.wrapping_add(1).max(100);
            if r != ROOT_RECORD && !self.by_rec.contains_key(&r) {
                break r;
            }
        };
        let idx = self.push_entry(rec as u64, parent, name, is_dir);
        self.by_rec.insert(rec, idx as u32);
        Some((rec, idx))
    }

    fn push_entry(&mut self, file_id: u64, parent: u32, name: &str, is_dir: bool) -> usize {
        let name_off = self.names.len() as u32;
        self.names.extend_from_slice(name.as_bytes());
        let mut flags = FLAG_ALIVE;
        if is_dir {
            flags |= FLAG_DIR;
        }
        let entry = Entry {
            file_id,
            name_off,
            parent,
            name_len: name.len() as u16,
            flags,
            depth: 0,
        };
        match self.free.pop() {
            Some(slot) => {
                self.entries[slot as usize] = entry;
                slot as usize
            }
            None => {
                self.entries.push(entry);
                self.entries.len() - 1
            }
        }
    }

    pub fn find_by_rec(&self, rec: u32) -> Option<usize> {
        let &i = self.by_rec.get(&rec)?;
        (self.is_alive(i as usize)).then_some(i as usize)
    }

    pub fn find_by_fid(&self, fid: u64) -> Option<usize> {
        let rec = Self::record_of(fid);
        let &i = self.by_rec.get(&rec)?;
        let i = i as usize;
        (self.is_alive(i) && self.entries[i].file_id == fid).then_some(i)
    }

    pub fn remove_rec(&mut self, rec: u32) -> bool {
        let Some(i) = self.by_rec.remove(&rec) else {
            return false;
        };
        let idx = i as usize;
        if !self.is_alive(idx) {
            return false;
        }
        self.entries[idx].flags &= !FLAG_ALIVE;
        self.free.push(idx as u32);
        true
    }

    /// 按文件引用删除（序号不匹配时不删，避免误删被复用的记录）。
    pub fn remove_fid(&mut self, fid: u64) -> bool {
        let rec = Self::record_of(fid);
        if let Some(&i) = self.by_rec.get(&rec) {
            if self.entries[i as usize].file_id != fid {
                return false;
            }
        }
        self.remove_rec(rec)
    }

    /// USN 创建/改名：按文件引用 upsert（记录号复用且序号不同 → 替换旧条目）。
    pub fn upsert(&mut self, fid: u64, parent_fid: u64, name: &str, is_dir: bool) -> bool {
        let rec = Self::record_of(fid);
        let parent = Self::record_of(parent_fid);
        if name.is_empty() || rec == 0 || !self.names_room(name) {
            return false;
        }
        if let Some(&i) = self.by_rec.get(&rec) {
            if self.entries[i as usize].file_id != fid {
                self.remove_rec(rec);
            }
        }
        let valid = self.chain_valid(parent) && !crate::model::is_noise_name(name);
        let existing = self.by_rec.get(&rec).copied().map(|i| i as usize);
        let Some(i) = existing else {
            if !valid {
                return false;
            }
            let depth = self.depth_for(parent);
            let Some(idx) = self.insert(fid, parent, name, is_dir) else {
                return false;
            };
            self.entries[idx].depth = depth;
            return true;
        };
        if !valid {
            self.remove_rec(rec);
            return true;
        }
        let old_parent = self.entries[i].parent;
        let old_dir = self.is_dir(i);
        let same_name = self.name(i) == name;
        if same_name && old_parent == parent && old_dir == is_dir {
            return false;
        }
        if !same_name {
            let off = self.names.len() as u32;
            self.names.extend_from_slice(name.as_bytes());
            self.entries[i].name_off = off;
            self.entries[i].name_len = name.len() as u16;
        }
        let depth = self.depth_for(parent);
        self.entries[i].parent = parent;
        self.entries[i].flags = if is_dir {
            FLAG_ALIVE | FLAG_DIR
        } else {
            FLAG_ALIVE
        };
        self.entries[i].depth = depth;
        true
    }

    /// 父记录到根目录的链路是否有效（父目录必须存在且不在噪声目录内）。
    fn chain_valid(&self, parent: u32) -> bool {
        let mut rec = parent;
        let mut steps = 0u32;
        loop {
            if rec == ROOT_RECORD {
                return true;
            }
            let Some(&i) = self.by_rec.get(&rec) else {
                return false;
            };
            let i = i as usize;
            if !self.is_alive(i) || crate::model::is_noise_name(self.name(i)) {
                return false;
            }
            let next = self.entries[i].parent;
            if next == rec {
                return false;
            }
            rec = next;
            steps += 1;
            if steps > MAX_DEPTH {
                return false;
            }
        }
    }

    /// 某父目录下子条目的深度（根的子项为 1）。
    fn depth_for(&self, parent: u32) -> u8 {
        let mut depth = 1u32;
        let mut rec = parent;
        let mut steps = 0u32;
        loop {
            if rec == ROOT_RECORD {
                break;
            }
            let Some(&i) = self.by_rec.get(&rec) else {
                break;
            };
            let i = i as usize;
            if !self.is_alive(i) {
                break;
            }
            depth = depth.saturating_add(1);
            let next = self.entries[i].parent;
            if next == rec {
                break;
            }
            rec = next;
            steps += 1;
            if steps > MAX_DEPTH {
                break;
            }
        }
        depth.min(255) as u8
    }

    /// 沿父链拼出完整路径（仅对 top-K 命中调用）。
    pub fn path_of(&self, idx: usize) -> String {
        let mut parts: Vec<&str> = Vec::with_capacity(8);
        let mut i = idx;
        let mut steps = 0u32;
        loop {
            if !self.is_alive(i) {
                break;
            }
            parts.push(self.name(i));
            let parent = self.entries[i].parent;
            match self.by_rec.get(&parent).copied() {
                Some(p) if p as usize != i && steps < MAX_DEPTH => {
                    i = p as usize;
                    steps += 1;
                }
                _ => break,
            }
        }
        let mut out = self.root_label.trim_end_matches(['\\', '/']).to_string();
        for name in parts.iter().rev() {
            out.push('\\');
            out.push_str(name);
        }
        out
    }

    /// 按父链重算所有存活条目的 `depth`（反序列化/批量插入后调用）。
    pub fn refresh_depths(&mut self) {
        let n = self.entries.len();
        for i in 0..n {
            if !self.is_alive(i) {
                continue;
            }
            let parent = self.entries[i].parent;
            let d = self.depth_for(parent);
            self.entries[i].depth = d;
        }
    }

    /// 去噪 + 去掉父子链断开的孤儿，并重排 arena；同时按链长写入 `depth`。
    pub fn prune_and_compact(&mut self) {
        let n = self.entries.len();
        let mut keep = vec![false; n];
        let mut depths = vec![0u8; n];
        for i in 0..n {
            if !self.is_alive(i) {
                continue;
            }
            let mut chain_len = 0u32;
            let mut cur = i;
            let mut ok = true;
            let mut steps = 0u32;
            loop {
                if !self.is_alive(cur) || crate::model::is_noise_name(self.name(cur)) {
                    ok = false;
                    break;
                }
                chain_len += 1;
                let rec = Self::record_of(self.entries[cur].file_id);
                let parent = self.entries[cur].parent;
                if parent == ROOT_RECORD {
                    break;
                }
                if parent == rec {
                    ok = false;
                    break;
                }
                match self.by_rec.get(&parent).copied() {
                    Some(p) if p as usize != cur && steps < MAX_DEPTH => {
                        cur = p as usize;
                        steps += 1;
                    }
                    _ => {
                        ok = false;
                        break;
                    }
                }
            }
            if ok {
                keep[i] = true;
                depths[i] = chain_len.min(255) as u8;
            }
        }
        let mut next = FileTable::new(self.root_label.clone());
        next.next_rec = self.next_rec;
        for i in 0..n {
            if !keep[i] {
                continue;
            }
            let e = &self.entries[i];
            let name = self.name(i);
            let file_id = e.file_id;
            let parent = e.parent;
            let is_dir = self.is_dir(i);
            if let Some(ni) = next.insert(file_id, parent, name, is_dir) {
                next.entries[ni].depth = depths[i];
            }
        }
        *self = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> FileTable {
        // C:\docs\my-file.txt / C:\docs\sub / C:\other\a.txt
        let mut t = FileTable::new(r"C:\");
        t.insert(1, ROOT_RECORD, "docs", true).unwrap();
        t.insert(2, ROOT_RECORD, "other", true).unwrap();
        t.insert(10, ROOT_RECORD, "root.txt", false).unwrap();
        t.insert(3, 1, "my-file.txt", false).unwrap();
        t.insert(4, 2, "a.txt", false).unwrap();
        t
    }

    fn find(t: &FileTable, name: &str) -> usize {
        (0..t.len())
            .find(|&i| t.is_alive(i) && t.name(i) == name)
            .unwrap()
    }

    #[test]
    fn path_composed_from_parent_chain() {
        let t = table();
        assert_eq!(t.path_of(find(&t, "my-file.txt")), r"C:\docs\my-file.txt");
        assert_eq!(t.path_of(find(&t, "a.txt")), r"C:\other\a.txt");
        assert_eq!(t.path_of(find(&t, "root.txt")), r"C:\root.txt");
        assert_eq!(t.path_of(find(&t, "docs")), r"C:\docs");
        assert_eq!(t.alive_count(), 5);
    }

    #[test]
    fn directory_rename_moves_descendants_without_rewrite() {
        let mut t = table();
        let dir = find(&t, "docs");
        let fid = t.file_id(dir);
        assert!(t.upsert(fid, u64::from(ROOT_RECORD), "newdir", true));
        assert_eq!(t.path_of(find(&t, "my-file.txt")), r"C:\newdir\my-file.txt");
    }

    #[test]
    fn upsert_replaces_reused_record() {
        let mut t = table();
        // 同记录号、不同序号 → 替换旧条目
        let new_fid = (2u64 << 48) | 3; // 记录号 3 被新序号复用
        assert!(t.upsert(new_fid, u64::from(ROOT_RECORD), "rebirth.txt", false));
        assert_eq!(t.path_of(find(&t, "rebirth.txt")), r"C:\rebirth.txt");
        assert!(t.find_by_fid(new_fid).is_some());
    }

    #[test]
    fn prune_drops_noise_and_orphans() {
        let mut t = FileTable::new(r"D:\");
        t.insert(1, ROOT_RECORD, "proj", true).unwrap();
        t.insert(2, 1, "node_modules", true).unwrap();
        t.insert(3, 2, "pkg.js", false).unwrap();
        t.insert(4, 1, "main.rs", false).unwrap();
        t.insert(5, 999, "orphan", false).unwrap();
        t.prune_and_compact();
        let names: Vec<&str> = (0..t.len()).map(|i| t.name(i)).collect();
        assert_eq!(names, vec!["proj", "main.rs"]);
        assert_eq!(t.depth(find(&t, "main.rs")), 2);
        assert_eq!(t.path_of(find(&t, "main.rs")), r"D:\proj\main.rs");
    }

    #[test]
    fn delete_marks_dead_and_reuses_slot() {
        let mut t = table();
        let i = find(&t, "a.txt");
        let fid = t.file_id(i);
        assert!(t.remove_fid(fid));
        assert!(!t.remove_fid(fid));
        assert_eq!(t.alive_count(), 4);
        let new = t.insert(77, ROOT_RECORD, "new.txt", false).unwrap();
        assert_eq!(t.name(new), "new.txt");
        assert_eq!(t.path_of(new), r"C:\new.txt");
    }
}
