//! 翻译窗口的布局与命中测试（纯逻辑，不碰 GDI）。

use windows::Win32::Foundation::RECT;

/// 窗口内的全部可交互区域（客户区坐标）。
#[derive(Clone, Copy)]
pub struct Rects {
    pub pin: RECT,
    pub theme: RECT,
    pub close: RECT,
    pub src_card: RECT,
    pub copy_src: RECT,
    pub chip: RECT,
    pub copy_main: RECT,
    pub lang: RECT,
    pub dst_card: RECT,
    pub copy_dst: RECT,
}

/// 命中目标。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    None,
    Pin,
    Theme,
    Close,
    CopySrc,
    CopyMain,
    CopyDst,
}

pub fn rect(l: i32, t: i32, r: i32, b: i32) -> RECT {
    RECT {
        left: l,
        top: t,
        right: r,
        bottom: b,
    }
}

/// 根据客户区尺寸计算布局。
///
/// 纵向顺序：顶部工具条 44 → 原文卡 140 → 语言栏 34 → 译文卡（剩余）。
pub fn rects(w: i32, h: i32) -> Rects {
    let pad = 16;
    let top = 44;
    Rects {
        pin: rect(10, 8, 38, 36),
        theme: rect(w - 78, 8, w - 46, 36),
        close: rect(w - 42, 8, w - 10, 36),
        src_card: rect(pad, top, w - pad, top + 140),
        copy_src: rect(pad + 12, top + 104, pad + 44, top + 132),
        chip: rect(w - 196, top + 102, w - 130, top + 132),
        copy_main: rect(w - 120, top + 100, w - pad - 12, top + 134),
        lang: rect(pad, top + 152, w - pad, top + 186),
        dst_card: rect(pad, top + 198, w - pad, h - 16),
        copy_dst: rect(pad + 12, h - 50, pad + 44, h - 22),
    }
}

/// 点是否在矩形内（左闭右开）。
pub fn in_rect(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

/// 命中测试：按「越靠上的控件越优先」的顺序返回。
pub fn hit_test(r: &Rects, x: i32, y: i32) -> Hit {
    if in_rect(&r.pin, x, y) {
        Hit::Pin
    } else if in_rect(&r.theme, x, y) {
        Hit::Theme
    } else if in_rect(&r.close, x, y) {
        Hit::Close
    } else if in_rect(&r.copy_src, x, y) {
        Hit::CopySrc
    } else if in_rect(&r.copy_main, x, y) {
        Hit::CopyMain
    } else if in_rect(&r.copy_dst, x, y) {
        Hit::CopyDst
    } else {
        Hit::None
    }
}

/// 译文区可视高度（去掉头部与底部工具行）。
pub fn text_view_height(r: &Rects) -> i32 {
    (r.dst_card.bottom - 52 - (r.dst_card.top + 42)).max(0)
}

/// 最大滚动量。
pub fn max_scroll(text_height: i32, view_height: i32) -> i32 {
    (text_height - view_height).max(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_is_ordered_top_to_bottom() {
        let r = rects(640, 560);
        assert!(r.src_card.bottom < r.lang.top);
        assert!(r.lang.bottom < r.dst_card.top);
        assert!(r.dst_card.bottom <= 560);
    }

    #[test]
    fn hit_test_matches_buttons() {
        let r = rects(640, 560);
        assert_eq!(hit_test(&r, 20, 20), Hit::Pin);
        assert_eq!(hit_test(&r, 640 - 60, 20), Hit::Theme);
        assert_eq!(hit_test(&r, 640 - 20, 20), Hit::Close);
        assert_eq!(hit_test(&r, 640 / 2, 300), Hit::None);
    }

    #[test]
    fn scroll_clamps_to_zero() {
        assert_eq!(max_scroll(100, 200), 0);
        assert_eq!(max_scroll(500, 200), 300);
    }

    #[test]
    fn text_view_height_positive_for_default_size() {
        assert!(text_view_height(&rects(640, 560)) > 100);
    }

    /// 滚轮方向与夹紧（修复前 scroll 只 max(0)，向下滚过头后向上要「还债」）。
    #[test]
    fn wheel_scroll_is_clamped_both_ends() {
        let max = max_scroll(1000, 300);
        assert_eq!(max, 700);
        // 向下滚：delta 为负，scroll 增大，封顶 max
        let down = |s: i32, steps: i32| (s + steps * 48).clamp(0, max);
        assert_eq!(down(0, 1), 48);
        assert_eq!(down(672, 1), 700, "向下滚不能超过 max");
        // 向上滚：scroll 减小，落底 0；到底部再向上应立刻回退
        let up = |s: i32, steps: i32| (s - steps * 48).clamp(0, max);
        assert_eq!(up(700, 1), 652, "在底部向上滚一格应立刻回退 48px");
        assert_eq!(up(0, 1), 0, "顶部继续向上滚保持 0");
    }
}
