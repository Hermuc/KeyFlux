//! ps —— `Shell::update` 的 单个插件的设置对话框 消息处理臂 (自 app.rs 逐字迁移, 2026-10-07)。
//!
//! 每个变体一个 match 臂, 逻辑与迁移前逐字一致 (含原注释); 迁移只改归属, 不改行为。
//! 由 `update` 统一分发: `Message::*` -> 本文件的 `handle_ps`。
//!
//! 2026-10-09 结构优化（批 W 手法）：**纯臂逻辑**抽为本文件的私有 `fn`，`handle_ps`
//! 变薄壳（match → 方法）；单行赋值臂（`PsValue`）保持原样不抽。含 `context` 的臂
//! （`PsClosed` / `PluginConfigure`）显式接收 `context`。

use super::super::*;

impl Shell {
    /// `ps` 域消息处理 (由 `update` 转发)。
    pub(in crate::app) fn handle_ps(&mut self, message: Message, context: &ComponentContext<Self>) {
        match message {
            Message::PsValue(index, value) => {
                if let Some(slot) = self.ps_rows.get_mut(index) {
                    slot.1 = value;
                }
            }
            Message::PsPickFile(index) => self.ps_pick_file(index),
            Message::PsLoaded { id, result } => self.ps_loaded(id, result),
            Message::PsClosed(result) => self.ps_closed(result, context),
            Message::PluginConfigure(id) => self.plugin_configure(id, context),
            Message::PluginsFilter(text) => self.plugins_filter = text,
            // ---------------------------------------------------------- 选项页
            _ => {}
        }
    }

    // ------------------------------------------------------- 抽取的纯逻辑（可测）

    fn ps_pick_file(&mut self, index: usize) {
        // 过滤器来自后端声明；转成 Win32 双 NUL 串（复刻 ExtOf：`"everything.exe"`
        // → 描述 + `*.exe`，此前原样直传导致对话框异常）
        let filter = self
            .ps_rows
            .get(index)
            .and_then(|(setting, _)| setting.filter.clone())
            .map(|declared| plugins::file_dialog_filter(&declared))
            .unwrap_or_else(|| platform::file_dialog::ALL_FILES_FILTER.to_string());
        if let Some(path) = platform::file_dialog::pick_open_file(&i18n::t("2583"), &filter)
            && let Some(slot) = self.ps_rows.get_mut(index)
        {
            slot.1 = path.to_string_lossy().into_owned();
        }
    }

    fn ps_loaded(
        &mut self,
        id: String,
        result: Result<crate::models::PluginSettingsResponse, String>,
    ) {
        if self.ps_id.as_deref() != Some(id.as_str()) {
            return; // 已切换或关闭 ⇒ 丢弃过期结果
        }
        self.ps_loading = false;
        match result {
            Ok(response) => {
                // 服务端空声明时退回本地 manifest（窗口期兜底）
                let manifest = self
                    .plugin_catalog
                    .as_ref()
                    .and_then(|catalog| catalog.plugins.iter().find(|m| m.id == id))
                    .cloned()
                    .unwrap_or_default();
                self.ps_rows = plugins::settings_rows(&response, &manifest);
                self.ps_error = None;
            }
            Err(reason) => {
                self.ps_error = Some(format!("{}: {reason}", i18n::t("2584")));
                self.ps_rows.clear();
            }
        }
    }

    fn ps_closed(&mut self, result: ContentDialogResult, context: &ComponentContext<Self>) {
        if result != ContentDialogResult::Primary {
            self.ps_open = false;
            self.ps_error = None;
            return;
        }
        // 本地即时校验（保存管线提交时后端仍是权威；失败 → 弹窗保持打开供修正）
        let english = matches!(i18n::language(), i18n::Lang::En);
        for (setting, value) in &self.ps_rows {
            if let Some(reason) = plugins::validate_setting(setting, value) {
                let label = plugins::setting_label(setting, english);
                self.ps_error = Some(format!("{}: {label}: {reason}", i18n::t("2585")));
                self.ps_open = true;
                return;
            }
        }
        // 保存策略：「保存」= 入队（整表写回），由「保存配置」统一提交
        // （提交时后端按声明校验，失败原因经页脚提示条回显）。
        self.commit_plugin_settings();
        self.ps_open = false;
        self.ps_error = None;
        self.notice = Some(i18n::t("2595"));
        self.notice_error = false;
        self.schedule_notice_clear(context);
    }

