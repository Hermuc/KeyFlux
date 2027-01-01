//! 列表控件的绘制层（winsafe GDI）。
//!
//! 只画，不处理消息、不持有状态。所有输入来自 `super::STATE` 的快照。
//!
//! # 两条实测结论
//!
//! 1. **圆角统一用 `RoundRect` + 选择好的 1px 画笔/纯色画刷（与 `theme::card_rect_px` 同法）。**
//!    winsafe 0.0.29 的 `HRGN::CreateRoundRectRgn` 存在 `bounds.top` 误传两次的缺陷
//!    （region 高度恒为 0），因此改用等价的 `RoundRect` 安全封装。
//! 2. **字体用 `ANTIALIASED_QUALITY`，不要用 `CLEARTYPE_QUALITY`。**
//!    分层窗口上 ClearType 的亚像素色无法与背景正确混合，白底上会留
//!    橙/蓝条纹，看起来就是「字体发虚」。

use kf_win::paint::{
    draw_text as kw_draw_text, fill_rect as kw_fill_rect, make_font as kw_make_font,
    set_transparent_mode, text_width as kw_text_width,
};
use winsafe::{self as w, co};

use super::model::ListModel;
use super::theme;

/// 字体族。
///
/// 用微软雅黑 UI：它在中英文混排下的字重与行高最接近参考图。
const FONT_FACE: &str = kf_win::FONT_FACE;

/// 建一个带 RAII 的字体（调用方负责按作用域选入 / 自动删除）。
fn make_font(size: i32, weight: i32) -> Option<w::guard::DeleteObjectGuard<w::HFONT>> {
    kw_make_font(FONT_FACE, size, weight, co::QUALITY::ANTIALIASED).ok()
}

/// 在指定字体下执行绘制（字体随作用域自动删除并恢复旧 GDI 对象）。
fn with_font<R>(hdc: &w::HDC, size: i32, weight: i32, f: impl FnOnce() -> R) -> R {
    if let Some(font) = make_font(size, weight) {
        let _sel = hdc.SelectObject(&*font);
        f()
    } else {
        f()
    }
}

/// 测量一段文字在指定字号/字重下的像素宽度。
///
/// # 为什么需要它
///
/// `window::hit_test` 要给页签算命中区间。命中必须与绘制用**同一字体**测量，
/// 否则「看起来在哪」与「点得到哪」会分叉 —— 表现为点「文件」却切到「图像」。
pub fn measure_text(text: &str, size: i32, weight: i32) -> i32 {
    let Ok(screen_guard) = w::HWND::DESKTOP.GetDC() else {
        return 0;
    };
    let screen: &w::HDC = &screen_guard;
    let Ok(dc_guard) = screen.CreateCompatibleDC() else {
        return 0;
    };
    let dc: &w::HDC = &dc_guard;
    with_font(dc, size, weight, || kw_text_width(dc, text))
}

/// 圆角矩形（1px 边框 + 纯色填充；参数同旧 Region 法）。
#[expect(
    clippy::too_many_arguments,
    reason = "GDI 绘制 helper：参数就是坐标与颜色"
)]
fn round_rect(hdc: &w::HDC, l: i32, t: i32, r: i32, b: i32, radius: i32, bg: u32, border: u32) {
    let Ok(brush) = w::HBRUSH::CreateSolidBrush(kf_win::paint::colorref(bg)) else {
        return;
    };
    let Ok(pen) = w::HPEN::CreatePen(co::PS::SOLID, 1, kf_win::paint::colorref(border)) else {
        return;
    };
    let _b = hdc.SelectObject(&*brush);
    let _p = hdc.SelectObject(&*pen);
    let _ = hdc.RoundRect(
        w::RECT {
            left: l,
            top: t,
            right: r,
            bottom: b,
        },
        w::SIZE {
            cx: radius * 2,
            cy: radius * 2,
        },
    );
}

/// 画一段文本（委托 `kf_win::paint::draw_text`，把 x/y/w/h 组装成 winsafe RECT）。
#[expect(
    clippy::too_many_arguments,
    reason = "GDI 绘制 helper：参数就是矩形与颜色"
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

/// 文本像素宽度（委托 `kf_win::paint::text_width`）。
fn text_width(hdc: &w::HDC, s: &str) -> i32 {
    kw_text_width(hdc, s)
}

