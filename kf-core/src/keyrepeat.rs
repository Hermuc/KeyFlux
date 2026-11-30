//! 长按自动重复（键盘按键的 `WM_KEYDOWN` 重复）。
//!
//! # 为什么需要这个模块
//!
//! 命令框会话期间，钩子对字符键返回 `LRESULT(1)` **吞掉**（`kf-engine/src/main.rs`
//! 的 `echo_deliver` 分支）—— 否则物理键会同时打进用户原来的输入框。
//!
//! 🔴 但低级键盘钩子吞掉 `WM_KEYDOWN` 之后，系统认为这个键**没有被按下**，
//!    Windows 的自动重复计时器**根本不会启动**。实测（2026-11-30）：长按 `A`
//!    1.5 秒，引擎侧只收到 2 个 `RawEvent`（一次按下、一次抬起），中间零重复。
//!
//! AHK 版没有这个问题：它用 `InputHook`，吞键发生在**输入层**（已过系统重复计时），
//! 所以长按照常产生重复字符。
//!
//! 既然系统不再替我们产生重复，就自己产生 —— 参数与系统一致，手感才对得上。
//!
//! # 参数来源
//!
//! `HKCU\Control Panel\Keyboard`：
//!
//! | 值 | 范围 | 含义 |
//! |---|---|---|
//! | `KeyboardDelay` | 0–3 | 首重复延迟，250/500/750/1000 ms |
//! | `KeyboardSpeed` | 0–31 | 重复速率，越大越快（31 ≈ 33ms 一次） |
//!
//! 本机实测 `Delay=0 Speed=31` ⇒ 首延迟 250ms、之后每 33.3ms 一次。
//!
//! # 与 `mouserepeat` 的区别
//!
//! 鼠标长按是**动作重复**（每步移动一段距离），键盘长按是**字符重复**（每步产生一个
//! 相同字符）。两者参数来源不同（鼠标用 `config.json`，键盘用系统设置），但状态机
//! 形状一样，故各自独立成模块而不强行合并。

/// 首重复延迟的候选值（`KeyboardDelay` 0–3 对应的毫秒数）。
const DELAY_STEPS_MS: [u64; 4] = [250, 500, 750, 1000];

/// 从注册表值换算首重复延迟。
///
/// `delay` 超出 0–3 时钳到边界（注册表可能被改坏，不该让引擎 panic）。
pub fn delay_from_registry(delay: u32) -> u64 {
    DELAY_STEPS_MS[(delay as usize).min(DELAY_STEPS_MS.len() - 1)]
}

/// 从注册表值换算重复间隔。
///
/// Windows 的公式（`KeyboardSpeed` 0–31）：
///
/// ```text
/// rate = 2.5 + (speed / 31) * 27.5   // 每秒重复次数
/// interval = 1000 / rate
/// ```
///
/// speed=0 ⇒ 2.5 次/秒 ⇒ 400ms；speed=31 ⇒ 30 次/秒 ⇒ 33.3ms。
/// 本机 speed=31，实测间隔 33.3ms，与公式吻合。
pub fn interval_from_registry(speed: u32) -> u64 {
    let s = speed.min(31) as f64;
    let rate = 2.5 + (s / 31.0) * 27.5;
    // 至少 1ms：rate 恒 ≥ 2.5，实际不会到 1，但除零要防。
    (1000.0 / rate).max(1.0).round() as u64
}

/// 一个正在被按住的字符键。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepeatKey {
    /// 虚拟键码。
    pub vk: u16,
    /// 按下时刻（ms，与调用方的时钟同源）。
    pub pressed_at: u64,
    /// 下一次该产生重复的时刻。
    pub next_at: u64,
    /// 首次重复延迟（ms）。
    pub delay_ms: u64,
    /// 重复间隔（ms）。
    pub interval_ms: u64,
    /// 已经产生了几次重复（不含最初那一次真实按下）。
    pub produced: u32,
}

/// 长按跟踪器：同一时刻只跟踪**一个**字符键。
///
/// # 为什么只跟踪一个
///
/// 键盘的自动重复本来就是「最后按下的那个键重复」——按住 A 再按 B，A 的重复会停。
/// 这与 Windows 的真实行为一致，也让状态机简单到可以穷举测试。
#[derive(Debug, Default)]
pub struct RepeatTracker {
    current: Option<RepeatKey>,
}

impl RepeatTracker {
    pub fn new() -> Self {
        Self { current: None }
    }

    /// 某个键按下。`vk` 不产生字符时调用方不该调这里。
    ///
    /// 返回 `true` 表示这是**新的**按下（调用方该投递第一个字符）；
    /// `false` 表示同一键的重复按下事件（系统的重复已被钩子吞掉，不会到这里，
    /// 但防御性地处理）。
    pub fn press(&mut self, vk: u16, now_ms: u64, delay_ms: u64, interval_ms: u64) -> bool {
        if let Some(cur) = &self.current {
            if cur.vk == vk {
                return false;
            }
        }
        self.current = Some(RepeatKey {
            vk,
            pressed_at: now_ms,
            next_at: now_ms.saturating_add(delay_ms),
            delay_ms,
            interval_ms,
            produced: 0,
        });
        true
    }

    /// 某个键抬起。返回 `true` 表示它正是当前被跟踪的键（状态已清）。
    pub fn release(&mut self, vk: u16) -> bool {
        if self.current.as_ref().is_some_and(|c| c.vk == vk) {
            self.current = None;
            true
        } else {
            false
        }
    }

