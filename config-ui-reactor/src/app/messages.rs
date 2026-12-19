//! `app` 的消息与界面枚举**类型定义**（自原 `app.rs` 拆分）。
//!
//! 本文件只放类型/枚举与 `build_nav`，不含行为逻辑。

use super::*;

/// 页面种类（由 `build_nav` 依配置推导，对齐 `MainViewModel.PageForKeymap`）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PageKind {
    /// 使用指南。
    Guide,
    /// 选中动作。
    SelectedAction,
    /// 插件。
    Plugins,
    /// 设置/选项（keymap id = 4）。
    Settings,
    /// 缩写页（keymap id = 2 或 3）。
    Abbr(i32),
    /// 按键矩阵页（其余 keymap）。
    Keymap(i32),
}

impl PageKind {
    /// 页面标题（Fluent：页面用 Title 档）。
    pub fn title(self) -> String {
        match self {
            Self::Guide => i18n::t("913"),
            Self::SelectedAction => i18n::t("914"),
            Self::Plugins => i18n::t("2418"),
            Self::Settings => i18n::t("2581"),
            Self::Abbr(_) | Self::Keymap(_) => String::new(),
        }
    }

    /// 导航图标（Segoe Fluent Icons 字形；折叠窄轨仅显示图标，展开浮层图标+文字）。
    pub fn glyph(self) -> &'static str {
        match self {
            Self::Guide => "\u{E8E9}",          // Read（使用指南）
            Self::SelectedAction => "\u{E73E}", // CheckMark（选中动作）
            Self::Plugins => "\u{E8C8}",        // Puzzle（插件）
            Self::Settings => "\u{E713}",       // Setting（选项）
            Self::Abbr(_) => "\u{E8C1}",        // Link（缩写）
            Self::Keymap(_) => "\u{E765}",      // Keyboard（按键矩阵）
        }
    }
}

/// 导航分组（`Some` ⇒ 该项在侧栏收进对应分组的**可展开父项**）。
///
/// 分组只影响渲染层级：`Shell::nav` 仍是扁平叶子数组、`page_index` 仍按它索引，
/// 因此选中保持、页面分发与撤销记录都不受影响。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavGroup {
    /// 「键盘模式」组。
    KeyboardModes,
    /// 「鼠标模式」组（按触发热键为鼠标键判定）。
    MouseModes,
}

impl NavGroup {
    /// 分组在固定数组中的下标（`Shell::nav_group_collapsed` 等按组索引的数组用它）。
    pub const fn index(self) -> usize {
        match self {
            NavGroup::KeyboardModes => 0,
            NavGroup::MouseModes => 1,
        }
    }

    /// 分组父项 tag。**刻意不进** `Shell::nav` ⇒ `nav_to` 查不到它，
    /// 点父项不会切页（父项另设 `SelectsOnInvoked=false`，不产生选中事件）。
    pub const fn tag(self) -> &'static str {
        match self {
            NavGroup::KeyboardModes => "group-keyboard-modes",
            NavGroup::MouseModes => "group-mouse-modes",
        }
    }

    /// 分组父项标题的 i18n key。
    pub const fn label_key(self) -> &'static str {
        match self {
            NavGroup::KeyboardModes => "2629",
            NavGroup::MouseModes => "2635",
        }
    }
}

/// 鼠标按键触发的热键判定：`keymap.hotkey` 可能带 `*` / 修饰符前缀或 `{}`，
/// 取清理后的键名与鼠标 9 键比较（忽略大小写）。
///
/// 仅用于侧栏分组；引擎的实际按键解析仍以 `kf-core` 为准。
pub fn is_mouse_hotkey(hotkey: &str) -> bool {
    const MOUSE_KEYS: [&str; 9] = [
        "lbutton",
        "rbutton",
        "mbutton",
        "xbutton1",
        "xbutton2",
        "wheelup",
        "wheeldown",
        "wheelleft",
        "wheelright",
    ];
    let key: String = hotkey
        .trim()
        .trim_matches(|c| c == '{' || c == '}')
        .trim_start_matches(|c: char| !c.is_ascii_alphanumeric())
        .to_ascii_lowercase();
    MOUSE_KEYS.contains(&key.as_str())
}

