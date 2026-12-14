//! TaskSwitch 模式的「跟随任务视图」逻辑（HK-02，2026-11-29 审计）。
//!
//! # 对应 AHK
//!
//! `KeymapManager.ahk:623-650` 的 `TaskSwitchKeymap`：
//!
//! ```ahk
//! class TaskSwitchKeymap extends Keymap {
//!   __New(up, down, left, right, delete, enter) {
//!     super.__New("Task Switch")
//!     this.SendKeys("x", "{delete}")   ; 兼容老用户
//!     this.SendKeys(up, "{up}")
//!     ...
//!     this.AfterLocked := this.DeactivateTaskSwitch.Bind(this)
//!     GroupAdd("TASK_SWITCH_GROUP", "ahk_class MultitaskingViewFrame")
//!     GroupAdd("TASK_SWITCH_GROUP", "ahk_class XamlExplorerHostIslandWindow")
//!   }
//!
//!   DeactivateTaskSwitch() {
//!     ; 先等 AltTab 窗口出现, 再等它消失, 然后解锁
//!     notTimedOut := WinWaitActive("ahk_group TASK_SWITCH_GROUP", , 0.5)
//!     if (notTimedOut) {
//!       WinWaitNotActive("ahk_group TASK_SWITCH_GROUP")
//!     }
//!     if KeymapManager.L.locked == this {
//!       KeymapManager.Unlock()
//!     }
//!   }
//! }
//! ```
//!
//! # 为什么需要它
//!
//! `KeyFlux.ahk:155` 是 `km.Map("*e", _ => Send("^!{tab}"), taskSwitch)` ——
//! 第三个参数让 `_wrapHandler` 在**发完** `^!{tab}` 之后把模式锁定到
//! `TaskSwitchKeymap`。于是用户接着按 `d`/`s`/`f`/`c`/`space` 就是
//! 下/左/右/删除/回车，能在任务视图里选窗口。
//!
//! 而任务视图关闭后必须**自动解锁**，否则模式永远卡在 TaskSwitch，
//! 用户回到普通窗口按 `d` 还是方向键 —— 引擎看起来「坏了」。
//!
//! # 为什么拆成纯逻辑
//!
//! 「等窗口出现 → 等它消失 → 解锁」是个**有时序的状态机**，而 Win32 查询
//! 本身只是一次 `FindWindowW`。把时序抽出来，就能在任何平台单测
//! （包括 Linux CI），Win32 部分由调用方以 [`TaskViewProbe`] 注入。
//!
//! # 超时语义（逐条对齐 AHK）
//!
//! | 阶段 | AHK | 这里 |
//! |---|---|---|
//! | 等出现 | `WinWaitActive(..., 0.5)` | `appear_timeout_ms`，默认 500 |
//! | 等消失 | `WinWaitNotActive(...)` **无超时** | `disappear_timeout_ms`，默认 0 = 无限 |
//!
//! 🔴 「等消失」在 AHK 里没有超时，因为任务视图一定会在用户选完窗口后关掉。
//! 但 Rust 侧如果照抄「无限等」，一个卡住的任务视图会让轮询线程永久挂住。
//! 所以这里保留「0 = 无限」的语义，同时提供可配置上限 —— 调用方按实际
//! 需要决定。**默认仍是无上限**，与 AHK 行为一致；要加保险就显式给值。

/// 任务视图是否处于活动状态。
///
/// 生产实现由 `kf-engine` 提供（`FindWindowW` 查两个窗口类），
/// 测试用可编程的假实现。
pub trait TaskViewProbe {
    /// 任务视图窗口当前是否活动。
    fn is_active(&self) -> bool;
}

/// 时序参数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskSwitchTiming {
    /// 等任务视图出现的超时（毫秒）。对应 AHK 的 `WinWaitActive(..., 0.5)`。
    pub appear_timeout_ms: u64,
    /// 等任务视图消失的超时（毫秒）。`0` = 无限（AHK 语义）。
    pub disappear_timeout_ms: u64,
    /// 轮询间隔（毫秒）。
    pub poll_interval_ms: u64,
}

impl Default for TaskSwitchTiming {
    fn default() -> Self {
        Self {
            appear_timeout_ms: 500,
            disappear_timeout_ms: 0,
            poll_interval_ms: 50,
        }
    }
}

