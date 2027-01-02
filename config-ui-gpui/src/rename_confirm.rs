//! 模式名称重复提示对话框。
//!
//! 页头重命名回车时目标名与其它模式重名：不再临时保存，先弹此提示框；
//! 壳体复用 `dialogs::modal_shell_trapped`（420 宽 / 圆角 16 / 16 DIP SEMIBOLD 标题 /
//! 头脚分隔线），关闭后由 reactor 清冲突并把焦点送回 `rename` 输入框（草稿保留）。

use config_ui_reactor::app::Message;
use config_ui_reactor::services::i18n;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::SettingsWindow;
use crate::theme;
use crate::widgets;

/// 对话框交互状态：当前冲突名与初始焦点是否已移入。
#[derive(Default)]
pub struct RenameConfirmUi {
    /// 当前弹窗对应的冲突目标名；变化时重新聚焦「确定」。
    pub conflict: Option<String>,
    /// 是否已把焦点移入对话框。
    pub focused: bool,
}

impl SettingsWindow {
    /// 渲染重名提示框（由 `render_dialogs` 在 `shell.rename_conflict` 为 `Some` 时调用）。
    pub fn dialog_rename_confirm(
        &mut self,
        conflict: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.rename_confirm_ui.conflict.as_deref() != Some(conflict.as_str()) {
            self.rename_confirm_ui = RenameConfirmUi {
                conflict: Some(conflict.clone()),
                focused: false,
            };
        }

        // 焦点句柄：确定按钮用于打开时自动聚焦；容器句柄用于 Tab 陷阱。
        let ok_focus = window
            .use_keyed_state(("rename-confirm-ok-focus", 0usize), cx, |_, cx| {
                cx.focus_handle()
            })
            .read(cx)
            .clone();
        let trap_focus = window
            .use_keyed_state(("rename-confirm-trap-focus", 0usize), cx, |_, cx| {
                cx.focus_handle()
            })
            .read(cx)
            .clone();
        if !self.rename_confirm_ui.focused {
            self.rename_confirm_ui.focused = true;
            let handle = ok_focus.clone();
            cx.on_next_frame(window, move |_, window, cx| handle.focus(window, cx));
        }

        let body = div()
            .text_size(px(13.0))
            .text_color(theme::ink_soft())
            .child(i18n::t_fmt("2653", &[&conflict]))
            .into_any_element();

        let ok = widgets::secondary_button(("rename-confirm-ok", 0usize), i18n::t("2628"))
            .track_focus(&ok_focus)
            .on_click(cx.listener(|this, _, _, cx| this.request_rename_duplicate_dismiss(cx)));
        let footer = div().flex().gap(px(8.0)).child(ok).into_any_element();

        Self::modal_shell_trapped(
            i18n::t("2652"),
            420.0,
            body,
            footer,
            Some(("rename-confirm-trap", 0usize, &trap_focus)),
        )
    }

    /// 关闭重名弹窗（按钮 / Esc）：清 UI 焦点态并派发 `RenameDuplicateDismiss`。
    pub fn request_rename_duplicate_dismiss(&mut self, cx: &mut Context<Self>) {
        self.rename_confirm_ui = RenameConfirmUi::default();
        self.dispatch(Message::RenameDuplicateDismiss, cx);
    }
}
