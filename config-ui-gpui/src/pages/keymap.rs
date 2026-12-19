//! 键位矩阵页：页头 + 键盘网格 + 动作编辑面板 + 右侧备注列。

use config_ui_reactor::app::{Message, OptEdit};
use config_ui_reactor::services::{i18n, keymap};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::SettingsWindow;
use crate::theme;
use crate::widgets;

const KEYCAP_HEIGHT: f32 = 44.0;
const KEYCAP_GAP: f32 = 6.0;

struct KeycapPalette {
    bg: u32,
    border: u32,
    fg: u32,
    hover_bg: u32,
    hover_border: u32,
    hover_fg: u32,
    active_bg: u32,
    active_fg: u32,
}

fn keycap_palette(state: keymap::CellState) -> KeycapPalette {
    match state {
        keymap::CellState::Selected => KeycapPalette {
            bg: theme::WHITE,
            border: theme::ACCENT,
            fg: theme::ACCENT,
            hover_bg: theme::ACCENT,
            hover_border: theme::ACCENT,
            hover_fg: theme::WHITE,
            active_bg: theme::ACCENT_HOVER,
            active_fg: theme::WHITE,
        },
        keymap::CellState::Disabled => KeycapPalette {
            bg: 0xdfe5ee,
            border: 0xd2dae6,
            fg: theme::STONE_GRAY,
            hover_bg: 0xdfe5ee,
            hover_border: 0xd2dae6,
            hover_fg: theme::STONE_GRAY,
            active_bg: 0xdfe5ee,
            active_fg: theme::STONE_GRAY,
        },
        keymap::CellState::Bound => KeycapPalette {
            bg: theme::MUTED_GREEN_SOFT,
            border: 0xa9c6b7,
            fg: theme::NEAR_BLACK,
            hover_bg: 0xd3e4da,
            hover_border: theme::MUTED_GREEN,
            hover_fg: theme::NEAR_BLACK,
            active_bg: 0xc5dace,
            active_fg: theme::NEAR_BLACK,
        },
        keymap::CellState::Empty => KeycapPalette {
            bg: theme::WHITE,
            border: 0xd3dcea,
            fg: theme::NEAR_BLACK,
            hover_bg: theme::ACCENT_SOFT,
            hover_border: theme::ACCENT,
            hover_fg: theme::ACCENT,
            active_bg: 0xdbe7fb,
            active_fg: theme::ACCENT,
        },
    }
}

/// 键盘板/缩写板共用的浅冷色底板。
pub(crate) fn board_frame() -> Div {
    div()
        .w_full()
        .min_w(px(0.0))
        .p(px(12.0))
        .rounded(px(14.0))
        .bg(rgb(theme::SAND))
        .border_1()
        .border_color(rgb(theme::BORDER))
}

/// 键位页与缩写页共用的右侧备注汇总列。
pub(crate) fn comments_column(entries: &[keymap::CommentEntry]) -> AnyElement {
    let mut header = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .child(
            Icon::new(IconName::FileText)
                .small()
                .text_color(rgb(theme::ACCENT)),
        )
        .child(widgets::heading(i18n::t("305")));
    if !entries.is_empty() {
        header = header.child(widgets::pill(entries.len().to_string(), false));
    }
    let mut card = widgets::card_padded()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(header);
    if entries.is_empty() {
        card = card.child(
            div()
                .w_full()
                .py(px(10.0))
                .text_size(px(12.5))
                .text_color(rgb(theme::STONE_GRAY))
                .child("（暂无备注）"),
        );
    } else {
        for entry in entries {
            let comment = entry.comment.replace("\r\n", "\n");
            card = card.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .w_full()
                    .min_w(px(0.0))
                    .child(
                        div().flex().flex_row().items_center().gap(px(6.0)).child(
                            div()
                                .px(px(6.0))
                                .py(px(2.0))
                                .rounded(px(5.0))
                                .bg(rgb(theme::ACCENT_SOFT))
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(theme::ACCENT))
                                .child(entry.key_text.clone()),
                        ),
                    )
                    .child(
                        div()
                            .w_full()
                            .text_size(px(12.5))
                            .text_color(rgb(theme::CHARCOAL))
                            .child(comment),
                    ),
            );
        }
    }
    card.into_any_element()
}

