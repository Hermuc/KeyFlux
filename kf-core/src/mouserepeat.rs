//! 鼠标长按加速状态机。
//!
//! # 权威语义
//!
//! `bin/lib/core/KeymapManager.ahk:501-514`（`_moveMouse`）：
//!
//! ```ahk
//! MouseMove(directionX * this.single, ...)   ; 第一次：single 像素
//! release := KeyWait(key, this.delay1)       ; 等 delay1（秒）
//! if release { return }
//! while !release {
//!   MouseMove(directionX * this.repeat, ...) ; 之后每次：repeat 像素
//!   release := KeyWait(key, this.delay2)
//! }
//! ```
//!
//! 也就是「先动一大步，等一会儿；没松手就持续小步移动」。
//!
//! `_scrollWheel`（`:516-543`）结构完全相同，只是用 `scrollDelay1/2`。
//!
//! # 为什么必须做成状态机
//!
//! AHK 用 `KeyWait` **阻塞**整个线程。在 Rust 里阻塞会拖死消息泵，
//! 进而让系统判定钩子超时并卸载。所以拆成「按时间推进」的纯状态机。

/// 一次长按会话的参数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RepeatSpec {
    /// 第一次移动的像素（AHK `single`）
    pub first_px: i32,
    /// 后续每次移动的像素（AHK `repeat`）
    pub repeat_px: i32,
    /// 第一次之后等待多久开始重复（毫秒，AHK `delay1` 的 `T` 值）
    pub delay1_ms: u64,
    /// 重复之间的间隔（毫秒，AHK `delay2`）
    pub delay2_ms: u64,
}

/// 长按产生的动作类型。
///
/// 移动和滚动共用同一套时序（首次 → delay1 → 重复 → delay2），
/// 区别只在「每步做什么」（`KeymapManager.ahk:501-543`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldKind {
    /// 相对移动鼠标（`MouseMove`）
    Move { dir: Direction },
    /// 滚轮（`MouseClick("WheelUp", ...)`）。`amount` = `onceLineCount`
    Scroll { dir: ScrollDir, amount: i32 },
}

/// 把鼠标动作映射成「长按要做什么」。
///
/// # 为什么在 core 而不在入口层
///
/// 这是纯映射：只看动作类型与 `onceLineCount`，不碰 Win32、不读配置。
/// 原先住在 `kf-engine/src/main.rs` 的 `hold_kind_of` 里，与
/// `RealHost::new()` 的构造、`cfg.all_actions()` 的遍历混在一起 ——
/// 入口层无法单测，这段纯逻辑也跟着没有覆盖。
///
/// # `None` 的含义
///
/// 该动作不支持长按（单击、双击、移到光标）。调用方据此走普通点击路径，
/// 而不是"长按没反应"。
pub fn hold_kind_for(action: crate::mouse::MouseAction, scroll_amount: i32) -> Option<HoldKind> {
    use crate::mouse::MouseAction;
    Some(match action {
        MouseAction::MoveUp => HoldKind::Move { dir: Direction::UP },
        MouseAction::MoveDown => HoldKind::Move {
            dir: Direction::DOWN,
        },
        MouseAction::MoveLeft => HoldKind::Move {
            dir: Direction::LEFT,
        },
        MouseAction::MoveRight => HoldKind::Move {
            dir: Direction::RIGHT,
        },
        MouseAction::ScrollUp => HoldKind::Scroll {
            dir: ScrollDir::Up,
            amount: scroll_amount,
        },
        MouseAction::ScrollDown => HoldKind::Scroll {
            dir: ScrollDir::Down,
            amount: scroll_amount,
        },
        MouseAction::ScrollLeft => HoldKind::Scroll {
            dir: ScrollDir::Left,
            amount: scroll_amount,
        },
        MouseAction::ScrollRight => HoldKind::Scroll {
            dir: ScrollDir::Right,
            amount: scroll_amount,
        },
        _ => return None,
    })
}

/// 滚动方向（对应 AHK `_scrollWheel` 的 direction 1-4）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollDir {
    Up,
    Down,
    Left,
    Right,
}