/// 一轮跟踪的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackOutcome {
    /// 任务视图出现过并已消失 ⇒ 应当解锁。
    Unlock,
    /// 任务视图在 `appear_timeout_ms` 内**没出现** ⇒ 不解锁。
    ///
    /// AHK 的 `if (notTimedOut)` 为假就是这个分支：`WinWaitActive` 超时后
    /// 直接跳到末尾的 `Unlock()`。等等 —— 那仍然会解锁。
    ///
    /// 逐行核对 `DeactivateTaskSwitch`：
    /// ```ahk
    /// notTimedOut := WinWaitActive(..., 0.5)
    /// if (notTimedOut) { WinWaitNotActive(...) }
    /// if KeymapManager.L.locked == this { KeymapManager.Unlock() }
    /// ```
    /// 最后那个 `if` **不在**前一个 `if` 里 ⇒ 无论窗口有没有出现，都会解锁。
    /// 所以这里也返回 `Unlock`，而不是「保持锁定」。
    ///
    /// 保留独立变体是为了日志能区分「正常路径」与「窗口没出现」，
    /// 但**两者都要解锁**。
    UnlockNeverAppeared,
    /// 等消失超时（仅在显式设了 `disappear_timeout_ms` 时可能）⇒ 仍然解锁。
    ///
    /// 理由同上：AHK 的解锁是无条件的。超时只影响日志，不影响结果。
    UnlockDisappearTimeout,
}

impl TrackOutcome {
    /// 是否应当解锁。
    ///
    /// 🔴 **恒为 true**。这不是笔误 —— AHK 的三个分支最后都走到同一个
    /// `Unlock()`，把它写成 `match` 只是为了日志可区分。
    /// 如果将来发现某个分支不该解锁，必须先改 AHK 再改这里。
    pub fn should_unlock(self) -> bool {
        true
    }
}

/// 跟踪任务视图的生命周期，返回是否该解锁。
///
/// `probe` 每 `poll_interval_ms` 查一次（由调用方控制节奏，本函数只在
/// 每次被调时做一次判断 —— 这样单测可以精确控制每一步）。
///
/// # 状态机
///
/// ```text
/// Idle ──is_active──> Seen ──!is_active──> Unlock
///   │                                        ▲
///   └── 超过 appear_timeout ─────────────────┘
/// ```
pub struct TaskSwitchTracker {
    timing: TaskSwitchTiming,
    /// 已经等了多少毫秒（等出现阶段）。
    waited_appear_ms: u64,
    /// 是否见过任务视图。
    seen: bool,
    /// 见到之后又等了多少毫秒（等消失阶段）。
    waited_disappear_ms: u64,
}

impl TaskSwitchTracker {
    /// 新建。
    pub fn new(timing: TaskSwitchTiming) -> Self {
        Self {
            timing,
            waited_appear_ms: 0,
            seen: false,
            waited_disappear_ms: 0,
        }
    }

    /// 是否已经观察到任务视图出现过。
    pub fn has_seen(&self) -> bool {
        self.seen
    }

