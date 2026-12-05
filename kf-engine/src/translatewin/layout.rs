//! 翻译窗口的布局与命中测试（纯逻辑，不碰 GDI）。

use windows::Win32::Foundation::RECT;

use crate::translatewin::theme::sc;

/// 窗口内的全部可交互区域（客户区坐标）。
#[derive(Clone, Copy)]
pub struct Rects {
    pub pin: RECT,
    pub theme: RECT,
    pub close: RECT,
    pub src_card: RECT,
    /// 原文编辑框（EDIT 子控件）的位置 —— **绘制与控件创建共用这一份几何**。
    ///
    /// 🔴 必须是单一真源：控件按它创建，命中/提示按它判断。
    /// 两边各算一次，改了其中一边就会错位（文字画在框外）。
    pub src_edit: RECT,
    /// 「原文已修改 · 回车重新翻译」提示的位置（按钮行里，删换行与来源徽章之间）。
    pub src_hint: RECT,
    pub copy_src: RECT,
    /// 「删换行」按钮（原文卡左下，紧邻「复制」右侧）。
    pub del_nl: RECT,
    pub chip: RECT,
    pub copy_main: RECT,
    pub lang: RECT,
    /// 语言栏右侧「目标语言」按钮（可点，弹出语言列表）。
    pub lang_dst: RECT,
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
    /// 删除原文里的硬换行（PDF / 终端复制常见）。
    DeleteNewline,
    CopyMain,
    CopyDst,
    /// 点开语言列表（语言栏的目标语言一侧）。
    OpenLangPicker,
    /// 语言列表中的第 N 项（索引见 `LANG_OPTIONS`）。
    LangPick(usize),
}

/// 语言列表里可选的常用目标语言。
///
/// 只放「用户真的会切」的几档；要更多语言去设置面板手写
/// （`translate:targetLang` 是自由文本，那条路一直保留）。
pub const LANG_OPTIONS: [&str; 6] = [
    "简体中文",
    "繁體中文",
    "English",
    "日本語",
    "한국어",
    "Français",
];

/// 当前语言的实际下拉项。
///
/// # 🔴 为什么不是直接用 `LANG_OPTIONS`
///
/// `translate:targetLang` 是**自由文本**（用户可以在设置里写「文言文」「粤语」
/// 或「简体中文，保留英文术语」）。那些值不在 6 个常用项里 ——
/// 如果列表只列常用项，用户打开下拉会发现「当前值不见了」，
/// 会以为设置丢了或者写坏了。
///
/// 所以：当前值不在表里时，把它**插到最前面**，作为可见的当前项。
pub fn lang_options_for(current: &str) -> Vec<String> {
    let mut v: Vec<String> = LANG_OPTIONS.iter().map(|s| s.to_string()).collect();
    if !current.is_empty() && !v.iter().any(|x| x == current) {
        v.insert(0, current.to_string());
    }
    v
}

