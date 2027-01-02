//! 设置面板共享控制器与状态（GPUI 前端与 `settings.exe` 后端共用）。
//!
//! WinUI 旧面板已于 2026-12-19 退役；本模块不再依赖 `windows-reactor`。

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::models::SelectedEntry;
use crate::models::{
    Action, Config, Keymap, PluginListResponse, PluginSetting, PluginSettingsResponse,
};
use crate::platform;
use crate::services::abbr;
use crate::services::api::{ApiResponse, SettingsApi};
use crate::services::backend::{BackendSession, BackendSessionOptions, resolve_settings_exe};
use crate::services::market::{self, MarketEntry};
use crate::services::selected_action::{self as sa, MATCH_FILE_EXT, MATCH_TEXT_TYPE};
use crate::services::{
    action_editor, behaviors_edit, i18n, keymap, match_types_edit, plugins, save_pipeline,
    settings, store,
};

mod glue;
mod handlers;
mod messages;
mod state;

pub use glue::resolve_deployment_root;
use glue::*;
pub use messages::*;

/// 对话框关闭结果。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DialogResult {
    Primary,
    Secondary,
    Close,
}

/// 控制器向 UI 提出的程序化聚焦目标。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FocusTarget {
    Rename,
    ExtsAdd,
}

/// GPUI 前端的控制器上下文。
///
/// 控制器只调用 `spawn_background(move |_token| -> Message)`；GPUI 适配器在
/// `apply` 返回后取出任务数组，用 `cx.background_spawn` 执行并把结果送回主线程。
pub struct ComponentContext<T> {
    tasks: std::cell::RefCell<Vec<Box<dyn FnOnce() -> Message + Send + 'static>>>,
    _marker: std::marker::PhantomData<fn() -> T>,
}

impl<T> Default for ComponentContext<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> ComponentContext<T> {
    pub fn new() -> Self {
        Self {
            tasks: std::cell::RefCell::new(Vec::new()),
            _marker: std::marker::PhantomData,
        }
    }

    pub fn spawn_background<F>(&self, work: F) -> bool
    where
        F: FnOnce(()) -> Message + Send + 'static,
    {
        self.tasks.borrow_mut().push(Box::new(move || work(())));
        true
    }

    pub fn take_tasks(&self) -> Vec<Box<dyn FnOnce() -> Message + Send + 'static>> {
        self.tasks.borrow_mut().drain(..).collect()
    }
}

/// 批 W（2026-10-08）：测试专用 `Default` —— `Shell` 是纯数据（无窗口句柄；
/// `session` 为 `Arc<Mutex<Option<_>>>`，None 即可），测试可先构造空白实例再按需
/// 置字段。`cfg_attr` 保证 release 构建零影响。
#[cfg_attr(test, derive(Default))]
pub struct Shell {
    pub nav: Vec<NavEntry>,
    pub page_index: usize,
    pub loading: bool,
    pub error: Option<String>,
    pub notice: Option<String>,
    /// 窗口拾取会话进行中（准星按钮防重入 + 置灰；会话经 spawn_background 阻塞线程）。
    pub picking: bool,
    /// 提示条是否为**错误**（红）：保存失败不再踢出整页（对齐旧版「弹窗报错、现场保留」）。
    pub notice_error: bool,
    /// 上次页脚保存发起时刻（1 秒节流，复刻 `MainViewModel.SaveCommand` 的 `useThrottleFn`）。
    pub last_save: Option<Instant>,
    pub session: SessionSlot,
    pub port: Option<u16>,
    pub config: Option<Config>,
    pub doc_md: String,
    /// 键位图页当前选中的热键（切换页面时清空，对齐旧版每页独立的 `SelectedHotkey`）。
    pub selected_hotkey: Option<String>,
    /// 缩写页命令框内容（切换页面时清空，对齐旧版每页独立的 `CmdText`）。
    pub cmd_text: String,
    /// 插件目录快照（`GET /api/plugins`；`None` = 尚未拉取成功）。
    pub plugin_catalog: Option<PluginListResponse>,
    /// 插件目录加载中。
    pub plugins_loading: bool,
    /// 插件页搜索框内容（2026-12-14，对齐 Flow Launcher 的插件过滤）。
    ///
    /// 空 = 不过滤。匹配插件显示名与描述（大小写不敏感的子串匹配 ——
    /// Flow 用的是 FuzzySearch，但 KeyFlux 面板没有模糊匹配服务，
    /// 子串匹配对「按名字找插件」这个场景足够，且行为可预测）。
    pub plugins_filter: String,
    /// 插件目录加载告警（逐包错误汇总；**带重试按钮**，语义 = 重新拉目录）。
    pub plugins_error: Option<String>,
    /// 插件页一次性操作失败（导入/删除；纯文字横幅，**无重试**——复刻旧版分流）。
    pub plugins_action_error: Option<String>,
    /// 插件页一次性操作回显（导入/删除成功提示）。
    pub plugin_status: Option<String>,
    /// 插件市场对话框是否打开。
    pub market_open: bool,
    /// 市场条目（目录序）。
    pub market_entries: Vec<MarketEntry>,
    /// 市场目录拉取中。
    pub market_loading: bool,
    /// 市场目录拉取失败原因。
    pub market_error: Option<String>,
    /// 安装成功回显。
    pub market_status: Option<String>,
    /// 插件设置对话框：当前插件 id。
    pub ps_id: Option<String>,
    /// 插件设置对话框：设置行（声明序）。
    pub ps_rows: Vec<(PluginSetting, String)>,
    /// 插件设置对话框：加载中。
    pub ps_loading: bool,
    /// 插件设置对话框：加载/校验失败原因（非空时以红字呈现）。
    pub ps_error: Option<String>,
    /// 插件设置是否展开。
    ///
    /// 2026-12-14 起**不再是 ContentDialog**：设置直接在插件卡下方内联展开
    /// （对齐 Flow Launcher 的 Expander 形态）。`ps_id` 仍是「当前展开哪个插件」，
    /// 同一时刻只允许一个（点另一个会切换）。
    pub ps_open: bool,
    /// 「删除映射」确认框是否打开（1109 文案）。
    pub sa_delete_confirm: bool,
    /// 选中动作页页内状态条（▶ 执行失败等；`(文本, 是否错误)`）。
    pub sa_status: Option<(String, bool)>,
    /// 「添加映射」弹窗草稿（`None` = 关闭）。
    pub sa_add: Option<SaAddDraft>,
    /// 选项页「界面主题」偏好（浅/深/跟随系统；持久化于 `data/ui-prefs.json`）。
    pub theme_preference: crate::services::ui_prefs::ThemePreference,
    /// 侧栏分组折叠状态；下标由 [`NavGroup::index`] 给出（0 = 键盘模式组，1 = 鼠标模式组）。
    ///
    /// 纯 UI 状态：不进入配置、撤销栈与保存队列。
    pub nav_group_collapsed: [bool; 2],
    /// 「管理匹配类型」对话框是否打开。
    pub mt_dialog: bool,
    /// 文件后缀卡内联后缀编辑器：(分组下标, 未落盘文本)——None = 干净态。
    pub exts_edit: Option<(usize, String)>,
    /// 后缀新增入口的展开态：Some(分组下标) = 该分组的「＋」已展开成输入框。
    /// None = 收起态（只显示「＋」方块）。
    pub exts_adding: Option<usize>,
    /// 后缀新增入口最近一次展开的时刻。
    ///
    /// 🔴 用途：点击「＋」时，这次 pointer 事件会**继续冒泡**到页面根容器的
    ///    「点击外部收起」监听，紧接着又送来一条 `SaExtsAddCancel` ——
    ///    若不处理，展开态会被自己的点击立刻收起（用户实测：「点＋后样式没变」）。
    ///    展开后 200ms 内的 cancel 一律视为这次展开自身的回声，忽略。
    pub exts_add_opened_at: Option<Instant>,
    /// 热键捕获进行中（页头键帽显示「请按键…」并等待钩子返回）。
    pub hotkey_capturing: bool,
    /// 模式页触发键捕获进行中（`Some(keymap id)` = 该模式的键帽显示「请按键…」）。
    ///
    /// 与 [`Self::hotkey_capturing`]（选中动作页）分开记：两页各自有捕获入口，
    /// 而模式页有多个 keymap，必须按 id 区分是哪一行在等待按键。
    pub scheme_capturing: Option<i32>,
    /// 右键分组「删除」确认框里待删的分组名（`None` = 对话框未打开）。
    pub sa_group_delete: Option<String>,
    /// 右键「删除模式」确认框里待删的 keymap id（`None` = 对话框未打开）。
    pub mode_delete: Option<i32>,
    /// 撤销栈：每次配置变更**之前**的快照（栈顶 = 最近一次可撤销的状态）。
    ///
    /// 只存「变更前」，所以撤销 = 弹出栈顶覆盖当前 config。
    /// 上限 50：每份是完整 `Config` 克隆，堆占用随条数线性增长。
    pub undo_stack: Vec<Config>,
    /// 上一条入栈操作的类型 + 时刻，用于把**连续同类操作**合并成一步。
    ///
    /// 典型场景：输入框逐字输入会为每个字符产生一条消息 —— 若不合并，
    /// 撤销一次只退一个字符，用户体感是「撤销没反应」。800ms 内的同类消息
    /// 视为同一次编辑，只保留最早的快照。
    pub undo_last: Option<(std::mem::Discriminant<Message>, Instant)>,

