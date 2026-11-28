//! 剪贴板全格式快照与恢复（对应 `SelectionContext.ahk:17-34` 的 `ClipboardAll`）。
//!
//! # 为什么必须保存「全部格式」而不只是文本
//!
//! `SelectionContext.ahk:3-4` 记录了原因：
//!
//! > 剪贴板保存采用 ClipboardAll 完整快照（GetSelectedContent 语义，避免丢失
//! > 文件类剪贴板内容）。
//!
//! 用户剪贴板里可能是：
//!
//! | 格式 | 场景 |
//! |---|---|
//! | `CF_UNICODETEXT` | 复制了一段文字 |
//! | `CF_HDROP` | 在资源管理器里复制了文件 |
//! | `CF_DIB` / `CF_BITMAP` | 截图工具复制的图片 |
//! | `HTML Format` / `RTF` | 从浏览器或 Word 复制的富文本 |
//!
//! **如果只保存文本，恢复时会把文件列表、图片、富文本全弄丢。** 用户按一次
//! 快捷键去搜东西，回来发现剪贴板里刚复制的 10 个文件没了 —— 这是不可接受的。
//!
//! # 恢复必须是「尽力而为」，不是「必须成功」
//!
//! 某些格式（如 `CF_BITMAP`）的句柄归系统所有，`GetClipboardData` 返回的
//! 句柄不能直接 `SetClipboardData` 回去，必须复制数据。而某些格式的数据
//! 复制起来有坑（如 `CF_METAFILEPICT` 带子句柄）。
//!
//! 所以这里的设计是：
//!
//! 1. 能复制的格式复制（绝大多数）
//! 2. 复制失败的格式**记录但跳过**，不阻止其余格式恢复
//! 3. 恢复结果带一个「跳过了几个格式」的计数，供调用方决定是否提示
//!
//! 宁可恢复 90% 也不能因为一个格式失败导致整个剪贴板空掉。

/// 剪贴板里保存的一个格式。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedFormat {
    /// 剪贴板格式 ID（`CF_*` 或注册格式）。
    pub format: u32,
    /// 格式的原始字节。`None` 表示该格式存在但**无法复制**（见模块文档）。
    pub data: Option<Vec<u8>>,
}

/// 一次剪贴板快照。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClipboardSnapshot {
    /// 按 `EnumClipboardFormats` 的顺序保存的格式。
    pub formats: Vec<SavedFormat>,
}

impl ClipboardSnapshot {
    pub fn is_empty(&self) -> bool {
        self.formats.is_empty()
    }

    /// 成功复制的格式数。
    pub fn saved_count(&self) -> usize {
        self.formats.iter().filter(|f| f.data.is_some()).count()
    }

    /// 存在但无法复制的格式数。
    ///
    /// 恢复后这个值 > 0 说明剪贴板不完整。调用方可以据此决定是否提示用户，
    /// 但**不应该**因为 > 0 就放弃恢复。
    pub fn unsupported_count(&self) -> usize {
        self.formats.iter().filter(|f| f.data.is_none()).count()
    }

    /// 取某个格式的数据。
    pub fn get(&self, format: u32) -> Option<&[u8]> {
        self.formats
            .iter()
            .find(|f| f.format == format)
            .and_then(|f| f.data.as_deref())
    }

    /// 是否包含某个格式（无论能否复制）。
    pub fn has(&self, format: u32) -> bool {
        self.formats.iter().any(|f| f.format == format)
    }
}

/// 恢复结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RestoreReport {
    /// 成功写回的格式数。
    pub restored: usize,
    /// 快照里存在但写回失败的格式数。
    pub failed: usize,
}

impl RestoreReport {
    /// 是否完整恢复（没有失败）。
    pub fn is_complete(&self) -> bool {
        self.failed == 0
    }
}

/// 需要特殊处理的格式：这些格式的 `GetClipboardData` 句柄不能直接写回。
///
/// # 为什么
///
/// | 格式 | 原因 |
/// |---|---|
/// | `CF_BITMAP` (2) | 句柄是 GDI 位图，归系统所有，必须 `CopyImage` |
/// | `CF_PALETTE` (9) | 同上，GDI 对象 |
/// | `CF_METAFILEPICT` (3) | 带子句柄，结构里有 GDI 句柄 |
/// | `CF_ENHMETAFILE` (14) | 同上 |
/// | `CF_OWNERDISPLAY` (0x0080) | 由所有者绘制，无法复制 |
/// | `CF_DSPBITMAP` 等 DSP 系列 | 私有显示格式，无法复制 |
///
/// 这些格式在这里标记为「无法复制」，而不是尝试复制后失败 —— 后者会给出
/// 误导性的错误。
pub fn needs_gdi_copy(format: u32) -> bool {
    matches!(
        format,
        2  // CF_BITMAP
            | 3  // CF_METAFILEPICT
            | 9  // CF_PALETTE
            | 14 // CF_ENHMETAFILE
            | 0x0080 // CF_OWNERDISPLAY
            | 0x0081 // CF_DSPTEXT
            | 0x0082 // CF_DSPBITMAP
            | 0x0083 // CF_DSPMETAFILEPICT
            | 0x008E // CF_DSPENHMETAFILE
    )
}

