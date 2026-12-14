//! 预览窗绘制（GDI 双缓冲）。
//!
//! # 为什么双缓冲
//!
//! 文本预览要画几十行，直接往窗口 DC 画会闪。先画到内存 DC，
//! 一次 `BitBlt` 过去。
//!
//! # 字体
//!
//! 等宽字体优先 `Consolas`，回落到 `Courier New`。不引入外部字体文件 ——
//! 命令框有自己的字体（`font/font.ttf`），预览窗用系统等宽即可，
//! 两个窗口的字体策略**故意不同**：命令框要中英对齐，预览窗只要代码对齐。

use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, DeleteDC, DeleteObject,
    DrawTextW, GetDC, ReleaseDC, SelectObject, SetBkMode, SetTextColor, StretchDIBits, TextOutW,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_QUALITY,
    DIB_RGB_COLORS, DRAW_TEXT_FORMAT, DT_END_ELLIPSIS, DT_SINGLELINE, DT_VCENTER, FF_MODERN,
    FIXED_PITCH, FW_BOLD, FW_NORMAL, HDC, HFONT, SRCCOPY, TRANSPARENT,
};

use super::layout::Placement;
use super::model::PreviewContent;
use super::theme::{Theme, METRICS};

/// 一次绘制所需的全部状态。
pub struct DrawCtx<'a> {
    pub theme: &'a Theme,
    pub content: &'a PreviewContent,
    pub title: &'a str,
    pub detail: &'a str,
    pub scroll_first: usize,
    /// 非 `None` = 鼠标悬停在标题栏，显示这条完整路径。
    ///
    /// 用自绘路径栏而不是 Windows 原生 tooltip（`TOOLTIPS_CLASS`）：
    /// 原生 tooltip 是独立窗口，要额外管理生命周期、字体、主题跟随，
    /// 而这里只需要一条文字。自绘还能让路径占满整个窗口宽度 ——
    /// tooltip 的宽度受系统限制，长路径照样显示不全。
    pub hover_path: Option<&'a str>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 画一帧到窗口。
pub fn paint(hwnd: HWND, place: Placement, ctx: &DrawCtx) {
    // SAFETY: 以下全部在同一个 GDI 上下文生命周期内，成对创建/释放。
    unsafe {
        let hdc_win = GetDC(Some(hwnd));
        if hdc_win.is_invalid() {
            return;
        }
        let mem = CreateCompatibleDC(Some(hdc_win));
        let bmp = CreateCompatibleBitmap(hdc_win, place.w, place.h);
        let old = SelectObject(mem, bmp.into());

        // 背景
        crate::gdi::fill_rect(mem, 0, 0, place.w, place.h, ctx.theme.bg);

        // 标题栏
        paint_header(mem, place.w, ctx);

        // 分隔线
        crate::gdi::fill_rect(
            mem,
            0,
            METRICS.header_h,
            place.w,
            METRICS.header_h + 1,
            ctx.theme.border,
        );

        // 悬停时插入路径栏，正文整体下移
        let body_top = match ctx.hover_path {
            Some(path) => {
                paint_path_bar(mem, place.w, path, ctx);
                METRICS.header_h + 1 + METRICS.path_bar_h
            }
            None => METRICS.header_h + 1,
        };
        match ctx.content {
            PreviewContent::Text {
                lines, truncated, ..
            } => {
                paint_text(mem, place, body_top, lines, *truncated, ctx);
            }
            PreviewContent::Image {
                width,
                height,
                bgra,
            } => {
                paint_image(mem, place, body_top, *width, *height, bgra, ctx);
            }
            PreviewContent::Folder { entries } => {
                paint_folder(mem, place, body_top, entries, ctx);
            }
            PreviewContent::External { .. } => {
                paint_placeholder(mem, place, body_top, "正在加载预览…", ctx);
            }
            PreviewContent::Message { text } => {
                paint_message(mem, place, body_top, text, ctx);
            }
        }

        // 一次性贴到窗口
        let _ = BitBlt(hdc_win, 0, 0, place.w, place.h, Some(mem), 0, 0, SRCCOPY);

        let _ = SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        let _ = ReleaseDC(Some(hwnd), hdc_win);
    }
}

