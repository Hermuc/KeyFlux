//! 按映像名枚举 Windows 进程（ToolHelp 快照）。
//!
//! 实际 Win32 调用集中在 [`kf_win::api::process_pids_by_name`]。

use std::thread::sleep;
use std::time::{Duration, Instant};

/// 按映像名枚举 PID（大小写不敏感；调用方传 `kf-engine.exe` 这类带扩展名的名字）。
///
/// 返回 `None` 表示快照本身失败，与「枚举成功但没有匹配进程」的 `Some(vec![])`
/// 区分开 —— 调用方不能把「查不到」当成「已退出」。
pub fn pids_by_name(name: &str) -> Option<Vec<u32>> {
    kf_win::api::process_pids_by_name(name)
}

/// 轮询等待指定映像名的进程**全部**退出。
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
