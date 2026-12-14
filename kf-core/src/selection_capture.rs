//! 取词请求的纯逻辑层：请求队列 + 结果槽 + 回调登记。
//!
//! # 为什么需要这一层（而不是在 luahost 里直接开线程）
//!
//! 取词要发 Ctrl+C 再轮询剪贴板，耗时 10-800ms（`selection_get::TIMEOUT_MS`）。
//! 而引擎主循环每轮只有 5ms 预算（`main.rs:3864`）—— 同步取词必然卡住所有热键。
//!
//! 但后台线程又**不能直接调 Lua 回调**：
//! `QUERY_CALLBACKS` 是 `thread_local! + RefCell`（`luahost.rs:3443`），
//! `mlua::RegistryKey` 也不跨线程有效。跨线程碰 Lua 状态是未定义行为。
//!
//! 所以拆成三步（与 `tiptqueue` 同构）：
//!
//! ```text
//! Lua 调用 capture_async
//!   → 本模块 push 一个请求（主线程）
//!   → 主循环取走请求，起后台线程
//!   → 后台线程取词完，把结果写进结果槽（纯 Rust 数据）
//!   → 主循环下一轮取走结果，在**主线程**调 Lua 回调
//! ```
//!
//! 本模块只管"队列与槽"，不碰 Win32、不碰 Lua —— 因此可以在任意平台单测。
//! 真正的取词动作由调用方注入（见 `kf-engine/src/selectionhost.rs`）。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

/// 一次取词请求。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// 请求编号。结果回来时用它找回对应的回调。
    pub id: u64,
    /// 发起请求的插件 ID（日志与错误归属用）。
    pub plugin_id: String,
}

/// 一次取词结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// 对应请求编号。
    pub id: u64,
    /// 成功时的文本；失败时为 `None`。
    pub text: Option<String>,
    /// 失败原因（人类可读）。成功时为 `None`。
    pub error: Option<String>,
}

impl Outcome {
    pub fn ok(id: u64, text: String) -> Self {
        Self {
            id,
            text: Some(text),
            error: None,
        }
    }

    pub fn err(id: u64, error: String) -> Self {
        Self {
            id,
            text: None,
            error: Some(error),
        }
    }
}

/// 待处理的取词请求上限。
///
/// 与 `tiptqueue::MAX_PENDING` 同样的理由：取词要 10-800ms，
/// 用户连按热键会堆积。积压一堆过时请求比丢几个更糟（结果是旧位置的文本）。
const MAX_PENDING: usize = 4;

/// 已完成、待主循环取走的结果上限。
///
/// 单独设上限：结果槽与请求队列是两条独立的生命周期，
/// 共用一个上限会让「请求堆积」把「结果」挤掉。
const MAX_DONE: usize = 8;

/// 最近一次「选中动作」已经取到的文本（消费型）。
///
/// # 🔴 为什么需要它
///
/// 选中动作的链路是：引擎取词 → `execute` → `plugin:<id>:<action>`。
/// 也就是说**引擎已经取过词了**。如果插件 action 里再调
/// `kf.selection.capture_async`，就是重复取词：
///
/// * 插件 action 跑在**主循环线程**，而 `enqueue` 用的是 `try_lock`
///   （见本文件 `enqueue` 的注释）—— 主循环上下文里极易失败；
/// * 即使入队成功，选区也可能已经被第一次取词用掉。
///
/// 实测症状：日志刷「[lua] [tr] 取词入队失败」，按 RShift 毫无反应。
///
/// 所以把已取到的文本放进这个槽，插件优先取它；`take` 语义
/// （读后清空）保证独立触发时不会拿到上一次的陈旧内容。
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

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

static PENDING: Mutex<Vec<Request>> = Mutex::new(Vec::new());
static DONE: Mutex<Vec<Outcome>> = Mutex::new(Vec::new());

/// 分配一个新请求编号并登记请求。
///
/// 返回 `None` 表示队列已满 —— 调用方应当告诉插件「忙，稍后再试」，
/// 而不是静默丢弃（静默丢弃会让插件以为取词成功、拿到 nil）。
pub fn enqueue(plugin_id: &str) -> Option<u64> {
    let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
    // 用 try_lock：调用方可能就在主循环里，等锁等于卡死（tiptqueue 同款理由）。
    let mut g = PENDING.try_lock().ok()?;
    if g.len() >= MAX_PENDING {
        return None;
    }
    g.push(Request {
        id,
        plugin_id: plugin_id.to_string(),
    });
    Some(id)
}

/// 取走所有待处理请求（主循环调用）。
pub fn take_requests() -> Vec<Request> {
    match PENDING.try_lock() {
        Ok(mut g) => std::mem::take(&mut *g),
        Err(_) => Vec::new(),
    }
}

