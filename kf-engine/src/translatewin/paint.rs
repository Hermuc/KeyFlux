//! 翻译窗口的绘制层（GDI 自绘）。
//!
//! 只负责画：背景、顶部图标、原文卡、语言栏、译文卡、滚动条。
//! 不处理消息、不持有窗口句柄。

use windows::core::PCWSTR;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    CreateFontW, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, IntersectClipRect,
    RestoreDC, RoundRect, SaveDC, SelectObject, SetBkMode, SetTextColor, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DRAW_TEXT_FORMAT, DT_CALCRECT, DT_CENTER,
    DT_END_ELLIPSIS, DT_LEFT, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, FF_DONTCARE, HDC, HFONT,
    OUT_DEFAULT_PRECIS, PS_SOLID, TRANSPARENT,
};

use crate::gdi::fill_rect;
use crate::translatewin::layout::{
    lang_options_for, lang_picker_rects, max_scroll, rects, text_view_height,
};
use crate::translatewin::model::Ui;
use crate::translatewin::theme::{sc, Theme};

fn rgb(color: u32) -> windows::Win32::Foundation::COLORREF {
    windows::Win32::Foundation::COLORREF(color)
}

#[expect(
    clippy::too_many_arguments,
    reason = "GDI 绘制 helper：参数就是坐标与颜色"
)]
unsafe fn round_rect(hdc: HDC, l: i32, t: i32, r: i32, b: i32, radius: i32, bg: u32, border: u32) {
    let brush = CreateSolidBrush(rgb(bg));
    let pen = CreatePen(PS_SOLID, 1, rgb(border));
    let old_b = SelectObject(hdc, brush.into());
    let old_p = SelectObject(hdc, pen.into());
    // 圆角半径也是 96-DPI 设计值，必须一起缩放
    let radius = sc(radius);
    let _ = RoundRect(hdc, l, t, r, b, radius, radius);
    let _ = SelectObject(hdc, old_b);
    let _ = SelectObject(hdc, old_p);
    let _ = DeleteObject(brush.into());
    let _ = DeleteObject(pen.into());
}

pub(crate) unsafe fn make_font(size: i32, weight: i32, face: &str) -> HFONT {
    let name: Vec<u16> = face.encode_utf16().chain(std::iter::once(0)).collect();
    // 🔴 `size` 是 96-DPI 设计值，必须缩放成物理像素再传给 GDI。
    //    漏了这一步，PMv2 下 125% 的字会明显偏小（虽然不再糊）。
    //    这里是**唯一**的字体创建入口，缩放放在这里就不会漏。
    CreateFontW(
        -sc(size),
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        DEFAULT_CHARSET,
        OUT_DEFAULT_PRECIS,
        CLIP_DEFAULT_PRECIS,
        // 🔴 必须是 CLEARTYPE_QUALITY，不能是 PROOF_QUALITY。
        //    PROOF_QUALITY 关掉抗锯齿（它优先「字形保真」而非屏幕清晰度），
        //    中文小字号下笔画会显得毛糙、和 pluginpanel 窗口（CLEARTYPE_QUALITY）
        //    一眼看出不是同一套字体 —— 用户实测反馈「字体不一致」。
        //    与 pluginpanel.rs:92 保持一致。
        CLEARTYPE_QUALITY,
        u32::from(DEFAULT_PITCH.0) | u32::from(FF_DONTCARE.0),
        PCWSTR(name.as_ptr()),
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "GDI 绘制 helper：参数就是坐标与颜色"
)]
unsafe fn draw_text(
    hdc: HDC,
    text: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    color: u32,
    flags: DRAW_TEXT_FORMAT,
) {
    SetTextColor(hdc, rgb(color));
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    let mut rc = RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    };
    let _ = DrawTextW(hdc, &mut wide, &mut rc, flags);
}

