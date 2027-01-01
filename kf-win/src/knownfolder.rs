//! Windows Known Folder 解析（winsafe 安全封装）。

use std::path::PathBuf;

use winsafe::{self as w, co};

/// 支持的已知文件夹。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnownFolder {
    /// 桌面。
    Desktop,
    /// 文档。
    Documents,
    /// 图片。
    Pictures,
}

/// 解析已知文件夹为绝对路径；失败返回 `None`。
pub fn path(folder: KnownFolder) -> Option<PathBuf> {
    let id = match folder {
        KnownFolder::Desktop => &co::KNOWNFOLDERID::Desktop,
        KnownFolder::Documents => &co::KNOWNFOLDERID::Documents,
        KnownFolder::Pictures => &co::KNOWNFOLDERID::Pictures,
    };
    w::SHGetKnownFolderPath(id, co::KF::DEFAULT, None)
        .ok()
        .map(PathBuf::from)
}
