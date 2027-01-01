//! 把 `get_selection` 的闭包接到真实 Win32 调用上。
//!
//! 这是 `selection_get`（纯逻辑）与 `clipboard_win`（剪贴板）之间的最后一段。
//!
//! # 只有三个平台操作需要绑定
//!
//! | 闭包 | 实现 |
//! |---|---|
//! | `snapshot` | `clipboard_win::snapshot` |
//! | `clear` | `OpenClipboard` + `EmptyClipboard` |
//! | `send_copy` | `kf_win::input::send_ctrl_c` 发 Ctrl 按下 / C 按下 / C 抬起 / Ctrl 抬起 |
//! | `poll_snapshot` | `clipboard_win::snapshot` |
//! | `restore` | `clipboard_win::restore` |
//!
//! # 发 Ctrl+C 的四个事件必须齐全
//!
//! 少了任何一个抬起事件，Ctrl 或 C 会**留在按下状态** —— 用户之后的所有按键
//! 都会带着 Ctrl 或变成连续 C。这是必须写全的原因。

#[cfg(windows)]
mod win {
    use crate::clipboard_win;
    use crate::inject::InjectGuard;
    use crate::selection_get::{SelectionError, SelectionOutcome};

    /// 清空剪贴板；返回是否成功（失败时旧内容仍在，不能继续取选区）。
    fn clear() -> bool {
        match ::clipboard_win::Clipboard::new() {
            Ok(_clip) => ::clipboard_win::empty().is_ok(),
            Err(_) => false,
        }
    }

    /// 发 Ctrl+C 到前台窗口。
    ///
    /// 🔴 全程持有 `InjectGuard`，否则 KeyFlux 自己的钩子会收到这四个事件。
    fn send_copy() -> bool {
        let _guard = InjectGuard::enter();
        if !kf_win::input::send_ctrl_c() {
            return false;
        }
        // keybd_event/SendInput 是异步入队：记录全部被注入键，供钩子跳过。
        crate::inject::note_injected(0x11);
        crate::inject::note_injected(0x43);
        true
    }

    /// 完整的「获取选中内容」。
    ///
    /// 这是 `kf-core` 对外暴露的最终入口，内部用真实平台调用。
    pub fn get_selection() -> Result<SelectionOutcome, SelectionError> {
        // 选区抓取会清空/恢复全局剪贴板，并发执行会互相破坏内容，直接串行化。
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let Ok(_guard) = LOCK.try_lock() else {
            return Err(SelectionError::ClipboardBusy);
        };
        let (selection, restore) = crate::selection_get::get_selection(
            clipboard_win::snapshot,
            clear,
            send_copy,
            clipboard_win::snapshot,
            clipboard_win::restore,
        )?;
        Ok(SelectionOutcome { selection, restore })
    }
}

#[cfg(windows)]
pub use win::get_selection;

/// 非 Windows 平台：显式不可用。
#[cfg(not(windows))]
pub fn get_selection(
) -> Result<crate::selection_get::SelectionOutcome, crate::selection_get::SelectionError> {
    Err(crate::selection_get::SelectionError::ClipboardBusy)
}

#[cfg(test)]
mod tests {
    #[test]
    fn get_selection_is_callable() {
        // 只验证签名可用、不 panic。真实行为需要真机验证（会动剪贴板）。
        let _ = super::get_selection;
    }
}