/// 方案归哪个分组：
/// * 触发热键为鼠标键 → 「鼠标模式」组（优先于名字规则）；
/// * 否则名字含「模式」→ 「键盘模式」组；
/// * 其余不进组。
///
/// 键盘模式仍按名字规则而非 id 白名单（CapsLock 方案也因此改名为
/// 「CapsLock 模式」）；鼠标模式按触发热键判定，所以「鼠标右键」「鼠标侧键」
/// 等名字不含「模式」的旧方案也能自动进组。
pub fn nav_group_of(keymap: &Keymap) -> Option<NavGroup> {
    if is_mouse_hotkey(&keymap.hotkey) {
        Some(NavGroup::MouseModes)
    } else if keymap.name.contains("模式") {
        Some(NavGroup::KeyboardModes)
    } else {
        None
    }
}

/// 解析「删除模式「X」」菜单项回传的 label → 目标模式名。
///
/// 菜单的 on_click 只回传 label（不传 `MenuItem` 的 key），所以删除目标只能编码在
/// label 里；这里与 `Shell::nav_menu` 里的构造严格成对，改动必须同改。
pub fn parse_delete_label(label: &str) -> Option<String> {
    let prefix = format!("{}「", i18n::t("2633"));
    label
        .strip_prefix(&prefix)?
        .strip_suffix('」')
        .map(str::to_string)
}

/// 归一化「模式」名称：空 → 默认名；不含「模式」→ 补后缀；与其它方案重名 → 追加序号。
///
/// 「补后缀」不是装饰：键盘模式的分组判定只认名字（[`nav_group_of`]），少了这一步，
/// 用户把新模式改名成 `foo` 保存后，它下一帧就会掉出「键盘模式」分组。
pub fn unique_mode_name(keymaps: &[Keymap], raw: &str, exclude: Option<i32>) -> String {
    let mut base = raw.trim().to_string();
    if base.is_empty() {
        base = i18n::t("2631");
    }
    if !base.contains("模式") {
        base.push_str(" 模式");
    }
    let taken = |name: &str| {
        keymaps
            .iter()
            .any(|km| Some(km.id) != exclude && km.name == name)
    };
    if !taken(&base) {
        return base;
    }
    let mut index = 2;
    loop {
        let candidate = format!("{base} {index}");
        if !taken(&candidate) {
            return candidate;
        }
        index += 1;
    }
}

/// 导航条目。
#[derive(Clone, Debug)]
pub struct NavEntry {
    /// 稳定 tag（`NavigationView` 选中匹配 + 重建后保持选中）。
    pub tag: String,
    pub label: String,
    pub kind: PageKind,
    /// 所属分组（`None` = 留在侧栏顶层）。
    pub group: Option<NavGroup>,
    /// 该条目对应的模式当前是否启用（固定页恒 `true`）。仅用于侧栏灰显。
    pub enabled: bool,
}

impl NavEntry {
    /// 侧栏条目图标：鼠标模式组用 Mouse（`E962`），其余沿用页面种类字形。
    ///
    /// 子项 `kind` 仍是 `Keymap(id)`，只有分组信息能区分键盘/鼠标模式；
    /// `PageKind::glyph` 的契约测试不受影响。
    pub fn glyph(&self) -> &'static str {
        match self.group {
            Some(NavGroup::MouseModes) => "\u{E962}", // Mouse（鼠标模式）
            _ => self.kind.glyph(),
        }
    }
}