/// 画一个类型图标。
///
/// # 为什么是自绘方块而不是系统图标
///
/// 我们只有文件名，`SHGetFileInfoW` 拿不到第三方图标。
/// 这里进一步简化为「按类型着色的小方块 + 一个字符标记」：
/// 参考图的图标本身就是扁平的彩色符号，不需要真实图标资源。
///
/// 返回：占用宽度（图标 + 间距）。
fn draw_type_icon(hdc: &w::HDC, x: i32, y: i32, size: i32, kind: &str, dimmed: bool) -> i32 {
    let (base, mark) = match kind {
        "audio" => (0x00B4_5AC8u32, "♪"), // 粉紫
        "video" => (0x0060_6060u32, "▶"), // 灰
        "image" => (0x0000_A5E0u32, "▣"), // 橙黄
        "file" => (0x00C0_8A3Du32, "▤"),  // 蓝灰
        "url" => (0x00DE_6000u32, "⌘"),   // 蓝
        "code" => (0x00A0_5A2Du32, "{ }"),
        "text" => (0x0099_9999u32, "≡"), // 灰
        _ => (0x00B0_B0B0u32, "•"),
    };
    // 🔴 已删除行的图标要跟着整行一起淡化。
    let color = if dimmed {
        let f = |c: u32| -> u32 { (c + ((255 - c) * 78) / 100).min(255) };
        let r = f(base & 0xFF);
        let g = f((base >> 8) & 0xFF);
        let b = f((base >> 16) & 0xFF);
        r | (g << 8) | (b << 16)
    } else {
        base
    };
    // 🔴 不铺底色块：参考图的类型图标是**纯彩色符号**。
    with_font(hdc, size, 400, || {
        let tw = text_width(hdc, mark);
        text(
            hdc,
            mark,
            x + (size - tw) / 2,
            y,
            tw + 1,
            size,
            color,
            co::DT::SINGLELINE | co::DT::VCENTER | co::DT::CENTER,
        );
    });

    size + 6
}

/// 画顶部活动胶囊前的蓝色文档图标。
fn draw_caption_icon(hdc: &w::HDC, x: i32, y: i32, w: i32, h: i32) {
    round_rect(
        hdc,
        x,
        y,
        x + w,
        y + h,
        3,
        theme::TAB_CHIP_ICON,
        theme::TAB_CHIP_ICON,
    );
    // 顶部夹子：居中短横（1px 细线）
    let clip_w = w / 3;
    let cx = x + (w - clip_w) / 2;
    kw_fill_rect(hdc, cx, y + 3, cx + clip_w, y + 4, 0x00FF_FFFF);
    // 内部两条长横线（同样 1px）
    let inset = 3;
    kw_fill_rect(hdc, x + inset, y + 8, x + w - inset, y + 9, 0x00FF_FFFF);
    kw_fill_rect(hdc, x + inset, y + 13, x + w - inset, y + 14, 0x00FF_FFFF);
}

/// 画页签图标（16×16 的符号字形），返回占用宽度。
fn draw_tab_icon(hdc: &w::HDC, x: i32, y: i32, kind: &str, color: u32) -> i32 {
    let mark = match kind {
        "text" => "▤",
        "image" => "▣",
        "file" => "▭",
        "star" => "☆",
        "audio" => "♪",
        "video" => "▶",
        "url" => "⌘",
        _ => "▤",
    };
    with_font(hdc, theme::FONT_TAB, 400, || {
        let tw = text_width(hdc, mark);
        text(
            hdc,
            mark,
            x,
            y,
            tw + 1,
            theme::TABBAR_H,
            color,
            co::DT::SINGLELINE | co::DT::VCENTER | co::DT::LEFT,
        );
        tw + 6
    })
}