    /// 正在内联重命名的模式（keymap id；`None` = 不在编辑态）。
    pub renaming: Option<i32>,
    /// 重命名输入框当前内容（Enter 定稿时以它为准）。
    pub rename_text: String,
    /// 重名提示弹窗内容（冲突目标名；`None` = 弹窗未打开）。
    ///
    /// 弹窗期间 `renaming` / `rename_text` 保留（点确定后继续编辑）；
    /// 打开弹窗导致的输入框失焦不算取消。
    pub rename_conflict: Option<String>,
    /// GPUI 前端的程序化聚焦请求。
    pub focus_request: Option<FocusTarget>,
    /// 本次会话删过模式（仅内存；保存成功后复位）。
    ///
    /// 为什么单独记：删除是「配置里少了一项」，没有 `is_new` 那样的项级标记可查，
    /// 页脚提示需要它才能覆盖删除场景（用户实测反馈过漏提示）。
    pub modes_removed: bool,
    /// 上次落盘时各模式的启用态（`(keymap id, enable)` 快照）。
    ///
    /// 用途：开关只改内存，页脚要能判断「启用态是否有未保存的改动」。
    /// 用快照而非项级标记：用户把开关拨回原值时应自动消掉提示。
    pub saved_enable: Vec<(i32, bool)>,
    /// 尾随归一代际（800ms 防抖只做**内存**归一，落盘统一走页脚保存）。
    pub exts_save_gen: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// 匹配类型编辑草稿（`None` = 未进入编辑/已清）。
    pub mt_draft: Option<match_types_edit::MatchTypeDraft>,
    /// 匹配类型对话框内状态条。
    pub mt_status: Option<(String, bool)>,
    /// 「试一下」示例内容。
    pub mt_test: String,
    /// 「试一下」结果（Ok = 命中预览文本；Err = 失败原因）。
    pub mt_test_result: Option<Result<String, String>>,
    /// 「管理行为」对话框是否打开。
    pub bh_dialog: bool,
    /// 行为目录选中项（内置在前；`None` = 未选）。
    pub bh_selected: Option<usize>,
    /// 行为编辑草稿（`None` = 展示只读详情占位）。
    pub bh_draft: Option<behaviors_edit::BehaviorDraft>,
    /// 行为对话框内状态条。
    pub bh_status: Option<(String, bool)>,
    /// 「编辑使用指南」对话框是否打开。
    pub guide_edit_open: bool,
    /// 指南编辑框内容。
    pub guide_edit_text: String,
    /// 自定义热键动作编辑对话框：当前编辑的行（`Some(row)` = 打开，keymap id=1）。
    pub hotkey_editor_row: Option<usize>,
    /// 暂存变更队列（保存策略：一切修改先入队，页脚「保存配置」统一提交）。
    pub pending: save_pipeline::PendingQueue,
    /// 选项页「触发延时」分区当前选中的方案（`nav` 中 id>4 方案的下标）。
    pub delay_scheme: usize,
    /// 选项页一次性提示（开机自启结果 / 保存校验失败原因）。
    pub settings_notice: Option<String>,
    /// 部署根路径（`<deploy>`；用于 UI 偏好落盘（ui-prefs.json）与 CLI 模式静态站目录定位）。
    pub data_root: Option<std::path::PathBuf>,
    /// 行为目录快照（选中动作页；`GET /api/behaviors`）。
    pub catalog: sa::SaCatalog,
    /// 选中动作页：文本卡当前点亮的 toggle id。
    pub sa_text_sel: Option<String>,
    /// 选中动作页：文件卡当前点亮的 toggle id。
    pub sa_file_sel: Option<String>,
    /// 选中动作页：文本卡「添加行为」下拉当前索引。
    pub sa_text_selected: Option<usize>,
    /// 选中动作页：文件卡「添加行为」下拉当前索引。
    pub sa_file_selected: Option<usize>,
    /// 选中动作页：热键已改未保存（保存成功后复位，对齐旧版 `HotkeyPendingSave`）。
    pub hotkey_pending_save: bool,
    /// 选中动作页热键与既有占用集冲突（1025 红字提示）。
    pub sa_hotkey_conflict: bool,
    /// 当前窗口分组（复刻 `store.windowGroupID`）。
    pub window_group_id: i32,
}

impl Shell {
    /// 构造控制器（不依赖窗口）；GPUI 适配器在启动时调用。
    pub fn new_controller() -> Self {
        let session: SessionSlot = Arc::new(Mutex::new(None));
        Self {
            nav: Vec::new(),
            page_index: 0,
            loading: true,
            error: None,
            notice: None,
            picking: false,
            notice_error: false,
            last_save: None,
            session,
            port: None,
            config: None,
            doc_md: String::new(),
            selected_hotkey: None,
            cmd_text: String::new(),
            plugin_catalog: None,
            plugins_loading: false,
            plugins_filter: String::new(),
            plugins_error: None,
            plugins_action_error: None,
            plugin_status: None,
            market_open: false,
            market_entries: Vec::new(),
            market_loading: false,
            market_error: None,
            market_status: None,
            ps_id: None,
            ps_rows: Vec::new(),
            ps_loading: false,
            ps_error: None,
            ps_open: false,
            sa_delete_confirm: false,
            sa_status: None,
            sa_add: None,
            theme_preference: crate::services::ui_prefs::ThemePreference::System,
            nav_group_collapsed: [false; 2],
            mt_dialog: false,
            exts_edit: None,
            exts_adding: None,
            exts_add_opened_at: None,
            hotkey_capturing: false,
            scheme_capturing: None,
            sa_group_delete: None,
            mode_delete: None,
            undo_stack: Vec::new(),
            undo_last: None,
            focus_request: None,
            renaming: None,
            rename_text: String::new(),
            rename_conflict: None,
            modes_removed: false,
            saved_enable: Vec::new(),
            exts_save_gen: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
            mt_draft: None,
            mt_status: None,
            mt_test: String::new(),
            mt_test_result: None,
            bh_dialog: false,
            bh_selected: None,
            bh_draft: None,
            bh_status: None,
            guide_edit_open: false,
            guide_edit_text: String::new(),
            hotkey_editor_row: None,
            delay_scheme: 0,
            settings_notice: None,
            data_root: None,
            catalog: sa::SaCatalog::default(),
            pending: save_pipeline::PendingQueue::default(),
            sa_text_sel: None,
            sa_file_sel: None,
            sa_text_selected: None,
            sa_file_selected: None,
            hotkey_pending_save: false,
            sa_hotkey_conflict: false,
            window_group_id: 0,
        }
    }

