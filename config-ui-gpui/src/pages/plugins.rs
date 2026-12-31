//! 插件页：页头操作 + 搜索过滤 + 单分组面板行列表 + 内联声明式设置面板。
//!
//! 行数据每次渲染即时派生（配置 + 目录快照），开关/删除/配置均走共享控制器消息；
//! 视觉为 Tern 式分组面板（无独立卡片边框、行间 hairline、36px 图标、紧凑开关、
//! 展开配置内联在行下方），保留旧页行为：过滤规则、分组逻辑、保存语义与三态分流。

use std::path::{Path, PathBuf};

use config_ui_reactor::app::{DialogResult, Message};
use config_ui_reactor::models::PluginSetting;
use config_ui_reactor::services::plugin_icon::IconSource;
use config_ui_reactor::services::plugins::{self, PluginCard};
use config_ui_reactor::services::{i18n, plugin_icon};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::component::select::Select;
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::SettingsWindow;
use crate::theme;
use crate::widgets;

/// 插件是否匹配当前搜索词（与旧页一致：空词放行，按显示名/描述做大小写不敏感子串匹配）。
fn plugin_matches_filter(card: &PluginCard, needle: &str) -> bool {
    let needle = needle.trim();
    if needle.is_empty() {
        return true;
    }
    let needle = needle.to_lowercase();
    let name = card.display_name().to_lowercase();
    let desc = card.description.to_lowercase();
    name.contains(&needle) || desc.contains(&needle)
}

/// 声明式设置项 → 分组标题（划词翻译一套键名前缀，其它插件无分组）。
fn plugin_setting_group(key: &str) -> Option<&'static str> {
    if key == "provider" {
        Some("服务选择")
    } else if key.starts_with("openai") {
        Some("AI 翻译（OpenAI 兼容）")
    } else if key.starts_with("baidu") {
        Some("百度翻译")
    } else if key.starts_with("caiyun") {
        Some("彩云小译")
    } else if key.starts_with("youdao") {
        Some("有道智云")
    } else if key == "targetLang" || key == "maxChars" || key == "timeoutMs" {
        Some("通用")
    } else {
        None
    }
}

/// QuickSwitch 设置项 → 分组标题（Listary V7 风格五节）。
fn quick_switch_setting_group(key: &str) -> Option<&'static str> {
    match key {
        "collectEnabled" => Some("收集"),
        "autoShow" | "overlayRows" | "overlayRowsCompact" => Some("浮层"),
        "autoJumpOpen" | "autoJumpSave" => Some("自动跳转"),
        "maxHistory" | "excludedPrefixes" | "favorites" => Some("历史与目录"),
        "pollIntervalMs" => Some("高级"),
        _ => None,
    }
}

fn setting_group_header(title: &str) -> Div {
    div()
        .w_full()
        .mt(px(8.0))
        .mb(px(2.0))
        .pt(px(4.0))
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::muted())
        .child(title.to_string())
}

