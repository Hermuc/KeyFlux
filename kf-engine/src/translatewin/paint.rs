//! 翻译窗口的绘制层（winsafe GDI 自绘）。
//!
//! 只负责画：背景、顶部图标、原文卡（含自管理输入文本与光标）、语言栏、译文卡、滚动条。
//! 不处理消息、不持有窗口句柄。

use crate::theme::{sc, Theme, CARD_RADIUS, FONT_FAMILY};
use crate::translatewin::layout::{
    lang_options_for, lang_picker_rects, max_scroll, rects, text_view_height,
};
use crate::translatewin::model::Ui;
use kf_win::paint::{
    draw_text as kw_draw_text, fill_rect, intersect_clip_rect as kw_intersect_clip_rect,
    make_font as kw_make_font, measure_text_height, restore_dc as kw_restore_dc,
    save_dc as kw_save_dc, set_transparent_mode, text_width as kw_text_width,
};
use winsafe::{self as w, co};

/// 圆角矩形：统一走「素笺 · Sujian」共享卡片原语（`RoundRect` + 1px 边框）。
#[expect(
    clippy::too_many_arguments,
    reason = "GDI 绘制 helper：参数就是坐标与颜色"
)]
fn round_rect(hdc: &w::HDC, l: i32, t: i32, r: i32, b: i32, radius: i32, bg: u32, border: u32) {
    crate::theme::card_rect_px(hdc, l, t, r, b, sc(radius), bg, border);
}

/// 在给定字体下执行绘制（字体随作用域自动删除并恢复旧 GDI 对象）。
fn with_font(
    hdc: &w::HDC,
    face: &str,
    size: i32,
    weight: i32,
    quality: co::QUALITY,
    f: impl FnOnce(),
) {
    if let Ok(font) = kw_make_font(face, sc(size), weight, quality) {
        let _sel = hdc.SelectObject(&*font);
        f();
    } else {
        f();
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "GDI 绘制 helper：参数就是坐标与颜色"
)]
fn text(hdc: &w::HDC, s: &str, x: i32, y: i32, w: i32, h: i32, color: u32, flags: co::DT) {
    if s.is_empty() || w <= 0 {
        return;
    }
    let mut rc = w::RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    };
    let _ = kw_draw_text(hdc, s, &mut rc, color, flags);
}