/// 只画标题栏与分隔线（正文由 COM 预览处理器绘制）。
///
/// # 为什么需要它
///
/// `IPreviewHandler` 直接把内容画到窗口 DC 上。如果我们也画正文，
/// 会和它抢像素 —— 表现为闪烁或内容被覆盖。
pub fn paint_header_only(hwnd: HWND, place: Placement, ctx: &DrawCtx) {
    // SAFETY: 同 paint()，成对创建/释放 GDI 资源。
    unsafe {
        let hdc_win = GetDC(Some(hwnd));
        if hdc_win.is_invalid() {
            return;
        }
        let mem = CreateCompatibleDC(Some(hdc_win));
        let bmp = CreateCompatibleBitmap(hdc_win, place.w, place.h);
        let old = SelectObject(mem, bmp.into());

        crate::gdi::fill_rect(mem, 0, 0, place.w, METRICS.header_h + 1, ctx.theme.bg);
        paint_header(mem, place.w, ctx);
        crate::gdi::fill_rect(
            mem,
            0,
            METRICS.header_h,
            place.w,
            METRICS.header_h + 1,
            ctx.theme.border,
        );

        let _ = BitBlt(
            hdc_win,
            0,
            0,
            place.w,
            METRICS.header_h + 1,
            Some(mem),
            0,
            0,
            SRCCOPY,
        );

        let _ = SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        let _ = ReleaseDC(Some(hwnd), hdc_win);
    }
}

/// 画悬停路径栏（标题栏下方一条，占满宽度）。
///
/// # 为什么整条占满而不是只改标题栏文字
///
/// 标题栏右侧已有「大小 · 类型」副标题，把路径塞进去会互相挤。
/// 单独一条还能用完整窗口宽度，长路径显示的字符数多一倍。
///
/// # 为什么不换行
///
/// 换行会让路径栏高度不定，正文跟着跳 —— 悬停时内容跳动很难受。
/// 超长用 `DT_PATH_ELLIPSIS`（保留盘符和文件名，省略中间目录），
/// 这正是资源管理器地址栏的做法。
unsafe fn paint_path_bar(hdc: HDC, w: i32, path: &str, ctx: &DrawCtx) {
    unsafe {
        let t = ctx.theme;
        let top = METRICS.header_h + 1;
        let bottom = top + METRICS.path_bar_h;

        // 背景比标题栏深一档，视觉上区分「临时出现的辅助信息」
        crate::gdi::fill_rect(hdc, 0, top, w, bottom, t.code_bg);

        // 与正文之间的细分隔线
        crate::gdi::fill_rect(hdc, 0, bottom, w, bottom + 1, t.border);

        let font = make_font(12, FW_NORMAL);
        let old = SelectObject(hdc, font.into());
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, COLORREF(t.muted));

        let p = wide(path);
        let mut rc = RECT {
            left: METRICS.pad,
            top,
            right: w - METRICS.pad,
            bottom,
        };
        // DT_PATH_ELLIPSIS = 0x4000：保留开头与结尾，省略中间
        let _ = DrawTextW(
            hdc,
            &mut p.clone(),
            &mut rc,
            DT_SINGLELINE | DT_VCENTER | DRAW_TEXT_FORMAT(0x4000),
        );

        let _ = SelectObject(hdc, old);
        let _ = DeleteObject(font.into());
    }
}

unsafe fn paint_header(hdc: HDC, w: i32, ctx: &DrawCtx) {
    unsafe {
        let t = ctx.theme;
        crate::gdi::fill_rect(hdc, 0, 0, w, METRICS.header_h, t.card);

        let font = make_font(14, FW_BOLD);
        let old = SelectObject(hdc, font.into());
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, COLORREF(t.text));

        // 文件名（左侧，超长省略）
        let name = wide(ctx.title);
        let mut rc = RECT {
            left: METRICS.pad,
            top: 0,
            right: w - METRICS.pad - 120,
            bottom: METRICS.header_h,
        };
        DrawTextW(
            hdc,
            &mut name.clone(),
            &mut rc,
            DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
        );

        // 副标题（右侧，灰）
        if !ctx.detail.is_empty() {
            let f2 = make_font(12, FW_NORMAL);
            let old2 = SelectObject(hdc, f2.into());
            SetTextColor(hdc, COLORREF(t.muted));
            let det = wide(ctx.detail);
            let mut rc2 = RECT {
                left: w - METRICS.pad - 160,
                top: 0,
                right: w - METRICS.pad,
                bottom: METRICS.header_h,
            };
            DrawTextW(
                hdc,
                &mut det.clone(),
                &mut rc2,
                DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DRAW_TEXT_FORMAT(0x0002), // DT_RIGHT
            );
            let _ = SelectObject(hdc, old2);
            let _ = DeleteObject(f2.into());
        }

        let _ = SelectObject(hdc, old);
        let _ = DeleteObject(font.into());
    }
}

