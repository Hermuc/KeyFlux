//! 插件生命周期管理（`bin/lib/plugins/PluginManager.ahk`，`docs/CONTRACTS.md §3.7`）。
//!
//! # 这个模块做什么
//!
//! 管住**插件的生老病死**：注册 → 拉起入口 → 注册动作 → 调用动作 → 卸载。
//!
//! 它不执行任何具体插件逻辑，也不碰 Win32。所有外部副作用（写日志、执行入口
//! 函数）都经 [`PluginHost`] 注入，因此本模块可以在任何平台单测。
//!
//! # 与 AHK 的对应
//!
//! | AHK（`PluginManager.ahk`） | 本模块 |
//! |---|---|
//! | `static Plugins := Map()`（:10） | `PluginManager::plugins` |
//! | `static Errors := []`（:11） | `PluginManager::errors` |
//! | `static PERMISSIONS`（:13） | 复用 [`crate::apibridge::Permission::ALL`]（**不另立词表**） |
//! | `static Actions := Map()`（:22） | `PluginManager::actions` |
//! | `RegisterAction(pluginId, actionId, fn)`（:29-37） | [`PluginManager::register_action`] |
//! | `InvokeAction(pluginId, actionId)`（:45-59） | [`PluginManager::invoke_action`] |
//! | `Register(manifest)`（:67-98） | [`PluginManager::register`] |
//! | `LoadEntry(id)`（:106-128） | [`PluginManager::load_entry`] |
//! | `Unregister(id)`（:130-136） | [`PluginManager::unregister`] |
//! | `Get(id)`（:138-140） | [`PluginManager::get`] |
//! | `GetAPI(id)`（:146-152） | [`PluginManager::api_view`] |
//! | `_validatePermissions`（:154-162） | [`PluginManager::register`] 内联的严格校验 |
//! | `_recordError`（:171-178） | `PluginManager::record_error` |
//! | `_log`（:188-190） | [`PluginHost::log_warn`] |
//! | `PluginAction(pluginId, actionId)`（:200-202） | [`PluginManager::invoke_action`]（全局薄壳不再需要） |
//!
//! # 与已存在模块的关系（**先确认，不重复实现**）
//!
//! | 能力 | 已有实现 | 本模块怎么用 |
//! |---|---|---|
//! | 权限词表（6 项冻结） | [`crate::apibridge::Permission`] | 直接调 `parse` 做**严格**校验 |
//! | 按权限裁剪的 API 视图 | [`crate::apibridge::ApiView`] | 注册期构造一次，随插件记录保存 |
//! | 插件生命周期事件类型 | [`crate::eventbus::EventType::PluginLoaded`] / `PluginError` | `publish` 事件 |
//! | 事件载荷容器 | [`crate::eventbus::EventData`] | 只用 `pluginId` / `message` 两个字段 |
//!
//! ## 🔴 动作表为何**没有**复用 [`crate::action::ActionRegistry`]
//!
//! 两者名字像，层次不同：
//!
//! | | `ActionRegistry`（`kf-core/src/action.rs`） | 本模块的 `actions` 表 |
//! |---|---|---|
//! | 键 | 动作类型 `&str`（如 `activateOrRun`） | `(pluginId, actionId)` 二元组 |
//! | 值 | `Box<dyn Action>`，带 `&ActionContext` | 无参闭包 `FnMut() -> Result<(), String>` |
//! | 注销 | **无 `unregister`** | 必须能按插件批量清除 |
//! | 归属 | 不知道谁注册的 | 归属到插件，随插件一起消失 |
//!
//! 第三条是硬阻塞：`kf-core/src/action.rs` 没有 `unregister`，而插件卸载后必须能
//! 重新注册同名插件（否则「先到者胜」会永久拒绝第二次安装）。第四条决定可删除性保证。
//!
//! 两者并不冲突：`Action::type_id` 的文档约定就是 `plugin:<pluginId>:<actionName>`
//! （`kf-core/src/action.rs:74`）—— 将来若要允许行为包引用插件动作，应由**调用方**把
//! 本表的条目包装成 `Action` 再交给 `ActionRegistry`。本模块只管更底层的
//! 「插件内部无参回调」。
//!
//! # 🔴 可删除性保证（本模块存在的第一理由）
//!
//! AHK v2 里**直接调用未定义函数是加载期致命错误**（2026-10-01 探针实测，见插件化
//! 提案 §0.5）。若核心薄壳直接调插件符号，用户删掉一个插件就会让**整个引擎无法启动**。
//!
//! 所以核心对插件实现**零静态引用**：一切经表间接寻址。缺席 ⇒ 记日志返回 `false`，
//! 绝不抛错。这就是 [`PluginManager::invoke_action`] 返回 `bool` 而不是
//! `Result` 的理由 —— 调用方永远不需要处理「插件没了」这种正常情况。
//!
//! # 🔴 正常轨迹不落盘（2026-10-08 批 M-fix 决策，AHK:184-187 踩坑记录）
//!
//! 原实现把「动作已注册」「插件已注册」「入口已加载」三条**成功**信息也经 `_log`
//! 写进 `engine_error.log`，结果每次启动多出 6 行 `[warn]`，把真正的错误
//! 信号稀释掉。
//!
//! 现在的纪律：**只有失败路径写日志**。插件是否加载成功，看引擎能不能用就知道了，
//! 不需要日志。本模块严格照此实现 —— 成功路径一次 [`PluginHost::log_warn`] 都不调。
//!
//! # 🔴 严格校验 vs 宽松忽略：两个模块口径不同，别搞混
//!
//! | 场景 | 行为 |
//! |---|---|
//! | `PluginManager.Register` 遇到词表外权限 | **拒绝整个插件**（AHK:87-90） |
//! | [`crate::apibridge::ApiView::from_names`] 遇到词表外权限 | **忽略该项**，插件照常加载 |
//!
//! 两条都是有意设计：注册期严格，是因为一个拼错权限名的插件大概率整包都写错了，
//! 静默降权会让用户以为「插件申请了但没生效」；视图构建期宽松，是为了不让一个
//! 笔误毁掉整个插件。本模块走**严格**那条。

use std::collections::HashMap;

use crate::apibridge::{ApiView, Permission};
use crate::eventbus::{EventBus, EventData, EventType};

/// 日志来源标识（对应 AHK `EngineLogWarn("PluginManager", msg)`）。
const SOURCE: &str = "PluginManager";

/// 插件入口缺失 `func` 时的默认入口函数名（`PluginManager.ahk:114`）。
pub const DEFAULT_ENTRY_FUNC: &str = "Register";

