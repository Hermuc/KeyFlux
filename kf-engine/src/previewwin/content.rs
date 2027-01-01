//! 内容加载：把文件变成 `PreviewContent`。
//!
//! # 分工
//!
//! - **判定**用什么方式预览 → `kf_core::preview::classify`（纯逻辑）
//! - **真正读**文件 / 解码图片 / 列目录 → 本文件（碰 Win32）
//!
//! # 读失败怎么办
//!
//! 一律返回 `PreviewContent::Message`，把原因写清楚。**不静默空白** ——
//! 用户看到「无法预览：拒绝访问」比看到一片白有用得多。

use std::path::Path;

use kf_core::preview::{self, PreviewKind};

use super::model::{FolderEntry, PreviewContent};

/// 文件夹最多列多少条。
///
/// 1000 条足够判断「这是什么目录」，再多也不会有人滚。
pub const FOLDER_MAX_ENTRIES: usize = 1000;

/// 加载一个路径的预览内容。
pub fn load(path: &str, is_folder: bool) -> PreviewContent {
    let p = Path::new(path);

    // 先确认存在 —— 不存在的路径要给出明确原因，而不是「读取失败」
    if !p.exists() {
        return PreviewContent::Message {
            text: format!("文件不存在：\n{path}"),
        };
    }

    match preview::classify(path, is_folder) {
        PreviewKind::Folder => load_folder(p),
        PreviewKind::Text => load_text(p),
        PreviewKind::Image => load_image(p),
        PreviewKind::External => PreviewContent::Message {
            text: "无法预览此格式\n\n系统预览处理器已移除；请用默认程序打开此文件".to_string(),
        },
        PreviewKind::None => {
            let size = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
            PreviewContent::Message {
                text: format!(
                    "此类型不支持预览\n\n大小：{}\n路径：{path}",
                    preview::human_size(size)
                ),
            }
        }
    }
}

/// 读文本文件。
fn load_text(p: &Path) -> PreviewContent {
    use std::io::Read;

    let meta = match std::fs::metadata(p) {
        Ok(m) => m,
        Err(e) => {
            return PreviewContent::Message {
                text: format!("无法读取文件信息：{e}"),
            }
        }
    };
    let total = meta.len();
    let (limit, truncated) = preview::text_read_plan(total);

    let mut f = match std::fs::File::open(p) {
        Ok(f) => f,
        Err(e) => {
            return PreviewContent::Message {
                text: format!("无法打开文件：{e}"),
            }
        }
    };

    // 🔴 只读 limit 字节，不整个读进来 —— 1 GB 的日志会把内存打爆
    let mut buf = Vec::with_capacity(limit.min(64 * 1024) as usize);
    if let Err(e) = f.by_ref().take(limit).read_to_end(&mut buf) {
        return PreviewContent::Message {
            text: format!("读取失败：{e}"),
        };
    }

    // 二进制检测：含 NUL 字节就当二进制，不硬当文本画（会出现一片豆腐块）
    if buf.iter().take(8192).any(|b| *b == 0) {
        return PreviewContent::Message {
            text: format!(
                "看起来是二进制文件（含 NUL 字节）\n\n大小：{}\n路径：{}",
                preview::human_size(total),
                p.display()
            ),
        };
    }

    // 非 UTF-8 用 lossy 转换，不报错 —— 用户宁可看到几个问号也不愿空白
    let text = String::from_utf8_lossy(&buf);
    let lines = preview::split_preview_lines(&text, preview::TEXT_PREVIEW_MAX_LINES);
    let lines_truncated = truncated || lines.len() >= preview::TEXT_PREVIEW_MAX_LINES;

    PreviewContent::Text {
        lines,
        truncated: lines_truncated,
        total_bytes: total,
    }
}

/// 解码图片为 BGRA。
fn load_image(p: &Path) -> PreviewContent {
    match super::wic::decode_bgra(p) {
        Ok((w, h, bgra)) => PreviewContent::Image {
            width: w,
            height: h,
            bgra,
        },
        Err(e) => PreviewContent::Message {
            text: format!("图片解码失败：\n{e}"),
        },
    }
}

/// 列目录。
fn load_folder(p: &Path) -> PreviewContent {
    let rd = match std::fs::read_dir(p) {
        Ok(rd) => rd,
        Err(e) => {
            return PreviewContent::Message {
                text: format!("无法打开文件夹：{e}"),
            }
        }
    };

    let mut entries: Vec<FolderEntry> = Vec::new();
    for e in rd.flatten().take(FOLDER_MAX_ENTRIES) {
        let name = e.file_name().to_string_lossy().to_string();
        // 跳过隐藏文件（以点开头）—— 与资源管理器默认行为一致
        if name.starts_with('.') {
            continue;
        }
        let meta = e.metadata().ok();
        let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        entries.push(FolderEntry { name, is_dir, size });
    }

    // 目录在前，同类型按名字排（与资源管理器一致）
    entries.sort_by(|a, b| match (a.is_dir, b.is_dir) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
    });

    PreviewContent::Folder { entries }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_path_reports_clearly() {
        let c = load("D:\\definitely\\not\\here.txt", false);
        match c {
            PreviewContent::Message { text } => assert!(text.contains("不存在"), "{text}"),
            other => panic!("应返回 Message，实际 {other:?}"),
        }
    }

    #[test]
    fn reads_own_source_file() {
        // file!() 已经含 src\ 前缀（如 src\previewwin\content.rs），
        // 不能再 join("src")，否则变成 src\src\...（上一版就错在这里）。
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(file!());
        let c = load(&path.to_string_lossy(), false);
        match c {
            PreviewContent::Text { lines, .. } => {
                assert!(!lines.is_empty(), "应读到内容");
                assert!(
                    lines.iter().any(|l| l.contains("内容加载")),
                    "应包含文件头注释"
                );
            }
            other => panic!("应返回 Text，实际 {other:?}"),
        }
    }

    #[test]
    fn folder_lists_entries() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let c = load(&dir.to_string_lossy(), true);
        match c {
            PreviewContent::Folder { entries } => {
                assert!(!entries.is_empty(), "应列出条目");
                assert!(
                    entries.iter().any(|e| e.name == "previewwin"),
                    "应包含 previewwin 目录"
                );
            }
            other => panic!("应返回 Folder，实际 {other:?}"),
        }
    }

    #[test]
    fn binary_detected_by_nul() {
        let tmp = std::env::temp_dir().join("kf-preview-bin-test.txt");
        std::fs::write(&tmp, b"abc\0def").unwrap();
        let c = load(&tmp.to_string_lossy(), false);
        let _ = std::fs::remove_file(&tmp);
        match c {
            PreviewContent::Message { text } => assert!(text.contains("二进制"), "{text}"),
            other => panic!("应判为二进制，实际 {other:?}"),
        }
    }
}
