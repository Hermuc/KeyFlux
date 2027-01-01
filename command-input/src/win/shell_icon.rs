//! 安全图标提取 + 进程内缓存。
//!
//! 旧实现经 `SHGetFileInfo` 拿 `HICON`、再 `DrawIconEx` 落到 DIB。安全迁移后
//! 不再触碰 `HICON`/GDI 像素读取（winsafe 的 `GetDIBits` 是 unsafe）：
//!
//! - `.ico` 文件：直接用 `image`（纯安全 API）解码为 RGBA；
//! - `.exe` / `.dll` 等 PE 内嵌图标：安全解析 PE 资源节（RT_GROUP_ICON +
//!   RT_ICON），拼成内存 ICO 后交给 `image` 解码；
//! - 其它路径（文件夹、按扩展名关联的系统图标等）：返回 `None` —— 结果行保持
//!   原有「图标位留空、文字照常绘制」的降级形态（与旧实现提取失败路径一致）。
//!
//! 与旧 `SHGetFileInfo` 的行为差异：不再查询 Shell 关联（例如 `.txt` 的记事本
//! 图标、文件夹图标）；仅能解码可安全读取的图标文件/PE 资源。详见迁移报告。

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

/// 缓存容量上限 (每次会话结果 ≤ 数十行; 超限 = 整体清空重来, 简单且正确)。
const CACHE_CAP: usize = 512;

/// 解码后的直通 RGBA 图标（行内绘制交给 `GdiCanvas::draw_image_rgba`）。
#[derive(Debug, Clone)]
pub struct IconImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// 图标缓存 (path → 解码结果)。`None` 也会缓存，避免不存在图标反复读盘。
pub struct IconCache {
    map: RefCell<HashMap<String, Option<Rc<IconImage>>>>,
}

impl Default for IconCache {
    fn default() -> Self {
        Self::new()
    }
}

impl IconCache {
    pub fn new() -> Self {
        Self {
            map: RefCell::new(HashMap::new()),
        }
    }

    /// 取路径图标（RGBA）；失败返回 `None`（结果行只画文字，不带崩渲染）。
    pub fn get(&self, path: &str) -> Option<Rc<IconImage>> {
        if let Some(cached) = self.map.borrow().get(path) {
            return cached.clone();
        }
        let icon = Self::extract(path).map(Rc::new);
        let mut map = self.map.borrow_mut();
        if map.len() >= CACHE_CAP {
            map.clear();
        }
        map.insert(path.to_string(), icon.clone());
        icon
    }

    /// 清空缓存。
    pub fn clear(&self) {
        self.map.borrow_mut().clear();
    }

    fn extract(path: &str) -> Option<IconImage> {
        if path.is_empty() {
            return None;
        }
        let p = Path::new(path);
        let ext = p
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())?;
        match ext.as_str() {
            "ico" => {
                let bytes = std::fs::read(p).ok()?;
                decode_ico(&bytes)
            }
            "exe" | "dll" | "scr" | "cpl" | "ocx" => {
                let bytes = std::fs::read(p).ok()?;
                let ico = extract_pe_icon(&bytes)?;
                decode_ico(&ico)
            }
            _ => None,
        }
    }
}

impl Drop for IconCache {
    fn drop(&mut self) {
        self.clear();
    }
}

fn decode_ico(bytes: &[u8]) -> Option<IconImage> {
    let image = image::load_from_memory_with_format(bytes, image::ImageFormat::Ico).ok()?;
    let rgba = image.to_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    Some(IconImage {
        width,
        height,
        rgba: rgba.into_raw(),
    })
}

// ---- PE 资源解析（只读字节切片，全程安全 Rust）----

