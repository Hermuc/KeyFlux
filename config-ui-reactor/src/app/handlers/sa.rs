//! sa —— `Shell::update` 的 SelectedAction 规则编辑 (选中文本动作) 消息处理臂 (自 app.rs 逐字迁移, 2026-10-07)。
//!
//! 每个变体一个 match 臂, 逻辑与迁移前逐字一致 (含原注释); 迁移只改归属, 不改行为。
//! 由 `update` 统一分发: `Message::*` -> 本文件的 `handle_sa`。
//!
//! 2026-10-09 结构优化（批 W 手法）：**纯臂逻辑**抽为本文件的私有 `fn`，`handle_sa`
//! 变薄壳（match → 方法）；单行赋值臂保持原样不抽。含 `context.spawn_background` 的臂
//! （`SaPlaySample` / `SaExtsEditValue`）显式接收 `context`。

use super::super::*;
use crate::models::OpenBilibiliConfig;

impl Shell {
    /// `sa` 域消息处理 (由 `update` 转发)。
    pub(in crate::app) fn handle_sa(&mut self, message: Message, context: &ComponentContext<Self>) {
        match message {
            Message::SaHotkey(text) => self.sa_set_hotkey(text),
            Message::SaHotkeyCaptureStart => self.sa_hotkey_capture_start(context),
            Message::SaHotkeyCaptured(chord) => self.sa_hotkey_captured(chord),
            Message::SaGroupDeleteAsk { match_type, name } => {
                self.sa_group_delete_ask(match_type, name)
            }
            Message::SaGroupDeleteConfirmed => self.sa_group_delete_confirmed(),
            Message::SaGroupDeleteCancelled => self.sa_group_delete = None,
            Message::SaEnable(enabled) => self.sa_set_enable(enabled),
            Message::SaBilibiliPrefer(prefer) => self.sa_set_bilibili_prefer(prefer),
            Message::SaBilibiliUseForAv(use_av) => self.sa_set_bilibili_use_for_av(use_av),
            Message::SaSelectToggle { match_type, id } => self.sa_select_toggle(match_type, id),
            Message::SaDeleteAsk => self.sa_delete_ask(),
            Message::SaDeleteCancelled => self.sa_delete_confirm = false,
            Message::SaDeleteConfirmed => self.sa_delete_confirmed(),
            Message::SaPlaySample => self.sa_play_sample(context),
            Message::SaSelectBehavior {
                match_type,
                selected,
            } => self.sa_select_behavior(match_type, selected),
            Message::SaAddBehavior { match_type } => self.add_behavior(match_type),
            Message::SaRemoveEntry { match_type, index } => self.sa_remove_entry(match_type, index),
            Message::SaEntrySwitch {
                match_type,
                index,
                selected,
            } => self.sa_entry_switch(match_type, index, selected),
            Message::SaEntryMove {
                match_type,
                index,
                delta,
            } => self.sa_entry_move(match_type, index, delta),
            Message::SaEntryValue {
                match_type,
                index,
                value,
            } => self.sa_entry_value(match_type, index, value),
            Message::SaEntryWorkingDir {
                match_type,
                index,
                value,
            } => self.sa_entry_working_dir(match_type, index, value),
            Message::SaPlayDone(result) => self.sa_play_done(result),
            Message::SaAddOpen => self.sa_add = Some(SaAddDraft::default()),
            Message::SaNewType { kind } => self.sa_new_type(kind),
            Message::SaAddCancel => self.sa_add = None,
            Message::SaAddType(selected) => self.sa_add_type(selected),
            Message::SaAddToggle(index, checked) => self.sa_add_toggle(index, checked),
            Message::SaAddConfirm => self.sa_add_confirm(),
            Message::SaExtsEditValue(index, value) => {
                self.sa_exts_edit_value(context, index, value)
            }
            Message::SaExtsEditCommit(generation) => self.sa_exts_edit_commit(generation),
            Message::SaExtsAddOpen(index) => self.sa_exts_add_open(context, index),
            Message::SaExtsAddFocus => self.sa_exts_add_focus(),
            Message::SaExtsAddSubmit(index, value) => {
                self.sa_exts_add_submit(context, index, value)
            }
            Message::SaExtsAddCancel => self.sa_exts_add_cancel(),
            _ => {}
        }
    }

