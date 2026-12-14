//! 噪声目录识别（引擎侧，与 `command-input/src/search/noise.rs` 同口径）。
//!
//! # 为什么引擎也需要一份
//!
//! 排序（`ranking`）是**显示层**职责，命令框对 0x40C 桥的结果做了完整打分。
//! 但 es.exe 回落通道的结果由**引擎**转成 `Hit` 后直接推给命令框
//! （`esearchcmd.rs` 的 `esearch_run_query`），命令框拿到的是已定序的
//! `Item`，不会再排 —— 于是回落通道里噪声过滤**完全失效**。
//!
//! 实测症状（2026-12-05）：开启 MATCH_PATH 后搜 `we-sync` 命中 7016 条，
//! 前 12 行有 11 条是 `target\debug\.fingerprint\we-sync-<hash>`。
//! 那是桥通道；回落通道连噪声惩罚都没有。
//!
//! # 为什么不在 command-input 与 kf-core 之间共用一份
//!
//! `command-input` 的唯一第三方依赖是 `windows` crate，**不依赖 kf-core**。
//! 加依赖会把 41 个模块的 Win32 依赖引进命令框，构建面与二进制都会变。
//! 两份实现各自带测试，注释里互相指明口径；改动噪声清单时**必须同步两处**。
//!
//! # 判定口径（与 command-input 逐条一致）
//!
//! **只匹配路径中的完整目录名**，不做子串匹配 ——
//! 否则 `D:\Repos\target-analyzer\` 会被误判为 `target`。
//! 分隔符同时接受 `\` 与 `/`。

/// 内置噪声目录名（小写，精确匹配整段目录名）。
///
/// 选取标准：**构建/缓存产物目录，用户几乎不会主动去里面找文件**。
/// 不收录 `build`、`dist`、`out` —— 它们有时是用户真正要找的产物目录。
///
/// 🔴 与 `command-input/src/search/noise.rs` 的 `NOISE_DIRS` 必须保持一致。
pub const NOISE_DIRS: &[&str] = &[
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

/// 路径是否落在噪声目录内（`path` 是**父目录**，不带尾反斜杠）。
pub fn is_noise(path: &str) -> bool {
    path.split(['\\', '/']).any(|seg| {
        let lower = seg.to_ascii_lowercase();
        NOISE_DIRS.iter().any(|n| lower == *n)
    })
}

/// 条目**本身**是否就是一个噪声目录（如搜 `we-sync` 时列出的 `...\we-sync\.git`）。
pub fn is_noise_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    NOISE_DIRS.iter().any(|n| lower == *n)
}

/// 该条目是否应被判为噪声（两个判定取或）。
pub fn is_noise_hit(path: &str, name: &str) -> bool {
    is_noise(path) || is_noise_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_dirs_are_detected() {
        assert!(is_noise(r"D:\Repos\we-sync\target\debug"));
        assert!(is_noise(r"D:\app\node_modules\react"));
        assert!(is_noise(r"D:\App\TARGET\debug"), "大小写不敏感");
        assert!(is_noise("D:/app/node_modules/x"), "正斜杠也认");
        assert!(is_noise(r"D:\app\target\debug\"), "尾反斜杠不影响");
        assert!(is_noise(r"\\server\share\target\x"), "UNC");
    }

    #[test]
    fn substrings_are_not_noise() {
        assert!(!is_noise(r"D:\Repos\target-analyzer\src"));
        assert!(!is_noise(r"D:\Repos\my-target\src"));
        assert!(!is_noise(r"D:\targets\src"));
        assert!(!is_noise(r"D:\app\target.txt"), "文件不是目录");
        assert!(!is_noise("D:"), "卷根");
        assert!(!is_noise(""));
    }

    #[test]
    fn clean_paths_are_not_noise() {
        assert!(!is_noise(r"D:\Repos\we-sync\src"));
        assert!(!is_noise(r"D:\Repos\Hexora"));
    }

    #[test]
    fn name_matches_only_exact() {
        assert!(is_noise_name(".git"));
        assert!(is_noise_name("target"));
        assert!(is_noise_name("TARGET"));
        assert!(is_noise_name("node_modules"));
        assert!(!is_noise_name("target-analyzer"));
        assert!(!is_noise_name("my-target"));
        assert!(!is_noise_name("gitignore"));
        assert!(!is_noise_name("we-sync"));
    }

    /// 🔴 与 command-input 的清单逐项一致 —— 两处漂移会让两条通道行为分叉。
    #[test]
    fn list_matches_command_input_side() {
        assert_eq!(NOISE_DIRS.len(), 8, "清单项数变了：同步改 command-input 侧");
        for d in [
            "target",
            "node_modules",
            "__pycache__",
            ".venv",
            ".git",
            ".cache",
            ".gradle",
            ".idea",
        ] {
            assert!(NOISE_DIRS.contains(&d), "缺 {d}");
        }
    }
}