/// 导航构建（复刻 `MainViewModel.BuildNav`）：
/// 使用指南 + 选中动作 + 插件 + `id != 1` 的 keymap：
/// **「键盘模式」/「鼠标模式」组成员无论启用与否都进导航**（禁用只在侧栏灰显，不消失），其余方案仍只收启用的。
///
/// `id == 1`（自定义热键）不入导航 —— 2026-09-08 起迁入设置页「其他设置」卡片。
pub fn build_nav(keymaps: &[Keymap]) -> Vec<NavEntry> {
    let mut entries = vec![
        NavEntry {
            tag: "home".to_string(),
            label: i18n::t("913"),
            kind: PageKind::Guide,
            group: None,
            enabled: true,
        },
        NavEntry {
            tag: "action".to_string(),
            label: i18n::t("914"),
            kind: PageKind::SelectedAction,
            group: None,
            enabled: true,
        },
        NavEntry {
            tag: "plugins".to_string(),
            label: i18n::t("2418"),
            kind: PageKind::Plugins,
            group: None,
            enabled: true,
        },
    ];

    for keymap in keymaps.iter().filter(|km| km.id != 1) {
        // 模式成员的启用态只影响灰显与引擎生成，不影响它在侧栏的存在：
        // 用户点开关是「禁用模式」，不是「删除模式」。其他方案沿用「未启用不显示」。
        let is_mode = nav_group_of(keymap).is_some();
        if !is_mode && !keymap.enable {
            continue;
        }
        let label = if keymap.id == 4 {
            // id=4（设置页入口）标题固定取 i18n：config 里的 name 是数据字段
            // （会被 generators.go 写进生成的 AHK），改它会连带 golden/oracle 与用户 live config。
            i18n::t("2581")
        } else {
            // TODO(Phase 3b): 移植 `NavBadge.EffectiveHotkey`（含窗口分组/修饰键推导），
            // 当前退化用 keymap.hotkey（见 `services::keymap::display_name` 的空名回退）。
            // id=2 的默认 `Command` 在中文界面显示「命令」（只改显示、不改配置数据）。
            crate::services::keymap::display_name(keymap)
        };

        let kind = match keymap.id {
            4 => PageKind::Settings,
            2 | 3 => PageKind::Abbr(keymap.id),
            other => PageKind::Keymap(other),
        };

        entries.push(NavEntry {
            tag: format!("keymap-{}", keymap.id),
            label,
            kind,
            group: nav_group_of(keymap),
            enabled: keymap.enable,
        });
    }

    entries
}

/// 组件持有的后端会话槽（`BackendSession` 非 `Clone`，经 `Arc` 旁路移交并在组件 drop 时终止子进程）。
pub type SessionSlot = Arc<Mutex<Option<BackendSession>>>;

