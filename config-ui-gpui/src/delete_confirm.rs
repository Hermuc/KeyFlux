//! 模式删除确认对话框。
//!
//! 侧栏「键盘模式」「鼠标模式」分组内模式的右键删除不再立即生效，先弹此确认框；
//! 确认后由 reactor 走现有 `delete_mode`（只改内存，点「保存」才落盘，可 Ctrl+Z 撤销）。
//!
//! 壳体复用 `dialogs::modal_shell_trapped`（420 宽 / 圆角 16 / 16 DIP SEMIBOLD 标题 /
//! 头脚分隔线 / 卡片底 `theme::float_bg()`），确认按钮用 `widgets::danger_button`，与其它
//! 弹窗同一规范；卡片带 `AlertDialog` 角色与 Tab 焦点陷阱，打开时自动聚焦「取消」。

use config_ui_reactor::app::Message;
use config_ui_reactor::services::{i18n, keymap};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::SettingsWindow;
use crate::theme;
use crate::widgets;

/// 对话框交互状态：当前弹窗对应的 keymap id 与初始焦点是否已移入。
#[derive(Default)]
pub struct ModeDeleteUi {
    /// 当前对话框对应的 keymap id；变化时重新聚焦「取消」。
    pub id: Option<i32>,
    /// 是否已把焦点移入对话框。
    pub focused: bool,
}

impl SettingsWindow {
    /// 渲染模式删除确认框（由 `render_dialogs` 在 `shell.mode_delete` 为 `Some` 时调用）。
    pub fn dialog_mode_delete(
        &mut self,
        id: i32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.mode_delete_ui.id != Some(id) {
            self.mode_delete_ui = ModeDeleteUi {
                id: Some(id),
                focused: false,
            };
        }

        let name = self
            .shell
            .config
            .as_ref()
            .and_then(|config| config.keymaps.iter().find(|km| km.id == id))
            .map(keymap::display_name)
            .unwrap_or_default();

        // 焦点句柄：取消按钮用于打开时自动聚焦；容器句柄用于 Tab 陷阱。
        let cancel_focus = window
            .use_keyed_state(("mode-delete-cancel-focus", id as usize), cx, |_, cx| {
                cx.focus_handle()
            })
            .read(cx)
            .clone();
        let trap_focus = window
            .use_keyed_state(("mode-delete-trap-focus", id as usize), cx, |_, cx| {
                cx.focus_handle()
            })
            .read(cx)
            .clone();
        if !self.mode_delete_ui.focused {
            self.mode_delete_ui.focused = true;
            let handle = cancel_focus.clone();
            cx.on_next_frame(window, move |_, window, cx| handle.focus(window, cx));
        }

        let body = div()
            .text_size(px(13.0))
            .text_color(theme::ink_soft())
            .child(i18n::t_fmt("2642", &[&name]))
            .into_any_element();

        let cancel = widgets::secondary_button(("mode-delete-cancel", id as usize), i18n::t("611"))
            .track_focus(&cancel_focus)
            .on_click(cx.listener(|this, _, _, cx| this.request_mode_delete_cancel(cx)));
        let confirm =
            widgets::danger_button(cx, ("mode-delete-confirm", id as usize), i18n::t("967"))
                .on_click(cx.listener(|this, _, _, cx| this.start_mode_delete_confirm(cx)));
        let footer = div()
            .flex()
            .gap(px(8.0))
            .child(cancel)
            .child(confirm)
            .into_any_element();

        Self::modal_shell_trapped(
            i18n::t("2641"),
            420.0,
            body,
            footer,
            Some(("mode-delete-trap", id as usize, &trap_focus)),
        )
    }

    /// 取消（按钮 / Esc）：派发 `ModeDeleteCancelled`。
    pub fn request_mode_delete_cancel(&mut self, cx: &mut Context<Self>) {
        self.mode_delete_ui = ModeDeleteUi::default();
        self.dispatch(Message::ModeDeleteCancelled, cx);
    }

    /// 确认删除：派发 `ModeDeleteConfirmed`（reactor 侧只改内存，可撤销）。
    pub fn start_mode_delete_confirm(&mut self, cx: &mut Context<Self>) {
        self.mode_delete_ui = ModeDeleteUi::default();
        self.dispatch(Message::ModeDeleteConfirmed, cx);
    }
}
