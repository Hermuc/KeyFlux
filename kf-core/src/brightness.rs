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
/// # 🔴 有意偏离 AHK —— 且 AHK 原版有越界 bug
///
/// `ChangeBrightness.ahk:89-95` 的 `Next()`：
///
/// ```ahk
/// Next() {
///   if (this.currentIndex < this.monCount) {
///     oldIndex := this.currentIndex
///     this.currentIndex += 1
///     this.changeSelectedMonitor(oldIndex)
///   }
/// }
/// ```
///
/// 两处值得记下来：
///
/// 1. **到头就停**。在最后一个显示器上再按 W 什么也不发生。
///    这里改成循环（取模）：面板只有 WR 两个键，停住会让用户以为按键坏了。
/// 2. **AHK 的条件是错的**。`currentIndex` 从 1 开始，`monCount` 是**数量**；
///    当 `currentIndex == monCount`（已在最后一个）时条件**仍然成立**，
///    于是 `currentIndex` 变成 `monCount + 1` —— 越界。
///    真实后果取决于 `changeSelectedMonitor` 的容错，但它读的是一个不存在的元素。
///
/// 所以「严格照抄」在这里意味着**连越界一起抄**。取模同时解决了这两件事：
/// 索引恒在 `[0, count)` 内，且两个键能遍历全部显示器。
///
/// 契约见 `docs/CONTRACTS.md`（HK-23 条目）。
pub fn next_monitor(current: usize, count: usize) -> usize {
    if count == 0 {
        return 0;
    }
    (current + 1) % count
}

/// 切换到上一个显示器（循环）。
///
/// 与 [`next_monitor`] 对称。AHK 的 `Prev()`（`ChangeBrightness.ahk:77-86`）
/// 用 `if (this.currentIndex > 1)`，所以第一个显示器上再按 R 什么也不发生；
/// 这里同样改为循环，理由见 [`next_monitor`] 的文档。
pub fn prev_monitor(current: usize, count: usize) -> usize {
    if count == 0 {
        return 0;
    }
    (current + count - 1) % count
}

/// 亮度面板上一根滑块的几何。
///
/// 纯数据，不含 Win32 —— 「点在滑块哪个位置」可以在非 Windows 上测。
///
/// 与 `audiosession::SliderGeom` 形状相同但**不复用**：
/// 那个按 `f32`（音频 0.0..=1.0），这个按 `i32` 百分比（亮度 0..=100）。
/// 强行统一会让两边都要做无意义的类型转换。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrightnessSlider {
    /// 滑块左边缘 x（客户区坐标）。
    pub x: i32,
    /// 滑块垂直中心线 y。
    pub y: i32,
    /// 滑块宽度（像素）。
    pub width: i32,
}

impl BrightnessSlider {
    pub fn new(x: i32, y: i32, width: i32) -> Self {
        Self { x, y, width }
    }

    /// 把鼠标 x 换算成亮度百分比（0..=100）。
    ///
    /// 超出滑块范围时夹紧；宽度为 0 时返回 0（防除零）。
    pub fn percent_at(&self, mouse_x: i32) -> i32 {
        if self.width <= 0 {
            return MIN_BRIGHTNESS;
        }
        let rel = (mouse_x - self.x) as f64;
        let pct = (rel / self.width as f64 * 100.0).round() as i32;
        pct.clamp(MIN_BRIGHTNESS, MAX_BRIGHTNESS)
    }

    /// 亮度对应的填充宽度（像素）。
    pub fn fill_width(&self, percent: i32) -> i32 {
        let p = percent.clamp(MIN_BRIGHTNESS, MAX_BRIGHTNESS);
        ((p as f64 / 100.0) * self.width as f64).round() as i32
    }

    /// 鼠标是否落在可拖动区域内（垂直容差 ±10px）。
    pub fn hit(&self, mouse_x: i32, mouse_y: i32) -> bool {
        mouse_x >= self.x && mouse_x <= self.x + self.width && (mouse_y - self.y).abs() <= 10
    }
}

/// 拖动状态机 —— 决定「什么时候真的写 WMI」。
///
/// # 🔴 为什么需要它
///
/// 实测（2026-11-29）：
///
/// | 环节 | 耗时 |
/// |---|---|
/// | `WmiSetBrightness` 本身 | 104 ms |
/// | pwsh 进程启动 | 283 ms |
/// | **单次写入合计** | **~387 ms** |
///
/// 拖动时按帧写入会让面板完全卡住（鼠标动了，亮度几秒后才跟上）。
/// 所以拖动过程**只更新屏幕上的数字**，松手才写。
///
/// 代价：拖动时物理亮度不变，用户看到的是「数字在动、屏幕没变」。
/// 这是有意取舍 —— 交互流畅优先于实时反馈，而松手后立即生效。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DragState {
    /// 是否正在拖动。
    pub dragging: bool,
    /// 拖动中的目标亮度（尚未写入）。
    pub pending: i32,
}

