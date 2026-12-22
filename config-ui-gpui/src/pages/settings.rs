//! 选项页：8 个手风琴分区（其他设置 / 程序分组 / 自定义热键 / 鼠标 / 滚轮 /
//! 键盘布局 / 触发延时 / 命令框皮肤）。
//!
//! 复用共享控制器的消息与字段绑定：`Message::SettingsSection` / `StartupToggle` /
//! `ThemePreferenceChanged` / `OpenEngineLog` / `Opt(OptEdit::*)`，
//! 一次只展开一个分区。

use config_ui_reactor::app::{Message, OptEdit};
use config_ui_reactor::services::i18n;
use config_ui_reactor::services::settings as settings_service;
use config_ui_reactor::services::settings::SkinFieldKind;
use config_ui_reactor::services::ui_prefs::ThemePreference;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::component::select::Select;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::SettingsWindow;
use crate::theme;
use crate::widgets;

impl SettingsWindow {
    pub fn page_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.shell.config.is_none() {
            return widgets::empty_state("配置未加载").into_any_element();
        }

        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .w_full()
            .max_w(px(920.0))
            .child(widgets::page_title(
                i18n::t("2581"),
                Some("调整 KeyFlux 的操作、界面与命令框设置".to_string()),
            ));

        if let Some(notice) = self.shell.settings_notice.clone() {
            body = body.child(widgets::banner(notice, true));
        }

        // 分区顺序对齐旧 SettingsPageView / 旧 SettingsPageView.axaml：
        // 其他设置 / 程序分组 / 自定义热键 / 鼠标参数 / 滚轮 / 键盘布局 / 触发延时 / 命令框皮肤。
        body = body.child(
            self.settings_section("other", "505", window, cx, |this, window, cx| {
                this.settings_section_other(window, cx)
            }),
        );
        body =
            body.child(
                self.settings_section("groups", "601", window, cx, |this, window, cx| {
                    this.settings_section_groups(window, cx)
                }),
            );
        body = body.child(self.settings_section(
            "customhotkeys",
            "1116",
            window,
            cx,
            |this, window, cx| this.settings_section_custom_hotkeys(window, cx),
        ));
        body = body.child(
            self.settings_section("mouse", "701", window, cx, |this, window, cx| {
                this.settings_section_mouse(window, cx)
            }),
        );
        body =
            body.child(
                self.settings_section("scroll", "712", window, cx, |this, window, cx| {
                    this.settings_section_scroll(window, cx)
                }),
            );
        body =
            body.child(
                self.settings_section("layout", "721", window, cx, |this, window, cx| {
                    this.settings_section_layout(window, cx)
                }),
            );
        body = body.child(
            self.settings_section("delay", "761", window, cx, |this, window, cx| {
                this.settings_section_delay(window, cx)
            }),
        );
        body = body.child(
            self.settings_section("skin", "741", window, cx, |this, window, cx| {
                this.settings_section_skin(window, cx)
            }),
        );

