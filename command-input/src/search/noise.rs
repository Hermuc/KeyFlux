//! 噪声目录识别（**独立策略模块**）。
//!
//! ## 为什么需要它
//!
//! 2026-12-05 开启路径匹配（MATCH_PATH）后实测：
//! 搜 `we-sync` 命中 7016 条，排序后**前 12 行有 11 条**是
//! `target\debug\.fingerprint\we-sync-<hash>` 这类构建产物。
//! 用户真正要的 `D:\Repos\we-sync` 虽然排第 1，但整个列表被垃圾占满。
//!
//! 同类问题在搜 `keyflux` 时表现为 `target\debug\incremental\` 下的
//! `.fingerprint`、`.o`、`.d` 文件。
//!
//! ## 为什么是独立模块而不是塞进 `ranking.rs`
//!
//! 1. **可配置**：用户将来可能想自己增删目录（如 `node_modules`、`.venv`）；
//!    塞进打分函数就只能改代码重编译。
//! 2. **可单测**：纯字符串判定，不依赖 `Hit` 结构，测试用例直白。
//! 3. **职责单一**：`ranking.rs` 只管「怎么算分」，本模块只管「哪些路径是噪声」。
//!
//! ## 判定口径
//!
//! **只匹配路径中的完整目录名**，不做子串匹配 ——
//! 否则 `D:\Repos\target-analyzer\` 会被误判为 `target`。
//! 分隔符同时接受 `\` 与 `/`（Everything 的 PATH 属性在 Windows 上用 `\`，
//! 但用户可能通过其他途径传入）。

/// 内置噪声目录名（小写，精确匹配整段目录名）。
///
/// 选取标准：**构建/缓存产物目录，用户几乎不会主动去里面找文件**。
/// 不收录 `build`、`dist`、`out` 这类——它们有时是用户真正要找的产物目录。
const NOISE_DIRS: &[&str] = &[
    // Rust / Cargo
    "target",
    // Node
    "node_modules",
    // Python
    "__pycache__",
    ".venv",
    // Git / 编辑器
    ".git",
    // 通用缓存
    ".cache",
    ".gradle",
    ".idea",
];

/// 路径是否落在噪声目录内。
///
/// `path` 是**父目录**（Everything 的 PATH 属性，不带尾反斜杠）。
/// 判定的是「这段路径中是否有一整段等于某个噪声目录名」。
///
/// # 例
///
/// ```text
/// D:\Repos\we-sync\target\debug        → true   (含 target)
/// D:\Repos\target-analyzer\src          → false  (target-analyzer ≠ target)
/// D:\Repos\we-sync\src                  → false
/// D:\node_modules\x                     → true
/// ```
pub fn is_noise(path: &str) -> bool {
    path.split(['\\', '/']).any(|seg| {
        let lower = seg.to_ascii_lowercase();
        NOISE_DIRS.iter().any(|n| lower == *n)
    })
}

/// 条目本身是否「就是」一个噪声目录（如搜 `we-sync` 时列出的 `...\we-sync\.git`）。
///
/// 与 [`is_noise`] 的区别：那个看**父路径**（文件在噪声目录**里**），
/// 这个看**条目名**（条目**本身**是噪声目录）。两者都要罚：
/// 用户不会想从启动器里打开 `.git` 或 `node_modules`。
pub fn is_noise_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    NOISE_DIRS.iter().any(|n| lower == *n)
}

/// 该路径命中的噪声目录深度（0 = 不是噪声）。
///
/// 用于「噪声路径按深度递减惩罚」：越深的噪声越该沉底。
/// 返回的是**第一个**命中的噪声段之前的分段数 + 1。
pub fn noise_depth(path: &str) -> Option<usize> {
    for (i, seg) in path.split(['\\', '/']).enumerate() {
        let lower = seg.to_ascii_lowercase();
        if NOISE_DIRS.iter().any(|n| lower == *n) {
            return Some(i + 1);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_rust_target() {
        assert!(is_noise(r"D:\Repos\we-sync\target\debug"));
        assert!(is_noise(
            r"D:\Repos\KeyFlux-source\command-input\target\release"
        ));
    }

    #[test]
    fn detects_node_modules() {
        assert!(is_noise(r"D:\app\node_modules\react"));
    }

    #[test]
    fn does_not_match_substring() {
        // 关键反例：目录名只是**包含** target，不是完整一段。
        assert!(!is_noise(r"D:\Repos\target-analyzer\src"));
        assert!(!is_noise(r"D:\Repos\my-target\src"));
        assert!(!is_noise(r"D:\targets\src"));
    }

    #[test]
    fn clean_paths_are_not_noise() {
        assert!(!is_noise(r"D:\Repos\we-sync\src"));
        assert!(!is_noise(r"D:\Repos\Hexora"));
        assert!(!is_noise(r"D:"));
        assert!(!is_noise(""));
    }

    #[test]
    fn case_insensitive() {
        assert!(is_noise(r"D:\App\TARGET\debug"));
        assert!(is_noise(r"D:\App\Node_Modules\x"));
    }

    #[test]
    fn accepts_forward_slash() {
        assert!(is_noise("D:/app/node_modules/x"));
    }

    #[test]
    fn noise_name_matches_only_exact() {
        assert!(is_noise_name(".git"));
        assert!(is_noise_name("target"));
        assert!(is_noise_name("TARGET"));
        assert!(is_noise_name("node_modules"));
        // 反例：只是包含，不是等同
        assert!(!is_noise_name("target-analyzer"));
        assert!(!is_noise_name("my-target"));
        assert!(!is_noise_name("gitignore"));
        assert!(!is_noise_name("we-sync"));
    }

    #[test]
    fn noise_depth_reports_first_hit() {
        // D: \ Repos \ we-sync \ target  → target 是第 4 段
        assert_eq!(noise_depth(r"D:\Repos\we-sync\target\debug"), Some(4));
        assert_eq!(noise_depth(r"D:\node_modules"), Some(2));
        assert_eq!(noise_depth(r"D:\Repos\we-sync\src"), None);
    }
}
