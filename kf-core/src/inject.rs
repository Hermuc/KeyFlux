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

use std::sync::atomic::{AtomicUsize, Ordering};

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
