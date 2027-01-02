//! 发现、探测并启动本机 PiliPlus，用于把选中的 BV 号交给它打开。
//!
//! # 打开路由
//!
//! 按探测顺序找本机 `piliplus.exe`，找到则 `ShellExecute <exe> <url>`
//! （url 为 `actionValue` 模板展开后的 https 链接）；找不到由调用方回退默认浏览器。
//!
//! # 探测顺序
//!
//! 1. 正在运行的 PiliPlus 进程的完整 exe 路径 —— PiliPlus 的单实例转发
//!    （`SendAppLinkToInstance`）按 exe 路径**逐字比较**，用它启动新进程能把链接
//!    通过 `WM_COPYDATA` 转给已有窗口，而不是多开一个实例
//! 2. 快捷方式：KeyFlux `shortcuts\PiliPlus.lnk`（cwd 与部署树根）、开始菜单、桌面
//! 3. 常见安装位置与 PATH：`%SCOOP%`、`%USERPROFILE%\scoop`、`%LOCALAPPDATA%\Programs`、
//!    `%PROGRAMFILES%`、PATH（含 Scoop `shims` 的同根 `apps`）
//!
//! 探测结果带 30s TTL 缓存（正/负结果都缓存）。
//!
//! 找不到一律返回 `None`（不 panic、不猜）。

use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use winsafe::{self as w, co, prelude::*};

const EXE_NAME: &str = "piliplus.exe";
const LNK_NAME: &str = "PiliPlus.lnk";

/// 探测结果缓存 TTL：短窗口内重复动作不重复扫盘/读注册表。
const FIND_EXE_TTL: Duration = Duration::from_secs(30);

struct CachedExe {
    at: Instant,
    value: Option<String>,
}

static FIND_EXE_CACHE: LazyLock<Mutex<Option<CachedExe>>> = LazyLock::new(|| Mutex::new(None));

fn cache_fresh(cached_at: Instant, now: Instant) -> bool {
    now.saturating_duration_since(cached_at) < FIND_EXE_TTL
}

/// 找到本机 PiliPlus 的可执行文件路径。
///
/// 返回的路径保证 `Path::is_file()`（探测时已校验）。
/// 探测结果带短 TTL 缓存（正/负结果都缓存）。
pub fn find_exe() -> Option<String> {
    let now = Instant::now();
    let cached = FIND_EXE_CACHE.lock().ok().and_then(|guard| {
        guard
            .as_ref()
            .filter(|cached| cache_fresh(cached.at, now))
            .map(|cached| cached.value.clone())
    });
    if let Some(value) = cached {
        return value;
    }
    let found = find_exe_uncached();
    if let Ok(mut guard) = FIND_EXE_CACHE.lock() {
        *guard = Some(CachedExe {
            at: Instant::now(),
            value: found.clone(),
        });
    }
    found
}

fn find_exe_uncached() -> Option<String> {
    if let Some(exe) = running_exe() {
        return Some(exe);
    }

    for lnk in shortcut_candidates() {
        let lnk = lnk.to_string_lossy();
        let Some(target) = crate::shortcut::shortcut_target_path(lnk.as_ref()) else {
            continue;
        };
        if is_piliplus_exe_path(&target) && Path::new(&target).is_file() {
            return Some(target);
        }
    }

    known_exe_candidates()
        .into_iter()
        .chain(path_candidates())
        .find(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
}

/// 用 PiliPlus 打开一个视频：直接 `ShellExecute <exe> <url>`。
///
/// - `url` 是 `actionValue` 模板生成的 https URL
/// - 返回 `Ok(true)` 表示已发起启动；`Ok(false)` 表示本机未找到 PiliPlus，
///   调用方回退默认浏览器；`Err` 表示找到但启动失败。
pub fn open_video(url: &str) -> Result<bool, String> {
    let Some(exe) = find_exe() else {
        return Ok(false);
    };
    if w::HWND::NULL
        .ShellExecute("open", &exe, Some(url), None, co::SW::SHOWNORMAL)
        .is_ok()
    {
        return Ok(true);
    }
    Err(format!("ShellExecute 启动 PiliPlus 失败: {exe}"))
}

/// 正在运行的 PiliPlus 进程的完整 exe 路径。
///
/// 与 `SendAppLinkToInstance` 的判据一致：用这个路径启动新进程时，
/// `GetModuleFileNameW` 与已运行实例一致，链接才会被转发而不是新开实例。
fn running_exe() -> Option<String> {
    let mut snapshot =
        w::HPROCESSLIST::CreateToolhelp32Snapshot(co::TH32CS::SNAPPROCESS, None).ok()?;
    for entry in snapshot.iter_processes() {
        let Ok(entry) = entry else {
            continue;
        };
        if !entry.szExeFile().eq_ignore_ascii_case(EXE_NAME) {
            continue;
        }
        let Ok(process) = w::HPROCESS::OpenProcess(
            co::PROCESS::QUERY_LIMITED_INFORMATION,
            false,
            entry.th32ProcessID,
        ) else {
            continue;
        };
        let Ok(path) = process.QueryFullProcessImageName(co::PROCESS_NAME::WIN32) else {
            continue;
        };
        if is_piliplus_exe_path(&path) && Path::new(&path).is_file() {
            return Some(path);
        }
    }
    None
}

fn is_piliplus_exe_path(path: &str) -> bool {
    Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case(EXE_NAME))
}

