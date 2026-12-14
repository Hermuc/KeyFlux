//! 剪贴板卡片窗口的绘制层。
//!
//! 只负责「把状态画出来」：配色、圆角、字体、逐卡片绘制。
//! 不持有窗口句柄、不处理消息——那些在 mod.rs。

use kf_core::clipboard_history::format;
use kf_core::clipboard_history::SubKind;
use windows::Win32::Foundation::{COLORREF, HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, SelectObject, SetBkMode, SetTextColor,
    DRAW_TEXT_FORMAT, DT_END_ELLIPSIS, DT_LEFT, DT_SINGLELINE, DT_WORDBREAK, HDC, TRANSPARENT,
};
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

use super::{CARDS, PAD, QUERY, SCROLL, SEARCH_H, SELECTED};

// 🔴 窗口背景比卡片深一档：0xF7F7F7 与纯白只差 8/255，圆角的抗锯齿过渡肉眼几乎不可见。
//    改成 0xEFEFEF 后，圆角与卡片的边界才清楚（6 倍放大对比确认）。
const BG: u32 = 0x00EF_EFEF;
const CARD_BG: u32 = 0x00FF_FFFF;
const CARD_BORDER: u32 = 0x00D6_D6D6;
const CARD_SEL_BG: u32 = 0x00EA_F3FF;
const CARD_SEL_BORDER: u32 = 0x00DE_6000;
const TEXT_MAIN: u32 = 0x0020_2020;
const TEXT_SUB: u32 = 0x0088_8888;
const TEXT_GROUP: u32 = 0x0066_6666;
const SEARCH_BG: u32 = 0x00FF_FFFF;
const SEARCH_BORDER: u32 = 0x00C8_C8C8;
const ACCENT: u32 = 0x00DE_6000;

use crate::gdi::fill_rect;

// ── 绘制 ────────────────────────────────────────────────────

#[expect(
    clippy::too_many_arguments,
    reason = "GDI 绘制 helper：参数就是坐标与颜色"
)]
unsafe fn round_rect(hdc: HDC, l: i32, t: i32, r: i32, b: i32, radius: i32, bg: u32, border: u32) {
    use windows::Win32::Graphics::Gdi::{CreateRoundRectRgn, FillRgn};

    // 🔴 用「区域」画圆角而不是 RoundRect：实测 RoundRect 在本项目的画笔/画刷组合下
    //    画出来仍是直角（6 倍放大确认）。CreateRoundRectRgn 生成精确的圆角区域。
    //
    // 画法：外圈圆角区域填**边框色**，内圈（内缩 1px）填**背景色**。
    // 剩下的 1px 外圈就是圆角边框。
    let outer = CreateRoundRectRgn(l, t, r + 1, b + 1, radius * 2, radius * 2);
    if !outer.is_invalid() {
        let bbrush = CreateSolidBrush(COLORREF(border));
        let _ = FillRgn(hdc, outer, bbrush);
        let _ = DeleteObject(bbrush.into());
        let _ = DeleteObject(outer.into());
    }

    let inner = CreateRoundRectRgn(l + 1, t + 1, r, b, (radius - 1) * 2, (radius - 1) * 2);
    if !inner.is_invalid() {
        let fbrush = CreateSolidBrush(COLORREF(bg));
        let _ = FillRgn(hdc, inner, fbrush);
        let _ = DeleteObject(fbrush.into());
        let _ = DeleteObject(inner.into());
    }
}

/// 两个 BGR 颜色按 t（0=外层色，1=内层色）线性混合。
fn blend_bgr(outer: u32, inner: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let orr = (outer & 0xFF) as f32;
    let og = ((outer >> 8) & 0xFF) as f32;
    let ob = ((outer >> 16) & 0xFF) as f32;
    let ir = (inner & 0xFF) as f32;
    let ig = ((inner >> 8) & 0xFF) as f32;
    let ib = ((inner >> 16) & 0xFF) as f32;
    let r = (orr + (ir - orr) * t) as u32;
    let g = (og + (ig - og) * t) as u32;
    let b = (ob + (ib - ob) * t) as u32;
    (b << 16) | (g << 8) | r
}

