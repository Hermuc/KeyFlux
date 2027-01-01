//! winsafe 安全 GDI 绘制辅助。
//!
//! 所有函数都接收 `&winsafe::HDC`，不接触裸 `HDC`。上层绘制模块从
//! `BeginPaint()` 守卫或兼容 DC 取得 `&HDC` 后直接调用。

use winsafe::{self as w, co};

/// KeyFlux 统一字体族。
pub const FONT_FACE: &str = "Microsoft YaHei UI";

/// 主题里的 `COLORREF`（`0x00BBGGRR`）转 winsafe `COLORREF`。
pub fn colorref(value: u32) -> w::COLORREF {
    w::COLORREF::from_rgb(
        (value & 0xFF) as u8,
        ((value >> 8) & 0xFF) as u8,
        ((value >> 16) & 0xFF) as u8,
    )
}

/// 字体粗细数字转 winsafe 常量。
pub fn fw(value: i32) -> co::FW {
    match value {
        i32::MIN..=150 => co::FW::THIN,
        151..=250 => co::FW::EXTRALIGHT,
        251..=350 => co::FW::LIGHT,
        351..=450 => co::FW::NORMAL,
        451..=550 => co::FW::MEDIUM,
        551..=650 => co::FW::SEMIBOLD,
        651..=750 => co::FW::BOLD,
        751..=850 => co::FW::EXTRABOLD,
        851..=950 => co::FW::ULTRABOLD,
        _ => co::FW::HEAVY,
    }
}

/// 创建字体（负高度按字符高度，与旧 `CreateFontW(-size, ...)` 一致）。
pub fn make_font(
    face: &str,
    height_px: i32,
    weight: i32,
    quality: co::QUALITY,
) -> w::SysResult<w::guard::DeleteObjectGuard<w::HFONT>> {
    let mut pitch = co::PITCH::DEFAULT;
    pitch.add_family(co::FF::DONTCARE);
    w::HFONT::CreateFont(
        w::SIZE {
            cx: 0,
            cy: -height_px,
        },
        0,
        0,
        fw(weight),
        false,
        false,
        false,
        co::CHARSET::DEFAULT,
        co::OUT_PRECIS::DEFAULT,
        co::CLIP::DEFAULT_PRECIS,
        quality,
        pitch,
        face,
    )
}

/// 用纯色填充矩形。
pub fn fill_rect(hdc: &w::HDC, l: i32, t: i32, r: i32, b: i32, color: u32) {
    let brush = w::HBRUSH::CreateSolidBrush(colorref(color));
    if let Ok(brush) = brush {
        let rc = w::RECT {
            left: l,
            top: t,
            right: r,
            bottom: b,
        };
        let _ = hdc.FillRect(rc, &brush);
    }
}

/// 圆角矩形：先画外框（边框色），再画内缩 1px 的填充（底色）。
///
/// 用 GDI 路径（BeginPath/RoundRect/EndPath/FillPath）而不是 `HRGN::CreateRoundRectRgn`
/// （winsafe 0.0.29 该函数把 top 传了两次，生成的区域高度为 0）。
#[expect(
    clippy::too_many_arguments,
    reason = "GDI 绘制 helper：参数就是坐标与颜色"
)]
pub fn round_rect(hdc: &w::HDC, l: i32, t: i32, r: i32, b: i32, radius: i32, bg: u32, border: u32) {
    let draw = |rect: w::RECT, color: u32, radius: i32| {
        let Ok(brush) = w::HBRUSH::CreateSolidBrush(colorref(color)) else {
            return;
        };
        let Ok(pen) = w::HPEN::CreatePen(co::PS::NULL, 0, colorref(color)) else {
            return;
        };
        let _b = hdc.SelectObject(&*brush);
        let _p = hdc.SelectObject(&*pen);
        if hdc.BeginPath().is_ok() {
            let _ = hdc.RoundRect(
                rect,
                w::SIZE {
                    cx: radius,
                    cy: radius,
                },
            );
            if hdc.EndPath().is_ok() {
                let _ = hdc.FillPath();
            }
        }
    };
    draw(
        w::RECT {
            left: l,
            top: t,
            right: r + 1,
            bottom: b + 1,
        },
        border,
        radius,
    );
    draw(
        w::RECT {
            left: l + 1,
            top: t + 1,
            right: r,
            bottom: b,
        },
        bg,
        (radius - 1).max(0),
    );
}

/// 设置透明背景模式。
pub fn set_transparent_mode(hdc: &w::HDC) {
    let _ = hdc.SetBkMode(co::BKMODE::TRANSPARENT);
}

/// 用 `HDC::DrawText` 绘制单色文本（`rect` 会被原地更新）。
pub fn draw_text(hdc: &w::HDC, text: &str, rect: &mut w::RECT, color: u32, format: co::DT) -> i32 {
    if text.is_empty() {
        return 0;
    }
    let _ = hdc.SetBkMode(co::BKMODE::TRANSPARENT);
    let _ = hdc.SetTextColor(colorref(color));
    hdc.DrawText(text, rect, format).unwrap_or(0)
}

/// 文本像素宽度（当前选中字体）。
pub fn text_width(hdc: &w::HDC, text: &str) -> i32 {
    if text.is_empty() {
        return 0;
    }
    hdc.GetTextExtentPoint32(text).map(|sz| sz.cx).unwrap_or(0)
}

/// 测量多行/单行文本高度（`DrawText` + `DT_CALCRECT`）。
pub fn measure_text_height(hdc: &w::HDC, text: &str, width: i32, format: co::DT) -> i32 {
    let mut rc = w::RECT {
        left: 0,
        top: 0,
        right: width,
        bottom: 0,
    };
    let flags = format | co::DT::CALCRECT;
    let _ = hdc.DrawText(text, &mut rc, flags);
    rc.bottom - rc.top
}

/// 保存/恢复 DC。
pub fn save_dc(hdc: &w::HDC) -> Option<i32> {
    hdc.SaveDC().ok()
}

/// 恢复 DC。
pub fn restore_dc(hdc: &w::HDC, saved: i32) -> bool {
    hdc.RestoreDC(saved).is_ok()
}

/// 与矩形求交裁剪。
pub fn intersect_clip_rect(hdc: &w::HDC, l: i32, t: i32, r: i32, b: i32) {
    let _ = hdc.IntersectClipRect(w::RECT {
        left: l,
        top: t,
        right: r,
        bottom: b,
    });
}