    // ------------------------------------------------------- 抽取的纯逻辑（可测）

    /// 开始捕获热键：起后台线程装钩子，等用户按键。
    ///
    /// 🔴 为什么放后台线程：`capture_blocking` 会装 `WH_KEYBOARD_LL` 并跑消息泵直到
    ///    捕获或超时（最长 15s）。钩子回调在**安装它的线程**上被调用，所以必须是一
    ///    个有消息循环的专用线程 —— 占了 UI 线程会让面板整个卡死 15 秒。
    /// 右键分组标签：请求删除该分组。
    ///
    /// 只有 `group:` 前缀是可删的（文件后缀卡里用户自建/预设的分组）；
    /// `type:` / `orphan:` 是预定义匹配类型与孤儿映射，不在此列 —— 直接提示不可删，
    /// 而不是静默什么都不做（用户会以为右键坏了）。
    fn sa_group_delete_ask(&mut self, _match_type: &'static str, name: String) {
        let Some(group) = name.strip_prefix("group:") else {
            self.notice = Some(i18n::t("2627"));
            self.notice_error = true;
            return;
        };
        self.sa_group_delete = Some(group.to_string());
    }

    /// 确认删除分组：只改内存，不自动保存（用户要求「不要自动保存」）。
    ///
    /// ⚠️ 不级联删引用该分组的映射：那属于「保存前的数据一致性」，由页脚保存时的
    ///    归一逻辑处理；在这里顺手删会让「撤销」语义变复杂（一次撤销要还原两处）。
    fn sa_group_delete_confirmed(&mut self) {
        let Some(name) = self.sa_group_delete.take() else {
            return;
        };
        if let Some(config) = self.config.as_mut() {
            config.file_groups.retain(|group| group.name != name);
        }
        // 选中态可能正指向被删的分组 —— 清掉，让页面回落到第一个分组。
        self.sa_file_sel = None;
        self.exts_edit = None;
        self.exts_adding = None;
        self.notice = Some(format!("已删除分组「{name}」，点「保存」后写入配置"));
        self.notice_error = false;
    }
    fn sa_hotkey_capture_start(&mut self, context: &ComponentContext<Self>) {
        if self.hotkey_capturing {
            return;
        }
        self.hotkey_capturing = true;
        let _ =
            context.spawn_background(|_token| {
                match crate::platform::keyhook::capture_blocking(15_000) {
                    Ok(chord) => Message::SaHotkeyCaptured(Some(chord)),
                    Err(_) => Message::SaHotkeyCaptured(None),
                }
            });
    }

    /// 捕获结束：写回热键（冲突检查复用 `sa_set_hotkey`）。
    ///
    /// `sa_set_hotkey` 会把「与 keymap 的 hotkeys / 触发键重复」的情况标记成
    /// `sa_hotkey_conflict`，页头提示条随即显示 1025 —— 正是用户要求的
    /// 「已被定义为模式或自定义热键时要提醒」。
    fn sa_hotkey_captured(&mut self, chord: Option<String>) {
        self.hotkey_capturing = false;
        match chord {
            Some(text) => self.sa_set_hotkey(text),
            None => {
                self.notice = Some("未捕获到按键（等待超时或钩子被拦截）".to_string());
                self.notice_error = true;
            }
        }
    }
    fn sa_set_hotkey(&mut self, text: String) {
        if let Some(config) = self.config.as_mut() {
            // UsedHotkeys 冲突校验（复刻 `SelectedActionPageViewModel`）：
            // 输入与全部 keymap 的热键/触发键比对（不含选中动作自身旧值）
            let mut occupied: Vec<String> = config
                .keymaps
                .iter()
                .flat_map(|keymap| {
                    keymap
                        .hotkeys
                        .keys()
                        .cloned()
                        .chain(std::iter::once(keymap.hotkey.clone()))
                })
                .collect();
            occupied.retain(|existing| !existing.is_empty());
            let previous = config.selected_action.hotkey.clone();
            let conflict = !text.is_empty()
                && occupied.iter().any(|existing| {
                    existing.eq_ignore_ascii_case(&text)
                        && !existing.eq_ignore_ascii_case(&previous)
                });
            self.sa_hotkey_conflict = conflict;
            config.selected_action.hotkey = text;
            self.hotkey_pending_save = true;
        }
    }