#[derive(Clone)]
pub enum Message {
    /// 导航切换（`None` = 列表重建导致的瞬时清空 ⇒ 忽略，对齐旧版防闪白逻辑）。
    Nav(Option<String>),
    /// 侧栏「模式」分组的右键菜单被点选（`Menu` 回调只回传被选项的 label）。
    NavMenu(String),
    /// 新增模式：往内存配置里 push 一个临时方案并进入重命名态。
    AddMode,
    /// 删除模式（仅内存；保存后才从配置里去掉）。
    DeleteMode(i32),
    /// 重命名输入变化。
    RenameText(String),
    /// 重命名提交（Enter；值为**已去掉换行**的文本）。
    RenameSubmit(String),
    /// 重命名取消（Esc）：整体撤销这次新增。
    RenameCancel,
    /// 重命名提交（Enter 加速器路径：提交 `rename_text` 的当前值）。
    RenameCommit,
    /// 重命名输入框程序化聚焦（延后一拍发出，见 `add_mode`）。
    RenameFocus,
    /// 点选键格 / 缩写条目（复刻 `Key.vue` click；禁用键已在状态层拦住）。
    SelectKey(String),
    /// 键位/缩写页右侧备注汇总折叠 ⇄ 展开（布局优先保证键盘网格完整显示）。
    /// 导航窗格浮层展开态回写（LeftCompact 模式下汉堡切换；驱动页脚窄轨/完整切换）。
    PaneOverlay(bool),
    /// 侧栏导航分组折叠 ⇄ 展开（`KeyboardModes` / `MouseModes`，下标见 [`NavGroup::index`]）。
    ///
    /// 纯 UI 状态：不改 `config`、不入撤销栈与保存队列；折叠仅在侧栏展开态生效，
    /// 窄轨（64px）仍显示全部子项。
    NavGroupToggle(NavGroup),
    /// 选项页「亚克力毛玻璃效果」开关：更新状态并持久化到面板私有偏好文件。
    AcrylicToggle(bool),
    /// 选项页「界面主题」偏好：立即生效并随保存配置持久化到 `ui-prefs.json`。
    ThemePreferenceChanged(crate::services::ui_prefs::ThemePreference),
    /// 缩写页命令框输入。
    CmdText(String),
    /// 空操作（单选取消选中、下拉未命中索引等场景）。
    Noop,
    /// 切换窗口分组（复刻 `windowGroupID` 联动）。
    SelectWindowGroup(i32),
    /// 切换动作类型（复刻 `actionTypeID` 联动；会清空除分组/类型外全部字段）。
    SelectActionType(i32),
    /// 编辑动作字段。
    EditField(ActionField),
    /// 选中单选项（复刻 `SelectRadio`）。
    SelectRadio {
        value_id: i32,
        label_key: &'static str,
    },
    /// 选中插件动作（P7b：type 9 动态组；`action_id = "<pluginId>.<actionId>"`）。
    SelectPluginAction {
        action_id: String,
    },
    /// 窗口侦探（`POST /server/command/2`）。
    WindowSpy,
    /// 窗口拾取准星（动作编辑面板「要激活的窗口」行）：发起拾取会话。
    PickWindow,
    /// 拾取会话结束（成功文本 / 取消 / 失败码；平台层 `window_picker` 的唯一出口）。
    WindowPicked(crate::platform::window_picker::PickOutcome),
    /// 非保存类命令的结果提示（与 `SaveFinished` 同处理）。
    Notice(Result<String, String>),