    /// 启动后端连接并把结果送进 `AppCtx` 的后台任务队列。
    pub fn start_backend(&self, context: &ComponentContext<Self>) {
        let slot = Arc::clone(&self.session);
        context.spawn_background(move |_token| load_backend(slot));
    }

    /// 控制器请求程序化聚焦：记录一次待取请求，由 GPUI 前端消费。
    pub fn request_focus(&mut self, target: FocusTarget) {
        self.focus_request = Some(target);
    }

    /// GPUI 前端读取并清空聚焦请求。
    pub fn take_focus_request(&mut self) -> Option<FocusTarget> {
        self.focus_request.take()
    }

    /// 面板消息总分发: 按变体域转发到 `app::handlers::*` 的 `handle_*` (2026-10-07 拆分)。
    ///
    /// 本函数只做**路由**, 不含业务逻辑: 各域臂体在 `app/handlers/<域>.rs`,
    /// 由脚本按变体前缀机械迁移、逐字未改。仍 match 全部变体 ⇒ 穷尽性由编译器保证。
    ///
    /// `too_many_lines` 豁免：本函数是**纯路由分发表**，新增一个消息就多一行臂，
    /// 行数随消息变体线性增长而非逻辑复杂度 —— 再拆只能多套一层转发，反而把
    /// 「哪个变体归哪个域」从一处摊到两处。
    #[allow(clippy::too_many_lines)]
    pub fn apply(&mut self, message: Message, context: &ComponentContext<Self>) {
        use Message::*;
        // 🔴 撤销快照：处理前留一份 config，处理完发现真的变了才入栈。
        //    用 `discriminant` 识别「同类操作」以便合并连续输入（见 `undo_last` 文档）。
        let undo_before = self.config.clone();
        let undo_kind = std::mem::discriminant(&message);
        // 结构性操作不许与上一步合并；撤销本身不记录（见 handlers/undo.rs 的 UndoMode 文档）。
        let undo_mode = Self::undo_mode(&message);
        match message {
            Undo => self.undo_last_change(),
            // 键位 / 选项 / 导航域
            Nav(..)
            | NavMenu(..)
            | AddMode
            | DeleteMode(..)
            | ModeDeleteAsk(..)
            | ModeDeleteConfirmed
            | ModeDeleteCancelled
            | RenameStart(..)
            | RenameText(..)
            | RenameSubmit(..)
            | RenameCommit
            | RenameCancel
            | RenameBlur
            | RenameDuplicateDismiss
            | SchemeHotkeyCaptureStart(..)
            | SchemeHotkeyCaptured(..)
            | NavGroupToggle(..)
            | ThemePreferenceChanged(..)
            | SelectKey(..)
            | CmdText(..)
            | Noop
            | SelectWindowGroup(..)
            | SelectActionType(..)
            | EditField(..)
            | SelectRadio { .. }
            | SelectPluginAction { .. }
            | WindowSpy
            | Ready { .. }
            | Failed(..)
            | Retry
            | Save
            | SaveFinished(..)
            | PickWindow
            | WindowPicked(..)
            | StartupToggle(..)
            | Opt(..)
            | DelayScheme(..) => self.handle_keymap(message, context),
            // 杂项域（通知 / 自定义热键编辑 / 查看引擎日志）
            ClearNotice
            | Notice(..)
            | CustomHotkeyEdit(..)
            | CustomHotkeyEditClose
            | OpenEngineLog => self.handle_misc(message, context),
            // 选中动作域
            SaHotkey(..)
            | SaHotkeyCaptureStart
            | SaHotkeyCaptured(..)
            | SaGroupDeleteAsk { .. }
            | SaGroupDeleteConfirmed
            | SaGroupDeleteCancelled
            | SaEnable(..)
            | SaBilibiliPrefer(..)
            | SaBilibiliUseForAv(..)
            | SaSelectToggle { .. }
            | SaDeleteAsk
            | SaDeleteCancelled
            | SaDeleteConfirmed
            | SaPlaySample
            | SaSelectBehavior { .. }
            | SaAddBehavior { .. }
            | SaRemoveEntry { .. }
            | SaEntrySwitch { .. }
            | SaEntryMove { .. }
            | SaEntryValue { .. }
            | SaEntryWorkingDir { .. }
            | SaPlayDone(..)
            | SaAddOpen
            | SaNewType { .. }
            | SaAddCancel
            | SaAddType(..)
            | SaAddToggle(..)
            | SaAddConfirm
            | SaExtsEditValue(..)
            | SaExtsEditCommit(..)
            | SaExtsAddOpen(..)
            | SaExtsAddSubmit(..)
            | SaExtsAddCancel
            | SaExtsAddFocus => self.handle_sa(message, context),
            // 匹配类型域
            MatchTypesOpen | MatchTypesClose | MatchTypesSelect(..) | MtNew | MtLabel(..)
            | MtLabelEn(..) | MtKind(..) | MtRuleOp(..) | MtRuleValue(..) | MtRuleAdd
            | MtRuleRemove(..) | MtExts(..) | MtSave(..) | MtDelete | MtTest(..) | MtTestRun
            | MtTestDone(..) => self.handle_mt(message, context),
            // 行为库域
            BehaviorsOpen | BehaviorsClose | BhSelect(..) | BhNew | BhName(..) | BhId(..)
            | BhDescription(..) | BhAppliesKind(..) | BhAppliesValue(..) | BhAppliesDefault(..)
            | BhAppliesAdd | BhAppliesRemove(..) | BhBaseAction(..) | BhTemplate(..)
            | BhWorkingDir(..) | BhSave | BhDelete | BehaviorsLoaded(..) => {
                self.handle_bh(message, context)
            }
            // 使用指南域
            GuideEditOpen | GuideEditValue(..) | GuideEditReset | GuideEditClose
            | GuideEditSave => self.handle_guide(message, context),
            // 插件域
            PluginsReload
            | PluginsLoaded(..)
            | PluginsFilter(..)
            | PluginToggle { .. }
            | PluginDelete(..)
            | PluginImport
            | PluginsMarket => self.handle_plugin(message, context),
            // 插件市场域
            MarketReload | MarketLoaded(..) | MarketInstall { .. } | MarketClosed => {
                self.handle_market(message, context)
            }
            // 插件设置域
            PsValue(..) | PsPickFile(..) | PsLoaded { .. } | PsClosed(..) | PluginConfigure(..) => {
                self.handle_ps(message, context)
            }
        }
        // 处理完才知道配置有没有真的变 —— 变了才记一笔可撤销状态。
        self.record_undo(undo_before, undo_kind, undo_mode);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::handlers::undo::UndoMode;
    use crate::models::{Keymap, Options};

    fn keymap(id: i32, name: &str, hotkey: &str, enable: bool) -> Keymap {
        Keymap {
            id,
            name: name.to_string(),
            hotkey: hotkey.to_string(),
            enable,
            ..Default::default()
        }
    }

    #[test]
    fn nav_starts_with_three_fixed_entries() {
        let config = Config::default();
        let nav = build_nav(&config.keymaps);
        assert_eq!(nav.len(), 3);
        assert_eq!(nav[0].tag, "home");
        assert_eq!(nav[1].tag, "action");
        assert_eq!(nav[2].tag, "plugins");
        assert_eq!(nav[0].kind, PageKind::Guide);
        assert_eq!(nav[1].kind, PageKind::SelectedAction);
        assert_eq!(nav[2].kind, PageKind::Plugins);
    }

    #[test]
    fn nav_includes_all_modes_and_only_enabled_others() {
        let config = Config {
            options: Options::default(),
            keymaps: vec![
                keymap(1, "Custom", "f1", true),   // id=1 不入导航
                keymap(5, "我的模式", "j", true),  // 自定义 name
                keymap(6, "", "k", true),          // name 空 ⇒ 用 hotkey
                keymap(7, "禁用模式", "l", false), // 模式组：禁用仍在侧栏（灰显）
                keymap(8, "快捷键", "m", false),   // 非模式：未启用 ⇒ 不入导航
            ],
            ..Default::default()
        };
        let nav = build_nav(&config.keymaps);
        let tags: Vec<&str> = nav.iter().map(|entry| entry.tag.as_str()).collect();
        assert_eq!(
            tags,
            vec![
                "home", "action", "plugins", "keymap-5", "keymap-6", "keymap-7"
            ]
        );
        assert_eq!(nav[3].label, "我的模式");
        assert_eq!(nav[4].label, "k", "name 为空时回退 hotkey");
        assert_eq!(nav[3].kind, PageKind::Keymap(5));
        assert!(nav[3].enabled && nav[4].enabled, "启用项标记为 enabled");
        assert!(!nav[5].enabled, "禁用模式仍在侧栏，但标记为未启用（灰显）");
        assert_eq!(nav[5].group, Some(NavGroup::KeyboardModes));
    }

    #[test]
    fn nav_routes_keymap_ids_to_page_kinds() {
        let config = Config {
            keymaps: vec![
                keymap(2, "Command", "caps", true),
                keymap(3, "Abbreviation", "tab", true),
                keymap(4, "Settings", "f12", true),
            ],
            ..Default::default()
        };
        let nav = build_nav(&config.keymaps);
        assert_eq!(nav[3].kind, PageKind::Abbr(2));
        assert_eq!(nav[4].kind, PageKind::Abbr(3));
        assert_eq!(nav[5].kind, PageKind::Settings);
        // id=4 的标题固定取 i18n（不吃 config name）
        assert_ne!(nav[5].label, "Settings");
    }

    #[test]
    fn nav_is_empty_of_keymaps_when_all_disabled() {
        let config = Config {
            keymaps: vec![keymap(5, "A", "j", false), keymap(6, "B", "k", false)],
            ..Default::default()
        };
        assert_eq!(build_nav(&config.keymaps).len(), 3);
    }

    /// 分组判定：鼠标触发键优先；否则按配置里的方案名是否含「模式」入键盘模式组。
    ///
    /// 键盘模式仍按名字规则（不按 id 白名单）—— CapsLock 方案因此改名为
    /// 「CapsLock 模式」；鼠标模式按 keymap.hotkey 判定，名字不含「模式」也能进组。
    #[test]
    fn nav_group_rule_mouse_hotkey_first_then_name() {
        assert_eq!(
            nav_group_of(&keymap(5, "F 模式", "f", true)),
            Some(NavGroup::KeyboardModes)
        );
        assert_eq!(
            nav_group_of(&keymap(6, "CapsLock 模式", "*CapsLock", true)),
            Some(NavGroup::KeyboardModes)
        );
        assert_eq!(
            nav_group_of(&keymap(7, "Tab 模式", "Tab", true)),
            Some(NavGroup::KeyboardModes)
        );
        assert_eq!(
            nav_group_of(&keymap(8, "CapsLock", "f", true)),
            None,
            "旧名字不含「模式」⇒ 不进组"
        );
        assert_eq!(
            nav_group_of(&keymap(9, "Command", "capslockAbbr", true)),
            None
        );
        assert_eq!(nav_group_of(&keymap(10, "", "k", true)), None);
        for hotkey in [
            "RButton",
            "XButton1",
            "*XButton2",
            "MButton",
            "LButton",
            "WheelUp",
            "WheelDown",
            "WheelLeft",
            "WheelRight",
            "!RButton",
            "{RButton}",
        ] {
            assert_eq!(
                nav_group_of(&keymap(16, "鼠标右键", hotkey, true)),
                Some(NavGroup::MouseModes),
                "{hotkey} 应归鼠标模式组"
            );
        }
        assert_eq!(
            nav_group_of(&keymap(17, "侧键 模式", "XButton1", true)),
            Some(NavGroup::MouseModes),
            "名字含「模式」但鼠标触发 ⇒ 鼠标模式组优先"
        );
    }

    /// 组内项仍以扁平顺序留在 nav 里（page_index 依赖它），只是带上分组标记。
    #[test]
    fn nav_marks_mode_keymaps_for_grouping() {
        let config = Config {
            keymaps: vec![
                keymap(5, "CapsLock 模式", "*CapsLock", true),
                keymap(9, "F 模式", "f", true),
                keymap(2, "Command", "capslockAbbr", true),
                keymap(7, "禁用模式", "l", false),
            ],
            ..Default::default()
        };
        let nav = build_nav(&config.keymaps);

        let grouped: Vec<&str> = nav
            .iter()
            .filter(|entry| entry.group == Some(NavGroup::KeyboardModes))
            .map(|entry| entry.label.as_str())
            .collect();
        assert_eq!(
            grouped,
            vec!["CapsLock 模式", "F 模式", "禁用模式"],
            "禁用的模式仍留在组内"
        );

        // 禁用的模式留在组内，只是标记为未启用。
        assert!(
            nav.iter()
                .any(|entry| entry.label == "禁用模式" && !entry.enabled)
        );
        // 固定页与特殊方案留在顶层。
        assert_eq!(nav[0].group, None);
        assert!(nav.iter().any(
            |entry| matches!(entry.label.as_str(), "命令" | "Command") && entry.group.is_none()
        ));
    }

    /// 鼠标触发的方案（含禁用的、名字不含「模式」的旧方案）都进「鼠标模式」组；
    /// 名字含「模式」的键盘方案留在「键盘模式」组。
    #[test]
    fn nav_marks_mouse_keymaps_for_mouse_group() {
        let config = Config {
            keymaps: vec![
                keymap(5, "CapsLock 模式", "*CapsLock", true),
                keymap(16, "右键模式", "RButton", false),
                keymap(17, "侧键模式", "XButton1", true),
                keymap(18, "鼠标中键", "MButton", true),
                keymap(2, "Command", "capslockAbbr", true),
            ],
            ..Default::default()
        };
        let nav = build_nav(&config.keymaps);
        let keyboard: Vec<&str> = nav
            .iter()
            .filter(|entry| entry.group == Some(NavGroup::KeyboardModes))
            .map(|entry| entry.label.as_str())
            .collect();
        assert_eq!(keyboard, vec!["CapsLock 模式"]);
        let mouse: Vec<&str> = nav
            .iter()
            .filter(|entry| entry.group == Some(NavGroup::MouseModes))
            .map(|entry| entry.label.as_str())
            .collect();
        assert_eq!(mouse, vec!["右键模式", "侧键模式", "鼠标中键"]);
        assert!(
            nav.iter()
                .any(|entry| entry.label == "右键模式" && !entry.enabled),
            "禁用的鼠标模式仍留在鼠标模式组并灰显"
        );
        assert!(nav.iter().any(
            |entry| matches!(entry.label.as_str(), "命令" | "Command") && entry.group.is_none()
        ));
    }

    /// 新增/改名时的名称归一化：补「模式」后缀、空名兜底、重名加序号。
    ///
    /// 这几条是「新增模式」最容易出错的地方 —— 补后缀漏了会让项掉出分组，
    /// 重名漏了会让两个模式在侧栏完全同名。
    #[test]
    fn unique_mode_name_normalizes_and_dedups() {
        let mut keymaps = vec![keymap(5, "CapsLock 模式", "*CapsLock", true)];
        // 空名 / 全空白 ⇒ 默认名
        assert_eq!(unique_mode_name(&keymaps, "", None), "新模式");
        assert_eq!(unique_mode_name(&keymaps, "   ", None), "新模式");
        // 不含「模式」⇒ 补后缀（否则会掉出分组）
        assert_eq!(unique_mode_name(&keymaps, "foo", None), "foo 模式");
        assert_eq!(unique_mode_name(&keymaps, "  foo  ", None), "foo 模式");
        // 已经带「模式」不重复加
        assert_eq!(unique_mode_name(&keymaps, "F 模式", None), "F 模式");
        // 鼠标模式同样以「模式」结尾：缺后缀或「模式」不在结尾时统一补上
        assert_eq!(unique_mode_name(&keymaps, "右键", None), "右键 模式");
        assert_eq!(
            unique_mode_name(&keymaps, "模式测试", None),
            "模式测试 模式"
        );
        // 重名 ⇒ 序号插在「模式」之前，名称仍以「模式」结尾
        keymaps.push(keymap(18, "新模式", "", true));
        assert_eq!(unique_mode_name(&keymaps, "", None), "新 2 模式");
        assert!(
            unique_mode_name(&keymaps, "", None).ends_with("模式"),
            "重名去重后「模式」后不得再出现其它字符"
        );
        // 排除自身 ⇒ 改名不会和自己撞
        assert_eq!(unique_mode_name(&keymaps, "新模式", Some(18)), "新模式");
    }

    /// 出厂配置中任何含「模式」的模式名都必须以「模式」结尾：不允许出现
    /// `分号模式( ; )` 这类「模式」后还带其它字符的名称。
    #[test]
    fn factory_mode_names_end_with_suffix() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../../data/config.json"))
                .expect("出厂配置应为合法 JSON");
        let keymaps = config["keymaps"]
            .as_array()
            .expect("出厂配置缺少 keymaps[]");
        for km in keymaps {
            let name = km["name"].as_str().unwrap_or_default();
            if name.contains("模式") {
                assert!(name.ends_with("模式"), "模式名不符合「以模式结尾」：{name}");
            }
        }
    }