fn read_u16(bytes: &[u8], off: usize) -> Option<u16> {
    let slice = bytes.get(off..off.checked_add(2)?)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32(bytes: &[u8], off: usize) -> Option<u32> {
    let slice = bytes.get(off..off.checked_add(4)?)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// 节表项：(VirtualAddress, VirtualSize, SizeOfRawData, PointerToRawData)。
type Section = (u32, u32, u32, u32);

fn rva_to_offset(sections: &[Section], rva: u32) -> Option<usize> {
    for &(vaddr, vsize, raw_size, raw_ptr) in sections {
        let span = vsize.max(raw_size);
        let end = vaddr.checked_add(span)?;
        if rva >= vaddr && rva < end {
            let delta = rva.checked_sub(vaddr)?;
            if delta >= raw_size {
                return None; // 落在未初始化数据（BSS）里
            }
            return raw_ptr.checked_add(delta).map(|v| v as usize);
        }
    }
    None
}

struct PeView<'a> {
    bytes: &'a [u8],
    sections: Vec<Section>,
    resource_root: usize,
}

impl<'a> PeView<'a> {
    fn parse(bytes: &'a [u8]) -> Option<Self> {
        if bytes.get(0..2)? != b"MZ" {
            return None;
        }
        let e_lfanew = read_u32(bytes, 0x3C)? as usize;
        if bytes.get(e_lfanew..e_lfanew.checked_add(4)?)? != b"PE\0\0" {
            return None;
        }
        let coff = e_lfanew.checked_add(4)?;
        let num_sections = usize::from(read_u16(bytes, coff.checked_add(2)?)?);
        let size_opt = usize::from(read_u16(bytes, coff.checked_add(16)?)?);
        let opt = coff.checked_add(20)?;
        let (dir_off, num_off) = match read_u16(bytes, opt)? {
            0x10B => (opt.checked_add(96)?, opt.checked_add(92)?),
            0x20B => (opt.checked_add(112)?, opt.checked_add(108)?),
            _ => return None,
        };
        let num_dirs = read_u32(bytes, num_off)? as usize;
        if num_dirs <= 2 {
            return None;
        }
        let res_entry = dir_off.checked_add(2 * 8)?;
        let res_rva = read_u32(bytes, res_entry)?;
        let res_size = read_u32(bytes, res_entry.checked_add(4)?)?;
        if res_rva == 0 || res_size == 0 {
            return None;
        }
        let sec_start = opt.checked_add(size_opt)?;
        let mut sections = Vec::with_capacity(num_sections);
        for i in 0..num_sections {
            let off = sec_start.checked_add(i.checked_mul(40)?)?;
            let vsize = read_u32(bytes, off.checked_add(8)?)?;
            let vaddr = read_u32(bytes, off.checked_add(12)?)?;
            let raw_size = read_u32(bytes, off.checked_add(16)?)?;
            let raw_ptr = read_u32(bytes, off.checked_add(20)?)?;
            sections.push((vaddr, vsize, raw_size, raw_ptr));
        }
        let resource_root = rva_to_offset(&sections, res_rva)?;
        Some(Self {
            bytes,
            sections,
            resource_root,
        })
    }

    /// 资源目录里的条目迭代：(id, offset_to_data 原始值)。
    fn entries(&self, dir_off: usize) -> Option<Vec<(u32, u32)>> {
        let named = usize::from(read_u16(self.bytes, dir_off.checked_add(12)?)?);
        let ids = usize::from(read_u16(self.bytes, dir_off.checked_add(14)?)?);
        let mut out = Vec::with_capacity(ids);
        let start = dir_off
            .checked_add(16)?
            .checked_add(named.checked_mul(8)?)?;
        for i in 0..ids {
            let off = start.checked_add(i.checked_mul(8)?)?;
            let id = read_u32(self.bytes, off)?;
            let data = read_u32(self.bytes, off.checked_add(4)?)?;
            out.push((id, data));
        }
        Some(out)
    }

    /// 根目录下按类型 ID 找子目录偏移。
    fn type_dir(&self, type_id: u32) -> Option<usize> {
        for (id, data) in self.entries(self.resource_root)? {
            if id == type_id && (data & 0x8000_0000) != 0 {
                return self
                    .resource_root
                    .checked_add((data & 0x7FFF_FFFF) as usize);
            }
        }
        None
    }

    /// 某类型目录下按资源 ID 找到叶数据 (rva, size)。
    fn resource_data(&self, type_id: u32, res_id: u32) -> Option<(u32, u32)> {
        let type_dir = self.type_dir(type_id)?;
        let mut lang_dir = None;
        for (id, data) in self.entries(type_dir)? {
            if id == res_id && (data & 0x8000_0000) != 0 {
                lang_dir = self
                    .resource_root
                    .checked_add((data & 0x7FFF_FFFF) as usize);
                break;
            }
        }
        let lang_dir = lang_dir?;
        let (_, leaf) = self.entries(lang_dir)?.into_iter().next()?;
        if (leaf & 0x8000_0000) != 0 {
            return None;
        }
        let data_entry = self
            .resource_root
            .checked_add((leaf & 0x7FFF_FFFF) as usize)?;
        let rva = read_u32(self.bytes, data_entry)?;
        let size = read_u32(self.bytes, data_entry.checked_add(4)?)?;
        Some((rva, size))
    }

    fn slice_at_rva(&self, rva: u32, size: usize) -> Option<&'a [u8]> {
        let off = rva_to_offset(&self.sections, rva)?;
        self.bytes.get(off..off.checked_add(size)?)
    }

    /// 首个图标组资源 ID。
    fn first_group_id(&self) -> Option<u32> {
        let dir = self.type_dir(14)?;
        self.entries(dir)?.into_iter().next().map(|(id, _)| id)
    }
}

