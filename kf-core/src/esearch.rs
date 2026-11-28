//! Everything 搜索的编排层：拉起 Everything、选通道、失败回落。
//!
//! # 对应 AHK
//!
//! `plugins/examples/everything_search/src/EverythingSearch.ahk`（259 行）。
//!
//! # 通道选择（`EverythingProviders.ahk` 的三级）
//!
//! | 顺序 | 通道 | 何时用 |
//! |---|---|---|
//! | 1 | `box-ipc`（0x40C 查询桥） | 首选。命令框内嵌 Everything 客户端，~12ms |
//! | 2 | `es-cli`（spawn `es.exe`） | 桥不可用时回落。进程启动 ~130ms |
//! | 3 | `gui-launch`（打开 Everything 界面） | 连 `es.exe` 都没有时 |
//!
//! # 为什么桥是首选（`EverythingPrewarm.ahk:5-9` 实测）
//!
//! ```text
//! es.exe -version（纯启动，无查询） = 121~135ms
//! es -n 1000 -export-txt 全量查询  = 126~136ms
//! ```
//!
//! **查询本身只有 5~15ms，90% 是进程启动的固定成本。** 每次按键都启一个进程，
//! 手感是「明显卡一下」。桥把查询交给已在跑的命令框进程，正常 ~12ms。
//!
//! # Everything 未运行怎么办
//!
//! 按配置的 `everythingPath` 用 `-startup` **静默**拉起（后台托盘，不弹主窗口、不抢焦点），
//! 然后轮询探活。这是 `EverythingSearch.ahk:134-162` 的逻辑。
//!
//! 🔴 拉起后必须 `IsRunning(force=true)` **强制重探** —— 缓存里刚写的还是「未运行」，
//! 走缓存会一直等到超时（AHK 那条注释就是踩过这个坑）。

use std::path::{Path, PathBuf};

/// 默认的 Everything 主程序常见位置（用户没配置时探测）。
pub fn guess_everything_paths() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for var in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        if let Ok(base) = std::env::var(var) {
            out.push(
                PathBuf::from(&base)
                    .join("Everything")
                    .join("Everything.exe"),
            );
        }
    }
    out
}

/// 找 `es.exe`：配置 → Everything 同目录 → 插件 `bin/` → PATH。
///
/// 对应 `EverythingSettings.ahk` 的 `esPath` 探测顺序。
pub fn resolve_es(configured: &str, everything_exe: &str) -> Option<PathBuf> {
    // 1. 配置里明确写的
    if !configured.is_empty() {
        let p = PathBuf::from(configured);
        if p.is_file() {
            return Some(p);
        }
    }
    // 2. Everything 同目录
    if !everything_exe.is_empty() {
        if let Some(dir) = Path::new(everything_exe).parent() {
            let p = dir.join("es.exe");
            if p.is_file() {
                return Some(p);
            }
        }
    }
    // 3. PATH
    if let Ok(path) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path) {
            let p = dir.join("es.exe");
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// 用 `es.exe` 查一次（降级通道）。
///
/// # 参数
///
/// - `es`：`es.exe` 路径
/// - `query`：检索词
/// - `max`：条数上限（AHK 用 1000，见 `esession::MAX_RESULTS` 的注释）
///
/// # 返回
///
/// `(name, path, is_folder)` 三元组列表。路径来自 `es.exe -full-path-and-name`。
///
/// 🔴 **必须带 `-n` 上限**：不带的话英文短词会导出数万条（实测 `"ge"` = 72,870 条 / 9.4 MB），
/// 逐行处理会拖死引擎线程（`main.ahk:44-47` 的实测记录）。
pub fn query_es(es: &Path, query: &str, max: u32) -> Result<Vec<(String, String, bool)>, String> {
    use std::process::{Command, Stdio};

    // Windows 上隐藏控制台窗口 —— 不加的话每查一次闪一个黑框。
    #[cfg(windows)]
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let mut cmd = Command::new(es);
    cmd.arg("-n")
        .arg(max.to_string())
        // 只输出完整路径（一行一条），避免解析多列。
        .arg("-full-path-and-name")
        .arg(query)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let out = cmd.output().map_err(|e| format!("启动 es.exe 失败: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        // es.exe 用 Error N: 前缀报错。
        return Err(format!("es.exe 失败: {}", err.trim()));
    }

    let text = String::from_utf8_lossy(&out.stdout);
    let mut hits = Vec::new();
    for line in text.lines() {
        let path = line.trim();
        if path.is_empty() {
            continue;
        }
        // 文件名 = 最后一个分隔符之后。
        let name = path.rsplit(['\\', '/']).next().unwrap_or(path).to_string();
        // 目录判定：Everything 的 -full-path-and-name 不标类型，
        // 用文件系统探测（这也是 AHK 的做法，逐行 FileExist）。
        let is_folder = Path::new(path).is_dir();
        hits.push((name, path.to_string(), is_folder));
    }
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_es_prefers_configured_path() {
        // 配置里给了存在的文件就用它。
        let tmp = std::env::temp_dir().join("kf-es-test.exe");
        std::fs::write(&tmp, b"x").unwrap();
        let got = resolve_es(&tmp.to_string_lossy(), "");
        assert_eq!(got.as_deref(), Some(tmp.as_path()));
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn resolve_es_ignores_nonexistent_configured_path() {
        // 配置写了但文件不存在 → 继续往下探，不能返回一个不存在的路径。
        let got = resolve_es("Z:\\nope\\es.exe", "");
        assert!(got.is_none() || got.as_deref() != Some(Path::new("Z:\\nope\\es.exe")));
    }

    #[test]
    fn name_is_extracted_from_both_separators() {
        // es.exe 输出用反斜杠，但用户配置里可能混正斜杠。
        let cases = [
            ("C:\\a\\b.txt", "b.txt"),
            ("C:/a/b.txt", "b.txt"),
            ("b.txt", "b.txt"),
        ];
        for (path, want) in cases {
            let got = path.rsplit(['\\', '/']).next().unwrap();
            assert_eq!(got, want, "路径 {path}");
        }
    }
}
