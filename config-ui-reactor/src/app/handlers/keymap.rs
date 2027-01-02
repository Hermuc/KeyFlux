//! keymap —— `Shell::update` 的 键位网格 / 导航 / 全局开关 / 保存流水线 / 后端生命周期 消息处理臂 (自 app.rs 逐字迁移, 2026-10-07)。
//!
//! 每个变体一个 match 臂, 逻辑与迁移前逐字一致 (含原注释); 迁移只改归属, 不改行为。
//! 由 `update` 统一分发: `Message::*` -> 本文件的 `handle_keymap`。
//!
//! 2026-10-09 结构优化（批 W 手法）：**纯臂逻辑**抽为本文件的私有 `fn`，`handle_keymap`
//! 变薄壳（match → 方法）；单行赋值臂保持原样不抽。含 `context` 的臂（导航、
//! `WindowSpy` / `Ready` / `Retry` / `Save` / `SaveFinished` / `PickWindow` /
//! `StartupToggle`）显式接收 `context`。

use super::super::*;

impl Shell {
    /// `keymap` 域消息处理 (由 `update` 转发)。
    pub(in crate::app) fn handle_keymap(
        &mut self,
        message: Message,
        context: &ComponentContext<Self>,
    ) {
        match message {
            Message::Nav(tag) => self.nav_to(tag, context),
            Message::NavMenu(label) => self.nav_menu_selected(label),
            Message::AddMode => self.add_mode(),
            Message::DeleteMode(id) => self.delete_mode(id),
            Message::ModeDeleteAsk(id) => self.mode_delete = Some(id),
            Message::ModeDeleteConfirmed => {
                if let Some(id) = self.mode_delete.take() {
                    self.delete_mode(id);
                }
            }
            Message::ModeDeleteCancelled => self.mode_delete = None,
            Message::RenameStart(id) => self.rename_start(id),
            Message::RenameText(text) => self.rename_text = text,
            Message::RenameSubmit(value) => self.rename_submit(&value),
            Message::RenameCommit => {
                let text = self.rename_text.clone();
                self.rename_submit(&text);
            }
            Message::RenameCancel => self.rename_cancel(),
            Message::RenameBlur => {
                // 重名弹窗打开会让输入框失焦：那不是用户取消，忽略。
                if self.rename_conflict.is_none() {
                    self.rename_cancel();
                }
            }
            Message::RenameDuplicateDismiss => self.rename_duplicate_dismiss(),
            // 禁用键的判断已在状态层完成，这里再兜一道（复刻 `KeymapEditorCore.SelectKey` 的
            // 空值/禁用键 guard：键盘网格页与未来入口共用该消息）
            Message::NavGroupToggle(group) => {
                self.nav_group_collapsed[group.index()] ^= true;
            }
            Message::ThemePreferenceChanged(mode) => self.set_theme_preference(mode),
            Message::SchemeHotkeyCaptureStart(id) => self.scheme_hotkey_capture_start(id, context),
            Message::SchemeHotkeyCaptured(id, chord) => self.scheme_hotkey_captured(id, chord),
            Message::SelectKey(hotkey) => self.select_key(hotkey),
            Message::CmdText(text) => self.cmd_text(text),
            Message::Noop => {}
            Message::SelectWindowGroup(id) => self.window_group_id = id,
            Message::SelectActionType(type_id) => self.select_action_type(type_id),
            Message::EditField(field) => self.apply_field(field),
            Message::SelectRadio {
                value_id,
                label_key,
            } => self.select_radio(value_id, label_key),
            Message::SelectPluginAction { action_id } => self.select_plugin_action(action_id),
            Message::WindowSpy => self.window_spy(context),
            Message::Ready {
                config,
                port,
                doc_md,
                data_root,
                ui_prefs,
            } => self.on_ready(config, port, doc_md, data_root, ui_prefs, context),
            Message::Failed(reason) => {
                self.loading = false;
                self.error = Some(reason);
            }
            Message::Retry => self.retry(context),
            Message::Save => self.save_now(context),
            Message::SaveFinished(result) => self.save_finished(result, context),
            Message::PickWindow => self.pick_window(context),
            Message::WindowPicked(outcome) => self.window_picked(outcome),
            Message::StartupToggle(enabled) => self.startup_toggle(enabled, context),
            Message::Opt(edit) => self.apply_opt(edit),
            Message::DelayScheme(index) => self.delay_scheme = index,
            _ => {}
        }
    }

    // ------------------------------------------------------- 抽取的纯逻辑（可测）