/// 画一个圆角矩形的第 i 个角（逐像素抗锯齿）。
///
/// # 参数
/// - `cx, cy`：圆角的圆心
/// - `sx, sy`：象限方向（-1 或 1）
unsafe fn paint_corner(hdc: HDC, x0: i32, y0: i32, radius: i32, outer: u32, inner: u32) {
    use windows::Win32::Graphics::Gdi::SetPixelV;
    let r = radius as f32;
    // 直接遍历 radius x radius 的方块区域（x0/y0 是区域左上角）。
    //
    // 🔴 不要用「圆心 + 正负方向」的写法：早先那版用 cx+dx / cy-dy 组合，
    //    结果漏掉区域最右/最下一列（表现为卡片右上角一个突出的白色小三角）。
    for dy in 0..radius {
        for dx in 0..radius {
            let px = x0 + dx;
            let py = y0 + dy;
            // 像素中心 (dx+0.5, dy+0.5) 到圆心 (radius, radius) 的距离
            let ddx = r - dx as f32 - 0.5;
            let ddy = r - dy as f32 - 0.5;
            let dist = (ddx * ddx + ddy * ddy).sqrt();
            let cov = (r + 0.5 - dist).clamp(0.0, 1.0);
            // 🔴 cov <= 0 也要画（画成外层色），不能 continue。
            //    跳过会留下「未绘制」的颜色（实测是白色），在卡片圆角外侧
            //    形成一个刺眼的白三角。
            let color = if cov >= 1.0 {
                inner
            } else if cov <= 0.0 {
                outer
            } else {
                blend_bgr(outer, inner, cov)
            };
            let _ = SetPixelV(hdc, px, py, COLORREF(color));
        }
    }
}

/// 手绘抗锯齿圆角矩形（填充）。
///
/// # 为什么不用 GDI+ / RoundRect / CreateRoundRectRgn
///
/// - `RoundRect`：在本项目的画笔组合下画出来是直角（实测）
/// - `CreateRoundRectRgn`：区域是二值的，圆角边缘是阶梯（6 倍放大可见）
/// - GDI+：windows crate 只提供 C 风格定义，没有 GraphicsPath 等 C++ 类
///
/// 所以直接逐像素算覆盖率：中间用矩形快速填充，**只对四个角**做 10×10 的
/// 浮点混合（每个卡片 4×100 像素，开销可忽略）。
#[expect(
    clippy::too_many_arguments,
    reason = "GDI 抗锯齿圆角 helper：参数就是坐标/颜色/半径"
)]
unsafe fn round_rect_aa(
    hdc: HDC,
    l: i32,
    t: i32,
    r: i32,
    b: i32,
    radius: i32,
    outer: u32,
    inner: u32,
) {
    if radius <= 0 {
        fill_rect(hdc, l, t, r, b, inner);
        return;
    }
    // 主体三段（避开四角）
    fill_rect(hdc, l + radius, t, r - radius, b, inner);
    fill_rect(hdc, l, t + radius, l + radius, b - radius, inner);
    fill_rect(hdc, r - radius, t + radius, r, b - radius, inner);
    // 四角
    paint_corner(hdc, l, t, radius, outer, inner);
    paint_corner(hdc, r - radius, t, radius, outer, inner);
    paint_corner(hdc, l, b - radius, radius, outer, inner);
    paint_corner(hdc, r - radius, b - radius, radius, outer, inner);
}

unsafe fn make_font(size: i32, weight: i32) -> windows::Win32::Graphics::Gdi::HFONT {
    let face: Vec<u16> = "Microsoft YaHei UI"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    CreateFontW(
        -size,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        windows::Win32::Graphics::Gdi::DEFAULT_CHARSET,
        windows::Win32::Graphics::Gdi::OUT_DEFAULT_PRECIS,
        windows::Win32::Graphics::Gdi::CLIP_DEFAULT_PRECIS,
        // 🔴 ANTIALIASED_QUALITY 是**灰度**抗锯齿；CLEARTYPE_QUALITY 是亚像素抗锯齿，
        //    在白色卡片上会留下橙/蓝色条纹（6 倍放大实测），看起来就是「字体发虚」。
        //    分层窗口（WS_EX_LAYERED）上尤其明显：ClearType 的颜色无法与背景正确混合。
        windows::Win32::Graphics::Gdi::ANTIALIASED_QUALITY,
        u32::from(windows::Win32::Graphics::Gdi::DEFAULT_PITCH.0)
            | u32::from(windows::Win32::Graphics::Gdi::FF_DONTCARE.0),
        windows::core::PCWSTR(face.as_ptr()),
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "GDI 绘制 helper：参数就是文本矩形与颜色"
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
    SetTextColor(hdc, COLORREF(color));
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    let mut rc = RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    };
    let _ = DrawTextW(hdc, &mut wide, &mut rc, flags);
}

