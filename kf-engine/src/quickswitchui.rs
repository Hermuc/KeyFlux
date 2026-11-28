//! QuickSwitch 浮层 UI（外三层之「浮层」层）。
//!
//! # 职责边界（`QuickSwitchUI.ahk:7-16`）
//!
//! 入参 = 候选数组 + 锚点矩形 + 模式；
//! 唯一出参 = 回调 `on_pick(path)` / `on_toggle_history()`。
//!
//! 本层**不读对话框、不判断闸门、不发键、不持有对话框句柄**。
//!
//! # 为什么「不激活」是硬要求
//!
//! 浮层用 `WS_EX_NOACTIVATE` 显示。显示后**对话框保持前台**，
//! 用户在文件名框里的键入全部落入对话框 —— 这样用户可以在浮层显示时继续打字。
//!
//! 反过来（浮层抢焦点）会让用户打一半的文件名跑进浮层，是灾难。
//!
//! # 当前进度
//!
//! 锚点几何已完整移植并有 11 个测试。窗口渲染层待接（需要 `WS_EX_NOACTIVATE` +
//! 自绘列表，与 `menusurface` 同款做法）。

#![allow(dead_code)]

// ── 浮层锚点几何 ─────────────────────────────────────────────
//
// 这一部分是**纯计算**：给定对话框矩形与显示器工作区，算出浮层该放哪。
// 不含任何 Win32 句柄，因此可以脱离窗口测试。
//
// 对应 `QuickSwitchUI.ahk:84-153` 的 `QSUIAnchorRect`。

/// 对话框矩形（屏幕坐标）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// 浮层放置位置。
///
/// 优先级顺序就是枚举顺序 —— 越靠前越优先（`QuickSwitchUI.ahk:82`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// 对话框右侧。首选，因为不遮挡对话框内容。
    Right,
    /// 对话框下方。
    Below,
    /// 对话框上方。
    Above,
    /// 兜底：覆盖标题栏区域，且**降为 4 行**。
    ///
    /// 只在三种方向都放不下时使用。降行数是必须的 ——
    /// 否则浮层会盖住地址栏/文件列表/文件名框，用户没法操作对话框。
    Fallback,
}

impl Placement {
    pub fn name(self) -> &'static str {
        match self {
            Self::Right => "right",
            Self::Below => "below",
            Self::Above => "above",
            Self::Fallback => "fallback",
        }
    }
}

/// 浮层几何参数。
///
/// 默认值来自 `QuickSwitchUI.ahk:28-29`、`:90-96`。
#[derive(Debug, Clone, Copy)]
pub struct LayoutSpec {
    /// 默认行数。
    pub rows: i32,
    /// 空间不足时的行数。
    pub rows_compact: i32,
    /// 与对话框的间距。
    pub gap: i32,
    /// 期望宽度。
    pub want_w: i32,
    /// 最小可接受宽度。
    pub min_w: i32,
    /// 单行高度。
    pub row_h: i32,
    /// 标题栏 + 按钮区的固定高度。
    pub chrome_h: i32,
    /// 高度下限（低于这个就没法用了）。
    pub min_h: i32,
}

impl Default for LayoutSpec {
    fn default() -> Self {
        Self {
            rows: 8,
            rows_compact: 4,
            gap: 8,
            want_w: 420,
            min_w: 240,
            row_h: 22,
            chrome_h: 44,
            min_h: 80,
        }
    }
}

/// 算出的浮层矩形。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PanelRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    /// 这个尺寸下能放几行。
    pub rows: i32,
    pub placement: Placement,
}

