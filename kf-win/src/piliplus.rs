//! 发现、探测并启动本机 PiliPlus，用于把选中的 BV 号交给它打开；同时提供
//! `bilibili://` 协议关联状态的读取 / 一键注册 / 取消关联（设置面板共用）。
//!
//! # 打开路由
//!
//! 1. 系统已注册 `bilibili://` 协议且指向 `piliplus.exe`，且视频 ID 满足
//!    `bv1` + 9 位字母数字 → `ShellExecute bilibili://video/<id>`（由 PiliPlus
//!    的 `app_links` 插件经 `WM_COPYDATA` 单实例接收/转发）
//! 2. 否则按探测顺序找本机 `piliplus.exe`，直接 `ShellExecute <exe> <url>`
//!    （url 为 `actionValue` 模板展开后的 https 链接）
//! 3. 都没有 → 返回 `None`，由调用方回退默认浏览器
//!
//! PiliPlus Windows 2.2.1 的协议注册默认是注释掉的
//! （`// registerProtocolHandler('bilibili');`），因此协议关联不是默认存在；
//! 设置面板提供一键关联，未关联时走第 2 步直启兜底。
//!
//! # 探测顺序
//!
//! 1. 正在运行的 PiliPlus 进程的完整 exe 路径 —— PiliPlus 的单实例转发
//!    （`SendAppLinkToInstance`）按 exe 路径**逐字比较**，用它启动新进程能把链接
//!    通过 `WM_COPYDATA` 转给已有窗口，而不是多开一个实例
//! 2. 已注册且指向 PiliPlus 的 `bilibili://` 协议 command（若用户自己注册过）
//! 3. 快捷方式：KeyFlux `shortcuts\PiliPlus.lnk`（cwd 与部署树根）、开始菜单、桌面
//! 4. 常见安装位置与 PATH：`%SCOOP%`、`%USERPROFILE%\scoop`、`%LOCALAPPDATA%\Programs`、
//!    `%PROGRAMFILES%`、PATH（含 Scoop `shims` 的同根 `apps`）
//!
//! 探测结果带 30s TTL 缓存（正/负结果都缓存）；协议注册/注销后 `invalidate_cache`。
//!
//! 找不到一律返回 `None`（不 panic、不猜）。

use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

const EXE_NAME: &str = "piliplus.exe";
const LNK_NAME: &str = "PiliPlus.lnk";
const PROTOCOL_ROOT: &str = r"HKCU\Software\Classes\bilibili";
const PROTOCOL_COMMAND_KEYS: [&str; 2] = [
    r"HKCU\Software\Classes\bilibili\shell\open\command",
    r"HKCR\bilibili\shell\open\command",
];
/// 机器级（HKLM）command 键；HKCU 存在时 `HKCR` 会被用户级覆盖，预检系统级关联须直读它。
const PROTOCOL_SYSTEM_COMMAND_KEY: &str = r"HKLM\Software\Classes\bilibili\shell\open\command";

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

/// `bilibili://` 协议注册状态快照。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProtocolStatus {
    /// 是否读到了非空的协议 command。
    pub registered: bool,
    /// 注册表里 command 的原文。
    pub command: String,
    /// 从 command 解析出的可执行文件路径（解析不出为空串）。
    pub exe: String,
    /// command 指向的可执行文件名是否为 `piliplus.exe`（不要求文件存在）。
    pub is_piliplus: bool,
    /// 本机探测到的 PiliPlus 路径（找不到为空串）。
    pub piliplus_exe: String,
}

/// 打开视频的路径选择结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenRoute {
    /// 通过已注册的 `bilibili://` 协议交给 PiliPlus。
    Protocol,
    /// 直接启动 PiliPlus exe 并传入视频 URL。
    DirectExe,
}

/// 找到本机 PiliPlus 的可执行文件路径。
///
/// 返回的路径保证 `Path::is_file()`（探测时已校验）。
/// 探测结果带短 TTL 缓存（正/负结果都缓存）；协议注册/注销后主动失效。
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

