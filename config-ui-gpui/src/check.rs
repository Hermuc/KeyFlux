//! 复选框（Check）：交互与可访问性复用 gpui-base 的 Checkbox 原语，视觉自定义。
//!
//! 方框 18px 逻辑（组件库 large 档实测约 14px 偏小），勾选图标 12px，圆角 4px；
//! 未选中沿用组件库配色（input 底 + muted 描边），选中用主题 primary 底 + 反色勾。

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::{Checkbox as BaseCheckbox, CheckboxState};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::theme;

/// 方框边长（逻辑 px）。
const BOX: f32 = 18.0;
/// 勾选图标边长（逻辑 px）。
const MARK: f32 = 12.0;

type Handler = Rc<dyn Fn(&bool, &mut Window, &mut App)>;

/// 受控复选框：宿主写回 `checked`，本控件只上报目标值。`label` 为空时只画方框。
#[derive(IntoElement)]
pub struct Check {
    id: ElementId,
    checked: bool,
    disabled: bool,
    label: SharedString,
    on_change: Option<Handler>,
}

impl Check {
    pub fn new(id: impl Into<ElementId>, checked: bool, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            checked,
            disabled: false,
            label: label.into(),
            on_change: None,
        }
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_change(mut self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Check {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let checked = self.checked;
        let disabled = self.disabled;
        let on_change = self.on_change.clone();

        let checked_bg = cx.theme().primary;
        let mark_color = cx.theme().primary_foreground;
        let unchecked_border = cx.theme().muted_foreground;
        let unchecked_bg = cx.theme().input_background();

        let indicator = div()
            .size(px(BOX))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .border_1()
            .when(checked, |this| {
                this.bg(checked_bg).border_color(checked_bg).child(
                    Icon::new(IconName::Check)
                        .with_size(px(MARK))
                        .text_color(mark_color),
                )
            })
            .when(!checked, |this| {
                this.bg(unchecked_bg).border_color(unchecked_border)
            });

        BaseCheckbox::new(self.id)
            .checked(checked)
            .disabled(disabled)
            .when_some(on_change, |this, handler| {
                this.on_change(move |state: CheckboxState, _: &ClickEvent, window, cx| {
                    handler(&(state == CheckboxState::Checked), window, cx)
                })
            })
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .when(disabled, |this| this.opacity(0.45))
            .child(indicator)
            .when(!self.label.is_empty(), |this| {
                this.child(
                    div()
                        .text_size(px(13.0))
                        .text_color(if disabled {
                            theme::muted()
                        } else {
                            theme::ink()
                        })
                        .child(self.label),
                )
            })
    }
}