unsafe fn paint_text(
    hdc: HDC,
    place: Placement,
    body_top: i32,
    lines: &[String],
    truncated: bool,
    ctx: &DrawCtx,
) {
    unsafe {
        let t = ctx.theme;
        let font = make_font(13, FW_NORMAL);
        let old = SelectObject(hdc, font.into());
        SetBkMode(hdc, TRANSPARENT);

        let start_y = body_top + METRICS.pad;
        let avail_h = place.h - start_y - METRICS.pad;
        let max_lines = if METRICS.line_h > 0 {
            (avail_h / METRICS.line_h).max(0) as usize
        } else {
            0
        };

        let first = ctx.scroll_first.min(lines.len());
        let end = (first + max_lines).min(lines.len());

        for (i, line) in lines[first..end].iter().enumerate() {
            let y = start_y + (i as i32) * METRICS.line_h;
            let idx = first + i + 1;

            // 行号
            SetTextColor(hdc, COLORREF(t.line_no));
            let no = wide(&idx.to_string());
            let mut rc_no = RECT {
                left: METRICS.pad,
                top: y,
                right: METRICS.pad + METRICS.gutter_w - 6,
                bottom: y + METRICS.line_h,
            };
            DrawTextW(
                hdc,
                &mut no.clone(),
                &mut rc_no,
                DT_SINGLELINE | DRAW_TEXT_FORMAT(0x0002),
            );

            // 正文
            SetTextColor(hdc, COLORREF(t.text));
            let text = wide(line);
            let _ = TextOutW(
                hdc,
                METRICS.pad + METRICS.gutter_w,
                y,
                &text[..text.len().saturating_sub(1)],
            );
        }

        // 截断提示
        if truncated {
            let f2 = make_font(12, FW_NORMAL);
            let old2 = SelectObject(hdc, f2.into());
            SetTextColor(hdc, COLORREF(t.muted));
            let tip = wide("（内容已截断，仅显示前部分）");
            let _ = TextOutW(
                hdc,
                METRICS.pad + METRICS.gutter_w,
                place.h - METRICS.pad - 14,
                &tip[..tip.len().saturating_sub(1)],
            );
            let _ = SelectObject(hdc, old2);
            let _ = DeleteObject(f2.into());
        }

        let _ = SelectObject(hdc, old);
        let _ = DeleteObject(font.into());
    }
}

unsafe fn paint_image(
    hdc: HDC,
    place: Placement,
    body_top: i32,
    w: u32,
    h: u32,
    bgra: &[u8],
    ctx: &DrawCtx,
) {
    unsafe {
        if w == 0 || h == 0 || bgra.is_empty() {
            return;
        }
        let area_l = METRICS.pad;
        let area_t = body_top + METRICS.pad;
        let area_r = place.w - METRICS.pad;
        let area_b = place.h - METRICS.pad;
        let area_w = (area_r - area_l).max(1);
        let area_h = (area_b - area_t).max(1);

        // 保持比例缩放
        let scale = f64::min(area_w as f64 / w as f64, area_h as f64 / h as f64).min(1.0);
        let dw = ((w as f64) * scale).round().max(1.0) as i32;
        let dh = ((h as f64) * scale).round().max(1.0) as i32;
        let dx = area_l + (area_w - dw) / 2;
        let dy = area_t + (area_h - dh) / 2;

        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                // 负高度 = 自上而下（WIC 输出的就是这个顺序）
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let _ = StretchDIBits(
            hdc,
            dx,
            dy,
            dw,
            dh,
            0,
            0,
            w as i32,
            h as i32,
            Some(bgra.as_ptr() as *const _),
            &bi,
            DIB_RGB_COLORS,
            SRCCOPY,
        );

        // 底部标注原始尺寸
        let t = ctx.theme;
        let f2 = make_font(12, FW_NORMAL);
        let old2 = SelectObject(hdc, f2.into());
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, COLORREF(t.muted));
        let info = wide(&format!("{w} × {h}"));
        let _ = TextOutW(
            hdc,
            area_l,
            place.h - METRICS.pad - 14,
            &info[..info.len() - 1],
        );
        let _ = SelectObject(hdc, old2);
        let _ = DeleteObject(f2.into());
    }
}

