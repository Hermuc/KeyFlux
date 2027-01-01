//! QuickSwitch 前台变化检测。
//!
//! 原实现用 `SetWinEventHook(EVENT_SYSTEM_FOREGROUND, OUTOFCONTEXT)`；winsafe 没有
//! `SetWinEventHook` 的安全封装，这里改为后台线程按 80ms 轮询前台窗口句柄变化：
//! 延迟仍在 0.1s 内，只做一次 `GetForegroundWindow` 调用，无窗口类注册。
//! 主循环看到 `FOREGROUND_CHANGED` 即立即跑一次轮询，不必等 `pollIntervalMs`。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use kf_win::winsafe as w;

static FOREGROUND_CHANGED: AtomicBool = AtomicBool::new(false);

/// 主循环取走一次「前台变化」信号。
pub fn take_foreground_change() -> bool {
    FOREGROUND_CHANGED.swap(false, Ordering::SeqCst)
}

/// 当前前台窗口句柄（0 = 无前台窗口）。
fn foreground_raw() -> isize {
    w::HWND::GetForegroundWindow()
        .map(|h| h.ptr() as isize)
        .unwrap_or(0)
}

/// 轮询守卫：离开作用域停止后台线程。
#[must_use]
pub struct ForegroundHook {
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl Drop for ForegroundHook {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

/// 启动前台变化轮询并返回守卫。
pub fn install() -> ForegroundHook {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_worker = Arc::clone(&stop);
    let join = std::thread::spawn(move || {
        let mut last = foreground_raw();
        while !stop_worker.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(80));
            let current = foreground_raw();
            if current != last {
                last = current;
                FOREGROUND_CHANGED.store(true, Ordering::SeqCst);
            }
        }
    });
    ForegroundHook {
        stop,
        join: Some(join),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn take_is_destructive() {
        FOREGROUND_CHANGED.store(true, Ordering::SeqCst);
        assert!(take_foreground_change());
        assert!(!take_foreground_change());
    }
}