    Ready {
        /// 面板私有 UI 偏好（`<deploy>/data/ui-prefs.json`，与共享 config 解耦）。
        ui_prefs: crate::services::ui_prefs::UiPrefs,
        config: Box<Config>,
        port: u16,
        doc_md: String,
        /// 部署根（`<deploy>`）；`None` = 未能解析（清空历史等运行期文件操作将不可用）。
        data_root: Option<std::path::PathBuf>,
    },
    Failed(String),
    Retry,
    Save,
    SaveFinished(Result<String, save_pipeline::SaveFailure>),
    /// 撤销上一步配置改动（Ctrl+Z）。
    Undo,
    /// 开始捕获热键（点页头键帽按钮）。
    SaHotkeyCaptureStart,
    /// 模式页触发键捕获开始（携带 keymap id）。
    SchemeHotkeyCaptureStart(i32),
    /// 模式页触发键捕获结束（`None` = 超时/被拦截）。
    SchemeHotkeyCaptured(i32, Option<String>),
    /// 右键分组标签请求删除：`id` 是 toggle id（`group:xxx` / 其它）。
    SaGroupDeleteAsk {
        match_type: &'static str,
        name: String,
    },
    /// 确认删除分组。
    SaGroupDeleteConfirmed,
    /// 取消删除分组。
    SaGroupDeleteCancelled,
    /// 捕获结束：`Some` = 抓到的 AHK 热键串；`None` = 超时/失败。
    SaHotkeyCaptured(Option<String>),
    // ------------------------------------------------------------- 选中动作页
    /// 主热键输入（AHK 格式的按键串）。
    ///
    /// ⚠️ 2026-12-13 起界面已改为捕获按钮（`SaHotkeyCaptureStart`），本变体只作为
    /// 写回通道保留；界面上不再有手输入口。
    SaHotkey(String),
    /// 启用开关（立即保存，对齐旧版语义）。
    SaEnable(bool),
    /// 聚合卡内点选类型 toggle（`match_type` = `"textType"` / `"fileExt"`）。
    SaSelectToggle {
        match_type: &'static str,
        id: String,
    },
    /// 「添加行为」下拉选择变化。
    SaSelectBehavior {
        match_type: &'static str,
        selected: Option<usize>,
    },
    /// 「添加行为」：把下拉选中的行为追加到当前类型的映射（未配置类型同时创建映射）。
    SaAddBehavior {
        match_type: &'static str,
    },
    /// 删除映射内第 `index` 个行为（至少保留一个，对齐旧版 1108 语义）。
    SaRemoveEntry {
        match_type: &'static str,
        index: usize,
    },
    /// 行为行：切换行为（selected = 覆盖序；切换重置默认模板，复刻 `EntryRowVm`）。
    SaEntrySwitch {
        match_type: &'static str,
        index: usize,
        selected: usize,
    },
    /// 行为行上移/下移（`delta` = -1 / +1；顺序即菜单数字键）。
    SaEntryMove {
        match_type: &'static str,
        index: usize,
        delta: i32,
    },
    /// 编辑映射内第 `index` 个行为的命令模板。
    SaEntryValue {
        match_type: &'static str,
        index: usize,
        value: String,
    },
    /// 编辑映射内第 `index` 个行为的工作目录。
    SaEntryWorkingDir {
        match_type: &'static str,
        index: usize,
        value: String,
    },
    /// ▶ 真实执行当前点亮类型（`POST /api/selected-action/play`，白名单 typeId）。
    SaPlaySample,
    /// ▶ 执行结果（Err = 失败原因；成功不打扰）。
    SaPlayDone(Result<(), String>),
    /// 打开「删除映射」确认框（1109 文案；确认后才删除 + 保存）。
    SaDeleteAsk,
    /// 确认删除当前点亮类型的映射。
    SaDeleteConfirmed,
    /// 取消删除确认框。
    SaDeleteCancelled,
    /// 打开「添加映射」弹窗。
    SaAddOpen,