/// 语言列表的几何：每项 26px 高、140px 宽，从语言栏底部向下展开。
///
/// 单独抽成函数：绘制与命中必须用同一份几何，否则点错项。
pub fn lang_picker_rects(r: &Rects, count: usize) -> Vec<(usize, RECT)> {
    let item_h = sc(26);
    let width = sc(140);
    let left = (r.lang_dst.right - width).max(r.lang.left);
    let top = r.lang.bottom - sc(2);
    (0..count)
        .map(|i| {
            let t = top + item_h * i as i32;
            (i, rect(left, t, left + width, t + item_h))
        })
        .collect()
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
    // 所有字面量都是 **96 DPI 设计值**，统一过 `sc()` 换算成物理像素。
    // `w`/`h` 由调用方按真实 DPI 放大后传入（见 mod.rs 的 WIN_W/WIN_H 缩放）。
    let pad = sc(16);
    let top = sc(44);
    Rects {
        pin: rect(sc(10), sc(8), sc(38), sc(36)),
        theme: rect(w - sc(78), sc(8), w - sc(46), sc(36)),
        close: rect(w - sc(42), sc(8), w - sc(10), sc(36)),
        // 🔴 原文卡高度 140 → 180：用户反馈「上下宽度不够」。
        //    原文正文区从 +14 到按钮行 +140，可用约 118（原来 84，只能显示 4 行）。
        src_card: rect(pad, top, w - pad, top + sc(180)),
        // 🔴 编辑框占原文卡上半：左右各内缩 16（与旧绘制一致），
        //    底边停在按钮行（+140）之上 6px，避免压住「复制 / 删换行」。
        src_edit: rect(pad + sc(16), top + sc(12), w - pad - sc(16), top + sc(134)),
        // 🔴 起点避开「删换行」文字（右端 = pad+132+4+68 = pad+204），
        //    终点避开来源徽章（左端 w-206），各留 6px。
        src_hint: rect(pad + sc(210), top + sc(140), w - sc(214), top + sc(168)),
        copy_src: rect(pad + sc(12), top + sc(140), pad + sc(44), top + sc(168)),
        // 🔴 起点必须避开「复制」的文字宽度：
        //    copy_src 右边缘 = pad+44，其文字从 +4 起、宽 48（19 号字两个字约 38）
        //    ⇒ 占到 pad+96。起点若靠左会和「复制」重叠（实测截图里糊成一团）。
        del_nl: rect(pad + sc(100), top + sc(140), pad + sc(132), top + sc(168)),
        chip: rect(w - sc(206), top + sc(138), w - sc(140), top + sc(168)),
        // 🔴 宽 92 → 102：按钮字号与下方「复制译文」统一成 19 后，
        //    「译文已失效」五个字约 95px，原来的 92 会被裁掉最后一个字。
        copy_main: rect(w - sc(130), top + sc(136), w - pad - sc(12), top + sc(170)),
        lang: rect(pad, top + sc(192), w - pad, top + sc(226)),
        // 🔴 目标语言一侧从「右侧 140px」改为**整个右半**：
        //    文字改成在右半居中后，中心距右边缘约 150px，已经落在原 140px
        //    命中区之外 —— 不改的话用户点文字打不开列表。
        lang_dst: rect(w / 2, top + sc(192), w - pad, top + sc(226)),
        dst_card: rect(pad, top + sc(238), w - pad, h - sc(16)),
        copy_dst: rect(pad + sc(12), h - sc(50), pad + sc(44), h - sc(22)),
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
    } else if in_rect(&r.del_nl, x, y) {
        Hit::DeleteNewline
    } else if in_rect(&r.copy_main, x, y) {
        Hit::CopyMain
    } else if in_rect(&r.copy_dst, x, y) {
        Hit::CopyDst
    } else if in_rect(&r.lang_dst, x, y) {
        Hit::OpenLangPicker
    } else {
        Hit::None
    }
}