    fn nav_to(&mut self, tag: Option<String>, context: &ComponentContext<Self>) {
        if let Some(tag) = tag
            && let Some(index) = self.nav.iter().position(|entry| entry.tag == tag)
        {
            self.page_index = index;
            // 切页清空键位选中与命令框（旧版每页各有独立 `SelectedHotkey`/`CmdText`）
            self.selected_hotkey = None;
            self.cmd_text.clear();
            // 进入插件页即拉取目录（复刻旧版导航回调里的 `ReloadAsync`）
            if self.nav[index].kind == PageKind::Plugins {
                self.reload_plugins(context);
            }
        }
    }

    // ------------------------------------------- 侧栏「模式」分组（右键新增）

    /// 右键菜单被点选（`Menu` 回调只给 label，故按文案分派）。
    fn nav_menu_selected(&mut self, label: String) {
        if label == i18n::t("2630") {
            self.add_mode();
            return;
        }
        // 删除项的 label 形如「删除模式「F 模式」」：剥掉前后缀拿模式名，
        // 再按名字反查 id（重名由新增默认名与重名弹窗拦截）。
        let Some(name) = parse_delete_label(&label) else {
            return;
        };
        let target = self.config.as_ref().and_then(|config| {
            config
                .keymaps
                .iter()
                .find(|km| km.name == name)
                // 分组内条目的菜单文案取侧栏 label（`display_name`）：中文界面下
                // id=2 的默认 `Command` 显示为「命令」；按显示名兜底反查，避免改 hotkey
                // 把该方案放进分组后点删除无反应。
                .or_else(|| {
                    config
                        .keymaps
                        .iter()
                        .find(|km| keymap::display_name(km) == name)
                })
                .map(|km| km.id)
        });
        if let Some(id) = target {
            self.mode_delete = Some(id);
        }
    }

    /// 模式页触发键捕获开始（2026-12-14）。
    ///
    /// 与选中动作页同款链路：reactor 没有键盘事件，唯一能拿到「用户按了什么键」的
    /// 办法是进程内低级键盘钩子（`platform::keyhook::capture_blocking`，15 秒超时）。
    /// 捕获在后台线程阻塞等待，结果经 `SchemeHotkeyCaptured` 回主线程。
    ///
    /// `scheme_capturing` 记 keymap id 而非 bool：模式页有多行，必须区分是哪一行的
    /// 键帽在等按键（否则所有模式会一起显示「请按键…」）。
    fn scheme_hotkey_capture_start(&mut self, id: i32, context: &ComponentContext<Self>) {
        if self.scheme_capturing.is_some() {
            return;
        }
        self.scheme_capturing = Some(id);
        let _ =
            context.spawn_background(
                move |_token| match crate::platform::keyhook::capture_blocking(15_000) {
                    Ok(chord) => Message::SchemeHotkeyCaptured(id, Some(chord)),
                    Err(_) => Message::SchemeHotkeyCaptured(id, None),
                },
            );
    }

    /// 捕获结束：写回内存配置（**不落盘**，仍走页脚保存 / Ctrl+S）。
    fn scheme_hotkey_captured(&mut self, id: i32, chord: Option<String>) {
        self.scheme_capturing = None;
        match chord {
            Some(text) => self.apply_opt(OptEdit::SchemeHotkeyById(id, text)),
            None => {
                self.notice = Some("未捕获到按键（等待超时或钩子被拦截）".to_string());
                self.notice_error = true;
            }
        }
    }

    /// 删除一个模式 —— **只改内存，不落盘**（落盘仍走页脚保存 / Ctrl+S）。
    ///
    /// 两个收尾必须做：① 删的若是当前页，把选中切回首页（否则 `rebuild_nav`
    /// 按 tag 保持时找不到该项，`page_index` 会指向错位的项）；② 清掉编辑态。
    pub(crate) fn delete_mode(&mut self, id: i32) {
        let Some(config) = self.config.as_mut() else {
            return;
        };
        if !config.keymaps.iter().any(|km| km.id == id) {
            return;
        }
        config.keymaps.retain(|km| km.id != id);
        self.modes_removed = true;
        let deleting_current = matches!(
            self.nav.get(self.page_index).map(|entry| entry.kind),
            Some(PageKind::Keymap(current)) if current == id
        );
        if deleting_current {
            self.page_index = 0;
            self.selected_hotkey = None;
            self.cmd_text.clear();
        }
        if self.renaming == Some(id) {
            self.rename_clear();
        }
        self.rebuild_nav();
    }

