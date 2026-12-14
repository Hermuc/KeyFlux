//! `programpath::PathResolver` 的 Win32 实现。
//!
//! # 分工
//!
//! 决策（试哪个、按什么顺序）在 `kf_core::programpath`，纯逻辑、可单测。
//! 这里只回答三个平台问题：文件在不在、cwd 是什么、PATH 有哪些目录、
//! App Paths 注册表登记了什么。
//!
//! # 为什么 App Paths 查的是 HKLM 而非 HKCU
//!
//! AHK 原文（`Programs.ahk:67`）只查 HKLM。HKCU 也有一份同名键，但那是
//! 用户级覆盖 —— 照抄 AHK 只查 HKLM，避免行为漂移。
//!
//! # 32/64 位注册表视图
//!
//! 引擎是 64 位进程，`RegOpenKeyExW` 默认读 `HKLM\SOFTWARE`（64 位视图）。
//! 32 位程序的 App Paths 在 `HKLM\SOFTWARE\WOW6432Node\...` 下 —— AHK 侧
//! 同样只读 64 位视图（AutoHotkey64.exe），所以这里保持一致，不额外回退。

use kf_core::programpath::PathResolver;

/// 真实文件系统 + 注册表。
pub struct WinPathResolver {
    /// 缓存 cwd：一次补全里会被问一次，但多次调用 `resolve_with` 时
    /// 每次都 `std::env::current_dir()` 是一次系统调用。这里不缓存 ——
    /// 补全只在动作执行时发生（低频），而缓存会让 `run_with_dir`
    /// 切换目录后的行为变得难以推理。
    _private: (),
}

impl WinPathResolver {
    pub fn new() -> Self {
        Self { _private: () }
    }
}

impl Default for WinPathResolver {
    fn default() -> Self {
        Self::new()
    }
}

impl PathResolver for WinPathResolver {
    fn is_file(&self, path: &str) -> bool {
        std::path::Path::new(path).is_file()
    }

    fn current_dir(&self) -> String {
        std::env::current_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    fn path_dirs(&self) -> Vec<String> {
        std::env::var_os("PATH")
            .map(|p| {
                std::env::split_paths(&p)
                    .map(|d| d.to_string_lossy().into_owned())
                    .filter(|d| !d.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn app_path(&self, name: &str) -> Option<String> {
        read_app_path(name)
    }
}

/// 读 `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\<name>`。
///
/// 对应 AHK `RegRead("HKLM", "SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\" target)`。
///
/// # 返回值为什么可能带引号
///
/// 有些安装程序把路径写成 `"C:\Program Files\x.exe"`（带引号）。
/// AHK 的 `RegRead` 原样返回带引号的串，`FileExist` 对它返回 0 ⇒ AHK 会
/// 认为该级未命中。这里**去掉首尾引号**再返回 —— 那是更合理的行为，
/// 且不会让一个真实存在的程序被漏掉。
fn read_app_path(name: &str) -> Option<String> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ,
    };

    let sub = format!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\App Paths\\{name}");
    let sub_w: Vec<u16> = sub.encode_utf16().chain(std::iter::once(0)).collect();
    // 默认值（空名字）。
    let value_w: Vec<u16> = std::iter::once(0).collect();

    let mut hkey = HKEY::default();
    // SAFETY: sub_w / value_w 以 NUL 结尾且在本函数存活；hkey 是本地变量。
    let rc = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(sub_w.as_ptr()),
            Some(0),
            KEY_READ,
            &mut hkey,
        )
    };
    if rc.is_err() {
        return None;
    }

    // 先问大小，再读。路径长度不会超过 32K。
    let mut buf = vec![0u8; 32 * 1024];
    let mut size = buf.len() as u32;
    let mut ty = REG_SZ;
    // SAFETY: buf 是本地 Vec，size 是其字节长度；hkey 已成功打开。
    let rc = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(value_w.as_ptr()),
            None,
            Some(&mut ty),
            Some(buf.as_mut_ptr()),
            Some(&mut size),
        )
    };
    // SAFETY: hkey 由 RegOpenKeyExW 成功返回，必须关闭。
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    if rc.is_err() || size < 2 {
        return None;
    }

    // REG_SZ 是 UTF-16LE。按 `u16` 重新解释缓冲区，截到结尾 NUL。
    //
    // `size` 是字节数，必须偶数；奇数说明注册表值损坏，直接放弃。
    let bytes = &buf[..size as usize];
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .take_while(|&u| u != 0)
        .collect();
    let s = String::from_utf16_lossy(&units);
    let s = s.trim().trim_matches('"').trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// cwd 必须能读到（引擎总在某个目录下运行）。
    #[test]
    fn current_dir_is_readable() {
        let r = WinPathResolver::new();
        assert!(!r.current_dir().is_empty());
    }

    /// PATH 必须能拆出若干非空目录。
    #[test]
    fn path_dirs_are_non_empty() {
        let r = WinPathResolver::new();
        let dirs = r.path_dirs();
        assert!(!dirs.is_empty(), "PATH 应该有内容");
        assert!(dirs.iter().all(|d| !d.is_empty()), "不该有空项");
    }

    /// 一个必然不存在的文件。
    #[test]
    fn nonexistent_file_is_not_a_file() {
        let r = WinPathResolver::new();
        assert!(!r.is_file(r"Z:\__kf_no_such_file__.exe"));
    }

    /// 一个必然存在的文件（本进程 exe 自己）。
    #[test]
    fn running_exe_is_a_file() {
        let r = WinPathResolver::new();
        let exe = std::env::current_exe().expect("current_exe");
        assert!(r.is_file(&exe.to_string_lossy()));
    }

    /// 查一个必然不存在的 App Paths 键，返回 None 而不是 panic。
    #[test]
    fn unknown_app_path_returns_none() {
        assert!(read_app_path("__kf_no_such_app__.exe").is_none());
    }

    /// 已知存在的 App Paths 项（本机装了 notepad.exe 的注册表登记则命中）。
    ///
    /// 不硬断言必须命中 —— 注册表内容因机器而异；只断言「不 panic」。
    #[test]
    fn app_path_lookup_does_not_panic() {
        let _ = read_app_path("notepad.exe");
        let _ = read_app_path("");
        let _ = read_app_path("a\\b\\c");
    }
}