    /// 推进一步。返回 `Some(outcome)` 表示跟踪结束，`None` 表示继续等。
    ///
    /// 调用方每次等 `poll_interval_ms` 后调一次。
    pub fn step(&mut self, probe: &dyn TaskViewProbe) -> Option<TrackOutcome> {
        let active = probe.is_active();

        if !self.seen {
            if active {
                self.seen = true;
                // 见到的这一拍不推进「等消失」的计时。
                return None;
            }
            self.waited_appear_ms = self
                .waited_appear_ms
                .saturating_add(self.timing.poll_interval_ms);
            if self.waited_appear_ms >= self.timing.appear_timeout_ms {
                return Some(TrackOutcome::UnlockNeverAppeared);
            }
            return None;
        }

        // 已见过：等它消失。
        if !active {
            return Some(TrackOutcome::Unlock);
        }
        self.waited_disappear_ms = self
            .waited_disappear_ms
            .saturating_add(self.timing.poll_interval_ms);
        if self.timing.disappear_timeout_ms > 0
            && self.waited_disappear_ms >= self.timing.disappear_timeout_ms
        {
            return Some(TrackOutcome::UnlockDisappearTimeout);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 可编程的探针：按给定序列返回 `is_active`，耗尽后重复最后一个值。
    struct SeqProbe {
        values: Vec<bool>,
        idx: std::cell::Cell<usize>,
    }

    impl SeqProbe {
        fn new(values: Vec<bool>) -> Self {
            Self {
                values,
                idx: std::cell::Cell::new(0),
            }
        }
    }

    impl TaskViewProbe for SeqProbe {
        fn is_active(&self) -> bool {
            let i = self.idx.get();
            self.idx.set(i + 1);
            *self
                .values
                .get(i)
                .unwrap_or(self.values.last().unwrap_or(&false))
        }
    }

    fn timing(appear: u64, disappear: u64, poll: u64) -> TaskSwitchTiming {
        TaskSwitchTiming {
            appear_timeout_ms: appear,
            disappear_timeout_ms: disappear,
            poll_interval_ms: poll,
        }
    }

    /// 正常路径：出现一拍，然后消失 ⇒ Unlock。
    #[test]
    fn view_appears_then_disappears_unlocks() {
        let mut t = TaskSwitchTracker::new(timing(500, 0, 50));
        // 第 1 拍：还没出现
        let p = SeqProbe::new(vec![false]);
        assert_eq!(t.step(&p), None);
        assert!(!t.has_seen());
        // 第 2 拍：出现
        let p = SeqProbe::new(vec![true]);
        assert_eq!(t.step(&p), None);
        assert!(t.has_seen(), "应记下已见过");
        // 第 3 拍：消失 ⇒ 解锁
        let p = SeqProbe::new(vec![false]);
        assert_eq!(t.step(&p), Some(TrackOutcome::Unlock));
        assert!(TrackOutcome::Unlock.should_unlock());
    }

    /// 任务视图一直没出现：超过 appear_timeout 后仍要解锁（AHK 语义）。
    ///
    /// 逐行核对 `DeactivateTaskSwitch`：最后那个 `Unlock()` **不在**
    /// `if (notTimedOut)` 里，所以窗口没出现也解锁。
    #[test]
    fn never_appearing_still_unlocks_after_timeout() {
        let mut t = TaskSwitchTracker::new(timing(100, 0, 50));
        let p = SeqProbe::new(vec![false]);
        // 50ms：还没到 100ms
        assert_eq!(t.step(&p), None);
        // 100ms：到点
        let out = t.step(&p).expect("到点应结束");
        assert_eq!(out, TrackOutcome::UnlockNeverAppeared);
        assert!(out.should_unlock(), "AHK 无条件解锁，这里必须一致");
    }

    /// 见到之后一直不消失：默认无超时（AHK 语义），永远返回 None。
    #[test]
    fn disappearing_without_timeout_waits_forever() {
        let mut t = TaskSwitchTracker::new(timing(500, 0, 50));
        let p = SeqProbe::new(vec![true]);
        assert_eq!(t.step(&p), None, "第一拍见到");
        for _ in 0..100 {
            assert_eq!(t.step(&p), None, "无超时时不应结束");
        }
    }

    /// 显式给了消失超时：到点结束，且**仍然解锁**。
    #[test]
    fn disappear_timeout_still_unlocks() {
        let mut t = TaskSwitchTracker::new(timing(500, 100, 50));
        let p = SeqProbe::new(vec![true]);
        assert_eq!(t.step(&p), None, "第一拍见到");
        assert_eq!(t.step(&p), None, "50ms");
        let out = t.step(&p).expect("100ms 到点");
        assert_eq!(out, TrackOutcome::UnlockDisappearTimeout);
        assert!(out.should_unlock());
    }

    /// 三个分支都要解锁 —— 这条是 HK-02 的核心不变量。
    ///
    /// 如果哪天有人把某个分支改成「不解锁」，模式会永久卡在 TaskSwitch，
    /// 用户回到普通窗口按 d 还是方向键。
    #[test]
    fn every_outcome_unlocks() {
        for o in [
            TrackOutcome::Unlock,
            TrackOutcome::UnlockNeverAppeared,
            TrackOutcome::UnlockDisappearTimeout,
        ] {
            assert!(o.should_unlock(), "{o:?} 必须解锁");
        }
    }
}