/// 外部副作用出口。
///
/// # 为什么是 trait 而不是直接调
///
/// AHK 侧这两个能力都是全局函数（`EngineLogWarn`、`%fnName%(api)`）。
/// Rust 侧没有全局函数，且 `kf-core` 是纯逻辑层 —— 直接依赖日志文件或脚本宿主会让
/// 本 crate 反向依赖平台层。
///
/// # 实现方的义务
///
/// 🔴 [`log_warn`](Self::log_warn) **不得 panic**。AHK 的 `EngineLogWarn`
/// 内部自建目录并 `try` 包裹，写日志失败不影响调用点。Rust 侧把这条义务交给
/// 实现方 —— 日志设施写失败就把引擎搞崩是本末倒置。
///
/// 🔴 [`run_entry`](Self::run_entry) 返回 `Err` 表示**入口函数执行失败**
/// （对应 AHK `catch as err`）。返回 `Err` 不等于插件注册失败：插件仍在
/// 表里，只是这次拉起没成。
pub trait PluginHost {
    /// 写一条警告日志。**只服务失败路径**（见模块文档「正常轨迹不落盘」）。
    fn log_warn(&mut self, source: &str, message: &str);

    /// 拉起插件入口函数，把按权限裁剪的 API 视图交给它。
    ///
    /// 对应 AHK 的动态调用 `%fnName%(api)`（`PluginManager.ahk:121`）。
    /// Rust 没有运行时按名查函数，所以由宿主实现「名字 → 入口」的映射（编译期注册表即可）。
    ///
    /// # 🔴 为什么返回动作列表而不是让入口自己注册
    ///
    /// AHK 里插件入口直接调 `api.RegisterAction(...)`，因为 AHK 没有借用检查。
    /// Rust 里做不到：`run_entry` 是在 `load_entry` 内部调的，那一刻
    /// `PluginManager` 已被 `&mut self` 借走 —— 入口若再拿 `&mut PluginManager`
    /// 就是重复可变借用，编译不过；换成 `Arc<Mutex<PluginManager>>` 则是
    /// 同一线程重复加锁，运行时死锁。
    ///
    /// 所以入口**产出**动作，由 `load_entry` 在借用结束后统一注册。
    /// 插件仍然只知道 `ApiView`，不知道管理器存在。
    /// # 🔴 为什么收 `&PluginEntry` 而不是入口名
    ///
    /// 旧签名只收 `&str`，于是清单里的 `entry.kind` / `entry.file` 永远到不了
    /// 宿主 —— 入口无法被分派（`run_entry` 里根本写不出 `match kind`）。
    /// 传整个 entry 是把「入口怎么解释」交给宿主，而不是让核心替它猜。
    fn run_entry(
        &mut self,
        entry: &PluginEntry,
        api: &ApiView,
    ) -> Result<Vec<PendingAction>, String>;
}

/// 插件入口声明。
///
/// AHK 里 `manifest["entry"]` 是个 Map，本模块只读 `func`
/// （`PluginManager.ahk:114`）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginEntry {
    /// 入口类型。
    ///
    /// 🔴 缺省为 [`EntryKind::Builtin`] —— 既有清单（`entry.func` 或空）行为不变。
    pub kind: EntryKind,
    /// 入口函数名（builtin 用）。空串 = 用 [`DEFAULT_ENTRY_FUNC`]。
    pub func: String,
    /// 入口文件（exe 相对插件目录；旧 lua 清单为脚本路径）。builtin 为空。
    pub file: String,
    /// 插件运行时。外部 exe 插件固定为 Rust；lua 仅为兼容解析旧清单。
    pub runtime: PluginRuntime,
    /// 外部插件协议主版本；builtin/旧 lua 清单为 0。
    pub protocol: u32,
    /// 外部插件在 provides.actions 里声明的动作。
    pub actions: Vec<PluginActionDecl>,
}

/// 插件运行时类型。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PluginRuntime {
    /// 编译进主程序的 Rust 入口。
    #[default]
    Builtin,
    /// 已移除的 Lua 脚本（仅兼容解析旧清单，注册时拒绝）。
    Lua,
    /// 独立进程的 Rust exe。
    Rust,
}

/// 外部插件声明的一个动作。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginActionDecl {
    pub id: String,
    pub label: String,
    pub label_en: String,
    pub kind: String,
}

/// 插件入口类型。
///
/// # 为什么用枚举而不是字符串
///
/// 拼错的类型名在编译期暴露，而不是运行时静默走到「未知入口」分支
/// （与 `eventbus::EventType` 同一理由）。
///
/// # 为什么默认是 `Builtin`
///
/// 两个随包插件（`everything_search` / `quick_switch`）的清单里
/// `entry.kind` 仍是 `"script"`（AHK 时代遗留）。解析层把它映射为
/// `Builtin`，于是 `PluginEntry::default()` 与既有清单的行为完全一致，
/// 29 个既有测试无需改动语义。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum EntryKind {
    /// 编译进主程序的 Rust 入口函数。
    #[default]
    Builtin,
    /// 已移除的 Lua 脚本（仅兼容解析旧清单，注册时拒绝）。
    Lua,
    /// 独立进程的 Rust exe。
    Exe,
}

impl EntryKind {
    /// 从清单字符串解析。
    ///
    /// `"script"` 是 AHK 时代的写法，等价于 `Builtin`（入口是编译进
    /// 主程序的函数，不是脚本文件）。未知值返回 `None`，由调用方决定
    /// 是拒绝还是回落 —— 解析层不替调用方做架构决策。
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "builtin" | "script" => Some(Self::Builtin),
            "lua" => Some(Self::Lua),
            "exe" => Some(Self::Exe),
            _ => None,
        }
    }
}

impl PluginEntry {
    /// 构造具名内置入口（`kind = Builtin`）。
    ///
    /// 既有调用点全部走这里，加字段不破坏它们。
    pub fn named(func: impl Into<String>) -> Self {
        Self {
            kind: EntryKind::Builtin,
            func: func.into(),
            file: String::new(),
            runtime: PluginRuntime::Builtin,
            protocol: 0,
            actions: Vec::new(),
        }
    }

    /// 构造独立进程的 Rust exe 入口。
    pub fn exe(file: impl Into<String>, protocol: u32) -> Self {
        Self {
            kind: EntryKind::Exe,
            func: String::new(),
            file: file.into(),
            runtime: PluginRuntime::Rust,
            protocol,
            actions: Vec::new(),
        }
    }

    /// 实际要调用的入口函数名（空串回落默认值）。
    ///
    /// 对应 AHK：`fnName := (IsObject(e) && e.Has("func") && e["func"] != "")
    /// ? e["func"] : "Register"`。
    ///
    /// 🔴 只对 [`EntryKind::Builtin`] 有意义。exe / 旧 lua 入口用 [`Self::file`]，
    ///    不经过这里 —— 宿主按 `kind` 分流后再决定读 `func` 还是 `file`。
    pub fn resolved_func(&self) -> &str {
        if self.func.is_empty() {
            DEFAULT_ENTRY_FUNC
        } else {
            &self.func
        }
    }
}

