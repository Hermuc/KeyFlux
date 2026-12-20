//! 键位/缩写页共用的动作编辑面板：窗口分组 / 动作类型下拉 + 按类型分发的表单。

use config_ui_reactor::app::{ActionField, Message};
use config_ui_reactor::models::Action;
use config_ui_reactor::services::{action_editor, i18n, keymap};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::component::radio::Radio;
use gpui_kit::component::select::Select;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::SettingsWindow;
use crate::theme;
use crate::widgets;

/// 表单字段：标签在上、控件在下。
fn field(label: impl Into<SharedString>, control: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .w_full()
        .child(
            div()
                .text_size(px(13.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::muted())
                .child(label.into()),
        )
        .child(control)
}

fn error_line(message: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .w_full()
        .child(
            Icon::new(IconName::CircleAlert)
                .small()
                .text_color(theme::danger()),
        )
        .child(
            div()
                .text_size(px(13.0))
                .text_color(theme::danger())
                .child(message.into()),
        )
}

fn panel_hint(message: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .w_full()
        .py(px(8.0))
        .child(Icon::new(IconName::Info).small().text_color(theme::muted()))
        .child(
            div()
                .text_size(px(14.0))
                .text_color(theme::muted())
                .child(message.into()),
        )
}

fn toggle_field(
    id: (&'static str, usize),
    checked: bool,
    label: impl Into<SharedString>,
    message: impl Fn(bool) -> Message + 'static,
    cx: &mut Context<SettingsWindow>,
) -> Div {
    let switch =
        widgets::toggle(id, checked).on_change(cx.listener(move |this, checked: &bool, _, cx| {
            this.dispatch(message(*checked), cx);
        }));
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .child(switch)
        .child(
            div()
                .text_size(px(14.0))
                .text_color(theme::ink_soft())
                .child(label.into()),
        )
}

impl SettingsWindow {
    #[allow(clippy::too_many_lines)]
    pub fn action_editor_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(groups) = self
            .shell
            .config
            .as_ref()
            .map(action_editor::window_group_options)
        else {
            return widgets::card_padded()
                .child(widgets::empty_state("配置未加载"))
                .into_any_element();
        };
        let is_abbr = self
            .shell
            .current_keymap()
            .map(keymap::is_abbr)
            .unwrap_or(false);
        let has_hotkey = self.shell.selected_hotkey.is_some();
        let window_group_id = self.shell.window_group_id;
        let action = self.shell.current_action().cloned();

        // 窗口分组下拉。
        let group_selected = groups.iter().position(|group| group.id == window_group_id);
        let group_labels: Vec<String> = groups.iter().map(|group| group.name.clone()).collect();
        let group_messages: Vec<Message> = groups
            .iter()
            .map(|group| Message::SelectWindowGroup(group.id))
            .collect();
        let group_signature = groups
            .iter()
            .map(|group| format!("{}:{}", group.id, group.name))
            .collect::<Vec<_>>()
            .join("\u{1f}");
        let group_state = self.ui.select(
            &format!("ae.group:{group_signature}"),
            group_labels,
            group_selected,
            "窗口分组",
            group_messages,
            None,
            window,
            cx,
        );

        // 动作类型下拉（缩写语境隐藏 4/5）。
        let types = action_editor::type_options(is_abbr);
        let type_labels: Vec<String> = types.iter().map(|option| option.label()).collect();
        let type_selected = match action.as_ref() {
            Some(action) => types.iter().position(|option| option.id == action.type_id),
            None => Some(0),
        };
        let type_messages: Vec<Message> = types
            .iter()
            .map(|option| Message::SelectActionType(option.id))
            .collect();
        let type_key = if is_abbr {
            "ae.type.abbr"
        } else {
            "ae.type.full"
        };
        let type_state = self.ui.select(
            type_key,
            type_labels,
            type_selected,
            "动作类型",
            type_messages,
            None,
            window,
            cx,
        );

        let header = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(10.0))
            .w_full()
            .child(
                div().flex_1().min_w(px(150.0)).max_w(px(240.0)).child(
                    Select::new(&group_state)
                        .large()
                        .w_full()
                        .icon(IconName::FolderOpen)
                        .placeholder("窗口分组")
                        .disabled(!has_hotkey),
                ),
            )
            .child(
                div().flex_1().min_w(px(150.0)).max_w(px(280.0)).child(
                    Select::new(&type_state)
                        .large()
                        .w_full()
                        .icon(IconName::Zap)
                        .placeholder("动作类型")
                        .disabled(!has_hotkey),
                ),
            );

        let body: AnyElement = match action.as_ref() {
            None => panel_hint(if has_hotkey {
                "该键在当前窗口分组下尚无动作，请选择动作类型"
            } else {
                "请先从上方选中一个键或缩写条目"
            })
            .into_any_element(),
            Some(action) => match action.type_id {
                0 => panel_hint(i18n::t("200")).into_any_element(),
                1 => self.ae_editor_activate_or_run(action, window, cx),
                2 | 3 | 4 | 7 | 9 => self.ae_editor_radio_group(action, is_abbr, cx),
                5 => self.ae_editor_remap(action, window, cx),
                6 => self.ae_editor_send_keys(action, window, cx),
                8 => self.ae_editor_ahk_code(action, window, cx),
                _ => panel_hint("未知动作类型").into_any_element(),
            },
        };

        widgets::card_padded()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(header)
            .child(widgets::divider())
            .child(body)
            .into_any_element()
    }

    /// 类型 1：启动程序或激活窗口。
    #[allow(clippy::too_many_lines)]
    fn ae_editor_activate_or_run(
        &mut self,
        action: &Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let win_title_state = self.ui.input(
            "ae.win_title",
            action.win_title.clone(),
            "ahk_exe notepad.exe",
            window,
            cx,
            |value| Message::EditField(ActionField::WinTitle(value)),
        );
        let picking = self.shell.picking;
        let pick_button = Button::new(("ae.pick", 0usize))
            .icon(IconName::Crosshair)
            .secondary()
            .large()
            .h_11()
            .w_11()
            .tooltip(i18n::t("1080"))
            .disabled(picking)
            .on_click(cx.listener(|this, _, _, cx| this.dispatch(Message::PickWindow, cx)));
        let win_title_control = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .w_full()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(Input::new(&win_title_state).large().w_full()),
            )
            .child(div().flex_shrink_0().child(pick_button));

        let target_state = self.ui.input(
            "ae.target",
            action.target.clone(),
            "",
            window,
            cx,
            |value| Message::EditField(ActionField::Target(value)),
        );
        let args_state = self
            .ui
            .input("ae.args", action.args.clone(), "", window, cx, |value| {
                Message::EditField(ActionField::Args(value))
            });
        let working_dir_state = self.ui.input(
            "ae.working_dir",
            action.working_dir.clone(),
            "",
            window,
            cx,
            |value| Message::EditField(ActionField::WorkingDir(value)),
        );
        let comment_state = self.ui.input(
            "ae.comment",
            action.comment.clone(),
            "",
            window,
            cx,
            |value| Message::EditField(ActionField::Comment(value)),
        );

        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .w_full()
            .child(field(i18n::t("301"), win_title_control));
        if let Some(message) = action_editor::evaluate_win_title_error(&action.win_title) {
            body = body.child(error_line(message));
        }
        body = body
            .child(widgets::caption(i18n::t("301hint")))
            .child(field(
                i18n::t("302"),
                Input::new(&target_state).large().w_full(),
            ))
            .child(field(
                i18n::t("303"),
                Input::new(&args_state).large().w_full(),
            ))
            .child(field(
                i18n::t("304"),
                Input::new(&working_dir_state).large().w_full(),
            ))
            .child(field(
                i18n::t("305"),
                Input::new(&comment_state).large().w_full(),
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(18.0))
                    .w_full()
                    .child(toggle_field(
                        ("ae.admin", 0usize),
                        action.run_as_admin,
                        i18n::t("306"),
                        |checked| Message::EditField(ActionField::RunAsAdmin(checked)),
                        cx,
                    ))
                    .child(toggle_field(
                        ("ae.background", 0usize),
                        action.run_in_background,
                        i18n::t("307"),
                        |checked| Message::EditField(ActionField::RunInBackground(checked)),
                        cx,
                    ))
                    .child(toggle_field(
                        ("ae.hidden", 0usize),
                        action.detect_hidden_window,
                        i18n::t("308"),
                        |checked| Message::EditField(ActionField::DetectHiddenWindow(checked)),
                        cx,
                    )),
            )
            .child(div().flex().flex_row().items_center().gap(px(8.0)).child(
                widgets::secondary_button(("ae.spy", 0usize), i18n::t("309")).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.dispatch(Message::WindowSpy, cx);
                    }),
                ),
            ));
        body.into_any_element()
    }

    /// 类型 2/3/4/7/9：枚举单选（两两一行）；类型 9 追加插件动作动态组。
    fn ae_editor_radio_group(
        &self,
        action: &Action,
        is_abbr: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rows = action_editor::radio_rows(action.type_id, is_abbr);
        let mut container = div().flex().flex_col().gap(px(14.0)).w_full();
        let base_id = action.type_id.max(0) as usize * 1000;
        for (row_index, groups) in rows.iter().enumerate() {
            let mut row = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_start()
                .gap(px(28.0))
                .w_full();
            for (col_index, group) in groups.iter().enumerate() {
                let mut column = div()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .flex_1()
                    .min_w(px(220.0));
                for (item_index, item) in group.iter().enumerate() {
                    let value_id = item.value_id;
                    let label_key = item.label_key;
                    let checked = action.value_id == value_id;
                    let elem_id = base_id + row_index * 100 + col_index * 10 + item_index;
                    let radio = Radio::new(("ae.radio", elem_id))
                        .checked(checked)
                        .label(item.label())
                        .large()
                        .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                            if *checked {
                                this.dispatch(
                                    Message::SelectRadio {
                                        value_id,
                                        label_key,
                                    },
                                    cx,
                                );
                            }
                        }));
                    column = column.child(radio);
                }
                row = row.child(column);
            }
            container = container.child(row);
        }

        if action.type_id == 9 {
            let plugin_groups =
                action_editor::plugin_action_groups(self.shell.plugin_catalog.as_ref());
            if !plugin_groups.is_empty() {
                container = container.child(widgets::divider());
                for (row_index, pair) in plugin_groups.chunks(2).enumerate() {
                    let mut row = div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_start()
                        .gap(px(28.0))
                        .w_full();
                    for (col_index, group) in pair.iter().enumerate() {
                        let mut column = div()
                            .flex()
                            .flex_col()
                            .gap(px(10.0))
                            .flex_1()
                            .min_w(px(220.0));
                        for (item_index, item) in group.iter().enumerate() {
                            let action_id = item.full_id.clone();
                            let checked = action.action_id == action_id;
                            let elem_id = 9000 + row_index * 100 + col_index * 10 + item_index;
                            let radio = Radio::new(("ae.plugin-radio", elem_id))
                                .checked(checked)
                                .label(item.label.clone())
                                .large()
                                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                    if *checked {
                                        this.dispatch(
                                            Message::SelectPluginAction {
                                                action_id: action_id.clone(),
                                            },
                                            cx,
                                        );
                                    }
                                }));
                            column = column.child(radio);
                        }
                        row = row.child(column);
                    }
                    container = container.child(row);
                }
            }
        }
        container.into_any_element()
    }

    /// 类型 5：重映射按键。
    fn ae_editor_remap(
        &mut self,
        action: &Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let single_press = self.shell.selected_hotkey.as_deref() == Some("singlePress");
        let value_state = self.ui.input(
            "ae.remap",
            action.remap_to_key.clone(),
            "F1 / Left / ...",
            window,
            cx,
            |value| Message::EditField(ActionField::RemapToKey(value)),
        );
        let candidates: Vec<String> = action_editor::REMAP_ITEMS
            .iter()
            .map(|key| (*key).to_string())
            .collect();
        let pick_selected = candidates
            .iter()
            .position(|key| *key == action.remap_to_key);
        let messages: Vec<Message> = candidates
            .iter()
            .map(|key| Message::EditField(ActionField::RemapToKey(key.clone())))
            .collect();
        let pick_state = self.ui.select(
            "ae.remap.pick",
            candidates,
            pick_selected,
            "选择目标按键",
            messages,
            None,
            window,
            cx,
        );
        let comment_state = self.ui.input(
            "ae.comment",
            action.comment.clone(),
            "",
            window,
            cx,
            |value| Message::EditField(ActionField::Comment(value)),
        );

        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .w_full()
            .child(field(
                i18n::t("401"),
                Input::new(&value_state).large().w_full(),
            ))
            .child(
                Select::new(&pick_state)
                    .large()
                    .w_full()
                    .icon(IconName::Keyboard)
                    .placeholder("选择目标按键")
                    .disabled(single_press),
            );
        if single_press {
            body = body.child(error_line(i18n::t("954")));
        }
        body = body.child(field(
            i18n::t("305"),
            Input::new(&comment_state).large().w_full(),
        ));
        body.into_any_element()
    }

    /// 类型 6：输入按键或文本（多行）。
    fn ae_editor_send_keys(
        &mut self,
        action: &Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let keys_state = self.ui.textarea(
            "ae.keys",
            action.keys_to_send.clone(),
            "",
            window,
            cx,
            |value| Message::EditField(ActionField::KeysToSend(value)),
        );
        let comment_state = self.ui.input(
            "ae.comment",
            action.comment.clone(),
            "",
            window,
            cx,
            |value| Message::EditField(ActionField::Comment(value)),
        );
        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .w_full()
            .child(field(
                i18n::t("402"),
                Textarea::new(&keys_state).h(px(110.0)).w_full(),
            ))
            .child(field(
                i18n::t("305"),
                Input::new(&comment_state).large().w_full(),
            ))
            .into_any_element()
    }

    /// 类型 8：自定义函数（多行代码 + 示例下拉）。
    fn ae_editor_ahk_code(
        &mut self,
        action: &Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let code_state =
            self.ui
                .textarea("ae.ahk", action.ahk_code.clone(), "", window, cx, |value| {
                    Message::EditField(ActionField::AhkCode(value))
                });
        let examples: Vec<String> = action_editor::BUILTIN_CODE_EXAMPLES
            .iter()
            .map(|code| (*code).to_string())
            .collect();
        let messages: Vec<Message> = examples
            .iter()
            .map(|code| Message::EditField(ActionField::AhkCode(code.clone())))
            .collect();
        let example_state = self.ui.select(
            "ae.ahk.example",
            examples,
            None,
            "插入示例函数",
            messages,
            None,
            window,
            cx,
        );
        let comment_state = self.ui.input(
            "ae.comment",
            action.comment.clone(),
            "",
            window,
            cx,
            |value| Message::EditField(ActionField::Comment(value)),
        );

        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .w_full()
            .child(field(
                i18n::t("403"),
                Textarea::new(&code_state).h(px(140.0)).w_full(),
            ))
            .child(
                Select::new(&example_state)
                    .large()
                    .w_full()
                    .icon(IconName::Sparkles)
                    .placeholder("插入示例函数"),
            )
            .child(field(
                i18n::t("305"),
                Input::new(&comment_state).large().w_full(),
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .w_full()
                    .p(px(10.0))
                    .rounded(px(10.0))
                    .bg(theme::layer())
                    .border_1()
                    .border_color(theme::line_soft())
                    .child(widgets::caption(i18n::t("955")))
                    .child(widgets::caption(i18n::t("956"))),
            )
            .into_any_element()
    }
}