    fn sa_set_enable(&mut self, enabled: bool) {
        // 只改内存态（保存策略：唯一落盘入口 = 页脚「保存配置」；旧版
        // `SaveEnableAsync` 的"开关即保存 + 失败回滚"已随自动保存一起退役）
        if let Some(config) = self.config.as_mut() {
            config.selected_action.enable = enabled;
        }
    }

    /// B 站视频是否优先用 PiliPlus 打开（只改内存态，页脚统一保存落盘）。
    fn sa_set_bilibili_prefer(&mut self, prefer: bool) {
        if let Some(config) = self.config.as_mut() {
            let node =
                config
                    .selected_action
                    .open_bilibili
                    .get_or_insert_with(|| OpenBilibiliConfig {
                        prefer_app: "piliplus".into(),
                        applies_to: "bv".into(),
                    });
            if node.prefer_app.trim().is_empty() {
                node.prefer_app = "piliplus".into();
            }
            if node.applies_to.trim().is_empty() {
                node.applies_to = "bv".into();
            }
            node.prefer_app = if prefer { "piliplus" } else { "default" }.into();
        }
    }

    /// AV 号是否也走优先应用（只改内存态；不改动 prefer_app）。
    fn sa_set_bilibili_use_for_av(&mut self, use_av: bool) {
        if let Some(config) = self.config.as_mut() {
            let node =
                config
                    .selected_action
                    .open_bilibili
                    .get_or_insert_with(|| OpenBilibiliConfig {
                        prefer_app: "piliplus".into(),
                        applies_to: "bv".into(),
                    });
            if node.prefer_app.trim().is_empty() {
                node.prefer_app = "piliplus".into();
            }
            if node.applies_to.trim().is_empty() {
                node.applies_to = "bv".into();
            }
            node.applies_to = if use_av { "all" } else { "bv" }.into();
        }
    }

    fn sa_select_toggle(&mut self, match_type: &'static str, id: String) {
        match match_type {
            MATCH_TEXT_TYPE => self.sa_text_sel = Some(id),
            _ => self.sa_file_sel = Some(id),
        }
    }

    fn sa_delete_ask(&mut self) {
        let id = self
            .sa_selected_id(MATCH_TEXT_TYPE)
            .or_else(|| self.sa_selected_id(MATCH_FILE_EXT))
            .unwrap_or_default();
        if id.is_empty() {
            return;
        }
        // 仅已配置（存在 mapping）的类型可删；打开确认框（1109，确认才应用，保存配置才落盘）
        let has_mapping = self.config.as_ref().is_some_and(|config| {
            [MATCH_TEXT_TYPE, MATCH_FILE_EXT]
                .iter()
                .any(|match_type| sa::find_mapping_for_type(config, match_type, &id).is_some())
        });
        self.sa_delete_confirm = has_mapping;
    }

    fn sa_delete_confirmed(&mut self) {
        self.sa_delete_confirm = false;
        for match_type in [MATCH_TEXT_TYPE, MATCH_FILE_EXT] {
            let id = self.sa_selected_id(match_type).unwrap_or_default();
            if id.is_empty() {
                continue;
            }
            if let Some(config) = self.config.as_mut()
                && let Some(position) = sa::find_mapping_index_for_type(config, match_type, &id)
            {
                config.selected_action.mappings.remove(position);
                self.reset_sa_selection(match_type);
            }
        }
        // 只删内存映射（确认才应用；落盘统一走页脚「保存配置」）
    }

    fn sa_play_sample(&mut self, context: &ComponentContext<Self>) {
        let Some(port) = self.port else {
            return;
        };
        // typeId = toggle id（内置特征值 / group:<name> / type:<id>，后端白名单同构）
        let Some(type_id) = self
            .sa_selected_id(MATCH_TEXT_TYPE)
            .or_else(|| self.sa_selected_id(MATCH_FILE_EXT))
            .filter(|id| !id.is_empty())
        else {
            return;
        };
        let _ = context.spawn_background(move |_token| {
            let api = crate::services::transport::new_settings_api(port);
            let response = api.play_selected_action(&type_id);
            Message::SaPlayDone(if response.success {
                Ok(())
            } else {
                Err(response
                    .error_message
                    .unwrap_or_else(|| format!("HTTP {}", response.status)))
            })
        });
    }

