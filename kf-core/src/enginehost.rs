//! 引擎自身状态的抽象。
//!
//! # 为什么需要这一层
//!
//! TypeID 9 的 8 个动作里，有 6 个要读写**引擎自己的状态**：
//! 挂起、重载、退出、锁定模式。这些状态活在 `kf-engine` 里（`Gate`、
//! `ModeRegistry`、消息泵），但 `kf-core` 不能反过来依赖 `kf-engine`
//! ——那会形成循环。
//!
//! 所以这里只声明「引擎要能做什么」，由 `kf-engine` 实现。
//! 纯逻辑层（本 crate）可以据此写测试，平台层负责真正执行。

/// 引擎状态操作的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineOutcome {
    /// 已执行
    Done,
    /// 已请求退出（调用方应停止消息泵）
    ShouldExit,
    /// 需要重新加载配置（调用方应重建模式表）
    ShouldReload,
}

/// 引擎自身能力的抽象。
///
/// # 与 AHK 的对应
///
/// | 方法 | AHK |
/// |---|---|
/// | [`toggle_suspend`](Self::toggle_suspend) | `KeyFluxToggleSuspend`（`Functions.ahk:97`） |
/// | [`reload`](Self::reload) | `KeyFluxReload`（`Functions.ahk:196`） |
/// | [`exit`](Self::exit) | `KeyFluxExit`（`Functions.ahk:37`） |
/// | [`open_settings`](Self::open_settings) | `KeyFluxOpenSettings`（`Functions.ahk:123`） |
/// | [`toggle_lock`](Self::toggle_lock) | `km.ToggleLock`（`KeymapManager.ahk`） |
pub trait EngineHost {
    /// 切换挂起。返回切换后的状态（true = 已挂起）。
    ///
    /// 🔴 AHK 里 `Suspend(true)` 会让**所有**热键失效，
    /// 只有 `immune_to_suspend()` 的动作还能触发 —— 否则用户无法解除挂起。
    /// 这个豁免必须在钩子判定里实现，不能只在注册时标记。
    fn toggle_suspend(&mut self) -> bool;

    /// 当前是否挂起。
    fn is_suspended(&self) -> bool;

    /// 请求重载配置。
    fn reload(&mut self) -> EngineOutcome;

    /// 请求退出。
    fn exit(&mut self) -> EngineOutcome;

    /// 打开设置面板。
    fn open_settings(&mut self) -> Result<(), String>;

    /// 切换「锁定模式」（模式表不再响应，直到再次切换）。
    fn toggle_lock(&mut self) -> bool;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 可编排的假引擎，用于验证调用序列。
    #[derive(Default)]
    struct FakeHost {
        suspended: bool,
        locked: bool,
        calls: Vec<&'static str>,
    }

    impl EngineHost for FakeHost {
        fn toggle_suspend(&mut self) -> bool {
            self.calls.push("toggle_suspend");
            self.suspended = !self.suspended;
            self.suspended
        }
        fn is_suspended(&self) -> bool {
            self.suspended
        }
        fn reload(&mut self) -> EngineOutcome {
            self.calls.push("reload");
            EngineOutcome::ShouldReload
        }
        fn exit(&mut self) -> EngineOutcome {
            self.calls.push("exit");
            EngineOutcome::ShouldExit
        }
        fn open_settings(&mut self) -> Result<(), String> {
            self.calls.push("open_settings");
            Ok(())
        }
        fn toggle_lock(&mut self) -> bool {
            self.calls.push("toggle_lock");
            self.locked = !self.locked;
            self.locked
        }
    }

    #[test]
    fn suspend_toggles_both_ways() {
        let mut h = FakeHost::default();
        assert!(!h.is_suspended());
        assert!(h.toggle_suspend(), "第一次应变为挂起");
        assert!(!h.toggle_suspend(), "第二次应解除挂起");
    }

    #[test]
    fn reload_and_exit_report_intent() {
        let mut h = FakeHost::default();
        assert_eq!(h.reload(), EngineOutcome::ShouldReload);
        assert_eq!(h.exit(), EngineOutcome::ShouldExit);
    }

    #[test]
    fn lock_toggles_both_ways() {
        let mut h = FakeHost::default();
        assert!(h.toggle_lock());
        assert!(!h.toggle_lock());
    }
}