/// 移动方向（单位向量，分量取 -1/0/1）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Direction {
    pub x: i32,
    pub y: i32,
}

impl Direction {
    pub const UP: Self = Self { x: 0, y: -1 };
    pub const DOWN: Self = Self { x: 0, y: 1 };
    pub const LEFT: Self = Self { x: -1, y: 0 };
    pub const RIGHT: Self = Self { x: 1, y: 0 };
}

/// 状态机的输出：这一步该做什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveStep {
    /// 移动 (dx, dy)
    Move { dx: i32, dy: i32 },
    /// 滚动（`amount` 次滚轮刻度）
    Scroll { dir: ScrollDir, amount: i32 },
    /// 还不到时候，继续等
    Idle,
}

/// 长按会话。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepeatSession {
    spec: RepeatSpec,
    kind: HoldKind,
    /// 第一次移动是否已发出
    first_done: bool,
    /// 下次允许移动的时刻（毫秒，调用方时钟）
    next_at_ms: u64,
}

impl RepeatSession {
    /// 开始一次会话。`now_ms` 是调用方时钟。
    ///
    /// 第一次移动**立即**发出（对应 AHK 在 `KeyWait` 之前就 `MouseMove`）。
    pub fn start(spec: RepeatSpec, kind: HoldKind, now_ms: u64) -> Self {
        Self {
            spec,
            kind,
            first_done: false,
            next_at_ms: now_ms,
        }
    }

    /// 便捷构造：纯移动。
    pub fn start_move(spec: RepeatSpec, dir: Direction, now_ms: u64) -> Self {
        Self::start(spec, HoldKind::Move { dir }, now_ms)
    }

    /// 推进到 `now_ms`，返回这一步该做什么。
    ///
    /// 调用方应按固定间隔轮询（例如每 5ms），而不是 sleep 到 `next_at_ms`，
    /// 因为同一线程还要处理钩子事件。
    pub fn tick(&mut self, now_ms: u64) -> MoveStep {
        if now_ms < self.next_at_ms {
            return MoveStep::Idle;
        }
        let px = if self.first_done {
            self.spec.repeat_px
        } else {
            self.spec.first_px
        };
        let wait = if self.first_done {
            self.spec.delay2_ms
        } else {
            self.spec.delay1_ms
        };
        self.first_done = true;
        // 用 next_at_ms 累加而非 now_ms + wait：
        // 后者会让每步都多出一个轮询间隔的误差，长按几十次后明显偏慢。
        self.next_at_ms += wait;
        // 若已落后太多（例如系统卡顿），把基准拉到当前时刻，避免爆发式补偿
        if self.next_at_ms < now_ms {
            self.next_at_ms = now_ms + wait;
        }
        match self.kind {
            HoldKind::Move { dir } => MoveStep::Move {
                dx: dir.x * px,
                dy: dir.y * px,
            },
            HoldKind::Scroll { dir, amount } => MoveStep::Scroll { dir, amount },
        }
    }
}

/// 跟踪「按住某个键」的完整生命周期。
///
/// # 为什么单独一层
///
/// [`RepeatSession`] 只知道「时间到了该移动多少」，不知道「哪个键在按住」、
/// 「什么时候该结束」。钩子路径需要后者：按下启动、松开清空。
///
/// 这一层是**纯逻辑**，不碰 Win32，因此可以完整单测。
#[derive(Debug, Default)]
pub struct HoldTracker {
    /// 当前按住的键（鼠标 vk 或键盘 vk）及其会话
    active: Option<(u16, RepeatSession)>,
}

impl HoldTracker {
    pub fn new() -> Self {
        Self { active: None }
    }

    /// 按下 `vk`，开始一次长按。返回**第一次移动**（立即发出）。
    ///
    /// 若已有别的键在按住，直接替换 —— AHK 的 `KeyWait` 也只等当前这一个。
    pub fn press(&mut self, vk: u16, kind: HoldKind, spec: RepeatSpec, now_ms: u64) -> MoveStep {
        let mut sess = RepeatSession::start(spec, kind, now_ms);
        let step = sess.tick(now_ms);
        self.active = Some((vk, sess));
        step
    }