unsafe fn icon(hdc: HDC, ch: &str, r: &RECT, color: u32, size: i32, hovered: bool, th: &Theme) {
    if hovered {
        round_rect(hdc, r.left, r.top, r.right, r.bottom, 8, th.hover, th.hover);
    }
    let f = make_font(size, 400, "Segoe MDL2 Assets");
    let old = SelectObject(hdc, f.into());
    draw_text(
        hdc,
        ch,
        r.left,
        r.top,
        r.right - r.left,
        r.bottom - r.top,
        color,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );
    let _ = SelectObject(hdc, old);
    let _ = DeleteObject(f.into());
}

fn copied(ui: &Ui) -> bool {
    ui.copied_until
        .map(|t| t > std::time::Instant::now())
        .unwrap_or(false)
}

/// 复制反馈文案：成功「已复制」，失败「复制失败」，无反馈时 None。
///
/// 旧实现无论 write_clipboard_text 成败都显示「已复制」——剪贴板被别的
/// 进程占用时写失败，用户会以为复制成功、粘贴出来还是旧内容。
fn copied_label(ui: &Ui) -> Option<&'static str> {
    if copied(ui) {
        Some(if ui.copied_ok {
            "已复制"
        } else {
            "复制失败"
        })
    } else {
        None
    }
}

fn main_label(ui: &Ui) -> &'static str {
    if ui.retranslating {
        "翻译中…"
    } else if ui.lang_changed_to.is_some() {
        // 译文已失效：按钮点下去没有意义，文案直接说明白，
        // 免得用户点了复制、粘出来还是旧语言的内容
        "译文已失效"
    } else if let Some(label) = copied_label(ui) {
        label
    } else if ui.can_retry() {
        "重新翻译"
    } else {
        "复制译文"
    }
}

/// 「原文已修改」提示文案（只在 `ui.src_dirty` 时画）。
///
/// 🔴 为什么要它：编辑框可编辑之后，用户改了原文却不知道要回车，
/// 下方译文还是旧原文的 —— 没有提示就只能靠猜。
pub fn hint_label(ui: &Ui) -> &'static str {
    if ui.can_retry() {
        "原文已修改 · 回车重新翻译"
    } else {
        "原文已修改（此窗口不能重新翻译）"
    }
}