unsafe fn paint_folder(
    hdc: HDC,
    place: Placement,
    body_top: i32,
    entries: &[super::model::FolderEntry],
    ctx: &DrawCtx,
) {
    unsafe {
        let t = ctx.theme;
        let font = make_font(13, FW_NORMAL);
        let old = SelectObject(hdc, font.into());
        SetBkMode(hdc, TRANSPARENT);

        let start_y = body_top + METRICS.pad;
        let avail_h = place.h - start_y - METRICS.pad;
        let max_lines = (avail_h / METRICS.line_h).max(0) as usize;
        let first = ctx.scroll_first.min(entries.len());
        let end = (first + max_lines).min(entries.len());

        for (i, e) in entries[first..end].iter().enumerate() {
            let y = start_y + (i as i32) * METRICS.line_h;
            SetTextColor(hdc, COLORREF(t.text));
            let label = if e.is_dir {
                format!("[DIR]  {}", e.name)
            } else {
                format!("       {}", e.name)
            };
            let wlabel = wide(&label);
            let _ = TextOutW(hdc, METRICS.pad, y, &wlabel[..wlabel.len() - 1]);

            if !e.is_dir {
                SetTextColor(hdc, COLORREF(t.muted));
                let sz = wide(&kf_core::preview::human_size(e.size));
                let mut rc = RECT {
                    left: place.w - METRICS.pad - 100,
                    top: y,
                    right: place.w - METRICS.pad,
                    bottom: y + METRICS.line_h,
                };
                DrawTextW(
                    hdc,
                    &mut sz.clone(),
                    &mut rc,
                    DT_SINGLELINE | DRAW_TEXT_FORMAT(0x0002),
                );
            }
        }

        if entries.is_empty() {
            SetTextColor(hdc, COLORREF(t.muted));
            let s = wide("（空文件夹）");
            let _ = TextOutW(hdc, METRICS.pad, start_y, &s[..s.len() - 1]);
        }

        let _ = SelectObject(hdc, old);
        let _ = DeleteObject(font.into());
    }
}

unsafe fn paint_placeholder(hdc: HDC, place: Placement, body_top: i32, text: &str, ctx: &DrawCtx) {
    unsafe {
        let t = ctx.theme;
        let font = make_font(13, FW_NORMAL);
        let old = SelectObject(hdc, font.into());
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, COLORREF(t.muted));
        let s = wide(text);
        let mut rc = RECT {
            left: METRICS.pad,
            top: body_top,
            right: place.w - METRICS.pad,
            bottom: place.h - METRICS.pad,
        };
        DrawTextW(
            hdc,
            &mut s.clone(),
            &mut rc,
            DT_SINGLELINE | DT_VCENTER | DRAW_TEXT_FORMAT(0x0001),
        );
        let _ = SelectObject(hdc, old);
        let _ = DeleteObject(font.into());
    }
}

unsafe fn paint_message(hdc: HDC, place: Placement, body_top: i32, text: &str, ctx: &DrawCtx) {
    unsafe {
        let t = ctx.theme;
        let font = make_font(13, FW_NORMAL);
        let old = SelectObject(hdc, font.into());
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, COLORREF(t.muted));
        let s = wide(text);
        let mut rc = RECT {
            left: METRICS.pad,
            top: body_top + METRICS.pad,
            right: place.w - METRICS.pad,
            bottom: place.h - METRICS.pad,
        };
        DrawTextW(hdc, &mut s.clone(), &mut rc, DRAW_TEXT_FORMAT(0x0010)); // DT_WORDBREAK
        let _ = SelectObject(hdc, old);
        let _ = DeleteObject(font.into());
    }
}

unsafe fn make_font(size: i32, weight: windows::Win32::Graphics::Gdi::FONT_WEIGHT) -> HFONT {
    let face = wide("Consolas");
    unsafe {
        CreateFontW(
            -size,
            0,
            0,
            0,
            weight.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            windows::Win32::Graphics::Gdi::OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            DEFAULT_QUALITY,
            (FIXED_PITCH.0 | FF_MODERN.0) as u32,
            PCWSTR(face.as_ptr()),
        )
    }
}
