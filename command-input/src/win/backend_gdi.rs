//! v1.1 渲染后端 (2026-10-04 样式还原): **逐像素 alpha 自合成** (`UpdateLayeredWindow`)
//! + tiny-gdi 离屏画布 + 解析式白边/AA 圆角/高斯阴影。
//!
//! ## 渲染管线
//!
//! - 内容绘制：`tiny_gdi::GdiCanvas`（GDI + GDI+，安全 API）在 32bpp BGRA 离屏面上
//!   画背景/网格/文字/结果行/图标；字体通过 `add_memory_font` 从 `font/font.ttf`
//!   （及可用时 `font/font.bold.ttf`）按进程私有加载，度量用 `GdiTextMeasurer`。
//! - 合成：`crate::compose` 的纯数学（阴影 → 白边/内容 → 徽标/四角）把内容像素转成
//!   预乘 BGRA 帧（`self.layer`）。
//! - 呈现：winsafe 安全 HDC（兼容 DC + `CreateCompatibleBitmap` + `SetDIBits`）上传
//!   预乘帧，winsafe `HWND::UpdateLayeredWindow` 呈现；窗口区域用 winsafe HRGN。
//!
//! 与旧 GDI 路径的差异（记录）：字体质量固定为 ClearType（tiny-gdi 硬编码）；
//! 圆角裁剪由 compose 解析式完成（内容面按包围盒铺满，不再用 GDI Region 裁剪）；
//! 文本省略号由本模块按度量结果截断（`…`），路径省略保留首尾；系统关联图标不再
//! 查询 Shell（见 `shell_icon`）；`winsafe::HRGN::CreateRoundRectRgn` 参数顺序有缺陷，
//! 命中区域改用覆盖同一包围盒的矩形 `CreateRectRgn`（层级 alpha 仍保证视觉圆角）。
//!
//! 文字注记 (R23/R28): 查询区显示层**大写化** + 逐字形固定步距 (pitch = 4×网格步距 DIP);
//! 结果行**不**大写化 (路径省略保留首尾, 文件名大小写有语义)。

use std::time::{Duration, Instant};

use kf_win::winsafe::{self as w, co, prelude::*};
use tiny_gdi::{GdiCanvas, GdiTextMeasurer, RectF, Rgba};

use super::shell_icon::IconCache;
use crate::compose;
use crate::config;
use crate::easing::accelerate_decelerate;
use crate::geometry;
use crate::render::{BackendError, FrameState, RenderBackend};
use crate::results::{Item, RowStyle};
use crate::skin::{self, Rgb};
use crate::win::resources;

/// 常规字重 (FW_NORMAL = 400; 查询区用 FW_BOLD 与其分层)。
const WEIGHT_NORMAL: u16 = 400;
/// 粗体字重 (FW_BOLD = 700; tiny-gdi 接受 GDI lfWeight)。
const WEIGHT_BOLD: u16 = 700;

/// 画布使用物理像素坐标（dpi_scale = 1.0；字号直接传物理像素高度）。
const CANVAS_SCALE: f32 = 1.0;

fn rgba(c: Rgb) -> Rgba {
    Rgba::rgb(c.0, c.1, c.2)
}

fn rectf(rect: (i32, i32, i32, i32)) -> RectF {
    RectF::new(
        rect.0 as f32,
        rect.1 as f32,
        (rect.2 - rect.0).max(0) as f32,
        (rect.3 - rect.1).max(0) as f32,
    )
}

#[derive(Clone, Copy)]
struct ThemeColors {
    query: Rgba,
    search_query: Rgba,
    list_title: Rgba,
    list_sub: Rgba,
    list_highlight: Rgba,
}

impl ThemeColors {
    fn of(s: &skin::Skin) -> Self {
        Self {
            query: rgba(skin::query_text_color(s)),
            search_query: rgba(skin::search_text_color(s)),
            list_title: rgba(skin::query_text_color(s)),
            list_sub: rgba(skin::list_sub_color(s)),
            list_highlight: rgba(skin::list_accent_color(s)),
        }
    }
}

#[derive(Clone, Copy)]
struct TextStyle {
    px: i32,
    weight: u16,
    color: Rgba,
}

#[derive(Clone, Copy)]
enum HAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy)]
enum Ellipsis {
    End,
    Path,
}

fn measure_px(measurer: &GdiTextMeasurer, text: &str, style: TextStyle) -> i32 {
    if text.is_empty() {
        return 0;
    }
    let size = measurer.measure_text_styled(
        text,
        style.px.max(1) as f32,
        config::FONT_FAMILY,
        style.weight,
    );
    size.width.round().max(0.0) as i32
}

/// 量一段 char 切片（分段高亮用）。
fn measure_chars(measurer: &GdiTextMeasurer, chars: &[char], style: TextStyle) -> i32 {
    if chars.is_empty() {
        return 0;
    }
    let text: String = chars.iter().collect();
    measure_px(measurer, &text, style)
}