/// 合成格式（如 `CF_UNICODETEXT` 的 ANSI 影子、`CF_TEXT` 与 `CF_OEMTEXT`）。
///
/// # 为什么要跳过
///
/// Windows 剪贴板对同一个内容会自动提供多个等价格式（`CF_TEXT` /
/// `CF_OEMTEXT` / `CF_UNICODETEXT`）。把它们全部原样写回**不会出错**，但会
/// 让剪贴板里出现内容不一致的副本（比如 ANSI 版丢了非 ASCII 字符）。
///
/// 系统在 `SetClipboardData(CF_UNICODETEXT)` 时会自动合成 ANSI 版本，
/// 所以只写 `CF_UNICODETEXT` 就够，多余的合成格式跳过。
///
/// 🔴 这个判断**只用于跳过合成格式**，不用于跳过私有格式 —— 私有格式
/// （`RegisterClipboardFormat` 注册的）必须保存，否则会丢数据。
pub fn is_synthesized(format: u32) -> bool {
    matches!(
        format,
        1  // CF_TEXT —— 系统会从 CF_UNICODETEXT 合成
            | 7 // CF_OEMTEXT
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(formats: &[(u32, Option<&[u8]>)]) -> ClipboardSnapshot {
        ClipboardSnapshot {
            formats: formats
                .iter()
                .map(|(f, d)| SavedFormat {
                    format: *f,
                    data: d.map(|b| b.to_vec()),
                })
                .collect(),
        }
    }

    #[test]
    fn empty_snapshot_is_empty() {
        let s = ClipboardSnapshot::default();
        assert!(s.is_empty());
        assert_eq!(s.saved_count(), 0);
        assert_eq!(s.unsupported_count(), 0);
    }

    #[test]
    fn counts_split_saved_and_unsupported() {
        let s = snap(&[(13, Some(b"hi")), (2, None), (15, Some(b"files"))]);
        assert_eq!(s.saved_count(), 2);
        assert_eq!(s.unsupported_count(), 1);
        assert!(!s.is_empty());
    }

    #[test]
    fn get_returns_data_for_saved_format() {
        let s = snap(&[(13, Some(b"text"))]);
        assert_eq!(s.get(13), Some(&b"text"[..]));
    }

    #[test]
    fn get_returns_none_for_unsupported_format() {
        // 格式存在但无法复制 —— get 返回 None，has 返回 true
        let s = snap(&[(2, None)]);
        assert_eq!(s.get(2), None);
        assert!(s.has(2), "格式存在，只是数据复制不了");
    }

    #[test]
    fn get_returns_none_for_missing_format() {
        let s = snap(&[(13, Some(b"x"))]);
        assert_eq!(s.get(99), None);
        assert!(!s.has(99));
    }

    #[test]
    fn restore_report_completeness() {
        assert!(RestoreReport {
            restored: 5,
            failed: 0
        }
        .is_complete());
        assert!(!RestoreReport {
            restored: 4,
            failed: 1
        }
        .is_complete());
    }

    #[test]
    fn gdi_formats_are_marked() {
        for f in [2u32, 3, 9, 14, 0x0080, 0x0081, 0x0082, 0x0083, 0x008E] {
            assert!(needs_gdi_copy(f), "格式 {f} 应标记为需要 GDI 复制");
        }
    }

    #[test]
    fn text_formats_are_not_gdi() {
        // CF_UNICODETEXT 与 CF_HDROP 都能直接复制字节
        assert!(!needs_gdi_copy(13), "CF_UNICODETEXT");
        assert!(!needs_gdi_copy(15), "CF_HDROP");
    }

    #[test]
    fn registered_formats_are_not_gdi() {
        // RegisterClipboardFormat 返回 0xC000 起的值，必须能复制
        assert!(!needs_gdi_copy(0xC000));
        assert!(!needs_gdi_copy(0xC123));
    }

    #[test]
    fn synthesized_formats_are_skipped() {
        assert!(is_synthesized(1), "CF_TEXT");
        assert!(is_synthesized(7), "CF_OEMTEXT");
        // CF_UNICODETEXT 不跳过 —— 它是我们要写回的那个
        assert!(!is_synthesized(13), "CF_UNICODETEXT 必须保存");
        assert!(!is_synthesized(15), "CF_HDROP 必须保存");
    }
}
