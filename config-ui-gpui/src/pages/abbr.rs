//! 缩写命令页：页头 + 缩写 chip 网格 + 命令框 + 动作编辑面板 + 右侧备注列。

use config_ui_reactor::app::Message;
use config_ui_reactor::services::{abbr, i18n, keymap};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::SettingsWindow;
use crate::pages::keymap::{board_frame, comments_column};
use crate::theme;
use crate::widgets;

impl SettingsWindow {
    #[allow(clippy::too_many_lines)]
    pub fn page_abbr(
        &mut self,
        id: i32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(config) = self.shell.config.as_ref() else {
            return widgets::page_root()
                .child(widgets::empty_state("配置未加载"))
                .into_any_element();
        };
        let Some(keymap) = config.keymaps.iter().find(|km| km.id == id) else {
            return widgets::page_root()
                .child(widgets::empty_state(format!("未找到 keymap id={id}")))
                .into_any_element();
        };

        let disabled = keymap::disabled_keys(config);
        let chips = abbr::build_chips(keymap, &disabled, self.shell.selected_hotkey.as_deref());
        let entries = abbr::build_comment_entries(keymap, config);
        let display_name = keymap::display_name(keymap);
        let parent_info = keymap::parent_info(keymap, config);

        let header = div()
            .w_full()
            .child(widgets::page_title(display_name, parent_info));

        // —— 缩写 chips 网格 ——
        let chips_board = if chips.is_empty() {
            board_frame().child(
                div()
                    .w_full()
                    .py(px(10.0))
                    .text_size(px(12.5))
                    .text_color(rgb(theme::STONE_GRAY))
                    .child("（暂无缩写条目：在下方命令框输入内容并回车即可新增）"),
            )
        } else {
            let mut wrap = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .w_full();
            for (index, chip) in chips.iter().enumerate() {
                let hotkey = chip.hotkey.clone();
                let mut chip_el = div()
                    .id(("abbr-chip", id as usize * 10000 + index))
                    .h(px(38.0))
                    .min_w(px(48.0))
                    .px(px(12.0))
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .rounded(px(8.0))
                    .border_1()
                    .border_b_2()
                    .text_size(px(14.0))
                    .font_weight(if chip.selected {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .child(chip.label.clone());
                if !chip.enabled {
                    chip_el = chip_el
                        .bg(rgb(0xdfe5ee))
                        .border_color(rgb(0xd2dae6))
                        .text_color(rgb(theme::STONE_GRAY));
                } else if chip.selected {
                    chip_el = chip_el
                        .bg(rgb(theme::ACCENT))
                        .border_color(rgb(theme::ACCENT))
                        .text_color(rgb(theme::WHITE))
                        .shadow_xs()
                        .cursor_pointer()
                        .hover(|style| {
                            style
                                .bg(rgb(theme::ACCENT_HOVER))
                                .border_color(rgb(theme::ACCENT_HOVER))
                        })
                        .active(|style| style.bg(rgb(0x3b6fc4)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.dispatch(Message::SelectKey(hotkey.clone()), cx);
                        }));
                } else {
                    chip_el = chip_el
                        .bg(rgb(theme::WHITE))
                        .border_color(rgb(0xd3dcea))
                        .text_color(rgb(theme::NEAR_BLACK))
                        .cursor_pointer()
                        .hover(|style| {
                            style
                                .bg(rgb(theme::ACCENT_SOFT))
                                .border_color(rgb(theme::ACCENT))
                                .text_color(rgb(theme::ACCENT))
                        })
                        .active(|style| style.bg(rgb(0xdbe7fb)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.dispatch(Message::SelectKey(hotkey.clone()), cx);
                        }));
                }
                wrap = wrap.child(chip_el);
            }
            board_frame().child(wrap)
        };

        // —— 命令框（单选输入；回车以带换行的 CmdText 触发执行） ——
        let cmd_value = self.shell.cmd_text.clone();
        let input_state = self.ui.input_ex(
            "abbr.cmd",
            cmd_value,
            "ab / del ab / rn cd",
            window,
            cx,
            Message::CmdText,
            Some(Box::new(|text: String| {
                Message::CmdText(format!("{text}\n"))
            })),
        );
        let command_card = widgets::card_padded()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .w_full()
                    .child(
                        Icon::new(IconName::SquareTerminal)
                            .small()
                            .text_color(rgb(theme::ACCENT)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(Input::new(&input_state).small().w_full()),
                    ),
            )
            .child(widgets::caption(i18n::t("406")));

        // —— 动作编辑面板 + 右侧备注列 ——
        let action_panel = self.action_editor_panel(window, cx);
        let main = div()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .w_full()
            .child(header)
            .child(chips_board)
            .child(command_card)
            .child(action_panel);

        widgets::page_root()
            .child(widgets::with_aside(main, Some(comments_column(&entries))))
            .into_any_element()
    }
}