/// 插件图标：SVG 以主题墨色单色渲染，位图原样显示；不套边框容器。
///
/// 只走 `plugin_icon::check` 的 `fs::metadata`（普通文件 + 非空 + 扩展名白名单），
/// 不在渲染线程读取图像内容。SVG 通过 GPUI `svg().external_path` 异步读取并作为
/// alpha mask 着色，因此插件自带的描边色不参与显示，深浅色主题自动使用可读的墨色。
fn plugin_icon_element(card: &PluginCard, plugins_dir: Option<&Path>) -> Div {
    let declaration = plugin_icon::select(
        card.icon.as_deref(),
        card.icon_dark.as_deref(),
        theme::is_dark(),
    );
    let path = match plugin_icon::resolve(plugins_dir, &card.id, declaration) {
        IconSource::Declared(path) if plugin_icon::check(&path).is_ok() => Some(path),
        _ => None,
    };
    if let Some(path) = path {
        let is_svg = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"));
        let glyph: AnyElement = if is_svg {
            svg()
                .external_path(path.to_string_lossy().into_owned())
                .w(px(36.0))
                .h(px(36.0))
                .text_color(theme::ink_soft())
                .into_any_element()
        } else {
            img(path).w(px(36.0)).h(px(36.0)).into_any_element()
        };
        return div()
            .w(px(36.0))
            .h(px(36.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .child(glyph);
    }
    let initial = card
        .display_name()
        .trim()
        .chars()
        .next()
        .and_then(|ch| ch.to_uppercase().next())
        .unwrap_or('?');
    div()
        .w(px(36.0))
        .h(px(36.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(18.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::accent_text())
        .child(initial.to_string())
}

fn empty_plugins_state() -> Div {
    div()
        .w_full()
        .p(px(20.0))
        .rounded(px(12.0))
        .bg(theme::layer())
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(widgets::heading(i18n::t("2429")))
        .child(widgets::caption(i18n::t("2430")))
}

impl SettingsWindow {
    #[allow(clippy::too_many_lines)]
    pub fn page_plugins(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(config) = self.shell.config.as_ref() else {
            return widgets::empty_state("配置未加载").into_any_element();
        };
        let catalog = self.shell.plugin_catalog.clone().unwrap_or_default();
        let cards = plugins::build_cards(config, &catalog);
        let plugins_dir: Option<PathBuf> = self
            .shell
            .data_root
            .as_deref()
            .map(|root| root.join("data").join("plugins"));

        let filter = self.shell.plugins_filter.clone();
        let status = self.shell.plugin_status.clone();
        let action_error = self.shell.plugins_action_error.clone();
        let load_error = self.shell.plugins_error.clone();
        let loading = self.shell.plugins_loading;
        let ps_open = self.shell.ps_open;
        let ps_id = self.shell.ps_id.clone();
        let ps_loading = self.shell.ps_loading;
        let ps_error = self.shell.ps_error.clone();
        let ps_rows = if ps_open {
            self.shell.ps_rows.clone()
        } else {
            Vec::new()
        };

        let mut page = div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .w_full()
            .max_w(px(820.0));

        // 页头：标题 + 市场/导入入口。
        let actions = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .flex_shrink_0()
            .child(
                widgets::secondary_button(("plugins-market", 0usize), i18n::t("2428"))
                    .icon(IconName::Store)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dispatch(Message::PluginsMarket, cx);
                    })),
            )
            .child(
                widgets::secondary_button(("plugins-import", 0usize), i18n::t("2427"))
                    .icon(IconName::Upload)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dispatch(Message::PluginImport, cx);
                    })),
            );
        page = page.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .w_full()
                .child(widgets::page_title(i18n::t("2418"), None))
                .child(actions),
        );

        // 搜索框：受控输入，输入即过滤。
        let search_state = self.ui.input(
            "plugins.search",
            filter.clone(),
            &i18n::t("2634"),
            window,
            cx,
            Message::PluginsFilter,
        );
        page = page.child(
            div().w_full().child(
                Input::new(&search_state)
                    .large()
                    .w_full()
                    .cleanable(true)
                    .prefix(
                        Icon::new(IconName::Search)
                            .small()
                            .text_color(theme::muted()),
                    ),
            ),
        );

        // 状态/告警横幅。
        if let Some(status) = status {
            page = page.child(widgets::banner(status, false));
        }
        if let Some(error) = action_error.clone() {
            page = page.child(widgets::banner(error, true));
        }
        if let Some(error) = load_error.clone() {
            let retry = widgets::secondary_button(("plugins-retry", 0usize), i18n::t("920"))
                .icon(IconName::RefreshCw)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.dispatch(Message::PluginsReload, cx);
                }));
            page = page.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .w_full()
                    .child(widgets::banner(error, true))
                    .child(div().flex().flex_row().child(retry)),
            );
        }

        // 插件列表：整页一个分组面板，插件逐行放置，行间 hairline；展开区留在行内。
        let mut list = widgets::card().p(px(4.0)).flex().flex_col().w_full();
        let mut visible_cards = 0usize;
        let mut first_visible = true;
        for (index, card) in cards.iter().enumerate() {
            if !plugin_matches_filter(card, &filter) {
                continue;
            }
            visible_cards += 1;
            let expanded = ps_open && ps_id.as_deref() == Some(card.id.as_str());
            let icon = plugin_icon_element(card, plugins_dir.as_deref());
            if !first_visible {
                list = list.child(widgets::divider());
            }
            first_visible = false;

            let toggle_id = card.id.clone();
            let card_is_builtin = card.is_builtin;
            let switch = widgets::toggle(("plugin-toggle", index), card.enabled).on_click(
                cx.listener(move |this, enabled: &bool, _window, cx| {
                    this.dispatch(
                        Message::PluginToggle {
                            id: toggle_id.clone(),
                            is_builtin: card_is_builtin,
                            enabled: *enabled,
                        },
                        cx,
                    );
                }),
            );
            let mut controls = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .flex_shrink_0()
                .child(switch);
            if card.can_delete {
                let delete_id = card.id.clone();
                controls = controls.child(
                    widgets::DangerIconButton::new(
                        ("plugin-delete", index),
                        IconName::X,
                        i18n::t("967"),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.dispatch(Message::PluginDelete(delete_id.clone()), cx);
                    })),
                );
            }

            let mut title_row = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .flex_1()
                .min_w(px(0.0))
                .child(
                    div()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(14.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::ink())
                        .child(card.display_name()),
                );
            let version = card.version_text();
            if !version.is_empty() {
                title_row = title_row.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(theme::muted())
                        .flex_shrink_0()
                        .child(version),
                );
            }
            if !card.is_builtin {
                title_row = title_row.child(widgets::pill(i18n::t("2421"), true).flex_shrink_0());
            }

            let mut info = div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .flex_1()
                .min_w(px(0.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(10.0))
                        .w_full()
                        .child(title_row)
                        .child(controls),
                );
            if !card.description.is_empty() {
                info = info.child(
                    div()
                        .text_size(px(12.0))
                        .line_height(px(18.5))
                        .text_color(theme::muted())
                        .child(card.description.clone()),
                );
            }
            let show_author = !card.author.is_empty() && card.author != "KeyFlux";
            // 展开入口：卡片左下角内嵌「箭头 + 文字」，无按钮边框；作者信息保留在右侧。
            let mut footer = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .w_full()
                .pt(px(2.0));
            if card.can_configure {
                let configure_id = card.id.clone();
                let label = if expanded {
                    "收起配置"
                } else {
                    "展开配置"
                };
                let arrow = if expanded {
                    IconName::ChevronUp
                } else {
                    IconName::ChevronDown
                };
                footer = footer.child(
                    div()
                        .id(("plugin-configure", index))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(4.0))
                        .h(px(28.0))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.dispatch(Message::PluginConfigure(configure_id.clone()), cx);
                        }))
                        .child(Icon::new(arrow).small().text_color(theme::muted()))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(theme::muted())
                                .child(label),
                        ),
                );
            }
            if show_author {
                if card.can_configure {
                    footer = footer.child(div().flex_1());
                }
                footer = footer.child(widgets::caption(card.author.clone()));
            }

            let body = div()
                .flex()
                .flex_row()
                .items_start()
                .gap(px(14.0))
                .w_full()
                .child(icon)
                .child(info);

            let mut card_el = div()
                .px(px(16.0))
                .py(px(12.0))
                .flex()
                .flex_col()
                .gap(px(10.0))
                .w_full()
                .rounded(px(8.0))
                .when(expanded, |el| el.bg(theme::layer()))
                .child(body);
            if card.can_configure || show_author {
                card_el = card_el.child(footer);
            }
            if expanded {
                let panel = self.plugin_settings_panel(
                    &card.id,
                    index,
                    &ps_rows,
                    ps_loading,
                    ps_error.as_deref(),
                    window,
                    cx,
                );
                card_el = card_el.child(widgets::divider()).child(panel);
            }
            list = list.child(card_el);
        }
        if visible_cards > 0 {
            page = page.child(list);
        }

        // 列表三态：加载 / 空态 / 搜索无结果。
        if loading {
            page = page.child(widgets::empty_state(i18n::t("2439")));
        } else if load_error.is_none()
            && action_error.is_none()
            && plugins::show_empty_state(false, None, &cards)
        {
            page = page.child(empty_plugins_state());
        } else if visible_cards == 0 && !filter.trim().is_empty() {
            page = page.child(widgets::empty_state("没有匹配的插件"));
        }

        // 页尾说明（保留旧页两行文案）。
        page = page.child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .pt(px(2.0))
                .w_full()
                .child(widgets::caption(i18n::t("2425")))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(theme::accent_text())
                        .child(i18n::t("2426")),
                ),
        );

        widgets::page_root().child(page).into_any_element()
    }

    /// 插件卡内联展开区：错误/加载/空态 + 按旧分组逻辑排列的设置行 + 保存按钮。
    #[allow(clippy::too_many_arguments)]
    fn plugin_settings_panel(
        &mut self,
        plugin_id: &str,
        card_index: usize,
        rows: &[(PluginSetting, String)],
        loading: bool,
        error: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_quick_switch = plugin_id == "quick_switch";
        let mut order: Vec<usize> = (0..rows.len()).collect();
        if is_quick_switch {
            const GROUP_ORDER: [&str; 5] = ["收集", "浮层", "自动跳转", "历史与目录", "高级"];
            let rank = |key: &str| -> usize {
                quick_switch_setting_group(key)
                    .and_then(|group| GROUP_ORDER.iter().position(|x| *x == group))
                    .unwrap_or(GROUP_ORDER.len())
            };
            order.sort_by_key(|index| rank(&rows[*index].0.key));
        }

        let mut panel = div().flex().flex_col().w_full().gap(px(0.0));
        if let Some(error) = error {
            panel = panel.child(widgets::banner(error.to_string(), true).mb(px(6.0)));
        }
        if loading {
            panel = panel.child(widgets::caption(i18n::t("2439")).py(px(8.0)));
        } else if rows.is_empty() {
            panel = panel.child(widgets::caption(i18n::t("2586")).py(px(8.0)));
        }

        let mut last_group: Option<&'static str> = None;
        let mut last_was_row = false;
        for index in order {
            let (setting, value) = &rows[index];
            let group = if is_quick_switch {
                quick_switch_setting_group(&setting.key)
            } else {
                plugin_setting_group(&setting.key)
            };
            if group != last_group {
                if let Some(title) = group {
                    panel = panel.child(setting_group_header(title));
                }
                last_group = group;
                last_was_row = false;
            }
            if last_was_row {
                panel = panel.child(widgets::divider());
            }
            panel =
                panel.child(self.plugin_setting_row(plugin_id, index, setting, value, window, cx));
            last_was_row = true;
        }

        let save = widgets::secondary_button(("ps-save", card_index), i18n::t("610"))
            .icon(IconName::Check)
            .on_click(cx.listener(|this, _, _, cx| {
                this.dispatch(Message::PsClosed(DialogResult::Primary), cx);
            }));
        panel = panel.child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .justify_end()
                .pt(px(10.0))
                .child(save),
        );
        panel.into_any_element()
    }

    /// 单个声明式设置行：按类型分流到开关 / 下拉 / 多行文本框 / 输入框（文件附带选择按钮）。
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn plugin_setting_row(
        &mut self,
        plugin_id: &str,
        index: usize,
        setting: &PluginSetting,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = plugins::setting_label(setting);
        let hint = {
            let hint = plugins::setting_hint(setting);
            let range = plugins::range_hint(setting);
            match (hint.is_empty(), range.is_empty()) {
                (false, false) => Some(format!("{hint} · {range}")),
                (false, true) => Some(hint),
                (true, false) => Some(range),
                (true, true) => None,
            }
        };

        if plugins::is_bool(setting) {
            let checked = plugins::bool_value(value);
            let toggle = widgets::toggle(("ps-bool", index), checked).on_click(cx.listener(
                move |this, on: &bool, _window, cx| {
                    this.dispatch(
                        Message::PsValue(index, if *on { "true" } else { "false" }.to_string()),
                        cx,
                    );
                },
            ));
            return widgets::setting_row(label, hint, toggle).into_any_element();
        }

        if plugins::is_select(setting) {
            let options = plugins::select_options(setting);
            let labels: Vec<String> = options.iter().map(|(_, text)| text.clone()).collect();
            let messages: Vec<Message> = options
                .iter()
                .map(|(landed, _)| Message::PsValue(index, landed.clone()))
                .collect();
            let selected = Some(plugins::select_index(setting, value));
            let key = format!("ps.select.{plugin_id}.{index}");
            let state = self
                .ui
                .select(&key, labels, selected, "", messages, None, window, cx);
            let control = Select::new(&state)
                .large()
                .w(px(280.0))
                .placeholder("选择…");
            return widgets::setting_row(label, hint, control).into_any_element();
        }

        if plugins::is_multiline(setting) {
            let key = format!("ps.textarea.{plugin_id}.{index}");
            let state = self
                .ui
                .textarea(&key, value.to_string(), "", window, cx, move |text| {
                    Message::PsValue(index, text)
                });
            let mut column = div().flex().flex_col().gap(px(4.0)).w_full().py(px(6.0));
            if !label.is_empty() {
                column = column.child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::ink())
                        .child(label),
                );
            }
            if let Some(hint) = hint {
                column = column.child(widgets::caption(hint));
            }
            column = column.child(Textarea::new(&state).w_full().h(px(96.0)));
            return column.into_any_element();
        }

        let key = format!("ps.input.{plugin_id}.{index}");
        let state = self
            .ui
            .input(&key, value.to_string(), "", window, cx, move |text| {
                Message::PsValue(index, text)
            });
        let control: AnyElement = if plugins::is_file(setting) {
            let input = Input::new(&state).large().w(px(212.0));
            let pick = widgets::secondary_button(("ps-pick", index), i18n::t("2583"))
                .icon(IconName::FolderOpen)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.dispatch(Message::PsPickFile(index), cx);
                }));
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(input)
                .child(pick)
                .into_any_element()
        } else {
            Input::new(&state).large().w(px(280.0)).into_any_element()
        };

        let mut wrapper = div()
            .flex()
            .flex_col()
            .w_full()
            .child(widgets::setting_row(label, hint, control));
        if plugins::is_char(setting) && (value.is_empty() || value == " ") {
            wrapper = wrapper.child(
                div()
                    .pb(px(4.0))
                    .text_size(px(11.5))
                    .text_color(theme::success())
                    .child(i18n::t("2587")),
            );
        }
        wrapper.into_any_element()
    }
}