/// 计算浮层位置。
///
/// `work` 是目标显示器的工作区（已排除任务栏）。
///
/// # 为什么右侧优先
///
/// 对话框的主要操作区在中间和底部（文件列表、文件名框、按钮）。
/// 右侧通常是空的，不遮挡任何东西。
pub fn anchor_rect(dlg: Rect, work: Rect, spec: LayoutSpec) -> PanelRect {
    let panel_h = spec.chrome_h + spec.rows * spec.row_h;

    // ① 右侧。
    let rx = dlg.x + dlg.w + spec.gap;
    if rx + spec.min_w <= work.x + work.w {
        let aw = spec.want_w.min(work.x + work.w - rx - spec.gap);
        let ah = panel_h.min(work.y + work.h - dlg.y - spec.gap);
        return PanelRect {
            x: rx,
            y: dlg.y,
            w: aw,
            h: ah.max(spec.min_h),
            rows: spec.rows,
            placement: Placement::Right,
        };
    }

    // ② 下方。
    let by = dlg.y + dlg.h + spec.gap;
    if by + spec.min_h <= work.y + work.h {
        let aw = dlg.w.min(spec.want_w);
        let ah = panel_h.min(work.y + work.h - by - spec.gap);
        return PanelRect {
            x: dlg.x,
            y: by,
            w: aw,
            h: ah.max(spec.min_h),
            rows: spec.rows,
            placement: Placement::Below,
        };
    }

    // ③ 上方。
    let ay = dlg.y - spec.gap - panel_h;
    if ay >= work.y {
        return PanelRect {
            x: dlg.x,
            y: ay,
            w: dlg.w.min(spec.want_w),
            h: panel_h,
            rows: spec.rows,
            placement: Placement::Above,
        };
    }

    // ④ 兜底：压到工作区顶部，**降为 4 行**。
    let rows = spec.rows_compact;
    let compact_h = spec.chrome_h + rows * spec.row_h;
    let fy = dlg.y.max(work.y);
    let aw = dlg.w.min(spec.want_w);
    let ah = compact_h.min(work.y + work.h - fy - spec.gap);
    PanelRect {
        x: dlg.x,
        y: fy,
        w: aw,
        h: ah.max(spec.min_h),
        rows,
        placement: Placement::Fallback,
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    /// 1920×1080 屏幕、任务栏 40px 的典型工作区。
    fn work() -> Rect {
        Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1040,
        }
    }

    /// 居中的 800×600 文件对话框。
    fn dlg() -> Rect {
        Rect {
            x: 560,
            y: 220,
            w: 800,
            h: 600,
        }
    }

    #[test]
    fn prefers_right_side() {
        let r = anchor_rect(dlg(), work(), LayoutSpec::default());
        assert_eq!(r.placement, Placement::Right);
        assert_eq!(r.x, 560 + 800 + 8, "紧贴对话框右侧 + gap");
        assert_eq!(r.y, dlg().y, "与对话框顶部对齐");
    }

    #[test]
    fn right_side_width_is_capped_by_want_w() {
        let r = anchor_rect(dlg(), work(), LayoutSpec::default());
        assert_eq!(r.w, 420, "右侧空间够，用期望宽度");
    }

    #[test]
    fn right_side_width_shrinks_when_space_is_tight() {
        // 对话框右边缘距屏幕只剩 300px —— 比 want_w(420) 小但够 min_w(240)。
        let d = Rect {
            x: 400,
            y: 100,
            w: 1200,
            h: 400,
        };
        let r = anchor_rect(d, work(), LayoutSpec::default());
        assert_eq!(r.placement, Placement::Right);
        assert!(r.w < 420, "空间不足要收缩，实际 {}", r.w);
        assert!(r.w >= 240, "但不能小于 min_w，实际 {}", r.w);
    }

    #[test]
    fn falls_below_when_right_is_too_narrow() {
        // 对话框几乎占满宽度 —— 右侧放不下 min_w。
        let d = Rect {
            x: 0,
            y: 100,
            w: 1700,
            h: 300,
        };
        let r = anchor_rect(d, work(), LayoutSpec::default());
        assert_eq!(r.placement, Placement::Below);
        assert_eq!(r.y, 100 + 300 + 8);
    }

    #[test]
    fn falls_above_when_bottom_is_full() {
        // 对话框占满宽度且贴近底部 —— 右侧与下方都不行。
        let d = Rect {
            x: 0,
            y: 500,
            w: 1700,
            h: 500,
        };
        let r = anchor_rect(d, work(), LayoutSpec::default());
        assert_eq!(r.placement, Placement::Above);
        assert!(
            r.y + r.h <= 500,
            "必须在对话框上方，实际 y={} h={}",
            r.y,
            r.h
        );
    }

    #[test]
    fn fallback_uses_compact_rows() {
        // 对话框撑满整个工作区 —— 三面都没空间。
        let d = Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1040,
        };
        let r = anchor_rect(d, work(), LayoutSpec::default());
        assert_eq!(r.placement, Placement::Fallback);
        assert_eq!(r.rows, 4, "兜底必须降为 4 行，否则盖住对话框内容");
    }

    #[test]
    fn height_never_below_minimum() {
        // 极端：对话框顶部贴着工作区顶部，且右侧够宽。
        let d = Rect {
            x: 0,
            y: 0,
            w: 800,
            h: 1040,
        };
        let r = anchor_rect(d, work(), LayoutSpec::default());
        assert!(r.h >= 80, "高度不得低于 min_h，实际 {}", r.h);
    }

    #[test]
    fn panel_stays_within_work_area() {
        let r = anchor_rect(dlg(), work(), LayoutSpec::default());
        assert!(r.x >= 0 && r.y >= 0);
        assert!(r.x + r.w <= 1920, "不得超出右边界");
        assert!(r.y + r.h <= 1040, "不得超出下边界");
    }

    #[test]
    fn negative_origin_work_area_is_respected() {
        // 多显示器：副屏可能在负坐标。
        let w = Rect {
            x: -1920,
            y: 0,
            w: 1920,
            h: 1040,
        };
        let d = Rect {
            x: -1500,
            y: 200,
            w: 800,
            h: 600,
        };
        let r = anchor_rect(d, w, LayoutSpec::default());
        assert_eq!(r.placement, Placement::Right);
        assert!(r.x + r.w <= 0, "不得越过副屏右边界（x=0 是主屏起点）");
    }

    #[test]
    fn zero_size_dialog_still_produces_valid_rect() {
        // 防御：取不到对话框矩形时（全 0）不能算出负尺寸。
        let d = Rect {
            x: 0,
            y: 0,
            w: 0,
            h: 0,
        };
        let r = anchor_rect(d, work(), LayoutSpec::default());
        assert!(r.w > 0, "宽度必须为正");
        assert!(r.h >= 80, "高度必须 >= min_h");
    }

    #[test]
    fn every_placement_is_reachable() {
        // 四个分支都要能被真实输入触发，否则就是死代码。
        let cases = [
            (
                Rect {
                    x: 560,
                    y: 220,
                    w: 800,
                    h: 600,
                },
                Placement::Right,
            ),
            (
                Rect {
                    x: 0,
                    y: 100,
                    w: 1700,
                    h: 300,
                },
                Placement::Below,
            ),
            (
                Rect {
                    x: 0,
                    y: 500,
                    w: 1700,
                    h: 500,
                },
                Placement::Above,
            ),
            (
                Rect {
                    x: 0,
                    y: 0,
                    w: 1920,
                    h: 1040,
                },
                Placement::Fallback,
            ),
        ];
        for (d, want) in cases {
            assert_eq!(
                anchor_rect(d, work(), LayoutSpec::default()).placement,
                want
            );
        }
    }
}