    /// 删除菜单项的 label 解析必须与 `nav_menu` 的构造严格成对。
    #[test]
    fn parse_delete_label_extracts_mode_name() {
        let del = i18n::t("2633");
        assert_eq!(
            parse_delete_label(&format!("{del}「F 模式」")),
            Some("F 模式".to_string())
        );
        assert_eq!(
            parse_delete_label(&format!("{del}「CapsLock 模式」")),
            Some("CapsLock 模式".to_string())
        );
        // 不是删除项 ⇒ 不认，避免误删
        assert_eq!(parse_delete_label(&i18n::t("2630")), None);
        assert_eq!(parse_delete_label(&del), None);
    }

    /// 删除只改内存：命中项被移除；删的是当前页则选中回到首页。
    #[test]
    fn delete_mode_removes_and_moves_off_its_page() {
        let mut shell = Shell {
            config: Some(Config {
                keymaps: vec![
                    keymap(5, "CapsLock 模式", "*CapsLock", true),
                    keymap(9, "F 模式", "f", true),
                ],
                ..Default::default()
            }),
            ..Shell::default()
        };
        let keymaps = shell.config.as_ref().unwrap().keymaps.clone();
        shell.nav = build_nav(&keymaps);
        shell.page_index = shell
            .nav
            .iter()
            .position(|entry| entry.tag == "keymap-9")
            .expect("F 模式应入导航");

        shell.delete_mode(9);

        assert!(
            shell
                .config
                .as_ref()
                .unwrap()
                .keymaps
                .iter()
                .all(|km| km.id != 9),
            "F 模式必须从内存配置里移除"
        );
        assert_eq!(shell.page_index, 0, "删的是当前页 ⇒ 选中回到首页");
        assert!(
            shell.nav.iter().all(|entry| entry.tag != "keymap-9"),
            "导航不应再含已删项"
        );
    }