struct GroupEntry {
    width: u8,
    height: u8,
    color_count: u8,
    planes: u16,
    bit_count: u16,
    res_id: u16,
}

fn parse_group(bytes: &[u8]) -> Option<Vec<GroupEntry>> {
    let count = usize::from(read_u16(bytes, 4)?);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let off = 6usize.checked_add(i.checked_mul(14)?)?;
        let slice = bytes.get(off..off.checked_add(14)?)?;
        out.push(GroupEntry {
            width: slice[0],
            height: slice[1],
            color_count: slice[2],
            planes: u16::from_le_bytes([slice[4], slice[5]]),
            bit_count: u16::from_le_bytes([slice[6], slice[7]]),
            res_id: u16::from_le_bytes([slice[12], slice[13]]),
        });
    }
    Some(out)
}

fn entry_score(e: &GroupEntry) -> u32 {
    let w = if e.width == 0 {
        256u32
    } else {
        u32::from(e.width)
    };
    let h = if e.height == 0 {
        256u32
    } else {
        u32::from(e.height)
    };
    let depth = u32::from(e.bit_count).max(1);
    w.saturating_mul(h).saturating_mul(depth)
}

/// 从一个 PE 文件里取出最大图标组的 ICO 字节。
fn extract_pe_icon(bytes: &[u8]) -> Option<Vec<u8>> {
    let pe = PeView::parse(bytes)?;
    let group_id = pe.first_group_id()?;
    let (group_rva, group_size) = pe.resource_data(14, group_id)?;
    let group_bytes = pe.slice_at_rva(group_rva, group_size as usize)?;
    let entries = parse_group(group_bytes)?;
    let best = entries.iter().max_by_key(|e| entry_score(e))?;
    let (icon_rva, icon_size) = pe.resource_data(3, u32::from(best.res_id))?;
    let icon_bytes = pe.slice_at_rva(icon_rva, icon_size as usize)?;
    Some(build_ico(best, icon_bytes))
}

fn build_ico(entry: &GroupEntry, image_bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(22 + image_bytes.len());
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type = icon
    out.extend_from_slice(&1u16.to_le_bytes()); // count
    out.push(entry.width);
    out.push(entry.height);
    out.push(entry.color_count);
    out.push(0); // reserved
    out.extend_from_slice(&entry.planes.to_le_bytes());
    out.extend_from_slice(&entry.bit_count.to_le_bytes());
    let len = u32::try_from(image_bytes.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&22u32.to_le_bytes());
    out.extend_from_slice(image_bytes);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 最小可解析 PE（只有 DOS/PE 头 + 无资源目录）不应 panic，直接返回 None。
    #[test]
    fn malformed_pe_is_rejected() {
        assert!(extract_pe_icon(&[]).is_none());
        assert!(extract_pe_icon(b"not a pe").is_none());
        assert!(extract_pe_icon(b"MZ").is_none());
    }
}