    /// 卡内「＋ 新建匹配类型」（2553）：直接打开匹配类型对话框并预置对应 kind 的草稿。
    SaNewType {
        kind: &'static str,
    },
    /// 「添加映射」类型下拉选择（`None` = 未选）。
    SaAddType(Option<usize>),
    /// 「添加映射」行为勾选/取消（`checked` 保序 = 菜单序）。
    SaAddToggle(usize, bool),
    /// 「添加映射」确认（重复条件 1115 拦截）。
    SaAddConfirm,
    /// 「添加映射」取消。
    SaAddCancel,
    // ---------------------------------------------------------- 匹配类型管理
    /// 打开「管理匹配类型」对话框（2519）。
    MatchTypesOpen,
    /// 关闭（丢弃草稿）。
    MatchTypesClose,
    /// 选中既有类型（`config.match_types` 下标；`None` = 回到新建草稿）。
    MatchTypesSelect(Option<usize>),
    /// 新建草稿。
    MtNew,
    /// 名称（2523）。
    MtLabel(String),
    /// 英文名称（2567）。
    MtLabelEn(String),
    /// 类型（0 = text 2556 / 1 = fileExt 2551；仅草稿态可改）。
    MtKind(usize),
    /// 规则算子（2512 equals / 2513 prefix / 2514 suffix / 2515 contains）。
    MtRuleOp(usize, usize),
    /// 规则值。
    MtRuleValue(usize, String),
    /// 追加一条规则。
    MtRuleAdd,
    /// 删除一条规则。
    MtRuleRemove(usize),
    /// 后缀串（2528）。
    MtExts(String),
    /// 保存：`true` = 同时创建专属行为并强绑定（2529）。
    MtSave(bool),
    /// 文件后缀卡内联编辑当前分组后缀串（仅 fileExt 卡渲染；预设分组、特殊场景修改）。
    SaExtsEditValue(usize, String),
    SaExtsEditCommit(u64),
    /// 展开后缀新增入口（把「＋」方块切换成输入框）。
    SaExtsAddOpen(usize),
    /// 后缀新增入口的回车提交：(分组下标, 输入框原始文本)。
    SaExtsAddSubmit(usize, String),
    /// 收起后缀新增入口（点击输入框外侧时发出，放弃本次输入）。
    SaExtsAddCancel,
    /// 展开后请求把焦点移到输入框（元素发布后才能请求，故延后一拍）。
    SaExtsAddFocus,
    /// 删除类型（级联删 `type:` 引用映射 + 同名专属行为包）。
    MtDelete,
    /// 「试一下」示例内容（`POST /api/selected-action/test`）。
    MtTest(String),
    /// 提交「试一下」（携带编辑中快照：未保存的类型草稿也参与匹配）。
    MtTestRun,
    /// 「试一下」结果（Ok = 命中预览；空串 = 未命中；Err = 请求失败）。
    MtTestDone(Result<String, String>),
    // ---------------------------------------------------------- 行为库
    /// 打开「管理行为」对话框（1083）。
    BehaviorsOpen,
    /// 关闭。
    BehaviorsClose,
    /// 选中目录项（内置在前；`None` = 未选）。
    BhSelect(Option<usize>),
    /// 新建行为草稿。
    BhNew,
    /// 名称。
    BhName(String),
    /// 包 ID（新建可改）。
    BhId(String),
    /// 描述。
    BhDescription(String),
    /// 前提类型（0 = textType / 1 = fileExt）。
    BhAppliesKind(usize, usize),
    /// 前提值（后缀串 / 特征值）。
    BhAppliesValue(usize, String),
    /// 前提默认推荐开关。
    BhAppliesDefault(usize, bool),
    /// 追加前提行。
    BhAppliesAdd,
    /// 删除前提行。
    BhAppliesRemove(usize),
    /// 基础动作下拉。
    BhBaseAction(usize),
    /// 默认模板。
    BhTemplate(String),
    /// 默认工作目录。
    BhWorkingDir(String),
    /// 保存（新建 POST / 编辑 PUT；内置包后端拒绝）。
    BhSave,
    /// 删除（仅用户包）。
    BhDelete,
    /// 行为目录快照到达（Ready 后台拉取 `GET /api/behaviors`）。
    BehaviorsLoaded(Result<Box<sa::SaCatalog>, String>),
    // ------------------------------------------------------------- 插件页
    /// 重新拉取插件目录（进入页面 / 导入 / 删除后）。
    PluginsReload,
    /// 插件页搜索框内容变更（空串 = 清除过滤）。
    PluginsFilter(String),
    /// 插件目录到达。
    PluginsLoaded(Result<Box<PluginListResponse>, String>),
    /// 启停开关（内置卡直通 collectEnabled；用户卡直通注册表）。
    PluginToggle {
        id: String,
        is_builtin: bool,
        enabled: bool,
    },
    /// 删除用户插件。
    PluginDelete(String),
    /// 打开「插件市场」。
    PluginsMarket,
    /// 导入本地插件包（弹文件选择 → `POST /api/plugins/import`）。
    PluginImport,
    /// 打开插件配置（声明了 settings 的插件；P6 起 QuickSwitch 亦走此路）。
    PluginConfigure(String),
    // ------------------------------------------------------------- 插件市场
    /// 重新拉取市场目录。
    MarketReload,
    /// 市场目录 + 本地已装集合到达。
    MarketLoaded(Result<Vec<MarketEntry>, String>),
    /// 安装市场条目（下载 zip → 本地导入链路）。
    MarketInstall {
        id: String,
        url: String,
    },
    /// 关闭市场对话框。
    MarketClosed,
    // ------------------------------------------------------------- 插件设置对话框
    /// 设置行编辑。
    PsValue(usize, String),
    /// 「选择文件」（`file` 类型行）。
    PsPickFile(usize),
    /// 设置加载完成（携带 id 防串台）。
    PsLoaded {
        id: String,
        result: Result<PluginSettingsResponse, String>,
    },
    /// 对话框关闭（Primary = 校验并保存；校验失败则原样重开）。
    PsClosed(DialogResult),
    // ------------------------------------------------------------- 选项页
    /// 开合一个分区（一次只展开一张，复刻旧版手风琴）。
    SettingsSection(&'static str),
    /// 开机自启开关（回显写内存 config；计划任务命令入队，保存管线统一发送）。
    StartupToggle(bool),
    /// 「触发延时」分区当前选中的方案（渲染态）。
    DelayScheme(usize),
    /// 「查看引擎日志」：用系统默认程序打开部署树的 `logs/engine_error.log`
    /// （错误可观测性闭环 —— 错误 Tip 已带日志路径，本入口让用户一键到达该文件）。
    OpenEngineLog,
    /// 选项页字段编辑（直接写入内存 config，随页脚保存链路持久化）。
    Opt(OptEdit),
    /// 清除页脚提示（928 成功提示 2 秒自动消失，复刻旧版 `Task.Delay(2000)`）。
    ClearNotice,
    // ---------------------------------------------------------- 指南编辑（OverviewEdit）
    /// 打开「编辑使用指南」对话框（指南页底部编辑入口，复刻 `EditZoneHint`）。
    GuideEditOpen,
    /// 总览 markdown 编辑。
    GuideEditValue(String),
    /// 恢复默认文档（2404：清空 overviewDocMd ⇒ 引擎回落到站内 config_doc.md）。
    GuideEditReset,
    /// 保存指南文档（overviewDocMd + 立即保存，复刻旧 `SaveAsync(force:true)`）。
    GuideEditSave,
    /// 关闭编辑对话框（丢弃未保存修改）。
    GuideEditClose,
    // ---------------------------------------------------------- 自定义热键动作编辑
    /// 打开第 `row` 行自定义热键的动作编辑（复刻 `ActionEditorWindow`，keymap id=1）。
    CustomHotkeyEdit(usize),
    /// 关闭动作编辑对话框。
    CustomHotkeyEditClose,
}

/// 选项页字段编辑载荷（`Message::Opt`）。
///
/// 下标语义：`Scheme*` = `config.keymaps` 中 **id > 4** 方案的下标（渲染序）；
/// `CustomHotkey*` = keymap id=1 的热键行下标；`Skin(i)` = [`settings::SKIN_FIELDS`] 下标；
/// `Group*` = `options.window_groups` 中 **id > 0** 分组的下标（哨兵 Exclude/Global 不进编辑器）。
#[derive(Clone)]
pub enum OptEdit {
    /// 键位页页头按 **keymap id** 改触发键（选项页方案卡已移除，方案管理搬到键位页）。
    ///
    /// 为什么不复用上面的下标变体：键位页天然只知道 `keymap_id`，换算成
    /// 「id>4 渲染序下标」要多一层易错的转换，而这里直接按 id 定位。
    SchemeHotkeyById(i32, String),
    /// 键位页页头按 keymap id 切换启用。
    SchemeEnableById(i32, bool),
    /// 键位页页头按 keymap id 删除方案（仅未启用时可用）。
    SchemeDeleteById(i32),
    SchemeDelay(usize, String),
    HideMatrix(bool),
    CustomHotkey(usize, String),
    CustomHotkeyAdd,
    CustomHotkeyRemove(usize),
    MouseDelay1(String),
    MouseDelay2(String),
    MouseFastSingle(String),
    MouseFastRepeat(String),
    MouseSlowSingle(String),
    MouseSlowRepeat(String),
    MouseTipSymbol(String),
    MouseKeepMode(bool),
    MouseShowTip(bool),
    ScrollDelay1(String),
    ScrollDelay2(String),
    ScrollOnceLine(String),
    LayoutPreset(&'static str),
    KeyboardLayoutSet(String),
    Skin(usize, String),
    GroupName(usize, String),
    GroupValue(usize, String),
    GroupCondition(usize, usize),
    GroupAdd,
    GroupRemove(usize),
}

/// 「添加映射」弹窗草稿（复刻 `AddMappingVm` + `BehaviorPickVm`：类型下拉 + 勾选序）。
#[derive(Debug, Clone, Default)]
pub struct SaAddDraft {
    /// 类型下拉下标（`None` = 未选；候选项由 [`sa_add_type_options`] 生成）。
    pub type_selected: Option<usize>,
    /// 已勾选行为 ID（**保序** = 菜单数字键序）。
    pub checked: Vec<String>,
    /// 弹窗内错误（重复条件 1115 等）。
    pub error: Option<String>,
}

/// 可编辑的动作字段（消息载荷；`Clone` 以满足 `Component::Message` 约束）。
#[derive(Clone)]
pub enum ActionField {
    WinTitle(String),
    Target(String),
    Args(String),
    WorkingDir(String),
    Comment(String),
    KeysToSend(String),
    AhkCode(String),
    RemapToKey(String),
    RunAsAdmin(bool),
    RunInBackground(bool),
    DetectHiddenWindow(bool),
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 批 W（2026-10-08）：静态页的字形映射是导航折叠窄轨的契约 —— 字形改错会静默
    /// 渲染成方框（字体缺字形），/Validate 与现有 UI 测试都看不见，故逐值锁定。
    #[test]
    fn page_kind_glyphs_are_the_nav_contract() {
        use PageKind::*;
        assert_eq!(Guide.glyph(), "\u{E8E9}"); // Read（使用指南）
        assert_eq!(SelectedAction.glyph(), "\u{E73E}"); // CheckMark（选中动作）
        assert_eq!(Plugins.glyph(), "\u{E8C8}"); // Puzzle（插件）
        assert_eq!(Settings.glyph(), "\u{E713}"); // Setting（选项）
        assert_eq!(Abbr(2).glyph(), "\u{E8C1}"); // Link（缩写）
        assert_eq!(Keymap(5).glyph(), "\u{E765}"); // Keyboard（按键矩阵）
    }

