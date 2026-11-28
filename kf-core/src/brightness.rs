//! 显示器亮度调节的纯逻辑。
//!
//! # 实测前提（2026-11-28，本机）
//!
//! | 路径 | 结果 |
//! |---|---|
//! | DDC/CI（`dxva2!GetMonitorBrightness`） | ❌ 错误 31 `ERROR_GEN_FAILURE` |
//! | WMI（`root\WMI` → `WmiMonitorBrightnessMethods`） | ✅ 读 100 / 写 70 / 读回 70 |
//!
//! 本机是笔记本内置屏 `NE160WUM-NXA`（BOE），不支持 DDC/CI。
//! 这正是 `ChangeBrightness.ahk:27` 那句用户提示警告的情况：
//! 「如果不起作用，可能是因为使用的显示器没有开启 DDC/CI 功能」。
//!
//! 所以平台层**必须**先试 DDC/CI（外接显示器多数支持，且不依赖 WMI），
//! 失败再回落 WMI —— 与 AHK 的 `try/catch` 顺序一致（`ChangeBrightness.ahk:140-148`）。

/// 亮度调节的步进值。
///
/// 依据 `ChangeBrightness.ahk:162-169` 的按键映射：
///
/// | 键 | 动作 | 步进 |
/// |---|---|---|
/// | `e` | 加 | 10 |
/// | `f` | 加 | 5 |
/// | `d` | 减 | 10 |
/// | `s` | 减 | 5 |
pub const STEP_COARSE: i32 = 10;
pub const STEP_FINE: i32 = 5;

/// 亮度范围（百分比）。
pub const MIN_BRIGHTNESS: i32 = 0;
pub const MAX_BRIGHTNESS: i32 = 100;

/// 加亮度并钳位到 `[0, 100]`。
///
/// 对应 `ChangeBrightness.ahk:98-106`（`IncBrightness`）：
/// AHK 只钳上限（`if val > 100 { val := 100 }`），因为减方向由 `DecBrightness`
/// 单独钳下限。这里统一钳两端，调用方不必关心方向。
pub fn inc(current: i32, step: i32) -> i32 {
    (current + step.abs()).min(MAX_BRIGHTNESS)
}

/// 减亮度并钳位到 `[0, 100]`。
pub fn dec(current: i32, step: i32) -> i32 {
    (current - step.abs()).max(MIN_BRIGHTNESS)
}

/// 切换到下一个显示器（循环）。
///
/// 对应 `ChangeBrightness.ahk:89-95`（`Next`）—— 但 AHK 是**不循环**的：
/// `if (this.currentIndex < this.monCount)`，到头就停。
///
/// 🔴 这里改为**循环**，是有意的行为差异：面板上只有 WR 两个键，
/// 到头停住会让用户以为按键坏了。循环更符合「切换」的直觉。
/// 该差异记录在此，避免被当成 bug 改回去。
pub fn next_monitor(current: usize, count: usize) -> usize {
    if count == 0 {
        return 0;
    }
    (current + 1) % count
}

/// 切换到上一个显示器（循环）。
pub fn prev_monitor(current: usize, count: usize) -> usize {
    if count == 0 {
        return 0;
    }
    (current + count - 1) % count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inc_clamps_at_max() {
        assert_eq!(inc(90, STEP_COARSE), 100);
        assert_eq!(inc(95, STEP_COARSE), 100, "95+10 应钳到 100");
        assert_eq!(inc(100, STEP_FINE), 100, "已满再加仍是 100");
    }

    #[test]
    fn dec_clamps_at_min() {
        assert_eq!(dec(5, STEP_COARSE), 0);
        assert_eq!(dec(3, STEP_FINE), 0, "3-5 应钳到 0");
        assert_eq!(dec(0, STEP_FINE), 0, "已零再减仍是 0");
    }

    #[test]
    fn steps_match_ahk_bindings() {
        // e=+10 f=+5 d=-10 s=-5（ChangeBrightness.ahk:162-169）
        assert_eq!(inc(50, STEP_COARSE), 60);
        assert_eq!(inc(50, STEP_FINE), 55);
        assert_eq!(dec(50, STEP_COARSE), 40);
        assert_eq!(dec(50, STEP_FINE), 45);
    }

    #[test]
    fn negative_step_is_treated_as_magnitude() {
        // 传 -10 给 inc 不应变成减法
        assert_eq!(inc(50, -10), 60);
        assert_eq!(dec(50, -10), 40);
    }

    #[test]
    fn next_monitor_wraps_around() {
        assert_eq!(next_monitor(0, 2), 1);
        assert_eq!(next_monitor(1, 2), 0, "到头应回到第一个");
        assert_eq!(next_monitor(0, 1), 0, "单显示器恒为 0");
    }

    #[test]
    fn prev_monitor_wraps_around() {
        assert_eq!(prev_monitor(1, 2), 0);
        assert_eq!(prev_monitor(0, 2), 1, "在第一个应回到最后一个");
        assert_eq!(prev_monitor(0, 1), 0);
    }

    #[test]
    fn zero_monitors_does_not_divide_by_zero() {
        // 理论上不会发生，但 panic 比返回 0 糟得多
        assert_eq!(next_monitor(0, 0), 0);
        assert_eq!(prev_monitor(0, 0), 0);
    }
}