    /// 新增一个模式 —— **只改内存，不落盘**。
    ///
    /// * `enable = true` 只是默认启用；模式组成员即使禁用也留在侧栏（灰显），
    ///   见 `messages::build_nav`；
    /// * `hotkey` 留空 ⇒ `generator/plan.rs` 会跳过它，引擎侧不产生键位，
    ///   所以「未绑热键的临时方案」对运行中的引擎完全无副作用；
    /// * `is_new = true` 是前端标记（`serde(skip)`），落盘成功后清掉；
    /// * 不进入重命名态：默认名由 `unique_mode_name` 生成，改名走页头标题前缀编辑。
    fn add_mode(&mut self) {
        let Some(config) = self.config.as_mut() else {
            return;
        };
        let id = config.keymaps.iter().map(|km| km.id).max().unwrap_or(0) + 1;
        let name = unique_mode_name(&config.keymaps, "", None);
        config.keymaps.push(Keymap {
            id,
            name,
            enable: true,
            hotkey: String::new(),
            parent_id: 0,
            is_new: true,
            ..Default::default()
        });
        // 新增模式时展开键盘模式组：让新行立即可见（即使此前被折叠隐藏）。
        self.nav_group_collapsed[NavGroup::KeyboardModes.index()] = false;
        self.rebuild_nav();
    }

    /// 进入模式重命名编辑态（页头标题前缀被点击）：草稿取显示名去掉固定后缀后的前缀。
    ///
    /// 只改编辑态、不动配置；显示名走 `display_name`（与页头/侧栏一致，
    /// 例如内置 `Command` 显示「命令」，草稿即「命令」）。
    fn rename_start(&mut self, id: i32) {
        let Some(display) = self
            .config
            .as_ref()
            .and_then(|config| config.keymaps.iter().find(|km| km.id == id))
            .map(crate::services::keymap::display_name)
        else {
            return;
        };
        self.renaming = Some(id);
        self.rename_text = mode_rename_draft(&display);
        self.rename_conflict = None;
        self.request_focus(FocusTarget::Rename);
    }

    /// 提交重命名（Enter）：写回内存配置并退出编辑态（**不落盘**）。
    ///
    /// * 前缀 `trim` 后为空 ⇒ 不保存、退出编辑，标题还原为编辑前名称；
    /// * 目标名 `"<前缀> 模式"` 与其他模式**存储名**重名 ⇒ 打开「名称重复」弹窗，
    ///   保留编辑态与草稿，不改配置；
    /// * 判重排除自身：原名原样提交不重名、不改 config、不入撤销栈。
    fn rename_submit(&mut self, value: &str) {
        let Some(id) = self.renaming else {
            return;
        };
        let prefix = value.trim();
        if prefix.is_empty() {
            self.rename_clear();
            return;
        }
        let target = mode_rename_target(prefix);
        let Some(config) = self.config.as_ref() else {
            return;
        };
        if config
            .keymaps
            .iter()
            .any(|km| km.id != id && km.name == target)
        {
            self.rename_conflict = Some(target);
            return;
        }
        if let Some(km) = self
            .config
            .as_mut()
            .and_then(|config| config.keymaps.iter_mut().find(|km| km.id == id))
        {
            km.name = target;
        }
        self.rename_clear();
        self.rebuild_nav();
    }

    /// Esc / 失焦：只退出编辑态并丢弃草稿，不改名称、不删除任何模式。
    fn rename_cancel(&mut self) {
        self.rename_clear();
    }

    /// 关闭重名弹窗：清冲突并回到编辑输入框（草稿与编辑态保留）。
    fn rename_duplicate_dismiss(&mut self) {
        if self.rename_conflict.take().is_some() && self.renaming.is_some() {
            self.request_focus(FocusTarget::Rename);
        }
    }

    /// 清空重命名编辑态（`renaming` / 草稿 / 重名弹窗内容）。
    pub(in crate::app) fn rename_clear(&mut self) {
        self.renaming = None;
        self.rename_text.clear();
        self.rename_conflict = None;
    }

    fn set_theme_preference(&mut self, mode: crate::services::ui_prefs::ThemePreference) {
        // 视觉即时生效（theme::sync 按偏好解析）；持久化入队，随「保存配置」统一落盘。
        if self.theme_preference == mode {
            return;
        }
        self.theme_preference = mode;
        self.pending.push(save_pipeline::PendingChange::UiPrefs(
            crate::services::ui_prefs::UiPrefs { theme_mode: mode },
        ));
    }

    fn select_key(&mut self, hotkey: String) {
        if hotkey.is_empty() {
            return;
        }
        let disabled = self
            .config
            .as_ref()
            .map(keymap::disabled_keys)
            .unwrap_or_default();
        let guard_ok = self
            .current_keymap()
            .map(|keymap| !keymap::is_disabled(&disabled, keymap.id, &hotkey))
            .unwrap_or(true);
        if guard_ok {
            self.selected_hotkey = Some(hotkey);
        }
    }