fn ellipsize(
    measurer: &GdiTextMeasurer,
    text: &str,
    max_width: i32,
    style: TextStyle,
    kind: Ellipsis,
) -> String {
    if text.is_empty() || max_width <= 0 {
        return String::new();
    }
    if measure_px(measurer, text, style) <= max_width {
        return text.to_string();
    }
    const ELL: &str = "…";
    let ell_w = measure_px(measurer, ELL, style);
    if ell_w > max_width {
        return ELL.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    match kind {
        Ellipsis::End => end_ellipsis(measurer, &chars, max_width, style, ELL),
        Ellipsis::Path => path_ellipsis(measurer, &chars, max_width, style, ELL),
    }
}

fn end_ellipsis(
    measurer: &GdiTextMeasurer,
    chars: &[char],
    max_width: i32,
    style: TextStyle,
    ell: &str,
) -> String {
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let mut cand: String = chars[..mid].iter().collect();
        cand.push_str(ell);
        if measure_px(measurer, &cand, style) <= max_width {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let mut out: String = chars[..lo].iter().collect();
    out.push_str(ell);
    out
}

fn path_ellipsis(
    measurer: &GdiTextMeasurer,
    chars: &[char],
    max_width: i32,
    style: TextStyle,
    ell: &str,
) -> String {
    let n = chars.len();
    let mut lo = 0usize;
    let mut hi = n.saturating_sub(1);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let (prefix, suffix) = split_keep(mid);
        let cand = path_candidate(chars, prefix, suffix, ell);
        if measure_px(measurer, &cand, style) <= max_width {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    if lo == 0 {
        return ell.to_string();
    }
    let (prefix, suffix) = split_keep(lo);
    path_candidate(chars, prefix, suffix, ell)
}

/// 路径省略时保留的首尾字符数：首段至少 3 字符（盘符/根），其余偏向文件名尾部。
fn split_keep(keep: usize) -> (usize, usize) {
    let prefix = (keep / 3).max(keep.min(3));
    (prefix, keep - prefix)
}

fn path_candidate(chars: &[char], prefix: usize, suffix: usize, ell: &str) -> String {
    let mut out = String::new();
    out.extend(chars.iter().take(prefix));
    out.push_str(ell);
    out.extend(chars.iter().skip(chars.len() - suffix));
    out
}

fn draw_text_at(
    canvas: &mut GdiCanvas,
    measurer: &GdiTextMeasurer,
    text: &str,
    x: i32,
    rect: (i32, i32, i32, i32),
    style: TextStyle,
) {
    if text.is_empty() || rect.2 <= rect.0 || rect.3 <= rect.1 {
        return;
    }
    let px = style.px.max(1);
    let size = measurer.measure_text_styled(text, px as f32, config::FONT_FAMILY, style.weight);
    let y = rect.1 as f32 + ((rect.3 - rect.1) as f32 - size.height) * 0.5;
    canvas.push_clip(rectf(rect));
    canvas.draw_text_styled(
        text,
        x as f32,
        y,
        px as f32,
        config::FONT_FAMILY,
        style.weight,
        style.color,
    );
    canvas.pop_clip();
}

fn draw_text_in(
    canvas: &mut GdiCanvas,
    measurer: &GdiTextMeasurer,
    text: &str,
    rect: (i32, i32, i32, i32),
    style: TextStyle,
    align: HAlign,
) {
    if text.is_empty() || rect.2 <= rect.0 || rect.3 <= rect.1 {
        return;
    }
    let w = measure_px(measurer, text, style);
    let x = match align {
        HAlign::Left => rect.0,
        HAlign::Center => rect.0 + (rect.2 - rect.0 - w) / 2,
        HAlign::Right => rect.2 - w,
    };
    draw_text_at(canvas, measurer, text, x, rect, style);
}

#[allow(clippy::too_many_arguments)]
fn draw_text_ellipsis(
    canvas: &mut GdiCanvas,
    measurer: &GdiTextMeasurer,
    text: &str,
    rect: (i32, i32, i32, i32),
    style: TextStyle,
    align: HAlign,
    kind: Ellipsis,
) {
    if text.is_empty() || rect.2 <= rect.0 || rect.3 <= rect.1 {
        return;
    }
    let shown = ellipsize(measurer, text, rect.2 - rect.0, style, kind);
    draw_text_in(canvas, measurer, &shown, rect, style, align);
}

/// 查询区绘制上下文（测试直接调用 `draw_query_cells_by_width` 用）。
struct QueryArea {
    rect: (i32, i32, i32, i32),
    text_right: i32,
    dpi: f64,
}

/// 显示层大写化（替代旧 `CharUpperW`）：逐字符取大写映射，保持字符个数不变
/// （避免 `ß → SS` 这类展开改变逐字格布局）。
fn uppercase_units(units: &[u16]) -> Vec<u16> {
    let text = String::from_utf16_lossy(units);
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        out.push(ch.to_uppercase().next().unwrap_or(ch));
    }
    out.encode_utf16().collect()
}

fn cells_of(units: &[u16]) -> Vec<(usize, usize)> {
    let mut cells = Vec::new();
    let mut i = 0usize;
    while i < units.len() {
        let len = if (0xD800..0xDC00).contains(&units[i])
            && i + 1 < units.len()
            && (0xDC00..0xE000).contains(&units[i + 1])
        {
            2
        } else {
            1
        };
        cells.push((i, len));
        i += len;
    }
    cells
}

/// 搜索模式：按实际字宽累加 + 固定小间隙（居中于文字可用区）。
fn draw_query_cells_by_width(
    canvas: &mut GdiCanvas,
    measurer: &GdiTextMeasurer,
    units: &[u16],
    cells: &[(usize, usize)],
    area: &QueryArea,
    style: TextStyle,
) {
    let mut widths: Vec<i32> = Vec::with_capacity(cells.len());
    for &(start, len) in cells {
        let cell = String::from_utf16_lossy(&units[start..start + len]);
        widths.push(measure_px(measurer, &cell, style).max(1));
    }
    let gap = ((geometry::search_font_height_px(area.dpi) as f64) * 0.08)
        .round()
        .max(1.0) as i32;
    let n = cells.len() as i32;
    let total: i32 = widths.iter().sum::<i32>() + gap * (n - 1).max(0);
    let center_x = area.rect.0 + (area.text_right - area.rect.0) / 2;
    let mut x = center_x - total / 2;
    for (idx, &(start, len)) in cells.iter().enumerate() {
        let w = widths[idx];
        if x >= area.text_right {
            x += w + gap;
            continue;
        }
        let cell_right = (x + w).min(area.text_right);
        if cell_right > x {
            let cell = String::from_utf16_lossy(&units[start..start + len]);
            draw_text_in(
                canvas,
                measurer,
                &cell,
                (x, area.rect.1, cell_right, area.rect.3),
                style,
                HAlign::Left,
            );
        }
        x += w + gap;
    }
}

/// 常态：逐字固定步距 + 每格居中（`abc` → `A B C`）。
fn draw_query_cells_by_pitch(
    canvas: &mut GdiCanvas,
    measurer: &GdiTextMeasurer,
    units: &[u16],
    cells: &[(usize, usize)],
    area: &QueryArea,
    pitch: i32,
    style: TextStyle,
) {
    let n = cells.len() as i32;
    let center_x = area.rect.0 + (area.text_right - area.rect.0) / 2;
    for (idx, &(start, len)) in cells.iter().enumerate() {
        let cell_left = center_x - (n * pitch) / 2 + idx as i32 * pitch;
        if cell_left >= area.text_right {
            continue;
        }
        let cell_right = (cell_left + pitch).min(area.text_right);
        if cell_right <= cell_left {
            continue;
        }
        let cell = String::from_utf16_lossy(&units[start..start + len]);
        draw_text_in(
            canvas,
            measurer,
            &cell,
            (cell_left, area.rect.1, cell_right, area.rect.3),
            style,
            HAlign::Center,
        );
    }
}

struct Painter<'a, 'b> {
    canvas: &'a mut GdiCanvas,
    measurer: &'a GdiTextMeasurer,
    icons: &'a IconCache,
    state: &'a FrameState<'b>,
    theme: ThemeColors,
}

impl Painter<'_, '_> {
    fn draw_scene(&mut self) {
        let dpi = self.state.dpi;
        let inset = geometry::band_inset_px(dpi);
        let w = self.state.width_px;
        let h = self.state.height_px;
        let frame = (inset, inset, (w - inset).max(inset), (h - inset).max(inset));
        let query_bottom = geometry::query_bottom_px(self.state.base_height_px, dpi);
        self.canvas.fill_rect(
            RectF::new(0.0, 0.0, w as f32, h as f32),
            rgba(self.state.skin.window_shadow_color),
        );
        self.canvas.fill_rect(
            rectf(frame),
            rgba(skin::panel_content_color(self.state.skin)),
        );
        self.canvas.push_clip(rectf(frame));
        self.draw_grid(frame, query_bottom);
        self.draw_query_text(frame, query_bottom);
        if !self.state.results.is_empty() {
            let sep = geometry::list_separator_px(dpi);
            let line = (frame.0, query_bottom, frame.2, query_bottom + sep);
            self.canvas.fill_rect(
                rectf(line),
                rgba(skin::list_separator_color(self.state.skin)),
            );
            self.draw_results(inset, query_bottom + sep);
        }
        self.canvas.pop_clip();
    }

    fn draw_grid(&mut self, frame: (i32, i32, i32, i32), query_bottom: i32) {
        let dpi = self.state.dpi;
        let color = rgba(skin::grid_content_color(self.state.skin));
        let fw = frame.2 - frame.0;
        let qh = (query_bottom - frame.1).max(0);
        let step = geometry::grid_step_px(dpi);
        let off = geometry::grid_first_offset(step);
        let mut x = off;
        while x < fw - 2 {
            let line = (
                frame.0 + x,
                frame.1 + 2,
                frame.0 + x + 1,
                frame.1 + 2 + (qh - 4).max(0),
            );
            self.canvas.fill_rect(rectf(line), color);
            x += step;
        }
        let mut y = off;
        while y < qh - 2 {
            let line = (
                frame.0 + 2,
                frame.1 + y,
                frame.0 + 2 + (fw - 4),
                frame.1 + y + 1,
            );
            self.canvas.fill_rect(rectf(line), color);
            y += step;
        }
    }

    fn draw_query_text(&mut self, frame: (i32, i32, i32, i32), query_bottom: i32) {
        if self.state.text.is_empty() {
            return;
        }
        let dpi = self.state.dpi;
        let units: Vec<u16> = if crate::inputcase::display_force_upper(self.state.search_mode) {
            uppercase_units(self.state.text)
        } else {
            self.state.text.to_vec()
        };
        let cells = cells_of(&units);
        let query_bottom = query_bottom.max(frame.1);
        let rect = (frame.0, frame.1, frame.2, query_bottom);
        let text_right = geometry::query_text_right_px(rect.2, self.state.badge.is_some(), dpi);
        let area = QueryArea {
            rect,
            text_right,
            dpi,
        };
        if self.state.search_mode {
            let style = TextStyle {
                px: geometry::search_font_height_px(dpi),
                weight: WEIGHT_BOLD,
                color: self.theme.search_query,
            };
            draw_query_cells_by_width(self.canvas, self.measurer, &units, &cells, &area, style);
        } else {
            let style = TextStyle {
                px: geometry::font_height_px(dpi),
                weight: WEIGHT_BOLD,
                color: self.theme.query,
            };
            let pitch = geometry::text_pitch_px(dpi);
            draw_query_cells_by_pitch(
                self.canvas,
                self.measurer,
                &units,
                &cells,
                &area,
                pitch,
                style,
            );
        }
    }

    fn draw_results(&mut self, inset: i32, list_top: i32) {
        let lay = ListLayout::of(self.state, inset, list_top);
        let (start, end) = self.state.results.window();
        for (i, ri) in (start..end).enumerate() {
            let top = list_top + i as i32 * lay.row_h;
            self.paint_result_row(&lay, ri, top);
        }
        self.draw_scrollbar(&lay);
    }

    fn draw_scrollbar(&mut self, lay: &ListLayout) {
        if !lay.has_bar {
            return;
        }
        let total = self.state.results.len();
        let vis = self.state.results.visible_rows();
        let track_top = lay.list_top + 4;
        let track_bot = (self.state.height_px - lay.inset - 4).max(track_top + 1);
        let track_h = track_bot - track_top;
        let thumb_h =
            (((track_h as f64) * (vis as f64) / (total as f64)).round() as i32).clamp(16, track_h);
        let denom = (total - vis).max(1) as f64;
        let off = (((track_h - thumb_h) as f64) * (self.state.results.scroll() as f64 / denom))
            .round() as i32;
        let right = lay.inner_r - lay.sb_m;
        let bar = (
            (right - lay.sb_w).max(lay.inner_l),
            track_top + off,
            right.max(lay.inner_l + 1),
            track_top + off + thumb_h,
        );
        self.canvas
            .fill_rect(rectf(bar), rgba(skin::list_scroll_color(self.state.skin)));
    }

    fn paint_result_row(&mut self, lay: &ListLayout, ri: usize, top: i32) {
        let row_h = lay.row_h;
        let inner_l = lay.inner_l;
        if ri as i32 == self.state.results.selected() {
            let row = (inner_l, top, lay.sel_right.max(inner_l), top + row_h);
            self.canvas
                .fill_rect(rectf(row), rgba(skin::list_select_color(self.state.skin)));
            let acc = (
                inner_l,
                top + 4,
                inner_l + lay.accent_w,
                (top + row_h - 4).max(top + 5),
            );
            self.canvas
                .fill_rect(rectf(acc), rgba(skin::list_accent_color(self.state.skin)));
        }
        let Some(item) = self.state.results.item(ri) else {
            return;
        };
        if self.state.results.style() == RowStyle::Inline {
            self.paint_inline_row(lay, item, top);
            return;
        }
        if item.subtitle.is_empty() {
            let style = self.list_title_style();
            let rect = (
                inner_l + lay.pad,
                top,
                lay.text_right.max(inner_l + lay.pad + 1),
                top + row_h,
            );
            draw_text_ellipsis(
                self.canvas,
                self.measurer,
                &item.title,
                rect,
                style,
                HAlign::Left,
                Ellipsis::Path,
            );
            return;
        }
        let icon_left = inner_l + lay.pad;
        if let Some(icon) = self.icons.get(&item.subtitle) {
            let iy = top + (row_h - lay.icon_sz) / 2;
            self.canvas.draw_image_rgba(
                RectF::new(
                    icon_left as f32,
                    iy as f32,
                    lay.icon_sz as f32,
                    lay.icon_sz as f32,
                ),
                icon.width,
                icon.height,
                &icon.rgba,
            );
        }
        let text_left = icon_left + lay.icon_sz + lay.icon_gap;
        if !item.title.is_empty() {
            let rect = (
                text_left,
                top + 2,
                lay.text_right.max(text_left + 1),
                top + row_h / 2 + 2,
            );
            self.paint_title_highlighted(item, rect);
        }
        if !item.subtitle.is_empty() {
            let style = self.list_sub_style();
            let rect = (
                text_left,
                top + row_h / 2 - 2,
                lay.text_right.max(text_left + 1),
                top + row_h - 2,
            );
            draw_text_ellipsis(
                self.canvas,
                self.measurer,
                &item.subtitle,
                rect,
                style,
                HAlign::Left,
                Ellipsis::Path,
            );
        }
    }

    fn list_title_style(&self) -> TextStyle {
        TextStyle {
            px: geometry::list_title_font_px(self.state.dpi),
            weight: WEIGHT_NORMAL,
            color: self.theme.list_title,
        }
    }

    fn list_sub_style(&self) -> TextStyle {
        TextStyle {
            px: geometry::list_sub_font_px(self.state.dpi),
            weight: WEIGHT_NORMAL,
            color: self.theme.list_sub,
        }
    }

    fn paint_inline_row(&mut self, lay: &ListLayout, item: &Item, top: i32) {
        let left = lay.inner_l + lay.pad;
        let right = lay.text_right.max(left + 1);
        let row_h = lay.row_h;
        if item.title.is_empty() && item.subtitle.is_empty() {
            return;
        }
        let title_style = TextStyle {
            px: geometry::list_inline_title_font_px(self.state.dpi),
            weight: WEIGHT_NORMAL,
            color: self.theme.list_title,
        };
        let title_w = measure_px(self.measurer, &item.title, title_style);
        if !item.title.is_empty() {
            draw_text_ellipsis(
                self.canvas,
                self.measurer,
                &item.title,
                (left, top, right, top + row_h),
                title_style,
                HAlign::Left,
                Ellipsis::End,
            );
        }
        let note_floor = left + title_w + geometry::list_note_gap_px(self.state.dpi);
        if item.subtitle.is_empty() || note_floor >= right {
            return;
        }
        let note_style = TextStyle {
            px: geometry::list_inline_note_font_px(self.state.dpi),
            weight: WEIGHT_NORMAL,
            color: self.theme.list_sub,
        };
        let note_w = measure_px(self.measurer, &item.subtitle, note_style);
        let note_left = (right - note_w).max(note_floor);
        if right - note_floor >= geometry::list_note_min_px(self.state.dpi) {
            draw_text_ellipsis(
                self.canvas,
                self.measurer,
                &item.subtitle,
                (note_left, top, right, top + row_h),
                note_style,
                HAlign::Right,
                Ellipsis::End,
            );
        }
    }

    fn paint_title_highlighted(&mut self, item: &Item, rect: (i32, i32, i32, i32)) {
        let style = self.list_title_style();
        let query = String::from_utf16_lossy(self.state.highlight_query.unwrap_or(self.state.text));
        let spans = crate::search::highlight::spans(&item.title, &query);
        const MAX_SPANS: usize = 4;
        if spans.is_empty() || spans.len() > MAX_SPANS {
            draw_text_ellipsis(
                self.canvas,
                self.measurer,
                &item.title,
                rect,
                style,
                HAlign::Left,
                Ellipsis::End,
            );
            return;
        }
        let chars: Vec<char> = item.title.chars().collect();
        let whole_w = measure_chars(self.measurer, &chars, style);
        let mut segs: Vec<(std::ops::Range<usize>, bool)> = Vec::new();
        let mut pos = 0usize;
        for sp in &spans {
            let start = sp.start.min(chars.len());
            let end = sp.end.min(chars.len());
            if pos < start {
                segs.push((pos..start, false));
            }
            if start < end {
                segs.push((start..end, true));
            }
            pos = end;
        }
        if pos < chars.len() {
            segs.push((pos..chars.len(), false));
        }
        let mut total = 0i32;
        for (range, _) in &segs {
            total += measure_chars(self.measurer, &chars[range.clone()], style);
        }
        let avail_w = rect.2 - rect.0;
        if (total - whole_w).abs() > 2 || total > avail_w {
            draw_text_ellipsis(
                self.canvas,
                self.measurer,
                &item.title,
                rect,
                style,
                HAlign::Left,
                Ellipsis::End,
            );
            return;
        }
        let mut x = rect.0;
        for (range, hl) in &segs {
            let mut seg_style = style;
            if *hl {
                seg_style.color = self.theme.list_highlight;
            }
            x += self.paint_segment(&chars[range.clone()], x, rect, seg_style);
        }
    }

    fn paint_segment(
        &mut self,
        chars: &[char],
        x: i32,
        rect: (i32, i32, i32, i32),
        style: TextStyle,
    ) -> i32 {
        if chars.is_empty() {
            return 0;
        }
        let text: String = chars.iter().collect();
        let w = measure_px(self.measurer, &text, style);
        let clip = (x, rect.1, (x + w + 2).max(x), rect.3);
        draw_text_at(self.canvas, self.measurer, &text, x, clip, style);
        w
    }
}

/// 结果区一次性推导的布局常量 (`draw_results` 与 `repaint_rows` 共用)。
struct ListLayout {
    row_h: i32,
    inner_l: i32,
    inner_r: i32,
    text_right: i32,
    sel_right: i32,
    pad: i32,
    accent_w: i32,
    icon_sz: i32,
    icon_gap: i32,
    sb_w: i32,
    sb_m: i32,
    has_bar: bool,
    list_top: i32,
    inset: i32,
}

impl ListLayout {
    fn of(state: &FrameState, inset: i32, list_top: i32) -> Self {
        let dpi = state.dpi;
        let row_h = geometry::list_row_h_px(dpi);
        let pad = geometry::list_text_pad_px(dpi);
        let accent_w = geometry::list_accent_px(dpi);
        let sb_w = geometry::list_scrollbar_px(dpi);
        let sb_m = geometry::list_scrollbar_margin_px(dpi);
        let bw = geometry::ring_width_px(state.skin, dpi).round() as i32;
        let inner_l = inset + bw;
        let inner_r = state.width_px - inset - bw;
        let total = state.results.len();
        let vis = state.results.visible_rows();
        let has_bar = total > vis && vis > 0;
        let text_right = inner_r - pad - if has_bar { sb_w + sb_m } else { 0 };
        let sel_right = geometry::list_select_right_px(inner_r, has_bar, dpi);
        let icon_sz = geometry::list_icon_px(dpi);
        let icon_gap = geometry::list_icon_gap_px(dpi);
        Self {
            row_h,
            inner_l,
            inner_r,
            text_right,
            sel_right,
            pad,
            accent_w,
            icon_sz,
            icon_gap,
            sb_w,
            sb_m,
            has_bar,
            list_top,
            inset,
        }
    }
}

/// winsafe 兼容位图 + 内存 DC：`SetDIBits` 上传预乘帧，`UpdateLayeredWindow` 源。
struct PresentSurface {
    dc: w::guard::DeleteDCGuard,
    bitmap: w::guard::DeleteObjectGuard<w::HBITMAP>,
    width: u32,
    height: u32,
}

impl PresentSurface {
    fn new(width: i32, height: i32) -> Result<Self, BackendError> {
        let width = u32::try_from(width.max(1)).map_err(|_| BackendError::new("invalid width"))?;
        let height =
            u32::try_from(height.max(1)).map_err(|_| BackendError::new("invalid height"))?;
        let screen = w::HWND::NULL
            .GetDC()
            .map_err(|e| BackendError::new(format!("GetDC failed: {e}")))?;
        let dc = screen
            .CreateCompatibleDC()
            .map_err(|e| BackendError::new(format!("CreateCompatibleDC failed: {e}")))?;
        let bitmap = screen
            .CreateCompatibleBitmap(width as i32, height as i32)
            .map_err(|e| BackendError::new(format!("CreateCompatibleBitmap failed: {e}")))?;
        Ok(Self {
            dc,
            bitmap,
            width,
            height,
        })
    }
}

fn layer_bitmap_info(width: u32, height: u32) -> w::BITMAPINFO {
    let mut bmi = w::BITMAPINFO::default();
    bmi.bmiHeader.biWidth = width as i32;
    bmi.bmiHeader.biHeight = -(height as i32);
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = co::BI::RGB;
    bmi
}

/// 懒创建的离屏画布 + 合成计划 + 图标缓存（R23: 首次 WM_PAINT 才创建）。
struct Resources {
    canvas: GdiCanvas,
    measurer: GdiTextMeasurer,
    plan: compose::Plan,
    icons: IconCache,
}

/// v1.1 tiny-gdi + 逐像素 alpha 后端。
pub struct GdiBackend {
    hwnd: w::HWND,
    /// 整帧不透明度增益 (0..255): 静息 255; 淡出时步进到 0。
    gain: u8,
    theme: ThemeColors,
    res: Option<Resources>,
    present: Option<PresentSurface>,
    /// 合成后的预乘帧（窗口坐标，BGRA）。
    layer: Vec<u8>,
    /// 满不透明度时的**预乘**帧缓存 (淡出时逐帧缩放它, 避免重绘内容)
    frame_full: Vec<u8>,
    /// 内容面是否持有当前帧的内容色 (增量行重绘前置守卫)。
    content_valid: bool,
}

impl Default for GdiBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl GdiBackend {
    pub fn new() -> Self {
        Self {
            hwnd: w::HWND::NULL,
            gain: 255,
            theme: ThemeColors {
                query: Rgba::TRANSPARENT,
                search_query: Rgba::TRANSPARENT,
                list_title: Rgba::TRANSPARENT,
                list_sub: Rgba::TRANSPARENT,
                list_highlight: Rgba::TRANSPARENT,
            },
            res: None,
            present: None,
            layer: Vec::new(),
            frame_full: Vec::new(),
            content_valid: false,
        }
    }

    /// 逐像素合成计划 (几何 + 皮肤 → 解析式 alpha/RGB)。
    fn build_plan(state: &FrameState) -> compose::Plan {
        let s = state.skin;
        let dpi = state.dpi;
        compose::Plan {
            w: state.width_px,
            h: state.height_px,
            frame: geometry::frame_shape(s, dpi, state.width_px, state.height_px),
            ring_px: geometry::ring_width_px(s, dpi),
            ring_rgb: s.border_color,
            ring_alpha: skin::ring_alpha(s),
            fill_alpha: skin::fill_alpha(s),
            shadow: compose::Shadow {
                color: s.window_shadow_color,
                opacity: skin::shadow_peak(s),
                sigma: geometry::shadow_sigma_px(s, dpi),
                dy: geometry::shadow_dy_px(dpi),
            },
            corner: compose::CornerLayer {
                rgb: s.corner_color,
                alpha: s.corner_opacity.clamp(0.0, 1.0),
            },
            badge: state.badge.and_then(|glyph| {
                if !crate::badge::is_known(glyph) {
                    return None;
                }
                let size = geometry::badge_size_px(dpi) as f64;
                let (l, t) = geometry::badge_origin_px(state.width_px, state.base_height_px, dpi);
                Some(compose::BadgeLayer {
                    geom: crate::badge::BadgePaint::magnifier(
                        l as f64,
                        t as f64,
                        size,
                        geometry::badge_stroke_px(dpi),
                    ),
                    rgb: skin::badge_color(s),
                })
            }),
        }
    }

    fn create_resources(state: &FrameState) -> Result<Resources, BackendError> {
        let exe_dir = resources::exe_dir();
        let font_ttf = resources::font_file(&exe_dir);
        let font_bytes = std::fs::read(&font_ttf).map_err(|e| {
            BackendError::with_hresult(
                format!("read font failed: {} ({e})", font_ttf.display()),
                0x8007_0002,
            )
        })?;
        if !tiny_gdi::add_memory_font(config::FONT_FAMILY, &font_bytes) {
            return Err(BackendError::with_hresult(
                format!("add_memory_font failed: {}", font_ttf.display()),
                0x8007_0002,
            ));
        }
        let bold_ttf = resources::font_bold_file(&exe_dir);
        if let Ok(bold_bytes) = std::fs::read(&bold_ttf) {
            let _ = tiny_gdi::add_memory_font(config::FONT_FAMILY, &bold_bytes);
        }
        let measurer = GdiTextMeasurer::with_family(config::FONT_FAMILY)
            .map_err(|e| BackendError::new(format!("text measurer init failed: {e}")))?;
        measurer.set_dpi_scale(CANVAS_SCALE);
        let width = u32::try_from(state.width_px.max(1))
            .map_err(|_| BackendError::new("invalid canvas width"))?;
        let height = u32::try_from(state.height_px.max(1))
            .map_err(|_| BackendError::new("invalid canvas height"))?;
        let canvas = GdiCanvas::new(width, height, CANVAS_SCALE)
            .map_err(|e| BackendError::new(format!("GdiCanvas init failed: {e}")))?;
        Ok(Resources {
            canvas,
            measurer,
            plan: Self::build_plan(state),
            icons: IconCache::new(),
        })
    }

    /// 呈现 (唯一 `UpdateLayeredWindow` 出口): 位置/尺寸不变, 只换内容。
    fn present(&self) -> Result<(), BackendError> {
        let Some(ps) = self.present.as_ref() else {
            return Err(BackendError::new("GDI backend not initialized"));
        };
        if self.layer.len() != (ps.width as usize).saturating_mul(ps.height as usize) * 4 {
            return Err(BackendError::new("layer buffer size mismatch"));
        }
        let rect = self
            .hwnd
            .GetWindowRect()
            .map_err(|e| BackendError::new(format!("GetWindowRect failed: {e}")))?;
        let dst = w::POINT {
            x: rect.left,
            y: rect.top,
        };
        let size = w::SIZE {
            cx: rect.right - rect.left,
            cy: rect.bottom - rect.top,
        };
        let bmi = layer_bitmap_info(ps.width, ps.height);
        ps.dc
            .SetDIBits(
                &ps.bitmap,
                0,
                ps.height,
                &self.layer,
                &bmi,
                co::DIB::RGB_COLORS,
            )
            .map_err(|e| BackendError::new(format!("SetDIBits failed: {e}")))?;
        let src = w::POINT { x: 0, y: 0 };
        let mut blend = w::BLENDFUNCTION::default();
        blend.SourceConstantAlpha = 255;
        let _selected = ps
            .dc
            .SelectObject(&*ps.bitmap)
            .map_err(|e| BackendError::new(format!("SelectObject failed: {e}")))?;
        self.hwnd
            .UpdateLayeredWindow(
                None,
                Some(&dst),
                Some(&size),
                Some(&ps.dc),
                Some(&src),
                w::COLORREF::from_rgb(0, 0, 0),
                &blend,
                co::ULW::ALPHA,
            )
            .map_err(|e| BackendError::new(format!("UpdateLayeredWindow failed: {e}")))?;
        Ok(())
    }

    /// 全帧合成 + 缓存满帧 + 呈现。
    fn compose_and_present(&mut self) -> Result<(), BackendError> {
        {
            let Some(res) = self.res.as_mut() else {
                return Err(BackendError::new("GDI backend not initialized"));
            };
            let plan = res.plan.clone();
            let pixels = res.canvas.pixels_bgra();
            if pixels.len() != self.layer.len() || pixels.is_empty() {
                return Err(BackendError::new("content canvas size mismatch"));
            }
            self.layer.copy_from_slice(pixels);
            compose::composite(&mut self.layer, &plan, 1.0);
        }
        self.frame_full.clear();
        self.frame_full.extend_from_slice(&self.layer);
        self.gain = 255;
        self.present()
    }

    /// 一次完整重绘 (画布 → 逐像素合成 → 呈现)。
    fn draw(&mut self, state: &FrameState, validate: bool) -> Result<(), BackendError> {
        let plan = Self::build_plan(state);
        {
            let Some(res) = self.res.as_mut() else {
                return Err(BackendError::new("GDI backend not initialized"));
            };
            res.plan = plan;
            let Resources {
                canvas,
                measurer,
                plan: _,
                icons,
            } = res;
            let mut painter = Painter {
                canvas: &mut *canvas,
                measurer: &*measurer,
                icons,
                state,
                theme: self.theme,
            };
            painter.draw_scene();
        }
        self.compose_and_present()?;
        self.content_valid = true;
        if validate {
            let _ = self.hwnd.ValidateRect(None);
        }
        Ok(())
    }

    /// 增量行重绘：只重画 rows 里的结果行 + 滚动条，再合成这些条带并呈现。
    fn repaint_rows_impl(
        &mut self,
        state: &FrameState,
        rows: &[usize],
    ) -> Result<(), BackendError> {
        if !self.content_valid {
            return self.paint(state);
        }
        let dpi = state.dpi;
        let inset = geometry::band_inset_px(dpi);
        let list_top =
            geometry::query_bottom_px(state.base_height_px, dpi) + geometry::list_separator_px(dpi);
        let lay = ListLayout::of(state, inset, list_top);
        let (start, end) = state.results.window();
        let mut strips: Vec<(i32, i32, i32, i32)> = Vec::with_capacity(rows.len() + 1);
        {
            let Some(res) = self.res.as_mut() else {
                return Err(BackendError::new("GDI backend not initialized"));
            };
            let plan = res.plan.clone();
            let Resources {
                canvas,
                measurer,
                plan: _,
                icons,
            } = res;
            let bg = rgba(skin::panel_content_color(state.skin));
            {
                let mut painter = Painter {
                    canvas: &mut *canvas,
                    measurer: &*measurer,
                    icons,
                    state,
                    theme: self.theme,
                };
                for &row in rows {
                    if (row as i32) < start as i32 || row >= end {
                        continue;
                    }
                    let top = list_top + (row - start) as i32 * lay.row_h;
                    let strip = (
                        lay.inner_l,
                        top,
                        lay.inner_r.max(lay.inner_l),
                        top + lay.row_h,
                    );
                    painter.canvas.fill_rect(rectf(strip), bg);
                    painter.paint_result_row(&lay, row, top);
                    strips.push(strip);
                }
                if lay.has_bar {
                    painter.draw_scrollbar(&lay);
                    let track_top = list_top + 4;
                    let track_bot = (state.height_px - inset - 4).max(track_top + 1);
                    strips.push((
                        (lay.inner_r - lay.sb_m - lay.sb_w - 2).max(lay.inner_l),
                        track_top,
                        lay.inner_r,
                        track_bot,
                    ));
                }
            }
            let src = canvas.pixels_bgra();
            if src.len() != self.layer.len() || src.is_empty() {
                return Err(BackendError::new("content canvas size mismatch"));
            }
            for strip in &strips {
                compose::composite_rect(src, &mut self.layer, &plan, *strip, 1.0);
            }
        }
        self.frame_full.clear();
        self.frame_full.extend_from_slice(&self.layer);
        self.gain = 255;
        self.present()
    }

    /// 把缓存的满帧按增益整帧缩放后呈现 (淡出/复原共用)。
    fn blit_gain(&mut self, gain01: f64) {
        if self.frame_full.len() != self.layer.len() || self.layer.is_empty() {
            return;
        }
        compose::scale_frame(&self.frame_full, &mut self.layer, gain01);
        self.gain = (gain01 * 255.0).round().clamp(0.0, 255.0) as u8;
        let _ = self.present();
    }

    /// 命中测试区域 (白框 + 阴影带包围盒) 施加到窗口。
    ///
    /// winsafe 0.0.29 的 `HRGN::CreateRoundRectRgn` 把 `bottom` 误传成 `top`，
    /// 这里改用 `CreateRectRgn` 的同包围盒矩形；圆角像素仍由 `compose` 的逐像素
    /// alpha 保证透明，命中区域仅四角略大。
    fn apply_hit_region(&self, plan: &compose::Plan) {
        if self.hwnd.ptr().is_null() {
            return;
        }
        let ext = plan.shadow_extent_px();
        let inset = plan.frame.l.round() as i32;
        let bounds = w::RECT {
            left: (inset - ext).max(0),
            top: (inset - ext).max(0),
            right: plan.w - inset + ext,
            bottom: plan.h - inset + ext,
        };
        let Ok(mut rgn) = w::HRGN::CreateRectRgn(bounds) else {
            return;
        };
        if self.hwnd.SetWindowRgn(&rgn, true).is_ok() {
            let _ = rgn.leak(); // 成功后区域归系统所有
        }
    }
}

impl RenderBackend for GdiBackend {
    fn ex_style_additions(&self) -> u32 {
        0x0008_0000 // WS_EX_LAYERED
    }

    fn init(&mut self, hwnd: usize, state: &FrameState) -> Result<(), BackendError> {
        let hwnd = kf_win::winhost::to_winsafe_raw(hwnd as isize)
            .ok_or_else(|| BackendError::new("window handle not found"))?;
        self.hwnd = hwnd;
        self.gain = 255;
        self.theme = ThemeColors::of(state.skin);

        // DWM 阴影钩子（winsafe 安全封装）：失败仅影响外观。
        if w::DwmIsCompositionEnabled().unwrap_or(false) {
            let _ = self
                .hwnd
                .DwmSetWindowAttribute(w::DwmAttr::NcRenderingPolicy(
                    co::DWMNCRENDERINGPOLICY::ENABLED,
                ));
            let margins = w::MARGINS {
                cxLeftWidth: 1,
                cxRightWidth: 1,
                cyTopHeight: 1,
                cyBottomHeight: 1,
            };
            let _ = self.hwnd.DwmExtendFrameIntoClientArea(&margins);
        }

        let res = Self::create_resources(state)?;
        let plan = res.plan.clone();
        let w =
            u32::try_from(state.width_px.max(1)).map_err(|_| BackendError::new("invalid width"))?;
        let h = u32::try_from(state.height_px.max(1))
            .map_err(|_| BackendError::new("invalid height"))?;
        self.present = Some(PresentSurface::new(state.width_px, state.height_px)?);
        self.layer = vec![0u8; (w as usize).saturating_mul(h as usize) * 4];
        self.frame_full.clear();
        self.content_valid = false;
        self.res = Some(res);
        self.apply_hit_region(&plan);
        Ok(())
    }

    fn paint(&mut self, state: &FrameState) -> Result<(), BackendError> {
        self.draw(state, true)
    }

    fn pre_show(&mut self, state: &FrameState) -> Result<(), BackendError> {
        self.draw(state, false)
    }

    fn resize(&mut self, state: &FrameState) -> Result<(), BackendError> {
        let plan = Self::build_plan(state);
        let width = state.width_px.max(1);
        let height = state.height_px.max(1);
        if let Some(res) = self.res.as_mut() {
            let canvas = GdiCanvas::new(
                u32::try_from(width).map_err(|_| BackendError::new("invalid canvas width"))?,
                u32::try_from(height).map_err(|_| BackendError::new("invalid canvas height"))?,
                CANVAS_SCALE,
            )
            .map_err(|e| BackendError::new(format!("GdiCanvas resize failed: {e}")))?;
            res.canvas = canvas;
            res.plan = plan.clone();
        }
        self.present = Some(PresentSurface::new(width, height)?);
        self.layer
            .resize((width as usize).saturating_mul(height as usize) * 4, 0);
        self.frame_full.clear();
        self.content_valid = false;
        self.apply_hit_region(&plan);
        Ok(())
    }

    fn repaint_rows(&mut self, state: &FrameState, rows: &[usize]) -> Result<(), BackendError> {
        self.repaint_rows_impl(state, rows)
    }

    fn fade_out(&mut self, duration_secs: f64) {
        if self.frame_full.is_empty() {
            self.gain = 0;
            return;
        }
        let from = self.gain as f64;
        let dur = if duration_secs.is_finite() && duration_secs > 0.0 {
            Duration::from_secs_f64(duration_secs)
        } else {
            Duration::ZERO
        };
        let start = Instant::now();
        if !dur.is_zero() {
            loop {
                let t = start.elapsed().as_secs_f64() / dur.as_secs_f64();
                if t >= 1.0 {
                    break;
                }
                let g = from * (1.0 - accelerate_decelerate(t));
                self.blit_gain(g);
                w::Sleep(16);
            }
        }
        self.blit_gain(0.0);
    }

    fn on_hidden(&mut self) {
        self.blit_gain(1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Once;

    fn load_test_font() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../bin/font/font.ttf");
            if let Ok(bytes) = std::fs::read(path) {
                let _ = tiny_gdi::add_memory_font(config::FONT_FAMILY, &bytes);
            }
        });
    }

    /// 超长查询文本不得画进徽标区域（2026-12-05 用户反馈）。
    #[test]
    #[cfg(windows)]
    fn long_query_text_never_paints_into_badge_area() {
        use crate::badge::BadgePaint;

        load_test_font();
        const W: i32 = 925;
        const H: i32 = 200;
        let dpi = 120.0;
        let mut canvas = GdiCanvas::new(W as u32, H as u32, CANVAS_SCALE).expect("canvas init");
        canvas.clear(Rgba::WHITE);
        let measurer = GdiTextMeasurer::new().expect("measurer init");
        measurer.set_dpi_scale(CANVAS_SCALE);

        let text: String = "s".repeat(200);
        let units: Vec<u16> = text.encode_utf16().collect();
        let cells: Vec<(usize, usize)> = (0..units.len()).map(|i| (i, 1)).collect();
        let inset = geometry::band_inset_px(dpi);
        let rect = (inset, 0, W - inset, H);
        let text_right = geometry::query_text_right_px(rect.2, true, dpi);
        let area = QueryArea {
            rect,
            text_right,
            dpi,
        };
        let style = TextStyle {
            px: geometry::search_font_height_px(dpi),
            weight: WEIGHT_BOLD,
            color: Rgba::BLACK,
        };
        draw_query_cells_by_width(&mut canvas, &measurer, &units, &cells, &area, style);
        canvas.flush();
        let buf = canvas.pixels_bgra();
        assert_eq!(buf.len(), (W * H * 4) as usize);

        let (bx, by) = geometry::badge_origin_px(W, H, dpi);
        let size = geometry::badge_size_px(dpi);
        let badge = BadgePaint::magnifier(
            bx as f64,
            by as f64,
            size as f64,
            geometry::badge_stroke_px(dpi),
        );
        let (x0, y0) = (badge.bx0 - 2, badge.by0 - 2);
        let (x1, y1) = (badge.bx1 + 2, badge.by1 + 2);

        let mut painted = 0usize;
        for y in y0.max(0)..y1.min(H) {
            for x in x0.max(0)..x1.min(W) {
                let o = ((y * W + x) * 4) as usize;
                let (b, g, r) = (buf[o], buf[o + 1], buf[o + 2]);
                if r < 200 || g < 200 || b < 200 {
                    painted += 1;
                }
            }
        }
        assert_eq!(
            painted, 0,
            "徽标包围盒 ({x0},{y0})-({x1},{y1}) 内有 {painted} 个像素被文字画到；\
             文字右边界 text_right={text_right}，徽标左缘 badge_left={bx}"
        );
    }

    /// 分段绘制的核心正确性：各段宽度之和约等于整串宽度。
    #[test]
    #[cfg(windows)]
    fn segmented_width_matches_whole() {
        load_test_font();
        let measurer = GdiTextMeasurer::new().expect("measurer init");
        measurer.set_dpi_scale(CANVAS_SCALE);
        let style = TextStyle {
            px: 18,
            weight: WEIGHT_NORMAL,
            color: Rgba::BLACK,
        };
        let whole: Vec<char> = "keyflux.exe".chars().collect();
        let seg1: Vec<char> = "keyflux".chars().collect();
        let seg2: Vec<char> = ".exe".chars().collect();
        let w_whole = measure_chars(&measurer, &whole, style);
        let w_sum = measure_chars(&measurer, &seg1, style) + measure_chars(&measurer, &seg2, style);
        assert!(w_whole > 0, "整串宽度应大于 0 (字体没选进去?)");
        assert!(
            (w_whole - w_sum).abs() <= 4,
            "分段和 {w_sum} 与整串 {w_whole} 相差过大"
        );

        let cjk: Vec<char> = "测试文件".chars().collect();
        let c1: Vec<char> = "测试".chars().collect();
        let c2: Vec<char> = "文件".chars().collect();
        let cw = measure_chars(&measurer, &cjk, style);
        let cs = measure_chars(&measurer, &c1, style) + measure_chars(&measurer, &c2, style);
        assert!(cw > 0);
        assert!((cw - cs).abs() <= 4, "中文分段和 {cs} 与整串 {cw} 不一致");
    }

    #[test]
    fn ellipsis_never_exceeds_available_width() {
        load_test_font();
        let measurer = GdiTextMeasurer::new().expect("measurer init");
        measurer.set_dpi_scale(CANVAS_SCALE);
        let style = TextStyle {
            px: 18,
            weight: WEIGHT_NORMAL,
            color: Rgba::BLACK,
        };
        for (kind, text) in [
            (Ellipsis::End, "a-very-long-file-name-that-does-not-fit.exe"),
            (
                Ellipsis::Path,
                r"C:\Users\Someone\Documents\Projects\very-long-path\file-name.exe",
            ),
        ] {
            let max_w = 160;
            let shown = ellipsize(&measurer, text, max_w, style, kind);
            assert!(shown.contains('…'), "应出现省略号: {shown}");
            assert!(
                measure_px(&measurer, &shown, style) <= max_w,
                "省略结果超出可用宽度: {shown}"
            );
        }
    }
}
