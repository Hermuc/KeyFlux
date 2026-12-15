//! Lua 插件的屏幕提示队列（`kf.ui.tip` 的真实出口）。
//!
//! # 为什么需要这个队列
//!
//! `kf.ui.tip` 原来直接 `println!`。而引擎由**计划任务**启动，
//! 没有 stdout 重定向 —— `println!` 的输出被系统丢弃。
//!
//! 实测（2026-12-02）：生产日志 136,205 行里 `[lua tip]` 出现 **0 次**。
//! 也就是说这个能力从上线起就**从未生效过**，插件调它等于什么都没做。
//!
//! # 为什么用队列而不是直接调 tipflow
//!
//! `tipflow::show_tip` 需要 `&mut TipState` 与 `&mut WinTipRenderer`，
//! 两者都归主循环持有（`main.rs:2144-2145`）。Lua 在插件回调里跑，
//! 拿不到这两个引用 —— 强行共享会让两个 `TipState` 争同一个窗口。
//!
//! 所以 Lua 侧只把文本投进队列，主循环每轮取走并显示。
//!
//! # 与 kf-log 热路径队列的关系
//!
//! 两者结构相同但**用途不同**：
//! * `kf-log` 热路径队列 —— 诊断信息，写日志文件
//! * `tiptqueue` —— 用户可见提示，画到屏幕上
//!
//! 同一条信息通常两个都投：日志留痕便于排查，屏幕提示让用户当场知道。

use std::sync::Mutex;

/// 待显示提示的上限。超出后新提示直接丢弃 ——
/// 提示是「锦上添花」，积压一堆过时提示比丢几条更糟。
const MAX_PENDING: usize = 8;

static PENDING: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// 投递一条待显示的提示（可在插件回调里调用）。
///
/// 用 `try_lock`：拿不到锁说明主循环正在取，直接丢弃本行 —— 绝不等待。
/// 插件回调跑在主循环里，等锁就是死锁。
pub fn push(text: String) {
    if let Ok(mut g) = PENDING.try_lock() {
        if g.len() < MAX_PENDING {
            g.push(text);
        }
    }
}

/// 取走所有待显示提示（主循环调用）。
pub fn take() -> Vec<String> {
    match PENDING.try_lock() {
        Ok(mut g) => std::mem::take(&mut *g),
        Err(_) => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 三个测试共用同一个全局队列，并行跑会互相清空对方的数据。
    /// 用互斥锁把这一组串起来（与 kf-log 队列测试同样的串行处理）。
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn push_then_take_round_trips() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _ = take();
        push("第一条".to_string());
        push("第二条".to_string());
        let got = take();
        assert_eq!(got, vec!["第一条".to_string(), "第二条".to_string()]);
        assert!(take().is_empty(), "取走后队列应为空");
    }

    #[test]
    fn queue_has_upper_bound() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _ = take();
        for i in 0..(MAX_PENDING + 20) {
            push(format!("提示 {i}"));
        }
        let got = take();
        assert_eq!(got.len(), MAX_PENDING, "超出上限的提示应被丢弃");
    }
}
