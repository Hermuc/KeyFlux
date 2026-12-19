//! 开关（Toggle）：交互与可访问性复用 gpui-base 的 Switch 原语，视觉由主题令牌控制。
//!
//! 默认圆形 16px；鼠标悬停时圆形放大到 20px，开启态同时叠加更强的荧光光晕。

use std::rc::Rc;

use gpui_kit::base::{
    LogicalStyledExt as _, Switch as BaseSwitch, SwitchThumb, SwitchTrack, spring,
};
use gpui_kit::component::{ActiveTheme as _, ThemeStyled as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::theme;

/// 轨道几何：Large 尺寸 44×24，边框与内边距各 1px ⇒ 内容区 40×20。
const TRACK_W: f32 = 44.0;
const TRACK_H: f32 = 24.0;
const TRACK_INNER_W: f32 = TRACK_W - 4.0;
/// 圆形（thumb）默认直径与悬停直径。
const THUMB_IDLE: f32 = 16.0;
const THUMB_HOVER: f32 = 20.0;

#[derive(Default)]
struct HoverState {
    hovered: bool,
}

type Handler = Rc<dyn Fn(&bool, &mut Window, &mut App)>;

/// 受控开关：宿主写回 `checked`，本控件只上报目标值。
#[derive(IntoElement)]
pub struct Toggle {
    id: ElementId,
    checked: bool,
    on_change: Option<Handler>,
}

impl Toggle {
    pub fn new(id: impl Into<ElementId>, checked: bool) -> Self {
        Self {
            id: id.into(),
            checked,
            on_change: None,
        }
    }

    /// 切换请求回调，参数为目标 checked 值。`on_click` 是它的别名。
    pub fn on_change(mut self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }

    pub fn on_click(self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_change(handler)
    }
}

impl RenderOnce for Toggle {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.id.clone();
        let checked = self.checked;
        let focus_handle = window
            .use_keyed_state(id.clone(), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let focus_visible = focus_handle.is_focused(window) && window.last_input_was_keyboard();

        let hover_state =
            window.use_keyed_state((id.clone(), "hover"), cx, |_, _| HoverState::default());
        let hovered = hover_state.read(cx).hovered;

        let policy = cx.theme().motion_tokens().spring_move;
        let thumb_size_target = if hovered {
            px(THUMB_HOVER)
        } else {
            px(THUMB_IDLE)
        };
        let thumb_x_target = if checked {
            px(TRACK_INNER_W) - thumb_size_target
        } else {
            px(0.0)
        };
        let thumb_size = spring(
            (id.clone(), "thumb-size"),
            thumb_size_target,
            policy,
            window,
            cx,
        );
        let thumb_x = spring((id.clone(), "thumb"), thumb_x_target, policy, window, cx);

        let unchecked_bg = theme::palette().switch_track;
        let checked_bg = theme::switch_on();
        let thumb_bg = theme::palette().switch_thumb;
        let border = theme::switch_border(checked, hovered);
        let shadow = theme::switch_shadow(checked, hovered);

        let on_change = self.on_change.clone();

        div()
            .rounded(px(TRACK_H))
            .border_1()
            .border_color(border)
            .shadow(shadow)
            .child(
                BaseSwitch::new(id.clone())
                    .checked(checked)
                    .on_hover(move |is_hovered, _window, cx| {
                        let next = *is_hovered;
                        hover_state.update(cx, |state, cx| {
                            if state.hovered != next {
                                state.hovered = next;
                                cx.notify();
                            }
                        });
                    })
                    .when_some(on_change, |this, handler| {
                        this.on_change(move |next, _, window, cx| handler(&next, window, cx))
                    })
                    .tab_stop(true)
                    .tab_index(0)
                    .track_focus(&focus_handle)
                    .child(
                        SwitchTrack::new((id.clone(), "track"))
                            .checked(checked)
                            .w(px(TRACK_W))
                            .h(px(TRACK_H))
                            .flex_shrink_0()
                            .rounded(px(TRACK_H))
                            .flex_row_dir(cx)
                            .items_center()
                            .border_1()
                            .border_color(cx.theme().transparent)
                            .p(px(1.0))
                            .when(!checked, |this| this.bg(unchecked_bg))
                            .styles(|styles| styles.checked(|style| style.bg(checked_bg)))
                            .when(focus_visible, |this| this.focus_ring_style(window, cx))
                            .child(
                                SwitchThumb::new(checked)
                                    .rounded(px(TRACK_H))
                                    .size(thumb_size)
                                    .inset_s(thumb_x, cx)
                                    .bg(thumb_bg),
                            ),
                    ),
            )
    }
}
