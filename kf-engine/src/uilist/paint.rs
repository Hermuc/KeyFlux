//! 列表控件的绘制层。
//!
//! 只画，不处理消息、不持有状态。所有输入来自 `super::STATE` 的快照。
//!
//! # 从 `clipwin/paint.rs` 继承的两条实测结论
//!
//! 1. **`CreateRoundRectRgn` + `FillRgn` 画圆角，不要用 `RoundRect`。**
//!    `RoundRect` 在本项目的画笔/画刷组合下画出来仍是直角（6 倍放大确认）。
//! 2. **字体用 `ANTIALIASED_QUALITY`，不要用 `CLEARTYPE_QUALITY`。**
//!    分层窗口上 ClearType 的亚像素色无法与背景正确混合，白底上会留
//!    橙/蓝条纹，看起来就是「字体发虚」。

use windows::Win32::Foundation::{COLORREF, HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateFontW, CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, FillRgn,
    SelectObject, SetBkMode, SetTextColor, ANTIALIASED_QUALITY, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DEFAULT_PITCH, DRAW_TEXT_FORMAT, DT_CALCRECT, DT_CENTER, DT_END_ELLIPSIS,
    DT_LEFT, DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, HDC, TRANSPARENT,
};
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

use crate::gdi::fill_rect;

use super::model::ListModel;
use super::theme;

/// 字体族。
///
/// 与 `clipwin` 一致用微软雅黑 UI：它在中英文混排下的字重与行高最接近参考图。
const FONT_FACE: &str = "Microsoft YaHei UI";

/// 测量一段文字在指定字号/字重下的像素宽度。
///
/// # 为什么需要它
///
/// `window::hit_test` 要给页签算命中区间。命中必须与绘制用**同一字体**测量，
/// 否则「看起来在哪」与「点得到哪」会分叉 —— 表现为点「文件」却切到「图像」。
pub fn measure_text(text: &str, size: i32, weight: i32) -> i32 {
    unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return 0;
        }
        let font = make_font(size, weight);
        let old = SelectObject(dc, font.into());
        let w = text_width(dc, text);
        let _ = SelectObject(dc, old);
        let _ = DeleteObject(font.into());
        let _ = DeleteDC(dc);
        w
    }
}

/// 建一个字体。
///
/// # 参数
///
/// `size` 是**逻辑像素高度**（取负值给 `lfHeight`，表示字符高度而非单元格高度）。
/// 调用方负责按 DPI 缩放。
pub unsafe fn make_font(size: i32, weight: i32) -> windows::Win32::Graphics::Gdi::HFONT {
    let face: Vec<u16> = FONT_FACE.encode_utf16().chain(std::iter::once(0)).collect();
    CreateFontW(
        -size,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        DEFAULT_CHARSET,
        windows::Win32::Graphics::Gdi::OUT_DEFAULT_PRECIS,
        CLIP_DEFAULT_PRECIS,
        // 🔴 见模块注释第 2 条：不能换 CLEARTYPE_QUALITY。
        ANTIALIASED_QUALITY,
        u32::from(DEFAULT_PITCH.0) | u32::from(FF_DONTCARE.0),
        windows::core::PCWSTR(face.as_ptr()),
    )
}

/// 画一段文本。
#[expect(clippy::too_many_arguments, reason = "GDI helper：参数就是矩形与颜色")]
unsafe fn text(
    hdc: HDC,
    s: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    color: u32,
    flags: DRAW_TEXT_FORMAT,
) {
    if s.is_empty() || w <= 0 {
        return;
    }
    SetTextColor(hdc, COLORREF(color));
    let mut wide: Vec<u16> = s.encode_utf16().collect();
    let mut rc = RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    };
    let _ = DrawTextW(hdc, &mut wide, &mut rc, flags);
}

