//! 键位矩阵页：页头 + 键盘网格 + 动作编辑面板 + 右侧备注列。

use config_ui_reactor::app::{MODE_NAME_SUFFIX, Message, OptEdit, mode_rename_split};
use config_ui_reactor::services::{i18n, keymap};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::{SettingsWindow, rename_input_width};
use crate::theme;
use crate::widgets;

const KEYCAP_HEIGHT: f32 = 44.0;
const KEYCAP_GAP: f32 = 6.0;

struct KeycapPalette {
    bg: Hsla,
    border: Hsla,
    fg: Hsla,
    hover_bg: Hsla,
    hover_border: Hsla,
    hover_fg: Hsla,
    active_bg: Hsla,
    active_fg: Hsla,
}

fn keycap_palette(state: keymap::CellState) -> KeycapPalette {
    let p = theme::palette();
    match state {
        keymap::CellState::Selected => KeycapPalette {
            bg: p.keycap_selected_bg,
            border: p.keycap_selected_border,
            fg: p.keycap_selected_fg,
            hover_bg: p.keycap_selected_hover_bg,
            hover_border: p.keycap_selected_border,
            hover_fg: p.keycap_selected_fg,
            active_bg: p.keycap_selected_active_bg,
            active_fg: p.keycap_selected_fg,
        },
        keymap::CellState::Disabled => KeycapPalette {
            bg: p.keycap_disabled_bg,
            border: p.keycap_disabled_border,
            fg: p.faint,
            hover_bg: p.keycap_disabled_bg,
            hover_border: p.keycap_disabled_border,
            hover_fg: p.faint,
            active_bg: p.keycap_disabled_bg,
            active_fg: p.faint,
        },
        keymap::CellState::Bound => KeycapPalette {
            bg: p.keycap_bound_bg,
            border: p.keycap_bound_border,
            fg: p.keycap_bound_fg,
            hover_bg: p.keycap_bound_hover,
            hover_border: p.keycap_bound_ring,
            hover_fg: p.keycap_bound_fg,
            active_bg: p.keycap_bound_active,
            active_fg: p.keycap_bound_fg,
        },
        keymap::CellState::Empty => KeycapPalette {
            bg: p.keycap_empty_bg,
            border: p.keycap_empty_border,
            fg: p.ink,
            hover_bg: p.accent_soft,
            hover_border: p.accent,
            hover_fg: p.accent_text,
            active_bg: p.accent_soft,
            active_fg: p.accent_text,
        },
    }
}

