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

/// 状态机的输出：这一步该移动多少。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveStep {
    /// 移动 (dx, dy)
    Move { dx: i32, dy: i32 },
    /// 还不到时候，继续等
    Idle,
}

/// 长按会话。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepeatSession {
    spec: RepeatSpec,
    dir: Direction,
    /// 第一次移动是否已发出
    first_done: bool,
    /// 下次允许移动的时刻（毫秒，调用方时钟）
    next_at_ms: u64,
}

impl RepeatSession {
    /// 开始一次会话。`now_ms` 是调用方时钟。
    ///
    /// 第一次移动**立即**发出（对应 AHK 在 `KeyWait` 之前就 `MouseMove`）。
    pub fn start(spec: RepeatSpec, dir: Direction, now_ms: u64) -> Self {
        Self {
            spec,
            dir,
            first_done: false,
            next_at_ms: now_ms,
        }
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
        MoveStep::Move {
            dx: self.dir.x * px,
            dy: self.dir.y * px,
        }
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
        let mut s = RepeatSession::start(fast(), Direction::UP, 0);
        assert_eq!(s.tick(0), MoveStep::Move { dx: 0, dy: -110 });
    }

    #[test]
    fn second_move_waits_delay1() {
        let mut s = RepeatSession::start(fast(), Direction::UP, 0);
        s.tick(0);
        // delay1 = 130ms，未到
        assert_eq!(s.tick(129), MoveStep::Idle);
        // 到了，用 repeat 像素
        assert_eq!(s.tick(130), MoveStep::Move { dx: 0, dy: -70 });
    }

    #[test]
    fn subsequent_moves_use_delay2() {
        let mut s = RepeatSession::start(fast(), Direction::DOWN, 0);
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
            let mut s = RepeatSession::start(fast(), d, 0);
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
        let mut s = RepeatSession::start(fast(), Direction::RIGHT, 0);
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
        let mut s = RepeatSession::start(fast(), Direction::UP, 0);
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
        let mut s = RepeatSession::start(slow, Direction::UP, 0);
        assert_eq!(s.tick(0), MoveStep::Move { dx: 0, dy: -10 });
    }
}