fn icon(hdc: &w::HDC, ch: &str, r: &w::RECT, color: u32, size: i32, hovered: bool, th: &Theme) {
    if hovered {
        round_rect(hdc, r.left, r.top, r.right, r.bottom, 8, th.hover, th.hover);
    }
    with_font(
        hdc,
        "Segoe MDL2 Assets",
        size,
        400,
        co::QUALITY::CLEARTYPE,
        || {
            text(
                hdc,
                ch,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                color,
                co::DT::CENTER | co::DT::VCENTER | co::DT::SINGLELINE,
            );
        },
    );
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

/// 自管理输入框的光标位置（相对编辑区左上角）：(x, y, 行高)。
///
/// 无原生 EDIT 控件后自行估算：按前缀的折行高度定位行，按最后一段宽度定位列。
fn caret_xy(hdc: &w::HDC, ui: &Ui, max_w: i32) -> (i32, i32, i32) {
    let line_h = measure_text_height(hdc, "字", max_w, co::DT::SINGLELINE).max(sc(16));
    let mut caret = ui.edit_caret.min(ui.edit_text.len());
    while caret > 0 && !ui.edit_text.is_char_boundary(caret) {
        caret -= 1;
    }
    let prefix = &ui.edit_text[..caret];
    let y = if prefix.is_empty() {
        0
    } else {
        let ph = measure_text_height(hdc, prefix, max_w, co::DT::WORDBREAK);
        (ph - line_h).max(0)
    };
    let last = prefix.rsplit('\n').next().unwrap_or("");
    let mut x = kw_text_width(hdc, last);
    let limit = max_w.saturating_sub(sc(1)).max(1);
    while x > limit {
        x -= max_w.max(1);
    }
    (x.max(0), y, line_h)
}

/// 绘制原文输入区（替代原 EDIT 子控件）：文本、全选底色与光标。
fn paint_src_edit(hdc: &w::HDC, ui: &Ui, rc: &w::RECT, th: &Theme) {
    with_font(hdc, FONT_FAMILY, 16, 400, co::QUALITY::CLEARTYPE, || {
        let text_w = (rc.right - rc.left).max(1);
        let Some(saved) = kw_save_dc(hdc) else {
            return;
        };
        kw_intersect_clip_rect(hdc, rc.left, rc.top, rc.right, rc.bottom);
        if ui.edit_select_all && !ui.edit_text.is_empty() {
            let sel_h = measure_text_height(hdc, &ui.edit_text, text_w, co::DT::WORDBREAK)
                .max(sc(16))
                + sc(2);
            fill_rect(
                hdc,
                rc.left,
                rc.top,
                rc.right,
                (rc.top + sel_h).min(rc.bottom),
                th.chip,
            );
        }
        if !ui.edit_text.is_empty() {
            text(
                hdc,
                &ui.edit_text,
                rc.left,
                rc.top,
                text_w,
                rc.bottom - rc.top,
                th.text,
                co::DT::LEFT | co::DT::WORDBREAK | co::DT::NOPREFIX,
            );
        }
        if ui.focused && !ui.ime_composing {
            let (cx, cy, line_h) = caret_xy(hdc, ui, text_w);
            let x = rc.left + cx;
            let y = (rc.top + cy).min(rc.bottom - 2);
            fill_rect(
                hdc,
                x,
                y,
                x + sc(1).max(1),
                (y + line_h).min(rc.bottom),
                th.text,
            );
        }
        let _ = kw_restore_dc(hdc, saved);
    });
}

/// 绘制整个窗口。
pub fn paint(hdc: &w::HDC, ui: &Ui, w: i32, h: i32) {
    // 每次绘制前把全局 DPI 恢复成本窗口的 —— 多窗口不同缩放时否则会串
    crate::theme::set_dpi(ui.dpi);
    let th = crate::theme::of(ui.dark);
    let r = rects(w, h);

    fill_rect(hdc, 0, 0, w, h, th.bg);
    set_transparent_mode(hdc);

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
        CARD_RADIUS,
        th.card,
        th.border,
    );
    // 原文正文由本文件自绘（父窗口自己管理输入文本；不再有 EDIT 子控件）
    paint_src_edit(hdc, ui, &r.src_edit, th);

    // 🔴 19 号字：与下方译文框的「复制译文」完全一致。
    with_font(hdc, FONT_FAMILY, 19, 400, co::QUALITY::CLEARTYPE, || {
        icon(
            hdc,
            "\u{E8C8}",
            &r.copy_src,
            th.muted,
            14,
            ui.hot == crate::translatewin::layout::Hit::CopySrc,
            th,
        );
        text(
            hdc,
            "复制",
            r.copy_src.right + sc(4),
            r.copy_src.top,
            // 19 号字两个字约 38px；40 太紧，放到 48 留余量。
            sc(48),
            sc(28),
            th.muted,
            co::DT::LEFT | co::DT::VCENTER | co::DT::SINGLELINE,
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
        text(
            hdc,
            "删换行",
            r.del_nl.right + sc(4),
            r.del_nl.top,
            // 19 号字三个字约 57px；60 太紧，放到 68。
            sc(68),
            sc(28),
            th.muted,
            co::DT::LEFT | co::DT::VCENTER | co::DT::SINGLELINE,
        );

        // 「原文已修改」提示：编辑框内容与已提交原文不一致时才出现。
        if ui.src_dirty {
            with_font(hdc, FONT_FAMILY, 14, 400, co::QUALITY::CLEARTYPE, || {
                text(
                    hdc,
                    hint_label(ui),
                    r.src_hint.left,
                    r.src_hint.top,
                    r.src_hint.right - r.src_hint.left,
                    r.src_hint.bottom - r.src_hint.top,
                    th.accent,
                    co::DT::LEFT | co::DT::VCENTER | co::DT::SINGLELINE | co::DT::END_ELLIPSIS,
                );
            });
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
        text(
            hdc,
            "英语",
            r.chip.left,
            r.chip.top,
            r.chip.right - r.chip.left,
            r.chip.bottom - r.chip.top,
            th.muted,
            co::DT::CENTER | co::DT::VCENTER | co::DT::SINGLELINE,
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
        text(
            hdc,
            main_label(ui),
            r.copy_main.left,
            r.copy_main.top,
            r.copy_main.right - r.copy_main.left,
            r.copy_main.bottom - r.copy_main.top,
            th.accent_text,
            co::DT::CENTER | co::DT::VCENTER | co::DT::SINGLELINE,
        );
    });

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
    with_font(hdc, FONT_FAMILY, 16, 400, co::QUALITY::CLEARTYPE, || {
        // 🔴 「自动检测」与目标语言都改成**各自在半区内居中**（原来分别贴左、贴右）。
        //    中线与「⇄」的位置一致，三者仍然互不重叠。
        let lang_mid = (r.lang.left + r.lang.right) / 2;
        text(
            hdc,
            "自动检测",
            r.lang.left,
            r.lang.top,
            lang_mid - r.lang.left,
            r.lang.bottom - r.lang.top,
            th.text,
            co::DT::CENTER | co::DT::VCENTER | co::DT::SINGLELINE,
        );
        text(
            hdc,
            "⇄",
            r.lang.left,
            r.lang.top,
            r.lang.right - r.lang.left,
            r.lang.bottom - r.lang.top,
            th.muted,
            co::DT::CENTER | co::DT::VCENTER | co::DT::SINGLELINE,
        );
        // 目标语言：可点时先铺一层 hover 底，让用户知道这里能点
        if ui.on_lang_change.is_some() && ui.hot == crate::translatewin::layout::Hit::OpenLangPicker
        {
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
        text(
            hdc,
            &ui.target_lang,
            lang_mid,
            r.lang.top,
            // 右半区居中，但要给最右侧的下拉箭头留出 20px，避免长语言名压到箭头。
            r.lang.right - lang_mid - sc(20),
            r.lang.bottom - r.lang.top,
            th.text,
            co::DT::CENTER | co::DT::VCENTER | co::DT::SINGLELINE,
        );
        // 可点时补一个下拉箭头，暗示有列表
        if ui.on_lang_change.is_some() {
            text(
                hdc,
                "\u{25BE}",
                r.lang.right - sc(14),
                r.lang.top,
                sc(12),
                r.lang.bottom - r.lang.top,
                th.muted,
                co::DT::LEFT | co::DT::VCENTER | co::DT::SINGLELINE,
            );
        }
    });

    // 译文卡
    round_rect(
        hdc,
        r.dst_card.left,
        r.dst_card.top,
        r.dst_card.right,
        r.dst_card.bottom,
        CARD_RADIUS,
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
    with_font(hdc, FONT_FAMILY, 16, 400, co::QUALITY::CLEARTYPE, || {
        text(
            hdc,
            &head,
            r.dst_card.left + sc(16),
            r.dst_card.top + sc(12),
            sc(320),
            sc(22),
            th.muted,
            co::DT::LEFT | co::DT::SINGLELINE,
        );
        text(
            hdc,
            "●",
            r.dst_card.left + sc(6),
            r.dst_card.top + sc(12),
            sc(12),
            sc(22),
            th.accent,
            co::DT::LEFT | co::DT::SINGLELINE,
        );
    });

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
    with_font(hdc, FONT_FAMILY, 19, 400, co::QUALITY::CLEARTYPE, || {
        let text_h = measure_text_height(hdc, &body_text, text_w, co::DT::WORDBREAK);
        let view_h = text_view_height(&r);
        let max = max_scroll(text_h, view_h);
        // 回写给滚轮处理用（滚轮时算不出文本高度，只能沿用这次绘制的上界）。
        ui.last_max_scroll.set(max);
        let scroll = ui.scroll.clamp(0, max);

        if let Some(saved) = kw_save_dc(hdc) {
            kw_intersect_clip_rect(
                hdc,
                r.dst_card.left + sc(12),
                r.dst_card.top + sc(40),
                r.dst_card.right - sc(12),
                r.dst_card.bottom - sc(52),
            );
            text(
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
                co::DT::LEFT | co::DT::WORDBREAK,
            );
            let _ = kw_restore_dc(hdc, saved);
        }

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
        text(
            hdc,
            copied_label(ui).unwrap_or(if ui.lang_changed_to.is_some() {
                "译文已失效"
            } else {
                "复制译文"
            }),
            r.copy_dst.right + sc(4),
            r.copy_dst.top,
            // 🔴 110/28 是 96-DPI 设计值。
            sc(110),
            sc(28),
            th.muted,
            co::DT::LEFT | co::DT::VCENTER | co::DT::SINGLELINE,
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
                    fill_rect(hdc, rc.left + 1, rc.top, rc.right - 1, rc.bottom, th.hover);
                }
                let current = options[*i] == ui.target_lang;
                text(
                    hdc,
                    &options[*i],
                    rc.left + sc(10),
                    rc.top,
                    rc.right - rc.left - sc(20),
                    rc.bottom - rc.top,
                    if current { th.accent } else { th.text },
                    co::DT::LEFT | co::DT::VCENTER | co::DT::SINGLELINE,
                );
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::translatewin::model::Ui;

    /// 主按钮文案必须跟着「能不能重译」走。
    #[test]
    fn main_label_follows_can_retry() {
        let mut ui = Ui::for_test();
        assert_eq!(main_label(&ui), "复制译文", "没有重译能力时是复制");
        ui.retranslate = Some(std::sync::Arc::new(|s: &str| Ok(s.to_string())));
        assert_eq!(main_label(&ui), "重新翻译", "有回调时显示重新翻译");
        ui.retranslating = true;
        assert_eq!(main_label(&ui), "翻译中…");
    }

    /// 提示文案不能撒谎：能重译才说「回车重新翻译」。
    #[test]
    fn hint_label_is_honest() {
        let mut ui = Ui::for_test();
        assert!(hint_label(&ui).contains("不能重新翻译"));
        ui.retranslate = Some(std::sync::Arc::new(|s: &str| Ok(s.to_string())));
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
