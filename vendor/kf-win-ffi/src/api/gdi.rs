//! GDI / 绘制 / 窗口 DC 原语表（crate 私有）与安全封装（含 `DibSection`）。

use std::sync::LazyLock;

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{COLORREF, HANDLE, HWND, RECT, SIZE};
use windows::Win32::Graphics::Gdi::{
    BACKGROUND_MODE, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, DIB_USAGE,
    DRAW_TEXT_FORMAT, FONT_CHARSET, FONT_CLIP_PRECISION, FONT_OUTPUT_PRECISION, FONT_QUALITY,
    FONT_RESOURCE_CHARACTERISTICS, GET_STOCK_OBJECT_FLAGS, HBITMAP, HBRUSH, HDC, HFONT, HGDIOBJ,
    HPEN, HRGN, PAINTSTRUCT, PEN_STYLE, RGBQUAD, ROP_CODE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DI_FLAGS, HICON, LAYERED_WINDOW_ATTRIBUTES_FLAGS, UPDATE_LAYERED_WINDOW_FLAGS,
};

pub(crate) struct Api {
    pub(crate) begin_paint: fn(windows::Win32::Foundation::HWND, &mut PAINTSTRUCT) -> HDC,
    pub(crate) end_paint: fn(windows::Win32::Foundation::HWND, &PAINTSTRUCT) -> windows::core::BOOL,
    pub(crate) get_dc: fn(Option<windows::Win32::Foundation::HWND>) -> HDC,
    pub(crate) release_dc: fn(Option<windows::Win32::Foundation::HWND>, HDC) -> i32,
    pub(crate) invalidate_rect: fn(
        Option<windows::Win32::Foundation::HWND>,
        Option<*const RECT>,
        bool,
    ) -> windows::core::BOOL,
    pub(crate) validate_rect:
        fn(Option<windows::Win32::Foundation::HWND>, Option<*const RECT>) -> windows::core::BOOL,
    pub(crate) update_window: fn(windows::Win32::Foundation::HWND) -> windows::core::BOOL,
    pub(crate) set_window_rgn: fn(windows::Win32::Foundation::HWND, Option<HRGN>, bool) -> i32,
    pub(crate) combine_rgn: fn(
        Option<HRGN>,
        Option<HRGN>,
        Option<HRGN>,
        windows::Win32::Graphics::Gdi::RGN_COMBINE_MODE,
    ) -> windows::Win32::Graphics::Gdi::GDI_REGION_TYPE,
    pub(crate) get_stock_object: fn(GET_STOCK_OBJECT_FLAGS) -> HGDIOBJ,
    pub(crate) gdi_flush: fn() -> windows::core::BOOL,
    pub(crate) bit_blt:
        fn(HDC, i32, i32, i32, i32, Option<HDC>, i32, i32, ROP_CODE) -> windows::core::Result<()>,
    pub(crate) stretch_dibits: fn(
        HDC,
        i32,
        i32,
        i32,
        i32,
        i32,
        i32,
        i32,
        i32,
        Option<*const core::ffi::c_void>,
        *const BITMAPINFO,
        DIB_USAGE,
        ROP_CODE,
    ) -> i32,
    pub(crate) create_dib_section: fn(
        Option<HDC>,
        *const BITMAPINFO,
        DIB_USAGE,
        *mut *mut core::ffi::c_void,
        Option<HANDLE>,
        u32,
    ) -> windows::core::Result<HBITMAP>,
    pub(crate) create_compatible_bitmap: fn(HDC, i32, i32) -> HBITMAP,
    pub(crate) create_compatible_dc: fn(Option<HDC>) -> HDC,
    pub(crate) select_clip_rgn:
        fn(HDC, Option<HRGN>) -> windows::Win32::Graphics::Gdi::GDI_REGION_TYPE,
    pub(crate) set_text_color: fn(HDC, COLORREF) -> COLORREF,
    pub(crate) set_bk_mode: fn(HDC, BACKGROUND_MODE) -> i32,
    pub(crate) set_bk_color: fn(HDC, COLORREF) -> COLORREF,
    pub(crate) fill_rect: fn(HDC, *const RECT, HBRUSH) -> i32,
    pub(crate) fill_rgn: fn(HDC, HRGN, HBRUSH) -> windows::core::BOOL,
    pub(crate) draw_text_w: fn(HDC, &mut [u16], *mut RECT, DRAW_TEXT_FORMAT) -> i32,
    pub(crate) text_out_w: fn(HDC, i32, i32, &[u16]) -> windows::core::BOOL,
    pub(crate) create_font_w: fn(
        i32,
        i32,
        i32,
        i32,
        i32,
        u32,
        u32,
        u32,
        FONT_CHARSET,
        FONT_OUTPUT_PRECISION,
        FONT_CLIP_PRECISION,
        FONT_QUALITY,
        u32,
        PCWSTR,
    ) -> HFONT,
    pub(crate) create_pen: fn(PEN_STYLE, i32, COLORREF) -> HPEN,
    pub(crate) create_solid_brush: fn(COLORREF) -> HBRUSH,
    pub(crate) create_round_rect_rgn: fn(i32, i32, i32, i32, i32, i32) -> HRGN,
    pub(crate) create_rect_rgn: fn(i32, i32, i32, i32) -> HRGN,
    pub(crate) delete_dc: fn(HDC) -> windows::core::BOOL,
    pub(crate) delete_object: fn(HGDIOBJ) -> windows::core::BOOL,
    pub(crate) select_object: fn(HDC, HGDIOBJ) -> HGDIOBJ,
    pub(crate) add_font_resource_ex_w:
        fn(PCWSTR, FONT_RESOURCE_CHARACTERISTICS, Option<*const core::ffi::c_void>) -> i32,
    pub(crate) char_upper_w: fn(PWSTR) -> PWSTR,
    pub(crate) draw_icon_ex: fn(
        HDC,
        i32,
        i32,
        HICON,
        i32,
        i32,
        u32,
        Option<HBRUSH>,
        DI_FLAGS,
    ) -> windows::core::Result<()>,
    pub(crate) update_layered_window: fn(
        windows::Win32::Foundation::HWND,
        Option<HDC>,
        Option<*const windows::Win32::Foundation::POINT>,
        Option<*const SIZE>,
        Option<HDC>,
        Option<*const windows::Win32::Foundation::POINT>,
        COLORREF,
        Option<*const windows::Win32::Graphics::Gdi::BLENDFUNCTION>,
        UPDATE_LAYERED_WINDOW_FLAGS,
    ) -> windows::core::Result<()>,
    pub(crate) set_layered_window_attributes: fn(
        windows::Win32::Foundation::HWND,
        COLORREF,
        u8,
        LAYERED_WINDOW_ATTRIBUTES_FLAGS,
    ) -> windows::core::Result<()>,
    pub(crate) get_text_extent_point_32_w: fn(HDC, &[u16], *mut SIZE) -> windows::core::BOOL,
    pub(crate) round_rect: fn(HDC, i32, i32, i32, i32, i32, i32) -> windows::core::BOOL,
    pub(crate) save_dc: fn(HDC) -> i32,
    pub(crate) restore_dc: fn(HDC, i32) -> windows::core::BOOL,
    pub(crate) intersect_clip_rect:
        fn(HDC, i32, i32, i32, i32) -> windows::Win32::Graphics::Gdi::GDI_REGION_TYPE,
    pub(crate) get_dibits: fn(
        HDC,
        HBITMAP,
        u32,
        u32,
        Option<*mut core::ffi::c_void>,
        *mut BITMAPINFO,
        DIB_USAGE,
    ) -> i32,
    pub(crate) get_pixel: fn(HDC, i32, i32) -> COLORREF,
    pub(crate) dwm_is_composition_enabled: fn() -> windows::core::Result<windows::core::BOOL>,
    pub(crate) dwm_set_window_attribute: fn(
        HWND,
        windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE,
        *const core::ffi::c_void,
        u32,
    ) -> windows::core::Result<()>,
    pub(crate) dwm_extend_frame_into_client_area:
        fn(HWND, *const windows::Win32::UI::Controls::MARGINS) -> windows::core::Result<()>,
    pub(crate) dib_bytes_mut: fn(*mut u8, usize) -> &'static mut [u8],
    pub(crate) dib_bytes: fn(*const u8, usize) -> &'static [u8],
}