    fn sa_select_behavior(&mut self, match_type: &'static str, selected: Option<usize>) {
        match match_type {
            MATCH_TEXT_TYPE => self.sa_text_selected = selected,
            _ => self.sa_file_selected = selected,
        }
    }

    fn sa_remove_entry(&mut self, match_type: &'static str, index: usize) {
        let id = self
            .sa_effective_selected_id(match_type)
            .unwrap_or_default();
        if let Some(config) = self.config.as_mut()
            && let Some(mapping) = sa::find_mapping_for_type_mut(config, match_type, &id)
            && mapping.entries.len() > 1
        {
            // 至少保留一个行为（旧版 1108 语义；空 entries 会被后端 400 拒绝）
            mapping.entries.remove(index);
        }
    }

    fn sa_entry_switch(&mut self, match_type: &'static str, index: usize, selected: usize) {
        let id = self
            .sa_effective_selected_id(match_type)
            .unwrap_or_default();
        // 覆盖推导（catalog 不可变借用）→ 写回（可变借用）
        let replacement = {
            let match_value = self.config.as_ref().and_then(|config| {
                sa::find_mapping_for_type(config, match_type, &id).map(|mapping| {
                    (
                        mapping.match_value.clone(),
                        mapping.entries.get(index).cloned(),
                    )
                })
            });
            match (self.config.as_ref(), match_value) {
                (_, Some((match_value, Some(current)))) => {
                    let covering = sa::covering(&self.catalog, match_type, &match_value);
                    covering.get(selected).map(|pack| {
                        let behavior = pack.id.clone();
                        let action_value = if self.catalog.is_no_value(&behavior) {
                            String::new()
                        } else {
                            // 切换行为 ⇒ 重置为该行为默认模板（复刻 OnBehaviorChanged）
                            self.catalog.default_template_for(&behavior)
                        };
                        SelectedEntry {
                            behavior,
                            action_value,
                            ..current
                        }
                    })
                }
                _ => None,
            }
        };
        if let Some(replacement) = replacement
            && let Some(config) = self.config.as_mut()
            && let Some(mapping) = sa::find_mapping_for_type_mut(config, match_type, &id)
        {
            mapping.entries[index] = replacement;
        }
    }

    fn sa_entry_move(&mut self, match_type: &'static str, index: usize, delta: i32) {
        let id = self
            .sa_effective_selected_id(match_type)
            .unwrap_or_default();
        if let Some(config) = self.config.as_mut()
            && let Some(mapping) = sa::find_mapping_for_type_mut(config, match_type, &id)
        {
            let target = index as i64 + i64::from(delta);
            if target >= 0 && (target as usize) < mapping.entries.len() {
                mapping.entries.swap(index, target as usize);
            }
        }
    }

    fn sa_entry_value(&mut self, match_type: &'static str, index: usize, value: String) {
        let id = self
            .sa_effective_selected_id(match_type)
            .unwrap_or_default();
        if let Some(config) = self.config.as_mut()
            && let Some(mapping) = sa::find_mapping_for_type_mut(config, match_type, &id)
            && let Some(entry) = mapping.entries.get_mut(index)
        {
            entry.action_value = value;
        }
    }

    fn sa_entry_working_dir(&mut self, match_type: &'static str, index: usize, value: String) {
        let id = self
            .sa_effective_selected_id(match_type)
            .unwrap_or_default();
        if let Some(config) = self.config.as_mut()
            && let Some(mapping) = sa::find_mapping_for_type_mut(config, match_type, &id)
            && let Some(entry) = mapping.entries.get_mut(index)
        {
            entry.working_dir = value;
        }
    }

    fn sa_play_done(&mut self, result: Result<(), String>) {
        self.sa_status = match result {
            // 成功：引擎侧可见执行，不打扰（旧版 StatusText 仅承载失败）
            Ok(()) => None,
            Err(reason) => Some((reason, true)),
        };
    }

    fn sa_new_type(&mut self, kind: &'static str) {
        self.mt_dialog = true;
        self.mt_status = None;
        self.mt_test_result = None;
        self.mt_test.clear();
        self.mt_draft = self
            .config
            .as_ref()
            .map(|config| match_types_edit::MatchTypeDraft::new_draft(config, kind));
    }

