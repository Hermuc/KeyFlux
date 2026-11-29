//! 钩子回调的诊断日志缓冲。
//!
//! # 为什么不能直接 `println!`
//!
//! `WH_KEYBOARD_LL` 的回调有 **LowLevelHooksTimeout**（默认 300ms）硬超时。
//! 回调里同步写控制台会显著拉长耗时，一旦超时，系统就**跳过这个钩子**，
//! 该次按键要等几秒才到前台 —— 用户实测（2026-11-29）表现为
//! 「按下 f 后几秒才出现 f」。
//!
//! # 做法
//!
//! 回调只把待打印的行 `push` 进一个无锁队列，主循环每轮取走并打印。
//! `push` 内部只做一次 `try_lock`（失败即丢弃），不阻塞、不分配锁等待。
//!
//! # 丢弃而不是阻塞
//!
//! 队列有上限。诊断信息丢几行没关系，**回调变慢会丢按键** —— 两害相权，
//! 宁可丢日志。

use std::sync::Mutex;

/// 待打印行的上限。超出后新行直接丢弃（见模块文档）。
const MAX_PENDING: usize = 64;

static PENDING: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// 记录一行待打印内容（可在钩子回调里调用）。
///
/// 用 `try_lock`：拿不到锁说明主循环正在取，直接丢弃本行 —— 绝不等待。
pub fn push(line: String) {
    if let Ok(mut g) = PENDING.try_lock() {
        if g.len() < MAX_PENDING {
            g.push(line);
        }
    }
}

/// 取走所有待打印行（主循环调用）。
pub fn take() -> Vec<String> {
    match PENDING.try_lock() {
        Ok(mut g) => std::mem::take(&mut *g),
        Err(_) => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 🔴 三个测试共用同一个全局队列，并行跑会互相清空对方的数据。
    ///
    /// cargo test 默认多线程，实测会随机失败（"队列应有上限 64"）。
    /// 用互斥锁把这一组串起来 —— 比要求调用方加 --test-threads=1 更可靠。
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// push 后能 take 到。
    #[test]
    fn push_then_take_returns_the_line() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _ = take(); // 清空，避免其他测试的残留
        push("hello".to_string());
        assert_eq!(take(), vec!["hello".to_string()]);
    }

    /// take 是取走式的：第二次取应为空。
    #[test]
    fn take_drains_the_queue() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _ = take();
        push("a".to_string());
        let _ = take();
        assert!(take().is_empty(), "取走后再取应为空");
    }

    /// 超出上限时丢弃新行，而不是无限增长。
    ///
    /// 🔴 这条守的是「回调不会因为队列无限增长而变慢」。
    #[test]
    fn queue_is_bounded() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _ = take();
        for i in 0..(MAX_PENDING + 10) {
            push(format!("line {i}"));
        }
        let got = take();
        assert_eq!(got.len(), MAX_PENDING, "队列应有上限 {MAX_PENDING}");
        assert_eq!(got[0], "line 0", "保留的是最早的行");
    }
}
