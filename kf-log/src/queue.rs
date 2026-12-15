//! 热路径用的有界非阻塞队列。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use crate::level::Level;

/// 队列最多保留的日志行数。
pub const MAX_PENDING: usize = 256;

/// 有界、非阻塞的日志队列：拿不到锁或队列满时丢弃并计数，永不等待。
pub struct HotQueue {
    items: Mutex<VecDeque<(Level, String)>>,
    dropped: AtomicUsize,
}

impl HotQueue {
    pub const fn new() -> Self {
        Self {
            items: Mutex::new(VecDeque::new()),
            dropped: AtomicUsize::new(0),
        }
    }

    /// 非阻塞入队。返回 false 表示本次被丢弃（队列满或锁竞争）。
    pub fn try_push(&self, level: Level, line: String) -> bool {
        if let Ok(mut items) = self.items.try_lock() {
            if items.len() < MAX_PENDING {
                items.push_back((level, line));
                return true;
            }
        }
        self.dropped.fetch_add(1, Ordering::Relaxed);
        false
    }

    /// 取走全部条目，并返回自上次取走以来累计的丢弃行数。
    pub fn take(&self) -> (Vec<(Level, String)>, usize) {
        let items = match self.items.try_lock() {
            Ok(mut queue) => queue.drain(..).collect(),
            Err(_) => Vec::new(),
        };
        let dropped = self.dropped.swap(0, Ordering::Relaxed);
        (items, dropped)
    }
}

impl Default for HotQueue {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_then_take_preserves_order_and_levels() {
        let q = HotQueue::new();
        assert!(q.try_push(Level::Info, "a".to_string()));
        assert!(q.try_push(Level::Error, "b".to_string()));
        let (items, dropped) = q.take();
        assert_eq!(dropped, 0);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0], (Level::Info, "a".to_string()));
        assert_eq!(items[1], (Level::Error, "b".to_string()));
        assert!(q.take().0.is_empty());
    }

    #[test]
    fn bounded_queue_drops_overflow_and_counts_it() {
        let q = HotQueue::new();
        for i in 0..(MAX_PENDING + 5) {
            q.try_push(Level::Info, format!("line-{i}"));
        }
        let (items, dropped) = q.take();
        assert_eq!(items.len(), MAX_PENDING);
        assert_eq!(dropped, 5);
        assert_eq!(items[0].1, "line-0");
    }
}