    /// 把当前展开区的值整表入队（`PendingChange::PluginSettings`）。
    ///
    /// 抽出来是为了让「点保存」与「切到另一个插件」共用同一条路径 —— 内联展开
    /// 没有弹窗的保存/取消按钮，切走时必须替用户把已填内容保住，否则等于静默
    /// 丢弃（2026-12-14 自查发现）。两者都只入队，真正落盘仍由页脚「保存配置」
    /// 统一提交，语义不变。
    pub(in crate::app) fn commit_plugin_settings(&mut self) {
        let Some(id) = self.ps_id.clone() else {
            return;
        };
        if self.ps_rows.is_empty() {
            return;
        }
        let values: BTreeMap<String, String> = self
            .ps_rows
            .iter()
            .map(|(setting, value)| (setting.key.clone(), value.clone()))
            .collect();
        self.pending
            .push(save_pipeline::PendingChange::PluginSettings { id, values });
    }

    fn plugin_configure(&mut self, id: String, context: &ComponentContext<Self>) {
        // 声明式设置（P6 起 QuickSwitch 亦走此路 —— 专用对话框已删）：
        // 打开即拉取「声明 + 默认值合并后的完整值表」
        let Some(config) = self.config.as_ref() else {
            return;
        };
        let Some(catalog) = self.plugin_catalog.as_ref() else {
            return;
        };
        let Some(manifest) = catalog.plugins.iter().find(|m| m.id == id) else {
            return;
        };
        if !plugins::card_from(config, manifest).can_configure {
            return;
        }
        // 🔴 `manifest` 借的是 `self.plugin_catalog`，而下面要 `&mut self`（入队 /
        //    改 `ps_*`）—— 必须先把要用的字段拷出来，放掉借用再动 self。
        let manifest_id = manifest.id.clone();
        // 2026-12-14：改成**内联展开**后，再点同一个插件要能收起（Flow Launcher 的
        // Expander 也是点标题就开合）。已展开且是同一个 ⇒ 收起并清空，不发请求。
        if self.ps_open && self.ps_id.as_deref() == Some(id.as_str()) {
            self.ps_open = false;
            self.ps_id = None;
            self.ps_rows.clear();
            self.ps_error = None;
            return;
        }
        // 🔴 2026-12-14 自查修复：从 A 切到 B 时，A 里**尚未点「保存」的编辑会被
        //    静默丢弃** —— 早先直接 `ps_rows.clear()` 就换 id 了。弹窗时代用户
        //    会看到「保存/取消」按钮，清楚知道要不要提交；内联展开没有这道关卡，
        //    切走就等于取消，很容易白填一遍。
        //    这里沿用同一条队列：切走前若当前展开的插件有改动，先把它的值入队
        //    （与点「保存」走同一个 `PendingChange::PluginSettings`，同样只入队
        //    不落盘，最终仍由页脚「保存配置」统一提交）。
        if self.ps_open
            && self.ps_id.as_deref() != Some(id.as_str())
            && !self.ps_rows.is_empty()
            && self.ps_error.is_none()
        {
            self.commit_plugin_settings();
        }
        self.ps_id = Some(manifest_id.clone());
        self.ps_rows.clear();
        self.ps_error = None;
        self.ps_open = true;
        self.ps_loading = true;
        if let Some(port) = self.port {
            let plugin_id = manifest_id;
            let _ = context.spawn_background(move |_token| {
                let api = crate::services::transport::new_settings_api(port);
                let response = api.get_plugin_settings(&plugin_id);
                Message::PsLoaded {
                    id: plugin_id,
                    result: match response.value {
                        Some(value) => Ok(value),
                        None => Err(response
                            .error_message
                            .unwrap_or_else(|| format!("HTTP {}", response.status))),
                    },
                }
            });
        }
    }
}
