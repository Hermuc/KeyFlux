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

use winsafe::{self as w, co};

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

/// 画一帧到窗口 DC（`hdc` 来自 `BeginPaint` 守卫）。
pub fn paint(hdc: &w::HDC, place: Placement, ctx: &DrawCtx) {
    let Ok(mem) = hdc.CreateCompatibleDC() else {
        return;
    };
    let Ok(bmp) = hdc.CreateCompatibleBitmap(place.w, place.h) else {
        return;
    };
    let Ok(_old) = mem.SelectObject(&*bmp) else {
        return;
    };

    // 背景
    crate::gdi::fill_rect(&mem, 0, 0, place.w, place.h, ctx.theme.bg);

    // 标题栏
    paint_header(&mem, place.w, ctx);

    // 分隔线
    crate::gdi::fill_rect(
        &mem,
        0,
        METRICS.header_h,
        place.w,
        METRICS.header_h + 1,
        ctx.theme.border,
    );

    // 悬停时插入路径栏，正文整体下移
    let body_top = match ctx.hover_path {
        Some(path) => {
            paint_path_bar(&mem, place.w, path, ctx);
            METRICS.header_h + 1 + METRICS.path_bar_h
        }
        None => METRICS.header_h + 1,
    };
    match ctx.content {
        PreviewContent::Text {
            lines, truncated, ..
        } => {
            paint_text(&mem, place, body_top, lines, *truncated, ctx);
        }
        PreviewContent::Image {
            width,
            height,
            bgra,
        } => {
            paint_image(&mem, place, body_top, *width, *height, bgra, ctx);
        }
        PreviewContent::Folder { entries } => {
            paint_folder(&mem, place, body_top, entries, ctx);
        }
        PreviewContent::Message { text } => {
            paint_message(&mem, place, body_top, text, ctx);
        }
    }

    // 一次性贴到窗口
    let _ = hdc.BitBlt(
        w::POINT { x: 0, y: 0 },
        w::SIZE {
            cx: place.w,
            cy: place.h,
        },
        &mem,
        w::POINT { x: 0, y: 0 },
        co::ROP::SRCCOPY,
    );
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
fn paint_path_bar(hdc: &w::HDC, w: i32, path: &str, ctx: &DrawCtx) {
    let t = ctx.theme;
    let top = METRICS.header_h + 1;
    let bottom = top + METRICS.path_bar_h;

    // 背景比标题栏深一档，视觉上区分「临时出现的辅助信息」
    crate::gdi::fill_rect(hdc, 0, top, w, bottom, t.code_bg);

    // 与正文之间的细分隔线
    crate::gdi::fill_rect(hdc, 0, bottom, w, bottom + 1, t.border);

    let Some(font) = make_font(12, 400) else {
        return;
    };
    let _old = hdc.SelectObject(&*font);
    let _ = hdc.SetBkMode(co::BKMODE::TRANSPARENT);
    let _ = hdc.SetTextColor(kf_win::paint::colorref(t.muted));

    let mut rc = w::RECT {
        left: METRICS.pad,
        top,
        right: w - METRICS.pad,
        bottom,
    };
    let _ = hdc.DrawText(
        path,
        &mut rc,
        co::DT::SINGLELINE | co::DT::VCENTER | co::DT::PATH_ELLIPSIS,
    );
}

fn paint_header(hdc: &w::HDC, w: i32, ctx: &DrawCtx) {
    let t = ctx.theme;
    crate::gdi::fill_rect(hdc, 0, 0, w, METRICS.header_h, t.card);

    let Some(font) = make_font(14, 700) else {
        return;
    };
    let _old = hdc.SelectObject(&*font);
    let _ = hdc.SetBkMode(co::BKMODE::TRANSPARENT);
    let _ = hdc.SetTextColor(kf_win::paint::colorref(t.text));

    // 文件名（左侧，超长省略）
    let mut rc = w::RECT {
        left: METRICS.pad,
        top: 0,
        right: w - METRICS.pad - 120,
        bottom: METRICS.header_h,
    };
    let _ = hdc.DrawText(
        ctx.title,
        &mut rc,
        co::DT::SINGLELINE | co::DT::VCENTER | co::DT::END_ELLIPSIS,
    );

    // 副标题（右侧，灰）
    if !ctx.detail.is_empty() {
        if let Some(f2) = make_font(12, 400) {
            let _old2 = hdc.SelectObject(&*f2);
            let _ = hdc.SetTextColor(kf_win::paint::colorref(t.muted));
            let mut rc2 = w::RECT {
                left: w - METRICS.pad - 160,
                top: 0,
                right: w - METRICS.pad,
                bottom: METRICS.header_h,
            };
            let _ = hdc.DrawText(
                ctx.detail,
                &mut rc2,
                co::DT::SINGLELINE | co::DT::VCENTER | co::DT::END_ELLIPSIS | co::DT::RIGHT,
            );
        }
    }
}

fn paint_text(
    hdc: &w::HDC,
    place: Placement,
    body_top: i32,
    lines: &[String],
    truncated: bool,
    ctx: &DrawCtx,
) {
    let t = ctx.theme;
    let Some(font) = make_font(13, 400) else {
        return;
    };
    let _old = hdc.SelectObject(&*font);
    let _ = hdc.SetBkMode(co::BKMODE::TRANSPARENT);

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
        let _ = hdc.SetTextColor(kf_win::paint::colorref(t.line_no));
        let mut rc_no = w::RECT {
            left: METRICS.pad,
            top: y,
            right: METRICS.pad + METRICS.gutter_w - 6,
            bottom: y + METRICS.line_h,
        };
        let _ = hdc.DrawText(
            &idx.to_string(),
            &mut rc_no,
            co::DT::SINGLELINE | co::DT::RIGHT,
        );

        // 正文
        let _ = hdc.SetTextColor(kf_win::paint::colorref(t.text));
        let _ = hdc.TextOut(METRICS.pad + METRICS.gutter_w, y, line);
    }

    // 截断提示
    if truncated {
        if let Some(f2) = make_font(12, 400) {
            let _old2 = hdc.SelectObject(&*f2);
            let _ = hdc.SetTextColor(kf_win::paint::colorref(t.muted));
            let _ = hdc.TextOut(
                METRICS.pad + METRICS.gutter_w,
                place.h - METRICS.pad - 14,
                "（内容已截断，仅显示前部分）",
            );
        }
    }
}

