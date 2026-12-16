//! `app::pages::plugins` —— 插件页：内置 QuickSwitch 卡 + 用户插件卡 + zip 导入 + 市场入口。
//!
//! 2026-10-08 自 `app/views.rs` 的 `impl Shell` 逐字搬移（模块化审查 #4）；
//! 可见性 `pub(super)` -> `pub(in crate::app)`，方法体未改。

use super::super::*;

impl Shell {
    /// 插件是否匹配当前搜索词（2026-12-14，对齐 Flow 的插件过滤）。
    ///
    /// 匹配显示名与描述，**大小写不敏感的子串**。Flow 用 FuzzySearch
    /// （`SettingsPanePluginsViewModel.cs:153`），但 KeyFlux 面板没有模糊匹配
    /// 服务；对「按名字找插件」这个场景，子串匹配行为可预测且够用。
    ///
    /// 空搜索词一律返回 `true`（不过滤）。
    fn plugin_matches_filter(card: &plugins::PluginCard, english: bool, needle: &str) -> bool {
        let needle = needle.trim();
        if needle.is_empty() {
            return true;
        }
        let needle = needle.to_lowercase();
        let name = card.display_name(english).to_lowercase();
        let desc = card.description.to_lowercase();
        name.contains(&needle) || desc.contains(&needle)
    }

    /// 设置项 → 分组标题（`None` = 不单独成节）。
    /// 设置项 → 分组标题（`None` = 不单独成节）。
    ///
    /// 声明式设置协议没有分组字段（`PluginSetting` 只有 key/label/hint/type），
    /// 所以分组只能从键名前缀推。这里只覆盖划词翻译这一套命名，其它插件的
    /// 键名不匹配任何前缀 ⇒ 全部归入「无分组」，渲染与改动前完全一致。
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

    /// QuickSwitch 设置项 → 分组标题（Listary V7 风格的分节）。
    ///
    /// 只对 `quick_switch` 卡片生效；其它插件仍走 [`Self::plugin_setting_group`]。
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

    /// 插件设置的内联展开区（2026-12-14）。
    ///
    /// 只有「`ps_open` 且 `ps_id` 等于本卡 id」时才返回内容，否则 `None`（卡片不展开）。
    /// 形态对齐 Flow Launcher 的 `Expander.Content`：设置行直接排在卡片内部下方，
    /// 不再弹 ContentDialog。
    ///
    /// 保存语义不变：编辑只改 `ps_rows`（内存），点「保存配置」时才经
    /// `PendingChange::PluginSettings` 统一提交。
    fn plugin_settings_panel(
        &self,
        context: &mut ViewContext<Self>,
        card_id: &str,
    ) -> Option<View> {
        if !self.ps_open || self.ps_id.as_deref() != Some(card_id) {
            return None;
        }
        let english = matches!(i18n::language(), i18n::Lang::En);
        let is_quick_switch = card_id == "quick_switch";
        let mut rows: Vec<(usize, View)> = Vec::new();
        // 当前已插入的分组（`None` = 尚未插过 / 落在无分组区）。
        // 只在**前缀变化时**插一条标题，同一节内连续排。
        let mut last_group: Option<&'static str> = None;
        if let Some(error) = &self.ps_error {
            rows.push((
                rows.len(),
                TextBlock::new()
                    .text(error.clone())
                    .font_size(theme::FONT_CAPTION)
                    .foreground(theme::solid(theme::ERROR_CRIMSON))
                    .text_wrapping(TextWrapping::Wrap)
                    .margin(Thickness::new(0.0, 0.0, 0.0, 10.0))
                    .into(),
            ));
        }
        if self.ps_loading {
            rows.push((rows.len(), plugins_view::loading()));
        } else if self.ps_rows.is_empty() {
            rows.push((
                rows.len(),
                TextBlock::new()
                    .text(i18n::t("2586"))
                    .foreground(theme::stone_gray())
                    .into(),
            ));
        }
        // QuickSwitch 的设置项按分组重排渲染（保留原索引用于写回）：
        // plugin.json 的声明顺序与分组顺序不一致，直接遍历会让同一分组标题
        // 重复出现（如「浮层」被「高级」隔开）。
        let mut order: Vec<usize> = (0..self.ps_rows.len()).collect();
        if is_quick_switch {
            const GROUP_ORDER: [&str; 5] = ["收集", "浮层", "自动跳转", "历史与目录", "高级"];
            let rank = |key: &str| -> usize {
                Self::quick_switch_setting_group(key)
                    .and_then(|g| GROUP_ORDER.iter().position(|x| *x == g))
                    .unwrap_or(GROUP_ORDER.len())
            };
            order.sort_by_key(|i| rank(&self.ps_rows[*i].0.key));
        }
        for index in order {
            let (setting, value) = &self.ps_rows[index];
            // 分节标题（2026-12-14）：声明式设置协议没有分组字段，按「键名前缀 →
            // 节标题」在渲染侧插视觉分隔。划词翻译 12 项横跨四家服务，平铺会分不清
            // 哪几项属于谁。只在**前缀变化时**插一条，同一节内连续排。
            let group = if is_quick_switch {
                Self::quick_switch_setting_group(&setting.key)
            } else {
                Self::plugin_setting_group(&setting.key)
            };
            if group != last_group {
                if let Some(title) = group {
                    rows.push((rows.len(), plugins_view::setting_group_header(title)));
                }
                last_group = group;
            }
            rows.push((
                rows.len(),
                plugins_view::setting_row(
                    setting,
                    value,
                    english,
                    context.callback(move |value: String| Message::PsValue(index, value)),
                    context.callback(move |on: bool| {
                        Message::PsValue(index, if on { "true" } else { "false" }.to_string())
                    }),
                    if is_quick_switch {
                        plugins_view::SettingRowStyle::Listary
                    } else {
                        plugins_view::SettingRowStyle::Default
                    },
                ),
            ));
        }
        // 收尾按钮：内联形态没有对话框按钮，用一个「完成」把展开区收起。
        // 编辑本身已经即时写进 `ps_rows`，收起不需要额外提交动作。
        rows.push((
            rows.len(),
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .margin(Thickness::new(0.0, 12.0, 0.0, 0.0))
                .children((Button::new()
                    .on_click(context.message(Message::PsClosed(ContentDialogResult::Primary)))
                    .content(TextBlock::new().text(i18n::t("610"))),)),
        ));
        Some(StackPanel::new().spacing(0.0).keyed_children(rows))
    }