    /// `RenameCancel` 只退出编辑态：不改名称、不删除任何模式（含 `is_new` 的新增模式），
    /// 当前页保持在该模式上。
    #[test]
    fn rename_cancel_keeps_mode_and_current_page() {
        let ctx: ComponentContext<Shell> = ComponentContext::default();
        let mut shell = Shell {
            config: Some(Config {
                keymaps: vec![keymap(5, "CapsLock 模式", "*CapsLock", true)],
                ..Default::default()
            }),
            ..Shell::default()
        };

        shell.apply(Message::AddMode, &ctx);
        let new_id = shell
            .config
            .as_ref()
            .unwrap()
            .keymaps
            .iter()
            .find(|km| km.is_new)
            .expect("AddMode 应追加临时模式")
            .id;
        shell.apply(Message::Nav(Some(format!("keymap-{new_id}"))), &ctx);
        assert_eq!(
            shell.nav.get(shell.page_index).map(|entry| &entry.kind),
            Some(&PageKind::Keymap(new_id)),
            "新增模式应可导航选中"
        );
        shell.apply(Message::RenameStart(new_id), &ctx);
        shell.apply(Message::RenameText("草稿".to_string()), &ctx);
        shell.apply(Message::RenameCancel, &ctx);

        assert!(
            shell
                .config
                .as_ref()
                .unwrap()
                .keymaps
                .iter()
                .any(|km| km.id == new_id),
            "取消重命名不得删除新增模式"
        );
        assert_eq!(shell.renaming, None, "取消后退出编辑态");
        assert!(shell.rename_text.is_empty(), "取消后丢弃草稿");
        assert_eq!(
            shell.nav.get(shell.page_index).map(|entry| &entry.kind),
            Some(&PageKind::Keymap(new_id)),
            "取消重命名不应切走当前页"
        );
    }

