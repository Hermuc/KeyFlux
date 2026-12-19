//! 按映像名枚举 Windows 进程（ToolHelp 快照）。
//!
//! 为什么需要它（而不是只看 `taskkill` / launcher 的返回值）：
//! * `taskkill /IM` 传裸名返回 128（与「进程本来就不在」不可区分）；
//! * 「发出了停止请求」不等于「进程真的没了」，「launcher spawn 成功」不等于
//!   「引擎真的起来了」。
//!
//! 保存配置后重启引擎的链路必须能回答这两个事实，否则失败会被静默吞掉 ——
//! 旧引擎继续活着、新实例被单实例锁挡掉，面板却仍报「已保存」。

#![allow(unsafe_code)] // 理由：ToolHelp 快照只有 FFI 通道，封装面已收敛到本文件

use std::os::windows::io::{FromRawHandle, OwnedHandle, RawHandle};
use std::thread::sleep;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};

/// 按映像名枚举 PID（大小写不敏感；调用方传 `kf-engine.exe` 这类带扩展名的名字）。
///
/// 返回 `None` 表示快照本身失败，与「枚举成功但没有匹配进程」的 `Some(vec![])`
/// 区分开 —— 调用方不能把「查不到」当成「已退出」。
pub fn pids_by_name(name: &str) -> Option<Vec<u32>> {
    // SAFETY: 无指针参数；返回的句柄在下方立即判无效并交给 OwnedHandle 管理。
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if raw.is_null() || raw == INVALID_HANDLE_VALUE {
        return None;
    }
    // SAFETY: raw 是刚创建、由本函数独占的快照句柄；OwnedHandle 接管所有权并在
    //         Drop 时关闭，之后只在本函数内作为枚举参数只读使用。
    let _snap = unsafe { OwnedHandle::from_raw_handle(raw as RawHandle) };
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut out = Vec::new();
    // SAFETY: entry.dwSize 已按结构体大小填入；snap 在调用期间有效。
    let mut ok = unsafe { Process32FirstW(raw, &mut entry) } != 0;
    while ok {
        let end = entry
            .szExeFile
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.szExeFile.len());
        let exe = String::from_utf16_lossy(&entry.szExeFile[..end]);
        if exe.eq_ignore_ascii_case(name) {
            out.push(entry.th32ProcessID);
        }
        // SAFETY: 同上，entry 仍是同一个已初始化结构体。
        ok = unsafe { Process32NextW(raw, &mut entry) } != 0;
    }
    Some(out)
}

/// 轮询等待指定映像名的进程**全部**退出。
///
/// 超时或快照枚举失败返回 `false`（枚举失败不能当成「已退出」）。
pub fn wait_process_gone(name: &str, timeout: Duration) -> bool {
    wait_until(
        timeout,
        || matches!(pids_by_name(name), Some(pids) if pids.is_empty()),
    )
}

/// 轮询等待指定映像名的进程出现。
pub fn wait_process_started(name: &str, timeout: Duration) -> bool {
    wait_until(
        timeout,
        || matches!(pids_by_name(name), Some(pids) if !pids.is_empty()),
    )
}

fn wait_until(timeout: Duration, mut done: impl FnMut() -> bool) -> bool {
    const POLL: Duration = Duration::from_millis(50);
    let deadline = Instant::now() + timeout;
    loop {
        if done() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        sleep(POLL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 正向锚点：用当前进程自己的映像名枚举，必然命中自己。
    #[test]
    fn finds_current_process_by_image_name() {
        let exe = std::env::current_exe().expect("current_exe");
        let name = exe
            .file_name()
            .expect("file name")
            .to_string_lossy()
            .into_owned();
        let pids = pids_by_name(&name).expect("snapshot");
        assert!(
            pids.contains(&std::process::id()),
            "{name} 应枚举到当前进程（pid {}），实际 {pids:?}",
            std::process::id()
        );
    }

    /// 反向锚点：不存在的名字返回空列表而非 `None`（快照成功、无匹配）。
    #[test]
    fn missing_name_yields_empty_list_not_none() {
        assert_eq!(pids_by_name("kf-no-such-process.exe"), Some(Vec::new()));
    }

    #[test]
    fn wait_gone_is_immediate_for_missing_name() {
        assert!(wait_process_gone(
            "kf-no-such-process.exe",
            Duration::from_millis(100)
        ));
    }

    #[test]
    fn wait_started_times_out_for_missing_name() {
        assert!(!wait_process_started(
            "kf-no-such-process.exe",
            Duration::from_millis(120)
        ));
    }
}
