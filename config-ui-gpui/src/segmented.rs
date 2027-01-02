//! 分段滑轨（Segmented）：单轨道 + 滑动药丸的单选切换控件。
//!
//! 段宽由标签文本实测宽加固定左右内边距算出（与 `pages/abbr.rs` 的键帽测量同法），
//! 药丸位置与宽度各由一个 `gpui_base::spring` 驱动：首帧直接落位，切换中途重定向保留
//! 速度，`reduce_motion` 下直接取目标值。轨道只画一行自然宽、段间无间隙；超宽由调用方
//! 包一层横向滚动。

use std::rc::Rc;

use gpui_kit::base::spring;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::theme;

/// 轨道外高（border-box）：1px 边框 ×2 + 2px 内边距 ×2 + 26px 药丸。
const TRACK_H: f32 = 32.0;
const TRACK_PAD: f32 = 2.0;
const TRACK_BORDER: f32 = 1.0;
const TRACK_RADIUS: f32 = 10.0;
const THUMB_H: f32 = TRACK_H - 2.0 * (TRACK_BORDER + TRACK_PAD);
const THUMB_RADIUS: f32 = 8.0;
const TEXT_SIZE: f32 = 13.0;
/// 段内左右留白。
const SEG_PAD_X: f32 = 14.0;
/// 段最小宽度（短标签不塌成一点）。
const MIN_SEG_W: f32 = 44.0;

/// 一个分段：`id` 作点击区元素标识（列表变化时保持身份），`label` 决定显示与段宽。
#[derive(Clone)]
pub struct SegmentedItem {
    pub id: SharedString,
    pub label: SharedString,
}

type Handler = Rc<dyn Fn(&usize, &mut Window, &mut App)>;

/// 受控分段滑轨：宿主传 `selected` 与回调，本控件只上报被点的段下标。
#[derive(IntoElement)]
pub struct Segmented {
    id: ElementId,
    items: Vec<SegmentedItem>,
    selected: Option<usize>,
    on_select: Option<Handler>,
    on_secondary: Option<Handler>,
}

impl Segmented {
    pub fn new(
        id: impl Into<ElementId>,
        items: Vec<SegmentedItem>,
        selected: Option<usize>,
    ) -> Self {
        Self {
            id: id.into(),
            items,
            selected,
            on_select: None,
            on_secondary: None,
        }
    }

    /// 左键点选回调，参数为段下标。
    pub fn on_select(mut self, handler: impl Fn(&usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_select = Some(Rc::new(handler));
        self
    }

    /// 右键回调，参数为段下标。
    pub fn on_secondary(
        mut self,
        handler: impl Fn(&usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_secondary = Some(Rc::new(handler));
        self
    }
}

/// 标签实测宽度。渲染与测量必须同字体、同字号、同字重，否则段宽会与文字偏差。
fn measure_label(window: &Window, family: &SharedString, label: &str) -> f32 {
    if label.is_empty() {
        return 0.0;
    }
    let runs = [TextRun {
        len: label.len(),
        font: font(family.clone()),
        ..Default::default()
    }];
    window
        .text_system()
        .layout_line(label, px(TEXT_SIZE), &runs, None)
        .width
        .as_f32()
}

/// 段宽 = 文本宽 + 两侧内边距，向上取整到整像素，不小于最小宽。
fn segment_width(text_width: f32) -> f32 {
    (text_width + 2.0 * SEG_PAD_X).ceil().max(MIN_SEG_W)
}

/// 选中段的药丸矩形 `(x, width)`，x 为段前缀和（段间无间隙）；越界或空返回 `None`。
fn thumb_rect(widths: &[f32], selected: usize) -> Option<(f32, f32)> {
    let width = *widths.get(selected)?;
    Some((widths[..selected].iter().sum(), width))
}

impl RenderOnce for Segmented {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let family = cx.theme().font_family.clone();
        let policy = cx.theme().motion_tokens().spring_move;

        let widths: Vec<f32> = self
            .items
            .iter()
            .map(|item| segment_width(measure_label(window, &family, &item.label)))
            .collect();
        let selected = self.selected.filter(|index| *index < self.items.len());
        let thumb = selected.and_then(|index| thumb_rect(&widths, index));

        let (thumb_x, thumb_w) = match thumb {
            Some((x, width)) => (
                spring((self.id.clone(), "thumb-x"), px(x), policy, window, cx),
                spring((self.id.clone(), "thumb-w"), px(width), policy, window, cx),
            ),
            None => (px(0.0), px(0.0)),
        };

        let track_w = widths.iter().sum::<f32>() + 2.0 * TRACK_PAD;
        let mut track = div()
            .relative()
            .flex()
            .flex_row()
            .flex_shrink_0()
            .h(px(TRACK_H))
            .w(px(track_w))
            .p(px(TRACK_PAD))
            .rounded(px(TRACK_RADIUS))
            .border_1()
            .border_color(theme::line_soft())
            .bg(theme::segment_track());

        if selected.is_some() {
            track = track.child(
                div()
                    .absolute()
                    .left(px(TRACK_PAD) + thumb_x)
                    .top(px(TRACK_PAD))
                    .w(thumb_w)
                    .h(px(THUMB_H))
                    .rounded(px(THUMB_RADIUS))
                    .border_1()
                    .border_color(theme::line_soft())
                    .bg(theme::segment_thumb()),
            );
        }

        for (index, item) in self.items.iter().enumerate() {
            let is_selected = selected == Some(index);
            let select = self.on_select.clone();
            let secondary = self.on_secondary.clone();
            let mut segment = div()
                .id((self.id.clone(), item.id.clone()))
                .flex()
                .flex_row()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .w(px(widths[index]))
                .h(px(THUMB_H))
                .rounded(px(THUMB_RADIUS))
                .text_size(px(TEXT_SIZE))
                .text_color(if is_selected {
                    theme::ink()
                } else {
                    theme::muted()
                })
                .cursor_pointer()
                .when(!is_selected, |this| {
                    this.hover(|style| style.text_color(theme::ink_soft()))
                });
            if let Some(handler) = select {
                segment = segment.on_click(move |_event, window, cx| handler(&index, window, cx));
            }
            if let Some(handler) = secondary {
                segment = segment.on_mouse_down(MouseButton::Right, move |_event, window, cx| {
                    handler(&index, window, cx)
                });
            }
            track = track.child(segment.child(item.label.clone()));
        }
        track
    }
}

#[cfg(test)]
mod tests {
    use super::{MIN_SEG_W, segment_width, thumb_rect};

    #[test]
    fn thumb_rect_returns_none_for_empty_or_out_of_range() {
        assert_eq!(thumb_rect(&[], 0), None);
        assert_eq!(thumb_rect(&[50.0], 1), None);
    }

    #[test]
    fn thumb_rect_uses_prefix_offset_and_segment_width() {
        let widths = [60.0, 44.0, 78.5];
        assert_eq!(thumb_rect(&widths, 0), Some((0.0, 60.0)));
        assert_eq!(thumb_rect(&widths, 1), Some((60.0, 44.0)));
        assert_eq!(thumb_rect(&widths, 2), Some((104.0, 78.5)));
    }

    #[test]
    fn segment_width_clamps_to_minimum_and_rounds_up() {
        assert_eq!(segment_width(0.0), MIN_SEG_W);
        assert_eq!(segment_width(10.0), MIN_SEG_W);
        assert_eq!(segment_width(16.0), 44.0);
        assert_eq!(segment_width(17.2), 46.0);
    }
}
