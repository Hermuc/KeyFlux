//! 发 Ctrl+C 触发目标程序复制（对应 `SelectionContext.ahk:21` 的 `Send("^c")`）。
//!
//! # 回环防护是必需的
//!
//! Rust 的 `SendInput` 与 AHK **不同**：AHK 的 `SendInput` 会临时卸载自己的钩子，
//! Rust 的不会。所以本函数发出的 Ctrl+C 会被 KeyFlux 自己的 `WH_KEYBOARD_LL`
//! 回调收到。
//!
//! 没有防护的后果：`get_selection` 在热键回调路径上 → 发 Ctrl+C → 自己的钩子
//! 收到 → 判定为热键 → 再次触发 `get_selection` → 无限递归。
//!
//! `kf-engine/src/winexec.rs:34-54` 已有 `INJECTING` 计数 + `InjectGuard` RAII。
//! 本模块**复用同一份**机制：`crate::inject` 提供计数，钩子回调查它。
//!
//! # 为什么单独建 inject 模块
//!
//! `INJECTING` 原本在 `kf-engine`（bin crate）里，`kf-core` 访问不到。而发键能力
//! 现在属于 `kf-core`（选中内容获取要用）。所以计数搬到这里，`kf-engine` 改为
//! 引用它 —— 两份计数会各算各的，防护就失效了。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

static INJECTING: AtomicUsize = AtomicUsize::new(0);

/// 当前是否正在注入按键。钩子回调必须据此跳过。
///
/// 用计数而非布尔：嵌套注入（发 A 的过程中发 B）必须等最外层结束才解除。
pub fn is_injecting() -> bool {
    INJECTING.load(Ordering::SeqCst) > 0
}

/// RAII 守卫：构造时置位，`Drop` 时复位。
///
/// 🔴 必须用 RAII 而不是手动 `store(true)` / `store(false)`：发键路径上有多个
/// 提前返回点（`SendInput` 返回不足、参数非法），手动复位漏一处就会永久卡在
/// 「正在注入」，所有热键失效。
pub struct InjectGuard;