    fn cmd_text(&mut self, text: String) {
        // 回车执行：0.100.0 无键盘事件 API ⇒ 命令框用 `accepts_return(true)`，
        // 回车插入的尾部换行即执行信号（见 `ui::abbr_view` 模块说明）。
        // Win32 Edit 可能插入 LF 或 CR (取决于实现), 两者都算执行信号
        if text.ends_with('\n') || text.ends_with('\r') {
            // 2026-10-04 修复: 多行文本(粘贴/输入法组合)在中间也含换行,
            // trim_end 只删尾部 => 中间换行残留在命令里。全部移除后再执行。
            let cleaned: String = text.chars().filter(|&c| c != '\n' && c != '\r').collect();
            self.cmd_text = cleaned.trim().to_string();
            self.run_abbr_command();
        } else {
            self.cmd_text = text;
        }
    }

    fn select_action_type(&mut self, type_id: i32) {
        // 先取变更信息（借用随之结束），再做可能的缩写联动
        let change = self
            .current_action_mut()
            .and_then(|action| action_editor::apply_type_change(action, type_id));
        if let Some(change) = change {
            self.maybe_refresh_abbr_enable(change.old_type, change.new_type, change.old_value, 0);
        }
    }

    fn select_radio(&mut self, value_id: i32, label_key: &'static str) {
        let item = action_editor::RadioItem {
            value_id,
            label_key,
            hide_in_abbr: false,
        };
        let (old_value, new_value) = self
            .current_action_mut()
            .map(|action| action_editor::select_radio(action, &item))
            .unwrap_or((-1, -1));
        if old_value >= 0 {
            // 复刻 `MaybeRefreshAbbrEnable(typeId, typeId, oldValue, newValue)`
            if let Some(type_id) = self.current_action().map(|action| action.type_id) {
                self.maybe_refresh_abbr_enable(type_id, type_id, old_value, new_value);
            }
        }
    }

    fn select_plugin_action(&mut self, action_id: String) {
        let old_value = self
            .current_action_mut()
            .map(|action| action_editor::select_plugin_action(action, &action_id))
            .unwrap_or(-1);
        if old_value >= 0
            && let Some(type_id) = self.current_action().map(|action| action.type_id)
        {
            self.maybe_refresh_abbr_enable(type_id, type_id, old_value, 0);
        }
    }

    fn window_spy(&mut self, context: &ComponentContext<Self>) {
        if let Some(port) = self.port {
            let _ = context.spawn_background(move |_token| {
                let api = crate::services::transport::new_settings_api(port);
                let response: ApiResponse<crate::services::api::EmptyJson> =
                    api.send_server_command(2);
                Message::Notice(if response.success {
                    Ok(i18n::t("309"))
                } else {
                    Err(response
                        .error_message
                        .unwrap_or_else(|| "窗口侦探启动失败".to_string()))
                })
            });
        }
    }

    fn on_ready(
        &mut self,
        config: Box<crate::models::Config>,
        port: u16,
        doc_md: String,
        data_root: Option<std::path::PathBuf>,
        ui_prefs: crate::services::ui_prefs::UiPrefs,
        context: &ComponentContext<Self>,
    ) {
        self.theme_preference = ui_prefs.theme_mode;
        self.nav = build_nav(&config.keymaps);
        self.saved_enable = config.keymaps.iter().map(|km| (km.id, km.enable)).collect();
        self.config = Some(*config);
        self.port = Some(port);
        self.doc_md = doc_md;
        self.data_root = data_root;
        // CLI 传输没有端口 ⇒ 登记本地静态站目录：指南图片走直读 + `source_data`、
        // 内部链接走 `file:///`。HTTP 模式**不登记** ⇒ 行为与改动前完全一致。
        if crate::services::transport::transport() == crate::services::transport::Transport::Cli {
            crate::services::doc_assets::set_site_dir(
                self.data_root
                    .as_ref()
                    .map(|root| root.join("bin").join("site")),
            );
        }
        self.page_index = 0;
        self.loading = false;
        self.error = None;
        // 插件目录预取（P7b）：type 9 动作编辑器的插件动作动态组消费
        // `plugin_catalog`；启动即取，不等用户进插件页。
        self.reload_plugins(context);
        // 行为目录快照（选中动作页消费；失败时目录为空 = 下拉空，不阻断页面）
        let _ = context.spawn_background(move |_token| {
            let api = crate::services::transport::new_settings_api(port);
            let response = api.get_behaviors();
            if let Some(value) = response.value {
                Message::BehaviorsLoaded(Ok(Box::new(sa::SaCatalog {
                    builtin: value.builtin,
                    user: value.user,
                })))
            } else {
                Message::BehaviorsLoaded(Err(response
                    .error_message
                    .unwrap_or_else(|| format!("HTTP {}", response.status))))
            }
        });
    }

