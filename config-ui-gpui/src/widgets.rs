//! GPUI 控件与视觉辅助：VXE 玻璃表面、Argus 设置行与共享页面壳。

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants};
use gpui_kit::*;

use crate::theme;
use crate::toggle::Toggle;

/// 分组/卡片表面：底色与可选描边统一由色板令牌决定（深色 `None` 不加边框）。
pub fn card() -> Div {
    let card = div().bg(theme::card_bg()).rounded(px(10.0));
    match theme::card_border_color() {
        Some(border) => card.border_1().border_color(border),
        None => card,
    }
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
    let mut root = div().flex().flex_col().gap(px(3.0)).child(
        div()
            .text_size(px(20.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme::ink())
            .child(title.into()),
    );
    if let Some(subtitle) = subtitle.filter(|s| !s.is_empty()) {
        root = root.child(
            div()
                .text_size(px(12.0))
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

/// 有填充按钮基座：统一 32px/圆角 8；描边由 `raised_border`（浅色细边/深色透明）控制，
/// 强调/危险按钮会各自覆盖描边色；ghost/icon 保持透明，不套描边。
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

/// 染色强调按钮：低饱和强调色表面 + 墨色文字/图标 + 强调色细描边（无外层光晕）。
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

/// 主操作按钮：实色强调蓝填充 + 白字（hover/active 走 `button_primary_*` 令牌）。
pub fn primary_button(
    _cx: &App,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
) -> Button {
    control_button(Button::new(id).label(label).primary())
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

type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// 危险悬停图标按钮：常态外观与同尺寸 ghost [`icon_button`] 一致；悬停只把图标转为危险红，
/// 不再叠荧光点阵或底板，保持设置列表安静。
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
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let variant = ButtonCustomVariant::new(cx)
            .foreground(theme::ink())
            .hover_foreground(theme::danger());

        let mut button = Button::new(self.id)
            .icon(self.icon)
            .custom(variant)
            .tooltip(self.tooltip)
            .active(|style| style.text_color(theme::danger()));
        if let Some(handler) = self.on_click {
            button = button.on_click(move |event, window, cx| handler(event, window, cx));
        }
        control_button(button)
    }
}

/// 统一开关入口：36×20 小轨道 + 16px 圆形滑块（悬停不放大），设置页/插件行共用。
pub fn toggle(id: impl Into<ElementId>, checked: bool) -> Toggle {
    Toggle::new(id, checked)
}

/// 统一复选框：18px 方框（组件库 large 档约 14px 偏小），标签 13px；见 [`crate::check::Check`]。
pub fn checkbox(
    id: impl Into<ElementId>,
    checked: bool,
    label: impl Into<SharedString>,
) -> crate::check::Check {
    crate::check::Check::new(id, checked, label)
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
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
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
        .min_h(px(48.0))
        .py(px(8.0))
        .child(left)
        .child(div().flex_shrink_0().child(control.into_any_element()))
}

const ASIDE_WIDTH: f32 = 300.0;
const ASIDE_GAP: f32 = 24.0;
/// 默认 10 列键帽（10×44+9×6=494）加 `board_frame` 左右内边距 28。
const ASIDE_MAIN_MAX_WIDTH: f32 = 522.0;

/// 页面通用两栏布局：主内容 + 可选侧栏。
pub fn with_aside(main: impl IntoElement, aside: Option<AnyElement>) -> Div {
    let mut row = div()
        .flex()
        .flex_row()
        .gap(px(ASIDE_GAP))
        .w_full()
        .items_start()
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .max_w(px(ASIDE_MAIN_MAX_WIDTH))
                .child(main.into_any_element()),
        );
    if let Some(aside) = aside {
        row = row.child(div().w(px(ASIDE_WIDTH)).flex_shrink_0().child(aside));
    }
    row
}