impl InjectGuard {
    pub fn enter() -> Self {
        INJECTING.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

impl Drop for InjectGuard {
    fn drop(&mut self) {
        INJECTING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// 最近注入的键（vk, 时刻 ms）。
///
/// # 为什么需要它（2026-11-30 实测）
///
/// `InjectGuard` 的 RAII 语义是「`keybd_event` 返回即结束」。但 `keybd_event`
/// 是**异步入队**：它把事件塞进输入队列就返回，真正的钩子回调要等钩子线程
/// 处理完当前回调、回到消息泵之后才发生。
///
/// 于是：`tap_vk` 里 guard 已 Drop、计数归零，而注入的键**还没到钩子**。
/// `is_injecting()` 届时返回 false ⇒ 自己的钩子把补发的 `f` 当成真实按键 ⇒
/// 再走一遍 delay 逻辑 ⇒ 补发 ⇒ 再被捕获。
///
/// 用户感知：「单独点一下 f 有时卡有时不卡」—— 取决于钩子线程当时忙不忙，
/// 即 `keybd_event` 返回与钩子派发之间的时间差。
///
/// # 判据
///
/// 记录最近注入的 `(vk, 时刻)`。钩子收到同 `vk` 且时刻在 `INJECT_WINDOW_MS`
/// 内的按键，就认定是自己注入的，直接放行。
///
/// 窗口取 50ms：`keybd_event` 到钩子派发实测在 1ms 量级，50ms 留足余量；
/// 又远小于人手连击间隔（最快约 80ms），不会误伤真实按键。
const INJECT_WINDOW_MS: u64 = 50;

static LAST_INJECT: Mutex<VecDeque<(u16, u64)>> = Mutex::new(VecDeque::new());

/// 单调毫秒时刻（相对进程启动）。
///
/// 只用于「两次调用之间隔了多久」这类相对比较，不需要与系统时钟对齐。
/// 用 `Instant` 而非 `GetTickCount64` 是为了让 `kf-core` 不依赖 windows crate ——
/// 本模块只做状态记录，不需要任何 Win32 调用。
fn mono_ms() -> u64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    let o = ORIGIN.get_or_init(Instant::now);
    o.elapsed().as_millis() as u64
}

/// 记下「刚注入了这个键」。
///
/// 由发键方在 `keybd_event` **之后**调用 —— 必须在之后，否则注入与记录之间
/// 若有钩子回调插入，会被误判。
/// # 🔴 不变量：注入的键必须被记录，否则会被自己的钩子吞掉
///
/// 改动这个机制前请先读下面两段，它们各对应一次真实的丢键事故。
///
/// ## 为什么 `InjectGuard` 不够（第一道防线失效）
///
/// `InjectGuard` 是 RAII 计数：`keybd_event`/`SendInput` **返回即 Drop**。
/// 但两者都是**异步入队** —— 事件要等钩子线程处理完当前回调、回到消息泵
/// 之后才派发。等钩子真正收到那个键时，计数早已归零。
///
/// 于是补发的 `f` 被当成用户按键 ⇒ 再走一遍 delay 逻辑 ⇒ 再补发 ⇒
/// 用户感知为「有时卡有时不卡」（取决于钩子线程当时的忙碌程度）。
///
/// ## 为什么不能靠 sleep 兜底（曾经的错解）
///
/// 曾在 `SendInput` 后 `sleep(30ms)` 让 guard 多活一会儿。能防住回环，
/// 但**每次注入都固定多等 30ms** —— 用户按 f 明显卡一下。
/// 实测：单击走该路径 16–437ms，打字走 `tap_vk` 约 0ms，同一个键两种手感。
///
/// 正确做法是**事件级判据**（本函数 + `take_if_injected`），不依赖 guard 存活多久。
pub fn note_injected(vk: u16) {
    let now = mono_ms();
    if let Ok(mut g) = LAST_INJECT.lock() {
        while g
            .front()
            .is_some_and(|&(_, t)| now.saturating_sub(t) > INJECT_WINDOW_MS)
        {
            g.pop_front();
        }
        if g.len() >= 64 {
            g.pop_front();
        }
        g.push_back((vk, now));
    }
}

/// 这个按键是否是我们刚刚注入的。
///
/// 命中一次就消费掉记录，避免同键的后续真实按键被误吞。
pub fn take_if_injected(vk: u16) -> bool {
    let now = mono_ms();
    let mut g = match LAST_INJECT.lock() {
        Ok(g) => g,
        Err(_) => return false,
    };
    while g
        .front()
        .is_some_and(|&(_, t)| now.saturating_sub(t) > INJECT_WINDOW_MS)
    {
        g.pop_front();
    }
    if let Some(pos) = g.iter().position(|&(v, _)| v == vk) {
        g.remove(pos);
        true
    } else {
        false
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    /// 三个性质合并成一个测试。
    ///
    /// 🔴 `INJECTING` 是**进程级全局静态**，而 cargo test 默认并行跑测试。
    /// 拆成三个独立测试时它们会互相干扰 —— 实测踩到：`guard_sets_and_clears`
    /// 断言 `!is_injecting()` 失败，因为另一个测试的 guard 还没 drop。
    ///
    /// 合并是诚实的做法：这些性质本来就共享同一份全局状态，不该假装独立。
    #[test]
    fn guard_lifecycle() {
        // ── 1. 基本置位与复位
        assert!(!is_injecting());
        {
            let _g = InjectGuard::enter();
            assert!(is_injecting());
        }
        assert!(!is_injecting());

        // ── 2. 嵌套：内层结束时外层还没结束，不能提前解除防护
        let outer = InjectGuard::enter();
        {
            let _inner = InjectGuard::enter();
            assert!(is_injecting());
        }
        assert!(is_injecting(), "外层未结束，防护必须仍然生效");
        drop(outer);
        assert!(!is_injecting());

        // ── 3. panic 展开也必须复位
        //     RAII 的核心价值：发键路径上有多个提前返回点，漏一处就会
        //     永久卡在「正在注入」，所有热键失效。
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {})); // 静默预期的 panic
        let r = std::panic::catch_unwind(|| {
            let _g = InjectGuard::enter();
            panic!("模拟发键路径中的 panic");
        });
        std::panic::set_hook(prev);
        assert!(r.is_err());
        assert!(!is_injecting(), "panic 后必须复位，否则所有热键永久失效");
    }
}
