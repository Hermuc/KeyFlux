//! 结果模型与噪声目录识别（与 command-input 旧 `search/noise.rs` / `kf-core::noise` 同口径）。

/// 一条搜索结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// 文件名（不含路径）。
    pub name: String,
    /// 完整路径（`C:\dir\file.txt`；目录为 `C:\dir`）。
    pub path: String,
    /// 是否是目录。
    pub is_dir: bool,
    /// 运行次数权重来源；第一阶段 `kf-index` 恒为 0。
    pub run_count: u32,
}

/// 一次查询。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchRequest {
    pub text: String,
    pub max_results: u32,
}

/// 查询结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchReply {
    pub hits: Vec<Hit>,
    /// 匹配总数（截断前；用于诊断与提示）。
    pub total_matches: usize,
    pub status: IndexStatus,
}

/// 索引状态（引擎 UI 与日志使用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndexStatus {
    /// 首扫尚未完成。
    Starting,
    /// 首扫完成，处于正常状态。
    Ready { entries: usize },
    /// 至少一个卷走回退来源（非管理员 / 非 NTFS / 原始卷打开失败）。
    Degraded { reason: String },
}

/// 内置噪声目录名（小写，精确匹配整段目录名）。
///
/// 选取标准：构建/缓存产物目录，用户几乎不会主动去里面找文件。
/// 不收录 `build`、`dist`、`out` —— 它们有时是用户真正要找的产物目录。
pub const NOISE_DIRS: &[&str] = &[
    "target",
    "node_modules",
    "__pycache__",
    ".venv",
    ".git",
    ".cache",
    ".gradle",
    ".idea",
];

/// 路径是否落在噪声目录内（`path` 完整路径或父目录，不带尾反斜杠）。
pub fn is_noise(path: &str) -> bool {
    path.split(['\\', '/']).any(|seg| {
        let lower = seg.to_ascii_lowercase();
        NOISE_DIRS.iter().any(|n| lower == *n)
    })
}

/// 条目**本身**是否就是一个噪声目录（如 `...\we-sync\.git`）。
pub fn is_noise_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    NOISE_DIRS.iter().any(|n| lower == *n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_matches_complete_directory_only() {
        assert!(is_noise(r"D:\Repos\we-sync\target\debug"));
        assert!(!is_noise(r"D:\Repos\target-analyzer\src"));
        assert!(is_noise(r"D:\node_modules\x"));
    }

    #[test]
    fn noise_name_matches_whole_segment() {
        assert!(is_noise_name(".git"));
        assert!(!is_noise_name(".gitignore"));
    }
}
