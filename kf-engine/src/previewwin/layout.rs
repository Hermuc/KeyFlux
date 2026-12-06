//! 预览窗几何（纯逻辑，可单测）。
//!
//! # 为什么单独一个文件
//!
//! 「贴命令框右侧」这件事在旧 QuickLook 方案里是个大坑：位置被第三方
//! 覆盖、Switch 后漂移。自建窗把几何算成纯函数，可以单测穷举边界。
//!
//! 相关教训见 `docs/PREVIEW-DEFECT-AND-FIX.md` 附录 B。

/// 屏幕工作区（不含任务栏），物理像素。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenArea {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// 算出的窗口矩形。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// 命令框与预览窗之间的间隙。
pub const GAP: i32 = 8;
/// 距屏幕边缘的最小距离。
pub const SCREEN_MARGIN: i32 = 8;
/// 预览窗最小宽度。
pub const MIN_W: i32 = 320;
/// 预览窗最小高度。
pub const MIN_H: i32 = 240;

/// 按「命令框右侧优先」算预览窗位置。
///
/// # 规则
///
/// 1. 右侧空间 ≥ `MIN_W` → 放右侧，宽度取 `min(可用, 期望)`
/// 2. 否则左侧空间 ≥ `MIN_W` → 放左侧
/// 3. 两侧都不够 → 放右侧，宽度压到可用（但不小于屏幕允许的最小值）
///
/// 高度始终与命令框顶对齐，且不超出工作区底部。
pub fn place_beside_box(
    box_rect: (i32, i32, i32, i32),
    screen: ScreenArea,
    want_w: i32,
    want_h: i32,
) -> Placement {
    let (bl, bt, br, _bb) = box_rect;
    let screen_right = screen.x + screen.w;
    let screen_bottom = screen.y + screen.h;

    let right_avail = screen_right - SCREEN_MARGIN - (br + GAP);
    let left_avail = (bl - GAP) - (screen.x + SCREEN_MARGIN);

    let on_right = right_avail >= MIN_W;
    let avail_w = if on_right { right_avail } else { left_avail };

    // 宽度：期望值优先，但不超出可用空间，也不低于 MIN_W（可用够时）
    let want_w = if want_w > 0 { want_w } else { avail_w };
    let w = if avail_w >= MIN_W {
        want_w.min(avail_w).max(MIN_W)
    } else {
        // 可用空间连 MIN_W 都放不下：取可用（不小于 1）
        avail_w.max(1)
    };

    // 高度：与命令框顶对齐，不超过工作区底部
    let max_h = screen_bottom - SCREEN_MARGIN - bt;
    let want_h = if want_h > 0 { want_h } else { max_h };
    let h = want_h.min(max_h).max(MIN_H.min(max_h).max(1));

    let x = if on_right {
        br + GAP
    } else if left_avail >= MIN_W {
        bl - GAP - w
    } else {
        br + GAP
    };

    Placement { x, y: bt, w, h }
}

/// 可见行数（给定窗口高度）。
pub fn visible_lines(win_h: i32, header_h: i32, pad: i32, line_h: i32) -> usize {
    let usable = win_h - header_h - pad * 2;
    if usable <= 0 || line_h <= 0 {
        return 0;
    }
    (usable / line_h) as usize
}

/// 把 `first` 夹到合法范围。
pub fn clamp_first(first: usize, total: usize, visible: usize) -> usize {
    if total <= visible {
        0
    } else {
        first.min(total - visible)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen() -> ScreenArea {
        // 实测值：1920x1200
        ScreenArea {
            x: 0,
            y: 0,
            w: 1920,
            h: 1200,
        }
    }

    /// 命令框实测矩形 (497,300)-(1422,500)。
    fn box_rect() -> (i32, i32, i32, i32) {
        (497, 300, 1422, 500)
    }

    #[test]
    fn places_on_right_when_room() {
        let p = place_beside_box(box_rect(), screen(), 482, 792);
        assert_eq!(p.x, 1422 + GAP, "应贴命令框右缘 + GAP");
        assert_eq!(p.y, 300, "顶与命令框对齐");
        assert!(p.w >= MIN_W && p.h > 0);
    }

    /// 回归：旧 QuickLook 方案的窗口会漂到屏幕中央 / 贴屏幕右缘。
    /// 自建窗必须始终在命令框右侧。
    #[test]
    fn always_right_of_box() {
        let p = place_beside_box(box_rect(), screen(), 1002, 792);
        assert!(p.x > 1422, "预览窗必须在命令框右侧（x={}）", p.x);
        assert!(
            p.x + p.w <= 1920 - SCREEN_MARGIN,
            "右缘不能超出工作区（right={}）",
            p.x + p.w
        );
    }

    #[test]
    fn falls_back_to_left_when_tight_right() {
        // 命令框贴到屏幕右边
        let p = place_beside_box((1200, 300, 1900, 500), screen(), 0, 0);
        assert!(p.x < 1200, "右侧放不下应退到左侧（x={}）", p.x);
    }

    #[test]
    fn height_clamped_to_work_area() {
        let p = place_beside_box(box_rect(), screen(), 400, 99999);
        assert!(p.y + p.h <= 1200 - SCREEN_MARGIN, "高度必须收进工作区");
    }

    #[test]
    fn width_never_below_min_when_room() {
        let p = place_beside_box(box_rect(), screen(), 10, 400);
        assert!(
            p.w >= MIN_W,
            "可用空间够时宽度不应低于 MIN_W（实际 {}）",
            p.w
        );
    }

    #[test]
    fn deterministic_for_same_input() {
        let a = place_beside_box(box_rect(), screen(), 482, 792);
        let b = place_beside_box(box_rect(), screen(), 482, 792);
        assert_eq!(a, b, "同输入必须同输出");
    }

    #[test]
    fn visible_lines_basic() {
        // 792 - 34 - 24 = 734; 734 / 18 = 40
        assert_eq!(visible_lines(792, 34, 12, 18), 40);
        assert_eq!(visible_lines(10, 34, 12, 18), 0);
    }

    #[test]
    fn clamp_first_bounds() {
        assert_eq!(clamp_first(0, 100, 40), 0);
        assert_eq!(clamp_first(999, 100, 40), 60);
        assert_eq!(clamp_first(5, 10, 40), 0, "总量小于可见时恒为 0");
    }
}