/// 运行时插件清单。
///
/// # 为什么只有三个字段
///
/// AHK 的 `Register(manifest)` 只读 `id` / `entry` /
/// `permissions`（其余字段如 `name`、`version`、
/// `settings` 由生成端消费，本类从不读取）。Rust 侧不引入零读取方的字段。
///
/// 🔴 **本模块不做结构校验**。`specVersion`、`name` 非空、
/// `entry.kind == "script"`、`settings`/`provides` 自洽这些是
/// **生成端**的职责（`config-ui-reactor` 的 `validate_manifest_body`）。
/// 这里只做运行时最后一道防线：id 非空、entry 存在、permissions 在词表内。
///
/// # 为什么两份 Manifest 不合并（2026-11-29 登记，T21 审计 PLG-02）
///
/// 审计建议「把 `validate_manifest_body` 下沉到 `kf-core`，
/// `config-ui-reactor` 改调同一份」。核实后**不采纳**，理由：
///
/// | | `config-ui-reactor::generator::plugins::Manifest` | 本结构 |
/// |---|---|---|
/// | 字段数 | 11（含 `specVersion`/`settings`/`provides`/`bundled`） | 3 |
/// | 用途 | 导入/保存时拦坏包，错误要给人看 | 运行时注册，只关心能不能跑 |
/// | 依赖 | 需要 `ids` 模块做词表校验 | 不需要 |
///
/// 两个 crate **互不依赖**（`kf-core` 只依赖 `serde` + `windows`），
/// 所以「下沉」不是搬移，而是在这里重写一份完整的 `Manifest` + 校验 + `ids`。
/// 那会让 `kf-core` 多出 11 个字段的类型、约 120 行校验和整个 `ids` 模块，
/// 只为了给引擎一份它**不需要**的结构知识。
///
/// 分层是有意的：坏包在**生成端**就被拒（用户看得见、能改），
/// 引擎侧只保证「拿到手的清单不会让注册崩掉」。两层职责不同，不重复。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginManifest {
    /// 插件 ID。空串 = 拒绝注册。
    pub id: String,
    /// 入口声明。`None` = 缺失（拒绝注册，AHK:77-80）。
    ///
    /// 🔴 用 `Option` 而不是必填字段，是为了保留 AHK 的「缺 entry 就拒绝」路径可测。
    /// `Some(PluginEntry::default())`（空 func）是**合法**的 —— 会回落默认入口名。
    pub entry: Option<PluginEntry>,
    /// 申请的权限（原始字符串，未解析）。
    ///
    /// 🔴 保留原始形态而不是 `Vec<Permission>`：注册期要能对**词表外**的字符串报出
    /// 它本来的名字，解析成 `Permission` 就丢掉这个信息了。
    pub permissions: Vec<String>,
    /// HTTP host 白名单（manifest 的 `httpHosts`）。空 = 一个地址都不允许。
    pub http_hosts: Vec<String>,
    /// 前缀路由关键字（manifest 的 `actionKeywords`）。**空 = 全局插件**。
    ///
    /// # 语义（对应 Flow Launcher 的 `ActionKeyword`）
    ///
    /// - 空：无前缀输入时参与检索（现有 `everything_search` 就是这种）。
    /// - 非空：只有输入命中其中之一时才被调用，其余时候**完全不被调用**。
    ///
    /// 这解决了「多 provider 串行叠加延迟」：打 `=1+1` 时只跑计算器，
    /// `everything_search` 根本不执行（其入口是引擎内置通道）。
    pub action_keywords: Vec<String>,
}

impl PluginManifest {
    /// 构造一个「只带 id」的最小清单（entry 用默认入口，无权限）。
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            entry: Some(PluginEntry::default()),
            permissions: Vec::new(),
            http_hosts: Vec::new(),
            action_keywords: Vec::new(),
        }
    }

    /// 设置前缀路由关键字。空列表 = 全局插件（默认）。
    pub fn with_action_keywords(mut self, keywords: Vec<String>) -> Self {
        self.action_keywords = keywords;
        self
    }

    /// 设置 HTTP host 白名单。
    pub fn with_http_hosts(mut self, hosts: Vec<String>) -> Self {
        self.http_hosts = hosts;
        self
    }

    /// 设置入口。
    pub fn with_entry(mut self, entry: PluginEntry) -> Self {
        self.entry = Some(entry);
        self
    }

    /// 追加一个权限（原始字符串，注册时严格校验）。
    pub fn with_permission(mut self, permission: impl Into<String>) -> Self {
        self.permissions.push(permission.into());
        self
    }
}

/// 一条加载期错误记录（AHK `Errors` 数组的元素）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginError {
    /// 出问题的插件 ID。空串 = 连 ID 都拿不到（如缺 `id` 字段）。
    pub plugin_id: String,
    /// 错误描述。
    pub message: String,
}

/// 已注册插件的记录。
#[derive(Debug, Clone)]
pub struct PluginRecord {
    entry: PluginEntry,
    api: ApiView,
}

impl PluginRecord {
    /// 入口声明。
    pub fn entry(&self) -> &PluginEntry {
        &self.entry
    }

    /// 按该插件权限裁剪的 API 视图。
    pub fn api(&self) -> &ApiView {
        &self.api
    }

    /// 该插件实际申请的权限（转发自 API 视图，不重复存一份）。
    pub fn permissions(&self) -> &[Permission] {
        self.api.permissions()
    }
}

/// 插件动作回调。
///
/// 无参 —— 与 AHK 的 `fn.Call()` 一致。动作要拿上下文就自己经 API 视图取，
/// 而不是由核心塞进来。
type ActionFn = Box<dyn FnMut() -> Result<(), String>>;

/// 插件入口产出的一个待注册动作。
///
/// 入口**返回**它，由 `load_entry` 代为注册 —— 理由见
/// [`PluginHost::run_entry`] 的「为什么返回动作列表」。
pub struct PendingAction {
    /// 动作 id（插件内唯一）。
    pub id: String,
    /// 动作实现。无参 —— 与 AHK 的 `fn.Call()` 一致。
    pub run: ActionFn,
}

// 🔴 手写 Debug 而不是 derive：`ActionFn` 是 `Box<dyn FnMut>`，没有 Debug。
//
// 测试里 `Result<Vec<PendingAction>, String>::unwrap_err()` 要求 Ok 侧可 Debug。
// 只打 id —— 闭包本身没有可读表示。
impl std::fmt::Debug for PendingAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingAction")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

/// 插件生命周期管理器。
///
/// 单线程模型（AHK 引擎也是单线程）。因此 `ActionFn` 不带 `Send` 约束
/// —— 加了会无谓限制闭包捕获的形态。
#[derive(Default)]
pub struct PluginManager {
    /// `pluginId -> 记录`。
    plugins: HashMap<String, PluginRecord>,
    /// `(pluginId, actionId) -> 回调`。
    ///
    /// 🔴 用二元组而不是 AHK 的 `"pluginId:actionId"` 字符串拼接：拼接会引入
    /// 「ID 里含冒号就串键」这类只在异常数据下才炸的缺陷，元组从类型上消除它。
    actions: HashMap<(String, String), ActionFn>,
    /// 加载期错误，按发生顺序累积（供调试与 Oracle 对账）。
    errors: Vec<PluginError>,
}

impl PluginManager {
    /// 创建空管理器。
    pub fn new() -> Self {
        Self::default()
    }

    // ---------------------------------------------------------------- 注册