    /// 推进时钟：到点则返回该产生的重复次数（0 = 还没到）。
    ///
    /// # 为什么返回次数而不是 bool
    ///
    /// 主循环可能因消息泵繁忙而隔了几十毫秒才调一次；若只返回 bool，
    /// 积压的重复会被丢掉，长按末尾就少几个字符。按次数补发保证「按住多久
    /// 就重复多少次」，与系统行为一致。
    ///
    /// 单次最多补 [`MAX_CATCHUP`] 次，防止时钟跳变（休眠唤醒）后一次刷出几百个字符。
    pub fn tick(&mut self, now_ms: u64) -> u32 {
        let Some(cur) = &mut self.current else {
            return 0;
        };
        if now_ms < cur.next_at {
            return 0;
        }
        let mut n = 0u32;
        while now_ms >= cur.next_at && n < MAX_CATCHUP {
            n += 1;
            cur.produced += 1;
            cur.next_at = cur.next_at.saturating_add(cur.interval_ms);
        }
        // 补发上限用尽后把下一个时刻拉到现在，避免永远落后。
        if n == MAX_CATCHUP && now_ms >= cur.next_at {
            cur.next_at = now_ms.saturating_add(cur.interval_ms);
        }
        n
    }

    /// 当前被跟踪的键（无则 `None`）。
    pub fn current_vk(&self) -> Option<u16> {
        self.current.as_ref().map(|c| c.vk)
    }

    /// 是否正在跟踪某个键。
    pub fn is_active(&self) -> bool {
        self.current.is_some()
    }

    /// 清空（会话结束时调用）。
    pub fn clear(&mut self) {
        self.current = None;
    }
}

/// 单次 `tick` 最多补发的重复次数。
///
/// 取值理由：主循环正常情况下每几毫秒转一圈，33ms 的间隔最多积压 1–2 次。
/// 8 次对应约 270ms 的卡顿 —— 超过这个量说明是时钟跳变（休眠/挂起唤醒），
/// 那种情况该丢弃而不是把几百个字符刷进命令框。
pub const MAX_CATCHUP: u32 = 8;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_values_map_to_system_timings() {
        // 本机实测：Delay=0 Speed=31 ⇒ 250ms / 33.3ms
        assert_eq!(delay_from_registry(0), 250);
        assert_eq!(delay_from_registry(3), 1000);
        assert_eq!(interval_from_registry(31), 33);
        // speed=0 时最慢：2.5 次/秒 ⇒ 400ms
        assert_eq!(interval_from_registry(0), 400);
    }

    #[test]
    fn out_of_range_registry_values_are_clamped() {
        // 注册表被改坏时不该 panic，钳到边界
        assert_eq!(delay_from_registry(99), 1000);
        assert_eq!(interval_from_registry(999), 33);
    }

    #[test]
    fn first_repeat_waits_the_delay_then_repeats_on_interval() {
        let mut t = RepeatTracker::new();
        assert!(t.press(0x41, 1000, 250, 33), "新按下返回 true");
        // 延迟未到
        assert_eq!(t.tick(1200), 0, "249ms 时不该重复");
        assert_eq!(t.tick(1250), 1, "到 250ms 产生第一次");
        // 间隔 33ms
        assert_eq!(t.tick(1282), 0, "未满 33ms");
        assert_eq!(t.tick(1283), 1, "满 33ms 产生第二次");
    }

    #[test]
    fn tick_catches_up_when_the_loop_was_busy() {
        let mut t = RepeatTracker::new();
        t.press(0x41, 1000, 250, 33);
        // 主循环卡了 100ms（1250 → 1350）。
        // 到期时刻依次是 1250 / 1283 / 1316 / 1349，全部 ≤ 1350 ⇒ 补 4 次。
        let n = t.tick(1350);
        assert_eq!(n, 4, "积压的重复要补上，不能丢");
    }

    #[test]
    fn catch_up_is_bounded_so_a_clock_jump_cannot_flood() {
        let mut t = RepeatTracker::new();
        t.press(0x41, 1000, 250, 33);
        // 时钟跳到 10 秒后（休眠唤醒）：最多补 MAX_CATCHUP 次
        let n = t.tick(11_000);
        assert_eq!(n, MAX_CATCHUP, "时钟跳变时不能刷出几百个字符");
        // 之后恢复正常节奏
        let after = t.tick(11_000 + 33);
        assert!(after <= 1, "拉平后应恢复每 33ms 一次");
    }

    #[test]
    fn releasing_stops_the_repeat() {
        let mut t = RepeatTracker::new();
        t.press(0x41, 1000, 250, 33);
        assert!(t.release(0x41), "抬起的正是被跟踪的键");
        assert_eq!(t.tick(2000), 0, "抬起后不再重复");
        assert!(!t.is_active());
    }

    #[test]
    fn pressing_another_key_moves_the_repeat_to_it() {
        let mut t = RepeatTracker::new();
        t.press(0x41, 1000, 250, 33);
        // 按住 A 再按 B：Windows 的行为是 B 接管重复
        assert!(t.press(0x42, 1100, 250, 33));
        assert_eq!(t.current_vk(), Some(0x42));
        // B 的 next_at = 1100 + 250 = 1350，interval 33。
        // tick(1400)：1350 / 1383 两次到期 ⇒ 2 次。
        assert_eq!(t.tick(1400), 2, "重复应属于 B");
    }

    #[test]
    fn releasing_an_untracked_key_does_not_clear_the_current_one() {
        let mut t = RepeatTracker::new();
        t.press(0x41, 1000, 250, 33);
        assert!(!t.release(0x42), "不是当前键");
        assert_eq!(t.current_vk(), Some(0x41), "不该误清");
    }

    #[test]
    fn same_key_pressed_again_is_not_a_new_press() {
        let mut t = RepeatTracker::new();
        assert!(t.press(0x41, 1000, 250, 33));
        assert!(!t.press(0x41, 1010, 250, 33), "同一键的重复按下不算新按下");
    }
}