    /// 侧栏分组折叠是纯 UI 状态：两次切换往返、两组互不影响，
    /// 且不改动 config、不入撤销栈、不产生待保存队列。
    #[test]
    fn nav_group_toggle_switches_independently_without_touching_config() {
        let ctx: ComponentContext<Shell> = ComponentContext::default();
        let mut shell = Shell {
            config: Some(Config {
                keymaps: vec![keymap(5, "CapsLock 模式", "*CapsLock", true)],
                ..Default::default()
            }),
            ..Shell::default()
        };
        assert_eq!(shell.nav_group_collapsed, [false; 2], "默认两组均展开");
        let config_before = shell.config.clone();

        shell.apply(Message::NavGroupToggle(NavGroup::KeyboardModes), &ctx);
        assert_eq!(
            shell.nav_group_collapsed,
            [true, false],
            "切一次键盘组折叠；鼠标组不受影响"
        );
        shell.apply(Message::NavGroupToggle(NavGroup::KeyboardModes), &ctx);
        assert_eq!(
            shell.nav_group_collapsed,
            [false, false],
            "再切一次键盘组展开；鼠标组仍不受影响"
        );

        shell.apply(Message::NavGroupToggle(NavGroup::MouseModes), &ctx);
        assert_eq!(
            shell.nav_group_collapsed,
            [false, true],
            "鼠标组独立切换；键盘组保持展开"
        );

        assert!(shell.undo_stack.is_empty(), "纯 UI 折叠不得入撤销栈");
        assert!(shell.undo_last.is_none(), "纯 UI 折叠不得改撤销合并状态");
        assert!(shell.pending.is_empty(), "纯 UI 折叠不得入保存队列");
        assert_eq!(shell.config, config_before, "纯 UI 折叠不得改动 config");
    }

    /// 新增模式会把键盘模式组重新展开（防止新行与重命名输入框被折叠隐藏），
    /// 同时不得改动鼠标模式组的折叠状态。
    #[test]
    fn add_mode_expands_keyboard_group_only() {
        let ctx: ComponentContext<Shell> = ComponentContext::default();
        let mut shell = Shell {
            config: Some(Config {
                keymaps: vec![keymap(5, "CapsLock 模式", "*CapsLock", true)],
                ..Default::default()
            }),
            nav_group_collapsed: [true, true],
            ..Shell::default()
        };

        shell.apply(Message::AddMode, &ctx);

        assert!(
            !shell.nav_group_collapsed[NavGroup::KeyboardModes.index()],
            "AddMode 后键盘模式组必须展开"
        );
        assert!(
            shell.nav_group_collapsed[NavGroup::MouseModes.index()],
            "AddMode 只展开键盘组，不改动鼠标组"
        );
        assert!(
            shell
                .config
                .as_ref()
                .unwrap()
                .keymaps
                .iter()
                .any(|km| km.is_new),
            "AddMode 应在内存配置中追加临时模式"
        );
    }

    /// `NavGroupToggle` 必须保持 `record_undo` 的合并窗口原样：
    /// 不清 `undo_last`、不改时间戳、不追加撤销栈、不入保存队列。
    #[test]
    fn nav_group_toggle_preserves_undo_merge_window() {
        let ctx: ComponentContext<Shell> = ComponentContext::default();
        let mut shell = Shell {
            config: Some(Config {
                keymaps: vec![keymap(5, "CapsLock 模式", "*CapsLock", true)],
                ..Default::default()
            }),
            renaming: Some(5),
            ..Shell::default()
        };

        // 先产生一条真实的文本编辑撤销点（重命名提交会改 config）。
        shell.apply(Message::RenameSubmit("F".to_string()), &ctx);
        assert_eq!(shell.undo_stack.len(), 1, "文本编辑应入栈一条撤销点");
        let (kind_before, at_before) = shell.undo_last.expect("文本编辑后应有撤销合并状态");
        let stack_before = shell.undo_stack.clone();
        assert!(shell.pending.is_empty(), "重命名提交不产生待保存项");

        // 纯 UI 折叠：不得清掉/改写合并窗口，也不得追加撤销点或保存项。
        shell.apply(Message::NavGroupToggle(NavGroup::KeyboardModes), &ctx);

        assert!(
            shell.nav_group_collapsed[NavGroup::KeyboardModes.index()],
            "折叠本身应生效"
        );
        assert_eq!(shell.undo_stack.len(), 1, "折叠不得追加撤销点");
        assert_eq!(shell.undo_stack, stack_before, "折叠不得改写撤销栈内容");
        let (kind_after, at_after) = shell.undo_last.expect("折叠不得清空撤销合并状态");
        assert!(kind_after == kind_before, "折叠不得改变合并消息类型");
        assert!(at_after == at_before, "折叠不得刷新 800ms 合并窗口时间戳");
        assert!(shell.pending.is_empty(), "纯 UI 折叠不得入保存队列");
    }

    /// 右键删除模式先进入确认态：只记录待删 id，不立即改配置。
    #[test]
    fn mode_delete_ask_defers_removal_until_confirmed() {
        let ctx: ComponentContext<Shell> = ComponentContext::default();
        let mut shell = Shell {
            config: Some(Config {
                keymaps: vec![
                    keymap(5, "CapsLock 模式", "*CapsLock", true),
                    keymap(9, "F 模式", "f", true),
                ],
                ..Default::default()
            }),
            ..Shell::default()
        };
        let config_before = shell.config.clone();

        let label = format!("{}「F 模式」", i18n::t("2633"));
        shell.apply(Message::NavMenu(label), &ctx);

        assert_eq!(shell.mode_delete, Some(9), "右键删除应只记录待删 id");
        assert!(
            shell
                .config
                .as_ref()
                .unwrap()
                .keymaps
                .iter()
                .any(|km| km.id == 9),
            "未确认前配置里必须仍含 F 模式"
        );
        assert_eq!(shell.config, config_before, "请求确认不得改动 config");

        // 直接发 ModeDeleteAsk 同样只记录待删状态。
        shell.apply(Message::ModeDeleteAsk(5), &ctx);
        assert_eq!(shell.mode_delete, Some(5));
        assert_eq!(shell.config, config_before, "ModeDeleteAsk 不得改动 config");
    }

    /// 取消删除：清空待删状态，配置保持不变。
    #[test]
    fn mode_delete_cancelled_clears_pending_without_removing() {
        let ctx: ComponentContext<Shell> = ComponentContext::default();
        let mut shell = Shell {
            config: Some(Config {
                keymaps: vec![keymap(9, "F 模式", "f", true)],
                ..Default::default()
            }),
            ..Shell::default()
        };
        let config_before = shell.config.clone();

        shell.apply(Message::ModeDeleteAsk(9), &ctx);
        assert_eq!(shell.mode_delete, Some(9));

        shell.apply(Message::ModeDeleteCancelled, &ctx);

        assert_eq!(shell.mode_delete, None, "取消后待删状态应清空");
        assert_eq!(shell.config, config_before, "取消不得删除模式");
    }