/// 键盘板/缩写板共用的玻璃底板。
pub(crate) fn board_frame() -> Div {
    div()
        .w_full()
        .min_w(px(0.0))
        .p(px(14.0))
        .rounded(px(14.0))
        .bg(theme::card_bg())
        .border_1()
        .border_color(theme::line())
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
                .text_color(theme::accent()),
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
                .text_color(theme::muted())
                .child("（暂无备注）"),
        );
    } else {
        for entry in entries {
            // 多动作备注按 `\n` 合并：先折成单行分隔符，再由 `.truncate()` 做省略号截断。
            let comment = entry.comment.replace("\r\n", "\n").replace('\n', " · ");
            // 单字符统一 20×20 圆形徽标；多字符按内容伸展但保持同高与最小宽。
            let single_char = entry.key_text.chars().count() == 1;
            card = card.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .w_full()
                    .min_w(px(0.0))
                    .child(
                        div()
                            .flex_shrink_0()
                            .h(px(20.0))
                            .when(single_char, |this| this.w(px(20.0)))
                            .when(!single_char, |this| this.min_w(px(20.0)).px(px(6.0)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(theme::accent_soft())
                            .border_1()
                            .border_color(theme::line_soft())
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::accent_text())
                            .child(entry.key_text.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(px(12.5))
                            .text_color(theme::ink_soft())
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
            .when(capturing, |button| widgets::soft_primary(cx, button))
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
            widgets::danger_button(cx, ("keymap-delete", id as usize), i18n::t("1121"))
                .icon(IconName::Trash)
                .tooltip(i18n::t("1121"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.dispatch(Message::Opt(OptEdit::SchemeDeleteById(id)), cx);
                }))
        };
        let title = self.mode_title(id, display_name, parent_info, window, cx);
        let header = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .w_full()
            .child(div().flex_1().min_w(px(160.0)).child(title))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.0))
                    .child(cap_button)
                    .child(enable_toggle)
                    .child(delete_button),
            );

        // —— 键盘网格 ——
        let small = keymap::small_font(&rows);
        let single_font = keymap::key_font_size(small) as f32;
        let multi_font: f32 = if small { 12.0 } else { 13.0 };
        // 每行按键自适应换行：一行放不下时（当前宽度较窄或鼠标键这类长标签行）
        // 后续键帽流到下一行左对齐，而不是被横向滚动裁掉。
        let mut grid_rows = div()
            .flex()
            .flex_col()
            .items_start()
            .w_full()
            .gap(px(KEYCAP_GAP));
        for (row_index, row) in rows.iter().enumerate() {
            let mut row_el = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .w_full()
                .gap(px(KEYCAP_GAP));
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
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.bg)
                    .text_size(px(if single_char { single_font } else { multi_font }))
                    .font_weight(if state == keymap::CellState::Selected {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(palette.fg)
                    .child(cell.label.clone());
                if enabled {
                    keycap = keycap
                        .cursor_pointer()
                        .hover(move |style| {
                            style
                                .bg(palette.hover_bg)
                                .border_color(palette.hover_border)
                                .text_color(palette.hover_fg)
                        })
                        .active(move |style| {
                            style.bg(palette.active_bg).text_color(palette.active_fg)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.dispatch(Message::SelectKey(hotkey.clone()), cx);
                        }));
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
                .text_color(theme::muted())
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

impl SettingsWindow {
    /// 页头标题：普通态 = 可点前缀 + 不可点固定后缀；编辑态 = 输入框 + 固定后缀「 模式」。
    ///
    /// 普通态后缀保留原文（如 `" 模式"` / `"模式( ; )"`），点前缀才进入编辑；
    /// 编辑态后缀统一显示为规范后缀 [`MODE_NAME_SUFFIX`]，永远是静态文本（不可选不可改）。
    /// 输入框与侧栏共用同一个 `rename` 实体（见 [`Self::rename_input`]）。
    fn mode_title(
        &mut self,
        id: i32,
        display_name: String,
        subtitle: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let title_row = if self.shell.renaming == Some(id) {
            let input = self.rename_input(window, cx);
            let width = rename_input_width(window, &self.shell.rename_text, 20.0, 24.0, 360.0);
            let editor = Styled::h(
                Input::new(&input).context_menu(|menu, _window, _cx| menu),
                px(28.0),
            )
            .appearance(false)
            .bordered(false)
            .focus_bordered(false)
            .w(px(width))
            .min_w(px(0.0))
            .px(px(0.0))
            .py(px(0.0))
            .text_size(px(20.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme::ink());
            div().flex().flex_row().items_center().child(editor).child(
                div()
                    .flex_shrink_0()
                    .text_size(px(20.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::ink())
                    .child(MODE_NAME_SUFFIX),
            )
        } else {
            let (prefix, suffix) = mode_rename_split(&display_name);
            let prefix = prefix.to_string();
            let suffix = suffix.to_string();
            div()
                .flex()
                .flex_row()
                .items_center()
                .child(
                    div()
                        .id(("mode-title-prefix", id as usize))
                        .cursor_pointer()
                        .text_size(px(20.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::ink())
                        .child(prefix)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.dispatch(Message::RenameStart(id), cx);
                        })),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(20.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::ink())
                        .child(suffix),
                )
        };
        let mut root = div().flex().flex_col().gap(px(3.0)).child(title_row);
        if let Some(subtitle) = subtitle.filter(|text| !text.is_empty()) {
            root = root.child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme::muted())
                    .child(subtitle),
            );
        }
        root
    }
}