/// 画一个圆角徽章（背景 + 文字），返回占用宽度。
///
/// `max_w` <= 0 表示不限宽；超长时用 END_ELLIPSIS 截断，不能溢出徽章。
#[expect(
    clippy::too_many_arguments,
    reason = "GDI 绘制 helper：参数就是坐标、颜色与宽度上限"
)]
fn draw_chip(
    hdc: &w::HDC,
    x: i32,
    y: i32,
    s: &str,
    bg: u32,
    fg: u32,
    font_size: i32,
    max_w: i32,
) -> i32 {
    if s.is_empty() {
        return 0;
    }
    with_font(hdc, font_size, 400, || {
        let tw = text_width(hdc, s);
        let pad_x = 5;
        let h = font_size + 6;
        let natural = tw + pad_x * 2;
        let w = if max_w > 0 {
            natural.min(max_w)
        } else {
            natural
        };
        round_rect(hdc, x, y, x + w, y + h, 3, bg, bg);
        // 文字可用宽度 = 徽章内宽；超长时用 END_ELLIPSIS 截断，不能溢出徽章。
        text(
            hdc,
            s,
            x + pad_x,
            y,
            (w - pad_x * 2).max(1),
            h,
            fg,
            co::DT::SINGLELINE | co::DT::VCENTER | co::DT::LEFT | co::DT::END_ELLIPSIS,
        );
        w
    })
}

