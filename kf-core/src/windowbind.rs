//! 窗口绑定（对应 `type3_window.ahk:141-177` 的 `BindWindow`）。
//!
//! # 语义是反直觉的，照抄前先看清
//!
//! `type3_window.ahk:146-153`：
//!
//! ```ahk
//! if not (KeyWait(waitkey, "T0.6")) {
//!   ; 绑定窗口
//!   windowID := WinGetID("A")
//!   ...
//!   return
//! }
//! ```
//!
//! `KeyWait` 返回非零 = 超时 = **按键被按住超过 0.6 秒**。所以：
//!
//! | 按键时长 | 行为 |
//! |---|---|
//! | **< 0.6 秒**（短按） | **绑定**当前窗口 |
//! | **≥ 0.6 秒**（长按） | **使用**绑定：窗口已激活则最小化，否则激活 |
//!
//! 也就是说 **短按绑定、长按使用**。这与「长按绑定」的直觉相反，
//! 但它有道理：绑定是一次性设置动作，用短按；使用是高频操作，用长按
//! 避免误触（长按才能触发，短按不会误激活窗口）。
//!
//! # 绑定是跨调用持久的
//!
//! AHK 用闭包变量 `windowID` / `windowTitle` 保存绑定，闭包在整个进程
//! 生命周期内存活（`BindWindow()` 返回 `handler` 后被 `km.Map` 持有）。
//! Rust 没有闭包捕获的可变持久状态，所以用一张显式的绑定表。
//!
//! # 为什么用「键 ID」而不是「动作 ID」做键
//!
//! 同一个 `BindWindow` 动作可以挂在多个键上（生产配置里是 `CapsLock:*t`）。
//! 若按动作 ID 存，两个键会共享一个绑定槽 —— 但用户预期是每个键各绑各的。
//! 所以用「模式:键」的完整 ID，与 `run_action_by_id` 的 ID 同构。

/// 一个窗口绑定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowBinding {
    /// 窗口句柄。窗口关闭后失效。
    pub hwnd: isize,
    /// 窗口标题。句柄失效时按标题重找（`type3_window.ahk:164`）。
    pub title: String,
}

/// 绑定表。
///
/// 键是「模式:键」的完整动作 ID（如 `"CapsLock:*t"`）。
#[derive(Debug, Default)]
pub struct BindTable {
    entries: Vec<(String, WindowBinding)>,
}

impl BindTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// 记录绑定。同键重复绑定会覆盖（用户再次短按表示「改绑到这个」）。
    pub fn bind(&mut self, key_id: &str, hwnd: isize, title: &str) {
        let entry = WindowBinding {
            hwnd,
            title: title.to_string(),
        };
        if let Some(slot) = self.entries.iter_mut().find(|(k, _)| k == key_id) {
            slot.1 = entry;
        } else {
            self.entries.push((key_id.to_string(), entry));
        }
    }

    /// 取绑定。
    pub fn get(&self, key_id: &str) -> Option<&WindowBinding> {
        self.entries
            .iter()
            .find(|(k, _)| k == key_id)
            .map(|(_, b)| b)
    }

    /// 清除绑定（窗口已彻底消失时）。
    pub fn clear(&mut self, key_id: &str) {
        self.entries.retain(|(k, _)| k != key_id);
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// 按键时长判定的阈值（毫秒）。
///
/// `type3_window.ahk:146` 用 `KeyWait(waitkey, "T0.6")` —— 0.6 秒。
pub const HOLD_THRESHOLD_MS: u64 = 600;

/// 一次 `BindWindow` 触发的意图。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindIntent {
    /// 短按：绑定当前窗口
    Bind,
    /// 长按：使用已有绑定
    Use,
}

/// 按时长判定意图。
///
/// 🔴 **短按绑定、长按使用**。边界值（恰好 600ms）算长按 ——
/// `KeyWait` 超时返回真，所以「刚好到 0.6 秒」已经进入长按分支。
pub fn intent_for(hold_ms: u64) -> BindIntent {
    if hold_ms >= HOLD_THRESHOLD_MS {
        BindIntent::Use
    } else {
        BindIntent::Bind
    }
}

/// 使用绑定时的动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindUseOutcome {
    /// 窗口已激活 → 最小化
    Minimize,
    /// 窗口未激活 → 激活
    Activate,
}

/// 判定「使用」时该做什么。
///
/// `type3_window.ahk:155-161`：窗口存在时，已激活则最小化，否则激活。
pub fn use_outcome(is_active: bool) -> BindUseOutcome {
    if is_active {
        BindUseOutcome::Minimize
    } else {
        BindUseOutcome::Activate
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_press_binds() {
        // 🔴 与直觉相反：短按是绑定
        assert_eq!(intent_for(0), BindIntent::Bind);
        assert_eq!(intent_for(100), BindIntent::Bind);
        assert_eq!(intent_for(599), BindIntent::Bind);
    }

    #[test]
    fn long_press_uses() {
        assert_eq!(intent_for(600), BindIntent::Use, "恰好 600ms 算长按");
        assert_eq!(intent_for(601), BindIntent::Use);
        assert_eq!(intent_for(5000), BindIntent::Use);
    }

    #[test]
    fn threshold_matches_ahk() {
        // type3_window.ahk:146 的 T0.6
        assert_eq!(HOLD_THRESHOLD_MS, 600);
    }

    #[test]
    fn active_window_is_minimized() {
        assert_eq!(use_outcome(true), BindUseOutcome::Minimize);
    }

    #[test]
    fn inactive_window_is_activated() {
        assert_eq!(use_outcome(false), BindUseOutcome::Activate);
    }

    #[test]
    fn bind_then_get() {
        let mut t = BindTable::new();
        t.bind("CapsLock:*t", 100, "Notepad");
        let b = t.get("CapsLock:*t").unwrap();
        assert_eq!(b.hwnd, 100);
        assert_eq!(b.title, "Notepad");
    }

    #[test]
    fn rebind_overwrites() {
        let mut t = BindTable::new();
        t.bind("CapsLock:*t", 100, "A");
        t.bind("CapsLock:*t", 200, "B");
        assert_eq!(t.len(), 1, "同键重复绑定应覆盖而不是新增");
        assert_eq!(t.get("CapsLock:*t").unwrap().hwnd, 200);
    }

    #[test]
    fn different_keys_are_independent() {
        // 生产配置里 BindWindow 只挂一个键，但用户可能加第二个 —— 各绑各的
        let mut t = BindTable::new();
        t.bind("CapsLock:*t", 100, "A");
        t.bind("CapsLock:*y", 200, "B");
        assert_eq!(t.len(), 2);
        assert_eq!(t.get("CapsLock:*t").unwrap().hwnd, 100);
        assert_eq!(t.get("CapsLock:*y").unwrap().hwnd, 200);
    }

    #[test]
    fn clear_removes_only_that_key() {
        let mut t = BindTable::new();
        t.bind("a", 1, "A");
        t.bind("b", 2, "B");
        t.clear("a");
        assert!(t.get("a").is_none());
        assert!(t.get("b").is_some());
    }

    #[test]
    fn unbound_key_returns_none() {
        let t = BindTable::new();
        assert!(t.get("never").is_none());
    }
}