// SAFETY: `windows` crate 的 GDI 调用签名逐字镜像到函数指针表；表只装载函数指针，
// 句柄/缓冲区有效性由本 crate 的 `DibSection` 与上层安全封装按 GDI 契约保证。
pub(crate) static API: LazyLock<Api> = LazyLock::new(|| unsafe {
    use windows::Win32::Graphics::Dwm::{
        DwmExtendFrameIntoClientArea, DwmIsCompositionEnabled, DwmSetWindowAttribute,
    };
    use windows::Win32::Graphics::Gdi::{
        AddFontResourceExW, BeginPaint, BitBlt, CombineRgn, CreateCompatibleBitmap,
        CreateCompatibleDC, CreateDIBSection, CreateFontW, CreatePen, CreateRectRgn,
        CreateRoundRectRgn, CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint,
        FillRect, FillRgn, GdiFlush, GetDC, GetDIBits, GetPixel, GetStockObject,
        GetTextExtentPoint32W, IntersectClipRect, InvalidateRect, ReleaseDC, RestoreDC, RoundRect,
        SaveDC, SelectClipRgn, SelectObject, SetBkColor, SetBkMode, SetTextColor, SetWindowRgn,
        StretchDIBits, TextOutW, UpdateWindow, ValidateRect,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CharUpperW, DrawIconEx, SetLayeredWindowAttributes, UpdateLayeredWindow,
    };
    Api {
        begin_paint: |hwnd, ps| BeginPaint(hwnd, ps),
        end_paint: |hwnd, ps| EndPaint(hwnd, ps),
        get_dc: |hwnd| GetDC(hwnd),
        release_dc: |hwnd, hdc| ReleaseDC(hwnd, hdc),
        invalidate_rect: |hwnd, rc, erase| InvalidateRect(hwnd, rc, erase),
        validate_rect: |hwnd, rc| ValidateRect(hwnd, rc),
        update_window: |hwnd| UpdateWindow(hwnd),
        set_window_rgn: |hwnd, rgn, redraw| SetWindowRgn(hwnd, rgn, redraw),
        combine_rgn: |dst, src1, src2, mode| CombineRgn(dst, src1, src2, mode),
        get_stock_object: |i| GetStockObject(i),
        gdi_flush: || GdiFlush(),
        bit_blt: |hdc, x, y, cx, cy, src, x1, y1, rop| BitBlt(hdc, x, y, cx, cy, src, x1, y1, rop),
        stretch_dibits: |hdc, xd, yd, dw, dh, xs, ys, sw, sh, bits, bmi, usage, rop| {
            StretchDIBits(hdc, xd, yd, dw, dh, xs, ys, sw, sh, bits, bmi, usage, rop)
        },
        create_dib_section: |hdc, bmi, usage, bits, section, offset| {
            CreateDIBSection(hdc, bmi, usage, bits, section, offset)
        },
        create_compatible_bitmap: |hdc, cx, cy| CreateCompatibleBitmap(hdc, cx, cy),
        create_compatible_dc: |hdc| CreateCompatibleDC(hdc),
        select_clip_rgn: |hdc, rgn| SelectClipRgn(hdc, rgn),
        set_text_color: |hdc, color| SetTextColor(hdc, color),
        set_bk_mode: |hdc, mode| SetBkMode(hdc, mode),
        set_bk_color: |hdc, color| SetBkColor(hdc, color),
        fill_rect: |hdc, rc, brush| FillRect(hdc, rc, brush),
        fill_rgn: |hdc, rgn, brush| FillRgn(hdc, rgn, brush),
        draw_text_w: |hdc, text, rc, fmt| DrawTextW(hdc, text, rc, fmt),
        text_out_w: |hdc, x, y, text| TextOutW(hdc, x, y, text),
        create_font_w: |h,
                        w,
                        esc,
                        ori,
                        weight,
                        italic,
                        underline,
                        strike,
                        charset,
                        outprec,
                        clipprec,
                        quality,
                        pitch,
                        face| {
            CreateFontW(
                h, w, esc, ori, weight, italic, underline, strike, charset, outprec, clipprec,
                quality, pitch, face,
            )
        },
        create_pen: |style, width, color| CreatePen(style, width, color),
        create_solid_brush: |color| CreateSolidBrush(color),
        create_round_rect_rgn: |x1, y1, x2, y2, w, h| CreateRoundRectRgn(x1, y1, x2, y2, w, h),
        create_rect_rgn: |x1, y1, x2, y2| CreateRectRgn(x1, y1, x2, y2),
        delete_dc: |hdc| DeleteDC(hdc),
        delete_object: |obj| DeleteObject(obj),
        select_object: |hdc, obj| SelectObject(hdc, obj),
        add_font_resource_ex_w: |name, flags, res| AddFontResourceExW(name, flags, res),
        char_upper_w: |s| CharUpperW(s),
        draw_icon_ex: |hdc, x, y, icon, cx, cy, step, brush, flags| {
            DrawIconEx(hdc, x, y, icon, cx, cy, step, brush, flags)
        },
        update_layered_window: |hwnd,
                                hdcdst,
                                pptdst,
                                psize,
                                hdcsrc,
                                pptsrc,
                                crkey,
                                pblend,
                                flags| {
            UpdateLayeredWindow(
                hwnd, hdcdst, pptdst, psize, hdcsrc, pptsrc, crkey, pblend, flags,
            )
        },
        set_layered_window_attributes: |hwnd, key, alpha, flags| {
            SetLayeredWindowAttributes(hwnd, key, alpha, flags)
        },
        get_text_extent_point_32_w: |hdc, text, size| GetTextExtentPoint32W(hdc, text, size),
        round_rect: |hdc, l, t, r, b, w, h| RoundRect(hdc, l, t, r, b, w, h),
        save_dc: |hdc| SaveDC(hdc),
        restore_dc: |hdc, saved| RestoreDC(hdc, saved),
        intersect_clip_rect: |hdc, l, t, r, b| IntersectClipRect(hdc, l, t, r, b),
        get_dibits: |hdc, hbm, start, clines, bits, bmi, usage| {
            GetDIBits(hdc, hbm, start, clines, bits, bmi, usage)
        },
        get_pixel: |hdc, x, y| GetPixel(hdc, x, y),
        dwm_is_composition_enabled: || DwmIsCompositionEnabled(),
        dwm_set_window_attribute: |hwnd, attribute, pv, cb| {
            DwmSetWindowAttribute(hwnd, attribute, pv, cb)
        },
        dwm_extend_frame_into_client_area: |hwnd, margins| {
            DwmExtendFrameIntoClientArea(hwnd, margins)
        },
        dib_bytes_mut: |bits, len| {
            // SAFETY: 调用方 DibSection 保证 bits 指向 len 字节的有效可写像素内存。
            core::slice::from_raw_parts_mut(bits, len)
        },
        dib_bytes: |bits, len| {
            // SAFETY: 调用方 DibSection 保证 bits 指向 len 字节的有效只读像素内存。
            core::slice::from_raw_parts(bits, len)
        },
    }
});