    fn sa_add_type(&mut self, selected: Option<usize>) {
        if let Some(draft) = self.sa_add.as_mut() {
            draft.type_selected = selected;
            draft.checked.clear();
            draft.error = None;
        }
    }

    fn sa_add_toggle(&mut self, index: usize, checked: bool) {
        let Some(draft) = self.sa_add.as_mut() else {
            return;
        };
        let Some(selected) = draft.type_selected else {
            return;
        };
        let Some(config) = self.config.as_ref() else {
            return;
        };
        let options = sa::add_type_options(config);
        let Some(option) = options.get(selected) else {
            return;
        };
        let (match_type, match_value) = sa::add_target(config, &option.id);
        let covering = sa::covering(&self.catalog, &match_type, &match_value);
        let Some(pack) = covering.get(index) else {
            return;
        };
        let behavior = pack.id.clone();
        if checked {
            // 勾选序 = 菜单序；9 上限（复刻 BehaviorPickVm）
            if draft.checked.len() < 9 && !draft.checked.contains(&behavior) {
                draft.checked.push(behavior);
            }
        } else {
            draft.checked.retain(|existing| existing != &behavior);
        }
    }

    fn sa_add_confirm(&mut self) {
        let Some(draft) = self.sa_add.as_mut() else {
            return;
        };
        let Some(selected) = draft.type_selected else {
            return;
        };
        let Some(config) = self.config.as_ref() else {
            return;
        };
        let options = sa::add_type_options(config);
        let Some(option) = options.get(selected) else {
            return;
        };
        if draft.checked.is_empty() {
            // CanConfirm：至少勾一个行为（1104_any = 「任意」文案即缺位提示）
            draft.error = Some(i18n::t("1104_any"));
            return;
        }
        let (match_type, match_value) = sa::add_target(config, &option.id);
        // 重复条件拦截（1115）：同 (matchType, matchValue) 已配置
        if sa::mapping_exists(config, &match_type, &match_value) {
            draft.error = Some(i18n::t("1115"));
            return;
        }
        let entries: Vec<SelectedEntry> = draft
            .checked
            .iter()
            .map(|behavior| SelectedEntry {
                behavior: behavior.clone(),
                action_value: self.catalog.default_template_for(behavior),
                ..Default::default()
            })
            .collect();
        let Some(config) = self.config.as_mut() else {
            return;
        };
        config
            .selected_action
            .mappings
            .push(crate::models::SelectedMapping {
                match_type: match_type.clone(),
                match_value,
                entries,
            });
        self.sa_add = None;
    }

    fn sa_exts_edit_value(
        &mut self,
        context: &ComponentContext<Self>,
        index: usize,
        value: String,
    ) {
        self.exts_edit = Some((index, value));
        // 800ms 尾随**归一**（generation 防抖，复刻行为编辑语义）——只把后缀串
        // 归一写回内存 config（chips 数据源），落盘统一走页脚「保存配置」。
        let generation = self
            .exts_save_gen
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        let gen_slot = std::sync::Arc::clone(&self.exts_save_gen);
        let _ = context.spawn_background(move |_token| {
            std::thread::sleep(std::time::Duration::from_millis(800));
            if gen_slot.load(std::sync::atomic::Ordering::SeqCst) == generation {
                Message::SaExtsEditCommit(generation)
            } else {
                Message::Noop
            }
        });
    }

    /// 展开后缀新增入口：把该分组的「＋」方块切成输入框，并把焦点送进去。
    ///
    /// 🔴 聚焦为什么延后 150ms：`ElementRef` 的绑定在元素**发布**时才建立，
    ///    本函数跑在视图重建之前，此刻 `request_focus()` 只会返回 false（未绑定）。
    ///    所以先睡眠一拍再发 `SaExtsAddFocus`，那时新输入框已经挂到原生树上了。
    fn sa_exts_add_open(&mut self, context: &ComponentContext<Self>, index: usize) {
        self.exts_adding = Some(index);
        self.exts_add_opened_at = Some(Instant::now());
        let _ = context.spawn_background(|_token| {
            std::thread::sleep(std::time::Duration::from_millis(150));
            Message::SaExtsAddFocus
        });
    }

