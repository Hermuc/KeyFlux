//! 鼠标平滑移动的纯逻辑（T4-06）。
//!
//! # 对应 AHK
//!
//! `type4_mouse.ahk:17-27`：
//! ```ahk
//! MoveMouseToCaret() {
//!   GetCaretPos(&x, &y)
//!   if (StrLen(x) | StrLen(y)) {
//!     SendMode("Event")
//!     CoordMode("Mouse", "Screen")
//!     MouseMove(x, y, 100)      ; ← 100ms 平滑
//!   } else {
//!     MouseToActiveWindowCenter()
//!   }
//! }
//! ```
//!
//! # AHK 的 `MouseMove(x, y, speed)` 到底做了什么
//!
//! 第三个参数是**速度**（0 = 立即，1..=100 = 从慢到快），不是时长。
//! AHK 内部换算成「分多少步、每步之间睡多久」：
//!
//! ```text
//! 速度 100  →  约 2ms/步
//! 速度 50   →  约 10ms/步
//! 速度 0    →  不分步，一次 SetCursorPos
//! ```
//!
//! 而**步数**由距离决定：AHK 每步移动约 10 像素。
//!
//! 所以 `MouseMove(x, y, 100)` 在 1000 像素的距离上大约是：
//! 100 步 × 2ms = 200ms。
//!
//! # 这里为什么不用「步数固定」而是「步长固定」
//!
//! 审计建议「分 6~8 帧插值」。但固定帧数有个问题：
//! 距离 20px 时 8 帧 = 每帧 2.5px（看不出移动，纯浪费）；
//! 距离 2000px 时 8 帧 = 每帧 250px（一样是跳，只是跳 8 次）。
//!
//! 按**步长**算（每步 ≤ `STEP_PX`）能让视觉速度恒定 —— 这正是 AHK 的做法。
//! 同时给步数上限，避免超长距离把主循环卡住。

/// 每步最大移动像素。
///
/// AHK 内部按约 10 像素一步。取 10 与之对齐。
pub const STEP_PX: i32 = 10;

/// 步数上限。
///
/// 1920 宽的屏幕上斜穿约 2200px ⇒ 220 步。
/// 上限 200 步覆盖绝大多数场景，同时保证：
/// 200 × `STEP_DELAY_MS` = 600ms 是用户能忍受的最长阻塞。
/// 超过上限时自动放大步长（宁可粗一点，也不卡 2 秒）。
pub const MAX_STEPS: i32 = 200;

/// 每步之间的间隔（毫秒）。
///
/// 取 3ms：200 步 × 3ms = 600ms，与 `MAX_STEPS` 的注释一致。
/// 不用 2ms 是因为 Windows 的 `Sleep` 精度约 1~15ms，
/// 太小的值会被系统抬到 15ms ⇒ 200 步变 3 秒。
pub const STEP_DELAY_MS: u64 = 3;

/// 一次平滑移动的规划。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovePlan {
    /// 每一步的绝对坐标（含终点）。
    ///
    /// 用绝对坐标而不是相对位移：相对位移会累积舍入误差，
    /// 200 步之后可能偏离终点十几像素。
    pub points: Vec<(i32, i32)>,
    /// 每步间隔（毫秒）。
    pub delay_ms: u64,
}

impl MovePlan {
    /// 步数（等于 `points.len()`）。
    pub fn steps(&self) -> usize {
        self.points.len()
    }

    /// 预计总耗时（毫秒）。
    ///
    /// 第一步立即发出，所以是 `(steps - 1) × delay`。
    pub fn total_ms(&self) -> u64 {
        (self.points.len().saturating_sub(1) as u64) * self.delay_ms
    }
}