fn env_path(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// KeyFlux 快捷方式目录与开始菜单/桌面里的 `PiliPlus.lnk`。
fn shortcut_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut push = |path: PathBuf| {
        if !out.contains(&path) {
            out.push(path);
        }
    };

    if let Ok(cwd) = std::env::current_dir() {
        push(cwd.join("shortcuts").join(LNK_NAME));
    }
    if let Ok(exe) = std::env::current_exe() {
        // 部署树：<root>\bin\kf-engine.exe → <root>\shortcuts\PiliPlus.lnk
        if let Some(root) = exe.parent().and_then(|bin| bin.parent()) {
            push(root.join("shortcuts").join(LNK_NAME));
        }
    }
    for var in ["APPDATA", "PROGRAMDATA"] {
        if let Some(base) = env_path(var) {
            let start_menu = base
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs");
            push(start_menu.join(LNK_NAME));
            push(start_menu.join("Scoop Apps").join(LNK_NAME));
        }
    }
    if let Some(home) = env_path("USERPROFILE") {
        push(home.join("Desktop").join(LNK_NAME));
    }
    if let Some(public) = env_path("PUBLIC") {
        push(public.join("Desktop").join(LNK_NAME));
    }
    out
}

/// 常见安装位置（Scoop 便携安装、系统/用户级安装）。
fn known_exe_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(scoop) = env_path("SCOOP") {
        out.push(
            scoop
                .join("apps")
                .join("PiliPlus")
                .join("current")
                .join("app")
                .join(EXE_NAME),
        );
    }
    if let Some(home) = env_path("USERPROFILE") {
        out.push(
            home.join("scoop")
                .join("apps")
                .join("PiliPlus")
                .join("current")
                .join("app")
                .join(EXE_NAME),
        );
    }
    for var in ["LOCALAPPDATA", "PROGRAMFILES", "PROGRAMFILES(X86)"] {
        if let Some(base) = env_path(var) {
            out.push(base.join("Programs").join("PiliPlus").join(EXE_NAME));
            out.push(base.join("PiliPlus").join(EXE_NAME));
        }
    }
    out
}

/// PATH 里的 `piliplus.exe`，以及 Scoop `shims` 同根 `apps` 下的安装位。
fn path_candidates() -> Vec<PathBuf> {
    let Some(path) = std::env::var_os("PATH") else {
        return Vec::new();
    };
    std::env::split_paths(&path)
        .filter(|dir| !dir.as_os_str().is_empty())
        .flat_map(|dir| {
            let mut candidates = vec![dir.join(EXE_NAME)];
            if dir
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("shims"))
            {
                if let Some(root) = dir.parent() {
                    candidates.push(
                        root.join("apps")
                            .join("PiliPlus")
                            .join("current")
                            .join("app")
                            .join(EXE_NAME),
                    );
                }
            }
            candidates
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_freshness_window() {
        let base = Instant::now();
        assert!(cache_fresh(base, base));
        assert!(cache_fresh(base, base + Duration::from_secs(10)));
        assert!(!cache_fresh(base, base + Duration::from_secs(30)));
        assert!(!cache_fresh(base, base + Duration::from_secs(40)));
    }

    #[test]
    fn only_piliplus_executable_is_recognised() {
        assert!(is_piliplus_exe_path(r"D:\x\PiliPlus.exe"));
        assert!(is_piliplus_exe_path("piliplus.exe"));
        assert!(!is_piliplus_exe_path(r"C:\Windows\System32\cmd.exe"));
        assert!(!is_piliplus_exe_path(r"D:\x\not-piliplus.exe"));
    }

    #[test]
    fn running_instance_path_is_preferred() {
        // 未运行 PiliPlus 的环境（CI/新机）跳过；本机有实例时必须返回该实例路径，
        // 否则启动的新进程与已运行实例 exe 路径不匹配，单实例转发会失效。
        let Some(running) = running_exe() else {
            return;
        };
        assert_eq!(find_exe().as_deref(), Some(running.as_str()));
    }

    #[test]
    fn missing_shortcut_returns_none() {
        assert!(
            crate::shortcut::shortcut_target_path(r"C:\definitely\not\here\PiliPlus.lnk").is_none()
        );
    }

    #[test]
    fn finds_piliplus_via_shortcuts_when_installed() {
        // 本机有 `shortcuts\PiliPlus.lnk` 时，解析结果必须指向存在的 piliplus.exe。
        // 新 clone/CI 没有该未入库快捷方式时跳过（无 PiliPlus 环境探测返回 None 是正常态）。
        let lnk = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .map(|root| root.join("shortcuts").join(LNK_NAME));
        let Some(lnk) = lnk.filter(|p| p.is_file()) else {
            return;
        };
        let path = lnk.to_string_lossy();
        let target = crate::shortcut::shortcut_target_path(&path)
            .unwrap_or_else(|| panic!("应能解析 {path}"));
        assert!(is_piliplus_exe_path(&target), "目标应为 PiliPlus：{target}");
        assert!(Path::new(&target).is_file(), "目标文件应存在：{target}");
    }
}