impl SettingsWindow {
    #[allow(clippy::too_many_lines)]
    pub fn page_keymap(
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

        let rows = keymap::build_rows(&config.options.keyboard_layout, &keymap.hotkey);
        let disabled = keymap::disabled_keys(config);
        let is_abbr = keymap::is_abbr(keymap);
        let selected_hotkey = self.shell.selected_hotkey.clone();
        let window_group_id = self.shell.window_group_id;
        let states: Vec<Vec<keymap::CellState>> = rows
            .iter()
            .map(|row| {
                row.cells
                    .iter()
                    .map(|cell| {
                        let selected = selected_hotkey.as_deref() == Some(cell.hotkey.as_str());
                        let is_disabled = keymap::is_disabled(&disabled, keymap.id, &cell.hotkey);
                        let bound = keymap::is_bound(keymap, &cell.hotkey, window_group_id);
                        keymap::cell_state(selected, is_disabled, bound, is_abbr)
                    })
                    .collect()
            })
            .collect();
        let entries = keymap::build_comment_entries(keymap, config);
        let display_name = keymap::display_name(keymap);
        let parent_info = keymap::parent_info(keymap, config);
        let hotkey_text = keymap.hotkey.clone();
        let enable = keymap.enable;

        // —— 页头 ——
        let capturing = self.shell.scheme_capturing == Some(id);
        let cap_label = if capturing {
            "请按键…".to_string()
        } else if hotkey_text.is_empty() {
            "点击设置".to_string()
        } else {
            hotkey_text
        };
        let cap_button = widgets::secondary_button(("keymap-cap", id as usize), cap_label)
            .icon(IconName::Keyboard)
            .when(capturing, |button| button.primary())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.dispatch(Message::SchemeHotkeyCaptureStart(id), cx);
            }));
        let enable_toggle = widgets::toggle(("keymap-enable", id as usize), enable).on_change(
            cx.listener(move |this, checked: &bool, _, cx| {
                this.dispatch(Message::Opt(OptEdit::SchemeEnableById(id, *checked)), cx);
            }),
        );
        let delete_button = if enable {
            widgets::ghost_button(("keymap-delete", id as usize), i18n::t("1121"))
                .icon(IconName::Trash)
                .disabled(true)
                .tooltip(i18n::t("950"))
        } else {
            widgets::danger_button(("keymap-delete", id as usize), i18n::t("1121"))
                .icon(IconName::Trash)
                .tooltip(i18n::t("1121"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.dispatch(Message::Opt(OptEdit::SchemeDeleteById(id)), cx);
                }))
        };
        let header = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .w_full()
            .child(
                div()
                    .flex_1()
                    .min_w(px(160.0))
                    .child(widgets::page_title(display_name, parent_info)),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.0))
                    .child(cap_button)
                    .child(enable_toggle)
                    .child(widgets::onoff(enable))
                    .child(delete_button),
            );

        // —— 键盘网格 ——
        let small = keymap::small_font(&rows);
        let single_font = keymap::key_font_size(small) as f32;
        let multi_font: f32 = if small { 12.0 } else { 13.0 };
        let mut grid_rows = div().flex().flex_col().items_start().gap(px(KEYCAP_GAP));
        for (row_index, row) in rows.iter().enumerate() {
            let mut row_el = div().flex().flex_row().items_center().gap(px(KEYCAP_GAP));
            for (cell_index, cell) in row.cells.iter().enumerate() {
                let state = states
                    .get(row_index)
                    .and_then(|states| states.get(cell_index))
                    .copied()
                    .unwrap_or(keymap::CellState::Empty);
                let palette = keycap_palette(state);
                let single_char = cell.label.chars().count() == 1;
                let enabled = state != keymap::CellState::Disabled;
                let hotkey = cell.hotkey.clone();
                let mut keycap = div()
                    .id((
                        "keymap-key",
                        id as usize * 10000 + row_index * 100 + cell_index,
                    ))
                    .h(px(KEYCAP_HEIGHT))
                    .when(single_char, |this| this.w(px(KEYCAP_HEIGHT)))
                    .when(!single_char, |this| this.min_w(px(58.0)).px(px(10.0)))
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .rounded(px(9.0))
                    .border_1()
                    .border_b_2()
                    .border_color(rgb(palette.border))
                    .bg(rgb(palette.bg))
                    .text_size(px(if single_char { single_font } else { multi_font }))
                    .font_weight(if state == keymap::CellState::Selected {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(rgb(palette.fg))
                    .child(cell.label.clone());
                if enabled {
                    keycap = keycap
                        .cursor_pointer()
                        .hover(move |style| {
                            style
                                .bg(rgb(palette.hover_bg))
                                .border_color(rgb(palette.hover_border))
                                .text_color(rgb(palette.hover_fg))
                        })
                        .active(move |style| {
                            style
                                .bg(rgb(palette.active_bg))
                                .text_color(rgb(palette.active_fg))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.dispatch(Message::SelectKey(hotkey.clone()), cx);
                        }));
                }
                if state == keymap::CellState::Selected {
                    keycap = keycap.shadow_xs();
                }
                row_el = row_el.child(keycap);
            }
            grid_rows = grid_rows.child(row_el);
        }
        let board = board_frame().child(if rows.is_empty() {
            div()
                .w_full()
                .py(px(10.0))
                .text_size(px(12.5))
                .text_color(rgb(theme::STONE_GRAY))
                .child("（当前布局没有可显示的按键）")
                .into_any_element()
        } else {
            div()
                .id(("keymap-grid", id as usize))
                .w_full()
                .min_w(px(0.0))
                .overflow_x_scroll()
                .child(grid_rows)
                .into_any_element()
        });

        // —— 动作编辑面板 + 右侧备注列 ——
        let action_panel = self.action_editor_panel(window, cx);
        let main = div()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .w_full()
            .child(header)
            .child(board)
            .child(action_panel);

        widgets::page_root()
            .child(widgets::with_aside(main, Some(comments_column(&entries))))
            .into_any_element()
    }
}
