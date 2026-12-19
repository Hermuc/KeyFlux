//! GPUI 控件与视觉辅助：VXE 玻璃表面、Argus 设置行与共享页面壳。

use gpui_kit::assets::IconName;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::switch::Switch;
use gpui_kit::*;

use crate::theme;

pub fn card() -> Div {
    div()
        .bg(theme::card_bg())
        .border_1()
        .border_color(theme::line())
        .rounded(px(12.0))
        .shadow(theme::inset_highlight())
}

pub fn card_padded() -> Div {
    card().p(px(16.0))
}

pub fn page_root() -> Stateful<Div> {
    div()
        .id("page-scroll")
        .size_full()
        .overflow_y_scroll()
        .px(px(28.0))
        .py(px(24.0))
}

pub fn page_title(title: impl Into<SharedString>, subtitle: Option<String>) -> Div {
    let mut root = div().flex().flex_col().gap(px(4.0)).child(
        div()
            .text_size(px(26.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme::ink())
            .child(title.into()),
    );
    if let Some(subtitle) = subtitle.filter(|s| !s.is_empty()) {
        root = root.child(
            div()
                .text_size(px(12.5))
                .text_color(theme::muted())
                .child(subtitle),
        );
    }
    root
}

pub fn heading(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(15.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::ink())
        .child(text.into())
}

pub fn caption(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.0))
        .text_color(theme::muted())
        .child(text.into())
}

pub fn body_text(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(13.0))
        .text_color(theme::ink_soft())
        .child(text.into())
}

pub fn divider() -> Div {
    div().h(px(1.0)).w_full().bg(theme::line_soft())
}

pub fn banner(text: impl Into<SharedString>, is_error: bool) -> Div {
    let (bg, fg, border) = if is_error {
        (theme::danger_soft(), theme::danger(), theme::danger_line())
    } else {
        (
            theme::success_soft(),
            theme::success(),
            theme::success_line(),
        )
    };
    div()
        .w_full()
        .px(px(12.0))
        .py(px(9.0))
        .rounded(px(10.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_size(px(12.5))
        .text_color(fg)
        .child(text.into())
}

pub fn hint_bar(text: impl Into<SharedString>) -> Div {
    div()
        .w_full()
        .px(px(12.0))
        .py(px(9.0))
        .rounded(px(10.0))
        .bg(theme::layer())
        .border_1()
        .border_color(theme::line_soft())
        .text_size(px(12.5))
        .text_color(theme::ink_soft())
        .child(text.into())
}

pub fn empty_state(text: impl Into<SharedString>) -> Div {
    div()
        .w_full()
        .py(px(28.0))
        .flex()
        .justify_center()
        .text_size(px(13.0))
        .text_color(theme::muted())
        .child(text.into())
}

pub fn pill(text: impl Into<SharedString>, active: bool) -> Div {
    let (bg, fg, border) = if active {
        (theme::accent_soft(), theme::accent(), theme::accent())
    } else {
        (theme::chip(), theme::chip_fg(), theme::line_soft())
    };
    div()
        .px(px(8.0))
        .py(px(2.5))
        .rounded_full()
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_size(px(11.5))
        .text_color(fg)
        .child(text.into())
}

/// 桌面控件尺寸：32px 高 / 13px 字 / 12px 横向内边距；圆角与输入框一致为 8px。
fn control_button(button: Button) -> Button {
    button.large().rounded(px(8.0))
}

/// 浮起玻璃底：发丝描边 + 顶部内高光/底部内暗边 + 短距离外投影。
/// 仅用于有填充的按钮；ghost/icon 保持透明，不套阴影。
fn raised_control_button(button: Button) -> Button {
    control_button(button)
        .border_1()
        .border_color(theme::raised_border())
        .shadow(theme::raised_shadow())
}

/// 自定义变体显式接管 hover/active 背景与前景，避免 gpui-kit 默认状态色覆盖浮起玻璃。
fn glass_variant(cx: &App, border: Hsla, hover_bg: Hsla, pressed_bg: Hsla) -> ButtonCustomVariant {
    ButtonCustomVariant::new(cx)
        .color(border)
        .foreground(theme::ink())
        .hover(hover_bg)
        .active(pressed_bg)
}

/// 染色强调按钮：低饱和强调色浮起玻璃底 + 墨色文字/图标 + 强调外光晕。
pub fn soft_primary(cx: &App, button: Button) -> Button {
    raised_control_button(button.custom(glass_variant(
        cx,
        theme::accent_line(),
        theme::raised_accent_hover_bg(),
        theme::accent_pressed_bg(),
    )))
    .bg(theme::raised_accent_bg())
    .border_color(theme::accent_line())
    .shadow(theme::accent_shadow())
    .active(|style| {
        style
            .bg(theme::accent_pressed_bg())
            .text_color(theme::ink())
            .border_color(theme::accent_line())
            .shadow(theme::pressed_shadow())
    })
}

pub fn primary_button(
    cx: &App,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
) -> Button {
    soft_primary(cx, Button::new(id).label(label))
}

pub fn secondary_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    raised_control_button(
        Button::new(id)
            .label(label)
            .secondary()
            .bg(theme::raised_bg()),
    )
    .active(|style| {
        style
            .bg(theme::raised_active())
            .border_color(theme::raised_border())
            .shadow(theme::pressed_shadow())
    })
}

pub fn ghost_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    control_button(Button::new(id).label(label).ghost())
}

pub fn danger_button(cx: &App, id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    raised_control_button(Button::new(id).label(label).custom(glass_variant(
        cx,
        theme::danger_line(),
        theme::danger_hover_bg(),
        theme::danger_pressed_bg(),
    )))
    .bg(theme::danger_soft())
    .border_color(theme::danger_line())
    .shadow(theme::danger_shadow())
    .active(|style| {
        style
            .bg(theme::danger_pressed_bg())
            .text_color(theme::ink())
            .border_color(theme::danger_line())
            .shadow(theme::pressed_shadow())
    })
}

pub fn icon_button(
    id: impl Into<ElementId>,
    icon: IconName,
    tooltip: impl Into<SharedString>,
) -> Button {
    control_button(Button::new(id).icon(icon).ghost().tooltip(tooltip))
}

pub fn toggle(id: impl Into<ElementId>, checked: bool) -> Switch {
    // Large 轨道 44×24，与 32px 按钮形成同一视觉重量；外层描边+阴影构成玻璃胶囊。
    let border = if checked {
        theme::accent().opacity(0.55)
    } else {
        theme::line_strong()
    };
    Switch::new(id)
        .checked(checked)
        .color(theme::switch_on())
        .large()
        .rounded_full()
        .border_1()
        .border_color(border)
        .shadow(theme::switch_shadow(checked))
}

pub fn checkbox(
    id: impl Into<ElementId>,
    checked: bool,
    label: impl Into<gpui_kit::component::text::Text>,
) -> Checkbox {
    Checkbox::new(id).checked(checked).label(label).small()
}

/// 表单行：左侧标签/说明，右侧控件（Argus 行解剖 + VXE 间距）。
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
                .text_size(px(14.0))
                .text_color(theme::ink())
                .child(label.into()),
        );
    if let Some(hint) = hint.filter(|s| !s.is_empty()) {
        left = left.child(
            div()
                .text_size(px(12.0))
                .text_color(theme::muted())
                .child(hint),
        );
    }
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(16.0))
        .w_full()
        .min_h(px(52.0))
        .py(px(10.0))
        .child(left)
        .child(div().flex_shrink_0().child(control.into_any_element()))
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
