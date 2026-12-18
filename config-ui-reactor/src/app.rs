//! 根组件与外壳（迁移自 `MainWindow.axaml` + `MainViewModel`）。
//!
//! 旧结构映射：
//! * 无边框窗口 + 自绘标题栏 ⇒ `TitleBar` 控件（Fluent：标题栏可承载导航，三键系统原生）
//! * 左 `ListBox` 导航 ⇒ `NavigationView::MenuItems` 槽（**配置驱动**，见 [`build_nav`]）
//! * 底部保存按钮 + 保存提示 ⇒ `NavigationView::PaneFooter` 槽
//! * 内容区 + 加载/错误遮罩 ⇒ `Content` 槽按状态三态互斥
//! * `MainViewModel.InitializeAsync`（连后端 + 拉配置）⇒ `create` 里 `spawn_background`
//!
//! ⚠️ 0.100.0 实测约束（勿照抄 master 文档）：
//! * `View` **不**实现 `LayoutControl` ⇒ `grid_row` 只能设在**未收尾的 builder** 上。
//! * `Component::Message` 必须 `Clone` ⇒ 后端子进程经 `Arc<Mutex<Option<BackendSession>>>` 旁路移交。
//! * 弹窗现统一走 `ContentDialog`（旧「会崩溃」结论已被 2026-10 的生产使用推翻）。
//! * `open_window` 通道保留但全仓零调用。

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use windows_reactor::*;

use crate::models::SelectedEntry;
use crate::models::{
    Action, Config, Keymap, PluginListResponse, PluginSetting, PluginSettingsResponse,
};
use crate::platform::glass;
use crate::platform::{self, WindowSpec};
use crate::services::abbr;
use crate::services::api::{ApiResponse, SettingsApi};
use crate::services::backend::{BackendSession, BackendSessionOptions, resolve_settings_exe};
use crate::services::market::{self, MarketEntry};
use crate::services::selected_action::{self as sa, MATCH_FILE_EXT, MATCH_TEXT_TYPE};
use crate::services::{
    action_editor, behaviors_edit, i18n, keymap, markdown, match_types_edit, plugins,
    save_pipeline, settings, store,
};
use crate::theme;
use crate::ui::{
    abbr_view, action_editor as action_editor_view, keymap_view, markdown_view, plugins_view,
    selected_action_view, settings_view,
};

// 拆分后的子模块（原 app.rs 的 impl Shell 与类型定义按职责外移，见各文件头注）。
mod dialogs;
mod glue;
mod handlers;
mod messages;
// 页面装配（2026-10-08 自 views.rs 再拆；一个页面一个文件，见 pages/mod.rs 头注）。
mod pages;
mod state;
mod views;

use glue::*;
use messages::*;

