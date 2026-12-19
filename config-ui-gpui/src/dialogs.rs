//! 设置面板弹窗层：统一遮罩、卡片壳体与 9 个业务对话框。

use config_ui_reactor::app::Message;
use config_ui_reactor::services::selected_action::{self as sa, MATCH_FILE_EXT, MATCH_TEXT_TYPE};
use config_ui_reactor::services::{behaviors_edit, i18n, market, match_types_edit};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::component::select::Select;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::SettingsWindow;
use crate::theme;
use crate::widgets;

impl SettingsWindow {
    pub fn render_dialogs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.shell.market_open {
            return Some(self.dialog_market(cx));
        }
        if self.shell.sa_delete_confirm {
            return Some(self.dialog_sa_delete(cx));
        }
        if let Some(name) = self.shell.sa_group_delete.clone() {
            return Some(self.dialog_sa_group_delete(name, cx));
        }
        if self.shell.sa_add.is_some() {
            return Some(self.dialog_sa_add(window, cx));
        }
        if self.shell.mt_dialog {
            return Some(self.dialog_match_types(window, cx));
        }
        if self.shell.bh_dialog {
            return Some(self.dialog_behaviors(window, cx));
        }
        if self.shell.guide_edit_open {
            return Some(self.dialog_guide_edit(window, cx));
        }
        if self.shell.hotkey_editor_row.is_some() {
            return Some(self.dialog_custom_hotkey(window, cx));
        }
        None
    }

    fn modal_shell(
        title: impl Into<SharedString>,
        width: f32,
        body: AnyElement,
        footer: AnyElement,
    ) -> AnyElement {
        let title: SharedString = title.into();
        div()
            .size_full()
            .bg(theme::with_alpha(0x121415, 0.38))
            .flex()
            .items_center()
            .justify_center()
            .p(px(28.0))
            .child(
                div()
                    .occlude()
                    .w(px(width))
                    .max_w_full()
                    .max_h(px(720.0))
                    .bg(rgb(theme::IVORY))
                    .border_1()
                    .border_color(rgb(theme::BORDER))
                    .rounded(px(14.0))
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(
                        div()
                            .px(px(20.0))
                            .py(px(15.0))
                            .border_b_1()
                            .border_color(rgb(theme::BORDER_SOFT))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(px(16.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::NEAR_BLACK))
                                    .child(title),
                            ),
                    )
                    .child(
                        div()
                            .id("dialog-body")
                            .flex_1()
                            .min_h(px(0.0))
                            .overflow_y_scroll()
                            .p(px(18.0))
                            .child(body),
                    )
                    .child(
                        div()
                            .px(px(18.0))
                            .py(px(12.0))
                            .border_t_1()
                            .border_color(rgb(theme::BORDER_SOFT))
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_end()
                            .gap(px(8.0))
                            .child(footer),
                    ),
            )
            .into_any_element()
    }

    fn footer_close(
        id: &'static str,
        message: Message,
        cx: &mut Context<Self>,
    ) -> gpui_kit::component::button::Button {
        widgets::secondary_button((id, 0usize), i18n::t("611"))
            .on_click(cx.listener(move |this, _, _, cx| this.dispatch(message.clone(), cx)))
    }

    fn footer_primary(
        id: &'static str,
        label: impl Into<SharedString>,
        message: Message,
        cx: &mut Context<Self>,
    ) -> gpui_kit::component::button::Button {
        widgets::primary_button((id, 0usize), label)
            .on_click(cx.listener(move |this, _, _, cx| this.dispatch(message.clone(), cx)))
    }

    fn dialog_sa_delete(&self, cx: &mut Context<Self>) -> AnyElement {
        let id = self
            .shell
            .sa_selected_id(MATCH_TEXT_TYPE)
            .or_else(|| self.shell.sa_selected_id(MATCH_FILE_EXT))
            .unwrap_or_default();
        let label = self
            .shell
            .config
            .as_ref()
            .and_then(|config| {
                sa::build_toggles(config, MATCH_TEXT_TYPE)
                    .into_iter()
                    .chain(sa::build_toggles(config, MATCH_FILE_EXT))
                    .find(|toggle| toggle.id == id)
                    .map(|toggle| toggle.label)
            })
            .unwrap_or_else(|| id.clone());
        let body = div()
            .text_size(px(13.0))
            .text_color(rgb(theme::CHARCOAL))
            .child(i18n::t_fmt("1109", &[&label]))
            .into_any_element();
        let footer = div()
            .flex()
            .gap(px(8.0))
            .child(Self::footer_close(
                "sa-delete-cancel",
                Message::SaDeleteCancelled,
                cx,
            ))
            .child(Self::footer_primary(
                "sa-delete-confirm",
                i18n::t("2628"),
                Message::SaDeleteConfirmed,
                cx,
            ))
            .into_any_element();
        Self::modal_shell(i18n::t("967"), 420.0, body, footer)
    }

    fn dialog_sa_group_delete(&self, name: String, cx: &mut Context<Self>) -> AnyElement {
        let body = div()
            .text_size(px(13.0))
            .text_color(rgb(theme::CHARCOAL))
            .child(i18n::t_fmt("2626", &[&name]))
            .into_any_element();
        let footer = div()
            .flex()
            .gap(px(8.0))
            .child(Self::footer_close(
                "sa-group-delete-cancel",
                Message::SaGroupDeleteCancelled,
                cx,
            ))
            .child(Self::footer_primary(
                "sa-group-delete-confirm",
                i18n::t("2628"),
                Message::SaGroupDeleteConfirmed,
                cx,
            ))
            .into_any_element();
        Self::modal_shell(i18n::t("967"), 420.0, body, footer)
    }

    fn dialog_sa_add(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(config) = self.shell.config.clone() else {
            return div().into_any_element();
        };
        let Some(draft) = self.shell.sa_add.clone() else {
            return div().into_any_element();
        };
        let options = sa::add_type_options(&config);
        let labels: Vec<String> = options.iter().map(|option| option.label.clone()).collect();
        let selected = draft.type_selected;
        let messages: Vec<Message> = (0..labels.len())
            .map(|index| Message::SaAddType(Some(index)))
            .collect();
        let type_state = self.ui.select(
            "sa.add.dialog.type",
            labels,
            selected,
            i18n::t("1032").as_str(),
            messages,
            Some(Message::SaAddType(None)),
            window,
            cx,
        );
        let mut body = div().flex().flex_col().gap(px(10.0)).w_full();
        if let Some(error) = draft.error.clone() {
            body = body.child(widgets::banner(error, true));
        }
        body = body.child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(widgets::caption(i18n::t("1032")))
                .child(
                    Select::new(&type_state)
                        .small()
                        .w_full()
                        .placeholder("选择要添加的映射类型…"),
                ),
        );
        if let Some(selected_index) = selected
            && let Some(option) = options.get(selected_index)
        {
            let (match_type, match_value) = sa::add_target(&config, &option.id);
            let condition = if match_type == MATCH_TEXT_TYPE {
                option.label.clone()
            } else {
                match_value.clone()
            };
            body = body.child(widgets::caption(format!(
                "{}: {}",
                i18n::t("1005"),
                condition
            )));
            let covering = sa::covering(&self.shell.catalog, &match_type, &match_value);
            if covering.is_empty() {
                body = body.child(widgets::hint_bar(i18n::t("2517")));
            }
            for (index, pack) in covering.iter().enumerate() {
                let checked = draft.checked.contains(&pack.id);
                let exhausted = draft.checked.len() >= 9 && !checked;
                let label = self.shell.catalog.label_for(&pack.id);
                body = body.child(
                    widgets::checkbox(("sa-add-check", index), checked, label)
                        .disabled(exhausted)
                        .on_change(cx.listener(move |this, value: &bool, _, cx| {
                            this.dispatch(Message::SaAddToggle(index, *value), cx);
                        })),
                );
            }
        }
        let footer = div()
            .flex()
            .gap(px(8.0))
            .child(Self::footer_close(
                "sa-add-cancel",
                Message::SaAddCancel,
                cx,
            ))
            .child(Self::footer_primary(
                "sa-add-confirm",
                i18n::t("610"),
                Message::SaAddConfirm,
                cx,
            ))
            .into_any_element();
        Self::modal_shell(i18n::t("1105"), 540.0, body.into_any_element(), footer)
    }

    #[allow(clippy::too_many_lines)]
    fn dialog_match_types(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(config) = self.shell.config.clone() else {
            return div().into_any_element();
        };
        let Some(draft) = self.shell.mt_draft.clone() else {
            let footer = Self::footer_close("mt-close", Message::MatchTypesClose, cx);
            return Self::modal_shell(
                i18n::t("2519"),
                560.0,
                widgets::empty_state(i18n::t("2519")).into_any_element(),
                footer.into_any_element(),
            );
        };

        let labels: Vec<String> = config
            .match_types
            .iter()
            .map(|mt| {
                if mt.label.is_empty() {
                    mt.id.clone()
                } else {
                    mt.label.clone()
                }
            })
            .collect();
        let pick = (draft.index != match_types_edit::NEW_INDEX).then_some(draft.index);
        let messages: Vec<Message> = (0..labels.len())
            .map(|index| Message::MatchTypesSelect(Some(index)))
            .collect();
        let type_state = self.ui.select(
            "mt.dialog.type",
            labels,
            pick,
            i18n::t("2519").as_str(),
            messages,
            None,
            window,
            cx,
        );

        let mut body = div().flex().flex_col().gap(px(10.0)).w_full();
        if let Some((text, _)) = self.shell.mt_status.clone() {
            body = body.child(widgets::banner(text, true));
        }
        body = body.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    div().flex_1().child(
                        Select::new(&type_state)
                            .small()
                            .w_full()
                            .placeholder("选择要编辑的匹配类型…"),
                    ),
                )
                .child(
                    widgets::secondary_button("mt-new", i18n::t("405"))
                        .on_click(cx.listener(|this, _, _, cx| this.dispatch(Message::MtNew, cx))),
                ),
        );

        let label_state = self.ui.input(
            "mt.label",
            draft.label.clone(),
            i18n::t("2523").as_str(),
            window,
            cx,
            Message::MtLabel,
        );
        let label_en_state = self.ui.input(
            "mt.label_en",
            draft.label_en.clone(),
            i18n::t("2567").as_str(),
            window,
            cx,
            Message::MtLabelEn,
        );
        body = body
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(widgets::caption(i18n::t("2523")))
                    .child(Input::new(&label_state).small().w_full()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(widgets::caption(i18n::t("2567")))
                    .child(Input::new(&label_en_state).small().w_full()),
            );

        if draft.index == match_types_edit::NEW_INDEX {
            let kind_labels = vec![i18n::t("2556"), i18n::t("2551")];
            let kind_selected = usize::from(draft.kind == "fileExt");
            let kind_state = self.ui.select(
                "mt.dialog.kind",
                kind_labels,
                Some(kind_selected),
                i18n::t("2556").as_str(),
                vec![Message::MtKind(0), Message::MtKind(1)],
                Some(Message::MtKind(0)),
                window,
                cx,
            );
            body = body.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.0))
                    .child(widgets::caption(i18n::t("2556")))
                    .child(
                        div().w(px(220.0)).child(
                            Select::new(&kind_state)
                                .small()
                                .w_full()
                                .placeholder("选择匹配方式"),
                        ),
                    ),
            );
        } else {
            body = body.child(widgets::caption(format!(
                "{}: {}",
                i18n::t("1011"),
                if draft.kind == "fileExt" {
                    i18n::t("2551")
                } else {
                    i18n::t("2556")
                }
            )));
        }

        if draft.kind == "fileExt" {
            let exts_state = self.ui.input(
                "mt.exts",
                draft.exts.clone(),
                i18n::t("2528").as_str(),
                window,
                cx,
                Message::MtExts,
            );
            body = body
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(widgets::caption(i18n::t("2528")))
                        .child(Input::new(&exts_state).small().w_full()),
                )
                .child(widgets::hint_bar(i18n::t("2561")));
        } else {
            let op_labels = vec![
                i18n::t("2512"),
                i18n::t("2513"),
                i18n::t("2514"),
                i18n::t("2515"),
            ];
            for (rule, (op, value)) in draft.rules.iter().enumerate() {
                let op_index = ["equals", "prefix", "suffix", "contains"]
                    .iter()
                    .position(|candidate| candidate == op)
                    .unwrap_or(3);
                let op_state = self.ui.select(
                    &format!("mt.rule.{rule}.op"),
                    op_labels.clone(),
                    Some(op_index),
                    i18n::t("2512").as_str(),
                    (0..4).map(|i| Message::MtRuleOp(rule, i)).collect(),
                    Some(Message::MtRuleOp(rule, 3)),
                    window,
                    cx,
                );
                let value_state = self.ui.input(
                    &format!("mt.rule.{rule}.value"),
                    value.clone(),
                    "规则值",
                    window,
                    cx,
                    move |text| Message::MtRuleValue(rule, text),
                );
                body = body.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .w(px(120.0))
                                .child(Select::new(&op_state).small().w_full().placeholder("规则")),
                        )
                        .child(
                            div()
                                .flex_1()
                                .child(Input::new(&value_state).small().w_full()),
                        )
                        .child(
                            widgets::icon_button(("mt-rule-del", rule), IconName::X, "删除规则")
                                .disabled(draft.rules.len() <= 1)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.dispatch(Message::MtRuleRemove(rule), cx);
                                })),
                        ),
                );
            }
            body = body.child(
                widgets::secondary_button("mt-rule-add", i18n::t("405"))
                    .on_click(cx.listener(|this, _, _, cx| this.dispatch(Message::MtRuleAdd, cx))),
            );
        }

        // 试一下
        let test_state = self.ui.input(
            "mt.test",
            self.shell.mt_test.clone(),
            i18n::t("2557").as_str(),
            window,
            cx,
            Message::MtTest,
        );
        body = body.child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(widgets::divider())
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex_1()
                                .child(Input::new(&test_state).small().w_full()),
                        )
                        .child(
                            widgets::secondary_button("mt-test-run", i18n::t("2560")).on_click(
                                cx.listener(|this, _, _, cx| this.dispatch(Message::MtTestRun, cx)),
                            ),
                        ),
                ),
        );
        if let Some(result) = self.shell.mt_test_result.clone() {
            let (text, is_error) = match result {
                Ok(preview) if preview.is_empty() => {
                    (format!("{}（{}）", i18n::t("2559"), i18n::t("920")), false)
                }
                Ok(preview) => (format!("{}: {preview}", i18n::t("2558")), false),
                Err(reason) => (reason, true),
            };
            body = body.child(widgets::banner(text, is_error));
        }

        let mut footer = div().flex().flex_row().items_center().gap(px(8.0));
        if draft.index != match_types_edit::NEW_INDEX {
            footer = footer.child(
                widgets::danger_button("mt-delete", i18n::t("967"))
                    .on_click(cx.listener(|this, _, _, cx| this.dispatch(Message::MtDelete, cx))),
            );
        }
        footer = footer
            .child(Self::footer_close("mt-close", Message::MatchTypesClose, cx))
            .child(Self::footer_primary(
                "mt-save-behavior",
                i18n::t("2529"),
                Message::MtSave(true),
                cx,
            ))
            .child(Self::footer_primary(
                "mt-save",
                i18n::t("2565"),
                Message::MtSave(false),
                cx,
            ));
        Self::modal_shell(
            i18n::t("2519"),
            600.0,
            body.into_any_element(),
            footer.into_any_element(),
        )
    }

    #[allow(clippy::too_many_lines)]
    fn dialog_behaviors(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let catalog = self.shell.catalog.clone();
        let labels: Vec<String> = catalog
            .packs()
            .map(|pack| {
                let source = if pack.source.as_deref() == Some("builtin") {
                    i18n::t("1092")
                } else {
                    i18n::t("1093")
                };
                format!("({source}) {}", catalog.label_for(&pack.id))
            })
            .collect();
        let pack_state = self.ui.select(
            "bh.pack",
            labels.clone(),
            self.shell.bh_selected,
            i18n::t("1083").as_str(),
            (0..labels.len())
                .map(|i| Message::BhSelect(Some(i)))
                .collect(),
            Some(Message::BhSelect(None)),
            window,
            cx,
        );
        let mut body = div().flex().flex_col().gap(px(10.0)).w_full();
        if let Some((text, _)) = self.shell.bh_status.clone() {
            body = body.child(widgets::banner(text, true));
        }
        body = body.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    div().flex_1().child(
                        Select::new(&pack_state)
                            .small()
                            .w_full()
                            .placeholder("选择行为包…"),
                    ),
                )
                .child(
                    widgets::secondary_button("bh-new", i18n::t("405"))
                        .on_click(cx.listener(|this, _, _, cx| this.dispatch(Message::BhNew, cx))),
                ),
        );

        if let Some(draft) = self.shell.bh_draft.clone() {
            let is_new = draft.index == behaviors_edit::NEW_INDEX;
            let is_builtin = !is_new && catalog.builtin.iter().any(|pack| pack.id == draft.id);
            if is_builtin {
                body = body.child(widgets::hint_bar(i18n::t("1103_only")));
            }
            let id_state =
                self.ui
                    .input("bh.id", draft.id.clone(), "ID", window, cx, Message::BhId);
            let name_state = self.ui.input(
                "bh.name",
                draft.name.clone(),
                i18n::t("2568").as_str(),
                window,
                cx,
                Message::BhName,
            );
            let desc_state = self.ui.input(
                "bh.desc",
                draft.description.clone(),
                i18n::t("2523").as_str(),
                window,
                cx,
                Message::BhDescription,
            );
            body = body
                .child(Input::new(&id_state).small().w_full())
                .child(Input::new(&name_state).small().w_full())
                .child(Input::new(&desc_state).small().w_full());

            let kind_labels = vec![i18n::t("1032"), i18n::t("1031")];
            for (row, applies) in draft.applies.iter().enumerate() {
                let kind_state = self.ui.select(
                    &format!("bh.applies.{row}.kind"),
                    kind_labels.clone(),
                    Some(usize::from(applies.kind == "fileExt")),
                    i18n::t("1032").as_str(),
                    vec![
                        Message::BhAppliesKind(row, 0),
                        Message::BhAppliesKind(row, 1),
                    ],
                    Some(Message::BhAppliesKind(row, 0)),
                    window,
                    cx,
                );
                let value_state = self.ui.input(
                    &format!("bh.applies.{row}.value"),
                    applies.value.clone(),
                    "前提值",
                    window,
                    cx,
                    move |text| Message::BhAppliesValue(row, text),
                );
                body = body.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div().w(px(130.0)).child(
                                Select::new(&kind_state)
                                    .small()
                                    .w_full()
                                    .placeholder("前提类型"),
                            ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .child(Input::new(&value_state).small().w_full()),
                        )
                        .child(
                            widgets::checkbox(
                                ("bh-applies-default", row),
                                applies.is_default,
                                "默认",
                            )
                            .on_change(cx.listener(
                                move |this, value: &bool, _, cx| {
                                    this.dispatch(Message::BhAppliesDefault(row, *value), cx);
                                },
                            )),
                        )
                        .child(
                            widgets::icon_button(("bh-applies-del", row), IconName::X, "删除前提")
                                .disabled(draft.applies.len() <= 1)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.dispatch(Message::BhAppliesRemove(row), cx);
                                })),
                        ),
                );
            }
            body = body.child(
                widgets::secondary_button("bh-applies-add", i18n::t("405")).on_click(
                    cx.listener(|this, _, _, cx| this.dispatch(Message::BhAppliesAdd, cx)),
                ),
            );

            let base_options = behaviors_edit::base_action_options(&catalog);
            let base_index = base_options
                .iter()
                .position(|action| *action == draft.base_action)
                .unwrap_or(0);
            let base_state = self.ui.select(
                "bh.base",
                base_options,
                Some(base_index),
                i18n::t("1011").as_str(),
                (0..32).map(Message::BhBaseAction).collect(),
                Some(Message::BhBaseAction(0)),
                window,
                cx,
            );
            let template_state = self.ui.input(
                "bh.template",
                draft.template.clone(),
                i18n::t("2532").as_str(),
                window,
                cx,
                Message::BhTemplate,
            );
            let wd_state = self.ui.input(
                "bh.wd",
                draft.working_dir.clone(),
                i18n::t("2533").as_str(),
                window,
                cx,
                Message::BhWorkingDir,
            );
            body = body
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(widgets::caption(i18n::t("1011")))
                        .child(
                            Select::new(&base_state)
                                .small()
                                .w_full()
                                .placeholder("选择基础动作…"),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(widgets::caption(i18n::t("2532")))
                        .child(Input::new(&template_state).small().w_full()),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(widgets::caption(i18n::t("2533")))
                        .child(Input::new(&wd_state).small().w_full()),
                );
            if !is_new {
                body = body.child(
                    widgets::danger_button("bh-delete", i18n::t("967")).on_click(
                        cx.listener(|this, _, _, cx| this.dispatch(Message::BhDelete, cx)),
                    ),
                );
            }
        }
        let footer = div()
            .flex()
            .gap(px(8.0))
            .child(Self::footer_close("bh-close", Message::BehaviorsClose, cx))
            .child(Self::footer_primary(
                "bh-save",
                i18n::t("610"),
                Message::BhSave,
                cx,
            ))
            .into_any_element();
        Self::modal_shell(i18n::t("1083"), 600.0, body.into_any_element(), footer)
    }

    fn dialog_guide_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let state = self.ui.textarea(
            "guide.edit",
            self.shell.guide_edit_text.clone(),
            "输入 Markdown 文档…",
            window,
            cx,
            Message::GuideEditValue,
        );
        let body = div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .w_full()
            .child(widgets::hint_bar(i18n::t("2405")))
            .child(
                div()
                    .id("guide-edit-box")
                    .h(px(340.0))
                    .w_full()
                    .overflow_y_scroll()
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(rgb(theme::BORDER))
                    .bg(rgb(theme::WHITE))
                    .text_size(px(13.0))
                    .child(Textarea::new(&state)),
            )
            .child(
                widgets::secondary_button("guide-reset", i18n::t("2404")).on_click(
                    cx.listener(|this, _, _, cx| this.dispatch(Message::GuideEditReset, cx)),
                ),
            )
            .into_any_element();
        let footer = div()
            .flex()
            .gap(px(8.0))
            .child(Self::footer_close(
                "guide-edit-close",
                Message::GuideEditClose,
                cx,
            ))
            .child(Self::footer_primary(
                "guide-edit-save",
                i18n::t("610"),
                Message::GuideEditSave,
                cx,
            ))
            .into_any_element();
        Self::modal_shell(i18n::t("2406"), 680.0, body, footer)
    }

    fn dialog_custom_hotkey(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let panel = self.action_editor_panel(window, cx);
        let footer = Self::footer_close("custom-hotkey-close", Message::CustomHotkeyEditClose, cx)
            .into_any_element();
        Self::modal_shell(i18n::t("1117"), 620.0, panel, footer)
    }

    fn dialog_market(&self, cx: &mut Context<Self>) -> AnyElement {
        let english = matches!(i18n::language(), i18n::Lang::En);
        let mut body = div().flex().flex_col().gap(px(10.0)).w_full();
        if let Some(status) = self.shell.market_status.clone() {
            body = body.child(widgets::banner(status, false));
        }
        if self.shell.market_loading {
            body = body.child(widgets::empty_state("正在加载插件市场…"));
        } else if let Some(error) = self.shell.market_error.clone() {
            body = body.child(widgets::banner(error, true)).child(
                widgets::secondary_button("market-reload", i18n::t("2433")).on_click(
                    cx.listener(|this, _, _, cx| this.dispatch(Message::MarketReload, cx)),
                ),
            );
        } else if self.shell.market_entries.is_empty() {
            body = body.child(widgets::empty_state(i18n::t("2438")));
        }
        for (index, entry) in self.shell.market_entries.iter().enumerate() {
            let mut card = widgets::card_padded()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.0));
            let mut info = div()
                .flex()
                .flex_col()
                .gap(px(3.0))
                .flex_1()
                .min_w(px(0.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(entry.display_name(english)),
                        )
                        .child(widgets::pill(entry.version_text(), false)),
                )
                .child(widgets::caption(format!(
                    "{} · {}",
                    entry.author, entry.description
                )));
            if !entry.author.is_empty() {
                info = info.child(widgets::caption(format!("作者：{}", entry.author)));
            }
            card = card.child(info);
            if market::can_install(entry) {
                let id = entry.id.clone();
                let url = entry.url.clone();
                card = card.child(
                    widgets::primary_button(("market-install", index), i18n::t("2434")).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.dispatch(
                                Message::MarketInstall {
                                    id: id.clone(),
                                    url: url.clone(),
                                },
                                cx,
                            );
                        }),
                    ),
                );
            } else {
                card = card.child(widgets::caption(i18n::t("2435")));
            }
            body = body.child(card);
        }
        let footer =
            Self::footer_close("market-close", Message::MarketClosed, cx).into_any_element();
        Self::modal_shell(i18n::t("2428"), 620.0, body.into_any_element(), footer)
    }
}