    /// 注册插件。
    ///
    /// 校验顺序与 AHK 逐条一致（`PluginManager.ahk:67-98`）：
    ///
    /// 1. `id` 为空 → 拒绝
    /// 2. `entry` 缺失 → 拒绝
    /// 3. **重复 id → 拒绝，先到者胜**（不覆盖）
    /// 4. `permissions` 有词表外项 → 拒绝
    /// 5. 成功 → 存记录 + 发 `plugin_loaded`
    ///
    /// 🔴 第 3 步在第 4 步之前。顺序反了会让「重复安装一个权限写错的新版本」报出
    /// 权限错误，掩盖真正的原因（这个 id 已经被占了）。
    ///
    /// # 返回
    ///
    /// `true` = 注册成功；`false` = 拒绝（已记入
    /// [`errors`](Self::errors()) 并发 `plugin_error`）。
    pub fn register(
        &mut self,
        manifest: PluginManifest,
        host: &mut impl PluginHost,
        bus: &mut EventBus,
    ) -> bool {
        if manifest.id.is_empty() {
            self.record_error("", "Register rejected: missing 'id'", host, bus);
            return false;
        }
        let id = manifest.id.clone();

        let Some(entry) = manifest.entry else {
            self.record_error(&id, "Register rejected: missing 'entry'", host, bus);
            return false;
        };

        // 外部 exe 入口的运行时/协议校验。
        match entry.kind {
            EntryKind::Exe => {
                if entry.runtime != PluginRuntime::Rust {
                    self.record_error(
                        &id,
                        "Register rejected: exe entry requires runtime 'rust'",
                        host,
                        bus,
                    );
                    return false;
                }
                if entry.protocol != 1 {
                    self.record_error(
                        &id,
                        &format!(
                            "Register rejected: unsupported plugin protocol {}",
                            entry.protocol
                        ),
                        host,
                        bus,
                    );
                    return false;
                }
            }
            EntryKind::Lua => {
                // 🔴 Lua 运行时已于 2026-12-12 移除。清单仍可声明 kind=lua（解析层
                //    不拒绝，好让配置面板把它列出来给用户看），但**注册一律拒绝**：
                //    静默放行会让用户以为插件加载成功，实际永远不执行。
                self.record_error(
                    &id,
                    "Register rejected: Lua 运行时已移除，请改用 kind=builtin 或 kind=exe",
                    host,
                    bus,
                );
                return false;
            }
            EntryKind::Builtin => {}
        }

        // 🔴 先到者胜：重复 id 不覆盖，也不清空已有动作
        if self.plugins.contains_key(&id) {
            self.record_error(
                &id,
                "Register rejected: duplicate plugin (first wins)",
                host,
                bus,
            );
            return false;
        }

        // 严格权限校验：任何一项在词表外就整包拒绝（与 ApiView 的宽松忽略不同）
        let mut permissions: Vec<Permission> = Vec::with_capacity(manifest.permissions.len());
        for raw in &manifest.permissions {
            match Permission::parse(raw) {
                Some(p) => permissions.push(p),
                None => {
                    self.record_error(
                        &id,
                        &format!("Register rejected: unknown permission '{raw}'"),
                        host,
                        bus,
                    );
                    return false;
                }
            }
        }

        let api =
            ApiView::new(&permissions, id.clone()).with_http_hosts(manifest.http_hosts.clone());
        self.plugins.insert(id.clone(), PluginRecord { entry, api });

        // 成功路径不写日志（见模块文档）。事件总线是观察层，发不出也不影响注册结果。
        bus.publish(
            EventType::PluginLoaded,
            &EventData::new().with("pluginId", id),
        );
        true
    }

    /// 按清单入口拉起插件。
    ///
    /// 对应 AHK `LoadEntry(id)`（`PluginManager.ahk:106-128`）。生成端在
    /// 引擎引导期对每个插件各调一次。
    ///
    /// 🔴 **入口失败不注销插件**。插件仍在表里，动作仍可注册/调用 —— 因为一个插件的
    /// 入口写错不该连带毁掉它已经注册好的动作，更不该影响其他插件（错误隔离，约束 4）。
    ///
    /// # 返回
    ///
    /// `true` = 入口执行成功；`false` = 未注册或执行失败。
    pub fn load_entry(&mut self, id: &str, host: &mut impl PluginHost, bus: &mut EventBus) -> bool {
        // 先算出需要的两个值并结束对 self.plugins 的不可变借用 —— 下面 record_error 要 &mut self
        let resolved = self
            .plugins
            .get(id)
            .map(|r| (r.entry.clone(), r.api.clone()));
        let Some((entry, api)) = resolved else {
            self.record_error(id, "LoadEntry rejected: plugin not registered", host, bus);
            return false;
        };
        // 错误信息里要报「哪个入口」：builtin 报函数名，exe / 旧 lua 清单报文件名。
        let entry_desc = match entry.kind {
            EntryKind::Builtin => entry.resolved_func().to_string(),
            EntryKind::Lua | EntryKind::Exe => entry.file.clone(),
        };

        match host.run_entry(&entry, &api) {
            Ok(pending) => {
                // 入口执行成功 → 注册它产出的动作。
                //
                // 🔴 动作注册失败**不回退入口结果**：插件已经跑起来了，
                //    个别动作注册失败不该让它整体算失败（错误隔离）。
                //    失败会经 `record_error` 留痕。
                for p in pending {
                    let _ = self.register_action(id, &p.id, p.run, host, bus);
                }
                true
            }
            Err(message) => {
                self.record_error(
                    id,
                    &format!("entry '{entry_desc}' failed: {message}"),
                    host,
                    bus,
                );
                false
            }
        }
    }

    // ---------------------------------------------------------------- 动作表

    /// 插件入口内注册动作实现（经 API 视图的 `RegisterAction` 调用）。
    ///
    /// # 🔴 拒绝孤儿注册
    ///
    /// 插件未注册就注册动作 → 拒绝并记错（`PluginManager.ahk:30-33`）。没有这道门，
    /// 一个卸载后残留的闭包会永远留在表里，把同名动作的重新注册顶掉。
    ///
    /// # 返回
    ///
    /// `true` = 注册成功（同名动作会被覆盖）；`false` = 插件未注册。
    pub fn register_action<F>(
        &mut self,
        plugin_id: &str,
        action_id: &str,
        action: F,
        host: &mut impl PluginHost,
        bus: &mut EventBus,
    ) -> bool
    where
        F: FnMut() -> Result<(), String> + 'static,
    {
        if !self.plugins.contains_key(plugin_id) {
            self.record_error(
                plugin_id,
                "RegisterAction rejected: plugin not registered",
                host,
                bus,
            );
            return false;
        }
        let boxed: ActionFn = Box::new(action);
        self.actions
            .insert((plugin_id.to_string(), action_id.to_string()), boxed);
        true
    }