/// 后台线程投递结果。
///
/// 队列满时**丢弃最旧的一条**而不是拒绝新的：
/// 最旧的结果对应的那次取词已经过时了（用户可能早换了选中内容）。
pub fn push_outcome(outcome: Outcome) {
    let Ok(mut g) = DONE.lock() else {
        return;
    };
    if g.len() >= MAX_DONE {
        g.remove(0);
    }
    g.push(outcome);
}

/// 取走所有已完成结果（主循环调用，随后在主线程调 Lua 回调）。
pub fn take_outcomes() -> Vec<Outcome> {
    match DONE.try_lock() {
        Ok(mut g) => std::mem::take(&mut *g),
        Err(_) => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 这些测试共用全局队列，并行跑会互相清空 —— 与 tiptqueue 同样的串行锁。
    static LOCK: Mutex<()> = Mutex::new(());

    fn reset() {
        let _ = take_requests();
        let _ = take_outcomes();
    }

    /// 🔴 守护「take_outcomes 在锁竞争时不丢数据」。
    ///
    /// 实现用的是 `try_lock`：拿不到锁就返回空。这个设计**是对的** ——
    /// 因为失败时没有 `mem::take`，数据还留在队列里，下一轮会取到。
    ///
    /// 但如果有人把它改成「先 take 再判断」或「失败就 clear」，
    /// 结果会**永久丢失**：插件的回调再也不会被调用。
    /// 这条测试锁住那个语义。
    #[test]
    fn take_outcomes_does_not_lose_data_on_lock_contention() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        push_outcome(Outcome::ok(777, "不能被丢掉".to_string()));

        // 模拟主循环调用时另一线程正持有 DONE 锁
        let held = DONE.lock().unwrap();
        let during = take_outcomes();
        assert!(during.is_empty(), "锁竞争时应返回空，不能阻塞");
        drop(held);

        let after = take_outcomes();
        assert_eq!(after.len(), 1, "锁释放后必须还能取到 —— 否则结果永久丢失");
        assert_eq!(after[0].text.as_deref(), Some("不能被丢掉"));
    }

    #[test]
    fn enqueue_then_take_round_trips() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        let id = enqueue("demo").expect("队列空时应能入队");
        let reqs = take_requests();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].id, id);
        assert_eq!(reqs[0].plugin_id, "demo");
        assert!(take_requests().is_empty(), "取走后应为空");
    }

    #[test]
    fn request_ids_are_unique_and_increasing() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        let a = enqueue("p").unwrap();
        let b = enqueue("p").unwrap();
        assert!(b > a, "编号必须递增: {a} -> {b}");
        let _ = take_requests();
    }

    #[test]
    fn request_queue_has_upper_bound() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        for _ in 0..MAX_PENDING {
            assert!(enqueue("p").is_some(), "未满时应成功");
        }
        assert!(
            enqueue("p").is_none(),
            "超出上限必须返回 None，不能静默丢弃"
        );
        let _ = take_requests();
    }

    #[test]
    fn outcome_keeps_ok_and_err_distinct() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        push_outcome(Outcome::ok(1, "文本".to_string()));
        push_outcome(Outcome::err(2, "剪贴板忙".to_string()));
        let got = take_outcomes();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].text.as_deref(), Some("文本"));
        assert!(got[0].error.is_none());
        assert!(got[1].text.is_none());
        assert_eq!(got[1].error.as_deref(), Some("剪贴板忙"));
    }

    #[test]
    fn outcome_queue_drops_oldest_when_full() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        for i in 0..(MAX_DONE as u64 + 3) {
            push_outcome(Outcome::ok(i, format!("t{i}")));
        }
        let got = take_outcomes();
        assert_eq!(got.len(), MAX_DONE, "不得超过上限");
        // 最旧的应被挤掉：剩下的第一条不是 0。
        assert_ne!(got[0].id, 0, "最旧的结果应被丢弃");
        assert_eq!(
            got.last().unwrap().id,
            MAX_DONE as u64 + 2,
            "最新的结果必须保留"
        );
    }
}

#[cfg(test)]
mod action_text_tests {
    use super::*;

    /// 改全局槽的测试必须串行（cargo test 默认多线程）。
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// take 语义：读得到、且读完就空。
    ///
    /// 🔴 这条是「插件不会拿到上一次陈旧文本」的唯一保证。
    ///    如果 take 不退化成 peek，用户在 A 处选词翻译后，
    ///    再到 B 处用命令框触发翻译，会拿到 A 的旧文本。
    #[test]
    fn take_returns_then_clears() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_action_text("hello");
        assert_eq!(take_action_text(), Some("hello".to_string()));
        assert_eq!(take_action_text(), None, "第二次必须为空（消费语义）");
    }

    /// 没设置过就是 None —— 独立触发（命令框）时插件应回落到自己取词。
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
