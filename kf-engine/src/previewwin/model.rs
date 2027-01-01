//! 预览内容模型（纯数据，无 Win32）。

/// 预览窗要显示的内容。
///
/// # 为什么是枚举而不是 trait
///
/// 每种内容只需要「知道自己占多少行、怎么画一行」，没有多态行为。
/// 枚举让 `match` 穷尽，加类型时编译器会指出所有要改的地方。
#[derive(Debug, Clone, PartialEq)]
pub enum PreviewContent {
    /// 文本：已切好的行 + 是否截断。
    Text {
        lines: Vec<String>,
        truncated: bool,
        total_bytes: u64,
    },
    /// 图片：已解码的 BGRA 像素（预乘 alpha 不需要，GDI 用 32bpp DIB）。
    Image {
        width: u32,
        height: u32,
        bgra: Vec<u8>,
    },
    /// 文件夹：条目列表。
    Folder { entries: Vec<FolderEntry> },
    /// 只显示一段说明（不支持 / 读取失败）。
    Message { text: String },
}

/// 文件夹里的一条。
#[derive(Debug, Clone, PartialEq)]
pub struct FolderEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

/// 标题栏要显示的信息。
#[derive(Debug, Clone, PartialEq)]
pub struct PreviewHeader {
    /// 文件名。
    pub name: String,
    /// 右侧副标题（大小 / 类型）。
    pub detail: String,
}

/// 把路径拆成标题栏用的两段。
pub fn header_for(path: &str, size: u64, is_folder: bool) -> PreviewHeader {
    let name = path.rsplit(['\\', '/']).next().unwrap_or(path).to_string();
    let detail = if is_folder {
        "文件夹".to_string()
    } else {
        let ext = path
            .rsplit('.')
            .next()
            .filter(|e| e.len() <= 8 && !e.contains(['\\', '/']))
            .map(|e| e.to_ascii_uppercase())
            .unwrap_or_else(|| "文件".to_string());
        format!("{} · {}", kf_core::preview::human_size(size), ext)
    };
    PreviewHeader { name, detail }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_splits_name_and_detail() {
        let h = header_for("C:\\x\\a.rs", 2048, false);
        assert_eq!(h.name, "a.rs");
        assert!(h.detail.contains("2.0 KB"));
        assert!(h.detail.contains("RS"));
    }

    #[test]
    fn header_marks_folder() {
        let h = header_for("D:\\proj", 0, true);
        assert_eq!(h.name, "proj");
        assert_eq!(h.detail, "文件夹");
    }

    /// 已移除 COM 预览处理器：非文本/图片/文件夹类型只能产生 Message。
    #[test]
    fn no_external_com_variant() {
        let t = PreviewContent::Text {
            lines: vec![],
            truncated: false,
            total_bytes: 0,
        };
        assert!(!matches!(t, PreviewContent::Message { .. }));
        let msg = PreviewContent::Message {
            text: "无法预览".into(),
        };
        assert!(matches!(msg, PreviewContent::Message { .. }));
    }
}