/// 把 32bpp 自上而下 BGRA 像素缩放到目标 DC。
///
/// winsafe 0.0.29 没有 `StretchDIBits` 的安全封装：这里先 `SetDIBits` 填到
/// 兼容位图，再经临时内存 DC 用 `StretchBlt` 贴过去（等价语义）。
#[expect(
    clippy::too_many_arguments,
    reason = "离屏 DIB 贴图需要目标矩形、源尺寸与像素缓冲"
)]
fn blit_dib(hdc: &w::HDC, dx: i32, dy: i32, dw: i32, dh: i32, w: u32, h: u32, bgra: &[u8]) {
    if w == 0 || h == 0 || bgra.is_empty() {
        return;
    }
    let Some(expected) = (w as usize)
        .checked_mul(h as usize)
        .and_then(|n| n.checked_mul(4))
    else {
        return;
    };
    if bgra.len() < expected {
        return;
    }

    // `BITMAPINFOHEADER.biSize` 在 winsafe 是私有字段，不能用结构体更新语法；
    // 从 `Default`（宏已填好 `biSize`）开始，只改公开字段。
    let mut bmi = w::BITMAPINFO::default();
    bmi.bmiHeader.biWidth = w as i32;
    // 负高度 = 自上而下（WIC/image 输出的就是这个顺序）
    bmi.bmiHeader.biHeight = -(h as i32);
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = co::BI::RGB;

    let Ok(src_dc) = hdc.CreateCompatibleDC() else {
        return;
    };
    let Ok(bmp) = hdc.CreateCompatibleBitmap(w as i32, h as i32) else {
        return;
    };
    if src_dc
        .SetDIBits(&bmp, 0, h, bgra, &bmi, co::DIB::RGB_COLORS)
        .is_err()
    {
        return;
    }
    let Ok(_old) = src_dc.SelectObject(&*bmp) else {
        return;
    };

    let _ = hdc.StretchBlt(
        w::POINT { x: dx, y: dy },
        w::SIZE { cx: dw, cy: dh },
        &src_dc,
        w::POINT { x: 0, y: 0 },
        w::SIZE {
            cx: w as i32,
            cy: h as i32,
        },
        co::ROP::SRCCOPY,
    );
}

