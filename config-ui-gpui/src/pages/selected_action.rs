//! 选中动作页：页头热键区 + B 站打开策略卡 + 文本特征/文件后缀两张聚合卡 + 行为映射编辑器。

use config_ui_reactor::app::Message;
use config_ui_reactor::models::Config;
use config_ui_reactor::services::selected_action::{self as sa, MATCH_FILE_EXT, MATCH_TEXT_TYPE};
use config_ui_reactor::services::{action_editor, i18n};
use gpui_kit::assets::IconName;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::input::Input;
use gpui_kit::component::select::Select;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::SettingsWindow;
use crate::theme;
use crate::widgets;

impl SettingsWindow {
    pub fn page_selected_action(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(config) = self.shell.config.clone() else {
            return widgets::empty_state("配置未加载").into_any_element();
        };
        let sa_config = config.selected_action.clone();
        let mut hint = if self.shell.hotkey_pending_save {
            i18n::t("1077")
        } else if self.shell.sa_hotkey_conflict {
            i18n::t("1025")
        } else if sa_config.hotkey.is_empty() {
            i18n::t("976")
        } else {
            String::new()
        };
        if self.shell.sa_hotkey_conflict && self.shell.hotkey_pending_save {
            hint = format!("{hint}\n{}", i18n::t("1025"));
        }

        let keycap_label = if self.shell.hotkey_capturing {
            "请按键…".to_string()
        } else if sa_config.hotkey.is_empty() {
            "点击设置".to_string()
        } else {
            sa_config.hotkey.clone()
        };
        let capturing = self.shell.hotkey_capturing;
        let enabled = sa_config.enable;
        let header = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .justify_between()
            .w_full()
            .gap(px(16.0))
            .child(div().flex_1().min_w(px(220.0)).child(widgets::page_title(
                i18n::t("914"),
                Some("选中的文本或文件按热键弹出动作菜单".to_string()),
            )))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .justify_end()
                    .gap(px(10.0))
                    .child(
                        widgets::secondary_button("sa-hotkey-cap", keycap_label)
                            .icon(IconName::Keyboard)
                            .when(capturing, |button| widgets::soft_primary(cx, button))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dispatch(Message::SaHotkeyCaptureStart, cx);
                            })),
                    )
                    .child(widgets::toggle("sa-enable", enabled).on_change(cx.listener(
                        |this, checked: &bool, _, cx| {
                            this.dispatch(Message::SaEnable(*checked), cx);
                        },
                    )))
                    .child(
                        widgets::secondary_button("sa-match-types", i18n::t("2519"))
                            .icon(IconName::SlidersHorizontal)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dispatch(Message::MatchTypesOpen, cx);
                            })),
                    )
                    .child(
                        widgets::secondary_button("sa-behaviors", i18n::t("1083"))
                            .icon(IconName::ListChecks)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dispatch(Message::BehaviorsOpen, cx);
                            })),
                    )
                    .child(
                        widgets::primary_button(cx, "sa-add", i18n::t("1105"))
                            .icon(IconName::Plus)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dispatch(Message::SaAddOpen, cx);
                            })),
                    ),
            );

        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .w_full()
            .max_w(px(920.0));

        body = body.child(header).child(widgets::hint_bar(i18n::t("960")));
        if !hint.is_empty() {
            body = body.child(widgets::hint_bar(hint));
        }

        let policy_card = self.sa_bilibili_policy_card(window, cx);
        let text_card = self.sa_type_card(&config, MATCH_TEXT_TYPE, window, cx);
        let file_card = self.sa_type_card(&config, MATCH_FILE_EXT, window, cx);
        body = body.child(policy_card).child(text_card).child(file_card);

        widgets::page_root().child(body).into_any_element()
    }

    /// B 站视频打开方式策略卡：PiliPlus 优先 / AV 号是否也走优先应用。
    fn sa_bilibili_policy_card(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let node = self
            .shell
            .config
            .as_ref()
            .and_then(|config| config.selected_action.open_bilibili.as_ref());
        let prefer = node
            .map(|n| !n.prefer_app.trim().eq_ignore_ascii_case("default"))
            .unwrap_or(true);
        let use_av = node
            .map(|n| n.applies_to.trim().eq_ignore_ascii_case("all"))
            .unwrap_or(false);

        let prefer_row = widgets::setting_row(
            i18n::t("2644"),
            Some("BV 号优先交给本机 PiliPlus，未安装或启动失败时回退系统默认方式".into()),
            widgets::toggle("sa-bilibili-prefer", prefer).on_change(cx.listener(
                |this, checked: &bool, _, cx| {
                    this.dispatch(Message::SaBilibiliPrefer(*checked), cx);
                },
            )),
        );
        let mut rows = div().flex().flex_col().child(prefer_row);
        if prefer {
            let use_av_row = widgets::setting_row(
                i18n::t("2645"),
                Some("关闭时仅 BV 号走优先应用，AV 号始终用系统默认方式".into()),
                widgets::toggle("sa-bilibili-av", use_av).on_change(cx.listener(
                    |this, checked: &bool, _, cx| {
                        this.dispatch(Message::SaBilibiliUseForAv(*checked), cx);
                    },
                )),
            );
            rows = rows.child(widgets::divider()).child(use_av_row);
        }

        widgets::card_padded()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(widgets::heading(i18n::t("2643")))
            .child(rows)
            .into_any_element()
    }

    #[allow(clippy::too_many_lines, clippy::collapsible_if)]
    fn sa_type_card(
        &mut self,
        config: &Config,
        match_type: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let toggles = sa::build_toggles(config, match_type);
        let title = sa::match_type_label(match_type);
        let mut card = widgets::card_padded()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(12.0));
        card = card.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(widgets::heading(title))
                .child(widgets::pill(format!("{} 项", toggles.len()), false)),
        );

        if toggles.is_empty() {
            card = card.child(widgets::empty_state("暂无匹配分组，点击 ＋ 新建"));
            return card.into_any_element();
        }

        let stored = self.shell.sa_selected_id(match_type).unwrap_or_default();
        let sel_id = if toggles.iter().any(|toggle| toggle.id == stored) {
            stored
        } else {
            toggles
                .iter()
                .find(|toggle| sa::find_mapping_for_type(config, match_type, &toggle.id).is_some())
                .map(|toggle| toggle.id.clone())
                .or_else(|| toggles.first().map(|toggle| toggle.id.clone()))
                .unwrap_or_default()
        };

        let mut toggle_row = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(6.0));
        for toggle in &toggles {
            let selected = toggle.id == sel_id;
            let id = toggle.id.clone();
            let name = toggle.id.clone();
            let label = toggle.label.clone();
            let toggle_item = div()
                .id(gpui_kit::SharedString::from(format!(
                    "sa-toggle-{}-{}",
                    match_type, id
                )))
                .px(px(11.0))
                .py(px(5.0))
                .rounded(px(7.0))
                .border_1()
                .border_color(if selected {
                    theme::accent()
                } else {
                    theme::line()
                })
                .bg(if selected {
                    theme::accent_soft()
                } else {
                    theme::control()
                })
                .text_size(px(12.5))
                .text_color(if selected {
                    theme::accent_text()
                } else {
                    theme::ink_soft()
                })
                .cursor_pointer()
                .hover(|style| style.bg(theme::palette().nav_hover))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.dispatch(
                        Message::SaSelectToggle {
                            match_type,
                            id: id.clone(),
                        },
                        cx,
                    );
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, _, _, cx| {
                        this.dispatch(
                            Message::SaGroupDeleteAsk {
                                match_type,
                                name: name.clone(),
                            },
                            cx,
                        );
                    }),
                )
                .child(label);
            toggle_row = toggle_row.child(toggle_item);
        }
        let kind = if match_type == MATCH_TEXT_TYPE {
            "text"
        } else {
            "fileExt"
        };
        let add_toggle = widgets::icon_button(
            (
                "sa-new-type",
                if match_type == MATCH_TEXT_TYPE {
                    0usize
                } else {
                    1usize
                },
            ),
            IconName::Plus,
            "新建匹配类型",
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.dispatch(Message::SaNewType { kind }, cx);
        }));
        toggle_row = toggle_row.child(add_toggle);
        card = card.child(toggle_row);

        if match_type == MATCH_FILE_EXT {
            if let Some(exts_ui) = self.sa_exts_editor(config, &sel_id, window, cx) {
                card = card.child(exts_ui);
            }
        }
        if let Some((text, is_error)) = &self.shell.mt_status {
            if *is_error {
                card = card.child(widgets::banner(text.clone(), true));
            }
        }

        let mapping = sa::find_mapping_for_type(config, match_type, &sel_id).cloned();
        let is_selected = self.shell.sa_selected_id(match_type).as_deref() == Some(sel_id.as_str());
        let detail =
            self.sa_detail_panel(config, match_type, &sel_id, mapping.as_ref(), window, cx);
        card = card.child(widgets::divider()).child(detail);
        if is_selected {
            if let Some((text, is_error)) = &self.shell.sa_status {
                card = card.child(widgets::banner(text.clone(), *is_error));
            }
        }
        card.into_any_element()
    }

    #[allow(clippy::too_many_lines)]
    fn sa_exts_editor(
        &mut self,
        config: &Config,
        sel_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let group_index = sel_id
            .strip_prefix("group:")
            .and_then(|name| config.file_groups.iter().position(|fg| fg.name == name))?;
        let group = config.file_groups.get(group_index)?;
        let display = match &self.shell.exts_edit {
            Some((index, text)) if *index == group_index => text.clone(),
            _ => group.exts.join(","),
        };
        let exts: Vec<String> = display
            .split(',')
            .map(|item| item.trim().trim_start_matches('.').to_string())
            .filter(|item| !item.is_empty())
            .collect();
        let adding = self.shell.exts_adding == Some(group_index);
        let input_key = format!("sa.exts.add.{group_index}");
        if !adding {
            self.ui.reset_input(&input_key, "", window, cx);
        }

        let mut token_row = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(6.0));
        for (token_index, ext) in exts.iter().enumerate() {
            let remaining: Vec<String> = exts
                .iter()
                .enumerate()
                .filter(|(index, _)| *index != token_index)
                .map(|(_, ext)| ext.clone())
                .collect();
            token_row = token_row.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(6.0))
                    .bg(theme::chip())
                    .border_1()
                    .border_color(theme::line_soft())
                    .text_size(px(12.0))
                    .child(ext.clone())
                    .child(
                        widgets::icon_button(
                            gpui_kit::SharedString::from(format!(
                                "sa-ext-remove-{group_index}-{token_index}"
                            )),
                            IconName::X,
                            "移除后缀",
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.dispatch(
                                Message::SaExtsEditValue(group_index, remaining.join(",")),
                                cx,
                            );
                        })),
                    ),
            );
        }
        if adding {
            let state = self.ui.input_ex(
                &input_key,
                "",
                "输入后缀后回车…",
                window,
                cx,
                |_| Message::Noop,
                Some(Box::new(move |text: String| {
                    Message::SaExtsAddSubmit(group_index, text)
                })),
            );
            token_row = token_row.child(div().w(px(150.0)).child(Input::new(&state).w_full()));
            token_row = token_row.child(
                widgets::icon_button(
                    gpui_kit::SharedString::from(format!("sa-ext-cancel-{group_index}")),
                    IconName::X,
                    "取消新增",
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.dispatch(Message::SaExtsAddCancel, cx);
                })),
            );
        } else {
            token_row = token_row.child(
                widgets::icon_button(
                    gpui_kit::SharedString::from(format!("sa-ext-add-{group_index}")),
                    IconName::Plus,
                    "新增后缀",
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.dispatch(Message::SaExtsAddOpen(group_index), cx);
                })),
            );
        }

        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(widgets::caption(i18n::t("2528")))
                .child(token_row)
                .into_any_element(),
        )
    }

    #[allow(clippy::too_many_lines)]
    fn sa_detail_panel(
        &mut self,
        config: &Config,
        match_type: &'static str,
        sel_id: &str,
        mapping: Option<&config_ui_reactor::models::SelectedMapping>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut root = div().flex().flex_col().gap(px(10.0)).w_full();
        let match_value = match mapping {
            Some(mapping) => mapping.match_value.clone(),
            None => sa::transient_match_value(config, match_type, sel_id),
        };
        let covering = sa::covering(&self.shell.catalog, match_type, &match_value);
        let labels: Vec<String> = covering
            .iter()
            .map(|pack| self.shell.catalog.label_for(&pack.id))
            .collect();

        if let Some(mapping) = mapping {
            for (index, entry) in mapping.entries.iter().enumerate() {
                let behavior = entry.behavior.clone();
                let mut switch_labels: Vec<String> = labels.clone();
                let current_in_covering = covering.iter().any(|pack| pack.id == behavior);
                let switch_selected = if current_in_covering {
                    covering.iter().position(|pack| pack.id == behavior)
                } else {
                    switch_labels.push(
                        action_editor::plugin_action_label(
                            self.shell.plugin_catalog.as_ref(),
                            &behavior,
                        )
                        .unwrap_or_else(|| self.shell.catalog.label_for(&behavior)),
                    );
                    Some(switch_labels.len() - 1)
                };
                let select_messages: Vec<Message> = (0..switch_labels.len())
                    .map(|i| Message::SaEntrySwitch {
                        match_type,
                        index,
                        selected: i,
                    })
                    .collect();
                let select_key = format!("sa.entry.{match_type}.{index}.behavior");
                let behavior_state = self.ui.select(
                    &select_key,
                    switch_labels.clone(),
                    switch_selected,
                    "切换行为…",
                    select_messages,
                    Some(Message::Noop),
                    window,
                    cx,
                );

                let no_value = self.shell.catalog.is_no_value(&behavior);
                let mut row = widgets::card()
                    .p(px(12.0))
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .child(widgets::pill(format!("{}", index + 1), true))
                            .child(
                                div().flex_1().min_w(px(0.0)).child(
                                    Select::new(&behavior_state)
                                        .large()
                                        .w_full()
                                        .placeholder("切换行为…"),
                                ),
                            )
                            .child(
                                widgets::icon_button(
                                    gpui_kit::SharedString::from(format!(
                                        "sa-entry-up-{match_type}-{index}"
                                    )),
                                    IconName::ArrowUp,
                                    "上移",
                                )
                                .disabled(index == 0)
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.dispatch(
                                            Message::SaEntryMove {
                                                match_type,
                                                index,
                                                delta: -1,
                                            },
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .child(
                                widgets::icon_button(
                                    gpui_kit::SharedString::from(format!(
                                        "sa-entry-down-{match_type}-{index}"
                                    )),
                                    IconName::ArrowDown,
                                    "下移",
                                )
                                .disabled(index + 1 >= mapping.entries.len())
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.dispatch(
                                            Message::SaEntryMove {
                                                match_type,
                                                index,
                                                delta: 1,
                                            },
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .child(
                                widgets::icon_button(
                                    gpui_kit::SharedString::from(format!(
                                        "sa-entry-del-{match_type}-{index}"
                                    )),
                                    IconName::X,
                                    "删除行为",
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.dispatch(
                                            Message::SaRemoveEntry { match_type, index },
                                            cx,
                                        );
                                    },
                                )),
                            ),
                    );

                if no_value {
                    row = row.child(widgets::caption(format!(
                        "{} · {}",
                        i18n::t("1013"),
                        i18n::t("1014")
                    )));
                } else {
                    let value_key = format!("sa.entry.{match_type}.{index}.value");
                    let value_state = self.ui.input(
                        &value_key,
                        entry.action_value.clone(),
                        i18n::t("1012").as_str(),
                        window,
                        cx,
                        move |text| Message::SaEntryValue {
                            match_type,
                            index,
                            value: text,
                        },
                    );
                    row = row.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(widgets::caption(i18n::t("1012")))
                            .child(Input::new(&value_state).large().w_full()),
                    );
                }
                let wd_key = format!("sa.entry.{match_type}.{index}.wd");
                let wd_state = self.ui.input(
                    &wd_key,
                    entry.working_dir.clone(),
                    "工作目录（可选）",
                    window,
                    cx,
                    move |text| Message::SaEntryWorkingDir {
                        match_type,
                        index,
                        value: text,
                    },
                );
                row = row.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(widgets::caption("工作目录"))
                        .child(Input::new(&wd_state).large().w_full()),
                );
                root = root.child(row);
            }
        } else {
            let has_dedicated =
                sa::has_dedicated_behavior_for(&self.shell.catalog, match_type, &match_value);
            let hint = if has_dedicated {
                i18n::t("2537")
            } else {
                format!("{}\n{}", i18n::t("2537"), i18n::t("2517"))
            };
            root = root.child(widgets::hint_bar(hint));
        }

        let selected = self.shell.sa_selected(match_type, covering.len());
        let first_unused = mapping.and_then(|mapping| {
            covering.iter().position(|pack| {
                !mapping
                    .entries
                    .iter()
                    .any(|entry| entry.behavior == pack.id)
            })
        });
        let effective_selected = selected.or(first_unused);
        let full = mapping
            .map(|mapping| mapping.entries.len() >= 9)
            .unwrap_or(false);
        let exhausted = mapping.is_some() && first_unused.is_none();
        let can_add = !full && !exhausted && !labels.is_empty();

        let select_messages: Vec<Message> = (0..labels.len())
            .map(|i| Message::SaSelectBehavior {
                match_type,
                selected: Some(i),
            })
            .collect();
        let select_key = format!("sa.add.{match_type}");
        let add_select = self.ui.select(
            &select_key,
            labels.clone(),
            effective_selected,
            "选择行为…",
            select_messages,
            Some(Message::SaSelectBehavior {
                match_type,
                selected: None,
            }),
            window,
            cx,
        );
        let mut add_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .w_full()
            .child(
                div().flex_1().min_w(px(0.0)).child(
                    Select::new(&add_select)
                        .large()
                        .w_full()
                        .placeholder("选择行为…"),
                ),
            )
            .child(
                widgets::primary_button(
                    cx,
                    gpui_kit::SharedString::from(format!("sa-add-behavior-{match_type}")),
                    i18n::t("1106"),
                )
                .icon(IconName::Plus)
                .h_11()
                .when(!can_add, |button| {
                    button
                        .bg(theme::chip())
                        .border_color(theme::line_soft())
                        .text_color(theme::muted())
                        .shadow(Vec::<gpui_kit::BoxShadow>::new())
                })
                .disabled(!can_add)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.dispatch(Message::SaAddBehavior { match_type }, cx);
                })),
            );
        if full {
            add_row = add_row.child(widgets::caption(i18n::t("1107")));
        } else if exhausted {
            add_row = add_row.child(widgets::caption(i18n::t("1119")));
        } else if labels.is_empty() {
            add_row = add_row.child(widgets::caption(i18n::t("2517")));
        }
        root = root.child(add_row);
        root.into_any_element()
    }
}