    /// 确认删除：移除模式、清空待删状态、删当前页回首页、导航不含该模式。
    #[test]
    fn mode_delete_confirmed_removes_mode_and_moves_off_its_page() {
        let ctx: ComponentContext<Shell> = ComponentContext::default();
        let mut shell = Shell {
            config: Some(Config {
                keymaps: vec![
                    keymap(5, "CapsLock 模式", "*CapsLock", true),
                    keymap(9, "F 模式", "f", true),
                ],
                ..Default::default()
            }),
            ..Shell::default()
        };
        let keymaps = shell.config.as_ref().unwrap().keymaps.clone();
        shell.nav = build_nav(&keymaps);
        shell.page_index = shell
            .nav
            .iter()
            .position(|entry| entry.tag == "keymap-9")
            .expect("F 模式应入导航");

        shell.apply(Message::ModeDeleteAsk(9), &ctx);
        shell.apply(Message::ModeDeleteConfirmed, &ctx);

        assert_eq!(shell.mode_delete, None, "确认后待删状态应清空");
        assert!(
            shell
                .config
                .as_ref()
                .unwrap()
                .keymaps
                .iter()
                .all(|km| km.id != 9),
            "确认后 F 模式必须从内存配置里移除"
        );
        assert_eq!(shell.page_index, 0, "删的是当前页 ⇒ 选中回到首页");
        assert!(
            shell.nav.iter().all(|entry| entry.tag != "keymap-9"),
            "导航不应再含已删项"
        );
    }

    /// 鼠标模式走同一条确认删除路径。
    #[test]
    fn mouse_mode_delete_requires_confirmation() {
        let ctx: ComponentContext<Shell> = ComponentContext::default();
        let mut shell = Shell {
            config: Some(Config {
                keymaps: vec![
                    keymap(5, "CapsLock 模式", "*CapsLock", true),
                    keymap(16, "鼠标右键", "RButton", true),
                ],
                ..Default::default()
            }),
            ..Shell::default()
        };
        let keymaps = shell.config.as_ref().unwrap().keymaps.clone();
        shell.nav = build_nav(&keymaps);
        shell.page_index = shell
            .nav
            .iter()
            .position(|entry| entry.tag == "keymap-16")
            .expect("鼠标右键应入导航");
        let config_before = shell.config.clone();

        let label = format!("{}「鼠标右键」", i18n::t("2633"));
        shell.apply(Message::NavMenu(label), &ctx);
        assert_eq!(shell.mode_delete, Some(16), "鼠标模式应记录待删 id");
        assert_eq!(shell.config, config_before, "未确认前不得删除鼠标模式");

        shell.apply(Message::ModeDeleteConfirmed, &ctx);
        assert_eq!(shell.mode_delete, None);
        assert!(
            shell
                .config
                .as_ref()
                .unwrap()
                .keymaps
                .iter()
                .all(|km| km.id != 16),
            "确认后鼠标右键模式必须被移除"
        );
        assert_eq!(shell.page_index, 0, "删当前页应回到首页");
        assert!(
            shell.nav.iter().all(|entry| entry.tag != "keymap-16"),
            "导航不应再含已删鼠标模式"
        );
    }

    /// 确认删除是结构性操作：不得与上一步合并撤销。
    #[test]
    fn mode_delete_confirmed_is_no_coalesce() {
        assert_eq!(
            Shell::undo_mode(&Message::ModeDeleteConfirmed),
            UndoMode::NoCoalesce
        );
    }

    /// 「模式」后缀规则：草稿取最后一次「模式」之前的前缀，提交统一拼 `" 模式"`。
    #[test]
    fn mode_rename_prefix_and_target_rules() {
        assert_eq!(mode_rename_split("J 模式"), ("J", " 模式"));
        assert_eq!(mode_rename_split("空格模式"), ("空格", "模式"));
        assert_eq!(mode_rename_split("分号模式( ; )"), ("分号", "模式( ; )"));
        assert_eq!(mode_rename_split("鼠标右键"), ("鼠标右键", ""));
        assert_eq!(mode_rename_split("X 模式 模式"), ("X 模式", " 模式"));

        assert_eq!(mode_rename_draft("J 模式"), "J");
        assert_eq!(mode_rename_draft("空格模式"), "空格");
        assert_eq!(mode_rename_draft("分号模式( ; )"), "分号");
        assert_eq!(mode_rename_draft("鼠标右键"), "鼠标右键");
        assert_eq!(mode_rename_draft("X 模式 模式"), "X 模式");
        assert_eq!(mode_rename_draft("   "), "");

        assert_eq!(mode_rename_target("J"), "J 模式");
        assert_eq!(mode_rename_target("  空格  "), "空格 模式");
        assert_eq!(mode_rename_target("X 模式"), "X 模式 模式");
    }

    /// `RenameStart` 进入编辑态：草稿来自显示名（含 id=2 的「命令」本地化），不改配置。
    #[test]
    fn rename_start_uses_display_name_draft() {
        let ctx: ComponentContext<Shell> = ComponentContext::default();
        let mut shell = Shell {
            config: Some(Config {
                keymaps: vec![
                    keymap(2, "Command", "caps", true),
                    keymap(8, "J 模式", "j", true),
                    keymap(13, "分号模式( ; )", ";", true),
                ],
                ..Default::default()
            }),
            ..Shell::default()
        };
        let before = shell.config.clone();

        shell.apply(Message::RenameStart(8), &ctx);
        assert_eq!(shell.renaming, Some(8));
        assert_eq!(shell.rename_text, "J");
        assert_eq!(shell.take_focus_request(), Some(FocusTarget::Rename));

        shell.apply(Message::RenameStart(13), &ctx);
        assert_eq!(shell.rename_text, "分号");
        shell.apply(Message::RenameStart(2), &ctx);
        assert_eq!(
            shell.rename_text, "命令",
            "Command 的显示名是本地化的「命令」"
        );
        assert_eq!(shell.config, before, "进入编辑态不得改动配置");
    }

    /// 提交非空前缀：名称 = 前缀 + `" 模式"`，退出编辑并重建导航；入撤销栈（临时保存不落盘）。
    #[test]
    fn rename_submit_normalizes_suffix_and_is_undoable() {
        let ctx: ComponentContext<Shell> = ComponentContext::default();
        let mut shell = Shell {
            config: Some(Config {
                keymaps: vec![
                    keymap(8, "J 模式", "j", true),
                    keymap(13, "分号模式( ; )", ";", true),
                    keymap(16, "鼠标右键", "RButton", true),
                ],
                ..Default::default()
            }),
            ..Shell::default()
        };

        shell.apply(Message::RenameStart(8), &ctx);
        shell.apply(Message::RenameText("  新名字  ".to_string()), &ctx);
        shell.apply(Message::RenameSubmit("  新名字  ".to_string()), &ctx);
        assert_eq!(shell.renaming, None, "提交后退出编辑态");
        assert!(shell.rename_text.is_empty());
        assert_eq!(
            shell
                .config
                .as_ref()
                .unwrap()
                .keymaps
                .iter()
                .find(|km| km.id == 8)
                .unwrap()
                .name,
            "新名字 模式"
        );
        assert!(
            shell.nav.iter().any(|entry| entry.label == "新名字 模式"),
            "提交后侧栏标签应同步更新"
        );
        assert_eq!(shell.undo_stack.len(), 1, "重命名提交入一步撤销");

        // 「模式」后带尾巴的名字：编辑草稿只留前缀，提交丢弃尾巴并统一补空格。
        shell.apply(Message::RenameStart(13), &ctx);
        assert_eq!(shell.rename_text, "分号");
        shell.apply(Message::RenameSubmit("分号".to_string()), &ctx);
        assert_eq!(
            shell
                .config
                .as_ref()
                .unwrap()
                .keymaps
                .iter()
                .find(|km| km.id == 13)
                .unwrap()
                .name,
            "分号 模式"
        );

        // 不含「模式」的名字：整段为草稿，提交追加规范后缀。
        shell.apply(Message::RenameStart(16), &ctx);
        assert_eq!(shell.rename_text, "鼠标右键");
        shell.apply(Message::RenameSubmit("鼠标右键".to_string()), &ctx);
        assert_eq!(
            shell
                .config
                .as_ref()
                .unwrap()
                .keymaps
                .iter()
                .find(|km| km.id == 16)
                .unwrap()
                .name,
            "鼠标右键 模式"
        );
    }