    /// 松开 `vk`。只有松开的键与当前按住的一致才结束会话。
    ///
    /// 🔴 不能无条件清空：用户可能同时按住两个键，
    ///    先松开的那个不该终止另一个的长按。
    pub fn release(&mut self, vk: u16) {
        if matches!(&self.active, Some((held, _)) if *held == vk) {
            self.active = None;
        }
    }

    /// 推进到 `now_ms`。返回该发出的移动（若有）。
    pub fn tick(&mut self, now_ms: u64) -> Option<MoveStep> {
        let (_, sess) = self.active.as_mut()?;
        match sess.tick(now_ms) {
            MoveStep::Idle => None,
            step => Some(step),
        }
    }

    /// 当前是否有键在按住。
    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// 当前按住的键（用于日志/调试）。
    pub fn held(&self) -> Option<u16> {
        self.active.as_ref().map(|(vk, _)| *vk)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 实测生产配置的 fast 档参数（`options.mouse`）。
    fn fast() -> RepeatSpec {
        RepeatSpec {
            first_px: 110,
            repeat_px: 70,
            delay1_ms: 130,
            delay2_ms: 10,
        }
    }

    #[test]
    fn first_move_is_immediate() {
        // AHK 在 KeyWait 之前就 MouseMove，所以 t=0 必须已经动过
        let mut s = RepeatSession::start_move(fast(), Direction::UP, 0);
        assert_eq!(s.tick(0), MoveStep::Move { dx: 0, dy: -110 });
    }

    #[test]
    fn second_move_waits_delay1() {
        let mut s = RepeatSession::start_move(fast(), Direction::UP, 0);
        s.tick(0);
        // delay1 = 130ms，未到
        assert_eq!(s.tick(129), MoveStep::Idle);
        // 到了，用 repeat 像素
        assert_eq!(s.tick(130), MoveStep::Move { dx: 0, dy: -70 });
    }

    #[test]
    fn subsequent_moves_use_delay2() {
        let mut s = RepeatSession::start_move(fast(), Direction::DOWN, 0);
        s.tick(0); // first: 110
        s.tick(130); // repeat: 70, next=140
        assert_eq!(s.tick(139), MoveStep::Idle);
        assert_eq!(s.tick(140), MoveStep::Move { dx: 0, dy: 70 });
        assert_eq!(s.tick(150), MoveStep::Move { dx: 0, dy: 70 });
    }

    #[test]
    fn directions_are_unit_vectors() {
        for (d, want) in [
            (Direction::UP, (0, -110)),
            (Direction::DOWN, (0, 110)),
            (Direction::LEFT, (-110, 0)),
            (Direction::RIGHT, (110, 0)),
        ] {
            let mut s = RepeatSession::start_move(fast(), d, 0);
            assert_eq!(
                s.tick(0),
                MoveStep::Move {
                    dx: want.0,
                    dy: want.1
                },
                "{d:?}"
            );
        }
    }

    #[test]
    fn long_press_accumulates_the_right_distance() {
        // 模拟 1 秒长按：110（首次）+ 后续每 10ms 一个 70
        let mut s = RepeatSession::start_move(fast(), Direction::RIGHT, 0);
        let mut total = 0i32;
        let mut moves = 0;
        for t in 0..=1000u64 {
            if let MoveStep::Move { dx, .. } = s.tick(t) {
                total += dx;
                moves += 1;
            }
        }
        // 首次 110 + 约 87 次 repeat（1000-130 之间每 10ms 一次）
        assert!(moves > 80, "应产生大量重复移动，实际 {moves}");
        assert!(total > 6000, "总位移应远超首次，实际 {total}");
    }

    #[test]
    fn lag_does_not_cause_burst_catchup() {
        // 系统卡顿后一次性补发几十次移动会让鼠标瞬移，必须避免
        let mut s = RepeatSession::start_move(fast(), Direction::UP, 0);
        s.tick(0);
        // 卡了 5 秒才回来
        let step = s.tick(5000);
        assert!(matches!(step, MoveStep::Move { .. }), "应移动一次");
        // 紧接着再 tick，不应继续爆发
        assert_eq!(s.tick(5001), MoveStep::Idle, "不该爆发式补偿");
    }

    #[test]
    fn slow_profile_is_smaller_steps() {
        let slow = RepeatSpec {
            first_px: 10,
            repeat_px: 13,
            delay1_ms: 130,
            delay2_ms: 10,
        };
        let mut s = RepeatSession::start_move(slow, Direction::UP, 0);
        assert_eq!(s.tick(0), MoveStep::Move { dx: 0, dy: -10 });
    }

    // ── HoldTracker ──

    const VK_I: u16 = 0x49;
    const VK_K: u16 = 0x4B;

    #[test]
    fn press_emits_first_move_immediately() {
        let mut t = HoldTracker::new();
        assert_eq!(
            t.press(VK_I, HoldKind::Move { dir: Direction::UP }, fast(), 0),
            MoveStep::Move { dx: 0, dy: -110 }
        );
        assert!(t.is_active());
        assert_eq!(t.held(), Some(VK_I));
    }

    #[test]
    fn tick_before_delay1_is_none() {
        let mut t = HoldTracker::new();
        t.press(VK_I, HoldKind::Move { dir: Direction::UP }, fast(), 0);
        assert_eq!(t.tick(100), None);
    }

    #[test]
    fn tick_after_delay1_returns_repeat_move() {
        let mut t = HoldTracker::new();
        t.press(VK_I, HoldKind::Move { dir: Direction::UP }, fast(), 0);
        assert_eq!(t.tick(130), Some(MoveStep::Move { dx: 0, dy: -70 }));
    }

    #[test]
    fn release_stops_the_session() {
        let mut t = HoldTracker::new();
        t.press(VK_I, HoldKind::Move { dir: Direction::UP }, fast(), 0);
        t.release(VK_I);
        assert!(!t.is_active());
        assert_eq!(t.tick(500), None, "松开后不该再移动");
    }

    #[test]
    fn releasing_a_different_key_does_not_stop_the_hold() {
        // 🔴 用户可能同时按住两个键，先松开的那个不该终止另一个
        let mut t = HoldTracker::new();
        t.press(VK_I, HoldKind::Move { dir: Direction::UP }, fast(), 0);
        t.release(VK_K);
        assert!(t.is_active(), "松开别的键不该终止长按");
        assert_eq!(t.held(), Some(VK_I));
    }

    #[test]
    fn pressing_another_key_replaces_the_session() {
        let mut t = HoldTracker::new();
        t.press(VK_I, HoldKind::Move { dir: Direction::UP }, fast(), 0);
        assert_eq!(
            t.press(
                VK_K,
                HoldKind::Move {
                    dir: Direction::DOWN
                },
                fast(),
                200
            ),
            MoveStep::Move { dx: 0, dy: 110 }
        );
        assert_eq!(t.held(), Some(VK_K), "新按的键接管");
    }

    #[test]
    fn tick_without_press_is_none() {
        let mut t = HoldTracker::new();
        assert_eq!(t.tick(0), None);
        assert_eq!(t.tick(1000), None);
    }

    #[test]
    fn full_hold_then_release_produces_moves_then_stops() {
        let mut t = HoldTracker::new();
        t.press(
            VK_I,
            HoldKind::Move {
                dir: Direction::RIGHT,
            },
            fast(),
            0,
        );
        let mut moves = 0;
        for ms in 0..=300u64 {
            if t.tick(ms).is_some() {
                moves += 1;
            }
        }
        assert!(moves > 10, "300ms 内应有多次移动，实际 {moves}");
        t.release(VK_I);
        let mut after = 0;
        for ms in 301..=600u64 {
            if t.tick(ms).is_some() {
                after += 1;
            }
        }
        assert_eq!(after, 0, "松开后不该再有任何移动");
    }
    // ── 滚动 ──

    /// 实测生产配置 `options.scroll`：delay1=0.2s delay2=0.03s onceLineCount=1。
    fn scroll_spec() -> RepeatSpec {
        RepeatSpec {
            first_px: 0,
            repeat_px: 0,
            delay1_ms: 200,
            delay2_ms: 30,
        }
    }

    #[test]
    fn scroll_first_step_is_immediate() {
        let mut t = HoldTracker::new();
        assert_eq!(
            t.press(
                VK_I,
                HoldKind::Scroll {
                    dir: ScrollDir::Down,
                    amount: 1
                },
                scroll_spec(),
                0
            ),
            MoveStep::Scroll {
                dir: ScrollDir::Down,
                amount: 1
            }
        );
    }

    #[test]
    fn scroll_repeats_after_delay1() {
        let mut t = HoldTracker::new();
        t.press(
            VK_I,
            HoldKind::Scroll {
                dir: ScrollDir::Up,
                amount: 3,
            },
            scroll_spec(),
            0,
        );
        assert_eq!(t.tick(199), None);
        assert_eq!(
            t.tick(200),
            Some(MoveStep::Scroll {
                dir: ScrollDir::Up,
                amount: 3
            })
        );
    }

    #[test]
    fn scroll_uses_its_own_delays_not_the_mouse_ones() {
        // 🔴 滚动是 delay1=200 delay2=30，鼠标是 130/10。
        //    若误用鼠标参数，下面 130ms 就会触发，测试会红。
        let mut t = HoldTracker::new();
        t.press(
            VK_I,
            HoldKind::Scroll {
                dir: ScrollDir::Right,
                amount: 1,
            },
            scroll_spec(),
            0,
        );
        assert_eq!(t.tick(130), None, "滚动不该在 130ms 就重复");
    }

    // ---- hold_kind_for：纯映射（从 kf-engine/main.rs 下沉）----

    /// 四个移动方向都映射到对应的 `HoldKind::Move`。
    #[test]
    fn hold_kind_maps_all_four_move_directions() {
        use crate::mouse::MouseAction;
        let cases = [
            (MouseAction::MoveUp, Direction::UP),
            (MouseAction::MoveDown, Direction::DOWN),
            (MouseAction::MoveLeft, Direction::LEFT),
            (MouseAction::MoveRight, Direction::RIGHT),
        ];
        for (action, dir) in cases {
            assert_eq!(
                hold_kind_for(action, 3),
                Some(HoldKind::Move { dir }),
                "{action:?} 应映射为 Move"
            );
        }
    }

    /// 四个滚动方向都映射到 `HoldKind::Scroll`，且 `amount` 原样透传。
    ///
    /// 🔴 `amount` 来自配置 `onceLineCount`，不是常量 —— 漏传会让
    ///    「滚一次多少行」回落到某个默认值，用户改设置不生效。
    #[test]
    fn hold_kind_passes_scroll_amount_through() {
        use crate::mouse::MouseAction;
        let cases = [
            (MouseAction::ScrollUp, ScrollDir::Up),
            (MouseAction::ScrollDown, ScrollDir::Down),
            (MouseAction::ScrollLeft, ScrollDir::Left),
            (MouseAction::ScrollRight, ScrollDir::Right),
        ];
        for (action, dir) in cases {
            assert_eq!(
                hold_kind_for(action, 7),
                Some(HoldKind::Scroll { dir, amount: 7 }),
                "{action:?} 应映射为 Scroll 且带上 amount"
            );
        }
    }

    /// 不支持长按的动作返回 `None`（而不是某个默认方向）。
    ///
    /// 返回 `Some` 会让调用方误以为「长按这个键会移动鼠标」，
    /// 而用户实际按的是单击。
    #[test]
    fn hold_kind_returns_none_for_non_hold_actions() {
        use crate::mouse::MouseAction;
        for action in [
            MouseAction::LeftClick,
            MouseAction::RightClick,
            MouseAction::MiddleClick,
            MouseAction::LeftButtonDown,
            MouseAction::MoveToCaret,
        ] {
            assert_eq!(hold_kind_for(action, 3), None, "{action:?} 不支持长按");
        }
    }
}