impl DragState {
    /// 开始拖动：记录起点亮度。
    pub fn begin(&mut self, current: i32) {
        self.dragging = true;
        self.pending = current.clamp(MIN_BRIGHTNESS, MAX_BRIGHTNESS);
    }

    /// 拖动中：只更新待写值，不写盘。
    pub fn update(&mut self, percent: i32) {
        if self.dragging {
            self.pending = percent.clamp(MIN_BRIGHTNESS, MAX_BRIGHTNESS);
        }
    }

    /// 结束拖动：返回需要写入的值。
    ///
    /// 返回 `None` 表示「没在拖」或「值没变」—— 两种情况都不该写。
    /// 值没变时跳过写入能省掉一次 387ms 的无谓开销。
    pub fn end(&mut self, original: i32) -> Option<i32> {
        if !self.dragging {
            return None;
        }
        self.dragging = false;
        if self.pending == original {
            None
        } else {
            Some(self.pending)
        }
    }

    /// 取消拖动（例如窗口被关掉）。不写任何值。
    pub fn cancel(&mut self) {
        self.dragging = false;
    }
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

    /// 滑块：鼠标 x 换算成亮度百分比。
    #[test]
    fn slider_maps_x_to_percent() {
        let s = BrightnessSlider::new(20, 100, 400);
        assert_eq!(s.percent_at(20), 0, "左边缘 = 0%");
        assert_eq!(s.percent_at(220), 50, "中点 = 50%");
        assert_eq!(s.percent_at(420), 100, "右边缘 = 100%");
        // 拖到外面要夹紧
        assert_eq!(s.percent_at(0), 0);
        assert_eq!(s.percent_at(999), 100);
    }

    /// 宽度为 0 时不除零。
    #[test]
    fn slider_zero_width_is_safe() {
        let s = BrightnessSlider::new(20, 100, 0);
        assert_eq!(s.percent_at(50), 0);
        assert_eq!(s.fill_width(50), 0);
    }

    /// 填充宽度按百分比算。
    #[test]
    fn slider_fill_width_follows_percent() {
        let s = BrightnessSlider::new(0, 0, 400);
        assert_eq!(s.fill_width(0), 0);
        assert_eq!(s.fill_width(25), 100);
        assert_eq!(s.fill_width(100), 400);
        assert_eq!(s.fill_width(150), 400, "越界夹紧");
        assert_eq!(s.fill_width(-10), 0);
    }

    /// 命中判定带 ±10px 垂直容差。
    #[test]
    fn slider_hit_has_tolerance() {
        let s = BrightnessSlider::new(20, 100, 400);
        assert!(s.hit(200, 100), "正中心命中");
        assert!(s.hit(200, 110), "+10 仍命中");
        assert!(s.hit(200, 90), "-10 仍命中");
        assert!(!s.hit(200, 111), "超出容差不命中");
        assert!(!s.hit(19, 100), "左边缘外不命中");
        assert!(!s.hit(421, 100), "右边缘外不命中");
    }

    /// 🔴 拖动中只更新待写值，不写盘。
    ///
    /// 这是面板不卡的关键：单次 WMI 写入 ~387ms，按帧写会让面板冻住。
    #[test]
    fn drag_updates_pending_without_writing() {
        let mut d = DragState::default();
        d.begin(50);
        assert!(d.dragging);
        assert_eq!(d.pending, 50);

        d.update(70);
        assert_eq!(d.pending, 70, "拖动中只改待写值");
        assert!(d.dragging, "仍在拖动");
    }

    /// 松手后返回要写的值。
    #[test]
    fn drag_end_returns_value_to_write() {
        let mut d = DragState::default();
        d.begin(50);
        d.update(70);
        assert_eq!(d.end(50), Some(70), "值变了 ⇒ 要写");
        assert!(!d.dragging, "松手后不再拖");
    }

    /// 🔴 值没变时**不**返回写入请求。
    ///
    /// 省掉一次 387ms 的无谓开销：用户点了一下滑块但没移动。
    #[test]
    fn drag_end_skips_write_when_unchanged() {
        let mut d = DragState::default();
        d.begin(50);
        d.update(50);
        assert_eq!(d.end(50), None, "值没变不该写");
    }

    /// 没在拖时 `end` 返回 `None`。
    #[test]
    fn drag_end_without_begin_is_none() {
        let mut d = DragState::default();
        assert_eq!(d.end(50), None);
    }

    /// 取消拖动不写任何值。
    #[test]
    fn drag_cancel_discards_pending() {
        let mut d = DragState::default();
        d.begin(50);
        d.update(90);
        d.cancel();
        assert!(!d.dragging);
        assert_eq!(d.end(50), None, "取消后不该再写");
    }

    /// 拖动中越界的值被夹紧。
    #[test]
    fn drag_clamps_out_of_range() {
        let mut d = DragState::default();
        d.begin(50);
        d.update(150);
        assert_eq!(d.pending, 100);
        d.update(-20);
        assert_eq!(d.pending, 0);
    }
}