    /// 把焦点移到后缀新增输入框（仅当仍处于展开态）。
    fn sa_exts_add_focus(&mut self) {
        if self.exts_adding.is_some() {
            self.request_focus(FocusTarget::ExtsAdd);
        }
    }

    /// 收起后缀新增入口（点击输入框外侧）。
    ///
    /// 不做任何副作用：只是把展开态清掉，输入框中尚未提交的内容随之丢弃 ——
    /// 这正是「点外侧 = 放弃这次输入」的语义。
    ///
    /// 🔴 但必须吞掉「展开那一下自己的回声」：点击「＋」的 pointer 事件会继续冒泡到
    ///    页面根容器，紧接着送来一条 cancel。若不加时间窗口，刚展开就被收起，
    ///    表现就是「点了没反应」（用户实测）。200ms 足够区分「同一次点击」与「真的点外面」。
    fn sa_exts_add_cancel(&mut self) {
        if let Some(opened_at) = self.exts_add_opened_at {
            if opened_at.elapsed() < std::time::Duration::from_millis(200) {
                return;
            }
            self.exts_add_opened_at = None;
        }
        self.exts_adding = None;
    }

    /// 后缀新增入口的提交（界面输入框提交时把当前文本传入）。
    ///
    /// 这里先把换行符剥掉，再按逗号/空格/分号拆成多个后缀（支持一次粘贴一批）。
    fn sa_exts_add_submit(&mut self, context: &ComponentContext<Self>, index: usize, raw: String) {
        const SEPARATORS: [char; 5] = [',', ' ', ';', '，', '\r'];
        // 收起输入态：无论这次有没有成功加入，都要回到「＋」方块，
        // 否则用户会卡在输入框里（空输入回车不会产生任何 token，但入口必须复位）。
        self.exts_adding = None;
        self.exts_add_opened_at = None;

        let cleaned: String = raw.chars().filter(|c| *c != '\n' && *c != '\r').collect();
        let existing: Vec<String> = self
            .config
            .as_ref()
            .and_then(|config| config.file_groups.get(index))
            .map(|group| group.exts.clone())
            .unwrap_or_default();
        let mut merged = existing.clone();
        for piece in cleaned.split(SEPARATORS) {
            let piece = piece.trim().trim_start_matches('.');
            if piece.is_empty() {
                continue;
            }
            if !merged.iter().any(|item| item.eq_ignore_ascii_case(piece)) {
                merged.push(piece.to_string());
            }
        }
        if merged.len() == existing.len() {
            return;
        }
        self.sa_exts_edit_value(context, index, merged.join(","));
    }