/// 批 W（2026-10-08）：测试专用 `Default` —— `Shell` 是纯数据（无窗口句柄；
/// `session` 为 `Arc<Mutex<Option<_>>>`，None 即可），测试可先构造空白实例再按需
/// 置字段。`cfg_attr` 保证 release 构建零影响。
#[cfg_attr(test, derive(Default))]
pub struct Shell {
    nav: Vec<NavEntry>,
    page_index: usize,
    loading: bool,
    error: Option<String>,
    notice: Option<String>,
    /// 窗口拾取会话进行中（准星按钮防重入 + 置灰；会话经 spawn_background 阻塞线程）。
    picking: bool,
    /// 提示条是否为**错误**（红）：保存失败不再踢出整页（对齐旧版「弹窗报错、现场保留」）。
    notice_error: bool,
    /// 上次页脚保存发起时刻（1 秒节流，复刻 `MainViewModel.SaveCommand` 的 `useThrottleFn`）。
    last_save: Option<Instant>,
    session: SessionSlot,
    port: Option<u16>,
    config: Option<Config>,
    doc_md: String,
    /// 键位图页当前选中的热键（切换页面时清空，对齐旧版每页独立的 `SelectedHotkey`）。
    selected_hotkey: Option<String>,
    /// 缩写页命令框内容（切换页面时清空，对齐旧版每页独立的 `CmdText`）。
    cmd_text: String,
    /// 插件目录快照（`GET /api/plugins`；`None` = 尚未拉取成功）。
    plugin_catalog: Option<PluginListResponse>,
    /// 插件目录加载中。
    plugins_loading: bool,
    /// 插件页搜索框内容（2026-12-14，对齐 Flow Launcher 的插件过滤）。
    ///
    /// 空 = 不过滤。匹配插件显示名与描述（大小写不敏感的子串匹配 ——
    /// Flow 用的是 FuzzySearch，但 KeyFlux 面板没有模糊匹配服务，
    /// 子串匹配对「按名字找插件」这个场景足够，且行为可预测）。
    plugins_filter: String,
    /// 插件目录加载告警（逐包错误汇总；**带重试按钮**，语义 = 重新拉目录）。
    plugins_error: Option<String>,
    /// 插件页一次性操作失败（导入/删除；纯文字横幅，**无重试**——复刻旧版分流）。
    plugins_action_error: Option<String>,
    /// 插件页一次性操作回显（导入/删除成功提示）。
    plugin_status: Option<String>,
    /// 插件市场对话框是否打开。
    market_open: bool,
    /// 市场条目（目录序）。
    market_entries: Vec<MarketEntry>,
    /// 市场目录拉取中。
    market_loading: bool,
    /// 市场目录拉取失败原因。
    market_error: Option<String>,
    /// 安装成功回显。
    market_status: Option<String>,
    /// 插件设置对话框：当前插件 id。
    ps_id: Option<String>,
    /// 插件设置对话框：设置行（声明序）。
    ps_rows: Vec<(PluginSetting, String)>,
    /// 插件设置对话框：加载中。
    ps_loading: bool,
    /// 插件设置对话框：加载/校验失败原因（非空时以红字呈现）。
    ps_error: Option<String>,
    /// 插件设置是否展开。
    ///
    /// 2026-12-14 起**不再是 ContentDialog**：设置直接在插件卡下方内联展开
    /// （对齐 Flow Launcher 的 Expander 形态）。`ps_id` 仍是「当前展开哪个插件」，
    /// 同一时刻只允许一个（点另一个会切换）。
    ps_open: bool,
    /// 「删除映射」确认框是否打开（1109 文案）。
    sa_delete_confirm: bool,
    /// 选中动作页页内状态条（▶ 执行失败等；`(文本, 是否错误)`）。
    sa_status: Option<(String, bool)>,
    /// 「添加映射」弹窗草稿（`None` = 关闭）。
    sa_add: Option<SaAddDraft>,
    /// 选项页「亚克力毛玻璃效果」状态（持久化于面板私有偏好文件 `data/ui-prefs.json`）。
    acrylic: bool,
    /// 导航窗格是否展开（true = Left 模式带文字并推开内容；false = LeftCompact 图标窄轨）。
    /// 默认 true（保持原有「展开带文字」的默认观感），汉堡点击后由事件回写翻转。
    pane_overlay_open: bool,
    /// 「管理匹配类型」对话框是否打开。
    mt_dialog: bool,
    /// 文件后缀卡内联后缀编辑器：(分组下标, 未落盘文本)——None = 干净态。
    exts_edit: Option<(usize, String)>,
    /// 后缀新增入口的展开态：Some(分组下标) = 该分组的「＋」已展开成输入框。
    /// None = 收起态（只显示「＋」方块）。
    exts_adding: Option<usize>,
    /// 后缀新增入口最近一次展开的时刻。
    ///
    /// 🔴 用途：点击「＋」时，这次 pointer 事件会**继续冒泡**到页面根容器的
    ///    「点击外部收起」监听，紧接着又送来一条 `SaExtsAddCancel` ——
    ///    若不处理，展开态会被自己的点击立刻收起（用户实测：「点＋后样式没变」）。
    ///    展开后 200ms 内的 cancel 一律视为这次展开自身的回声，忽略。
    exts_add_opened_at: Option<Instant>,
    /// 热键捕获进行中（页头键帽显示「请按键…」并等待钩子返回）。
    hotkey_capturing: bool,
    /// 模式页触发键捕获进行中（`Some(keymap id)` = 该模式的键帽显示「请按键…」）。
    ///
    /// 与 [`Self::hotkey_capturing`]（选中动作页）分开记：两页各自有捕获入口，
    /// 而模式页有多个 keymap，必须按 id 区分是哪一行在等待按键。
    scheme_capturing: Option<i32>,
    /// 右键分组「删除」确认框里待删的分组名（`None` = 对话框未打开）。
    sa_group_delete: Option<String>,
    /// 撤销栈：每次配置变更**之前**的快照（栈顶 = 最近一次可撤销的状态）。
    ///
    /// 只存「变更前」，所以撤销 = 弹出栈顶覆盖当前 config。
    /// 上限 50：每份是完整 `Config` 克隆，堆占用随条数线性增长。
    undo_stack: Vec<Config>,
    /// 上一条入栈操作的类型 + 时刻，用于把**连续同类操作**合并成一步。
    ///
    /// 典型场景：输入框逐字输入会为每个字符产生一条消息 —— 若不合并，
    /// 撤销一次只退一个字符，用户体感是「撤销没反应」。800ms 内的同类消息
    /// 视为同一次编辑，只保留最早的快照。
    undo_last: Option<(std::mem::Discriminant<Message>, Instant)>,