    /// 调用插件动作（核心侧唯一入口）。
    ///
    /// 对应 AHK `InvokeAction`（`PluginManager.ahk:45-59`）与全局薄壳
    /// `PluginAction`。
    ///
    /// # 三种结果
    ///
    /// | 情况 | 返回 | 留痕 |
    /// |---|---|---|
    /// | 动作不存在（插件没加载 / 没注册该动作 / 已被卸载） | `false` | **只写日志** |
    /// | 动作执行成功 | `true` | 无 |
    /// | 动作执行失败 | `false` | 记错 + `plugin_error` |
    ///
    /// 🔴 第一行是易错点：动作缺席走的是 AHK 的 `_log` 而**不是**
    /// `_recordError`。用错了会把「插件没装这个动作」这种正常情况堆进错误列表，
    /// 还把 `plugin_error` 事件刷屏。它**不是错误**，只是一次没命中。
    pub fn invoke_action(
        &mut self,
        plugin_id: &str,
        action_id: &str,
        host: &mut impl PluginHost,
        bus: &mut EventBus,
    ) -> bool {
        let key = (plugin_id.to_string(), action_id.to_string());
        let outcome = match self.actions.get_mut(&key) {
            Some(action) => action(),
            None => {
                host.log_warn(
                    SOURCE,
                    &format!(
                        "action not available: {plugin_id}:{action_id} (插件未加载或未注册该动作)"
                    ),
                );
                return false;
            }
        };

        match outcome {
            Ok(()) => true,
            Err(message) => {
                self.record_error(
                    plugin_id,
                    &format!("action '{action_id}' failed: {message}"),
                    host,
                    bus,
                );
                false
            }
        }
    }

    // ---------------------------------------------------------------- 查询与卸载

    /// 卸载插件，并**一并清除它的全部动作**。
    ///
    /// 对应 AHK `Unregister(id)`（`PluginManager.ahk:130-136`），但
    /// **修正了一处缺陷**：
    ///
    /// 🔴 AHK 版只 `Plugins.Delete(id)`，`Actions` 里该插件的条目
    /// **全部残留**。后果是卸载后 `InvokeAction` 仍会执行已卸载插件的闭包 ——
    /// 所谓「可删除性保证」在这条路径上是破的。本移植在卸载时同步清空动作表。
    ///
    /// # 返回
    ///
    /// `true` = 确实卸载了一个插件；`false` = 该 id 本来就没注册。
    pub fn unregister(&mut self, id: &str) -> bool {
        if self.plugins.remove(id).is_none() {
            return false;
        }
        self.actions.retain(|(pid, _), _| pid.as_str() != id);
        true
    }

    /// 取插件记录。
    pub fn get(&self, id: &str) -> Option<&PluginRecord> {
        self.plugins.get(id)
    }

    /// 取按权限裁剪的 API 视图。
    ///
    /// 对应 AHK `GetAPI(id)`（`PluginManager.ahk:146-152`）。未知插件返回
    /// `None`（AHK 返回空串）。
    ///
    /// 🔴 AHK 版还有一条「api view unavailable → 拒绝」的分支（`:116-119`），在本
    /// 移植里**不可达**：`ApiView` 在注册期就构造好并存进记录，`get`
    /// 成功即必有视图。该分支已删除，不保留死代码。
    pub fn api_view(&self, id: &str) -> Option<&ApiView> {
        self.plugins.get(id).map(PluginRecord::api)
    }

    /// 加载期错误列表（按发生顺序）。
    pub fn errors(&self) -> &[PluginError] {
        &self.errors
    }

    /// 已注册插件数。
    pub fn plugin_count(&self) -> usize {
        self.plugins.len()
    }

    /// 是否没有任何插件。
    pub fn is_empty(&self) -> bool {
        self.plugins.is_empty()
    }

    /// 已注册动作数（跨全部插件）。
    pub fn action_count(&self) -> usize {
        self.actions.len()
    }

    /// 某插件注册了几个动作。
    pub fn action_count_for(&self, plugin_id: &str) -> usize {
        self.actions
            .keys()
            .filter(|(pid, _)| pid.as_str() == plugin_id)
            .count()
    }

    /// 某插件已注册的动作 id（**按字典序**，供日志与对账）。
    ///
    /// # 为什么要排序
    ///
    /// `HashMap` 的遍历顺序不保证，同一份配置两次运行可能打印不同顺序，
    /// 让日志对比失效。排序后输出稳定。
    pub fn action_ids_for(&self, plugin_id: &str) -> Vec<String> {
        let mut ids: Vec<String> = self
            .actions
            .keys()
            .filter(|(pid, _)| pid.as_str() == plugin_id)
            .map(|(_, aid)| aid.clone())
            .collect();
        ids.sort();
        ids
    }

    // ---------------------------------------------------------------- 内部