        div()
            .id("settings-page-scroll")
            .size_full()
            .overflow_y_scroll()
            .px(px(28.0))
            .py(px(24.0))
            .child(body)
            .into_any_element()
    }

    /// 手风琴分区卡：整行折叠头 + 展开时才构建内容（一次只展开一张）。
    fn settings_section(
        &mut self,
        id: &'static str,
        title_key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
        body: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) -> AnyElement,
    ) -> AnyElement {
        let open = self.shell.settings_open == Some(id);
        let title = i18n::t(title_key);
        let header_id = SharedString::from(format!("settings-section-header-{id}"));
        let header = div()
            .id(header_id)
            .w_full()
            .min_h(px(48.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .px(px(14.0))
            .py(px(10.0))
            .cursor_pointer()
            .hover(|style| style.bg(theme::layer()))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.dispatch(Message::SettingsSection(id), cx);
            }))
            .child(
                Icon::new(if open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .small()
                .text_color(if open {
                    theme::accent()
                } else {
                    theme::muted()
                }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_size(px(15.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if open {
                        theme::ink()
                    } else {
                        theme::ink_soft()
                    })
                    .child(title),
            );

        let mut card = div()
            .w_full()
            .flex()
            .flex_col()
            .bg(theme::card_bg())
            .border_1()
            .border_color(theme::line())
            .rounded(px(12.0))
            .overflow_hidden()
            .child(header);

        if open {
            let content = body(self, window, cx);
            card = card.child(widgets::divider()).child(
                div()
                    .w_full()
                    .px(px(16.0))
                    .py(px(10.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(content),
            );
        }

        card.into_any_element()
    }

    /// 统一宽度的文本输入框（Large 档 ≈36px 高 / 13px 字，与按钮同高；经 UiState 缓存，受控值随 config 同步）。
    #[allow(clippy::too_many_arguments)]
    fn settings_input(
        &mut self,
        key: impl Into<String>,
        value: impl Into<String>,
        placeholder: &str,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
        on_change: impl Fn(String) -> Message + 'static,
    ) -> AnyElement {
        let key = key.into();
        let state = self
            .ui
            .input(&key, value, placeholder, window, cx, on_change);
        Input::new(&state).large().w(px(width)).into_any_element()
    }

    /// 505 其他设置：开机自启 / 隐藏矩阵 / 界面主题 / B 站链接关联 / 引擎日志。
    fn settings_section_other(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (startup, hide_matrix) = match self.shell.config.as_ref() {
            Some(config) => (config.options.startup, config.options.hide_matrix),
            None => (false, false),
        };

        let startup_control = widgets::toggle("settings-startup", startup).on_change(cx.listener(
            |this, checked: &bool, _, cx| {
                this.dispatch(Message::StartupToggle(*checked), cx);
            },
        ));
        let startup_row = widgets::setting_row(i18n::t("506"), None, startup_control);

        let hide_matrix_control = widgets::checkbox("settings-hide-matrix", hide_matrix, "")
            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                this.dispatch(Message::Opt(OptEdit::HideMatrix(*checked)), cx);
            }));
        let hide_matrix_row = widgets::setting_row(i18n::t("902"), None, hide_matrix_control);

        let theme_row = self.theme_preference_row(window, cx);
        let bilibili_row = self.bilibili_protocol_row(cx);

        // 引擎可观测性入口：路径是产物字面量（非文案），不占 i18n 键。
        let log_row = widgets::setting_row(
            i18n::t("2600"),
            Some("logs\\engine_error.log".to_string()),
            widgets::secondary_button("settings-open-engine-log", i18n::t("2601"))
                .icon(IconName::FileText)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.dispatch(Message::OpenEngineLog, cx);
                })),
        );

        settings_rows(vec![
            startup_row,
            hide_matrix_row,
            theme_row,
            bilibili_row,
            log_row,
        ])
    }

    /// B 站链接（`bilibili://`）协议关联行：显示当前关联状态并允许关联 / 取消关联。
    fn bilibili_protocol_row(&mut self, cx: &mut Context<Self>) -> Div {
        let status = self.shell.bilibili_protocol.as_ref();
        let loading = self.shell.bilibili_protocol_loading;
        let hint = match status {
            None if loading => "正在检测…".to_string(),
            None => "尚未检测".to_string(),
            Some(status) if status.registered && status.is_pili_plus => {
                format!("{}：{}", i18n::t("2650"), status.exe)
            }
            Some(status) if status.registered => {
                format!("{}：{}", i18n::t("2651"), status.command)
            }
            Some(_) => format!(
                "{}（未关联时 KeyFlux 仍会直接启动本机 PiliPlus，未安装则回退默认浏览器）",
                i18n::t("2649")
            ),
        };
        let associated = status.is_some_and(|status| status.registered && status.is_pili_plus);
        let button = if associated {
            widgets::secondary_button("settings-protocol-toggle", i18n::t("2648"))
                .disabled(loading)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.dispatch(Message::BilibiliProtocolUnregister, cx);
                }))
        } else {
            widgets::secondary_button("settings-protocol-toggle", i18n::t("2647"))
                .disabled(loading)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.dispatch(Message::BilibiliProtocolRegister, cx);
                }))
        };
        widgets::setting_row(i18n::t("2646"), Some(hint), button)
    }

    /// 选项页「界面主题」行：浅色 / 深色 / 跟随系统（选中即预览，保存配置后落盘）。
    fn theme_preference_row(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let theme_selected = match self.shell.theme_preference {
            ThemePreference::Light => 0,
            ThemePreference::Dark => 1,
            ThemePreference::System => 2,
        };
        let theme_state = self.ui.select(
            "settings-theme",
            vec![i18n::t("2638"), i18n::t("2639"), i18n::t("2640")],
            Some(theme_selected),
            "",
            vec![
                Message::ThemePreferenceChanged(ThemePreference::Light),
                Message::ThemePreferenceChanged(ThemePreference::Dark),
                Message::ThemePreferenceChanged(ThemePreference::System),
            ],
            Some(Message::ThemePreferenceChanged(ThemePreference::System)),
            window,
            cx,
        );
        widgets::setting_row(
            i18n::t("2637"),
            None,
            Select::new(&theme_state)
                .large()
                .w(px(160.0))
                .placeholder("选择主题"),
        )
    }

    /// 601 编辑程序分组（哨兵 Exclude/Global 不进编辑器）。
    #[allow(clippy::too_many_lines)]
    fn settings_section_groups(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let groups: Vec<(String, String, usize)> = self
            .shell
            .config
            .as_ref()
            .map(|config| {
                config
                    .options
                    .window_groups
                    .iter()
                    .filter(|group| group.id > 0)
                    .map(|group| {
                        (
                            group.name.clone(),
                            group.value.clone(),
                            group.condition_type.saturating_sub(1).min(3) as usize,
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let condition_labels: Vec<String> = ["605", "606", "607", "608"]
            .iter()
            .map(|key| i18n::t(key))
            .collect();

        let mut rows = div().flex().flex_col().gap(px(6.0)).w_full();
        for (row, (name, value, condition)) in groups.iter().enumerate() {
            let name_state = self.ui.input(
                &format!("settings-group-name-{row}"),
                name.clone(),
                "组名",
                window,
                cx,
                move |value| Message::Opt(OptEdit::GroupName(row, value)),
            );
            let value_state = self.ui.input(
                &format!("settings-group-value-{row}"),
                value.clone(),
                "窗口标识符 (ahk_exe / ahk_class / 标题)",
                window,
                cx,
                move |value| Message::Opt(OptEdit::GroupValue(row, value)),
            );
            let condition_messages: Vec<Message> = (0..4)
                .map(|index| Message::Opt(OptEdit::GroupCondition(row, index)))
                .collect();
            let condition_state = self.ui.select(
                &format!("settings-group-condition-{row}"),
                condition_labels.clone(),
                Some(*condition),
                "",
                condition_messages,
                Some(Message::Opt(OptEdit::GroupCondition(row, 0))),
                window,
                cx,
            );

            rows = rows.child(
                div()
                    .id(SharedString::from(format!("settings-group-row-{row}")))
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(Input::new(&name_state).large().w_full()),
                    )
                    .child(
                        div().w(px(120.0)).child(
                            Select::new(&condition_state)
                                .large()
                                .w_full()
                                .placeholder("选择条件"),
                        ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(Input::new(&value_state).large().w_full()),
                    )
                    .child(
                        widgets::icon_button(
                            SharedString::from(format!("settings-group-remove-{row}")),
                            IconName::Trash,
                            "删除分组",
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.dispatch(Message::Opt(OptEdit::GroupRemove(row)), cx);
                        })),
                    ),
            );
        }

        let add_button = widgets::secondary_button("settings-group-add", i18n::t("609"))
            .icon(IconName::Plus)
            .h_11()
            .w(px(170.0))
            .on_click(cx.listener(|this, _, _, cx| {
                this.dispatch(Message::Opt(OptEdit::GroupAdd), cx);
            }));

        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .w_full()
            .when(!groups.is_empty(), |this| this.child(rows))
            .child(add_button)
            .child(widgets::hint_bar(i18n::t("612")))
            .into_any_element()
    }

    /// 1116 自定义热键：热键内联编辑 + 功能按钮（打开动作编辑）+ 删除 + 新建。
    #[allow(clippy::too_many_lines)]
    fn settings_section_custom_hotkeys(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rows: Vec<(String, String)> = self
            .shell
            .config
            .as_ref()
            .and_then(|config| config.keymaps.iter().find(|keymap| keymap.id == 1))
            .map(|keymap| {
                keymap
                    .hotkeys
                    .iter()
                    .map(|(hotkey, actions)| {
                        let function = actions
                            .iter()
                            .find(|action| !action.comment.is_empty())
                            .map(|action| i18n::t(&action.comment))
                            .unwrap_or_default();
                        (hotkey.clone(), function)
                    })
                    .collect()
            })
            .unwrap_or_default();

        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .w_full()
            .child(div().w(px(170.0)).child(widgets::caption(i18n::t("404"))))
            .child(div().w(px(220.0)).child(widgets::caption(i18n::t("1117"))))
            .child(div().w(px(28.0)));

        let mut list = div().flex().flex_col().gap(px(6.0)).w_full().child(header);
        if rows.is_empty() {
            list = list.child(widgets::caption("暂无自定义热键，点击下方「新建」添加。"));
        }
        for (row, (hotkey, function)) in rows.iter().enumerate() {
            let state = self.ui.input(
                &format!("settings-hotkey-{row}"),
                hotkey.clone(),
                "例如 ctrl+alt+f1",
                window,
                cx,
                move |value| Message::Opt(OptEdit::CustomHotkey(row, value)),
            );
            let function_label = if function.is_empty() {
                "-".to_string()
            } else {
                function.clone()
            };
            let function_button = widgets::secondary_button(
                SharedString::from(format!("settings-hotkey-function-{row}")),
                function_label,
            )
            .h_11()
            .w(px(220.0))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.dispatch(Message::CustomHotkeyEdit(row), cx);
            }));
            let delete_button = widgets::icon_button(
                SharedString::from(format!("settings-hotkey-remove-{row}")),
                IconName::Trash,
                "删除热键",
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.dispatch(Message::Opt(OptEdit::CustomHotkeyRemove(row)), cx);
            }));

            list = list.child(
                div()
                    .id(SharedString::from(format!("settings-hotkey-row-{row}")))
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .w(px(170.0))
                            .child(Input::new(&state).large().w_full()),
                    )
                    .child(function_button)
                    .child(delete_button),
            );
        }

        let add_button = widgets::secondary_button("settings-hotkey-add", i18n::t("1118"))
            .icon(IconName::Plus)
            .h_11()
            .w(px(170.0))
            .on_click(cx.listener(|this, _, _, cx| {
                this.dispatch(Message::Opt(OptEdit::CustomHotkeyAdd), cx);
            }));

        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .w_full()
            .child(list)
            .child(add_button)
            .into_any_element()
    }

    /// 701 修改鼠标参数（9 字段：7 个字符串型数值 + 2 个勾选）。
    #[allow(clippy::too_many_lines)]
    fn settings_section_mouse(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mouse = self
            .shell
            .config
            .as_ref()
            .map(|config| config.options.mouse.clone())
            .unwrap_or_default();

        let mut rows: Vec<Div> = Vec::new();
        rows.push(widgets::setting_row(
            i18n::t("703"),
            None,
            self.settings_input(
                "settings-mouse-delay1",
                mouse.delay1.clone(),
                "",
                200.0,
                window,
                cx,
                |value| Message::Opt(OptEdit::MouseDelay1(value)),
            ),
        ));
        rows.push(widgets::setting_row(
            i18n::t("704"),
            None,
            self.settings_input(
                "settings-mouse-delay2",
                mouse.delay2.clone(),
                "",
                200.0,
                window,
                cx,
                |value| Message::Opt(OptEdit::MouseDelay2(value)),
            ),
        ));
        rows.push(widgets::setting_row(
            i18n::t("705"),
            None,
            self.settings_input(
                "settings-mouse-fast-single",
                mouse.fast_single.clone(),
                "",
                200.0,
                window,
                cx,
                |value| Message::Opt(OptEdit::MouseFastSingle(value)),
            ),
        ));
        rows.push(widgets::setting_row(
            i18n::t("706"),
            None,
            self.settings_input(
                "settings-mouse-fast-repeat",
                mouse.fast_repeat.clone(),
                "",
                200.0,
                window,
                cx,
                |value| Message::Opt(OptEdit::MouseFastRepeat(value)),
            ),
        ));
        rows.push(widgets::setting_row(
            i18n::t("707"),
            None,
            self.settings_input(
                "settings-mouse-slow-single",
                mouse.slow_single.clone(),
                "",
                200.0,
                window,
                cx,
                |value| Message::Opt(OptEdit::MouseSlowSingle(value)),
            ),
        ));
        rows.push(widgets::setting_row(
            i18n::t("708"),
            None,
            self.settings_input(
                "settings-mouse-slow-repeat",
                mouse.slow_repeat.clone(),
                "",
                200.0,
                window,
                cx,
                |value| Message::Opt(OptEdit::MouseSlowRepeat(value)),
            ),
        ));
        rows.push(widgets::setting_row(
            i18n::t("709"),
            None,
            self.settings_input(
                "settings-mouse-tip-symbol",
                mouse.tip_symbol.clone(),
                "",
                200.0,
                window,
                cx,
                |value| Message::Opt(OptEdit::MouseTipSymbol(value)),
            ),
        ));
        rows.push(widgets::setting_row(
            i18n::t("710"),
            None,
            widgets::checkbox("settings-mouse-show-tip", mouse.show_tip, "").on_change(
                cx.listener(|this, checked: &bool, _, cx| {
                    this.dispatch(Message::Opt(OptEdit::MouseShowTip(*checked)), cx);
                }),
            ),
        ));
        rows.push(widgets::setting_row(
            i18n::t("711"),
            None,
            widgets::checkbox("settings-mouse-keep-mode", mouse.keep_mouse_mode, "").on_change(
                cx.listener(|this, checked: &bool, _, cx| {
                    this.dispatch(Message::Opt(OptEdit::MouseKeepMode(*checked)), cx);
                }),
            ),
        ));

        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .w_full()
            .child(widgets::hint_bar(i18n::t("702")))
            .child(settings_rows(rows))
            .into_any_element()
    }

    /// 712 滚轮相关参数（3 字段，宽标签 + 定宽窄输入框）。
    fn settings_section_scroll(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let scroll = self
            .shell
            .config
            .as_ref()
            .map(|config| config.options.scroll.clone())
            .unwrap_or_default();
        let rows = vec![
            widgets::setting_row(
                i18n::t("713"),
                None,
                self.settings_input(
                    "settings-scroll-delay1",
                    scroll.delay1.clone(),
                    "",
                    150.0,
                    window,
                    cx,
                    |value| Message::Opt(OptEdit::ScrollDelay1(value)),
                ),
            ),
            widgets::setting_row(
                i18n::t("714"),
                None,
                self.settings_input(
                    "settings-scroll-delay2",
                    scroll.delay2.clone(),
                    "",
                    150.0,
                    window,
                    cx,
                    |value| Message::Opt(OptEdit::ScrollDelay2(value)),
                ),
            ),
            widgets::setting_row(
                i18n::t("715"),
                None,
                self.settings_input(
                    "settings-scroll-once-line",
                    scroll.once_line_count.clone(),
                    "",
                    150.0,
                    window,
                    cx,
                    |value| Message::Opt(OptEdit::ScrollOnceLine(value)),
                ),
            ),
        ];
        settings_rows(rows)
    }

    /// 721 修改键盘布局：多行文本 + 四个预设按钮。
    fn settings_section_layout(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let layout = self
            .shell
            .config
            .as_ref()
            .map(|config| config.options.keyboard_layout.clone())
            .unwrap_or_default();
        let state = self.ui.textarea(
            "settings-keyboard-layout",
            layout,
            "",
            window,
            cx,
            |value| Message::Opt(OptEdit::KeyboardLayoutSet(value)),
        );

        let presets = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(
                widgets::secondary_button("settings-layout-default", i18n::t("723")).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.dispatch(Message::Opt(OptEdit::LayoutPreset("0")), cx);
                    }),
                ),
            )
            .child(
                widgets::secondary_button("settings-layout-74", i18n::t("724")).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.dispatch(Message::Opt(OptEdit::LayoutPreset("74")), cx);
                    }),
                ),
            )
            .child(
                widgets::secondary_button("settings-layout-104", i18n::t("725")).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.dispatch(Message::Opt(OptEdit::LayoutPreset("104")), cx);
                    }),
                ),
            )
            .child(
                widgets::secondary_button("settings-layout-mouse-buttons", i18n::t("726"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dispatch(Message::Opt(OptEdit::LayoutPreset("1")), cx);
                    })),
            );

        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .w_full()
            .child(widgets::hint_bar(i18n::t("722")))
            // 布局图文本比默认 Small 档（11.375 DIP）大一档：14 DIP 字 + 18 DIP 行高。
            .child(
                Textarea::new(&state)
                    .small()
                    .text_size(px(14.0))
                    .line_height(px(18.0))
                    .w_full()
                    .h(px(180.0)),
            )
            .child(presets)
            .into_any_element()
    }

    /// 761 设置触发延时：方案下拉 + 毫秒数 + 提示。
    fn settings_section_delay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (schemes, selected_index, delay) = match self.shell.config.as_ref() {
            Some(config) => {
                let schemes: Vec<String> = config
                    .keymaps
                    .iter()
                    .filter(|keymap| keymap.id > 4)
                    .map(|keymap| keymap.name.clone())
                    .collect();
                let index = self.shell.delay_scheme.min(schemes.len().saturating_sub(1));
                let delay = config
                    .keymaps
                    .iter()
                    .filter(|keymap| keymap.id > 4)
                    .nth(index)
                    .map(|keymap| keymap.delay.to_string())
                    .unwrap_or_default();
                (schemes, index, delay)
            }
            None => (Vec::new(), 0, String::new()),
        };
        let selected = if schemes.is_empty() {
            None
        } else {
            Some(selected_index)
        };
        let scheme_messages: Vec<Message> = (0..schemes.len()).map(Message::DelayScheme).collect();
        let scheme_state = self.ui.select(
            "settings-delay-scheme",
            schemes,
            selected,
            "",
            scheme_messages,
            Some(Message::DelayScheme(0)),
            window,
            cx,
        );
        let delay_input = self.settings_input(
            format!("settings-delay-value-{selected_index}"),
            delay,
            "",
            150.0,
            window,
            cx,
            move |value| Message::Opt(OptEdit::SchemeDelay(selected_index, value)),
        );

        let rows = vec![
            widgets::setting_row(
                i18n::t("915"),
                None,
                Select::new(&scheme_state)
                    .large()
                    .w(px(220.0))
                    .placeholder("选择方案"),
            ),
            widgets::setting_row(i18n::t("762"), None, delay_input),
        ];

        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .w_full()
            .child(settings_rows(rows))
            .child(widgets::hint_bar(i18n::t("763")))
            .into_any_element()
    }

    /// 741 命令框皮肤（18 字段；颜色字段带色块预览）。
    fn settings_section_skin(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let skin = self
            .shell
            .config
            .as_ref()
            .map(|config| config.options.command_input_skin.clone())
            .unwrap_or_default();
        let mut rows: Vec<Div> = Vec::new();
        for (index, field) in settings_service::SKIN_FIELDS.iter().enumerate() {
            let value = settings_service::skin_get(&skin, field.key)
                .unwrap_or("")
                .to_string();
            let placeholder = match field.kind {
                SkinFieldKind::Color => "#RRGGBB",
                SkinFieldKind::Number => "0",
            };
            let input = self.settings_input(
                format!("settings-skin-{}", field.key),
                value.clone(),
                placeholder,
                180.0,
                window,
                cx,
                move |value| Message::Opt(OptEdit::Skin(index, value)),
            );
            let control: AnyElement = if field.kind == SkinFieldKind::Color {
                let swatch = match parse_hex_color(&value) {
                    Some(hex) => div()
                        .w(px(16.0))
                        .h(px(16.0))
                        .rounded(px(4.0))
                        .bg(rgb(hex))
                        .border_1()
                        .border_color(theme::line())
                        .into_any_element(),
                    None => div()
                        .w(px(16.0))
                        .h(px(16.0))
                        .rounded(px(4.0))
                        .bg(theme::layer())
                        .border_1()
                        .border_color(theme::line())
                        .into_any_element(),
                };
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(swatch)
                    .child(input)
                    .into_any_element()
            } else {
                input
            };
            rows.push(widgets::setting_row(
                i18n::t(field.label_key),
                None,
                control,
            ));
        }
        settings_rows(rows)
    }
}

/// 行列表：行间插入细分隔线，形成现代设置卡片的整齐节奏。
fn settings_rows(rows: Vec<Div>) -> AnyElement {
    let mut list = div().flex().flex_col().w_full();
    for (index, row) in rows.into_iter().enumerate() {
        if index > 0 {
            list = list.child(widgets::divider());
        }
        list = list.child(row);
    }
    list.into_any_element()
}

/// 解析 `#RRGGBB` 颜色（仅用于颜色预览色块）。
fn parse_hex_color(value: &str) -> Option<u32> {
    let trimmed = value.trim();
    let hex = trimmed.strip_prefix('#')?;
    if hex.len() != 6 || !hex.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(hex, 16).ok()
}