    fn retry(&mut self, context: &ComponentContext<Self>) {
        self.loading = true;
        self.error = None;
        self.notice = None;
        let slot = Arc::clone(&self.session);
        let _ = context.spawn_background(move |_token| load_backend(slot));
    }

    fn save_finished(
        &mut self,
        result: Result<String, save_pipeline::SaveFailure>,
        context: &ComponentContext<Self>,
    ) {
        match result {
            Ok(text) => {
                self.hotkey_pending_save = false;
                self.notice_error = false;
                self.notice = Some(text);
                // 新增模式转正：`is_new` 只是前端临时标记，落盘成功后清掉；
                // 删除标记同理 —— 两者共同驱动页脚的未保存提示。
                self.modes_removed = false;
                if let Some(config) = self.config.as_mut() {
                    for keymap in config.keymaps.iter_mut() {
                        keymap.is_new = false;
                    }
                }
                // 启用态快照跟着落盘结果刷新：页脚提示据此归零。
                self.saved_enable = self
                    .config
                    .as_ref()
                    .map(|config| config.keymaps.iter().map(|km| (km.id, km.enable)).collect())
                    .unwrap_or_default();
                // 保存完成 ⇒ 退出内联编辑态：未提交的输入不生效（Enter 才暂存），
                // 界面跟随落盘结果，避免「框里是 foo、配置里是 新模式」的不一致。
                self.rename_clear();
                // 保存成功 ⇒ 导航即时重建（方案启停等变化反映到侧栏，复刻 BuildNav）
                self.rebuild_nav();
                // 暂存变更已提交 ⇒ 从后端重拉目录，两份快照与服务端最终态对齐
                self.reload_catalog(context);
                self.refresh_plugins(context);
                self.schedule_notice_clear(context);
            }
            Err(failure) => {
                self.notice_error = true;
                self.notice = Some(failure.reason);
                // 未执行的余项原序退回队列（已执行项不回滚，重试由再次保存承担）
                self.pending.restore(failure.remaining);
            }
        }
    }

    /// 窗口拾取准星 (动作编辑面板 301 行): 会话跑在后台线程, 阻塞至
    /// Esc/右键/左键提交; 防重入由 picking 标志 (按钮置灰) + 平台层 BUSY 双保险。
    fn pick_window(&mut self, context: &ComponentContext<Self>) {
        if self.picking {
            return;
        }
        self.picking = true;
        // 高亮框颜色 = 品牌强调色 (theme 令牌直取, 与 UI 同源)。
        // 与 GPUI 主题 ACCENT (#4980db) 同一色值；共享控制器不依赖 UI 主题模块。
        let highlight = crate::platform::window_picker::Rgb(0x49, 0x80, 0xdb);
        let _ = context.spawn_background(move |_token| {
            Message::WindowPicked(crate::platform::window_picker::pick(highlight))
        });
    }

    fn window_picked(&mut self, outcome: crate::platform::window_picker::PickOutcome) {
        self.picking = false;
        match outcome.status {
            crate::platform::window_picker::PickStatus::Success => {
                // 写回与手工输入同一条 apply_field 通路 (空值联动等语义一致)。
                self.apply_field(ActionField::WinTitle(outcome.text));
            }
            crate::platform::window_picker::PickStatus::AccessDenied => {
                self.notice_error = true;
                self.notice = Some(i18n::t("1081"));
            }
            crate::platform::window_picker::PickStatus::NoWindow => {
                self.notice_error = true;
                self.notice = Some(i18n::t("1082"));
            }
            crate::platform::window_picker::PickStatus::Cancelled => {}
        }
    }

    fn startup_toggle(&mut self, enabled: bool, context: &ComponentContext<Self>) {
        // 回显态写内存 config；真实生效 = 计划任务（服务端命令 3/4），
        // 入队待「保存配置」统一发送（保存策略：无即时副作用）。
        if let Some(config) = self.config.as_mut() {
            settings::set_startup(config, enabled);
        }
        self.pending
            .push(save_pipeline::PendingChange::StartupCommand(
                settings::startup_command_id(enabled),
            ));
        self.notice = Some(i18n::t("2595"));
        self.notice_error = false;
        self.schedule_notice_clear(context);
    }
}
