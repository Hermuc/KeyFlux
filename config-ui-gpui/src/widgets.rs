//! GPUI 控件与视觉辅助：VXE 玻璃表面、Argus 设置行与共享页面壳。

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::*;

use crate::theme;
use crate::toggle::Toggle;

pub fn card() -> Div {
    div()
        .bg(theme::card_bg())
        .border_1()
        .border_color(theme::line())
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
        (
            theme::accent_soft(),
            theme::accent_text(),
            theme::accent_line(),
        )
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

/// 浮起玻璃底：发丝描边（`raised_border`）。
/// 仅用于有填充的按钮；ghost/icon 保持透明，不套描边。
fn raised_control_button(button: Button) -> Button {
    control_button(button)
        .border_1()
        .border_color(theme::raised_border())
}

/// 自定义变体显式接管 hover/active 背景与前景，避免 gpui-kit 默认状态色覆盖浮起玻璃。
fn glass_variant(
    cx: &App,
    border: Hsla,
    hover_bg: Hsla,
    pressed_bg: Hsla,
    fg: Hsla,
) -> ButtonCustomVariant {
    ButtonCustomVariant::new(cx)
        .color(border)
        .foreground(fg)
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
        theme::ink(),
    )))
    .bg(theme::raised_accent_bg())
    .border_color(theme::accent_line())
    .active(|style| {
        style
            .bg(theme::accent_pressed_bg())
            .text_color(theme::ink())
            .border_color(theme::accent_line())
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
        theme::danger(),
    )))
    .bg(theme::danger_soft())
    .border_color(theme::danger_line())
    .active(|style| {
        style
            .bg(theme::danger_pressed_bg())
            .text_color(theme::danger())
            .border_color(theme::danger_line())
    })
}

pub fn icon_button(
    id: impl Into<ElementId>,
    icon: IconName,
    tooltip: impl Into<SharedString>,
) -> Button {
    control_button(Button::new(id).icon(icon).ghost().tooltip(tooltip))
}

#[derive(Default)]
struct DangerHoverState {
    hovered: bool,
}

type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// X 图标（lucide `x`：6→18 of 24）在 26 DIP 按钮（icon 盒 19.5 DIP 居中）里的笔画中心点：
/// 两条对角线各 4 等分取 5 点（中心共用），供悬停荧光点阵沿字形分布。
const X_GLOW_POINTS: [(f32, f32); 9] = [
    (8.125, 8.125),
    (10.5625, 10.5625),
    (13.0, 13.0),
    (15.4375, 15.4375),
    (17.875, 17.875),
    (8.125, 17.875),
    (10.5625, 15.4375),
    (15.4375, 10.5625),
    (17.875, 8.125),
];

/// 危险悬停图标按钮：常态外观与同尺寸 ghost [`icon_button`] 一致（同图标 / `ink` 前景 /
/// 透明底 / 圆角）；悬停时不铺 ghost 的淡 accent 底，只有 X 图标转危险红（按下保持红），
/// 并沿 X 笔画发出与开启态 [`Toggle`] 悬停同量级的荧光（[`theme::danger_x_glow_dot`]，
/// 仅深色；浅色无荧光），不铺底板也不出方块阴影。
#[derive(IntoElement)]
pub struct DangerIconButton {
    id: ElementId,
    icon: IconName,
    tooltip: SharedString,
    on_click: Option<ClickHandler>,
}

impl DangerIconButton {
    /// `id` 同时用作元素 id 与按 id 隔离的 hover 状态键，同页内需唯一。
    pub fn new(id: impl Into<ElementId>, icon: IconName, tooltip: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            icon,
            tooltip: tooltip.into(),
            on_click: None,
        }
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for DangerIconButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.id;
        let hover_state = window.use_keyed_state((id.clone(), "danger-hover"), cx, |_, _| {
            DangerHoverState::default()
        });
        let hovered = hover_state.read(cx).hovered;

        let variant = ButtonCustomVariant::new(cx)
            .foreground(theme::ink())
            .hover_foreground(theme::danger());

        let mut button = Button::new(id.clone())
            .icon(self.icon)
            .custom(variant)
            .tooltip(self.tooltip)
            .active(|style| style.text_color(theme::danger()));
        if let Some(handler) = self.on_click {
            button = button.on_click(move |event, window, cx| handler(event, window, cx));
        }

        // 荧光只跟 X 字形走：在按钮底下铺 9 个沿 X 两臂笔画分布的 3px 圆点，各挂模糊红色
        // BoxShadow 叠出贴字形的辉光；不铺悬停底色、也不在容器上挂方块阴影。
        let mut wrap = div().id((id, "danger-hover-wrap")).relative().on_hover(
            move |is_hovered, _window, cx| {
                let next = *is_hovered;
                hover_state.update(cx, |state, cx| {
                    if state.hovered != next {
                        state.hovered = next;
                        cx.notify();
                    }
                });
            },
        );
        if hovered {
            for (x, y) in X_GLOW_POINTS {
                wrap = wrap.child(
                    div()
                        .absolute()
                        .left(px(x - 1.5))
                        .top(px(y - 1.5))
                        .size(px(3.0))
                        .rounded_full()
                        .shadow(theme::danger_x_glow_dot()),
                );
            }
        }
        wrap.child(control_button(button))
    }
}

/// 统一开关入口：默认圆形 16px；悬停放大到 20px 且开启态荧光增强。
pub fn toggle(id: impl Into<ElementId>, checked: bool) -> Toggle {
    Toggle::new(id, checked)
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
