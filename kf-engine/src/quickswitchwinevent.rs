//! QuickSwitch 前台变化钩子（P1-9）。
//!
//! 用 `SetWinEventHook(EVENT_SYSTEM_FOREGROUND, OUTOFCONTEXT)` 把
//! 「前台窗口变了」变成一个标志位，主循环看到就立即跑一次轮询，
//! 不必等 `pollIntervalMs` 的下一拍 —— 对话框出现的响应延迟从
//! 0.8~1.6s 降到接近即时。
//!
//! # 为什么只置标志
//!
//! 回调跑在安装钩子的线程上（这里就是主循环线程），但回调里不能做
//! 磁盘 IO 或碰窗口 —— 只写一个 `AtomicBool`，由主循环在安全点消费。
//! 钩子失败（极少数受限环境）时降级为纯轮询，不影响功能。

use std::sync::atomic::{AtomicBool, Ordering};

static FOREGROUND_CHANGED: AtomicBool = AtomicBool::new(false);

/// 主循环取走一次「前台变化」信号。
pub fn take_foreground_change() -> bool {
    FOREGROUND_CHANGED.swap(false, Ordering::SeqCst)
}

/// 钩子守卫：离开作用域自动卸载。
#[must_use]
pub struct ForegroundHook {
    _priv: (),
}

impl Drop for ForegroundHook {
    fn drop(&mut self) {
        imp::uninstall();
    }
}

/// 安装钩子并返回守卫。失败时返回的守卫是空操作（降级为纯轮询）。
pub fn install() -> ForegroundHook {
    imp::install();
    ForegroundHook { _priv: () }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
    use windows::Win32::UI::WindowsAndMessaging::{EVENT_SYSTEM_FOREGROUND, WINEVENT_OUTOFCONTEXT};

    // 钩子只由主循环线程安装/卸载，用 thread_local 存句柄（HWINEVENTHOOK 不是 Send）。
    thread_local! {
        static HOOK: std::cell::Cell<Option<HWINEVENTHOOK>> = const { std::cell::Cell::new(None) };
    }

    unsafe extern "system" fn on_event(
        _hook: HWINEVENTHOOK,
        event: u32,
        _hwnd: HWND,
        _id_object: i32,
        _id_child: i32,
        _thread: u32,
        _time: u32,
    ) {
        if event == EVENT_SYSTEM_FOREGROUND {
            FOREGROUND_CHANGED.store(true, Ordering::SeqCst);
        }
    }

    /// 安装钩子（幂等）。返回是否处于已安装状态。
    pub fn install() -> bool {
        if HOOK.with(|h| h.get().is_some()) {
            return true;
        }
        // SAFETY: 回调是 'static 函数；OUTOFCONTEXT 不需要 DLL；
        // 失败返回空句柄（钩子不可用，降级为轮询）。
        let hook = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(on_event),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        if hook.0.is_null() {
            return false;
        }
        HOOK.with(|h| h.set(Some(hook)));
        true
    }

    /// 卸载钩子（退出时调用）。
    pub fn uninstall() {
        let hook = HOOK.with(|h| h.replace(None));
        if let Some(hook) = hook {
            // SAFETY: hook 来自 SetWinEventHook，且只在这里释放一次。
            unsafe {
                let _ = UnhookWinEvent(hook);
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn install() -> bool {
        false
    }
    pub fn uninstall() {}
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
