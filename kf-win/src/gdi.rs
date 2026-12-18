//! GDI RAII 辅助与 snake_case 封装（旧调用点）；实现委托 `api`。

use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::{
    ANTIALIASED_QUALITY, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH,
    DRAW_TEXT_FORMAT, DT_CALCRECT, DT_LEFT, DT_SINGLELINE, FF_DONTCARE, HBRUSH, HDC, HFONT,
    HGDIOBJ, OUT_DEFAULT_PRECIS, TRANSPARENT,
};

use crate::api;
use crate::strings::wide;

/// 字体族：微软雅黑 UI（uilist 的既定字体；各绘制模块可传自己的族名）。
pub const FONT_FACE: &str = "Microsoft YaHei UI";

/// 字体句柄的 RAII 包装（自动 `DeleteObject`）。
pub struct OwnedFont {
    h: HFONT,
}

impl OwnedFont {
    pub fn handle(&self) -> HFONT {
        self.h
    }
}

impl Drop for OwnedFont {
    fn drop(&mut self) {
        let _ = api::DeleteObject(HGDIOBJ(self.h.0));
    }
}

/// 纯色画刷 RAII。
struct OwnedBrush {
    h: HBRUSH,
}

impl OwnedBrush {
    fn handle(&self) -> HBRUSH {
        self.h
    }
}

impl Drop for OwnedBrush {
    fn drop(&mut self) {
        let _ = api::DeleteObject(HGDIOBJ(self.h.0));
    }
}

/// 内存 DC 的 RAII 包装（自动 `DeleteDC`）。
pub struct OwnedDc {
    h: HDC,
}

impl OwnedDc {
    pub fn handle(&self) -> HDC {
        self.h
    }
}

impl Drop for OwnedDc {
    fn drop(&mut self) {
        let _ = api::DeleteDC(self.h);
    }
}

/// 创建内存 DC；失败返回 `None`。
pub fn create_compatible_dc() -> Option<OwnedDc> {
    let h = api::CreateCompatibleDC(None);
    if h.is_invalid() {
        None
    } else {
        Some(OwnedDc { h })
    }
}

/// 创建纯色画刷。
fn create_solid_brush(color: u32) -> OwnedBrush {
    let h = api::CreateSolidBrush(COLORREF(color));
    OwnedBrush { h }
}

/// 选入 GDI 对象，返回旧对象。
fn select_object(hdc: HDC, obj: HGDIOBJ) -> HGDIOBJ {
    api::SelectObject(hdc, obj)
}

/// 用 `SelectObject` 选入一个 RAII 字体并返回旧对象。
pub fn select_font(hdc: HDC, font: &OwnedFont) -> HGDIOBJ {
    select_object(hdc, HGDIOBJ(font.handle().0))
}

/// 创建字体并返回 RAII 句柄。
pub fn make_font(face: &str, size: i32, weight: i32) -> OwnedFont {
    OwnedFont {
        h: create_font_handle(face, size, weight),
    }
}

/// 创建字体并直接返回裸句柄（调用方负责 `DeleteObject`）。
pub fn make_font_raw(face: &str, size: i32, weight: i32) -> HFONT {
    create_font_handle(face, size, weight)
}

/// `CLEARTYPE_QUALITY` 字体裸句柄（翻译窗/插件面板既有约定）。
pub fn make_font_cleartype_raw(face: &str, size: i32, weight: i32) -> HFONT {
    let name = wide(face);
    api::CreateFontW(
        -size,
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
        CLEARTYPE_QUALITY,
        u32::from(DEFAULT_PITCH.0) | u32::from(FF_DONTCARE.0),
        windows::core::PCWSTR(name.as_ptr()),
    )
}

fn create_font_handle(face: &str, size: i32, weight: i32) -> HFONT {
    let name = wide(face);
    api::CreateFontW(
        -size,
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
        ANTIALIASED_QUALITY,
        u32::from(DEFAULT_PITCH.0) | u32::from(FF_DONTCARE.0),
        windows::core::PCWSTR(name.as_ptr()),
    )
}

/// 把 DC 的背景模式设为透明。
pub fn set_transparent_mode(hdc: HDC) {
    let _ = api::SetBkMode(hdc, TRANSPARENT);
}

/// 用纯色填充矩形（无边框）。`color` 是 `COLORREF`。
pub fn fill_rect(hdc: HDC, l: i32, t: i32, r: i32, b: i32, color: u32) {
    let brush = create_solid_brush(color);
    let rc = RECT {
        left: l,
        top: t,
        right: r,
        bottom: b,
    };
    let _ = api::FillRect(hdc, &rc, brush.handle());
}

/// 画圆角矩形（外圈边框色 + 内圈填充色），Region 法。
#[expect(
    clippy::too_many_arguments,
    reason = "GDI 绘制 helper：参数就是坐标与颜色"
)]
pub fn round_rect(hdc: HDC, l: i32, t: i32, r: i32, b: i32, radius: i32, bg: u32, border: u32) {
    let outer = api::CreateRoundRectRgn(l, t, r + 1, b + 1, radius * 2, radius * 2);
    if !outer.is_invalid() {
        let brush = create_solid_brush(border);
        let _ = api::FillRgn(hdc, outer, brush.handle());
        let _ = api::DeleteObject(HGDIOBJ(outer.0));
    }
    let inner = api::CreateRoundRectRgn(l + 1, t + 1, r, b, (radius - 1) * 2, (radius - 1) * 2);
    if !inner.is_invalid() {
        let brush = create_solid_brush(bg);
        let _ = api::FillRgn(hdc, inner, brush.handle());
        let _ = api::DeleteObject(HGDIOBJ(inner.0));
    }
}

/// 画一段文本（`DrawTextW`）。
#[expect(
    clippy::too_many_arguments,
    reason = "GDI 绘制 helper：参数就是矩形与颜色"
)]
pub fn draw_text(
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
    let _ = api::SetTextColor(hdc, COLORREF(color));
    let mut wide: Vec<u16> = s.encode_utf16().collect();
    let mut rc = RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    };
    let _ = api::DrawTextW(hdc, &mut wide, &mut rc, flags);
}

/// 文本像素宽度（`DT_SINGLELINE | DT_LEFT | DT_CALCRECT`）。
pub fn text_width(hdc: HDC, s: &str) -> i32 {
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
    let _ = api::DrawTextW(
        hdc,
        &mut wide,
        &mut rc,
        DT_SINGLELINE | DT_LEFT | DT_CALCRECT,
    );
    rc.right - rc.left
}

/// 测量文本高度（`DT_CALCRECT | DT_WORDBREAK`，给定宽度）。
pub fn measure_text_height(hdc: HDC, text: &str, width: i32, flags: DRAW_TEXT_FORMAT) -> i32 {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    let mut mr = RECT {
        left: 0,
        top: 0,
        right: width,
        bottom: 0,
    };
    let _ = api::DrawTextW(hdc, &mut wide, &mut mr, flags);
    mr.bottom - mr.top
}

/// `SaveDC`。
pub fn save_dc(hdc: HDC) -> i32 {
    api::SaveDC(hdc)
}

/// `RestoreDC`。
pub fn restore_dc(hdc: HDC, saved: i32) -> bool {
    api::RestoreDC(hdc, saved).as_bool()
}

/// `IntersectClipRect`。
pub fn intersect_clip_rect(
    hdc: HDC,
    l: i32,
    t: i32,
    r: i32,
    b: i32,
) -> windows::Win32::Graphics::Gdi::GDI_REGION_TYPE {
    api::IntersectClipRect(hdc, l, t, r, b)
}