fn paint_image(
    hdc: &w::HDC,
    place: Placement,
    body_top: i32,
    w: u32,
    h: u32,
    bgra: &[u8],
    ctx: &DrawCtx,
) {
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

    blit_dib(hdc, dx, dy, dw, dh, w, h, bgra);

    // 底部标注原始尺寸
    let t = ctx.theme;
    if let Some(f2) = make_font(12, 400) {
        let _old2 = hdc.SelectObject(&*f2);
        let _ = hdc.SetBkMode(co::BKMODE::TRANSPARENT);
        let _ = hdc.SetTextColor(kf_win::paint::colorref(t.muted));
        let _ = hdc.TextOut(area_l, place.h - METRICS.pad - 14, &format!("{w} × {h}"));
    }
}

fn paint_folder(
    hdc: &w::HDC,
    place: Placement,
    body_top: i32,
    entries: &[super::model::FolderEntry],
    ctx: &DrawCtx,
) {
    let t = ctx.theme;
    let Some(font) = make_font(13, 400) else {
        return;
    };
    let _old = hdc.SelectObject(&*font);
    let _ = hdc.SetBkMode(co::BKMODE::TRANSPARENT);

    let start_y = body_top + METRICS.pad;
    let avail_h = place.h - start_y - METRICS.pad;
    let max_lines = (avail_h / METRICS.line_h).max(0) as usize;
    let first = ctx.scroll_first.min(entries.len());
    let end = (first + max_lines).min(entries.len());

    for (i, e) in entries[first..end].iter().enumerate() {
        let y = start_y + (i as i32) * METRICS.line_h;
        let _ = hdc.SetTextColor(kf_win::paint::colorref(t.text));
        let label = if e.is_dir {
            format!("[DIR]  {}", e.name)
        } else {
            format!("       {}", e.name)
        };
        let _ = hdc.TextOut(METRICS.pad, y, &label);

        if !e.is_dir {
            let _ = hdc.SetTextColor(kf_win::paint::colorref(t.muted));
            let mut rc = w::RECT {
                left: place.w - METRICS.pad - 100,
                top: y,
                right: place.w - METRICS.pad,
                bottom: y + METRICS.line_h,
            };
            let _ = hdc.DrawText(
                &kf_core::preview::human_size(e.size),
                &mut rc,
                co::DT::SINGLELINE | co::DT::RIGHT,
            );
        }
    }

    if entries.is_empty() {
        let _ = hdc.SetTextColor(kf_win::paint::colorref(t.muted));
        let _ = hdc.TextOut(METRICS.pad, start_y, "（空文件夹）");
    }
}

fn paint_message(hdc: &w::HDC, place: Placement, body_top: i32, text: &str, ctx: &DrawCtx) {
    let t = ctx.theme;
    let Some(font) = make_font(13, 400) else {
        return;
    };
    let _old = hdc.SelectObject(&*font);
    let _ = hdc.SetBkMode(co::BKMODE::TRANSPARENT);
    let _ = hdc.SetTextColor(kf_win::paint::colorref(t.muted));
    let mut rc = w::RECT {
        left: METRICS.pad,
        top: body_top + METRICS.pad,
        right: place.w - METRICS.pad,
        bottom: place.h - METRICS.pad,
    };
    let _ = hdc.DrawText(text, &mut rc, co::DT::WORDBREAK);
}

fn make_font(size: i32, weight: i32) -> Option<w::guard::DeleteObjectGuard<w::HFONT>> {
    let mut pitch = co::PITCH::FIXED;
    pitch.add_family(co::FF::MODERN);
    w::HFONT::CreateFont(
        w::SIZE { cx: 0, cy: -size },
        0,
        0,
        kf_win::paint::fw(weight),
        false,
        false,
        false,
        co::CHARSET::DEFAULT,
        co::OUT_PRECIS::DEFAULT,
        co::CLIP::DEFAULT_PRECIS,
        co::QUALITY::DEFAULT,
        pitch,
        "Consolas",
    )
    .ok()
}
