//! GPUI 控件与视觉辅助：卡片、标题、横幅、按钮与页面滚动容器。

use gpui_kit::assets::IconName;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::switch::Switch;
use gpui_kit::*;

use crate::theme;

pub fn card() -> Div {
    div()
        .bg(rgb(theme::CARD))
        .border_1()
        .border_color(rgb(theme::BORDER))
        .rounded(px(12.0))
}

pub fn card_padded() -> Div {
    card().p(px(16.0))
}

pub fn page_root() -> Stateful<Div> {
    div()
        .id("page-scroll")
        .size_full()
        .overflow_y_scroll()
        .p(px(24.0))
}

pub fn page_title(title: impl Into<SharedString>, subtitle: Option<String>) -> Div {
    let mut root = div().flex().flex_col().gap(px(4.0)).child(
        div()
            .text_size(px(20.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(theme::NEAR_BLACK))
            .child(title.into()),
    );
    if let Some(subtitle) = subtitle.filter(|s| !s.is_empty()) {
        root = root.child(
            div()
                .text_size(px(12.5))
                .text_color(rgb(theme::STONE_GRAY))
                .child(subtitle),
        );
    }
    root
}

pub fn heading(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(14.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(theme::NEAR_BLACK))
        .child(text.into())
}

pub fn caption(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.0))
        .text_color(rgb(theme::STONE_GRAY))
        .child(text.into())
}

pub fn body_text(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(13.0))
        .text_color(rgb(theme::CHARCOAL))
        .child(text.into())
}

pub fn divider() -> Div {
    div().h(px(1.0)).w_full().bg(rgb(theme::BORDER_SOFT))
}

pub fn banner(text: impl Into<SharedString>, is_error: bool) -> Div {
    let (bg, fg, border) = if is_error {
        (theme::ERROR_SOFT, theme::ERROR_CRIMSON, 0xf2c7c7)
    } else {
        (0xeaf3ec, theme::MUTED_GREEN, 0xcfe0d0)
    };
    div()
        .w_full()
        .px(px(12.0))
        .py(px(8.0))
        .rounded(px(8.0))
        .bg(rgb(bg))
        .border_1()
        .border_color(rgb(border))
        .text_size(px(12.5))
        .text_color(rgb(fg))
        .child(text.into())
}

pub fn hint_bar(text: impl Into<SharedString>) -> Div {
    div()
        .w_full()
        .px(px(12.0))
        .py(px(8.0))
        .rounded(px(8.0))
        .bg(rgb(theme::SAND))
        .text_size(px(12.5))
        .text_color(rgb(theme::CHARCOAL))
        .child(text.into())
}

pub fn empty_state(text: impl Into<SharedString>) -> Div {
    div()
        .w_full()
        .py(px(28.0))
        .flex()
        .justify_center()
        .text_size(px(13.0))
        .text_color(rgb(theme::STONE_GRAY))
        .child(text.into())
}

pub fn pill(text: impl Into<SharedString>, active: bool) -> Div {
    let (bg, fg) = if active {
        (theme::ACCENT_SOFT, theme::ACCENT)
    } else {
        (theme::CHIP_SOFT, theme::STONE_GRAY)
    };
    div()
        .px(px(8.0))
        .py(px(2.0))
        .rounded_full()
        .bg(rgb(bg))
        .text_size(px(11.0))
        .text_color(rgb(fg))
        .child(text.into())
}

pub fn primary_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id).label(label).primary().small()
}

pub fn secondary_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id).label(label).secondary().small()
}

pub fn ghost_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id).label(label).ghost().small()
}

pub fn danger_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id).label(label).danger().small()
}

pub fn icon_button(
    id: impl Into<ElementId>,
    icon: IconName,
    tooltip: impl Into<SharedString>,
) -> Button {
    Button::new(id).icon(icon).ghost().small().tooltip(tooltip)
}

pub fn toggle(id: impl Into<ElementId>, checked: bool) -> Switch {
    Switch::new(id).checked(checked).small()
}

pub fn checkbox(
    id: impl Into<ElementId>,
    checked: bool,
    label: impl Into<gpui_kit::component::text::Text>,
) -> Checkbox {
    Checkbox::new(id).checked(checked).label(label).small()
}

/// 表单行：左侧标签/说明，右侧控件。
pub fn setting_row(
    label: impl Into<SharedString>,
    hint: Option<String>,
    control: impl IntoElement,
) -> Div {
    let mut left = div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .flex_1()
        .min_w(px(0.0))
        .child(
            div()
                .text_size(px(13.0))
                .text_color(rgb(theme::NEAR_BLACK))
                .child(label.into()),
        );
    if let Some(hint) = hint.filter(|s| !s.is_empty()) {
        left = left.child(
            div()
                .text_size(px(11.5))
                .text_color(rgb(theme::STONE_GRAY))
                .child(hint),
        );
    }
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(16.0))
        .w_full()
        .py(px(8.0))
        .child(left)
        .child(div().flex_shrink_0().child(control.into_any_element()))
}

pub fn onoff(checked: bool) -> Div {
    let (text, color) = if checked {
        ("ON", theme::ACCENT)
    } else {
        ("OFF", theme::STONE_GRAY)
    };
    div()
        .text_size(px(11.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(color))
        .child(text)
}

/// 页面通用两栏布局：主内容 + 可选侧栏。
pub fn with_aside(main: impl IntoElement, aside: Option<AnyElement>) -> Div {
    let mut row = div()
        .flex()
        .flex_row()
        .gap(px(16.0))
        .w_full()
        .items_start()
        .child(div().flex_1().min_w(px(0.0)).child(main.into_any_element()));
    if let Some(aside) = aside {
        row = row.child(div().w(px(300.0)).flex_shrink_0().child(aside));
    }
    row
}
