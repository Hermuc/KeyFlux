//! 选中动作已取到的文本槽（消费型）。
//!
//! # 为什么需要它
//!
//! 选中动作的链路是：引擎取词 → `execute` → `plugin:<id>:<action>`。
//! 引擎已经取过词了，动作实现（如内置翻译）直接取这个槽即可，
//! 不必再次触发剪贴板取词：
//!
//! * 动作跑在主循环线程，重复取词会卡住主循环；
//! * 选区可能已经被第一次取词用掉。
//!
//! `take` 语义（读后清空）保证独立触发时不会拿到上一次的陈旧内容。

use std::sync::Mutex;

static LAST_ACTION_TEXT: Mutex<Option<String>> = Mutex::new(None);

/// 记录本次选中动作的文本（由选中动作链路写入）。
pub fn set_action_text(text: &str) {
    if let Ok(mut g) = LAST_ACTION_TEXT.lock() {
        *g = Some(text.to_string());
    }
}

/// 取走本次选中动作的文本（读后清空）。
pub fn take_action_text() -> Option<String> {
    LAST_ACTION_TEXT.lock().ok()?.take()
}

#[cfg(test)]
mod action_text_tests {
    use super::*;

    /// 改全局槽的测试必须串行（cargo test 默认多线程）。
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// take 语义：读得到、且读完就空。
    ///
    /// 🔴 这条是「不会拿到上一次陈旧文本」的唯一保证。
    ///    如果 take 退化成 peek，用户在 A 处选词翻译后，
    ///    再到 B 处用命令框触发翻译，会拿到 A 的旧文本。
    #[test]
    fn take_returns_then_clears() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_action_text("hello");
        assert_eq!(take_action_text(), Some("hello".to_string()));
        assert_eq!(take_action_text(), None, "第二次必须为空（消费语义）");
    }

    /// 没设置过就是 None。
    #[test]
    fn take_without_set_is_none() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _ = take_action_text(); // 清掉可能的残留
        assert_eq!(take_action_text(), None);
    }

    /// 后一次覆盖前一次（不排队、不累积）。
    #[test]
    fn set_overwrites() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_action_text("first");
        set_action_text("second");
        assert_eq!(take_action_text(), Some("second".to_string()));
    }
}