    /// 记一条错误：入列表 → 写日志 → 发 `plugin_error`。
    ///
    /// 对应 AHK `_recordError`（`PluginManager.ahk:171-178`），顺序照抄。
    ///
    /// 这是本模块**唯一**写日志的地方 —— 所有失败路径都必须经过它，成功路径一次也不调。
    fn record_error(
        &mut self,
        plugin_id: &str,
        message: &str,
        host: &mut impl PluginHost,
        bus: &mut EventBus,
    ) {
        self.errors.push(PluginError {
            plugin_id: plugin_id.to_string(),
            message: message.to_string(),
        });
        host.log_warn(SOURCE, message);
        bus.publish(
            EventType::PluginError,
            &EventData::new()
                .with("pluginId", plugin_id)
                .with("message", message),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apibridge::Namespace;
    use std::sync::{Arc, Mutex};

    /// 记录型假宿主：收集日志与入口调用。
    #[derive(Default)]
    struct FakeHost {
        logs: Vec<String>,
        entry_calls: Vec<String>,
        /// 非空 = 入口执行失败，内容为错误消息。
        fail_entry_with: Option<String>,
        /// 最近一次入口调用收到的授权命名空间（用于验证权限裁剪真的传到了入口）。
        last_granted: Vec<String>,
        /// 入口要产出的动作。测试按需填，`run_entry` 取走后清空。
        actions_to_register: Vec<PendingAction>,
    }

    impl PluginHost for FakeHost {
        fn log_warn(&mut self, source: &str, message: &str) {
            self.logs.push(format!("{source}: {message}"));
        }

        fn run_entry(
            &mut self,
            entry: &PluginEntry,
            api: &ApiView,
        ) -> Result<Vec<PendingAction>, String> {
            // 记下「哪个入口被拉起」：builtin 记函数名，exe / 旧 lua 清单记文件名。
            let desc = match entry.kind {
                EntryKind::Builtin => entry.resolved_func().to_string(),
                EntryKind::Lua | EntryKind::Exe => entry.file.clone(),
            };
            self.entry_calls
                .push(format!("{}::{desc}", api.plugin_id()));
            self.last_granted = api
                .granted()
                .iter()
                .map(|ns| ns.as_str().to_string())
                .collect();
            match &self.fail_entry_with {
                Some(message) => Err(message.clone()),
                // 假宿主不产出动作 —— 动作注册由 `actions_to_register` 单独控制，
                // 这样「入口成功但无动作」与「入口产出动作」两种情况都能测。
                None => Ok(std::mem::take(&mut self.actions_to_register)),
            }
        }
    }

    /// 订阅某类事件，返回收集器。
    fn watch(bus: &mut EventBus, event: EventType) -> Arc<Mutex<Vec<EventData>>> {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        bus.subscribe(event, move |data| sink.lock().unwrap().push(data.clone()));
        seen
    }

    fn manifest(id: &str) -> PluginManifest {
        PluginManifest::new(id)
    }

    /// 已移除的 Lua 入口必须被注册拒绝（解析层放行给面板展示，注册层拒绝）。
    #[test]
    fn register_rejects_legacy_lua_entry() {
        let mut mgr = PluginManager::new();
        let mut host = FakeHost::default();
        let mut bus = EventBus::new();
        let manifest = manifest("lua_legacy").with_entry(PluginEntry {
            kind: EntryKind::Lua,
            file: "main.lua".to_string(),
            runtime: PluginRuntime::Lua,
            ..Default::default()
        });
        assert!(
            !mgr.register(manifest, &mut host, &mut bus),
            "Lua 入口注册必须被拒绝"
        );
        assert_eq!(mgr.plugin_count(), 0);
        assert!(
            mgr.errors()
                .iter()
                .any(|e| e.message.contains("Lua 运行时已移除")),
            "错误应说明 Lua 运行时已移除: {:?}",
            mgr.errors()
        );
    }

    // ------------------------------------------------------------ 注册

    /// 🔴 入口产出的动作必须被 `load_entry` 真正注册。
    ///
    /// 这条是 Round 82 加 `PendingAction` 之后补的：
    /// 旧签名 `run_entry -> Result<(), String>` 根本没有「产出动作」这个通道，
    /// 所以插件动作永远注册不上 —— 而所有测试仍然全绿。
    #[test]
    fn entry_actions_are_registered_by_load_entry() {
        let mut mgr = PluginManager::new();
        let mut host = FakeHost::default();
        let mut bus = EventBus::new();

        host.actions_to_register = vec![PendingAction {
            id: "goto".to_string(),
            run: Box::new(|| Ok(())),
        }];

        assert!(mgr.register(manifest("p"), &mut host, &mut bus));
        assert_eq!(mgr.action_count(), 0, "入口执行前不该有动作");

        assert!(mgr.load_entry("p", &mut host, &mut bus));
        assert_eq!(mgr.action_count(), 1, "入口产出的动作必须被注册");
        assert_eq!(mgr.action_ids_for("p"), vec!["goto"]);
    }

    /// 入口失败时**不注册任何动作**。
    #[test]
    fn failed_entry_registers_nothing() {
        let mut mgr = PluginManager::new();
        let mut host = FakeHost::default();
        let mut bus = EventBus::new();

        host.fail_entry_with = Some("boom".to_string());
        host.actions_to_register = vec![PendingAction {
            id: "x".to_string(),
            run: Box::new(|| Ok(())),
        }];

        assert!(mgr.register(manifest("p"), &mut host, &mut bus));
        assert!(!mgr.load_entry("p", &mut host, &mut bus));
        assert_eq!(mgr.action_count(), 0, "入口失败不该留下动作");
    }

    #[test]
    fn register_success_stores_plugin_and_publishes_plugin_loaded() {
        let mut pm = PluginManager::new();
        let mut host = FakeHost::default();
        let mut bus = EventBus::new();
        let loaded = watch(&mut bus, EventType::PluginLoaded);

        assert!(pm.register(manifest("alpha"), &mut host, &mut bus));
        assert_eq!(pm.plugin_count(), 1);
        assert!(pm.get("alpha").is_some());

        let events = loaded.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].get("pluginId"), Some("alpha"));
        // 🔴 成功路径不落盘
        let logs = &host.logs;
        assert!(logs.is_empty(), "注册成功不该写任何日志: {logs:?}");
    }