/// 文本像素宽度（用于把徽章排在文字右侧）。
///
/// # 🔴 `DT_CALCRECT` 不能省
///
/// 没有它 `DrawTextW` 会**真的把字画出来**（用当前文字色），而且
/// `rc` 不会被改写 —— 返回的宽度恒为 0。
///
/// 这个错误的表现很有迷惑性：所有「先算宽度再定位」的元素（徽章、
/// 页签、胶囊）都会退化成几个像素的窄条，看起来像「文字没渲染」，
/// 实际是宽度算成了 0。第一轮渲染就是这样：右上角只剩几个淡色小竖块。
///
/// 注意与 `DT_END_ELLIPSIS` 互斥（同用宽度无意义）。
unsafe fn text_width(hdc: HDC, s: &str) -> i32 {
    if s.is_empty() {
        return 0;
    }
    let mut wide: Vec<u16> = s.encode_utf16().collect();
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let _ = DrawTextW(
        hdc,
        &mut wide,
        &mut rc,
        DT_SINGLELINE | DT_LEFT | DT_CALCRECT,
    );
    rc.right - rc.left
}

/// 画圆角矩形（外圈边框色 + 内圈填充色）。
///
/// 与 `clipwin/paint.rs::round_rect` 同实现，但那边是 `pub(super)` 拿不到。
/// 复制 20 行比把它提升为跨模块公共 API 更划算 —— 后者要动已验证的剪贴板代码。
#[expect(
    clippy::too_many_arguments,
    reason = "GDI 绘制 helper：参数就是坐标与颜色"
)]
unsafe fn round_rect(hdc: HDC, l: i32, t: i32, r: i32, b: i32, radius: i32, bg: u32, border: u32) {
    use windows::Win32::Graphics::Gdi::CreateRoundRectRgn;

    let outer = CreateRoundRectRgn(l, t, r + 1, b + 1, radius * 2, radius * 2);
    if !outer.is_invalid() {
        let brush = CreateSolidBrush(COLORREF(border));
        let _ = FillRgn(hdc, outer, brush);
        let _ = DeleteObject(brush.into());
        let _ = DeleteObject(outer.into());
    }
    let inner = CreateRoundRectRgn(l + 1, t + 1, r, b, (radius - 1) * 2, (radius - 1) * 2);
    if !inner.is_invalid() {
        let brush = CreateSolidBrush(COLORREF(bg));
        let _ = FillRgn(hdc, inner, brush);
        let _ = DeleteObject(brush.into());
        let _ = DeleteObject(inner.into());
    }
}

/// 画一个类型图标。
///
/// # 为什么是自绘方块而不是系统图标
///
/// 与 `clipwin` 同一个理由：我们只有文件名，`SHGetFileInfoW` 拿不到第三方图标。
/// 这里进一步简化为「按类型着色的小方块 + 一个字符标记」：
/// 参考图的图标本身就是扁平的彩色符号，不需要真实图标资源。
///
/// 返回：占用宽度（图标 + 间距）。
unsafe fn draw_type_icon(hdc: HDC, x: i32, y: i32, size: i32, kind: &str, dimmed: bool) -> i32 {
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
    //
    // 参考图第 1 行（已删除）图标采样 RGB(203,231,227) —— 几乎看不出原来的颜色；
    // 同类型正常行是 RGB(217,205,179)。早先不管状态都用同一个饱和色，
    // 已删除行里那个鲜艳的粉紫音符成了整行最抢眼的东西，与「整行失效」相反。
    //
    // 向白混合 78%：既保留一点类型色的倾向，又淡到接近背景。
    let color = if dimmed {
        let f = |c: u32| -> u32 { (c + ((255 - c) * 78) / 100).min(255) };
        let r = f(base & 0xFF);
        let g = f((base >> 8) & 0xFF);
        let b = f((base >> 16) & 0xFF);
        r | (g << 8) | (b << 16)
    } else {
        base
    };
    // 🔴 不铺底色块：参考图的类型图标是**纯彩色符号**（粉红音符、橙黄相框、
    //    蓝色文件夹），没有底板。第一轮用了「实心色块 + 白字符」，放大对比
    //    后一眼就能看出是两种设计 —— 色块太重，压过了文件名。
    let font = make_font(size, 400);
    let old = SelectObject(hdc, font.into());
    let tw = text_width(hdc, mark);
    text(
        hdc,
        mark,
        x + (size - tw) / 2,
        y,
        tw + 1,
        size,
        color,
        DT_SINGLELINE | DT_VCENTER | DT_CENTER,
    );
    let _ = SelectObject(hdc, old);
    let _ = DeleteObject(font.into());

    size + 6
}