    fn sa_exts_edit_commit(&mut self, generation: u64) {
        // 代际校验：有更新编辑 ⇒ 本代失效
        if self.exts_save_gen.load(std::sync::atomic::Ordering::SeqCst) != generation {
            return;
        }
        let Some((index, text)) = self.exts_edit.clone() else {
            return;
        };
        self.exts_edit = None;
        // 直接写 file_groups[index].exts（chips 数据源）+ 归一（内存态；
        // 落盘统一走页脚「保存配置」）
        let mut config_holder = self.config.clone();
        let applied = config_holder.as_mut().and_then(|config| {
            config
                .file_groups
                .get_mut(index)
                .map(|fg| fg.exts = sa::normalize_exts(&text))
        });
        if applied.is_some() {
            self.config = config_holder;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell_with_config(config: Config) -> Shell {
        Shell {
            config: Some(config),
            ..Shell::default()
        }
    }

    fn policy_of(shell: &Shell) -> OpenBilibiliConfig {
        shell
            .config
            .as_ref()
            .unwrap()
            .selected_action
            .open_bilibili
            .clone()
            .expect("open_bilibili 应已创建")
    }

    /// 两个开关只改内存态、经消息入口可达；无 config 时不 panic。
    #[test]
    fn bilibili_policy_toggles_update_config_and_ignore_missing_config() {
        // 无 config：不得 panic
        let mut shell = Shell::default();
        shell.handle_sa(
            Message::SaBilibiliPrefer(false),
            &ComponentContext::default(),
        );
        shell.handle_sa(
            Message::SaBilibiliUseForAv(true),
            &ComponentContext::default(),
        );

        // 首次设置：创建缺省节点并只改对应字段
        let mut shell = shell_with_config(Config::default());
        shell.handle_sa(
            Message::SaBilibiliPrefer(false),
            &ComponentContext::default(),
        );
        let policy = policy_of(&shell);
        assert_eq!(policy.prefer_app, "default");
        assert_eq!(policy.applies_to, "bv");

        shell.handle_sa(
            Message::SaBilibiliUseForAv(true),
            &ComponentContext::default(),
        );
        let policy = policy_of(&shell);
        assert_eq!(
            policy.prefer_app, "default",
            "use_for_av 不得改动 prefer_app"
        );
        assert_eq!(policy.applies_to, "all");

        shell.handle_sa(
            Message::SaBilibiliPrefer(true),
            &ComponentContext::default(),
        );
        let policy = policy_of(&shell);
        assert_eq!(policy.prefer_app, "piliplus");
        assert_eq!(policy.applies_to, "all", "prefer 不得改动 applies_to");

        // 已有空串节点：先补默认再写目标字段
        let config = Config {
            selected_action: crate::models::SelectedAction {
                open_bilibili: Some(OpenBilibiliConfig {
                    prefer_app: " ".into(),
                    applies_to: String::new(),
                }),
                ..Default::default()
            },
            ..Default::default()
        };
        let mut shell = shell_with_config(config);
        shell.handle_sa(
            Message::SaBilibiliUseForAv(true),
            &ComponentContext::default(),
        );
        let policy = policy_of(&shell);
        assert_eq!(policy.prefer_app, "piliplus", "空串补默认");
        assert_eq!(policy.applies_to, "all");
    }

    fn text_pack(id: &str, value: &str, template: &str) -> crate::models::BehaviorPack {
        crate::models::BehaviorPack {
            id: id.to_string(),
            name: id.to_string(),
            spec_version: 1,
            applies_to: vec![crate::models::BehaviorAppliesTo {
                kind: "textType".to_string(),
                value: Some(value.to_string()),
                ..Default::default()
            }],
            entry: crate::models::BehaviorEntry {
                kind: "builtin".to_string(),
                action: Some(id.to_string()),
                params: Some(crate::models::BehaviorEntryParams {
                    action_value: Some(template.to_string()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn entry_handlers_use_effective_selection_and_switch_updates_behavior() {
        let config = Config {
            selected_action: crate::models::SelectedAction {
                mappings: vec![crate::models::SelectedMapping {
                    match_type: MATCH_TEXT_TYPE.to_string(),
                    match_value: "path".to_string(),
                    entries: vec![SelectedEntry {
                        behavior: "action_a".to_string(),
                        action_value: "old".to_string(),
                        ..Default::default()
                    }],
                }],
                ..Default::default()
            },
            ..Default::default()
        };
        let mut shell = shell_with_config(config);
        shell.catalog = sa::SaCatalog {
            builtin: vec![
                text_pack("action_a", "path", "A:{selected}"),
                text_pack("action_b", "path", "B:{selected}"),
            ],
            user: Vec::new(),
        };

        // 用户尚未点分段标签：显式选中仍为 None，界面回退点亮第一个有 mapping 的 path
        assert_eq!(shell.sa_selected_id(MATCH_TEXT_TYPE), None);
        shell.handle_sa(
            Message::SaEntryValue {
                match_type: MATCH_TEXT_TYPE,
                index: 0,
                value: "edited".to_string(),
            },
            &ComponentContext::default(),
        );
        assert_eq!(
            shell.config.as_ref().unwrap().selected_action.mappings[0].entries[0].action_value,
            "edited"
        );

        shell.handle_sa(
            Message::SaEntrySwitch {
                match_type: MATCH_TEXT_TYPE,
                index: 0,
                selected: 1,
            },
            &ComponentContext::default(),
        );
        let switched = &shell.config.as_ref().unwrap().selected_action.mappings[0].entries[0];
        assert_eq!(switched.behavior, "action_b", "切换下拉必须写回 behavior");
        assert_eq!(switched.action_value, "B:{selected}");

        // add_behavior 使用有效选中类型；越界下拉索引收敛后回退首个未用行为（action_a）
        shell.sa_text_selected = Some(999);
        shell.add_behavior(MATCH_TEXT_TYPE);
        let entries = &shell.config.as_ref().unwrap().selected_action.mappings[0].entries;
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1].behavior, "action_a");
    }
}