/// 来源应用徽标：圆角方块 + 应用名首字母。
///
/// # 为什么不用系统图标
///
/// 我们只存了 exe 的**文件名**（不存完整路径，避免隐私与失效）。
/// SHGetFileInfoW 需要完整路径才能取图标；仅凭文件名只能查到 System32 里的
/// 系统程序，第三方应用一律失败。字母徽标在任何应用上都能显示，且视觉统一。
pub(super) unsafe fn draw_source_badge(hdc: HDC, x: i32, y: i32, name: &str) {
    use windows::Win32::Graphics::Gdi::DT_CENTER;
    let ch = name.chars().next().unwrap_or('?').to_ascii_uppercase();
    // 用首字母的 ASCII 值选一个稳定颜色：同一应用每次都是同一色。
    const PALETTE: [u32; 6] = [
        0x00DE_6000, // 蓝
        0x0055_8A2B, // 绿
        0x0080_3FB8, // 紫
        0x00A0_5A2D, // 橙
        0x00B0_6A00, // 青
        0x0099_5555, // 暗红
    ];
    let color = PALETTE[(ch as usize) % PALETTE.len()];
    // 用 fill_rect 而不是 round_rect：18px 的小方块下 RoundRect 的圆角会吃掉
    // 大部分面积，实测画出来几乎不可见。方形徽标在视觉上也更清爽。
    fill_rect(hdc, x, y, x + 18, y + 18, color);
    let font = make_font(11, 700);
    let old = SelectObject(hdc, font.into());
    SetTextColor(hdc, COLORREF(0x00FF_FFFF));
    let mut w: Vec<u16> = ch.to_string().encode_utf16().collect();
    let mut rc = RECT {
        left: x,
        top: y + 2,
        right: x + 18,
        bottom: y + 18,
    };
    let _ = DrawTextW(hdc, &mut w, &mut rc, DT_CENTER | DT_SINGLELINE);
    let _ = SelectObject(hdc, old);
    let _ = DeleteObject(font.into());
}

/// 类型标签文本。
pub(super) fn sub_label(sub: Option<SubKind>) -> &'static str {
    match sub {
        Some(SubKind::Url) => "链接",
        Some(SubKind::Email) => "邮箱",
        Some(SubKind::Color) => "颜色",
        Some(SubKind::Path) => "路径",
        Some(SubKind::Code) => "代码",
        // 来自更新版本的子类型：本版本不认识，按普通文本展示。
        Some(SubKind::Unknown) => "文本",
        None => "文本",
    }
}

/// 类型对应的强调色（用于左侧竖条）。
pub(super) fn sub_color(sub: Option<SubKind>) -> u32 {
    match sub {
        Some(SubKind::Url) => 0x00DE_6000,   // 蓝
        Some(SubKind::Email) => 0x00B0_6A00, // 青
        Some(SubKind::Color) => 0x0080_3FB8, // 紫
        Some(SubKind::Path) => 0x0055_8A2B,  // 绿
        Some(SubKind::Code) => 0x00A0_5A2D,  // 橙
        // 未知子类型用普通文本的灰色，避免给出误导性的分类色。
        Some(SubKind::Unknown) => 0x0099_9999, // 灰
        None => 0x0099_9999,                   // 灰
    }
}