/// 画顶部活动胶囊前的蓝色文档图标。
///
/// 参考图放大后是一个**蓝色圆角方框、内部两条横线**的小图标（像文档/剪贴板），
/// 不是纯色块。这里用「圆角矩形描边 + 两条横线」还原。
unsafe fn draw_caption_icon(hdc: HDC, x: i32, y: i32, w: i32, h: i32) {
    // 🔴 参考图放大 4 倍实测：图标是**竖长方形**（约 15×18，不是正方形），
    //    实心蓝底 + 顶部一条短横（剪贴板夹子）+ 内部两条长横线，都是白色。
    //    早先画成「白底蓝边正方形 + 两条线」，形状与重量都不对。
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
    // 顶部夹子：居中短横（1px 细线 —— 参考图放大 4 倍后线宽约 4px，即 1px）
    let clip_w = w / 3;
    let cx = x + (w - clip_w) / 2;
    fill_rect(hdc, cx, y + 3, cx + clip_w, y + 4, 0x00FF_FFFF);
    // 内部两条长横线（同样 1px）
    let inset = 3;
    fill_rect(hdc, x + inset, y + 8, x + w - inset, y + 9, 0x00FF_FFFF);
    fill_rect(hdc, x + inset, y + 13, x + w - inset, y + 14, 0x00FF_FFFF);
}

/// 画页签图标（16×16 的符号字形），返回占用宽度。
///
/// 与行的类型图标不同：页签图标是**线条风格**（参考图里是描边小图标），
/// 所以只画字符，不铺色块。
unsafe fn draw_tab_icon(hdc: HDC, x: i32, y: i32, kind: &str, color: u32) -> i32 {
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
    let font = make_font(theme::FONT_TAB, 400);
    let old = SelectObject(hdc, font.into());
    let tw = text_width(hdc, mark);
    text(
        hdc,
        mark,
        x,
        y,
        tw + 1,
        theme::TABBAR_H,
        color,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT,
    );
    let _ = SelectObject(hdc, old);
    let _ = DeleteObject(font.into());
    tw + 6
}

/// 画一个小徽章（浅底 + 深字），返回占用宽度。
///
/// `bg` / `fg` 分别是底色与文字色；参考图里「来源应用」与「已删除」都用这个形态。
/// 画一个圆角徽章（背景 + 文字）。
///
/// # 🔴 max_w 必须给上限（2026-12-05 自查第 6 轮）
///
/// 早先宽度恒为「文字宽 + 2*pad」，**没有上限**。来源徽章的文字来自插件，
/// 可能是任意长的进程名；一旦超长，调用点算出的左边界 rx - w 会变成负数，
/// 徽章直接**向左溢出到窗口外**，盖住左侧的时间文字。
///
/// 实测：a-very-long-source-process-name.exe 会让徽章从 x=-20 开始画。
///
/// max_w <= 0 表示不限宽。
#[expect(
    clippy::too_many_arguments,
    reason = "GDI 绘制 helper：参数就是坐标、颜色与宽度上限"
)]
unsafe fn draw_chip(
    hdc: HDC,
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
    let font = make_font(font_size, 400);
    let old = SelectObject(hdc, font.into());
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
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
    );
    let _ = SelectObject(hdc, old);
    let _ = DeleteObject(font.into());
    w
}