/// 画整窗。
pub fn paint_all(
    hdc: &w::HDC,
    win_w: i32,
    win_h: i32,
    model: &ListModel,
    selected: Option<usize>,
    scroll: i32,
) {
    kw_fill_rect(hdc, 0, 0, win_w, win_h, theme::BG);
    set_transparent_mode(hdc);

    // ── 顶部：外层页签胶囊 ──────────────────────────────
    if !model.caption.is_empty() {
        // 700 而不是 600：参考图「剪贴板」的笔画明显更重。
        let tw = with_font(hdc, theme::FONT_MAIN, 700, || {
            text_width(hdc, &model.caption)
        });
        let chip_h = theme::CHIP_H;
        let cy = (theme::TOP_H - chip_h) / 2;

        const ICON_W: i32 = 15;
        const ICON_H: i32 = 18;
        const ICON_GAP: i32 = 7;
        const LEAD: i32 = 11; // 胶囊左内边距
        let chip_w = LEAD + ICON_W + ICON_GAP + tw + 15;

        // 先算右段宽度 —— 它参与「整体胶囊」的总长度。
        let (alt_w, atw, xw) = if model.caption_alt.is_empty() {
            (0, 0, 0)
        } else {
            with_font(hdc, theme::FONT_MAIN, 400, || {
                let atw = text_width(hdc, &model.caption_alt);
                let xw = text_width(hdc, "×");
                (13 + atw + 5 + xw + 13, atw, xw)
            })
        };

        // 1) 整体胶囊：右段色（比活动段更浅，接近白）
        round_rect(
            hdc,
            theme::PAD,
            cy,
            theme::PAD + chip_w + alt_w,
            cy + chip_h,
            chip_h / 2,
            theme::TAB_CHIP_IDLE,
            theme::TAB_CHIP_IDLE,
        );

        // 2) 左段：活动色（更深的灰）
        round_rect(
            hdc,
            theme::PAD,
            cy,
            theme::PAD + chip_w,
            cy + chip_h,
            chip_h / 2,
            theme::TAB_CHIP_ACTIVE_BG,
            theme::TAB_CHIP_ACTIVE_BG,
        );
        // 3) 分界：**斜切**（逐行 fill_rect，斜率 8px）
        let slope = 8;
        for yy in 0..chip_h {
            let t = yy as f32 / (chip_h - 1).max(1) as f32;
            let edge = (theme::PAD + chip_w) as f32 + (0.5 - t) * slope as f32;
            let e = edge.round() as i32;
            kw_fill_rect(
                hdc,
                theme::PAD + chip_w - chip_h / 2,
                cy + yy,
                e,
                cy + yy + 1,
                theme::TAB_CHIP_ACTIVE_BG,
            );
        }

        // 3) 蓝色文档图标
        draw_caption_icon(
            hdc,
            theme::PAD + LEAD,
            cy + (chip_h - ICON_H) / 2,
            ICON_W,
            ICON_H,
        );

        // 4) 标题文字（黑色粗体）
        with_font(hdc, theme::FONT_MAIN, 700, || {
            text(
                hdc,
                &model.caption,
                theme::PAD + LEAD + ICON_W + ICON_GAP,
                cy,
                tw + 1,
                chip_h,
                theme::TAB_CHIP_TEXT,
                co::DT::SINGLELINE | co::DT::VCENTER | co::DT::LEFT,
            );
        });

        // 第二个页签：底色已由「整体胶囊」铺好，这里只写字与 ×
        let mut after_alt = theme::PAD + chip_w;
        if !model.caption_alt.is_empty() {
            let alt_x = after_alt;
            with_font(hdc, theme::FONT_MAIN, 400, || {
                text(
                    hdc,
                    &model.caption_alt,
                    alt_x + 13,
                    cy,
                    atw + 1,
                    chip_h,
                    theme::TAB_CHIP_TEXT_IDLE,
                    co::DT::SINGLELINE | co::DT::VCENTER | co::DT::LEFT,
                );
                // 关闭叉：用「×」字符，与参考图一致
                text(
                    hdc,
                    "×",
                    alt_x + 13 + atw + 5,
                    cy,
                    xw + 1,
                    chip_h,
                    theme::TAB_CHIP_TEXT_IDLE,
                    co::DT::SINGLELINE | co::DT::VCENTER | co::DT::LEFT,
                );
            });
            after_alt = alt_x + alt_w;
        }

        // ── 搜索框（与页签胶囊同一行，参考图里没有边框）──
        let sx = after_alt + theme::SEARCH_GAP;
        with_font(hdc, theme::FONT_SEARCH_SIZE, 400, || {
            let shown = if model.query.is_empty() {
                model.placeholder.as_str()
            } else {
                model.query.as_str()
            };
            let scol = if model.query.is_empty() {
                theme::PLACEHOLDER
            } else {
                theme::TEXT_MAIN
            };
            text(
                hdc,
                shown,
                sx,
                cy - 2,
                win_w - sx - theme::PAD,
                chip_h + 4,
                scol,
                co::DT::SINGLELINE | co::DT::VCENTER | co::DT::LEFT | co::DT::END_ELLIPSIS,
            );
        });
    }

    // ── 分类页签栏 ────────────────────────────────────
    let tab_y = theme::TOP_H;
    if !model.tabs.is_empty() {
        // 先量出每个页签的宽度 —— 活动页签的背景块要在画文字**之前**铺，
        // 否则会盖住文字。
        let widths: Vec<i32> = with_font(hdc, theme::FONT_TAB, 400, || {
            model
                .tabs
                .iter()
                .map(|tab| 18 + text_width(hdc, &tab.label))
                .collect()
        });

        // 活动页签背景块（参考图里是一块比页面略灰的凸起）
        let mut bx = theme::PAD;
        for (i, _) in model.tabs.iter().enumerate() {
            if i == model.active_tab {
                kw_fill_rect(
                    hdc,
                    bx - 8,
                    tab_y,
                    bx + widths[i] + 12,
                    tab_y + theme::TABBAR_H,
                    theme::TAB_ACTIVE_BG,
                );
                break;
            }
            bx += widths[i] + 24;
        }

        with_font(hdc, theme::FONT_TAB, 400, || {
            let mut tx = theme::PAD;
            for (i, tab) in model.tabs.iter().enumerate() {
                let active = i == model.active_tab;
                let color = if active {
                    theme::TAB_ACTIVE
                } else {
                    theme::TAB_IDLE
                };
                // 页签 = 小图标 + 文字（参考图每个页签都带图标）
                let icon_w = draw_tab_icon(hdc, tx, tab_y, &tab.icon, color);
                let tw = text_width(hdc, &tab.label);
                text(
                    hdc,
                    &tab.label,
                    tx + icon_w,
                    tab_y,
                    tw + 1,
                    theme::TABBAR_H,
                    color,
                    co::DT::SINGLELINE | co::DT::VCENTER | co::DT::LEFT,
                );
                if active {
                    // 活动下划线：从图标左沿到文字右沿，紧贴页签栏底部
                    kw_fill_rect(
                        hdc,
                        tx,
                        tab_y + theme::TABBAR_H - 3,
                        tx + icon_w + tw,
                        tab_y + theme::TABBAR_H,
                        theme::TAB_ACTIVE,
                    );
                }
                tx += widths[i] + 24;
            }
        });
    }
    // 页签栏底部分隔线
    kw_fill_rect(
        hdc,
        theme::PAD,
        tab_y + theme::TABBAR_H,
        win_w - theme::PAD,
        tab_y + theme::TABBAR_H + 1,
        theme::TABBAR_LINE,
    );

    // ── 分组标题 / 顶部留白 ────────────────────────────
    let y = tab_y + theme::TABBAR_H + 1;
    if !model.group.is_empty() {
        with_font(hdc, theme::FONT_SUB, 400, || {
            text(
                hdc,
                &model.group,
                theme::PAD + theme::ROW_PAD_X,
                y + 4,
                win_w - theme::PAD * 2,
                16,
                theme::TEXT_GROUP,
                co::DT::SINGLELINE | co::DT::LEFT,
            );
        });
    }
    // 🔴 起点统一由 theme::list_top_y 给出 —— paint / hit_test / layout_height
    //    三处必须同源，否则「画在哪」「点到哪」「窗口多高」会各说各话。
    let y = theme::list_top_y(model.group.is_empty());

    // ── 行 ────────────────────────────────────────────
    let visible = model.visible_indices();
    let list_top = y;
    let list_bottom = win_h;
    let rows_h = theme::ROW_H;

    for (vis_pos, &row_idx) in visible.iter().enumerate() {
        let ry = list_top + (vis_pos as i32) * rows_h - scroll;
        if ry + rows_h <= list_top || ry >= list_bottom {
            continue; // 完全在可视区外
        }
        let Some(row) = model.rows.get(row_idx) else {
            continue;
        };
        let is_sel = selected == Some(vis_pos);
        let l = theme::PAD;
        let r = win_w - theme::PAD;

        // 选中：白底 + 蓝描边（参考图不是填色高亮）
        if is_sel {
            round_rect(
                hdc,
                l,
                ry + 1,
                r,
                ry + rows_h - 1,
                theme::ROW_RADIUS,
                theme::ROW_BG,
                theme::ROW_SEL_BORDER,
            );
        }

        let inner_x = l + theme::ROW_PAD_X;
        let inner_r = r - theme::ROW_PAD_X;

        // 第一行：图标 + 标题 …… 右侧「已删除」
        let line1_y = ry + 8;
        // 🔴 「已删除」行**整行淡化**。
        let dimmed = !row.badge.is_empty();
        let mut cx = inner_x;
        cx += draw_type_icon(hdc, cx, line1_y + 2, theme::ICON_SIZE, &row.icon, dimmed);

        let color_main = if dimmed {
            theme::TEXT_DIMMED
        } else {
            theme::TEXT_MAIN
        };
        let color_sub = if dimmed {
            theme::TEXT_DIMMED
        } else {
            theme::TEXT_SUB
        };

        // 右侧徽章先算宽度，好给标题留出空间
        let right_w = with_font(hdc, theme::FONT_MAIN, 400, || {
            let mut right_w = 0;
            if !row.badge.is_empty() {
                right_w += text_width(hdc, &row.badge) + 10 + 8;
            }
            let title_w = (inner_r - cx - right_w).max(20);
            text(
                hdc,
                &row.title,
                cx,
                line1_y,
                title_w,
                18,
                color_main,
                co::DT::SINGLELINE | co::DT::LEFT | co::DT::END_ELLIPSIS,
            );
            right_w
        });
        let _ = right_w;

        if !row.badge.is_empty() {
            // 🔴 用 draw_chip（带浅红底），不是纯文字。
            let cap = ((inner_r - inner_x) / 2).max(60);
            let bw = with_font(hdc, theme::FONT_SUB, 400, || {
                (text_width(hdc, &row.badge) + 10).min(cap)
            });
            draw_chip(
                hdc,
                inner_r - bw,
                line1_y + 1,
                &row.badge,
                theme::BADGE_DELETED_BG,
                theme::BADGE_DELETED_TEXT,
                theme::FONT_SUB,
                bw,
            );
        }

        // 第二行：相对时间 …… [来源徽章] [sub]
        let line2_y = ry + 28;

        // 第二行布局：左侧「时间」固定，右侧「来源徽章 + 路径」从右往左排。
        let (src_w, rx_after_sub) = with_font(hdc, theme::FONT_SUB, 400, || {
            let time_w = text_width(hdc, &row.time).min(200);
            let right_min = inner_x + time_w + 12;
            let right_budget = (inner_r - right_min).max(120);
            let src_w = if row.source.is_empty() {
                0
            } else {
                (text_width(hdc, &row.source) + 10).min((right_budget / 3).max(60))
            };

            let mut rx = inner_r;
            if !row.sub.is_empty() {
                let sw = text_width(hdc, &row.sub);
                let avail = (right_budget - src_w - 8).max(80);
                let draw_w = sw.min(avail);
                rx -= draw_w;
                text(
                    hdc,
                    &row.sub,
                    rx,
                    line2_y,
                    draw_w + 1,
                    16,
                    color_sub,
                    co::DT::SINGLELINE | co::DT::LEFT | co::DT::END_ELLIPSIS,
                );
                rx -= 8;
            }
            (src_w, rx)
        });

        if !row.source.is_empty() {
            draw_chip(
                hdc,
                rx_after_sub - src_w,
                line2_y - 1,
                &row.source,
                theme::SOURCE_BG,
                theme::SOURCE_TEXT,
                theme::FONT_SUB,
                src_w,
            );
        }

        // 时间（左侧）
        with_font(hdc, theme::FONT_SUB, 400, || {
            text(
                hdc,
                &row.time,
                inner_x,
                line2_y,
                200,
                16,
                color_sub,
                co::DT::SINGLELINE | co::DT::LEFT | co::DT::END_ELLIPSIS,
            );
        });

        // 置顶标记：标题前的小点
        if row.pinned {
            kw_fill_rect(
                hdc,
                inner_x - 6,
                ry + 10,
                inner_x - 3,
                ry + 13,
                theme::TAB_ACTIVE,
            );
        }
    }

    // 空列表提示
    if visible.is_empty() {
        with_font(hdc, theme::FONT_SUB, 400, || {
            text(
                hdc,
                if model.rows.is_empty() {
                    "还没有记录"
                } else {
                    "没有匹配项"
                },
                theme::PAD,
                list_top + 24,
                win_w - theme::PAD * 2,
                20,
                theme::TEXT_GROUP,
                co::DT::SINGLELINE | co::DT::CENTER,
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 🔴 GDI 测试必须串行（2026-12-05 自查第 10 轮）。
    ///
    /// `GetGuiResources` 数的是**整个进程**的句柄。默认并行跑测试时，
    /// `paint_all_does_not_leak_gdi_objects` 会看到同一时刻
    /// `paint_all_fits_in_one_frame` / `measure_text_matches_screen_dc`
    /// 正在创建的字体重句柄，于是「涨了 20 个」—— 误报泄漏。
    static GDI_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// 🔴 2026-12-05 自查第 6 轮：测量与绘制必须用同一把尺子。
    #[test]
    fn measure_text_matches_screen_dc() {
        let _guard = GDI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        {
            let screen_guard = w::HWND::DESKTOP.GetDC().expect("GetDC 失败，无法比对");
            let screen: &w::HDC = &screen_guard;
            let font = make_font(theme::FONT_TAB, 400).expect("创建字体失败");
            let _sel = screen.SelectObject(&*font).expect("SelectObject 失败");
            for s in ["全部", "文本", "图像", "文件", "收藏", "abc", "PixPin_2026"] {
                let on_screen = text_width(screen, s);
                let measured = measure_text(s, theme::FONT_TAB, 400);
                assert_eq!(
                    on_screen, measured,
                    "「{s}」在屏幕 DC 与兼容 DC 上宽度不一致（{on_screen} vs {measured}）"
                );
            }
        }
    }

    /// 🔴 2026-12-05 自查第 8 轮：连续绘制不能让 GDI 对象数持续增长。
    #[test]
    fn paint_all_does_not_leak_gdi_objects() {
        let _guard = GDI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        use crate::uilist::model::{Row, Tab};
        {
            // 🔴 必须画到**内存 DC**，不能用屏幕 DC。
            let screen_guard = w::HWND::DESKTOP.GetDC().expect("GetDC 失败");
            let screen: &w::HDC = &screen_guard;
            let dc_guard = screen
                .CreateCompatibleDC()
                .expect("CreateCompatibleDC 失败");
            let dc: &w::HDC = &dc_guard;
            let bmp = screen
                .CreateCompatibleBitmap(800, 600)
                .expect("CreateCompatibleBitmap 失败");
            let _old_bmp = dc.SelectObject(&*bmp).expect("SelectObject 失败");
            let model = ListModel {
                caption: "剪贴板".into(),
                caption_alt: "剪贴板".into(),
                tabs: vec![
                    Tab {
                        id: "all".into(),
                        label: "全部".into(),
                        icon: "text".into(),
                    },
                    Tab {
                        id: "file".into(),
                        label: "文件".into(),
                        icon: "file".into(),
                    },
                ],
                rows: (0..3)
                    .map(|i| Row {
                        title: format!("file{i}.mp3"),
                        time: "2 分钟前".into(),
                        badge: "已删除".into(),
                        source: "dopus.exe".into(),
                        sub: format!("[文件] file{i}.mp3"),
                        icon: "audio".into(),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            };

            // 预热：第一帧可能有一次性惰性初始化，不计入基线
            paint_all(dc, 800, 600, &model, Some(0), 0);
            let before = w::HPROCESS::GetCurrentProcess()
                .GetGuiResources(co::GR::GDIOBJECTS)
                .expect("GetGuiResources");

            // 10 帧足够暴露「每帧漏一个句柄」这类系统性泄漏
            for _ in 0..10 {
                paint_all(dc, 800, 600, &model, Some(1), 0);
            }
            let after = w::HPROCESS::GetCurrentProcess()
                .GetGuiResources(co::GR::GDIOBJECTS)
                .expect("GetGuiResources");

            assert!(
                after <= before + 5,
                "GDI 对象从 {before} 涨到 {after}（10 帧）—— 有句柄泄漏"
            );
        }
    }

    /// 🔴 2026-12-05 自查第 10 轮：单帧绘制必须在 60fps 预算内。
    #[test]
    fn paint_all_fits_in_one_frame() {
        let _guard = GDI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        use crate::uilist::model::{Row, Tab};
        {
            let screen_guard = w::HWND::DESKTOP.GetDC().expect("GetDC 失败");
            let screen: &w::HDC = &screen_guard;
            let dc_guard = screen
                .CreateCompatibleDC()
                .expect("CreateCompatibleDC 失败");
            let dc: &w::HDC = &dc_guard;
            let bmp = screen
                .CreateCompatibleBitmap(800, 600)
                .expect("CreateCompatibleBitmap 失败");
            let _old_bmp = dc.SelectObject(&*bmp).expect("SelectObject 失败");

            let model = ListModel {
                caption: "剪贴板".into(),
                caption_alt: "剪贴板".into(),
                tabs: (0..5)
                    .map(|i| Tab {
                        id: format!("t{i}"),
                        label: format!("页签{i}"),
                        icon: "text".into(),
                    })
                    .collect(),
                rows: (0..12)
                    .map(|i| Row {
                        title: format!("PixPin 2026-04-24 09-25-{i:02}.png"),
                        time: "41 分钟前".into(),
                        badge: if i % 3 == 0 {
                            "已删除".into()
                        } else {
                            String::new()
                        },
                        source: "dopus.exe".into(),
                        sub: format!("[文件] PixPin 2026-04-24 09-25-{i:02}.png"),
                        icon: "image".into(),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            };

            // 预热：首帧有字体缓存冷启动
            paint_all(dc, 800, 600, &model, Some(0), 0);

            let t0 = std::time::Instant::now();
            for _ in 0..10 {
                paint_all(dc, 800, 600, &model, Some(1), 0);
            }
            let per_frame = t0.elapsed() / 10;

            // 🔴 退化门槛而非精确基准：并行测试会有调度抖动。
            assert!(
                per_frame < std::time::Duration::from_millis(50),
                "单帧耗时 {per_frame:?}，超过 50ms 退化门槛"
            );
        }
    }

    /// 空串宽度为 0，不应 panic 或返回负数。
    #[test]
    fn empty_text_measures_zero() {
        assert_eq!(measure_text("", theme::FONT_MAIN, 400), 0);
    }

    /// 超长串不 panic，宽度为正。
    #[test]
    fn very_long_text_measures_positive() {
        let long = "a".repeat(5000);
        assert!(measure_text(&long, theme::FONT_MAIN, 400) > 0);
    }

    /// emoji（UTF-16 代理对）不 panic，且宽度为正。
    #[test]
    fn emoji_measures_positive() {
        assert!(measure_text("🎉🔥", theme::FONT_MAIN, 400) > 0);
    }

    /// 中文宽度应明显大于同字符数的半角字母（雅黑 2:1 左右）。
    #[test]
    fn cjk_is_wider_than_latin() {
        let cjk = measure_text("剪贴板", theme::FONT_MAIN, 400);
        let lat = measure_text("abcde", theme::FONT_MAIN, 400);
        assert!(cjk > lat, "中文 {cjk} 应宽于等字符数英文 {lat}");
    }
}