/// 规划一条从 `from` 到 `to` 的平滑移动。
///
/// # 返回值
///
/// 起终点相同时返回**空计划**（`points` 为空）—— 调用方据此跳过整段移动。
/// 这不是优化，是正确性：原地「移动」200 次会让光标闪一下。
///
/// # 为什么最后一点强制等于 `to`
///
/// 按步长切分后，最后一段可能不足 `STEP_PX`。
/// 若按比例取整，`to` 可能差 1px —— 而「移到光标位置」差 1px
/// 在细小的输入框里就是「没对准」。所以终点显式覆盖。
pub fn plan_move(from: (i32, i32), to: (i32, i32)) -> MovePlan {
    let (x0, y0) = from;
    let (x1, y1) = to;

    if x0 == x1 && y0 == y1 {
        return MovePlan {
            points: Vec::new(),
            delay_ms: STEP_DELAY_MS,
        };
    }

    let dx = (x1 - x0) as f64;
    let dy = (y1 - y0) as f64;
    let dist = (dx * dx + dy * dy).sqrt();

    // 按步长算步数，然后夹到 `1..=MAX_STEPS`：
    //   · 下界 1 —— 距离极短时也要走一步，否则后面除零；
    //   · 上界 MAX_STEPS —— 超长距离放大步长，而不是无限延长阻塞。
    let steps = ((dist / STEP_PX as f64).ceil() as i32).clamp(1, MAX_STEPS);

    let mut points = Vec::with_capacity(steps as usize);
    for i in 1..=steps {
        let t = i as f64 / steps as f64;
        // 四舍五入而不是截断：截断会让整条路径系统性地偏向左上。
        points.push((
            (x0 as f64 + dx * t).round() as i32,
            (y0 as f64 + dy * t).round() as i32,
        ));
    }
    // 终点精确覆盖，消除累计舍入。
    if let Some(last) = points.last_mut() {
        *last = (x1, y1);
    }

    MovePlan {
        points,
        delay_ms: STEP_DELAY_MS,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 起终点相同时返回空计划。
    ///
    /// 原地「移动」200 次会让光标闪一下，所以必须短路。
    #[test]
    fn same_point_yields_empty_plan() {
        let p = plan_move((100, 200), (100, 200));
        assert!(p.points.is_empty());
        assert_eq!(p.steps(), 0);
        assert_eq!(p.total_ms(), 0);
    }

    /// 终点必须精确等于目标。
    ///
    /// 「移到光标位置」差 1px 在细小输入框里就是没对准。
    #[test]
    fn last_point_equals_target_exactly() {
        for (to_x, to_y) in [(137, 251), (1000, 1000), (1, 999), (1919, 0)] {
            let p = plan_move((0, 0), (to_x, to_y));
            assert_eq!(
                *p.points.last().unwrap(),
                (to_x, to_y),
                "终点必须是 {to_x},{to_y}"
            );
        }
    }

    /// 路径单调：每一点的 x 都不小于前一点（向右移动时）。
    ///
    /// 插值算错方向会走出「先退再进」的折线，视觉上像抽搐。
    #[test]
    fn path_is_monotonic() {
        let p = plan_move((0, 0), (500, 300));
        let mut prev = (0, 0);
        for &(x, y) in &p.points {
            assert!(x >= prev.0, "x 应单调不减：{prev:?} -> {x}");
            assert!(y >= prev.1, "y 应单调不减：{prev:?} -> {y}");
            prev = (x, y);
        }
    }

    /// 步长不超过 `STEP_PX`（向上取整，所以每步 ≤ STEP_PX + 1）。
    ///
    /// 这保证视觉速度恒定 —— 距离长短不影响「看起来多快」。
    #[test]
    fn step_length_bounded() {
        let p = plan_move((0, 0), (300, 400)); // 距离 500
        let mut prev = (0, 0);
        for &(x, y) in &p.points {
            let d = (((x - prev.0).pow(2) + (y - prev.1).pow(2)) as f64).sqrt();
            assert!(d <= STEP_PX as f64 + 1.0, "单步 {d:.1}px 超过上限");
            prev = (x, y);
        }
    }

    /// 短距离只走 1~2 步，不该铺满 200 步。
    ///
    /// 这是「按步长」而非「固定帧数」的意义：
    /// 20px 走 8 帧每帧 2.5px，用户根本看不出移动，纯浪费。
    #[test]
    fn short_distance_uses_few_steps() {
        let p = plan_move((0, 0), (20, 0));
        assert!(p.steps() <= 2, "20px 应只需 1~2 步，实际 {}", p.steps());
    }

    /// 超长距离被 `MAX_STEPS` 截断，而不是无限延长阻塞。
    #[test]
    fn long_distance_is_capped() {
        let p = plan_move((0, 0), (100_000, 0));
        assert_eq!(p.steps(), MAX_STEPS as usize);
        assert_eq!(p.total_ms(), (MAX_STEPS as u64 - 1) * STEP_DELAY_MS);
    }

    /// 总耗时不失控：最长一次移动应在一秒内。
    ///
    /// 主循环被阻塞太久会让热键整体变卡。
    #[test]
    fn worst_case_total_under_one_second() {
        let p = plan_move((0, 0), (100_000, 0));
        assert!(p.total_ms() < 1000, "最长移动 {}ms 太久了", p.total_ms());
    }

    /// 负方向（向左上）也要正确。
    #[test]
    fn negative_direction_works() {
        let p = plan_move((500, 500), (100, 200));
        assert_eq!(*p.points.last().unwrap(), (100, 200));
        let mut prev = (500, 500);
        for &(x, y) in &p.points {
            assert!(x <= prev.0 && y <= prev.1, "应单调不增");
            prev = (x, y);
        }
    }

    /// 只有一轴变化（水平移动）时另一轴保持不变。
    #[test]
    fn horizontal_move_keeps_y() {
        let p = plan_move((0, 300), (100, 300));
        for &(_, y) in &p.points {
            assert_eq!(y, 300, "纯水平移动不该改变 y");
        }
    }

    /// 计划里不含起点（起点已经在那儿了）。
    #[test]
    fn plan_excludes_start_point() {
        let p = plan_move((50, 50), (150, 50));
        assert!(!p.points.contains(&(50, 50)), "不该把起点放进路径");
    }
}
