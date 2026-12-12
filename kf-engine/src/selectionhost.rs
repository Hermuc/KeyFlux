//! 取词能力的 Win32 宿主：把 `kf_core::selection_capture` 的请求
//! 接到真实的 `selection_platform::get_selection()` 上。
//!
//! # 线程模型（本文件的核心）
//!
//! ```text
//! 主线程                   后台线程                主线程（下一轮）
//! ─────────                ─────────               ────────────────
//! Lua 调 capture_async
//!   → capture::enqueue()
//! spawn ───────────────→  get_selection() 阻塞
//!                          10-800ms
//!                         → push_outcome()
//!                                                 take_outcomes()
//!                                                 → 调 Lua 回调
//! ```
//!
//! 🔴 **为什么后台线程不能直接调 Lua 回调**：
//! `QUERY_CALLBACKS` 是 `thread_local! + RefCell`（`luahost.rs:3443`），
//! `mlua::RegistryKey` 也不跨线程有效。跨线程碰 Lua 状态是未定义行为。
//! 所以回调只能在主线程执行 —— 本模块只负责把结果搬回主线程。
//!
//! # 为什么不让主循环同步调 get_selection
//!
//! 主循环每轮 5ms（`main.rs:3864`），而 `get_selection` 最长等 800ms
//! （`selection_get.rs:67`）。同步调用期间所有热键失效 —— 这正是
//! `translatehost` 当初要开线程的同一个理由。

use kf_core::selection_capture::{self, Outcome};

/// 把一次取词请求丢到后台线程，结果写进 `selection_capture` 的结果槽。
///
/// 本函数立即返回，不阻塞调用方（主循环）。
pub fn dispatch(req: selection_capture::Request) {
    std::thread::spawn(move || {
        let outcome = match kf_core::selection_platform::get_selection() {
            Ok(o) => {
                let text = o.selection.content;
                if text.trim().is_empty() {
                    // 空选中不是错误，但也不能当成「取到空字符串」返回 ——
                    // 插件拿空串会以为用户选了空内容，实际是「什么都没选中」。
                    Outcome::err(req.id, "没有选中内容".to_string())
                } else {
                    Outcome::ok(req.id, text)
                }
            }
            Err(e) => Outcome::err(req.id, format!("{e:?}")),
        };
        selection_capture::push_outcome(outcome);
    });
}

/// 取走主循环该处理的请求并全部派发。
///
/// 主循环每轮调用一次。返回派发的请求数（便于日志与测试断言）。
pub fn pump_requests() -> usize {
    let reqs = selection_capture::take_requests();
    let n = reqs.len();
    for r in reqs {
        dispatch(r);
    }
    n
}

/// 取走已完成的结果（主循环随后在**主线程**调 Lua 回调）。
#[allow(dead_code)] // 取词回调已随 Lua 移除
pub fn take_outcomes() -> Vec<Outcome> {
    selection_capture::take_outcomes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pump_with_no_requests_is_noop() {
        // 只验证不 panic、返回 0。真实取词会动剪贴板，不在单测里跑。
        let _ = take_outcomes();
        assert_eq!(pump_requests(), 0);
    }
}