    /// 后缀新增输入框的元素引用（用于展开后**程序化聚焦**）。
    ///
    /// 🔴 为什么要它：点击「＋」只是把方块换成 TextBox，WinUI 不会自动把焦点移过去；
    ///    不聚焦的话用户接着打字会落进上一个焦点控件（实测打进了页头热键框）。
    exts_input_ref: ElementRef<TextBox>,
    /// 正在内联重命名的模式（keymap id；`None` = 不在编辑态）。
    renaming: Option<i32>,
    /// 重命名输入框当前内容（Enter 定稿时以它为准）。
    rename_text: String,
    /// 重命名输入框的元素引用（新增后程序化聚焦）。
    rename_input_ref: ElementRef<TextBox>,
    /// 本次会话删过模式（仅内存；保存成功后复位）。
    ///
    /// 为什么单独记：删除是「配置里少了一项」，没有 `is_new` 那样的项级标记可查，
    /// 页脚提示需要它才能覆盖删除场景（用户实测反馈过漏提示）。
    modes_removed: bool,
    /// 上次落盘时各模式的启用态（`(keymap id, enable)` 快照）。
    ///
    /// 用途：开关只改内存，页脚要能判断「启用态是否有未保存的改动」。
    /// 用快照而非项级标记：用户把开关拨回原值时应自动消掉提示。
    saved_enable: Vec<(i32, bool)>,
    /// 尾随归一代际（800ms 防抖只做**内存**归一，落盘统一走页脚保存）。
    exts_save_gen: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// 匹配类型编辑草稿（`None` = 未进入编辑/已清）。
    mt_draft: Option<match_types_edit::MatchTypeDraft>,
    /// 匹配类型对话框内状态条。
    mt_status: Option<(String, bool)>,
    /// 「试一下」示例内容。
    mt_test: String,
    /// 「试一下」结果（Ok = 命中预览文本；Err = 失败原因）。
    mt_test_result: Option<Result<String, String>>,
    /// 「管理行为」对话框是否打开。
    bh_dialog: bool,
    /// 行为目录选中项（内置在前；`None` = 未选）。
    bh_selected: Option<usize>,
    /// 行为编辑草稿（`None` = 展示只读详情占位）。
    bh_draft: Option<behaviors_edit::BehaviorDraft>,
    /// 行为对话框内状态条。
    bh_status: Option<(String, bool)>,
    /// 「编辑使用指南」对话框是否打开。
    guide_edit_open: bool,
    /// 指南编辑框内容。
    guide_edit_text: String,
    /// 自定义热键动作编辑对话框：当前编辑的行（`Some(row)` = 打开，keymap id=1）。
    hotkey_editor_row: Option<usize>,
    /// 暂存变更队列（保存策略：一切修改先入队，页脚「保存配置」统一提交）。
    pending: save_pipeline::PendingQueue,
    /// 选项页当前展开的分区（`None` = 全部收起；一次只展开一张，复刻旧版手风琴）。
    settings_open: Option<&'static str>,
    /// 选项页「触发延时」分区当前选中的方案（`nav` 中 id>4 方案的下标）。
    delay_scheme: usize,
    /// 选项页一次性提示（开机自启结果 / 保存校验失败原因）。
    settings_notice: Option<String>,
    /// 部署根路径（`<deploy>`；用于 acrylic 偏好落盘（ui-prefs.json）与 CLI 模式静态站目录定位）。
    data_root: Option<std::path::PathBuf>,
    /// 行为目录快照（选中动作页；`GET /api/behaviors`）。
    catalog: sa::SaCatalog,
    /// 选中动作页：文本卡当前点亮的 toggle id。
    sa_text_sel: Option<String>,
    /// 选中动作页：文件卡当前点亮的 toggle id。
    sa_file_sel: Option<String>,
    /// 选中动作页：文本卡「添加行为」下拉当前索引。
    sa_text_selected: Option<usize>,
    /// 选中动作页：文件卡「添加行为」下拉当前索引。
    sa_file_selected: Option<usize>,
    /// 选中动作页：热键已改未保存（保存成功后复位，对齐旧版 `HotkeyPendingSave`）。
    hotkey_pending_save: bool,
    /// 选中动作页热键与既有占用集冲突（1025 红字提示）。
    sa_hotkey_conflict: bool,
    /// 当前窗口分组（复刻 `store.windowGroupID`）。
    window_group_id: i32,
}