pub fn BeginPaint(hwnd: windows::Win32::Foundation::HWND, lppaint: &mut PAINTSTRUCT) -> HDC {
    (API.begin_paint)(hwnd, lppaint)
}
pub fn EndPaint(
    hwnd: windows::Win32::Foundation::HWND,
    lppaint: &PAINTSTRUCT,
) -> windows::core::BOOL {
    (API.end_paint)(hwnd, lppaint)
}
pub fn GetDC(hwnd: Option<windows::Win32::Foundation::HWND>) -> HDC {
    (API.get_dc)(hwnd)
}
pub fn ReleaseDC(hwnd: Option<windows::Win32::Foundation::HWND>, hdc: HDC) -> i32 {
    (API.release_dc)(hwnd, hdc)
}
pub fn InvalidateRect(
    hwnd: Option<windows::Win32::Foundation::HWND>,
    lprect: Option<*const RECT>,
    berase: bool,
) -> windows::core::BOOL {
    (API.invalidate_rect)(hwnd, lprect, berase)
}
pub fn ValidateRect(
    hwnd: Option<windows::Win32::Foundation::HWND>,
    lprect: Option<*const RECT>,
) -> windows::core::BOOL {
    (API.validate_rect)(hwnd, lprect)
}
pub fn UpdateWindow(hwnd: windows::Win32::Foundation::HWND) -> windows::core::BOOL {
    (API.update_window)(hwnd)
}
pub fn SetWindowRgn(
    hwnd: windows::Win32::Foundation::HWND,
    hrgn: Option<HRGN>,
    bredraw: bool,
) -> i32 {
    (API.set_window_rgn)(hwnd, hrgn, bredraw)
}
pub fn CombineRgn(
    hrgndst: Option<HRGN>,
    hrgnsrc1: Option<HRGN>,
    hrgnsrc2: Option<HRGN>,
    imode: windows::Win32::Graphics::Gdi::RGN_COMBINE_MODE,
) -> windows::Win32::Graphics::Gdi::GDI_REGION_TYPE {
    (API.combine_rgn)(hrgndst, hrgnsrc1, hrgnsrc2, imode)
}
pub fn GetStockObject(i: GET_STOCK_OBJECT_FLAGS) -> HGDIOBJ {
    (API.get_stock_object)(i)
}
pub fn GdiFlush() -> windows::core::BOOL {
    (API.gdi_flush)()
}
#[allow(clippy::too_many_arguments)]
pub fn BitBlt(
    hdc: HDC,
    x: i32,
    y: i32,
    cx: i32,
    cy: i32,
    hdcsrc: Option<HDC>,
    x1: i32,
    y1: i32,
    rop: ROP_CODE,
) -> windows::core::Result<()> {
    (API.bit_blt)(hdc, x, y, cx, cy, hdcsrc, x1, y1, rop)
}
#[allow(clippy::too_many_arguments)]
pub fn StretchDIBits(
    hdc: HDC,
    xdest: i32,
    ydest: i32,
    destwidth: i32,
    destheight: i32,
    xsrc: i32,
    ysrc: i32,
    srcwidth: i32,
    srcheight: i32,
    lpbits: Option<*const core::ffi::c_void>,
    lpbmi: *const BITMAPINFO,
    iusage: DIB_USAGE,
    rop: ROP_CODE,
) -> i32 {
    (API.stretch_dibits)(
        hdc, xdest, ydest, destwidth, destheight, xsrc, ysrc, srcwidth, srcheight, lpbits, lpbmi,
        iusage, rop,
    )
}
pub fn CreateDIBSection(
    hdc: Option<HDC>,
    pbmi: *const BITMAPINFO,
    usage: DIB_USAGE,
    ppvbits: *mut *mut core::ffi::c_void,
    hsection: Option<HANDLE>,
    offset: u32,
) -> windows::core::Result<HBITMAP> {
    (API.create_dib_section)(hdc, pbmi, usage, ppvbits, hsection, offset)
}
pub fn CreateCompatibleBitmap(hdc: HDC, cx: i32, cy: i32) -> HBITMAP {
    (API.create_compatible_bitmap)(hdc, cx, cy)
}
pub fn CreateCompatibleDC(hdc: Option<HDC>) -> HDC {
    (API.create_compatible_dc)(hdc)
}
pub fn SelectClipRgn(
    hdc: HDC,
    hrgn: Option<HRGN>,
) -> windows::Win32::Graphics::Gdi::GDI_REGION_TYPE {
    (API.select_clip_rgn)(hdc, hrgn)
}
pub fn SetTextColor(hdc: HDC, color: COLORREF) -> COLORREF {
    (API.set_text_color)(hdc, color)
}
pub fn SetBkMode(hdc: HDC, mode: BACKGROUND_MODE) -> i32 {
    (API.set_bk_mode)(hdc, mode)
}
pub fn SetBkColor(hdc: HDC, color: COLORREF) -> COLORREF {
    (API.set_bk_color)(hdc, color)
}
pub fn FillRect(hdc: HDC, lprc: *const RECT, hbr: HBRUSH) -> i32 {
    (API.fill_rect)(hdc, lprc, hbr)
}
pub fn FillRgn(hdc: HDC, hrgn: HRGN, hbr: HBRUSH) -> windows::core::BOOL {
    (API.fill_rgn)(hdc, hrgn, hbr)
}
pub fn DrawTextW(hdc: HDC, lpchtext: &mut [u16], lprc: *mut RECT, format: DRAW_TEXT_FORMAT) -> i32 {
    (API.draw_text_w)(hdc, lpchtext, lprc, format)
}
pub fn TextOutW(hdc: HDC, x: i32, y: i32, lpstring: &[u16]) -> windows::core::BOOL {
    (API.text_out_w)(hdc, x, y, lpstring)
}
#[allow(clippy::too_many_arguments)]
pub fn CreateFontW(
    cheight: i32,
    cwidth: i32,
    cescapement: i32,
    corientation: i32,
    cweight: i32,
    bitalic: u32,
    bunderline: u32,
    bstrikeout: u32,
    icharset: FONT_CHARSET,
    ioutprecision: FONT_OUTPUT_PRECISION,
    iclipprecision: FONT_CLIP_PRECISION,
    iquality: FONT_QUALITY,
    ipitchandfamily: u32,
    pszfacename: PCWSTR,
) -> HFONT {
    (API.create_font_w)(
        cheight,
        cwidth,
        cescapement,
        corientation,
        cweight,
        bitalic,
        bunderline,
        bstrikeout,
        icharset,
        ioutprecision,
        iclipprecision,
        iquality,
        ipitchandfamily,
        pszfacename,
    )
}
pub fn CreatePen(istyle: PEN_STYLE, cwidth: i32, color: COLORREF) -> HPEN {
    (API.create_pen)(istyle, cwidth, color)
}
pub fn CreateSolidBrush(color: COLORREF) -> HBRUSH {
    (API.create_solid_brush)(color)
}
pub fn CreateRoundRectRgn(x1: i32, y1: i32, x2: i32, y2: i32, w: i32, h: i32) -> HRGN {
    (API.create_round_rect_rgn)(x1, y1, x2, y2, w, h)
}
pub fn CreateRectRgn(x1: i32, y1: i32, x2: i32, y2: i32) -> HRGN {
    (API.create_rect_rgn)(x1, y1, x2, y2)
}
pub fn DeleteDC(hdc: HDC) -> windows::core::BOOL {
    (API.delete_dc)(hdc)
}
pub fn DeleteObject(ho: HGDIOBJ) -> windows::core::BOOL {
    (API.delete_object)(ho)
}
pub fn SelectObject(hdc: HDC, h: HGDIOBJ) -> HGDIOBJ {
    (API.select_object)(hdc, h)
}
pub fn AddFontResourceExW(
    name: PCWSTR,
    fl: FONT_RESOURCE_CHARACTERISTICS,
    res: Option<*const core::ffi::c_void>,
) -> i32 {
    (API.add_font_resource_ex_w)(name, fl, res)
}
pub fn CharUpperW(lpsz: PWSTR) -> PWSTR {
    (API.char_upper_w)(lpsz)
}
#[allow(clippy::too_many_arguments)]
pub fn DrawIconEx(
    hdc: HDC,
    xleft: i32,
    ytop: i32,
    hicon: HICON,
    cxwidth: i32,
    cywidth: i32,
    istepifanicur: u32,
    hbrflickerfreedraw: Option<HBRUSH>,
    diflags: DI_FLAGS,
) -> windows::core::Result<()> {
    (API.draw_icon_ex)(
        hdc,
        xleft,
        ytop,
        hicon,
        cxwidth,
        cywidth,
        istepifanicur,
        hbrflickerfreedraw,
        diflags,
    )
}
#[allow(clippy::too_many_arguments)]
pub fn UpdateLayeredWindow(
    hwnd: windows::Win32::Foundation::HWND,
    hdcdst: Option<HDC>,
    pptdst: Option<*const windows::Win32::Foundation::POINT>,
    psize: Option<*const SIZE>,
    hdcsrc: Option<HDC>,
    pptsrc: Option<*const windows::Win32::Foundation::POINT>,
    crkey: COLORREF,
    pblend: Option<*const windows::Win32::Graphics::Gdi::BLENDFUNCTION>,
    dwflags: UPDATE_LAYERED_WINDOW_FLAGS,
) -> windows::core::Result<()> {
    (API.update_layered_window)(
        hwnd, hdcdst, pptdst, psize, hdcsrc, pptsrc, crkey, pblend, dwflags,
    )
}
pub fn SetLayeredWindowAttributes(
    hwnd: windows::Win32::Foundation::HWND,
    crkey: COLORREF,
    balpha: u8,
    dwflags: LAYERED_WINDOW_ATTRIBUTES_FLAGS,
) -> windows::core::Result<()> {
    (API.set_layered_window_attributes)(hwnd, crkey, balpha, dwflags)
}
pub fn GetTextExtentPoint32W(hdc: HDC, lpstring: &[u16], psizl: *mut SIZE) -> windows::core::BOOL {
    (API.get_text_extent_point_32_w)(hdc, lpstring, psizl)
}
pub fn RoundRect(
    hdc: HDC,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    width: i32,
    height: i32,
) -> windows::core::BOOL {
    (API.round_rect)(hdc, left, top, right, bottom, width, height)
}
pub fn SaveDC(hdc: HDC) -> i32 {
    (API.save_dc)(hdc)
}
pub fn RestoreDC(hdc: HDC, saved: i32) -> windows::core::BOOL {
    (API.restore_dc)(hdc, saved)
}
pub fn IntersectClipRect(
    hdc: HDC,
    l: i32,
    t: i32,
    r: i32,
    b: i32,
) -> windows::Win32::Graphics::Gdi::GDI_REGION_TYPE {
    (API.intersect_clip_rect)(hdc, l, t, r, b)
}
#[allow(clippy::too_many_arguments)]
pub fn GetPixel(hdc: HDC, x: i32, y: i32) -> COLORREF {
    (API.get_pixel)(hdc, x, y)
}
#[allow(clippy::too_many_arguments)]
pub fn GetDIBits(
    hdc: HDC,
    hbm: HBITMAP,
    start: u32,
    clines: u32,
    lpvbits: Option<*mut core::ffi::c_void>,
    lpbmi: *mut BITMAPINFO,
    usage: DIB_USAGE,
) -> i32 {
    (API.get_dibits)(hdc, hbm, start, clines, lpvbits, lpbmi, usage)
}
pub fn DwmIsCompositionEnabled() -> windows::core::Result<windows::core::BOOL> {
    (API.dwm_is_composition_enabled)()
}
pub fn DwmSetWindowAttribute(
    hwnd: HWND,
    dwattribute: windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE,
    pvattribute: *const core::ffi::c_void,
    cbattribute: u32,
) -> windows::core::Result<()> {
    (API.dwm_set_window_attribute)(hwnd, dwattribute, pvattribute, cbattribute)
}
pub fn DwmExtendFrameIntoClientArea(
    hwnd: HWND,
    pmarinset: &windows::Win32::UI::Controls::MARGINS,
) -> windows::core::Result<()> {
    (API.dwm_extend_frame_into_client_area)(hwnd, pmarinset as *const _)
}
/// 32bpp 顶层 DIB（负高度 = top-down），拥有兼容 DC 与像素内存。
///
/// 切片方法借用 `&self`/`&mut self`，生命周期绑定到本对象，无法从裸指针逃逸；
/// Drop 自动恢复旧位图并释放位图/DC。
pub struct DibSection {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    len: usize,
}