/// 译文区可视高度（去掉头部与底部工具行）。
pub fn text_view_height(r: &Rects) -> i32 {
    (r.dst_card.bottom - sc(52) - (r.dst_card.top + sc(42))).max(0)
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
    /// 改 DPI 的测试必须串行 —— `set_dpi` 是全局状态。
    static DPI_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// 96 DPI（100%）下的布局基线。
    ///
    /// 🔴 语义已变：原来这条断言「引入 DPI 缩放不能改变 100% 用户的观感」，
    /// 现在 `rects` 里的字面量本身就是 96-DPI 设计值（全部过 `sc()`），
    /// 所以 100% 下 `sc()` 是恒等映射 —— 这条测试改为**钉住当前设计值**，
    /// 防止有人误改字面量后缩放与基线一起漂移。
    ///
    /// 2026-12-05 更新：原文卡 140 → 180（用户反馈「上下宽度不够」），
    /// 语言栏与译文卡随之整体下移 40。
    #[test]
    fn layout_at_96_dpi_matches_design_values() {
        let _g = DPI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::translatewin::theme::set_dpi(96);
        let r = rects(640, 560);
        assert_eq!(
            (r.pin.left, r.pin.top, r.pin.right, r.pin.bottom),
            (10, 8, 38, 36)
        );
        assert_eq!((r.src_card.left, r.src_card.top), (16, 44));
        // 原文卡加高到 180 ⇒ 底边 224
        assert_eq!(r.src_card.bottom, 224);
        // 语言栏 236..270，译文卡从 282 起
        assert_eq!((r.lang.top, r.dst_card.top), (236, 282));
        assert_eq!(r.dst_card.bottom, 544);
    }

    /// 125%（120 DPI）下，所有边距等比放大，且不越界。
    ///
    /// 用户显示器就是 125%：这条挂了说明缩放算错，窗口内容会被裁。
    #[test]
    fn layout_scales_at_125_percent() {
        let _g = DPI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::translatewin::theme::set_dpi(120);
        let (w, h) = (
            crate::translatewin::theme::sc(640),
            crate::translatewin::theme::sc(560),
        );
        assert_eq!((w, h), (800, 700), "640/560 在 125% 下应为 800/700");
        let r = rects(w, h);
        // 左内边距 16 → 20
        assert_eq!(r.src_card.left, 20);
        // 顶部 44 → 55
        assert_eq!(r.src_card.top, 55);
        // 底部留白 16 → 20，所以 dst_card.bottom = 700-20 = 680
        assert_eq!(r.dst_card.bottom, 680);
        // 关键不变量：所有矩形都在客户区内、且顺序不乱
        assert!(r.src_card.bottom < r.lang.top);
        assert!(r.lang.bottom < r.dst_card.top);
        assert!(r.dst_card.bottom <= h);
        assert!(r.close.right <= w);
        crate::translatewin::theme::set_dpi(96);
    }

    /// 缩放后译文区可视高度必须为正（否则译文没地方显示）。
    #[test]
    fn text_view_height_positive_at_125_percent() {
        let _g = DPI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::translatewin::theme::set_dpi(120);
        let r = rects(
            crate::translatewin::theme::sc(640),
            crate::translatewin::theme::sc(560),
        );
        assert!(text_view_height(&r) > 100, "125% 下译文区仍是正的");
        crate::translatewin::theme::set_dpi(96);
    }

    /// 原文编辑框必须完全落在原文卡内，且不压到按钮行。
    ///
    /// 压到按钮行的话，「复制 / 删换行」会被 EDIT 盖住点不到（子窗口优先收鼠标消息）。
    #[test]
    fn src_edit_sits_inside_card_and_above_buttons() {
        let _g = DPI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::translatewin::theme::set_dpi(96);
        let r = rects(640, 560);
        assert!(r.src_edit.left > r.src_card.left, "编辑框左内缩");
        assert!(r.src_edit.right < r.src_card.right, "编辑框右内缩");
        assert!(r.src_edit.top > r.src_card.top, "编辑框上内缩");
        assert!(
            r.src_edit.bottom <= r.copy_src.top,
            "编辑框底边 {} 不能越过按钮行顶边 {}",
            r.src_edit.bottom,
            r.copy_src.top
        );
        assert!(r.src_edit.bottom <= r.del_nl.top);
        assert!(r.src_edit.bottom <= r.copy_main.top);
        // 高度要够显示几行（16 号字行高约 22，122 至少 5 行）
        assert!(r.src_edit.bottom - r.src_edit.top >= 100);
    }

    /// 提示区不能与「删换行」文字、来源徽章重叠，且默认宽度下放得下整句提示。
    #[test]
    fn src_hint_fits_between_buttons_and_chip() {
        let _g = DPI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::translatewin::theme::set_dpi(96);
        let r = rects(640, 560);
        // 「删换行」文字右端 = del_nl.right + 4 + 68（见 rects() 注释）
        let del_nl_text_right = r.del_nl.right + 4 + 68;
        assert!(
            r.src_hint.left >= del_nl_text_right,
            "提示左端 {} 会压到「删换行」文字右端 {}",
            r.src_hint.left,
            del_nl_text_right
        );
        assert!(r.src_hint.right <= r.chip.left, "提示右端不能压到徽章");
        // 14 号字下「原文已修改 · 回车重新翻译」约 165px，留足余量
        assert!(
            r.src_hint.right - r.src_hint.left >= 180,
            "提示区宽度 {} 太窄，整句会被截断",
            r.src_hint.right - r.src_hint.left
        );
        // 最小窗口宽度（WM_GETMINMAXINFO 限 480）下也不能变负
        let small = rects(480, 420);
        assert!(
            small.src_hint.right > small.src_hint.left,
            "最小宽度下提示区仍为正"
        );
    }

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