    #[test]
    fn register_duplicate_is_rejected_and_first_wins() {
        let mut pm = PluginManager::new();
        let mut host = FakeHost::default();
        let mut bus = EventBus::new();
        let failed = watch(&mut bus, EventType::PluginError);

        assert!(pm.register(manifest("alpha"), &mut host, &mut bus));
        assert!(!pm.register(manifest("alpha"), &mut host, &mut bus));

        assert_eq!(pm.plugin_count(), 1, "重复注册不得产生第二条记录");
        let errors = pm.errors();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].plugin_id, "alpha");
        let duplicate = &errors[0].message;
        assert!(duplicate.contains("duplicate"), "{duplicate}");
        assert_eq!(failed.lock().unwrap().len(), 1);
    }

    #[test]
    fn register_empty_id_is_rejected_with_empty_plugin_id() {
        let mut pm = PluginManager::new();
        let mut host = FakeHost::default();
        let mut bus = EventBus::new();

        assert!(!pm.register(manifest(""), &mut host, &mut bus));
        assert_eq!(pm.plugin_count(), 0);
        assert_eq!(pm.errors()[0].plugin_id, "", "连 ID 都没有，记录里应为空串");
        assert!(pm.errors()[0].message.contains("missing 'id'"));
    }

    #[test]
    fn register_missing_entry_is_rejected() {
        let mut pm = PluginManager::new();
        let mut host = FakeHost::default();
        let mut bus = EventBus::new();

        let mut m = manifest("alpha");
        m.entry = None;
        assert!(!pm.register(m, &mut host, &mut bus));
        assert_eq!(pm.plugin_count(), 0);
        assert!(pm.errors()[0].message.contains("missing 'entry'"));
    }

    #[test]
    fn register_unknown_permission_rejects_the_whole_plugin() {
        // 🔴 严格口径：不是忽略那一项，是整包拒绝（与 ApiView::from_names 相反）
        let mut pm = PluginManager::new();
        let mut host = FakeHost::default();
        let mut bus = EventBus::new();

        let m = manifest("alpha")
            .with_permission("window")
            .with_permission("admin");
        assert!(!pm.register(m, &mut host, &mut bus));
        assert_eq!(pm.plugin_count(), 0, "整包拒绝，不能带病注册");
        let msg = &pm.errors()[0].message;
        assert!(msg.contains("unknown permission"), "{msg}");
        assert!(msg.contains("admin"), "错误里必须带上原始名字: {msg}");
    }

    #[test]
    fn register_duplicate_permission_is_accepted() {
        // AHK 不查重复；ApiView 用集合天然去重，所以重复声明无害
        let mut pm = PluginManager::new();
        let mut host = FakeHost::default();
        let mut bus = EventBus::new();

        let m = manifest("alpha")
            .with_permission("selection")
            .with_permission("selection");
        assert!(pm.register(m, &mut host, &mut bus));
        let record = pm.get("alpha").unwrap();
        assert_eq!(record.permissions().len(), 2, "原始声明保留两项");
        assert_eq!(record.api().granted().len(), 1, "授权集合去重后只有一项");
    }

    #[test]
    fn register_duplicate_check_precedes_permission_check() {
        // 🔴 顺序敏感：重复 + 权限非法时，报的必须是 duplicate
        let mut pm = PluginManager::new();
        let mut host = FakeHost::default();
        let mut bus = EventBus::new();

        assert!(pm.register(manifest("alpha"), &mut host, &mut bus));
        let bad = manifest("alpha").with_permission("admin");
        assert!(!pm.register(bad, &mut host, &mut bus));

        let msg = &pm.errors()[0].message;
        assert!(msg.contains("duplicate"), "重复检查必须先于权限检查: {msg}");
    }

    #[test]
    fn api_view_is_trimmed_by_manifest_permissions() {
        let mut pm = PluginManager::new();
        let mut host = FakeHost::default();
        let mut bus = EventBus::new();

        pm.register(
            manifest("alpha").with_permission("window"),
            &mut host,
            &mut bus,
        );
        let api = pm.api_view("alpha").unwrap();
        assert!(api.has(Namespace::Window));
        assert!(!api.has(Namespace::Selection), "没申请就不该有");
        assert_eq!(api.plugin_id(), "alpha", "config.* 作用域隔离靠它");
    }

    #[test]
    fn api_view_of_unknown_plugin_is_none() {
        let pm = PluginManager::new();
        assert!(pm.api_view("ghost").is_none());
        assert!(pm.get("ghost").is_none());
    }

    // ------------------------------------------------------------ 动作表

    #[test]
    fn register_action_requires_a_registered_plugin() {
        let mut pm = PluginManager::new();
        let mut host = FakeHost::default();
        let mut bus = EventBus::new();

        assert!(!pm.register_action("ghost", "do", || Ok(()), &mut host, &mut bus));
        assert_eq!(pm.action_count(), 0, "孤儿注册不得进表");
        assert!(pm.errors()[0].message.contains("plugin not registered"));
    }

    #[test]
    fn registered_action_is_invocable() {
        let mut pm = PluginManager::new();
        let mut host = FakeHost::default();
        let mut bus = EventBus::new();

        pm.register(manifest("alpha"), &mut host, &mut bus);
        let hits = Arc::new(Mutex::new(0));
        let h = Arc::clone(&hits);
        assert!(pm.register_action(
            "alpha",
            "do",
            move || {
                *h.lock().unwrap() += 1;
                Ok(())
            },
            &mut host,
            &mut bus
        ));

        assert_eq!(pm.action_count(), 1);
        assert_eq!(pm.action_count_for("alpha"), 1);
        assert!(pm.invoke_action("alpha", "do", &mut host, &mut bus));
        assert_eq!(*hits.lock().unwrap(), 1);
        assert!(host.logs.is_empty(), "成功调用不写日志");
    }

    #[test]
    fn invoke_unknown_action_returns_false_and_logs_only() {
        // 🔴 AHK 的 _log 而非 _recordError：缺席不是错误，不进 Errors、不发事件
        let mut pm = PluginManager::new();
        let mut host = FakeHost::default();
        let mut bus = EventBus::new();
        let failed = watch(&mut bus, EventType::PluginError);

        pm.register(manifest("alpha"), &mut host, &mut bus);
        assert!(!pm.invoke_action("alpha", "nope", &mut host, &mut bus));

        let errors = pm.errors();
        assert!(errors.is_empty(), "动作缺席不该进错误列表: {errors:?}");
        assert!(
            failed.lock().unwrap().is_empty(),
            "动作缺席不该发 plugin_error"
        );
        assert_eq!(host.logs.len(), 1, "但必须留痕");
        let log = &host.logs[0];
        assert!(log.contains("action not available"), "{log}");
    }

    #[test]
    fn action_failure_is_isolated_recorded_and_returns_false() {
        let mut pm = PluginManager::new();
        let mut host = FakeHost::default();
        let mut bus = EventBus::new();
        let failed = watch(&mut bus, EventType::PluginError);

        pm.register(manifest("alpha"), &mut host, &mut bus);
        pm.register_action(
            "alpha",
            "boom",
            || Err("kaboom".into()),
            &mut host,
            &mut bus,
        );

        // 不 panic、不冒泡，只返回 false
        assert!(!pm.invoke_action("alpha", "boom", &mut host, &mut bus));

        let errors = pm.errors();
        assert_eq!(errors.len(), 1);
        let message = &errors[0].message;
        assert!(message.contains("kaboom"), "{message}");
        assert!(message.contains("boom"), "{message}");
        assert_eq!(failed.lock().unwrap().len(), 1);
    }

    #[test]
    fn same_action_name_under_different_plugins_does_not_collide() {
        let mut pm = PluginManager::new();
        let mut host = FakeHost::default();
        let mut bus = EventBus::new();

        pm.register(manifest("alpha"), &mut host, &mut bus);
        pm.register(manifest("beta"), &mut host, &mut bus);
        pm.register_action("alpha", "do", || Ok(()), &mut host, &mut bus);
        pm.register_action("beta", "do", || Ok(()), &mut host, &mut bus);

        assert_eq!(pm.action_count(), 2, "同名动作分属不同插件，必须分开存");
        assert!(pm.invoke_action("alpha", "do", &mut host, &mut bus));
        assert!(pm.invoke_action("beta", "do", &mut host, &mut bus));
    }

    #[test]
    fn re_registering_the_same_action_overwrites_it() {
        // AHK：Actions[key] := fn，后到者覆盖
        let mut pm = PluginManager::new();
        let mut host = FakeHost::default();
        let mut bus = EventBus::new();

        pm.register(manifest("alpha"), &mut host, &mut bus);
        let hits = Arc::new(Mutex::new(Vec::new()));

        let h1 = Arc::clone(&hits);
        pm.register_action(
            "alpha",
            "do",
            move || {
                h1.lock().unwrap().push(1u8);
                Ok(())
            },
            &mut host,
            &mut bus,
        );
        let h2 = Arc::clone(&hits);
        pm.register_action(
            "alpha",
            "do",
            move || {
                h2.lock().unwrap().push(2u8);
                Ok(())
            },
            &mut host,
            &mut bus,
        );

        assert_eq!(pm.action_count(), 1);
        pm.invoke_action("alpha", "do", &mut host, &mut bus);
        assert_eq!(*hits.lock().unwrap(), vec![2u8], "只该执行后注册的那个");
    }

    // ------------------------------------------------------------ 卸载（可删除性）

    #[test]
    fn unregister_removes_plugin_and_all_its_actions() {
        // 🔴 本移植修正了 AHK 的缺陷：卸载必须连动作一起清
        let mut pm = PluginManager::new();
        let mut host = FakeHost::default();
        let mut bus = EventBus::new();

        pm.register(manifest("alpha"), &mut host, &mut bus);
        pm.register_action("alpha", "a", || Ok(()), &mut host, &mut bus);
        pm.register_action("alpha", "b", || Ok(()), &mut host, &mut bus);
        assert_eq!(pm.action_count_for("alpha"), 2);

        assert!(pm.unregister("alpha"));
        assert_eq!(pm.plugin_count(), 0);
        assert_eq!(pm.action_count(), 0, "动作必须随插件一起消失");
        assert!(pm.get("alpha").is_none());
    }

    #[test]
    fn invoking_an_action_of_an_unregistered_plugin_returns_false_silently() {
        // 可删除性保证：插件被删掉后调用点静默返回 false，绝不抛错
        let mut pm = PluginManager::new();
        let mut host = FakeHost::default();
        let mut bus = EventBus::new();

        pm.register(manifest("alpha"), &mut host, &mut bus);
        let hits = Arc::new(Mutex::new(0));
        let h = Arc::clone(&hits);
        pm.register_action(
            "alpha",
            "do",
            move || {
                *h.lock().unwrap() += 1;
                Ok(())
            },
            &mut host,
            &mut bus,
        );

        assert!(pm.unregister("alpha"));
        assert!(!pm.invoke_action("alpha", "do", &mut host, &mut bus));
        assert_eq!(*hits.lock().unwrap(), 0, "已卸载插件的闭包绝不能再跑");
        assert!(pm.errors().is_empty(), "缺席不是错误，不该进 Errors");
    }

    #[test]
    fn unregister_unknown_plugin_returns_false() {
        let mut pm = PluginManager::new();
        assert!(!pm.unregister("ghost"));
    }

    #[test]
    fn plugin_can_be_reinstalled_after_unregister() {
        // 「先到者胜」不该变成「装过一次就永远装不回来」
        let mut pm = PluginManager::new();
        let mut host = FakeHost::default();
        let mut bus = EventBus::new();

        pm.register(manifest("alpha"), &mut host, &mut bus);
        pm.register_action("alpha", "do", || Ok(()), &mut host, &mut bus);
        pm.unregister("alpha");

        assert!(
            pm.register(manifest("alpha"), &mut host, &mut bus),
            "重装必须成功"
        );
        assert!(
            !pm.invoke_action("alpha", "do", &mut host, &mut bus),
            "旧动作不该复活"
        );
        assert!(pm.register_action("alpha", "do", || Ok(()), &mut host, &mut bus));
        assert!(pm.invoke_action("alpha", "do", &mut host, &mut bus));
    }

    // ------------------------------------------------------------ 入口拉起

    #[test]
    fn load_entry_requires_a_registered_plugin() {
        let mut pm = PluginManager::new();
        let mut host = FakeHost::default();
        let mut bus = EventBus::new();

        assert!(!pm.load_entry("ghost", &mut host, &mut bus));
        assert!(host.entry_calls.is_empty(), "不该尝试拉起");
        assert!(pm.errors()[0].message.contains("plugin not registered"));
    }

    #[test]
    fn load_entry_uses_default_register_when_func_is_empty() {
        let mut pm = PluginManager::new();
        let mut host = FakeHost::default();
        let mut bus = EventBus::new();

        pm.register(manifest("alpha"), &mut host, &mut bus);
        assert!(pm.load_entry("alpha", &mut host, &mut bus));
        assert_eq!(host.entry_calls, vec!["alpha::Register".to_string()]);
    }

    #[test]
    fn load_entry_uses_named_func_and_passes_trimmed_api() {
        let mut pm = PluginManager::new();
        let mut host = FakeHost::default();
        let mut bus = EventBus::new();

        let m = manifest("alpha")
            .with_entry(PluginEntry::named("Main"))
            .with_permission("run");
        pm.register(m, &mut host, &mut bus);
        assert!(pm.load_entry("alpha", &mut host, &mut bus));

        assert_eq!(host.entry_calls, vec!["alpha::Main".to_string()]);
        // 🔴 入口拿到的是**按权限裁剪后**的视图，不是全量
        assert!(host.last_granted.contains(&"run".to_string()));
        assert!(host.last_granted.contains(&"send".to_string()));
        assert!(!host.last_granted.contains(&"window".to_string()));
    }

    #[test]
    fn load_entry_failure_is_isolated_and_plugin_stays_registered() {
        let mut pm = PluginManager::new();
        let mut host = FakeHost {
            fail_entry_with: Some("入口炸了".into()),
            ..Default::default()
        };
        let mut bus = EventBus::new();
        let failed = watch(&mut bus, EventType::PluginError);

        pm.register(manifest("alpha"), &mut host, &mut bus);
        assert!(!pm.load_entry("alpha", &mut host, &mut bus));

        assert_eq!(pm.plugin_count(), 1, "入口失败不注销插件");
        assert!(pm.get("alpha").is_some());
        let errors = pm.errors();
        assert_eq!(errors.len(), 1);
        let message = &errors[0].message;
        assert!(message.contains("入口炸了"), "{message}");
        assert!(errors[0].message.contains("Register"), "消息里要带上入口名");
        assert_eq!(failed.lock().unwrap().len(), 1);
    }

    // ------------------------------------------------------------ 错误隔离

    #[test]
    fn one_broken_plugin_does_not_affect_others() {
        let mut pm = PluginManager::new();
        let mut host = FakeHost::default();
        let mut bus = EventBus::new();

        let bad = manifest("bad").with_permission("admin");
        assert!(!pm.register(bad, &mut host, &mut bus));
        assert!(pm.register(manifest("good"), &mut host, &mut bus));

        assert_eq!(pm.plugin_count(), 1);
        assert!(pm.get("good").is_some());
        assert!(pm.register_action("good", "do", || Ok(()), &mut host, &mut bus));
        assert!(pm.invoke_action("good", "do", &mut host, &mut bus));
    }

    #[test]
    fn errors_accumulate_in_occurrence_order() {
        let mut pm = PluginManager::new();
        let mut host = FakeHost::default();
        let mut bus = EventBus::new();

        pm.register(manifest(""), &mut host, &mut bus); // missing id
        pm.register(manifest("alpha"), &mut host, &mut bus); // ok
        pm.register(manifest("alpha"), &mut host, &mut bus); // duplicate
        pm.load_entry("ghost", &mut host, &mut bus); // not registered

        let messages: Vec<&str> = pm.errors().iter().map(|e| e.message.as_str()).collect();
        assert_eq!(messages.len(), 3);
        assert!(messages[0].contains("missing 'id'"), "{messages:?}");
        assert!(messages[1].contains("duplicate"), "{messages:?}");
        assert!(
            messages[2].contains("plugin not registered"),
            "{messages:?}"
        );
        assert_eq!(pm.errors()[0].plugin_id, "");
        assert_eq!(pm.errors()[1].plugin_id, "alpha");
    }

    #[test]
    fn new_manager_is_empty() {
        let pm = PluginManager::new();
        assert!(pm.is_empty());
        assert_eq!(pm.plugin_count(), 0);
        assert_eq!(pm.action_count(), 0);
        assert!(pm.errors().is_empty());
    }

    #[test]
    fn permission_vocabulary_comes_from_apibridge_not_a_local_copy() {
        // 复用校验：本模块不另立词表，词表必须与 Permission::ALL 完全一致
        // （2026-12-02 由 6 项扩到 7 项，加了 paths）
        let mut pm = PluginManager::new();
        let mut host = FakeHost::default();
        let mut bus = EventBus::new();

        let mut m = manifest("all");
        for p in Permission::ALL {
            m = m.with_permission(p.as_str());
        }
        assert!(pm.register(m, &mut host, &mut bus));
        // 🔴 这里刻意用**字面量 7** 而不是 `Permission::ALL.len()`。
        //
        // 用常量会变成同义反复：`register` 内部就是遍历 ALL 逐项登记，
        // 两边都取自同一个常量，写错了也测不出来。
        // 字面量才能发现「登记环节漏了某一项」。
        assert_eq!(
            pm.get("all").unwrap().permissions().len(),
            8,
            "pluginmgr 应登记全部 8 项权限（2026-12-02 加 paths、2026-12-04 加 network）"
        );
    }
}