    /// 鼠标模式组成员用 Mouse 字形（E962），键盘模式组与其它页仍用页面种类字形。
    #[test]
    fn nav_entry_glyph_uses_mouse_icon_for_mouse_modes() {
        let mouse = NavEntry {
            tag: "keymap-16".to_string(),
            label: "鼠标右键".to_string(),
            kind: PageKind::Keymap(16),
            group: Some(NavGroup::MouseModes),
            enabled: true,
        };
        let keyboard = NavEntry {
            tag: "keymap-5".to_string(),
            label: "CapsLock 模式".to_string(),
            kind: PageKind::Keymap(5),
            group: Some(NavGroup::KeyboardModes),
            enabled: true,
        };
        let plain = NavEntry {
            tag: "keymap-9".to_string(),
            label: "其它".to_string(),
            kind: PageKind::Keymap(9),
            group: None,
            enabled: true,
        };
        assert_eq!(mouse.glyph(), "\u{E962}"); // Mouse
        assert_eq!(keyboard.glyph(), "\u{E765}"); // Keyboard
        assert_eq!(plain.glyph(), "\u{E765}");
    }

    /// 标题契约：静态页走 i18n（非空）；键位/缩写页标题为空（标题由页内热键名提供）。
    /// 隐性验证：i18n 词表在测试环境下可加载（CWD = crate 根）。
    #[test]
    fn page_kind_titles_follow_the_i18n_contract() {
        use PageKind::*;
        for page in [Guide, SelectedAction, Plugins, Settings] {
            assert!(!page.title().is_empty(), "{page:?} 的标题不应为空");
        }
        assert!(Abbr(2).title().is_empty());
        assert!(Keymap(5).title().is_empty());
    }
}