/// 绘制整个窗口。
pub unsafe fn paint(hdc: HDC, ui: &Ui, w: i32, h: i32) {
    // 每次绘制前把全局 DPI 恢复成本窗口的 —— 多窗口不同缩放时否则会串
    crate::translatewin::theme::set_dpi(ui.dpi);
    let th = crate::translatewin::theme::of(ui.dark);
    let r = rects(w, h);

    fill_rect(hdc, 0, 0, w, h, th.bg);
    SetBkMode(hdc, TRANSPARENT);

    // 顶部：图钉 / 主题 / 关闭
    icon(
        hdc,
        if ui.pinned { "\u{E77A}" } else { "\u{E718}" },
        &r.pin,
        th.muted,
        15,
        ui.hot == crate::translatewin::layout::Hit::Pin,
        th,
    );
    icon(
        hdc,
        if ui.dark { "\u{E706}" } else { "\u{E708}" },
        &r.theme,
        th.muted,
        15,
        ui.hot == crate::translatewin::layout::Hit::Theme,
        th,
    );
    icon(
        hdc,
        "\u{E711}",
        &r.close,
        th.muted,
        14,
        ui.hot == crate::translatewin::layout::Hit::Close,
        th,
    );

    // 原文卡
    round_rect(
        hdc,
        r.src_card.left,
        r.src_card.top,
        r.src_card.right,
        r.src_card.bottom,
        10,
        th.card,
        th.border,
    );
    // 🔴 原文正文**不在这里画**：它现在是真正的 EDIT 子控件
    //    （见 mod.rs 的 create_src_edit），画两遍会重叠。
    //    卡片背景、边框与按钮仍由这里负责。

    // 🔴 19 号字：与下方译文框的「复制译文」完全一致。
    //    原来是 12 号，用户实测反馈「上方按钮比下方小一圈」。
    //    下方那个按钮用的是 f_tr（19 号），因为它在 SelectObject 之后没恢复。
    let f_small = make_font(19, 400, "Microsoft YaHei UI");
    let old_small = SelectObject(hdc, f_small.into());
    icon(
        hdc,
        "\u{E8C8}",
        &r.copy_src,
        th.muted,
        14,
        ui.hot == crate::translatewin::layout::Hit::CopySrc,
        th,
    );
    draw_text(
        hdc,
        "复制",
        r.copy_src.right + sc(4),
        r.copy_src.top,
        // 19 号字两个字约 38px；40 太紧，放到 48 留余量。
        sc(48),
        sc(28),
        th.muted,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );

    // 「删换行」：PDF / 终端复制来的文本常被硬换行切碎，一键合并
    icon(
        hdc,
        "\u{E8E4}",
        &r.del_nl,
        th.muted,
        14,
        ui.hot == crate::translatewin::layout::Hit::DeleteNewline,
        th,
    );
    draw_text(
        hdc,
        "删换行",
        r.del_nl.right + sc(4),
        r.del_nl.top,
        // 19 号字三个字约 57px；60 太紧，放到 68。
        sc(68),
        sc(28),
        th.muted,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );

    // 「原文已修改」提示：编辑框内容与已提交原文不一致时才出现。
    if ui.src_dirty {
        let f_hint = make_font(14, 400, "Microsoft YaHei UI");
        let old_hint = SelectObject(hdc, f_hint.into());
        draw_text(
            hdc,
            hint_label(ui),
            r.src_hint.left,
            r.src_hint.top,
            r.src_hint.right - r.src_hint.left,
            r.src_hint.bottom - r.src_hint.top,
            th.accent,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
        let _ = SelectObject(hdc, old_hint);
        let _ = DeleteObject(f_hint.into());
    }

    round_rect(
        hdc,
        r.chip.left,
        r.chip.top,
        r.chip.right,
        r.chip.bottom,
        12,
        th.chip,
        th.chip,
    );
    draw_text(
        hdc,
        "英语",
        r.chip.left,
        r.chip.top,
        r.chip.right - r.chip.left,
        r.chip.bottom - r.chip.top,
        th.muted,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );

    round_rect(
        hdc,
        r.copy_main.left,
        r.copy_main.top,
        r.copy_main.right,
        r.copy_main.bottom,
        8,
        th.accent,
        th.accent,
    );
    draw_text(
        hdc,
        main_label(ui),
        r.copy_main.left,
        r.copy_main.top,
        r.copy_main.right - r.copy_main.left,
        r.copy_main.bottom - r.copy_main.top,
        th.accent_text,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );
    let _ = SelectObject(hdc, old_small);

    // 语言栏
    round_rect(
        hdc,
        r.lang.left,
        r.lang.top,
        r.lang.right,
        r.lang.bottom,
        8,
        th.card2,
        th.border,
    );
    // 🔴 13 → 16：用户反馈语言栏字偏小。
    let f_body2 = make_font(16, 400, "Microsoft YaHei UI");
    let old_body2 = SelectObject(hdc, f_body2.into());
    // 🔴 「自动检测」与目标语言都改成**各自在半区内居中**（原来分别贴左、贴右）。
    //    用户明确要求「不要左对齐或右对齐，要居中」。
    //    中线与「⇄」的位置一致，三者仍然互不重叠。
    let lang_mid = (r.lang.left + r.lang.right) / 2;
    draw_text(
        hdc,
        "自动检测",
        r.lang.left,
        r.lang.top,
        lang_mid - r.lang.left,
        r.lang.bottom - r.lang.top,
        th.text,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );
    draw_text(
        hdc,
        "⇄",
        r.lang.left,
        r.lang.top,
        r.lang.right - r.lang.left,
        r.lang.bottom - r.lang.top,
        th.muted,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );
    // 目标语言：可点时先铺一层 hover 底，让用户知道这里能点
    if ui.on_lang_change.is_some() && ui.hot == crate::translatewin::layout::Hit::OpenLangPicker {
        round_rect(
            hdc,
            r.lang_dst.left,
            r.lang_dst.top + sc(3),
            r.lang_dst.right,
            r.lang_dst.bottom - sc(3),
            6,
            th.hover,
            th.hover,
        );
    }
    draw_text(
        hdc,
        &ui.target_lang,
        lang_mid,
        r.lang.top,
        // 右半区居中，但要给最右侧的下拉箭头留出 20px，避免长语言名压到箭头。
        r.lang.right - lang_mid - sc(20),
        r.lang.bottom - r.lang.top,
        th.text,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );
    // 可点时补一个下拉箭头，暗示有列表
    if ui.on_lang_change.is_some() {
        draw_text(
            hdc,
            "\u{25BE}",
            r.lang.right - sc(14),
            r.lang.top,
            sc(12),
            r.lang.bottom - r.lang.top,
            th.muted,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
    }

    // 译文卡
    round_rect(
        hdc,
        r.dst_card.left,
        r.dst_card.top,
        r.dst_card.right,
        r.dst_card.bottom,
        10,
        th.card,
        th.border,
    );
    let mut head = ui.provider.clone();
    head.push_str(" 翻译");
    // 字数：中文按字符数算（不是字节数），用户看到的是「多少字」。
    // 译文已过期时字数没有意义，改成状态说明。
    if ui.lang_changed_to.is_some() {
        head.push_str(" · 待重新翻译");
    } else {
        head.push_str(&format!(" · {} 字", ui.translated.chars().count()));
    }
    draw_text(
        hdc,
        &head,
        r.dst_card.left + sc(16),
        r.dst_card.top + sc(12),
        sc(320),
        sc(22),
        th.muted,
        DT_LEFT | DT_SINGLELINE,
    );
    draw_text(
        hdc,
        "●",
        r.dst_card.left + sc(6),
        r.dst_card.top + sc(12),
        sc(12),
        sc(22),
        th.accent,
        DT_LEFT | DT_SINGLELINE,
    );

    // 译文（支持滚动 + 裁剪）
    //
    // 🔴 目标语言刚被改过时，旧译文与新语言**不对应**。
    //    继续显示会造成「English + 一段中文」的误导（比原来的硬编码更糟），
    //    所以这里换成提示，等用户重新翻译。
    let body_text: String = match &ui.lang_changed_to {
        Some(lang) => format!(
            "目标语言已设为 {lang}。\n\n按 RShift 重新翻译（当前译文是切换前语言的，已失效）。"
        ),
        None => ui.translated.clone(),
    };
    let text_w = w - 2 * r.dst_card.left - sc(32);
    let f_tr = make_font(19, 400, "Microsoft YaHei UI");
    let old_tr = SelectObject(hdc, f_tr.into());
    let mut measure: Vec<u16> = body_text.encode_utf16().collect();
    let mut mr = RECT {
        left: 0,
        top: 0,
        right: text_w,
        bottom: 0,
    };
    let _ = DrawTextW(hdc, &mut measure, &mut mr, DT_CALCRECT | DT_WORDBREAK);
    let text_h = mr.bottom - mr.top;
    let view_h = text_view_height(&r);
    let max = max_scroll(text_h, view_h);
    // 回写给滚轮处理用（滚轮时算不出文本高度，只能沿用这次绘制的上界）。
    ui.last_max_scroll.set(max);
    let scroll = ui.scroll.clamp(0, max);

    let saved = SaveDC(hdc);
    let _ = IntersectClipRect(
        hdc,
        r.dst_card.left + sc(12),
        r.dst_card.top + sc(40),
        r.dst_card.right - sc(12),
        r.dst_card.bottom - sc(52),
    );
    draw_text(
        hdc,
        &body_text,
        r.dst_card.left + sc(16),
        r.dst_card.top + sc(42) - scroll,
        text_w,
        text_h + sc(8),
        if ui.lang_changed_to.is_some() {
            th.muted
        } else {
            th.text
        },
        DT_LEFT | DT_WORDBREAK,
    );
    let _ = RestoreDC(hdc, saved);

    if max > 0 {
        let track_top = r.dst_card.top + sc(44);
        let track_h = view_h;
        let thumb_h = (track_h * view_h / text_h.max(1)).max(sc(24));
        let thumb_y = track_top + (track_h - thumb_h) * scroll / max;
        round_rect(
            hdc,
            r.dst_card.right - sc(9),
            track_top,
            r.dst_card.right - sc(5),
            track_top + track_h,
            3,
            th.card2,
            th.card2,
        );
        round_rect(
            hdc,
            r.dst_card.right - sc(9),
            thumb_y,
            r.dst_card.right - sc(5),
            thumb_y + thumb_h,
            3,
            th.muted,
            th.muted,
        );
    }

    icon(
        hdc,
        "\u{E8C8}",
        &r.copy_dst,
        th.muted,
        14,
        ui.hot == crate::translatewin::layout::Hit::CopyDst,
        th,
    );
    draw_text(
        hdc,
        copied_label(ui).unwrap_or(if ui.lang_changed_to.is_some() {
            "译文已失效"
        } else {
            "复制译文"
        }),
        r.copy_dst.right + sc(4),
        r.copy_dst.top,
        // 🔴 110/28 是 96-DPI 设计值。
        //    19 号字下「复制译文」四字约 76px，但「译文已失效」五字约 95px；
        //    125% 下放大到 119px，原来的 80（→100px）会把最后一字裁掉。
        sc(110),
        sc(28),
        th.muted,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );

    // ── 语言列表（覆盖层，必须画在最后）────────────────────────────
    //
    // 画在所有内容之上：它是个临时浮层，被译文卡盖住就没法点了。
    if ui.lang_picker_open && ui.on_lang_change.is_some() {
        // 列表项 = 常用语言 + （若当前值不在表里）当前值本身
        let options = lang_options_for(&ui.target_lang);
        let items = lang_picker_rects(&r, options.len());
        if let (Some((_, first)), Some((_, last))) = (items.first(), items.last()) {
            round_rect(
                hdc,
                first.left,
                first.top,
                last.right,
                last.bottom,
                8,
                th.card,
                th.border,
            );
        }
        for (i, rc) in &items {
            if ui.lang_picker_hover == Some(*i) {
                crate::gdi::fill_rect(hdc, rc.left + 1, rc.top, rc.right - 1, rc.bottom, th.hover);
            }
            let current = options[*i] == ui.target_lang;
            draw_text(
                hdc,
                &options[*i],
                rc.left + sc(10),
                rc.top,
                rc.right - rc.left - sc(20),
                rc.bottom - rc.top,
                if current { th.accent } else { th.text },
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            );
        }
    }

    let _ = SelectObject(hdc, old_tr);
    let _ = DeleteObject(f_tr.into());
    let _ = SelectObject(hdc, old_body2);
    let _ = DeleteObject(f_body2.into());
    let _ = DeleteObject(f_small.into());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::translatewin::model::Ui;

    /// 主按钮文案必须跟着「能不能重译」走，两条路（原生回调 / 插件桥）都算数。
    #[test]
    fn main_label_follows_can_retry() {
        let mut ui = Ui::for_test();
        assert_eq!(main_label(&ui), "复制译文", "没有重译能力时是复制");
        ui.bridge_retry = true;
        assert_eq!(main_label(&ui), "重新翻译", "插件桥路径也要显示重新翻译");
        ui.retranslating = true;
        assert_eq!(main_label(&ui), "翻译中…");
    }

    /// 提示文案不能撒谎：能重译才说「回车重新翻译」。
    #[test]
    fn hint_label_is_honest() {
        let mut ui = Ui::for_test();
        assert!(hint_label(&ui).contains("不能重新翻译"));
        ui.bridge_retry = true;
        assert_eq!(hint_label(&ui), "原文已修改 · 回车重新翻译");
    }

    /// 复制反馈：失败必须说失败（不能一律「已复制」）。
    #[test]
    fn copied_label_reports_failure() {
        let mut ui = Ui::for_test();
        assert_eq!(copied_label(&ui), None, "没有反馈时返回 None");
        ui.copied_until = Some(std::time::Instant::now() + std::time::Duration::from_secs(1));
        ui.copied_ok = true;
        assert_eq!(copied_label(&ui), Some("已复制"));
        ui.copied_ok = false;
        assert_eq!(copied_label(&ui), Some("复制失败"));
    }
}