    /// 插件页：页头入口 + 分区说明 + 统一卡片列表 + 三态。
    ///
    /// 卡片由「当前配置 + 目录快照」**每次渲染即时派生** ⇒ 开关状态天然与配置同步
    /// （无需额外的双向同步标记，旧版的 `_syncingFromConfig` 因此省去）。
    #[allow(clippy::too_many_lines)]
    pub(in crate::app) fn plugins_page(&self, context: &mut ViewContext<Self>) -> View {
        let Some(config) = self.config.as_ref() else {
            return TextBlock::new().text("配置未加载").into();
        };
        let english = matches!(i18n::language(), i18n::Lang::En);
        let catalog = self.plugin_catalog.clone().unwrap_or_default();
        let cards = plugins::build_cards(config, &catalog);
        // 图标解析需要插件根目录：与后端 `ServerPaths::user_plugins` 同一口径
        // （`<deploy>/data/plugins`）。直连模式拿不到部署根时为 `None` ⇒ 全部占位。
        let plugins_dir = self
            .data_root
            .as_deref()
            .map(|root| root.join("data").join("plugins"));
        // 主题只从唯一查询点取：面板当前恒浅色，接入深色主题时这里零改动。
        let dark_mode = crate::platform::is_dark_theme();

        let mut rows: Vec<(usize, View)> = Vec::new();
        rows.push((
            rows.len(),
            plugins_view::page_header(
                context.message(Message::PluginsMarket),
                context.message(Message::PluginImport),
            ),
        ));
        // 搜索框（2026-12-14，对齐 Flow 的插件过滤）：插件多起来后逐张翻找太慢。
        // Flow 的搜索框常驻在页头（`SettingsPanePlugins.xaml` 的 PluginFilterTextbox），
        // 这里放在页头下方一行，宽度与卡片列表对齐。
        //
        // 🔴 **必须是受控写法** `.text(状态)`（2026-12-14 实测）：
        //
        //    不传 `.text()` 时 reactor 走 `ClearValue(TextBoxTextProperty)` = 清空，
        //    每个字符一闪就没；传恒定空串同样会被判为「属性变了」而清空。
        //    只有跟随状态才留得住输入（用户实测：英文正常、列表实时过滤）。
        //
        //    前提是状态真的会更新 —— `Message::PluginsFilter` 的处理臂必须在
        //    `handle_plugin`（`update` 的路由把它归到插件域）。早先误写在
        //    `handle_ps`，消息被吞 ⇒ 状态恒为空串 ⇒ 每帧把输入覆盖回空。
        //
        //    ⚠️ 已知未解决：中文输入法打不出字（候选框不出现，只有拼音字母）。
        //    已排除引擎钩子、受控回写、重渲染三种假设（均有实测依据），
        //    问题在面板的 WinUI 3 宿主层，尚未定位。
        let search: View = TextBox::new()
            .text(self.plugins_filter.clone())
            .placeholder_text(i18n::t("2634"))
            .on_text_changed(context.callback(|text: String| Message::PluginsFilter(text)))
            .into();
        rows.push((rows.len(), search));

        if let Some(status) = &self.plugin_status {
            rows.push((rows.len(), plugins_view::status_banner(status)));
        }

        // 统一插件列表（旧版顺序：卡列表在前，加载/告警/空态随后）
        for card in &cards {
            // 搜索过滤：不匹配的卡整张跳过（含它的展开区）。
            // 已展开但被过滤掉的插件保持展开态 —— 用户清空搜索就回来，
            // 不悄悄替他收起（收起会连带丢掉未保存的编辑语义）。
            if !Self::plugin_matches_filter(card, english, &self.plugins_filter) {
                continue;
            }
            let toggle_id = card.id.clone();
            let is_builtin = card.is_builtin;
            let delete_id = card.id.clone();
            let configure_id = card.id.clone();
            // 先按主题选声明（浅色取 icon、深色取 iconDark，缺一互补回落），
            // 再解析成绝对路径 —— 两个纯函数各自可测，页面只做组合。
            let declaration = crate::services::plugin_icon::select(
                card.icon.as_deref(),
                card.icon_dark.as_deref(),
                dark_mode,
            );
            let icon = crate::ui::plugin_icon::icon_view(
                &card.id,
                &card.display_name(english),
                crate::services::plugin_icon::resolve(
                    plugins_dir.as_deref(),
                    &card.id,
                    declaration,
                ),
            );
            rows.push((
                rows.len(),
                if card.id == "quick_switch" {
                    plugins_view::quick_switch_card(
                        card,
                        english,
                        context.callback(move |enabled: bool| Message::PluginToggle {
                            id: toggle_id.clone(),
                            is_builtin,
                            enabled,
                        }),
                        context.message(Message::PluginDelete(delete_id)),
                        context.callback(move |_info: PointerEventInfo| {
                            Message::PluginConfigure(configure_id.clone())
                        }),
                        icon,
                        self.plugin_settings_panel(context, &card.id),
                    )
                } else {
                    plugins_view::plugin_card(
                        card,
                        english,
                        context.callback(move |enabled: bool| Message::PluginToggle {
                            id: toggle_id.clone(),
                            is_builtin,
                            enabled,
                        }),
                        context.message(Message::PluginDelete(delete_id)),
                        context.callback(move |_info: PointerEventInfo| {
                            Message::PluginConfigure(configure_id.clone())
                        }),
                        icon,
                        // 内联展开区：只有「当前展开的就是这个插件」才给内容。
                        // 同一时刻只允许一个（`ps_id` 单值），点另一个会切换。
                        self.plugin_settings_panel(context, &card.id),
                    )
                },
            ));
        }

        if self.plugins_loading {
            rows.push((rows.len(), plugins_view::loading()));
        } else if let Some(error) = &self.plugins_error {
            rows.push((
                rows.len(),
                plugins_view::load_error(error, None, context.message(Message::PluginsReload)),
            ));
        } else if let Some(error) = &self.plugins_action_error {
            // 一次性操作失败：纯文字横幅（无重试按钮，重试语义只属于目录加载）
            rows.push((rows.len(), plugins_view::action_error(error)));
        } else if plugins::show_empty_state(false, None, &cards) {
            rows.push((rows.len(), plugins_view::empty_state()));
        }

        // 页尾：运行时边界说明 + 配置引导（旧版在列表之后）
        rows.push((rows.len(), plugins_view::footer_notes()));

        // 旧 `StackPanel Margin="36,32,36,40" Spacing="16" MaxWidth="820"`（左对齐）
        ScrollViewer::new().content(
            StackPanel::new()
                .spacing(16.0)
                .max_width(820.0)
                .horizontal_alignment(HorizontalAlignment::Left)
                .margin(Thickness::new(36.0, 32.0, 36.0, 40.0))
                .keyed_children(rows),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::Shell;
    use crate::services::plugins;

    /// 2026-12-14：设置项按前缀分节，划词翻译的 12 项要落到五节里。
    ///
    /// 声明式设置协议没有分组字段，分组靠这条前缀规则推 —— 它错了会让
    /// 设置项挂到错误的标题下（或该有标题却没有）。
    #[test]
    fn translate_settings_group_by_prefix() {
        let cases = [
            ("provider", Some("服务选择")),
            ("openaiBaseUrl", Some("AI 翻译（OpenAI 兼容）")),
            ("openaiApiKey", Some("AI 翻译（OpenAI 兼容）")),
            ("openaiModel", Some("AI 翻译（OpenAI 兼容）")),
            ("baiduAppid", Some("百度翻译")),
            ("baiduKey", Some("百度翻译")),
            ("caiyunToken", Some("彩云小译")),
            ("youdaoAppKey", Some("有道智云")),
            ("youdaoAppSecret", Some("有道智云")),
            ("targetLang", Some("通用")),
            ("maxChars", Some("通用")),
            ("timeoutMs", Some("通用")),
        ];
        for (key, expected) in cases {
            assert_eq!(
                Shell::plugin_setting_group(key),
                expected,
                "设置项「{key}」的分组不对"
            );
        }
    }

    /// QuickSwitch 设置分组：5 节按固定顺序，所有 10 个设置项都有归属。
    #[test]
    fn quick_switch_settings_group_in_order() {
        let cases = [
            ("collectEnabled", Some("收集")),
            ("autoShow", Some("浮层")),
            ("overlayRows", Some("浮层")),
            ("overlayRowsCompact", Some("浮层")),
            ("autoJumpOpen", Some("自动跳转")),
            ("autoJumpSave", Some("自动跳转")),
            ("maxHistory", Some("历史与目录")),
            ("excludedPrefixes", Some("历史与目录")),
            ("favorites", Some("历史与目录")),
            ("pollIntervalMs", Some("高级")),
        ];
        for (key, expected) in cases {
            assert_eq!(
                Shell::quick_switch_setting_group(key),
                expected,
                "QuickSwitch 设置项「{key}」的分组不对"
            );
        }
        // 分组顺序必须与渲染用的 GROUP_ORDER 一致。
        let order = ["收集", "浮层", "自动跳转", "历史与目录", "高级"];
        let mut seen: Vec<&str> = Vec::new();
        for (key, _) in cases {
            if let Some(g) = Shell::quick_switch_setting_group(key)
                && !seen.contains(&g)
            {
                seen.push(g);
            }
        }
        let mut sorted = seen.clone();
        sorted.sort_by_key(|g| order.iter().position(|x| x == g).unwrap_or(usize::MAX));
        assert_eq!(seen, sorted, "设置项的分组出现顺序必须与 GROUP_ORDER 一致");
    }

    /// 其它插件的键名不该被误分节（否则它们的设置区会冒出无意义标题）。
    #[test]
    fn unrelated_plugin_keys_have_no_group() {
        for key in [
            "everythingPath",
            "triggerKey",
            "autoShow",
            "excludedPrefixes",
        ] {
            assert_eq!(
                Shell::plugin_setting_group(key),
                None,
                "「{key}」不该有分组标题"
            );
        }
    }

    /// 2026-12-14：插件搜索过滤（对齐 Flow 的插件页搜索框）。
    ///
    /// 空搜索词一律通过；匹配显示名与描述，大小写不敏感。
    #[test]
    fn plugin_filter_matches_name_and_description() {
        let card = |name: &str, description: &str| plugins::PluginCard {
            id: "x".to_string(),
            name: name.to_string(),
            name_en: None,
            version: None,
            description: description.to_string(),
            author: "KeyFlux".to_string(),
            is_builtin: true,
            can_delete: false,
            can_configure: true,
            enabled: true,
            icon: None,
            icon_dark: None,
        };
        let translate = card("划词翻译", "选中文本用 AI 翻译成中文");

        // 空词 / 纯空白 ⇒ 不过滤
        assert!(Shell::plugin_matches_filter(&translate, false, ""));
        assert!(Shell::plugin_matches_filter(&translate, false, "   "));
        // 命中名称
        assert!(Shell::plugin_matches_filter(&translate, false, "划词"));
        // 命中描述（大小写不敏感：AI vs ai）
        assert!(Shell::plugin_matches_filter(&translate, false, "ai"));
        assert!(Shell::plugin_matches_filter(&translate, false, "AI"));
        // 不匹配
        assert!(!Shell::plugin_matches_filter(&translate, false, "计算器"));
    }
}