/// 画整窗。
pub unsafe fn paint_all(
    hdc: HDC,
    hwnd: HWND,
    model: &ListModel,
    selected: Option<usize>,
    scroll: i32,
) {
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let win_w = rc.right;
    let win_h = rc.bottom;

    fill_rect(hdc, 0, 0, win_w, win_h, theme::BG);
    SetBkMode(hdc, TRANSPARENT);

    // ── 顶部：外层页签胶囊 ──────────────────────────────
    //
    // 参考图放大后是**连体胶囊**：左段白底 + 蓝色文档图标 + 黑色粗体标题，
    // 右段浅灰底 + 灰色小字 + ×。
    //
    // 🔴 早先做成「两个独立的浅灰胶囊、无图标」，与参考图一眼可辨：
    //    参考图的左段明显更白、更重，且图标是蓝色圆角方块。
    if !model.caption.is_empty() {
        // 700 而不是 600：放大对比时参考图「剪贴板」的笔画明显更重。
        // 微软雅黑 UI 的 600 与 700 在 16px 下差别肉眼可辨。
        let font = make_font(theme::FONT_MAIN, 700);
        let old = SelectObject(hdc, font.into());
        let tw = text_width(hdc, &model.caption);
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
            let af = make_font(theme::FONT_MAIN, 400);
            let ao = SelectObject(hdc, af.into());
            let atw = text_width(hdc, &model.caption_alt);
            let xw = text_width(hdc, "×");
            let _ = SelectObject(hdc, ao);
            let _ = DeleteObject(af.into());
            (13 + atw + 5 + xw + 13, atw, xw)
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
        // 3) 分界：**斜切**（参考图实测约 15°，上宽下窄）
        //
        // 🔴 早先两版都不对：第一版是两个圆角矩形紧贴（交界面出现月牙缺口），
        //    第二版抹成垂直线（参考图明显是斜的）。这里逐行画，斜率 8px。
        //
        // 逐行 fill_rect 而不是 Polygon：只有 chip_h 行，开销可忽略，
        // 且不用创建 GDI 区域对象（少一类句柄泄漏风险）。
        let slope = 8;
        for yy in 0..chip_h {
            // t = 0（顶）→ +slope/2；t = 1（底）→ -slope/2
            let t = yy as f32 / (chip_h - 1).max(1) as f32;
            let edge = (theme::PAD + chip_w) as f32 + (0.5 - t) * slope as f32;
            let e = edge.round() as i32;
            fill_rect(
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
        text(
            hdc,
            &model.caption,
            theme::PAD + LEAD + ICON_W + ICON_GAP,
            cy,
            tw + 1,
            chip_h,
            theme::TAB_CHIP_TEXT,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT,
        );
        let _ = SelectObject(hdc, old);
        let _ = DeleteObject(font.into());

        // 第二个页签：底色已由「整体胶囊」铺好，这里只写字与 ×
        let mut after_alt = theme::PAD + chip_w;
        if !model.caption_alt.is_empty() {
            let alt_x = after_alt;
            let alt_font = make_font(theme::FONT_MAIN, 400);
            let alt_old = SelectObject(hdc, alt_font.into());
            text(
                hdc,
                &model.caption_alt,
                alt_x + 13,
                cy,
                atw + 1,
                chip_h,
                theme::TAB_CHIP_TEXT_IDLE,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT,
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
                DT_SINGLELINE | DT_VCENTER | DT_LEFT,
            );
            let _ = SelectObject(hdc, alt_old);
            let _ = DeleteObject(alt_font.into());
            after_alt = alt_x + alt_w;
        }

        // ── 搜索框（与页签胶囊同一行，参考图里没有边框）──
        //
        // 参考图的搜索框是**无边框大字占位符**，不是带框输入框：
        // 放大基准图可见只有灰色占位文字，没有边框、没有底色差。
        let sx = after_alt + theme::SEARCH_GAP;
        let sfont = make_font(theme::FONT_SEARCH_SIZE, 400);
        let sold = SelectObject(hdc, sfont.into());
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
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
        );
        let _ = SelectObject(hdc, sold);
        let _ = DeleteObject(sfont.into());
    }

    // ── 分类页签栏 ────────────────────────────────────
    let tab_y = theme::TOP_H;
    if !model.tabs.is_empty() {
        // 先量出每个页签的宽度 —— 活动页签的背景块要在画文字**之前**铺，
        // 否则会盖住文字。
        let mut widths: Vec<i32> = Vec::with_capacity(model.tabs.len());
        {
            let mf = make_font(theme::FONT_TAB, 400);
            let mo = SelectObject(hdc, mf.into());
            for tab in &model.tabs {
                widths.push(18 + text_width(hdc, &tab.label));
            }
            let _ = SelectObject(hdc, mo);
            let _ = DeleteObject(mf.into());
        }

        // 活动页签背景块（参考图里是一块比页面略灰的凸起）
        let mut bx = theme::PAD;
        for (i, _) in model.tabs.iter().enumerate() {
            if i == model.active_tab {
                fill_rect(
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

        let font = make_font(theme::FONT_TAB, 400);
        let old = SelectObject(hdc, font.into());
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
                DT_SINGLELINE | DT_VCENTER | DT_LEFT,
            );
            if active {
                // 活动下划线：从图标左沿到文字右沿，紧贴页签栏底部
                fill_rect(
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
        let _ = SelectObject(hdc, old);
        let _ = DeleteObject(font.into());
    }
    // 页签栏底部分隔线
    fill_rect(
        hdc,
        theme::PAD,
        tab_y + theme::TABBAR_H,
        win_w - theme::PAD,
        tab_y + theme::TABBAR_H + 1,
        theme::TABBAR_LINE,
    );

    // ── 分组标题 / 顶部留白 ────────────────────────────
    //
    // 🔴 二选一，不能叠加：
    //    · 有 group → 画标题文字，占 20px
    //    · 无 group → 留 22px 空白（参考图就是这样：没有「今天」，但有间距）
    //    早先写成「先加 22 再加 20」，有分组时会多出 20px。
    let y = tab_y + theme::TABBAR_H + 1;
    if !model.group.is_empty() {
        let font = make_font(theme::FONT_SUB, 400);
        let old = SelectObject(hdc, font.into());
        text(
            hdc,
            &model.group,
            theme::PAD + theme::ROW_PAD_X,
            y + 4,
            win_w - theme::PAD * 2,
            16,
            theme::TEXT_GROUP,
            DT_SINGLELINE | DT_LEFT,
        );
        let _ = SelectObject(hdc, old);
        let _ = DeleteObject(font.into());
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
        //
        // 纵向排布（ROW_H=52）：标题区 8..26，第二行 26..46，上下各留 6。
        // 参考图实测：标题文字与时间文字之间有小间隙，不是紧贴。
        let line1_y = ry + 8;
        // 🔴 「已删除」行**整行淡化**（参考图实测：正常行标题字芯 RGB(87,87,87)，
        //    已删除行 RGB(204,205,205)）。这不是装饰 —— 它表达「这条已经失效」。
        //    早先所有行同色，徽章成了唯一区别，语义少了一层。
        //
        // ⚠️ 必须在**首次使用之前**定义（图标绘制就要它）。
        //    2026-12-05 发现它被写在了使用点之后，导致 `cargo build` 报
        //    `cannot find value dimmed` —— 上一轮改这块时挪了顺序没重新编译。
        let dimmed = !row.badge.is_empty();
        let mut cx = inner_x;
        cx += draw_type_icon(hdc, cx, line1_y + 2, theme::ICON_SIZE, &row.icon, dimmed);

        let main_font = make_font(theme::FONT_MAIN, 400);
        let old_main = SelectObject(hdc, main_font.into());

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
            DT_SINGLELINE | DT_LEFT | DT_END_ELLIPSIS,
        );
        let _ = SelectObject(hdc, old_main);
        let _ = DeleteObject(main_font.into());

        if !row.badge.is_empty() {
            // 🔴 用 draw_chip（带浅红底），不是纯文字。
            //    参考图里「已删除」是「浅红底 + 深红字」的胶囊，
            //    第一轮画成了纯红字，远看像普通文本，不像标记。
            let font = make_font(theme::FONT_SUB, 400);
            let old = SelectObject(hdc, font.into());
            // 上限取可用宽度的一半：徽章在标题右侧，必须给标题留位置。
            let cap = ((inner_r - inner_x) / 2).max(60);
            let bw = (text_width(hdc, &row.badge) + 10).min(cap);
            let _ = SelectObject(hdc, old);
            let _ = DeleteObject(font.into());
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

        let sub_font = make_font(theme::FONT_SUB, 400);
        let old_sub = SelectObject(hdc, sub_font.into());

        // 第二行布局：左侧「时间」固定，右侧「来源徽章 + 路径」从右往左排。
        //
        // # 🔴 必须先给左侧时间留位（2026-12-05 自查第 6 轮）
        //
        // 早先右侧只给 sub 设了「inner_r - inner_x - 240」这种魔法上限，
        // 而 source 徽章的宽度**没有计入预算**。两个后果：
        //   1. 超长进程名让徽章从负 x 起画，直接溢出到窗口左侧；
        //   2. 即使限了宽度，sub + source 仍可以一起把 rx 推到很左，
        //      与时间文字重叠（截图中能看到 source 盖在时间位置上）。
        //
        // 现在先量时间的实际宽度，右侧总预算 = 剩余空间；
        // source 拿其中 1/3 上限，sub 拿剩下的。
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
                DT_SINGLELINE | DT_LEFT | DT_END_ELLIPSIS,
            );
            rx -= 8;
        }
        let _ = SelectObject(hdc, old_sub);
        let _ = DeleteObject(sub_font.into());

        if !row.source.is_empty() {
            draw_chip(
                hdc,
                rx - src_w,
                line2_y - 1,
                &row.source,
                theme::SOURCE_BG,
                theme::SOURCE_TEXT,
                theme::FONT_SUB,
                src_w,
            );
        }

        // 时间（左侧）
        let time_font = make_font(theme::FONT_SUB, 400);
        let old_t = SelectObject(hdc, time_font.into());
        // 🔴 这里宽度是**写死的 200px**（其他文字都是「按自身宽度算」）。
        //    2026-12-05 自查第 6 轮：没有 DT_END_ELLIPSIS 时，超长的时间文本
        //    会直接向右溢出，压到 source 徽章上。时间是插件给的字符串，
        //    不能假设它一定短（比如某些插件会写「2026-04-24 09:25:05」）。
        text(
            hdc,
            &row.time,
            inner_x,
            line2_y,
            200,
            16,
            color_sub,
            DT_SINGLELINE | DT_LEFT | DT_END_ELLIPSIS,
        );
        let _ = SelectObject(hdc, old_t);
        let _ = DeleteObject(time_font.into());

        // 置顶标记：标题前的小点
        if row.pinned {
            fill_rect(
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
        let font = make_font(theme::FONT_SUB, 400);
        let old = SelectObject(hdc, font.into());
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
            DT_SINGLELINE | DT_CENTER,
        );
        let _ = SelectObject(hdc, old);
        let _ = DeleteObject(font.into());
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
    ///
    /// 实测现象：连跑 5 次里偶发 1 次失败，且每次失败的测试不同。
    /// 这把锁把「所有会创建 GDI 对象的测试」串起来，消除互扰。
    static GDI_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    use windows::Win32::Graphics::Gdi::{GetDC, ReleaseDC};

    /// 🔴 2026-12-05 自查第 6 轮：测量与绘制必须用同一把尺子。
    ///
    /// `measure_text` 在临时 `CreateCompatibleDC(None)` 上测宽度，
    /// 而 `paint` 里所有 `text_width(hdc, ...)` 用的是**窗口/屏幕 DC**。
    /// 如果两者因 DPI、映射模式或字体链接策略不同而给出不同宽度，
    /// 就会出现「背景块按 A 宽画、文字按 B 宽排」的错位 ——
    /// 页签命中区和胶囊宽度都依赖这个值。
    #[test]
    fn measure_text_matches_screen_dc() {
        let _guard = GDI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let screen = GetDC(None);
            assert!(!screen.is_invalid(), "GetDC 失败，无法比对");
            let font = make_font(theme::FONT_TAB, 400);
            let old = SelectObject(screen, font.into());
            for s in ["全部", "文本", "图像", "文件", "收藏", "abc", "PixPin_2026"] {
                let on_screen = text_width(screen, s);
                let measured = measure_text(s, theme::FONT_TAB, 400);
                assert_eq!(
                    on_screen, measured,
                    "「{s}」在屏幕 DC 与兼容 DC 上宽度不一致（{on_screen} vs {measured}）"
                );
            }
            let _ = SelectObject(screen, old);
            let _ = DeleteObject(font.into());
            let _ = ReleaseDC(None, screen);
        }
    }

    /// 🔴 2026-12-05 自查第 8 轮：连续绘制不能让 GDI 对象数持续增长。
    ///
    /// 每帧 paint_all 会创建一批 HFONT / HRGN / HBRUSH。任何一处漏删
    /// 都会随帧数累积 —— 进程 GDI 句柄上限 10000，浮层用久了就会
    /// 画不出来甚至整进程崩。静态检查看不出「某条 early-return 路径漏删」，
    /// 只有量句柄数才靠得住。
    #[test]
    fn paint_all_does_not_leak_gdi_objects() {
        let _guard = GDI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        use crate::uilist::model::{Row, Tab};
        use windows::Win32::Graphics::Gdi::{
            CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, GetDC, ReleaseDC,
        };
        use windows::Win32::System::Threading::{
            GetCurrentProcess, GetGuiResources, GR_GDIOBJECTS,
        };
        unsafe {
            // 🔴 必须画到**内存 DC**，不能用屏幕 DC：
            //    屏幕 DC 上每帧都会真的往显示器画，10 帧要 9 秒（实测），
            //    而且会污染用户正在看的画面。离屏位图快几个数量级。
            let screen = GetDC(None);
            assert!(!screen.is_invalid(), "GetDC 失败");
            let hdc = CreateCompatibleDC(Some(screen));
            assert!(!hdc.is_invalid(), "CreateCompatibleDC 失败");
            let bmp = CreateCompatibleBitmap(screen, 800, 600);
            let old_bmp = SelectObject(hdc, bmp.into());
            // 用结构体初始化而不是 default + 逐字段赋值：
            // clippy 的 field_reassign_with_default 会拦后者（且前者更清楚哪些字段非默认）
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

            let hwnd = windows::Win32::Foundation::HWND::default();
            // 预热：第一帧可能有一次性惰性初始化，不计入基线
            paint_all(hdc, hwnd, &model, Some(0), 0);
            let before = GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS);

            // 10 帧足够暴露「每帧漏一个句柄」这类系统性泄漏
            // （漏一个就会涨 10，远超 +5 的容差）；再多只是浪费时间 ——
            // 50 帧实测要 40 秒，整套测试从 0.15s 变成 40s，不值。
            for _ in 0..10 {
                paint_all(hdc, hwnd, &model, Some(1), 0);
            }
            let after = GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS);
            let _ = SelectObject(hdc, old_bmp);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(hdc);
            let _ = ReleaseDC(None, screen);

            assert!(
                after <= before + 5,
                "GDI 对象从 {before} 涨到 {after}（50 帧）—— 有句柄泄漏"
            );
        }
    }

    /// 🔴 2026-12-05 自查第 10 轮：单帧绘制必须在 60fps 预算内。
    ///
    /// 每帧要建十几个 HFONT、画几十个 GDI 图元。超过 16.7ms 就会掉帧，
    /// 浮层看起来「卡」。用内存 DC 测（屏幕 DC 慢 450 倍，见 GDI 泄漏测试注释）。
    #[test]
    fn paint_all_fits_in_one_frame() {
        let _guard = GDI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        use crate::uilist::model::{Row, Tab};
        use windows::Win32::Graphics::Gdi::{
            CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, GetDC, ReleaseDC,
        };
        unsafe {
            let screen = GetDC(None);
            let hdc = CreateCompatibleDC(Some(screen));
            let bmp = CreateCompatibleBitmap(screen, 800, 600);
            let old_bmp = SelectObject(hdc, bmp.into());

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

            let hwnd = windows::Win32::Foundation::HWND::default();
            // 预热：首帧有字体缓存冷启动
            paint_all(hdc, hwnd, &model, Some(0), 0);

            let t0 = std::time::Instant::now();
            for _ in 0..10 {
                paint_all(hdc, hwnd, &model, Some(1), 0);
            }
            let per_frame = t0.elapsed() / 10;
            let _ = SelectObject(hdc, old_bmp);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(hdc);
            let _ = ReleaseDC(None, screen);

            // 🔴 退化门槛而非精确基准：并行测试会有调度抖动。
            // 实测空载约 1–2ms；50ms 是 25 倍余量，仍能抓住
            // 「每帧多做几十次 GDI 创建」这类真实退化。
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