impl DibSection {
    pub fn new(w: i32, h: i32) -> windows::core::Result<Self> {
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        if dc.0.is_null() {
            let _ = ReleaseDC(None, screen);
            return Err(windows::core::Error::new(
                windows::Win32::Foundation::E_FAIL,
                "CreateCompatibleDC failed",
            ));
        }
        let hdr = BITMAPINFOHEADER {
            biSize: core::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // 负 = top-down（行序与 x/y 索引一致）
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };
        let info = BITMAPINFO {
            bmiHeader: hdr,
            bmiColors: [RGBQUAD::default(); 1],
        };
        let mut bits: *mut core::ffi::c_void = core::ptr::null_mut();
        let res = CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0);
        let _ = ReleaseDC(None, screen);
        let bmp = match res {
            Ok(b) => b,
            Err(e) => {
                let _ = DeleteDC(dc);
                return Err(e);
            }
        };
        if bits.is_null() {
            let _ = DeleteObject(HGDIOBJ(bmp.0));
            let _ = DeleteDC(dc);
            return Err(windows::core::Error::new(
                windows::Win32::Foundation::E_FAIL,
                "CreateDIBSection returned null bits",
            ));
        }
        let old = SelectObject(dc, HGDIOBJ(bmp.0));
        Ok(Self {
            dc,
            bmp,
            old,
            bits: bits as *mut u8,
            len: (w.max(0) as usize) * (h.max(0) as usize) * 4,
        })
    }
    pub fn dc(&self) -> HDC {
        self.dc
    }
    pub fn byte_len(&self) -> usize {
        self.len
    }
    /// 供合成器读写的字节切片（调用前必须先 `flush`，GDI 批次未必已落到位内存）。
    pub fn bytes_mut(&mut self) -> &mut [u8] {
        (API.dib_bytes_mut)(self.bits, self.len)
    }
    /// 只读字节切片（同样先 `flush`）。
    pub fn bytes(&self) -> &[u8] {
        (API.dib_bytes)(self.bits as *const u8, self.len)
    }
    pub fn flush(&self) {
        let _ = GdiFlush();
    }
}

impl Drop for DibSection {
    fn drop(&mut self) {
        let _ = SelectObject(self.dc, self.old);
        let _ = DeleteObject(HGDIOBJ(self.bmp.0));
        let _ = DeleteDC(self.dc);
    }
}