impl Component for Shell {
    type Input = ();
    type Message = Message;

    fn create(_input: &(), context: &ComponentContext<Self>) -> Self {
        let session: SessionSlot = Arc::new(Mutex::new(None));
        let slot = Arc::clone(&session);
        let _ = context.spawn_background(move |_token| load_backend(slot));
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
            acrylic: false,
            pane_overlay_open: true,
            mt_dialog: false,
            exts_edit: None,
            exts_adding: None,
            exts_add_opened_at: None,
            hotkey_capturing: false,
            scheme_capturing: None,
            sa_group_delete: None,
            undo_stack: Vec::new(),
            undo_last: None,
            exts_input_ref: ElementRef::new(),
            renaming: None,
            rename_text: String::new(),
            rename_input_ref: ElementRef::new(),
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
            settings_open: Some("delay"),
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

    /// 面板消息总分发: 按变体域转发到 `app::handlers::*` 的 `handle_*` (2026-10-07 拆分)。
    ///
    /// 本函数只做**路由**, 不含业务逻辑: 各域臂体在 `app/handlers/<域>.rs`,
    /// 由脚本按变体前缀机械迁移、逐字未改。仍 match 全部变体 ⇒ 穷尽性由编译器保证。
    ///
    /// `too_many_lines` 豁免：本函数是**纯路由分发表**，新增一个消息就多一行臂，
    /// 行数随消息变体线性增长而非逻辑复杂度 —— 再拆只能多套一层转发，反而把
    /// 「哪个变体归哪个域」从一处摊到两处。
    #[allow(clippy::too_many_lines)]
    fn update(&mut self, message: Message, context: &ComponentContext<Self>) {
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
            | RenameText(..)
            | RenameSubmit(..)
            | RenameCommit
            | RenameCancel
            | RenameFocus
            | SchemeHotkeyCaptureStart(..)
            | SchemeHotkeyCaptured(..)
            | PaneOverlay(..)
            | AcrylicToggle(..)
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
            | SettingsSection(..)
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

    fn view(&self, _input: &(), context: &mut ViewContext<Self>) -> View {
        // 毛玻璃策略同步（唯一写入点）：开启时自绘表面按 alpha 稀释，材质透出。
        glass::set_enabled(self.acrylic);
        // 窗口视觉随状态派生（背板材质的 select 语义收在 `platform::WindowSpec`）。
        let spec = WindowSpec::default().with_glass(self.acrylic);
        context.window_visuals(spec.visuals());
        context.window_title(&spec.title);

        // 自绘标题栏：`grid_row` 必须在收尾（`.into()`）之前设置。
        // ⚠️ 高度用 Standard（32px）：Tall（48px）的三键会超出 TitleBar 行的分隔线
        // （用户实测截图）；Standard 与行内分隔线对齐，且与常规桌面应用观感一致。
        let title_bar: View = TitleBar::new()
            .grid_row(0)
            .title("设置面板")
            .preferred_height(WindowTitleBarHeight::Standard)
            .into();

        // 导航项：tag 驱动选中匹配，文案来自配置/ i18n；模式类方案收进「模式」父项。
        let menu: Vec<(String, View)> = self.nav_menu(context);

        let nav: View = NavigationView::new()
            .grid_row(1)
            // 关掉 WinUI 控件默认的左上角返回箭头占位（Auto 模式渲染；KeyFlux
            // 是单层导航无历史栈，且未接任何 BackRequested 处理 ⇒ 纯占位）。
            .is_back_button_visible(NavigationViewBackButtonVisible::Collapsed)
            .pane_title("KeyFlux")
            // 侧栏宽度：WinUI NavigationView 默认 OpenPaneLength=320，明显宽于旧设计
            // （旧 Avalonia `ColumnDefinitions="264,*"` ⇒ 264；先收窄到 198，2026-12-13
            //  按用户要求加宽 1/10 ⇒ 218）⇒ 显式指定。
            .open_pane_length(theme::SIDEBAR_WIDTH)
            // 展开/折叠由**状态驱动显示模式切换**（实测口径，2026-09-29/30）：
            //  * 展开态 = Left + IsPaneOpen(true)：带文字并推开内容（原默认观感）；
            //  * 折叠态 = LeftCompact + IsPaneOpen(false)：~48px 图标窄轨、内容区铺满。
            //  为什么不只用 Left + IsPaneOpen(false)：该路径只隐藏条目文字、宽度不缩、
            //  内容不左移；为什么不只用 LeftCompact + IsPaneOpen(true)：本环境**不会**
            //  展开浮层（探针构建初始 true 仍渲染为窄轨）。
            //  ⚠️ is_pane_open 必须受控于状态：写死会在事件回写后的重渲染中把原生刚置上
            //  的值打回，表现为「点汉堡毫无反应」。
            .pane_display_mode(if self.pane_overlay_open {
                NavigationViewPaneDisplayMode::Left
            } else {
                NavigationViewPaneDisplayMode::LeftCompact
            })
            .is_pane_open(self.pane_overlay_open)
            // 侧栏窗格背景统一清透明（避免 SplitView 的圆角裁剪；亚克力开启时侧栏
            // 底色改由下方自绘直角底栏承担）；毛玻璃开启时再清内容背景——框架自带
            // 的内容区不透明底会盖住系统背板材质（MS Learn 官方口径：「不要给
            // Window / NavigationView / 页面 Grid 设不透明背景」）。
            .resource_overrides(Some(glass::navigation_resources(self.acrylic)))
            .on_is_pane_open_changed(context.callback(Message::PaneOverlay))
            .is_settings_visible(false)
            .on_selected_tag_changed(context.callback(|tag: Option<String>| Message::Nav(tag)))
            .slots([
                SlotView::collection(NavigationViewSlot::MenuItems, menu),
                SlotView::new(NavigationViewSlot::PaneFooter, self.pane_footer(context)),
                SlotView::new(NavigationViewSlot::Content, self.content(context)),
            ]);

        // 侧栏底栏：NavigationView 的窗格背景已清透明，亚克力开启时用自绘底栏承载
        // 侧栏白色半透明叠层——只保留右上角 8 的圆角，右下角必须直角（用户要求）；
        // 关态窗格透明直接显示系统背板。窄轨与展开态分别对齐侧栏宽度。
        let sidebar_backdrop: View = if self.acrylic {
            let sidebar_width = if self.pane_overlay_open {
                theme::SIDEBAR_WIDTH
            } else {
                48.0
            };
            let view: View = Border::new()
                .grid_row(1)
                .horizontal_alignment(HorizontalAlignment::Left)
                .width(sidebar_width)
                .background(theme::solid(glass::pane_tint()))
                .corner_radius(CornerRadius::new(0.0, 8.0, 0.0, 0.0))
                .into();
            view
        } else {
            View::empty()
        };

        Grid::new()
            .rows([GridLength::Auto, GridLength::STAR])
            // Ctrl+S 保存（2026-11-09 补：迁移到 Rust 时这条链路整体丢失，
            // 页脚按钮的 on_click 是当时唯一的保存触发点；i18n 507/938 的文案
            // 一直宣称 Ctrl+S 可用。挂在根 Grid 上，与窗口同样作用域，
            // 且不随页脚窄轨/展开两种形态切换而丢失）。
            .key_accelerators(self.window_accelerators(context))
            .children((
                title_bar,
                sidebar_backdrop,
                nav,
                self.market_dialog(context),
                self.sa_delete_dialog(context),
                self.sa_group_delete_dialog(context),
                self.sa_add_dialog(context),
                self.sa_match_types_dialog(context),
                self.sa_behaviors_dialog(context),
                self.guide_edit_dialog(context),
                self.custom_hotkey_dialog(context),
            ))
    }
}

impl Shell {
    /// 侧栏菜单（含分组父项）。
    ///
    /// `nav` 是扁平叶子序，这里只按 [`NavGroup`] 把组内项收进父项的 `MenuItems`
    /// 槽：父项不承载页面、不可被选中（`SelectsOnInvoked=false`），所以不会产生
    /// `group-keyboard-modes` / `group-mouse-modes` 的选中事件 —— `page_index` 的语义完全不动。
    fn nav_menu(&self, context: &mut ViewContext<Self>) -> Vec<(String, View)> {
        let mut top: Vec<(String, View)> = Vec::with_capacity(self.nav.len() + 2);
        let mut group_items: [Vec<(String, View)>; 2] = std::array::from_fn(|_| Vec::new());
        // 父项的删除项要逐个列出模式名 —— `Menu` 回调只回传 label，故这里按渲染序
        // 存下名字，点选后按名字反查 keymap id（`unique_mode_name` 保证不重名）。
        let mut group_names: [Vec<String>; 2] = std::array::from_fn(|_| Vec::new());
        // 父项插在**组内第一项原来的位置**，侧栏顺序与收纳前一致。
        let mut group_at: [Option<usize>; 2] = [None, None];
        let mut group_order: Vec<NavGroup> = Vec::new();

        for entry in &self.nav {
            // 新增模式一落地就进编辑态：该项的 Content 换成输入框。
            let content: View = if matches!(
                entry.kind,
                PageKind::Keymap(id) if Some(id) == self.renaming
            ) {
                TextBox::new()
                    .element_ref(&self.rename_input_ref)
                    // 🔴 必须开 `accepts_return`：这是**唯一**能拿到回车的通路 —— 焦点在
                    //    TextBox 时回车被它处理、不会冒泡到窗口加速器（引擎停跑也复现，
                    //    故与 kf-engine 的钩子无关）。回车落成 `\n` 后由下面检测并提交。
                    //    P6：AcceptsReturn 必须先于 Text 挂，否则程序化文本会吞换行。
                    .accepts_return(true)
                    .text(self.rename_text.clone())
                    .on_text_changed(context.callback(|value: String| {
                        if value.contains('\n') || value.contains('\r') {
                            Message::RenameSubmit(
                                value.trim_end_matches(['\r', '\n']).to_string(),
                            )
                        } else {
                            Message::RenameText(value)
                        }
                    }))
                    .into()
            } else {
                let text = TextBlock::new().text(entry.label.clone());
                if entry.enabled {
                    text.into()
                } else {
                    // 已禁用的模式：条目留在侧栏，用灰字区分「关掉了」与「在用」。
                    text.foreground(theme::stone_gray()).into()
                }
            };
            // ⚠️ 子项挂 `.menu()` 必须配 `nested_ok()`（见下）：`ViewKind::Menu` 挂载前会
            //    遍历祖先，遇到 `NodeKind::Menu` 就报 `StructureUnsupported`（2026-12-13
            //    实测面板启动即退出）—— 而子项天生在父项的 Menu 节点之下。
            let item: View = NavigationViewItem::new().tag(entry.tag.clone()).slots([
                SlotView::new(
                    NavigationViewItemSlot::Icon,
                    FontIcon::new().glyph(entry.glyph()),
                ),
                SlotView::new(NavigationViewItemSlot::Content, content),
            ]);
            // 模式子项：右键只弹它自己的删除项（键盘模式与鼠标模式两组同样适用）。
            // `nested_ok()` 让菜单跳过「祖先里不能有 Menu」的检查 —— 否则子项（在父项
            // Menu 节点之下）挂菜单会让面板启动即退出。
            let item: View = match (entry.group, entry.kind) {
                (Some(_), PageKind::Keymap(id)) => item.menu(
                    Menu::new(
                        [MenuItem::item(
                            format!("delete-{id}"),
                            format!("{}「{}」", i18n::t("2633"), entry.label),
                        )],
                        context.callback(|label: String| Message::NavMenu(label)),
                    )
                    .nested_ok(),
                ),
                _ => item,
            };
            match entry.group {
                Some(group) => {
                    let index = group.index();
                    if group_at[index].is_none() {
                        group_at[index] = Some(top.len());
                        group_order.push(group);
                    }
                    group_items[index].push((entry.tag.clone(), item));
                    group_names[index].push(entry.label.clone());
                }
                None => top.push((entry.tag.clone(), item)),
            }
        }

        // 父项按组内首项出现顺序插入（同一位置多组时保持原顺序）。
        let mut inserts: Vec<(usize, &'static str, View)> = Vec::new();
        for group in group_order {
            let index = group.index();
            let Some(at) = group_at[index] else { continue };
            let view = Self::nav_group_item(
                group,
                std::mem::take(&mut group_items[index]),
                &group_names[index],
                context,
            );
            inserts.push((at, group.tag(), view));
        }
        // 同一位置插入多个分组时按 encounter order 依次后移。
        for (offset, (at, tag, group_view)) in inserts.into_iter().enumerate() {
            top.insert(at + offset, (tag.to_string(), group_view));
        }

        top
    }

    /// 构造侧栏分组父项（键盘模式 / 鼠标模式）：标题、子项与父项右键菜单。
    ///
    /// 鼠标组父项右键只列组成员删除项；「新增模式」会创建键盘方案，只挂在键盘组。
    fn nav_group_item(
        group: NavGroup,
        items: Vec<(String, View)>,
        names: &[String],
        context: &mut ViewContext<Self>,
    ) -> View {
        let mut menu_items: Vec<MenuItem> = Vec::new();
        if matches!(group, NavGroup::KeyboardModes) {
            menu_items.push(MenuItem::item("add-mode", i18n::t("2630")));
        }
        if !names.is_empty() && !menu_items.is_empty() {
            menu_items.push(MenuItem::separator("sep"));
        }
        // 每个模式一行「删除「X」」：扁平列出而不是塞进子菜单 ——
        // 子菜单要多一次悬停，而这本就是个两次点击的操作。
        for name in names {
            menu_items.push(MenuItem::item(
                name.clone(),
                format!("{}「{}」", i18n::t("2633"), name),
            ));
        }
        // 展开态：用户裁定「默认展开」。属性写回做 diff（值不变不重设）⇒ 首挂载
        // 设 true 之后由原生控件自己维护，用户手动收起不会被后续重渲染打回
        // （与 `is_pane_open` 的受控要求相反，这里**不能**做成受控属性）。
        let view: View = NavigationViewItem::new()
            .tag(group.tag())
            .selects_on_invoked(false)
            .is_expanded(true)
            .slots([
                SlotView::new(
                    NavigationViewItemSlot::Icon,
                    FontIcon::new().glyph("\u{E8B7}"),
                ),
                SlotView::new(
                    NavigationViewItemSlot::Content,
                    TextBlock::new().text(i18n::t(group.label_key())),
                ),
                SlotView::collection(NavigationViewItemSlot::MenuItems, items),
            ])
            // 右键菜单：P11 让 `MenuExt` 落到 `UIElement.ContextFlyout`，
            // 所以这里挂的是**真右键**菜单（非 Button 的点击弹出）。
            .menu(Menu::new(
                menu_items,
                context.callback(|label: String| Message::NavMenu(label)),
            ));
        view
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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

    /// 鼠标触发的方案（含禁用的）都进「鼠标模式」组；名字含「模式」的键盘方案留在「键盘模式」组。
    #[test]
    fn nav_marks_mouse_keymaps_for_mouse_group() {
        let config = Config {
            keymaps: vec![
                keymap(5, "CapsLock 模式", "*CapsLock", true),
                keymap(16, "鼠标右键", "RButton", false),
                keymap(17, "鼠标侧键( Back )", "XButton1", true),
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
        assert_eq!(mouse, vec!["鼠标右键", "鼠标侧键( Back )"]);
        assert!(
            nav.iter()
                .any(|entry| entry.label == "鼠标右键" && !entry.enabled),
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
        // 重名 ⇒ 追加序号
        keymaps.push(keymap(18, "新模式", "", true));
        assert_eq!(unique_mode_name(&keymaps, "", None), "新模式 2");
        // 排除自身 ⇒ 改名不会和自己撞
        assert_eq!(unique_mode_name(&keymaps, "新模式", Some(18)), "新模式");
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
}