    /// 空前缀（含纯空白）提交：不保存、退出编辑，名称保持编辑前原值。
    #[test]
    fn rename_submit_empty_restores_previous_name() {
        let ctx: ComponentContext<Shell> = ComponentContext::default();
        let mut shell = Shell {
            config: Some(Config {
                keymaps: vec![keymap(8, "J 模式", "j", true)],
                ..Default::default()
            }),
            ..Shell::default()
        };
        let before = shell.config.clone();

        shell.apply(Message::RenameStart(8), &ctx);
        shell.apply(Message::RenameText(String::new()), &ctx);
        shell.apply(Message::RenameSubmit(String::new()), &ctx);

        assert_eq!(shell.renaming, None, "空提交应退出编辑态");
        assert_eq!(shell.config, before, "空提交不得改名");
        assert!(shell.undo_stack.is_empty(), "空提交不产生撤销点");

        shell.apply(Message::RenameStart(8), &ctx);
        shell.apply(Message::RenameSubmit("   ".to_string()), &ctx);
        assert_eq!(shell.renaming, None);
        assert_eq!(shell.config, before, "纯空白同样视为空");
    }

    /// 重名：弹窗内容置位且保留编辑态/草稿/原配置；dismiss 清冲突回焦；改名后再提交成功。
    #[test]
    fn rename_duplicate_opens_conflict_and_keeps_editing() {
        let ctx: ComponentContext<Shell> = ComponentContext::default();
        let mut shell = Shell {
            config: Some(Config {
                keymaps: vec![
                    keymap(8, "J 模式", "j", true),
                    keymap(9, "F 模式", "f", true),
                ],
                ..Default::default()
            }),
            ..Shell::default()
        };
        let before = shell.config.clone();

        shell.apply(Message::RenameStart(8), &ctx);
        shell.apply(Message::RenameText("F".to_string()), &ctx);
        shell.apply(Message::RenameSubmit("F".to_string()), &ctx);

        assert_eq!(
            shell.rename_conflict.as_deref(),
            Some("F 模式"),
            "重名应打开提示弹窗"
        );
        assert_eq!(shell.renaming, Some(8), "重名不退出编辑态");
        assert_eq!(shell.rename_text, "F", "草稿保留");
        assert_eq!(shell.config, before, "重名不得改动配置");
        assert!(shell.undo_stack.is_empty(), "重名不得入撤销栈");

        shell.apply(Message::RenameDuplicateDismiss, &ctx);
        assert_eq!(shell.rename_conflict, None);
        assert_eq!(shell.renaming, Some(8));
        assert_eq!(
            shell.take_focus_request(),
            Some(FocusTarget::Rename),
            "关弹窗后回焦输入框"
        );

        shell.apply(Message::RenameSubmit("F2".to_string()), &ctx);
        assert_eq!(shell.renaming, None);
        assert_eq!(
            shell
                .config
                .as_ref()
                .unwrap()
                .keymaps
                .iter()
                .find(|km| km.id == 8)
                .unwrap()
                .name,
            "F2 模式"
        );
    }

    /// 原名原样提交：排除自身不算重名，配置无变化、不产生撤销点。
    #[test]
    fn rename_submit_same_name_is_noop() {
        let ctx: ComponentContext<Shell> = ComponentContext::default();
        let mut shell = Shell {
            config: Some(Config {
                keymaps: vec![keymap(8, "J 模式", "j", true)],
                ..Default::default()
            }),
            ..Shell::default()
        };
        let before = shell.config.clone();

        shell.apply(Message::RenameStart(8), &ctx);
        shell.apply(Message::RenameSubmit("J".to_string()), &ctx);

        assert_eq!(shell.renaming, None);
        assert_eq!(shell.rename_conflict, None);
        assert_eq!(shell.config, before);
        assert!(shell.undo_stack.is_empty(), "无变化不得入撤销栈");
    }

    /// 失焦：无重名弹窗时等价取消；弹窗打开期间的失焦忽略。
    #[test]
    fn rename_blur_cancels_only_without_conflict() {
        let ctx: ComponentContext<Shell> = ComponentContext::default();
        let mut shell = Shell {
            config: Some(Config {
                keymaps: vec![
                    keymap(8, "J 模式", "j", true),
                    keymap(9, "F 模式", "f", true),
                ],
                ..Default::default()
            }),
            ..Shell::default()
        };
        let before = shell.config.clone();

        shell.apply(Message::RenameStart(8), &ctx);
        shell.apply(Message::RenameSubmit("F".to_string()), &ctx);
        assert!(shell.rename_conflict.is_some());
        shell.apply(Message::RenameBlur, &ctx);
        assert_eq!(shell.renaming, Some(8), "弹窗打开导致的失焦不得取消编辑");
        assert_eq!(shell.rename_conflict.as_deref(), Some("F 模式"));

        shell.apply(Message::RenameDuplicateDismiss, &ctx);
        shell.apply(Message::RenameBlur, &ctx);
        assert_eq!(shell.renaming, None, "普通失焦应取消编辑");
        assert_eq!(shell.config, before, "失焦取消不改配置");
    }

    /// AddMode 不进入重命名态：默认名「新模式」/重名「新 2 模式」，沿用 unique_mode_name。
    #[test]
    fn add_mode_stays_named_and_does_not_start_renaming() {
        let ctx: ComponentContext<Shell> = ComponentContext::default();
        let mut shell = Shell {
            config: Some(Config {
                keymaps: vec![
                    keymap(5, "CapsLock 模式", "*CapsLock", true),
                    keymap(8, "新模式", "j", true),
                ],
                ..Default::default()
            }),
            ..Shell::default()
        };

        shell.apply(Message::AddMode, &ctx);
        assert_eq!(shell.renaming, None, "AddMode 不得进入重命名态");
        assert!(shell.rename_text.is_empty());
        let added = shell
            .config
            .as_ref()
            .unwrap()
            .keymaps
            .iter()
            .find(|km| km.is_new)
            .unwrap();
        assert_eq!(added.name, "新 2 模式", "默认名去重沿用 unique_mode_name");
        assert!(
            shell.nav.iter().any(|entry| entry.label == "新 2 模式"),
            "新条目应立即出现在侧栏"
        );
    }

    /// Undo 清空重命名编辑态与重名弹窗，避免界面停在失效草稿上。
    #[test]
    fn undo_clears_rename_editing_state() {
        let ctx: ComponentContext<Shell> = ComponentContext::default();
        let mut shell = Shell {
            config: Some(Config {
                keymaps: vec![keymap(8, "J 模式", "j", true)],
                ..Default::default()
            }),
            ..Shell::default()
        };
        shell.apply(Message::RenameStart(8), &ctx);
        shell.apply(Message::RenameSubmit("F".to_string()), &ctx);
        assert_eq!(shell.undo_stack.len(), 1);

        shell.apply(Message::RenameStart(8), &ctx);
        shell.apply(Message::RenameSubmit("G".to_string()), &ctx);
        shell.apply(Message::Undo, &ctx);

        assert_eq!(shell.renaming, None);
        assert!(shell.rename_text.is_empty());
        assert_eq!(shell.rename_conflict, None);
    }
}