/// 清空探测缓存（注册/注销 `bilibili://` 协议后调用）。
pub fn invalidate_cache() {
    if let Ok(mut guard) = FIND_EXE_CACHE.lock() {
        *guard = None;
    }
}

fn find_exe_uncached() -> Option<String> {
    if let Some(exe) = running_exe() {
        return Some(exe);
    }
    if let Some(exe) = protocol_exe() {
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

/// 读取指定 command 键的非空 command 原文。
fn read_command(key: &str) -> Option<String> {
    match crate::regkey::read_string(key, None) {
        Ok(Some(command)) if !command.trim().is_empty() => Some(command),
        _ => None,
    }
}

/// 读取当前生效的 `bilibili://` command：返回（命中的注册表键, command 原文）。
///
/// 先查用户级 `HKCU`，再回退 `HKCR`（合并视图，HKCU 缺省时暴露 HKLM 机器级关联）。
/// 键名用于取消关联时判断当前关联是否来自 KeyFlux 可写的用户级位置。
fn first_protocol_entry() -> Option<(&'static str, String)> {
    for key in PROTOCOL_COMMAND_KEYS {
        if let Some(command) = read_command(key) {
            return Some((key, command));
        }
    }
    None
}

/// 判断能否取消当前关联：返回阻断原因（`None` 表示可删除用户级 `HKCU` 关联）。
fn unregister_block_reason(key: &str, command: &str) -> Option<String> {
    if !status_from_command(command).is_piliplus {
        Some("当前 bilibili:// 关联指向其它程序，未修改".to_string())
    } else if key != PROTOCOL_COMMAND_KEYS[0] {
        Some("当前 bilibili:// 关联来自系统级注册（HKCR/HKLM），无法取消".to_string())
    } else {
        None
    }
}

/// 读取当前 `bilibili://` 协议关联状态。
pub fn protocol_status() -> ProtocolStatus {
    let mut status = match first_protocol_entry() {
        Some((_, command)) => status_from_command(&command),
        None => ProtocolStatus::default(),
    };
    status.piliplus_exe = find_exe().unwrap_or_default();
    status
}

/// 把本机 PiliPlus 注册为 `bilibili://` 协议处理器。
pub fn register_protocol() -> Result<ProtocolStatus, String> {
    // 显式用户动作：绕过 30s 探测缓存，刚安装的 PiliPlus 也能立即找到。
    invalidate_cache();
    let exe = find_exe().ok_or_else(|| "未找到本机 PiliPlus，请先安装后重试".to_string())?;
    crate::regkey::write_string(PROTOCOL_ROOT, "", "URL:bilibili Protocol")?;
    crate::regkey::write_string(PROTOCOL_ROOT, "URL Protocol", "")?;
    let command = format!("\"{exe}\" \"%1\"");
    crate::regkey::write_string(PROTOCOL_COMMAND_KEYS[0], "", &command)?;
    invalidate_cache();
    Ok(protocol_status())
}

/// 取消当前 `bilibili://` 协议关联（仅当关联指向 PiliPlus 时才修改）。
///
/// 只删除用户级 `HKCU\Software\Classes\bilibili`；若当前生效的关联来自系统级
/// `HKCR`/`HKLM`，或删除用户级后会暴露指向 PiliPlus 的系统级关联，删除前即返回
/// 明确错误，不修改注册表、不伪装成功。
pub fn unregister_protocol() -> Result<ProtocolStatus, String> {
    let Some((key, command)) = first_protocol_entry() else {
        return Ok(protocol_status());
    };
    if let Some(reason) = unregister_block_reason(key, &command) {
        return Err(reason);
    }
    // 删除 HKCU 后 HKCR 会回退暴露机器级关联：若系统级仍指向 PiliPlus，先拒绝，
    // 避免“先改用户级再报错”。HKCU 存在时 HKCR 被覆盖，因此直读 HKLM 键。
    if let Some(system_command) = read_command(PROTOCOL_SYSTEM_COMMAND_KEY) {
        if status_from_command(&system_command).is_piliplus {
            return Err("当前 bilibili:// 关联来自系统级注册（HKCR/HKLM），无法取消".to_string());
        }
    }
    crate::regkey::delete_key(PROTOCOL_ROOT)?;
    invalidate_cache();
    let after = protocol_status();
    if after.registered && after.is_piliplus {
        return Err("已移除用户级关联，但系统级仍指向 PiliPlus，无法取消".to_string());
    }
    Ok(after)
}

/// 用 PiliPlus 打开一个视频。
///
/// - `id` 是 BV 号（用于 `bilibili://video/{id}` 协议路径）
/// - `url` 是 `actionValue` 模板生成的 https URL（用于直接启动 exe 或回退）
///
/// 返回 `Ok(Some(OpenRoute))` 表示已发起启动；`Ok(None)` 表示本机未找到 PiliPlus，
/// 调用方回退默认浏览器。
///
/// # `bilibili://video` 的 bvid 限制
///
/// PiliPlus 的 `bilibili://video/{id}` 路由只接受符合 `bv1` + 9 位字母数字的 bvid
/// （不区分大小写，总长 12）。AV 号、非 `bv1` 开头或其它形态的 ID 不能走协议，
/// 这里会跳过协议分支、直接用 https URL 启动 exe，避免 PiliPlus 收到无法解析的链接。
pub fn open_video(id: &str, url: &str) -> Result<Option<OpenRoute>, String> {
    let status = protocol_status();
    if status.registered && status.is_piliplus && is_protocol_video_id(id) {
        let target = format!("bilibili://video/{id}");
        if crate::api::shell_execute_checked(Some("open"), &target, None, None) {
            return Ok(Some(OpenRoute::Protocol));
        }
    }
    if let Some(exe) = find_exe() {
        if crate::api::shell_execute_checked(Some("open"), &exe, Some(url), None) {
            return Ok(Some(OpenRoute::DirectExe));
        }
        return Err(format!("ShellExecute 启动 PiliPlus 失败: {exe}"));
    }
    Ok(None)
}

/// 从已读到的 command 构造协议状态（不访问注册表与文件系统）。
fn status_from_command(command: &str) -> ProtocolStatus {
    let exe = command_exe_path(command).unwrap_or_default();
    let is_piliplus = is_piliplus_exe_path(&exe);
    ProtocolStatus {
        registered: true,
        command: command.to_string(),
        exe,
        is_piliplus,
        piliplus_exe: String::new(),
    }
}

/// 判断视频 ID 是否满足 PiliPlus `bilibili://video` 的 bvid 规则：
/// `bv1` + 9 位 ASCII 字母数字，不区分大小写，总长 12。
fn is_protocol_video_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    bytes.len() == 12
        && bytes[..3].eq_ignore_ascii_case(b"bv1")
        && bytes[3..].iter().all(|b| b.is_ascii_alphanumeric())
}

/// 正在运行的 PiliPlus 进程的完整 exe 路径。
///
/// 与 `SendAppLinkToInstance` 的判据一致：用这个路径启动新进程时，
/// `GetModuleFileNameW` 与已运行实例一致，链接才会被转发而不是新开实例。
fn running_exe() -> Option<String> {
    use crate::api::{process_pids_by_name, CloseHandle, OpenProcess, QueryFullProcessImageNameW};
    use windows::Win32::System::Threading::{
        PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    for pid in process_pids_by_name(EXE_NAME)? {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            continue;
        };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0),
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok {
            continue;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        if is_piliplus_exe_path(&path) && Path::new(&path).is_file() {
            return Some(path);
        }
    }
    None
}

/// 从 `bilibili://` 协议的注册表 command 取 PiliPlus 路径（只认 PiliPlus）。
fn protocol_exe() -> Option<String> {
    for key in PROTOCOL_COMMAND_KEYS {
        let Ok(Some(command)) = crate::regkey::read_string(key, None) else {
            continue;
        };
        let Some(exe) = command_exe_path(&command) else {
            continue;
        };
        if is_piliplus_exe_path(&exe) && Path::new(&exe).is_file() {
            return Some(exe);
        }
    }
    None
}

/// 从 Windows 命令行串里取出可执行文件路径。
///
/// 处理三种常见形态：`"C:\a b\piliplus.exe" "%1"`、`C:\a b\piliplus.exe %1`、`piliplus.exe`。
fn command_exe_path(command: &str) -> Option<String> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('"') {
        let end = rest.find('"')?;
        let path = rest[..end].trim();
        return (!path.is_empty()).then(|| path.to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(pos) = lower.find(".exe") {
        let path = trimmed[..pos + 4].trim();
        return (!path.is_empty()).then(|| path.to_string());
    }
    let first = trimmed.split_whitespace().next()?;
    first
        .to_ascii_lowercase()
        .ends_with(".exe")
        .then(|| first.to_string())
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
    fn command_exe_path_handles_quoted_and_bare_forms() {
        assert_eq!(
            command_exe_path(r#""D:\Some Dir\piliplus.exe" "%1""#),
            Some(r"D:\Some Dir\piliplus.exe".to_string())
        );
        assert_eq!(
            command_exe_path(r"D:\Some Dir\piliplus.exe %1"),
            Some(r"D:\Some Dir\piliplus.exe".to_string())
        );
        assert_eq!(
            command_exe_path("piliplus.exe %1"),
            Some("piliplus.exe".to_string())
        );
        assert_eq!(command_exe_path(""), None);
        assert_eq!(command_exe_path(r#""unterminated"#), None);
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

    #[test]
    fn protocol_video_id_accepts_only_bv1_with_nine_alnum() {
        assert!(is_protocol_video_id("BV1xx411c7mD"));
        assert!(is_protocol_video_id("bv1xx411c7md"));
        assert!(is_protocol_video_id("Bv1AbCdEfGhJ"));
        // 长度不对
        assert!(!is_protocol_video_id("BV1xx411c7m"));
        assert!(!is_protocol_video_id("BV1xx411c7mDD"));
        // 前缀不对
        assert!(!is_protocol_video_id("BV2xx411c7mD"));
        assert!(!is_protocol_video_id("av12345678"));
        // 非 ASCII 字母数字
        assert!(!is_protocol_video_id("BV1xx411c7m-"));
        assert!(!is_protocol_video_id("BV1xx411c7m中"));
        assert!(!is_protocol_video_id(""));
    }

    #[test]
    fn status_from_command_marks_piliplus_commands() {
        let s = status_from_command(r#""D:\Apps\PiliPlus\piliplus.exe" "%1""#);
        assert!(s.registered);
        assert!(s.is_piliplus);
        assert_eq!(s.exe, r"D:\Apps\PiliPlus\piliplus.exe");
        assert_eq!(s.command, r#""D:\Apps\PiliPlus\piliplus.exe" "%1""#);

        let other = status_from_command(r#""C:\Windows\System32\cmd.exe" "%1""#);
        assert!(other.registered);
        assert!(!other.is_piliplus);
        assert_eq!(other.exe, r"C:\Windows\System32\cmd.exe");

        let unparsable = status_from_command(r#""unterminated"#);
        assert!(unparsable.registered);
        assert!(!unparsable.is_piliplus);
        assert!(unparsable.exe.is_empty());
    }

    #[test]
    fn unregister_blocks_other_apps_and_machine_level_associations() {
        let pili = r#""D:\Apps\PiliPlus\piliplus.exe" "%1""#;
        let other = r#""C:\Windows\System32\cmd.exe" "%1""#;

        assert!(unregister_block_reason(PROTOCOL_COMMAND_KEYS[0], pili).is_none());
        assert!(unregister_block_reason(PROTOCOL_COMMAND_KEYS[0], other)
            .is_some_and(|reason| reason.contains("其它程序")));
        assert!(unregister_block_reason(PROTOCOL_COMMAND_KEYS[1], pili)
            .is_some_and(|reason| reason.contains("系统级") && reason.contains("HKCR/HKLM")));
        assert!(unregister_block_reason(PROTOCOL_COMMAND_KEYS[1], other)
            .is_some_and(|reason| reason.contains("其它程序")));
    }
}