pub(super) unsafe fn paint_all(hdc: HDC, hwnd: HWND) {
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let win_w = rc.right;
    let win_h = rc.bottom;

    fill_rect(hdc, 0, 0, win_w, win_h, BG);
    SetBkMode(hdc, TRANSPARENT);

    // ── 搜索框 ──
    let query = QUERY.lock().map(|q| q.clone()).unwrap_or_default();
    let sx = PAD;
    let sy = PAD;
    let sw = win_w - PAD * 2;
    // 搜索框：直角（只有窗口外壳才有圆角）
    fill_rect(hdc, sx, sy, sx + sw, sy + SEARCH_H - 8, SEARCH_BORDER);
    fill_rect(
        hdc,
        sx + 1,
        sy + 1,
        sx + sw - 1,
        sy + SEARCH_H - 9,
        SEARCH_BG,
    );
    let font = make_font(15, 400);
    let old = SelectObject(hdc, font.into());
    if query.is_empty() {
        draw_text(
            hdc,
            "搜索剪贴板历史…",
            sx + 14,
            sy + 8,
            sw - 28,
            24,
            TEXT_SUB,
            DT_LEFT | DT_SINGLELINE,
        );
    } else {
        draw_text(
            hdc,
            &query,
            sx + 14,
            sy + 8,
            sw - 28,
            24,
            TEXT_MAIN,
            DT_LEFT | DT_SINGLELINE,
        );
    }
    let _ = SelectObject(hdc, old);
    let _ = DeleteObject(font.into());

    // ── 卡片 ──
    let cards = CARDS.lock().map(|c| c.clone()).unwrap_or_default();
    let selected = SELECTED.lock().map(|s| *s).unwrap_or(0);
    let scroll = SCROLL.lock().map(|s| *s).unwrap_or(0);

    // 🔴 必须把卡片区裁到「搜索框下方 ~ 窗口底部」。
    //    不裁的话滚动时卡片会画到搜索框上面、以及窗口底部之外
    //    （底部那部分虽然被 SetWindowRgn 截掉，但搜索框区域是实打实会被覆盖）。
    let list_top = PAD + SEARCH_H;
    let list_bottom = win_h - PAD;
    // 用 SaveDC/RestoreDC 保存整个 DC 状态（含裁剪区），比手工保存 HRGN 可靠：
    // SelectClipRgn(hdc, None) 返回的是 int（区域类型），不是句柄，没法用来恢复。
    let saved_dc = windows::Win32::Graphics::Gdi::SaveDC(hdc);
    let clip = windows::Win32::Graphics::Gdi::CreateRectRgn(0, list_top, win_w, list_bottom);
    let _ = windows::Win32::Graphics::Gdi::SelectClipRgn(hdc, Some(clip));

    for (i, c) in cards.iter().enumerate() {
        let y = c.y - scroll;
        if y + c.h < SEARCH_H + PAD || y > win_h {
            continue;
        }
        if c.is_group {
            let f = make_font(12, 600);
            let o = SelectObject(hdc, f.into());
            draw_text(
                hdc,
                &c.group_label,
                PAD + 4,
                y + 6,
                win_w - PAD * 2,
                20,
                TEXT_GROUP,
                DT_LEFT | DT_SINGLELINE,
            );
            let _ = SelectObject(hdc, o);
            let _ = DeleteObject(f.into());
            continue;
        }

        let is_sel = i == selected;
        let cx = PAD;
        let cw = win_w - PAD * 2;
        let card_bg = if is_sel { CARD_SEL_BG } else { CARD_BG };
        let card_border = if is_sel { CARD_SEL_BORDER } else { CARD_BORDER };
        // 卡片：直角（只有窗口外壳才有圆角）
        fill_rect(hdc, cx, y, cx + cw, y + c.h, card_border);
        fill_rect(hdc, cx + 1, y + 1, cx + cw - 1, y + c.h - 1, card_bg);

        // 左侧类型竖条（4px）
        // 类型色条：圆角胶囊，内缩避开卡片圆角
        let bar = sub_color(c.item.sub);
        fill_rect(hdc, cx + 7, y + 14, cx + 11, y + c.h - 14, bar);

        // 来源应用徽标（有来源才画）
        let text_x = if let Some(src) = &c.item.source {
            draw_source_badge(hdc, cx + 12, y + 10, src);
            cx + 38
        } else {
            cx + 14
        };

        // 内容预览（2 行）
        let f1 = make_font(14, 400);
        let o1 = SelectObject(hdc, f1.into());
        let preview: String = c.item.text.lines().take(2).collect::<Vec<_>>().join("\n");
        draw_text(
            hdc,
            &preview,
            text_x,
            y + 8,
            cw - text_x + cx - 12,
            38,
            TEXT_MAIN,
            DT_LEFT | DT_WORDBREAK | DT_END_ELLIPSIS,
        );
        let _ = SelectObject(hdc, o1);
        let _ = DeleteObject(f1.into());

        // 底部：类型 · 时间 · 来源
        let f2 = make_font(11, 400);
        let o2 = SelectObject(hdc, f2.into());
        let now = crate::clipwatch::unix_now();
        // 用 updated（最近使用）而不是 created（首次入库）：列表按 updated 排序，
        // 显示也该用同一个时间基准，否则「刚复制过的旧条目」会显示成很久以前。
        let rel = format::relative_time(c.item.updated, now);
        let mut meta = format!("{}  ·  {}", sub_label(c.item.sub), rel);
        if let Some(src) = &c.item.source {
            meta.push_str("  ·  ");
            meta.push_str(src);
        }
        draw_text(
            hdc,
            &meta,
            text_x,
            y + c.h - 22,
            cw - text_x + cx - 12,
            18,
            TEXT_SUB,
            DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
        let _ = SelectObject(hdc, o2);
        let _ = DeleteObject(f2.into());
    }

    // 恢复 DC 状态（含裁剪区）并释放区域
    let _ = windows::Win32::Graphics::Gdi::RestoreDC(hdc, saved_dc);
    let _ = windows::Win32::Graphics::Gdi::DeleteObject(clip.into());
}
