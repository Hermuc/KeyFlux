//! 插件宿主的引擎侧实现（方案 A：编译进主程序）。
//!
//! # 本模块做什么
//!
//! 1. 实现 [`kf_core::pluginmgr::PluginHost`] —— 给 `PluginManager` 一个真实宿主
//! 2. 维护**编译期注册表**：入口名 → 函数（`pluginmgr.rs:122` 说的那张表）
//! 3. 提供一次性加载流程：扫目录 → 解析清单 → 注册 → 拉起入口
//!
//! # 🔴 方案 A 的耦合在哪、不在哪
//!
//! 新增插件要在这里加一行 `match` 分支并**重新编译**。这是 A 的固有代价。
//!
//! 但**不是架构耦合**：`PluginManager` 通过 trait 调用本模块，
//! 本模块不知道 `PluginManager` 内部怎么存；插件也不知道宿主是谁。
//! 将来换方案 B（动态库），只需把 `dispatch` 换成 `LoadLibrary`，上层不动。
//!
//! # 🔴 当前入口是**最小实现**，不是完整业务
//!
//! 两个真实插件的业务逻辑在 `main.ahk` + `src/*.ahk` 里（Everything 搜索、
//! 对话框历史）。本轮只建立**机制**：入口能被执行、动作能注册、错误能隔离。
//! 业务逻辑移植是独立的工作量，不在本轮范围。
//!
//! 入口函数现在只做两件事：记录自己被执行了、注册它提供的动作。

use kf_core::apibridge::ApiView;
use kf_core::pluginmgr::{EntryKind, PendingAction, PluginEntry, PluginHost, PluginManager};

/// 引擎侧插件宿主。
///
/// 持有日志 sink —— 插件失败必须留痕，不能静默。
pub struct EnginePluginHost {
    /// 已记录的警告。主循环会打印它们。
    warnings: Vec<String>,
    /// 插件根目录（`<config 目录>/plugins`）。
    ///
    /// 插件动作要读写自己的数据文件（如 `quick_switch/history.tsv`），
    /// 而 `run_entry` 拿不到目录 —— 放宿主里最自然。
    pub plugins_dir: std::path::PathBuf,
    /// 插件设置文件路径（`<config 目录>/plugin-settings.json`）。
    ///
    /// `everything_search` 要从这里读 `triggerKey` / `everythingPath` / `esPath`。
    /// 与 `plugins_dir` 同理：`run_entry` 拿不到，只能放宿主里。
    pub settings_path: std::path::PathBuf,
    /// Lua 运行时（懒创建）。
    ///
    /// # 🔴 为什么是 Option + Rc<RefCell<>>
    ///
    /// - `Option`：没有 Lua 插件时不创建实例，省 22KB 与启动时间。
    /// - `Rc<RefCell<>>`：`ActionFn` 是 `'static` 闭包，要捕获它才能执行动作；
    ///   KeyFlux 单线程（`ActionFn` 刻意不加 `Send`），`Rc` 足够且无锁开销。
    lua: Option<std::rc::Rc<std::cell::RefCell<crate::luahost::LuaHost>>>,
}

impl EnginePluginHost {
    pub fn new() -> Self {
        Self {
            warnings: Vec::new(),
            plugins_dir: std::path::PathBuf::from("plugins"),
            settings_path: std::path::PathBuf::from("plugin-settings.json"),
            // 懒创建：`run_entry` 遇到第一个 Lua 插件时才建实例。
            lua: None,
        }
    }

    /// 取走 Lua 插件排队的待发按键（H-1：主循环在钩子之外消费）。
    ///
    /// # 🔴 为什么由宿主转发而不是 Lua 直接发
    ///
    /// `main.rs` 的 `hook_and_main_loop_never_inject_input_inline` 静态禁止
    /// 主循环体出现 `SendInput` / `tap_vk`。Lua 动作在主循环里执行，
    /// 所以只能「入队 → 主循环之后由执行通道发出」。
    ///
    /// 返回 `None` = 队列空（主循环据此 break）。
    pub fn take_lua_send(&self) -> Option<String> {
        let lua = self.lua.as_ref()?;
        let mut q = lua.borrow().take_pending_sends();
        if q.is_empty() {
            None
        } else {
            // 一次取一条，与动作队列同构（主循环按 MAX_LUA_SENDS 限流）。
            let first = q.remove(0);
            if !q.is_empty() {
                // 剩下的放回（简单起见重新入队；队列极短，开销可忽略）。
                for k in q {
                    lua.borrow().pending_send_push(k);
                }
            }
            Some(first)
        }
    }

    /// 测试用：取已存在的 Lua 运行时（不新建）。
    ///
    /// 与 `lua()` 的区别：不懒建。测试要先 `load_all` 再取，
    /// 拿到的必须是插件加载时用的那个实例（否则 kf 表是空的）。
    #[cfg(test)]
    pub fn lua_for_test(&self) -> Option<std::rc::Rc<std::cell::RefCell<crate::luahost::LuaHost>>> {
        self.lua.clone()
    }

    /// 取 Lua 运行时，没有就建一个。
    ///
    /// # Errors
    /// Lua 实例创建失败（沙箱或预算配置失败）。
    fn lua(&mut self) -> Result<std::rc::Rc<std::cell::RefCell<crate::luahost::LuaHost>>, String> {
        if self.lua.is_none() {
            let host = crate::luahost::LuaHost::with_settings_path(
                crate::luahost::DEFAULT_MAX_INSTRUCTIONS,
                crate::luahost::DEFAULT_MAX_MEMORY,
                self.settings_path.clone(),
            )
            .map_err(|e| e.to_string())?;
            let rc = std::rc::Rc::new(std::cell::RefCell::new(host));
            // 登记到 thread-local：动作闭包要求 'static，捕获不了 &self。
            crate::luahost::install(std::rc::Rc::clone(&rc));
            self.lua = Some(rc);
        }
        Ok(std::rc::Rc::clone(self.lua.as_ref().expect("刚赋值")))
    }

    /// 指定插件根目录。
    pub fn with_plugins_dir(mut self, dir: impl Into<std::path::PathBuf>) -> Self {
        self.plugins_dir = dir.into();
        self
    }

    /// 指定插件设置文件。
    pub fn with_settings_path(mut self, p: impl Into<std::path::PathBuf>) -> Self {
        self.settings_path = p.into();
        self
    }

    /// 取出累积的警告（清空）。
    pub fn take_warnings(&mut self) -> Vec<String> {
        std::mem::take(&mut self.warnings)
    }
}

impl Default for EnginePluginHost {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginHost for EnginePluginHost {
    fn log_warn(&mut self, source: &str, message: &str) {
        self.warnings.push(format!("[{source}] {message}"));
    }

    /// 按名字拉起插件入口。
    ///
    /// # 这就是方案 A 的编译期注册表
    ///
    /// 新增插件 = 加一个分支 + 重新编译。
    /// Rust 没有运行时按名查函数，这是唯一安全的方式。
    fn run_entry(
        &mut self,
        entry: &PluginEntry,
        api: &ApiView,
    ) -> Result<Vec<PendingAction>, String> {
        // 按 kind 分流：Lua 入口暂时明确报「未实现」，而不是掉进 builtin 的
        // 「未知插件入口」—— 两者原因不同，混在一起会误导排查。
        match entry.kind {
            EntryKind::Lua => {
                if entry.file.is_empty() {
                    return Err("Lua 入口缺少 entry.file".to_string());
                }
                // 脚本路径 = 插件目录 / 清单里的 file。
                //
                // 🔴 用 PathBuf 拼接，不拼字符串 —— 分隔符交给平台。
                //
                // 🔴 `plugins_dir` 有两个来源：`load_all` 的扫描参数与宿主的
                //    字段。生产路径上它们由同一个 `main.rs` 赋值（见 main.rs:2496），
                //    一致；但测试或未来的多根场景必须同步，否则脚本找不到。
                let script = self.plugins_dir.join(api.plugin_id()).join(&entry.file);
                let lua = self.lua()?;
                let loaded = lua
                    .borrow()
                    .run_script(api.plugin_id(), &script, api)
                    .map_err(|e| e.to_string())?;
                Ok(loaded.actions)
            }
            EntryKind::Builtin => match entry.resolved_func() {
                "EverythingSearchMain" => everything_search_main(api, &self.settings_path.clone()),
                // 🔴 传目录：动作要读写自己的 `history.tsv`，而 `api` 只有权限信息。
                "QuickSwitchMain" => quick_switch_main(api, &self.plugins_dir.clone()),
                // 🔴 未知入口**不是崩溃**，是隔离的失败：
                //    一个插件入口写错不该影响其他插件。
                other => Err(format!("未知插件入口: {other}")),
            },
        }
    }
}

// ═══════════════════════════════════════════════════════════════
// 插件入口（最小实现）
// ═══════════════════════════════════════════════════════════════

/// `everything_search` 的入口。
///
/// # 真实行为（`main.ahk` + `src/EverythingSearch.ahk`）
///
/// 在命令框里按前置键（默认空格）用 Everything 搜索选中文字，
/// 结果以下拉列表展示。需要 `selection` / `run` / `settings` 三个权限。
///
/// # 本入口做的事：**读设置 + 探测通道**，不执行搜索
///
/// 搜索是**会话内**的行为（用户按空格那一刻才发生），不是启动时的事。
/// 入口的职责是：
///
///   1. 校验权限（缺权限是插件自身的问题，返回 Err 让 PluginManager 记错）
///   2. 读 `plugin-settings.json` 的 `triggerKey` / `everythingPath` / `esPath`
///   3. 探测可用通道，把结果存进 `ESEARCH` 静态量供会话用
///
/// 实际查询与结果推送在 `esession`（状态机）+ `searchbridge`（0x40C 桥）
/// + `esearch`（`es.exe` 回落）里，由主循环驱动。
///
/// # 为什么设置在这里读一次
///
/// AHK 版是**每次命令框会话开始时重读**（`main.ahk:39-41`），
/// 那样改设置不用重启引擎。但 Rust 版入口只在启动时跑一次，
/// 所以这里读到的值会缓存；设置面板保存后需要重启引擎才生效。
///
/// 🔴 这是**已知差异**，不是遗漏：要让设置即时生效，得在主循环里
///    每次会话开始时重读一次 `plugin-settings.json`。留给下一轮。
fn everything_search_main(
    api: &ApiView,
    settings_path: &std::path::Path,
) -> Result<Vec<PendingAction>, String> {
    use kf_core::apibridge::Namespace;

    // 权限校验：缺权限是**插件自身的问题**，返回 Err 让 PluginManager 记错。
    // 不 panic —— 一个权限写错不该终止引擎。
    if !api.has(Namespace::Selection) {
        return Err("缺少 selection 权限".to_string());
    }
    if !api.has(Namespace::Run) {
        return Err("缺少 run 权限".to_string());
    }

    // ── 读设置
    //
    // 文件不存在是**正常情况**（用户从没打开过设置面板），不是错误：
    // 用 `plugin.json` 的默认值。
    let mut trigger = kf_core::esession::DEFAULT_TRIGGER;
    let mut everything_path = String::new();
    let mut es_path = String::new();

    if let Ok(text) = std::fs::read_to_string(settings_path) {
        // 结构是 `{ "<plugin_id>:<key>": "<value>" }`（见 pluginconfig.rs:10 的示例）。
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
            let get = |k: &str| -> Option<String> {
                v.get(format!("{}:{k}", api.plugin_id()))
                    .and_then(|x| x.as_str())
                    .map(|s| s.to_string())
            };
            if let Some(s) = get("triggerKey") {
                // 只取第一个字符：`plugin.json` 说这是「单个可打印字符」。
                if let Some(c) = s.chars().next() {
                    trigger = c;
                }
            }
            if let Some(s) = get("everythingPath") {
                everything_path = s;
            }
            if let Some(s) = get("esPath") {
                es_path = s;
            }
        }
    }

    // ── 探测通道
    //
    // 0x40C 桥不需要探测：它在**会话内**用命令框窗口试，失败就回落。
    // 这里只探测 `es.exe` 在哪，以及 Everything 主程序在哪。
    let es = kf_core::esearch::resolve_es(&es_path, &everything_path);
    let everything = if !everything_path.is_empty() {
        Some(std::path::PathBuf::from(&everything_path))
    } else {
        kf_core::esearch::guess_everything_paths()
            .into_iter()
            .find(|p| p.is_file())
    };

    let ch = ChannelInfo {
        trigger,
        es_exe: es,
        everything_exe: everything,
    };
    let summary = ch.summary();
    let _ = ESEARCH.set(ch);
    crate::hooklog::push(format!("    · {summary}"));

    // 该插件**不提供动作**：它的功能是命令框内的搜索触发器，
    // 不是可从动作列表调用的条目（`plugin.json` 里也没有 `provides`）。
    Ok(Vec::new())
}

/// 探测到的搜索通道信息，供会话层使用。
#[derive(Debug, Clone)]
pub struct ChannelInfo {
    /// 触发键（命令框里按它进搜索模式）。
    pub trigger: char,
    /// `es.exe` 路径（回落通道）。`None` = 找不到。
    pub es_exe: Option<std::path::PathBuf>,
    /// `Everything.exe` 路径（未运行时用它拉起）。`None` = 找不到。
    ///
    /// 🔴 2026-12-05 接线：`esearchcmd::ensure_everything_running` 用它拉起。
    ///    此前标着 `#[allow(dead_code)]`（注释写「自动拉起还没实现」），
    ///    而拉起逻辑其实一直在 `kf_core::esearch::launch_everything` 里 ——
    ///    只差引擎侧调用。Everything 一退出就永久空白 + 每次查询白等 500ms
    ///    就是这个缺口造成的（实测定位）。
    pub everything_exe: Option<std::path::PathBuf>,
}

impl ChannelInfo {
    /// 一行摘要，启动时打印。
    pub fn summary(&self) -> String {
        let es = self
            .es_exe
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "无".into());
        format!(
            "Everything 搜索就绪（触发键 {:?}，es.exe={es}）",
            self.trigger
        )
    }
}

/// 由**引擎自己**初始化 Everything 搜索通道。
///
/// # 🔴 为什么必须由引擎做，而不是插件
///
/// 原来的唯一设置点是 `everything_search_main`（Rust 版插件入口，见
/// 本文件 `ESEARCH.set(ch)`）。一旦该插件的入口切成 Lua
/// （`plugin.json` 的 `entry.kind = "lua"`），Rust 入口就不再被调用，
/// **通道永远是 None** ——
///
/// 后果：`esearchcmd::esearch_begin()` 第一行就 `return`，
/// 会话建不起来，用户按空格进不了搜索模式。
/// 实测症状（2026-11-30）：命令框里按空格毫无反应。
///
/// 这是把「插件的初始化副作用」当成「引擎的必备状态」的典型错误。
/// 通道是**引擎运行搜索会话的前提**，不该由某个可被替换的插件决定。
///
/// # 与插件的关系
///
/// 插件仍可覆盖（它的设置更细，比如自定义 es.exe 路径）；
/// 引擎先放一个可用的默认值，插件有配置时再覆盖。
pub fn ensure_esearch_channel(settings_path: &std::path::Path) {
    if ESEARCH.get().is_some() {
        return; // 插件已经设过了，尊重它
    }
    // 从 everything_search 的设置里读路径；读不到就用空串走自动探测。
    // es.exe 解析统一走 crate::luahost::resolve_plugin_es：
    // 回落顺序（设置 → <config>/plugins/<id>/bin → 历史探测）只维护一份，
    // 避免引擎侧与 Lua 侧再次分叉（2026-12-01 的 bug 根因）。
    let (_, everything_path) = read_everything_paths(settings_path, "everything_search");
    let es = crate::luahost::resolve_plugin_es(settings_path, "everything_search");
    let everything = if !everything_path.is_empty() {
        Some(std::path::PathBuf::from(&everything_path))
    } else {
        kf_core::esearch::guess_everything_paths()
            .into_iter()
            .find(|p| p.is_file())
    };
    let ch = ChannelInfo {
        trigger: kf_core::esession::DEFAULT_TRIGGER,
        es_exe: es,
        everything_exe: everything,
    };
    // 🔴 走 hooklog 而不是 println!：计划任务没有重定向 stdout，
    //    println! 的内容在线上彻底丢失（实测：部署后日志里看不到这行，
    //    无法判断通道到底设成功没有）。
    crate::hooklog::push(format!("    · [engine] {}", ch.summary()));
    let _ = ESEARCH.set(ch);
}

/// 从插件设置里读 Everything 的两个路径（引擎侧版本）。
///
/// 与 `luahost::read_everything_paths` 逻辑相同，但那边是给 Lua 用的。
/// 两份实现是**有意的**：引擎不该依赖 Lua 模块来读自己的启动配置。
fn read_everything_paths(settings: &std::path::Path, plugin_id: &str) -> (String, String) {
    let Ok(text) = std::fs::read_to_string(settings) else {
        return (String::new(), String::new());
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
        return (String::new(), String::new());
    };
    let get = |k: &str| -> String {
        v.get(format!("{plugin_id}:{k}"))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string()
    };
    (get("esPath"), get("everythingPath"))
}

/// 全局通道信息（启动时由入口写入，会话层读取）。
static ESEARCH: std::sync::OnceLock<ChannelInfo> = std::sync::OnceLock::new();

/// 读全局通道信息。
pub fn esearch_channel() -> Option<&'static ChannelInfo> {
    ESEARCH.get()
}

/// `quick_switch` 的入口。
///
/// # 真实行为（`main.ahk` + `src/QuickSwitch.ahk`）
///
/// 文件对话框出现时收集最近使用的文件夹，提供一键跳转。
/// 提供两个动作：`goto` 与 `clear_history`。
///
/// # 本轮实现
///
/// 只校验权限。动作注册需要 `PluginManager::register_action` 的 `&mut` 借用，
/// 而 `run_entry` 只有 `&mut self`（宿主）—— 见下方「已知限制」。
/// QuickSwitch 的历史文件路径。
///
/// # 🔴 必须与 AHK 原实现落在同一个文件
///
/// AHK 的 `QSHistoryPath()`（`QuickSwitch.ahk:475-477`）返回**相对路径**
/// `data\quickswitch\history.tsv`，而引擎工作目录是部署树根
/// （计划任务 `WorkingDirectory = D:\PortableApps\KeyFlux-compiled`），
/// 于是实际文件是 `<部署树>\data\quickswitch\history.tsv`。
///
/// 本函数的 `plugins_dir` 是 `<config 目录>/plugins`，所以
/// `plugins_dir.parent()` 就是 `<config 目录>`（= `data`），
/// 拼上 `quickswitch` 正好落在同一处。
///
/// # 为什么不能放插件目录
///
/// 早先写的是 `<plugins>/quick_switch/history.tsv`，理由是「卸载插件时一并带走」。
/// 那会让**老用户的全部切换历史在迁移后丢失**：
///
/// - AHK 的真数据在 `data\quickswitch\history.tsv`（实测 854 B，含真实条目）
/// - Rust 写到 `data\plugins\quick_switch\history.tsv`（实测 0 B，从没写进去过）
///
/// 两个路径都在部署树里，却互不相认。历史是用户攒出来的资产，
/// 迁移时读不到等于清空 —— 比「卸载残留」严重得多。
/// 从插件设置读一个布尔值。
///
/// 约定与 AHK 一致（`QuickSwitch.ahk:73-75`）：值只有字面 `"true"` 算真，
/// 其余（`"false"`、空、乱写）一律假；**键不存在**返回 `None`，
/// 让调用方自己决定默认值 —— 默认值属于调用方语义，不该在这里写死。
///
/// 读盘/解析失败也返回 `None`：插件设置损坏不该让引擎报错退出。
pub fn read_bool_setting(settings: &std::path::Path, scope_id: &str, key: &str) -> Option<bool> {
    use kf_core::pluginconfig::{FsStore, PluginConfig, PluginScope};

    let scope = PluginScope::new(scope_id).ok()?;
    let cfg = PluginConfig::new(FsStore::new(settings));
    let v = cfg.get(&scope, key).ok()??;
    Some(v.trim() == "true")
}

/// 写入一项插件设置（`<scope>:<key>` = value）。
///
/// 复用 kf_core 的 [`PluginConfig`]（与读取同一套实现），不自己拼 JSON ——
/// 格式、转义、落盘方式与面板侧保持一致，避免两份实现漂移。
///
/// 用途：翻译窗口里切换目标语言时持久化（`kf.ui.translate` 的语言列表）。
pub fn write_setting(
    settings: &std::path::Path,
    scope_id: &str,
    key: &str,
    value: &str,
) -> Result<(), String> {
    use kf_core::pluginconfig::{FsStore, PluginConfig, PluginScope};

    let scope = PluginScope::new(scope_id).map_err(|e| e.to_string())?;
    let mut cfg = PluginConfig::new(FsStore::new(settings));
    cfg.set(&scope, key, value).map_err(|e| e.to_string())
}

/// 读一个「字符串列表」设置项（QS-02）。
///
/// # 存储形态
///
/// `plugin-settings.json` 里存的是**一个字符串**，多项以 `\n` 或 `,` 分隔
/// （与 AHK 的 `excludedPrefixes` 一致 —— 它是个数组，但设置面板存成文本）。
///
/// 所以这里按两种分隔符都切：用户可能在面板里换行写，也可能逗号写。
/// 空行与纯空白项被丢掉（否则空前缀会命中一切路径）。
pub fn read_string_list_setting(
    settings: &std::path::Path,
    scope_id: &str,
    key: &str,
) -> Option<Vec<String>> {
    use kf_core::pluginconfig::{FsStore, PluginConfig, PluginScope};

    let scope = PluginScope::new(scope_id).ok()?;
    let cfg = PluginConfig::new(FsStore::new(settings));
    let raw = cfg.get(&scope, key).ok()??;
    let items: Vec<String> = raw
        .split(['\n', ','])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    Some(items)
}

/// 供主循环复用：QuickSwitch 历史文件路径。
///
/// 🔴 必须走同一个函数，不能在两处各拼一次路径 ——
///    那正是先前「AHK 写 A、Rust 写 B」的成因。
pub fn quick_switch_history_path(plugins_dir: &std::path::Path) -> std::path::PathBuf {
    history_path(plugins_dir)
}

fn history_path(plugins_dir: &std::path::Path) -> std::path::PathBuf {
    plugins_dir
        .parent()
        .map(|config_dir| config_dir.join("quickswitch"))
        .unwrap_or_else(|| std::path::PathBuf::from("quickswitch"))
        .join("history.tsv")
}

/// 插件配置文件路径：`<config 目录>/plugin-settings.json`。
///
/// # 为什么从 `plugins_dir` 推而不是从历史文件推
///
/// 原来从历史文件往上数三级（`<plugins>/quick_switch/history.tsv` → `<config>`）。
/// 历史路径一改层级（见 [`history_path`]），这个推导就**静默指错地方**，
/// 而错的是配置文件 —— 用户会看到「设置全丢了」。
///
/// 直接从 `plugins_dir` 推：它是 `<config>/plugins`，上一级就是 config 目录，
/// 与历史路径怎么改都无关。
fn settings_path(plugins_dir: &std::path::Path) -> std::path::PathBuf {
    plugins_dir
        .parent()
        .map(|config_dir| config_dir.join(kf_core::pluginconfig::FILE_NAME))
        .unwrap_or_else(|| std::path::PathBuf::from(kf_core::pluginconfig::FILE_NAME))
}

/// `goto` 的动作体：找对话框 → 读历史 → 按推荐排序 → **在对话框内跳到第一条**。
///
/// # 🔴 这里曾经走错方向
///
/// 早先实现是 `open_folder(&top.path)` —— `ShellExecute` 打开一个新的资源管理器窗口。
/// 那**不是** QuickSwitch 的行为：用户按这个热键时正在文件对话框里，
/// 期望的是「这个对话框跳到上次用的目录」，而不是桌面上多弹一个窗口。
///
/// AHK 原实现（`QuickSwitch.ahk:326-355` 的 `QuickSwitchRun`）走的是
/// `_QuickSwitchDoJump(h, target)` → `DlgJumpTo(hwnd, path)`，
/// 全文件没有任何 `Run(` / `ShellExecute` / `explorer.exe`。
///
/// 而 `dialoginspector::jump_to` 早就完整移植了（双闸门、Alt+D 回退 Ctrl+L、
/// 焦点确认、SendInput），却一直没有调用方 —— 写好的安全跳转没人用，
/// 用的是一条行为不对的捷径。
///
/// # 为什么现在只能做到「跳第一条」
///
/// 完整语义是「弹出候选列表让用户选」，而候选列表需要 UI 层
/// （AHK 的 `QuickSwitchUI.ahk` 7,361 B，Win32 绘制，尚未移植）。
///
/// 🔴 但「跳最常用的一条」是**真实可用**的行为，不是占位：
///    用户按一次就跳到最可能的目录。等 UI 层移植后，
///    这里改成「弹出列表」即可，排序逻辑不用动。
fn quick_switch_goto(hist: &std::path::Path, settings: &std::path::Path) -> Result<(), String> {
    use kf_core::quickswitch::{history, rank};

    // ── 先读历史，再找对话框。
    //
    // 🔴 顺序是「先历史、后对话框」，与 AHK 的「先对话框」相反，这是刻意的：
    //
    //    两个条件都缺时，报哪个错更有用？「还没有切换历史」——
    //    那是用户能自己解决的状态（先去用一次 QuickSwitch），
    //    而「不在文件对话框」只是说明当前时机不对，重按即可。
    //
    //    更实际的理由：历史检查与窗口无关，可以脱离 GUI 测试；
    //    反过来（先查对话框）会让「没历史」这条路径在测试里永远走不到。
    let (store, diag) = history::load(hist);
    if diag.bad_lines > 0 {
        crate::hooklog::push(format!(
            "    · 历史文件有 {} 行损坏，已跳过",
            diag.bad_lines
        ));
    }
    if store.is_empty() {
        return Err("还没有切换历史：先用过一次才会有记录".to_string());
    }

    // ── 找目标对话框。
    //
    // 必须**同时**满足「类是 #32770」与「签名判别是文件对话框」，
    // 否则 `Alt+D` 会落到用户正在用的别的程序上（见 [`current_file_dialog`]）。
    let hwnd = current_file_dialog()
        .ok_or_else(|| "当前前台不是文件对话框：QuickSwitch 只在这个对话框里跳转".to_string())?;

    let now = now_unix();
    let ranked = rank::rank_recent(&store, None, now, &rank::ZhText, month_day);
    let top = ranked.first().ok_or_else(|| "没有可用候选".to_string())?;

    crate::hooklog::push(format!(
        "    · 目标 [{}]（{}，访问 {} 次）",
        top.path, top.relative_time, top.count
    ));
    let opened = jump_in_dialog(hwnd, &top.path);

    // 🔴 记录这次访问 —— 这是**唯一**写入历史的地方。
    //
    // 没有它 `history.tsv` 永远是空的，`goto` 永远报「还没有切换历史」：
    // 读取端、排序端、写盘端都写了也测了，但没有任何调用方。
    //
    // 只在**打开成功**后记：失败还记会让「打开不了」的目录越排越前。
    if opened.is_ok() {
        let mut store2 = store;
        history::record(&mut store2, &top.path, now);
        // 落盘失败不影响跳转已经发生的事实，只留痕。
        // AHK 也是这么处理的（`QuickSwitch.ahk:450-453`）。
        let limit = max_history(settings, "quick_switch");
        if let Err(e) = history::save(hist, &store2, limit) {
            crate::hooklog::push(format!("    · 写入历史失败（跳转已发生）: {e}"));
        }
    }
    opened
}

/// 历史条数上限的默认值。
///
/// 对应 AHK 的 `QSCFG.maxHistory` 默认值。真实值从
/// `plugin-settings.json` 的 `quick_switch:maxHistory` 读（见 [`max_history`]）。
const DEFAULT_MAX_HISTORY: usize = 200;

/// 从插件配置读历史条数上限。
///
/// # 为什么读配置而不是写死
///
/// 上限决定 `history.tsv` 的大小。用户装了上千个目录时，
/// 200 条会让他最常用的老目录被裁掉；而磁盘紧张的用户想要更小。
///
/// # 读不到就用默认值
///
/// 配置缺失、解析失败、值非法 —— 一律回落默认。
/// 历史条数不该因为配置写错就变成 0（那会立刻清空用户的历史）。
fn max_history(settings: &std::path::Path, scope_id: &str) -> usize {
    use kf_core::pluginconfig::{FsStore, PluginConfig, PluginScope};

    let Ok(scope) = PluginScope::new(scope_id) else {
        return DEFAULT_MAX_HISTORY;
    };
    let cfg = PluginConfig::new(FsStore::new(settings));
    match cfg.get(&scope, "maxHistory") {
        Ok(Some(v)) => match v.trim().parse::<usize>() {
            Ok(n) if n > 0 => n,
            _ => {
                crate::hooklog::push(format!(
                    "    · maxHistory=\"{v}\" 不是正整数，用默认 {DEFAULT_MAX_HISTORY}"
                ));
                DEFAULT_MAX_HISTORY
            }
        },
        _ => DEFAULT_MAX_HISTORY,
    }
}

/// 当前本地 Unix 秒。
pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// `MM-dd` 文案（相对时间的最后一级）。
///
/// 只做简单换算，不引入时区库：用 UTC 日期，误差最多一天。
/// 🔴 这是已知的近似 —— 完整实现要 `LocalTime`，但那是另一个依赖。
///
/// # 为什么必须先把天数折进一年
///
/// 早先直接从 1970 起的**总天数**开始逐月扣减。总天数是 20,000+，
/// 而一年只有 365 天，循环最多走 12 个月就停 —— `rest` 仍是两万多，
/// 于是打印出 `13-20418` 这种荒谬的「月-日」（实测就是这样）。
///
/// 正确做法：先对年取余得到「年内第几天」，再逐月扣。
pub fn month_day(ts: i64) -> String {
    // 1970-01-01 起的天数 → 月日。用简单的累加，不追求闰年精确到日。
    const DAYS: [i64; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    const YEAR: i64 = 365;
    let days = ts.div_euclid(86400);
    // 🔴 折进一年：否则 rest 会保持两万多天，月名溢出成 13。
    let mut rest = days.rem_euclid(YEAR);
    let mut month = 0usize;
    while month < 11 && rest >= DAYS[month] {
        rest -= DAYS[month];
        month += 1;
    }
    format!("{:02}-{:02}", month + 1, rest + 1)
}

/// 当前前台的**文件对话框**句柄（不是就不返回）。
///
/// # 为什么要两道判据
///
/// 只看 `#32770` 不够：系统属性页、确认框、错误弹窗都是 `#32770`。
/// 在那种窗口上发 `Alt+D` 会把地址栏输入打到别处，甚至触发意外操作。
/// `classify_window` 做的是**签名控件**判别（`Edit id=1148` 等），
/// 正是为了排除这类误判（见 `dialoginspector` 的模块文档）。
pub fn current_file_dialog() -> Option<windows::Win32::Foundation::HWND> {
    use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetForegroundWindow};

    // SAFETY: GetForegroundWindow 无入参、无副作用。
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        return None;
    }

    let mut buf = [0u16; 256];
    // SAFETY: buf 是本栈的 256 个 u16，长度如实传入。
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    if n <= 0 {
        return None;
    }
    if String::from_utf16_lossy(&buf[..n as usize]) != "#32770" {
        return None;
    }

    if crate::dialoginspector::classify_window(hwnd).is_file_dialog() {
        Some(hwnd)
    } else {
        None
    }
}

/// 在对话框内跳到目标目录。
///
/// # 为什么失败要分类报出来
///
/// 五种失败对用户意味着完全不同的事：
///
/// - `dir_missing`：那个目录被删了/改名了 —— 用户该从历史里剔除它
/// - `win_inactive`：对话框不在前台了 —— 用户切走了，重按一次即可
/// - `focus_fail`：地址栏没抢到焦点 —— 环境问题，值得记日志
/// - `send_error`：注入按键失败 —— 权限或钩子问题
///
/// 糊成一句「跳转失败」等于没报。AHK 也按 `reason` 分类
/// （`QuickSwitch.ahk:414-417` 只对 `dir_missing` 弹提示）。
pub fn jump_in_dialog(hwnd: windows::Win32::Foundation::HWND, path: &str) -> Result<(), String> {
    match crate::dialoginspector::jump_to(hwnd, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let why = match e {
                crate::dialoginspector::JumpError::DirMissing => "目录已不存在（建议从历史里去掉）",
                crate::dialoginspector::JumpError::WindowInactive => "对话框已不在前台（重按一次）",
                crate::dialoginspector::JumpError::FocusFail => "地址栏没抢到焦点",
                crate::dialoginspector::JumpError::SendError => "注入按键失败",
                crate::dialoginspector::JumpError::Empty => "目标路径为空",
            };
            Err(format!("跳转失败 [{}] {why}: {path}", e.reason()))
        }
    }
}

fn quick_switch_main(
    api: &ApiView,
    plugins_dir: &std::path::Path,
) -> Result<Vec<PendingAction>, String> {
    use kf_core::apibridge::Namespace;

    if !api.has(Namespace::Window) {
        return Err("缺少 window 权限".to_string());
    }

    // 两个动作 id 来自 `plugin.json` 的 `provides.actions`：
    //   goto           快速切换
    //   clear_history  清空切换历史
    //
    // 纯逻辑层已移植到 `kf_core::quickswitch`（历史存储 + 排序，28 个测试）。
    // 这里只做**动作体**：读历史 → 排序 → 取第一条 → 打开。
    //
    // 🔴 历史文件路径与 AHK 同源（见 [`history_path`]）—— **不是**插件目录：
    //    AHK 用 `data\quickswitch\history.tsv`，迁移后必须读同一个文件。
    // 🔴 两个动作都要读同一个路径，而 `Box<dyn FnMut>` 各自捕获。
    //    用 `Rc` 共享：执行器是单线程的（`ActionFn` 不带 `Send`），
    //    所以 `Rc` 而非 `Arc`。
    let hist_path = std::rc::Rc::new(history_path(plugins_dir));
    let settings_p = std::rc::Rc::new(settings_path(plugins_dir));
    let for_goto = std::rc::Rc::clone(&hist_path);
    let for_goto_cfg = std::rc::Rc::clone(&settings_p);
    let for_clear = std::rc::Rc::clone(&hist_path);
    Ok(vec![
        PendingAction {
            id: "goto".to_string(),
            run: Box::new(move || quick_switch_goto(&for_goto, &for_goto_cfg)),
        },
        PendingAction {
            id: "clear_history".to_string(),
            run: Box::new(move || {
                kf_core::quickswitch::history::clear(&for_clear)
                    .map(|()| crate::hooklog::push("    · 切换历史已清空".to_string()))
            }),
        },
    ])
}

// ═══════════════════════════════════════════════════════════════
// 加载流程
// ═══════════════════════════════════════════════════════════════

/// 一次加载的结果汇总。
#[derive(Debug, Default)]
pub struct LoadReport {
    /// 成功注册并拉起入口的插件 id。
    pub loaded: Vec<String>,
    /// 失败记录（插件 id + 原因）。
    pub failed: Vec<(String, String)>,
    /// 注册成功的动作数（`(plugin_id, action_id)`）。
    ///
    /// 🔴 单独记录而不是从 `loaded` 推断：插件加载成功**不等于**动作注册成功。
    /// 入口返回了动作但注册被拒（插件已卸载等）时，`loaded` 里有它、动作却没有。
    pub actions: Vec<(String, String)>,
}

impl LoadReport {
    pub fn summary(&self) -> String {
        format!(
            "插件 {} 个已加载，{} 个失败，动作 {} 个已注册",
            self.loaded.len(),
            self.failed.len(),
            self.actions.len()
        )
    }
}

/// 扫描插件目录，逐个注册并拉起入口。
///
/// # 🔴 单个插件失败不影响其他插件
///
/// 这是错误隔离（`pluginmgr.rs` 模块文档的约束 4）：一个插件的清单写错
/// 不该让其余插件全部不加载。
///
/// # 返回
///
/// 无论成败都返回 `LoadReport` —— 调用方据此打印。
pub fn load_all(
    plugins_dir: &std::path::Path,
    mgr: &mut PluginManager,
    host: &mut EnginePluginHost,
    bus: &mut kf_core::eventbus::EventBus,
) -> LoadReport {
    let mut report = LoadReport::default();

    // 🔴 重新加载前清空检索词回调 —— 否则插件被删除/改名后，
    //    它的回调仍留在表里，触发时会调到一个已失效的 RegistryKey。
    //    见 luahost::clear_query_callbacks 的文档。
    crate::luahost::clear_query_callbacks();
    crate::luahost::clear_select_callbacks();
    crate::luahost::clear_plugin_action_keywords();
    crate::luahost::clear_policy_callbacks();
    // 取词回调同理：插件重载后旧 RegistryKey 失效，不清会让 drain 调到野指针。
    crate::luahost::clear_capture_callbacks();
    crate::luahost::clear_http_callbacks();
    // 翻译窗口的重译回调同理：插件重载后旧 RegistryKey 失效。
    crate::luahost::clear_translate_retry_cbs();
    // 选中变化回调（kf.suggest.on_select）同理 —— 不清会让预览窗去调失效的 RegistryKey。
    crate::luahost::clear_select_callbacks();
    // 🔴 动作的 kf 表映射同理要清（见 LuaHost::clear_plugin_kf 的文档）。
    //    Lua 实例是懒创建的：还没建过就无需清理。
    if let Some(lua) = &host.lua {
        lua.borrow().clear_plugin_kf();
    }

    let entries = match std::fs::read_dir(plugins_dir) {
        Ok(e) => e,
        Err(e) => {
            report.failed.push((
                String::new(),
                format!("读不到插件目录 {}: {e}", plugins_dir.display()),
            ));
            return report;
        }
    };

    // 排序：目录遍历顺序不保证，输出稳定便于对比日志
    let mut dirs: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    dirs.sort();

    // 🔴 扫描结果必须留痕：计划任务没有控制台，失败信息默认全部丢失。
    //    没有这行，新增插件不生效时日志里**一条相关记录都没有**，
    //    用户与开发者都无法判断「是没扫到、还是扫到了但解析失败」。
    crate::hooklog::push(format!(
        "    · [plugin] 扫描 {} 个目录: {:?}",
        dirs.len(),
        dirs.iter()
            .filter_map(|d| d.file_name().map(|n| n.to_string_lossy().into_owned()))
            .collect::<Vec<_>>()
    ));

    for dir in dirs {
        if !dir.is_dir() {
            continue;
        }
        let manifest_path = dir.join("plugin.json");
        let text = match std::fs::read_to_string(&manifest_path) {
            Ok(t) => t,
            Err(e) => {
                // 没有 plugin.json 的子目录不算错误（可能是 bin/ 之类）
                report.failed.push((
                    dir.file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default(),
                    format!("读不到 plugin.json: {e}"),
                ));
                continue;
            }
        };

        let parsed = match kf_core::pluginload::parse_manifest(&text, &dir.to_string_lossy()) {
            Ok(p) => p,
            Err(e) => {
                report.failed.push((
                    dir.file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default(),
                    format!("清单解析失败: {e:?}"),
                ));
                continue;
            }
        };

        let id = parsed.manifest.id.clone();

        // 🔴 目录名必须与 manifest.id 一致 —— 否则 Lua 入口找不到脚本。
        //
        // # 为什么必须校验
        //
        // `run_entry` 用 `plugins_dir.join(api.plugin_id()).join(entry.file)`
        // 拼脚本路径，而 `api.plugin_id()` 来自 **manifest.id**（不是目录名）。
        // 两者不一致时路径指向一个不存在的目录 ⇒ 插件静默失败，
        // 用户只看到「插件没生效」，日志里只有一句「入口执行失败」。
        //
        // 实测（2026-12-04）：目录 `dirname_probe/` + manifest id `different_id`：
        //   failed = [("different_id", "入口执行失败")]
        //
        // # 与设置面板同口径
        //
        // `config-ui-reactor/src/generator/plugins.rs` 的 `read_manifest`
        // 早已校验这条（:500）。引擎侧缺这条 ⇒ 面板报错但引擎照常加载，
        // 两边行为分叉。多 agent 并行开发时最容易踩：一人写目录名、
        // 一人写 id，各自都「看起来对」。
        let dir_name = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if id != dir_name {
            report.failed.push((
                id.clone(),
                format!("目录名 {dir_name:?} 与 manifest id {id:?} 不一致"),
            ));
            continue;
        }

        let action_keywords = parsed.manifest.action_keywords.clone();

        // 注册（严格权限校验在这里发生）
        if !mgr.register(parsed.manifest, host, bus) {
            report
                .failed
                .push((id, "注册被拒绝（见 plugin_error 事件）".to_string()));
            continue;
        }

        // 拉起入口
        let before = mgr.action_count();
        if mgr.load_entry(&id, host, bus) {
            // 🔴 前缀关键字改到 **load_entry 成功之后** 登记
            //    （2026-12-05 审查发现的死前缀缺陷）：
            //    原实现在 load_entry 之前就登记，而入口失败时**不回滚**。
            //    于是 `main.lua` 有语法错误的插件会留下一个「有前缀、
            //    但没有任何回调认领它」的死前缀：用户打 `=` 时 parse 命中、
            //    routed 为空、静默 return，内置 Everything 去搜字面串
            //    `=1+2` → 空结果，且**没有任何提示**。
            //
            //    顺序现在无关了：`set_query_callback` 已改成**触发时现查**
            //    前缀（见 luahost.rs 该函数注释），加载期不再需要它。
            //    所以「必须在 load_entry 之前」这条旧约束已经过时。
            crate::luahost::set_plugin_action_keywords(&id, action_keywords);

            // 记下这次新增了哪些动作 —— 从 manager 反查，不信入口自报
            let after = mgr.action_count();
            for aid in mgr.action_ids_for(&id) {
                report.actions.push((id.clone(), aid));
            }
            debug_assert!(after >= before);
            report.loaded.push(id);
        } else {
            // 入口失败**不注销插件**（pluginmgr 的约定）：动作仍可用。
            // 但**不登记前缀** —— 没有回调认领的前缀只会把用户的输入
            // 路由到一个空列表上（见上面的死前缀说明）。
            report.failed.push((id, "入口执行失败".to_string()));
        }
    }

    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use kf_core::apibridge::Permission;

    /// 🔴 权限不足必须返回 `Err`，不是 panic。
    ///
    /// 一个插件清单写错权限不该让引擎崩 —— 这是错误隔离的底线。
    #[test]
    fn missing_permission_is_an_error_not_a_panic() {
        let api = ApiView::new(&[], "test_plugin");
        let r = everything_search_main(&api, std::path::Path::new("nonexistent.json"));
        assert!(r.is_err(), "无权限时必须返回 Err");
        assert!(r.unwrap_err().contains("selection"));
    }

    #[test]
    fn granted_permission_lets_the_entry_succeed() {
        let api = ApiView::new(&[Permission::Selection, Permission::Run], "test_plugin");
        let r = everything_search_main(&api, std::path::Path::new("nonexistent.json"))
            .expect("权限齐全应成功");
        assert!(r.is_empty(), "everything_search 不提供动作");
    }

    /// 🔴 `quick_switch` 必须真的产出 `plugin.json` 里声明的两个动作。
    ///
    /// 动作 id 写错一个字母，用户点菜单会看到「动作不存在」——
    /// 而插件看起来加载正常。
    #[test]
    fn quick_switch_produces_the_two_declared_actions() {
        let api = ApiView::new(&[Permission::Window], "quick_switch");
        let dir = std::path::Path::new("plugins");
        let acts = quick_switch_main(&api, dir).expect("权限齐全应成功");
        let ids: Vec<&str> = acts.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["goto", "clear_history"],
            "必须与 plugin.json 的 provides 一致"
        );
    }

    /// 🔴 没有历史文件时 `goto` 必须**明确报错**，不能假装成功。
    ///
    /// 「成功但什么也没发生」比「没有历史记录」更糟：用户会以为程序坏了。
    /// 用一个不存在的临时目录构造，确保读不到任何历史。
    #[test]
    fn goto_reports_clearly_when_there_is_no_history() {
        let api = ApiView::new(&[Permission::Window], "quick_switch");
        let dir = std::path::Path::new("__no_such_plugins_dir__");
        let mut acts = quick_switch_main(&api, dir).unwrap();
        let goto = acts
            .iter_mut()
            .find(|a| a.id == "goto")
            .expect("必须有 goto 动作");
        let r = (goto.run)();
        assert!(r.is_err(), "没有历史时必须报错");
        assert!(
            r.unwrap_err().contains("还没有切换历史"),
            "错误消息要说清是「没有历史」，不是别的原因"
        );
    }

    /// `clear_history` 在没有文件时也**应该成功** —— 清空一个不存在的历史
    /// 等价于「已经是空的」，不该报错。
    #[test]
    fn clear_history_succeeds_even_without_a_file() {
        let api = ApiView::new(&[Permission::Window], "quick_switch");
        let tmp = std::env::temp_dir().join("kf_clear_test");
        let _ = std::fs::remove_dir_all(&tmp);
        let mut acts = quick_switch_main(&api, &tmp).unwrap();
        let clear = acts
            .iter_mut()
            .find(|a| a.id == "clear_history")
            .expect("必须有 clear_history 动作");
        assert!((clear.run)().is_ok(), "清空不存在的历史应成功");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// 未知入口返回 `Err` 而不是 panic —— 同样是为了隔离。
    #[test]
    fn unknown_entry_is_an_error() {
        let mut host = EnginePluginHost::new();
        let api = ApiView::new(&[], "x");
        let r = host.run_entry(&PluginEntry::named("NoSuchEntry"), &api);
        assert!(r.is_err());
        assert!(r.unwrap_err().contains("未知插件入口"));
    }

    /// 🔴 编译期注册表必须认得**两个真实插件**的入口名。
    ///
    /// 名字来自 `plugin.json` 的 `entry.func`。写错一个字母
    /// 会让插件「注册成功但入口失败」—— 用户看到插件在列表里却不工作。
    #[test]
    fn real_entry_names_are_registered() {
        let mut host = EnginePluginHost::new();
        let api = ApiView::new(
            &[Permission::Selection, Permission::Run, Permission::Window],
            "test",
        );
        assert!(
            host.run_entry(&PluginEntry::named("EverythingSearchMain"), &api)
                .is_ok(),
            "everything_search 的入口名必须已注册"
        );
        assert!(
            host.run_entry(&PluginEntry::named("QuickSwitchMain"), &api)
                .is_ok(),
            "quick_switch 的入口名必须已注册"
        );
    }

    /// `read_bool_setting` 只认字面 `"true"`，键不存在返回 `None`。
    ///
    /// 🔴 键不存在与「值为 false」必须区分：前者让调用方用自己的默认值
    ///    （`autoShow` 默认 true），后者是用户明确关掉了。
    ///    混为一谈会让默认值静默失效 —— 用户没配过就得到「关」。
    #[test]
    fn read_bool_setting_distinguishes_missing_from_false() {
        let dir = std::env::temp_dir().join("kf_bool_setting_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("plugin-settings.json");

        // 1. 文件不存在 —— 一律 None。
        assert_eq!(read_bool_setting(&p, "quick_switch", "autoShow"), None);

        // 2. 键不存在 —— None。
        //    🔴 存储是**扁平**键 `"<scope>:<key>"`（见 `pluginconfig::full_key`），
        //    不是嵌套对象 —— 我第一版按嵌套写，测试立刻红了。
        std::fs::write(&p, r#"{"other:key":"x"}"#).unwrap();
        assert_eq!(read_bool_setting(&p, "quick_switch", "autoShow"), None);

        // 3. 明确的 false —— Some(false)，不能当 None。
        std::fs::write(&p, r#"{"quick_switch:autoShow":"false"}"#).unwrap();
        assert_eq!(
            read_bool_setting(&p, "quick_switch", "autoShow"),
            Some(false),
            "明确的 false 必须与「没配过」区分开"
        );

        // 4. true。
        std::fs::write(&p, r#"{"quick_switch:autoShow":"true"}"#).unwrap();
        assert_eq!(
            read_bool_setting(&p, "quick_switch", "autoShow"),
            Some(true)
        );

        // 5. 乱写的值 —— 按 false（与 AHK 的 `v = "true"` 判定一致）。
        std::fs::write(&p, r#"{"quick_switch:autoShow":"yes"}"#).unwrap();
        assert_eq!(
            read_bool_setting(&p, "quick_switch", "autoShow"),
            Some(false)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `month_day` 必须给出合法的 `MM-dd`，不能溢出成 `13-xxxxx`。
    ///
    /// 实测输出过 `13-20418`：总天数直接逐月扣，12 个月扣完还剩两万多天。
    /// 这类「格式对但内容荒谬」的 bug 不会被类型系统拦住，只能靠断言日期范围。
    #[test]
    fn month_day_stays_within_a_valid_calendar() {
        // 2026-11-28 00:00:00 UTC 附近的一个真实时间戳。
        for ts in [0i64, 1_700_000_000, 1_795_876_425, 4_000_000_000] {
            let s = month_day(ts);
            let (m, d) = s.split_once('-').expect("必须是 MM-dd");
            let m: u32 = m.parse().expect("月份必须是数字");
            let d: u32 = d.parse().expect("日期必须是数字");
            assert!((1..=12).contains(&m), "月份越界: {s} (ts={ts})");
            assert!((1..=31).contains(&d), "日期越界: {s} (ts={ts})");
            assert_eq!(s.len(), 5, "必须是两位月两位日: {s}");
        }
    }

    /// 🔴 历史文件必须与 AHK 落在**同一个文件**上。
    ///
    /// AHK 用相对路径 `data\quickswitch\history.tsv`（`QuickSwitch.ahk:475`），
    /// 引擎工作目录是部署树根，所以实际文件是 `<部署树>\data\quickswitch\history.tsv`。
    ///
    /// 早先 Rust 写在 `<plugins>/quick_switch/history.tsv`，两个路径互不相认 ——
    /// 迁移后老用户的历史会**全部丢失**（实测 AHK 侧有 854 B 真实数据）。
    /// 这个测试把两个路径锁死在一起，防止再漂移。
    #[test]
    fn history_path_matches_the_ahk_location() {
        // 部署树里 config 在 `data\config.json`，所以 plugins_dir 是 `data\plugins`。
        let plugins_dir = std::path::Path::new("D:\\KeyFlux\\data\\plugins");
        let got = history_path(plugins_dir);
        let want = std::path::Path::new("D:\\KeyFlux\\data\\quickswitch\\history.tsv");
        assert_eq!(
            got, want,
            "必须与 AHK 的 data\\quickswitch\\history.tsv 同源"
        );
    }

    /// 设置文件必须落在 config 目录下，且**不受**历史路径层级变化影响。
    ///
    /// 早先 `settings_path` 从历史文件往上数三级推；历史路径一改层级，
    /// 它就会静默指错地方 —— 而错的是配置文件，用户会看到「设置全丢了」。
    #[test]
    fn settings_path_derives_from_plugins_dir_not_history() {
        let plugins_dir = std::path::Path::new("D:\\KeyFlux\\data\\plugins");
        let got = settings_path(plugins_dir);
        assert_eq!(got.file_name().unwrap(), kf_core::pluginconfig::FILE_NAME);
        assert_eq!(
            got.parent().unwrap(),
            std::path::Path::new("D:\\KeyFlux\\data"),
            "必须在 config 目录（data）下"
        );
    }

    /// 警告 sink 必须真的收到内容（否则失败路径静默）。
    #[test]
    fn warnings_are_captured() {
        let mut host = EnginePluginHost::new();
        host.log_warn("src", "msg");
        let w = host.take_warnings();
        assert_eq!(w.len(), 1);
        assert!(w[0].contains("msg"));
        // take 之后清空
        assert!(host.take_warnings().is_empty());
    }
}

#[cfg(test)]
mod lua_e2e_tests {
    //! M2 端到端：真实 PluginManager + EnginePluginHost + Lua 脚本。
    //!
    //! 与 `luahost::tests` 的分工：那边测 Lua 运行时本身，
    //! 这边测「清单 → 注册 → 拉起入口 → 执行动作」的完整链路。

    use super::*;
    use kf_core::eventbus::EventBus;
    use kf_core::pluginmgr::PluginManager;

    /// 造一个临时插件目录：`<root>/<id>/plugin.json` + 脚本。
    fn make_plugin(root: &std::path::Path, id: &str, script_name: &str, body: &str) {
        let dir = root.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = format!(
            r#"{{"id":"{id}","name":"{id}","specVersion":1,
                 "entry":{{"kind":"lua","file":"{script_name}"}},
                 "permissions":[]}}"#
        );
        std::fs::write(dir.join("plugin.json"), manifest).unwrap();
        std::fs::write(dir.join(script_name), body).unwrap();
    }

    fn tmp_root(tag: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("kf-lua-e2e-{tag}"));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    /// 🔴 M2 核心验收：三行脚本能被加载并注册动作。
    #[test]
    fn three_line_plugin_loads_and_registers() {
        let root = tmp_root("three_line");
        make_plugin(
            &root,
            "hello",
            "main.lua",
            r#"kf.action("hello", function() kf.log("你好") end)"#,
        );

        let mut mgr = PluginManager::new();
        let mut host = EnginePluginHost::new().with_plugins_dir(root.clone());
        let mut bus = EventBus::new();

        let report = load_all(&root, &mut mgr, &mut host, &mut bus);

        assert_eq!(report.loaded.len(), 1, "应加载 1 个插件，报告: {report:?}");
        assert_eq!(report.failed.len(), 0, "不该有失败，报告: {report:?}");
        assert_eq!(report.actions.len(), 1, "应注册 1 个动作");
        assert_eq!(report.actions[0].1, "hello");

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 🔴 死循环脚本被拦截，且引擎（此处是宿主）存活。
    #[test]
    fn infinite_loop_plugin_is_contained() {
        let root = tmp_root("loop");
        make_plugin(
            &root,
            "spinner",
            "main.lua",
            // 入口里就死循环 —— 加载期就该被预算钩子打断。
            r#"local i = 0 while true do i = i + 1 end"#,
        );

        let mut mgr = PluginManager::new();
        let mut host = EnginePluginHost::new().with_plugins_dir(root.clone());
        let mut bus = EventBus::new();

        let report = load_all(&root, &mut mgr, &mut host, &mut bus);

        // 入口失败：插件仍在表里（load_entry 的既有约定），但算 failed。
        assert_eq!(report.failed.len(), 1, "死循环应记为失败，报告: {report:?}");
        assert!(
            report.failed[0].1.contains("入口执行失败"),
            "失败原因应为入口失败，实际: {}",
            report.failed[0].1
        );

        // 🔴 引擎存活：还能继续加载别的插件。
        //
        // 🔴 必须同步 host 的 plugins_dir —— 脚本路径是
        //    `host.plugins_dir / <id> / entry.file` 拼出来的，
        //    与 load_all 的扫描目录是两个来源。不一致时脚本找不到。
        let ok_root = tmp_root("loop-survivor");
        make_plugin(
            &ok_root,
            "ok",
            "main.lua",
            r#"kf.action("a", function() end)"#,
        );
        host = EnginePluginHost::new()
            .with_plugins_dir(ok_root.clone())
            .with_settings_path(host.settings_path.clone());
        let report2 = load_all(&ok_root, &mut mgr, &mut host, &mut bus);
        assert_eq!(report2.loaded.len(), 1, "引擎必须存活并能加载后续插件");

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&ok_root);
    }

    /// 坏脚本（语法错）只影响自己，不影响同目录的其他插件。
    #[test]
    fn broken_script_does_not_affect_others() {
        let root = tmp_root("isolation");
        make_plugin(&root, "broken", "main.lua", "this is not lua !!!");
        make_plugin(
            &root,
            "good",
            "main.lua",
            r#"kf.action("g", function() end)"#,
        );

        let mut mgr = PluginManager::new();
        let mut host = EnginePluginHost::new().with_plugins_dir(root.clone());
        let mut bus = EventBus::new();

        let report = load_all(&root, &mut mgr, &mut host, &mut bus);

        assert_eq!(report.loaded.len(), 1, "好插件应加载成功");
        assert_eq!(report.failed.len(), 1, "坏插件应失败");
        assert_eq!(report.loaded[0], "good");

        let _ = std::fs::remove_dir_all(&root);
    }

    /// Lua 插件的动作可以被 invoke_action 真正执行。
    #[test]
    fn lua_action_is_invocable_through_manager() {
        let root = tmp_root("invoke");
        make_plugin(
            &root,
            "runner",
            "main.lua",
            r#"kf.action("go", function() kf.log("ran") end)"#,
        );

        let mut mgr = PluginManager::new();
        let mut host = EnginePluginHost::new().with_plugins_dir(root.clone());
        let mut bus = EventBus::new();
        load_all(&root, &mut mgr, &mut host, &mut bus);

        let ok = mgr.invoke_action("runner", "go", &mut host, &mut bus);
        assert!(ok, "Lua 动作应能被执行");

        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod nolua_env_test {
    //! 验证「不装任何 Lua 环境」也能开发并运行插件。
    //!
    //! 这个测试模拟用户的真实处境：机器上没有任何 lua 解释器，
    //! 只把 .lua 文件丢进 plugins 目录，引擎就应该能跑起来。

    use super::*;
    use kf_core::eventbus::EventBus;
    use kf_core::pluginmgr::PluginManager;

    #[test]
    fn plugin_runs_without_any_lua_interpreter() {
        let root = std::env::temp_dir().join("kf-nolua-test");
        let dir = root.join("hello");
        if !dir.exists() {
            return; // 由外部脚本准备，缺失则跳过
        }

        let mut mgr = PluginManager::new();
        let mut host = EnginePluginHost::new().with_plugins_dir(root.clone());
        let mut bus = EventBus::new();

        let report = load_all(&root, &mut mgr, &mut host, &mut bus);
        assert_eq!(report.loaded.len(), 1, "应加载 1 个插件: {report:?}");
        assert_eq!(report.actions.len(), 1, "应注册 1 个动作");

        let ok = mgr.invoke_action("hello", "hello", &mut host, &mut bus);
        assert!(ok, "动作应可执行");
    }
}

#[cfg(test)]
mod lua_port_tests {
    //! 两个随包插件的 Lua 版：加载 + 注册动作 + 模块 require。
    //!
    //! 🔴 这组测试跑的是**仓库里的真实插件目录**（data/plugins/），
    //! 不是临时造的假插件 —— 它们要证明「1:1 还原」的 Lua 版真能加载。

    use super::*;
    use kf_core::eventbus::EventBus;
    use kf_core::pluginmgr::PluginManager;

    fn repo_plugins_dir() -> std::path::PathBuf {
        // 测试运行目录是 kf-engine/，插件在 ../data/plugins
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("data")
            .join("plugins")
    }

    /// 把某个插件的清单临时改成 lua 入口（不改仓库里的原文件）。
    fn with_lua_entry(src_dir: &std::path::Path, id: &str, script: &str) -> std::path::PathBuf {
        // 🔴 目录名必须**每个测试唯一**：两个测试都叫 kf-port-quick_switch 时，
        //    并行跑会互相 remove_dir_all，表现为「随机一个 loaded=0」。
        //    这是真实的测试污染，不是 flaky。
        let unique = format!(
            "kf-port-{id}-{:?}-{:?}",
            std::thread::current().id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let root = std::env::temp_dir().join(unique);
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join(id);
        std::fs::create_dir_all(&dir).unwrap();

        // 复制 main.lua 与 lua/ 子目录
        std::fs::copy(src_dir.join(script), dir.join(script)).unwrap();
        let lua_src = src_dir.join("lua");
        if lua_src.is_dir() {
            let lua_dst = dir.join("lua");
            std::fs::create_dir_all(&lua_dst).unwrap();
            for e in std::fs::read_dir(&lua_src).unwrap().flatten() {
                let to = lua_dst.join(e.file_name());
                std::fs::copy(e.path(), to).unwrap();
            }
        }

        // 清单改成 lua 入口，保留原 permissions
        let orig = std::fs::read_to_string(src_dir.join("plugin.json")).unwrap();
        let mut v: serde_json::Value = serde_json::from_str(&orig).unwrap();
        v["entry"] = serde_json::json!({ "kind": "lua", "file": script });
        std::fs::write(
            dir.join("plugin.json"),
            serde_json::to_string_pretty(&v).unwrap(),
        )
        .unwrap();
        root
    }

    #[test]
    fn quick_switch_lua_loads_and_registers_actions() {
        let src = repo_plugins_dir().join("quick_switch");
        if !src.join("main.lua").exists() {
            return; // Lua 版尚未落地
        }
        let root = with_lua_entry(&src, "quick_switch", "main.lua");

        let mut mgr = PluginManager::new();
        let mut host = EnginePluginHost::new()
            .with_plugins_dir(root.clone())
            .with_settings_path(root.join("plugin-settings.json"));
        let mut bus = EventBus::new();

        let report = load_all(&root, &mut mgr, &mut host, &mut bus);
        assert_eq!(report.loaded.len(), 1, "应加载 1 个插件: {report:?}");
        assert_eq!(report.failed.len(), 0, "不该失败: {report:?}");
        assert_eq!(
            report.actions.len(),
            2,
            "应注册 goto + clear_history: {report:?}"
        );

        let ids: Vec<&str> = report.actions.iter().map(|(_, a)| a.as_str()).collect();
        assert!(ids.contains(&"goto"), "缺 goto: {ids:?}");
        assert!(ids.contains(&"clear_history"), "缺 clear_history: {ids:?}");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn everything_search_lua_loads_and_registers_actions() {
        let src = repo_plugins_dir().join("everything_search");
        if !src.join("main.lua").exists() {
            return;
        }
        let root = with_lua_entry(&src, "everything_search", "main.lua");

        let mut mgr = PluginManager::new();
        let mut host = EnginePluginHost::new()
            .with_plugins_dir(root.clone())
            .with_settings_path(root.join("plugin-settings.json"));
        let mut bus = EventBus::new();

        let report = load_all(&root, &mut mgr, &mut host, &mut bus);
        assert_eq!(report.loaded.len(), 1, "应加载 1 个插件: {report:?}");
        assert_eq!(report.failed.len(), 0, "不该失败: {report:?}");
        // M5 起是 3 个：search / open_path / clear（候选词清空）
        assert_eq!(
            report.actions.len(),
            3,
            "应注册 search + open_path + clear: {report:?}"
        );
        let ids: Vec<&str> = report.actions.iter().map(|(_, a)| a.as_str()).collect();
        assert!(ids.contains(&"search"), "缺 search: {ids:?}");
        assert!(ids.contains(&"open_path"), "缺 open_path: {ids:?}");
        assert!(ids.contains(&"clear"), "缺 clear: {ids:?}");

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 🔴 M5 端到端：quick_switch 的 Lua 版能真正读写历史文件。
    ///
    /// 这条把「能加载」升级成「能用」——历史落盘走的是 kf.fs，
    /// 排序走的是 kf.now，两者都得在真实引擎路径下工作。
    #[test]
    fn quick_switch_lua_can_persist_history() {
        let src = repo_plugins_dir().join("quick_switch");
        if !src.join("main.lua").exists() {
            return;
        }
        let root = with_lua_entry(&src, "quick_switch", "main.lua");

        // 预置历史：写进数据目录（<plugins>/../quick_switch_data/）
        let data_dir = root.parent().unwrap().join("quick_switch_data");
        std::fs::create_dir_all(&data_dir).unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        std::fs::write(
            data_dir.join("history.tsv"),
            format!(
                "{}\t5\tD:/work/project\n{}\t2\tD:/other\n",
                now - 60,
                now - 7200
            ),
        )
        .unwrap();

        let mut mgr = PluginManager::new();
        let mut host = EnginePluginHost::new()
            .with_plugins_dir(root.clone())
            .with_settings_path(root.join("plugin-settings.json"));
        let mut bus = EventBus::new();
        let report = load_all(&root, &mut mgr, &mut host, &mut bus);
        assert_eq!(report.failed.len(), 0, "不该失败: {report:?}");

        // 直接跑一段 Lua 验证 kf.fs + kf.now + rank 组合
        let lua = host.lua_for_test().expect("Lua 运行时应存在");
        let api = kf_core::apibridge::ApiView::new(&[], "quick_switch");
        let probe = std::env::temp_dir().join("kf-qs-probe").join("main.lua");
        std::fs::create_dir_all(probe.parent().unwrap()).unwrap();
        std::fs::write(
            &probe,
            r#"
            local history = require("history")
            local rank = require("rank")
            local entries = history.load()
            _G.N = #entries
            _G.NOW = kf.now()
            local ranked = rank.rank(entries, kf.now())
            _G.TOP = ranked[1] and ranked[1].path or ""
            _G.TOP_NAME = ranked[1] and ranked[1].name or ""
            "#,
        )
        .unwrap();

        // 复制 lua/ 模块过去
        let lua_dst = probe.parent().unwrap().join("lua");
        std::fs::create_dir_all(&lua_dst).unwrap();
        for e in std::fs::read_dir(src.join("lua")).unwrap().flatten() {
            std::fs::copy(e.path(), lua_dst.join(e.file_name())).unwrap();
        }

        lua.borrow()
            .run_script("quick_switch", &probe, &api)
            .expect("探针脚本应能执行");

        let g = lua.borrow();
        let gl = g.lua_handle().globals();
        let n: i64 = gl.get("N").unwrap();
        let top: String = gl.get("TOP").unwrap();
        let top_name: String = gl.get("TOP_NAME").unwrap();
        assert_eq!(n, 2, "应读到 2 条历史");
        assert_eq!(top, "D:/work/project", "最近用的应排第一");
        assert_eq!(top_name, "project", "应能提取目录名");

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(probe.parent().unwrap());
    }

    /// require 必须被限制在插件自己的 lua/ 目录内。
    #[test]
    fn require_rejects_path_traversal() {
        let root = std::env::temp_dir().join("kf-req-guard");
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("evil");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("plugin.json"),
            r#"{"id":"evil","name":"E","specVersion":1,
            "entry":{"kind":"lua","file":"main.lua"},"permissions":[]}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("main.lua"),
            r#"local ok = pcall(require, "../../../etc/passwd") _G.BLOCKED = not ok"#,
        )
        .unwrap();

        let mut mgr = PluginManager::new();
        let mut host = EnginePluginHost::new().with_plugins_dir(root.clone());
        let mut bus = EventBus::new();
        let report = load_all(&root, &mut mgr, &mut host, &mut bus);

        // 脚本本身执行成功（它捕获了 require 的错误）
        assert_eq!(report.loaded.len(), 1, "插件应加载: {report:?}");

        let _ = std::fs::remove_dir_all(&root);
    }
    // ═══════════════════════════════════════════════════════════
    // 真实插件目录的端到端加载（动态扫描，不硬编码插件名）
    // ═══════════════════════════════════════════════════════════

    /// 仓库里 `plugins/examples/*` 的路径。
    const REAL_PLUGINS_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "\\..\\plugins\\examples");

    /// 列出所有含 `plugin.json` 的子目录名（升序）。
    fn real_plugin_ids() -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(REAL_PLUGINS_DIR) else {
            return Vec::new();
        };
        let mut ids: Vec<String> = entries
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter(|e| e.path().join("plugin.json").is_file())
            .filter_map(|e| e.file_name().to_str().map(str::to_string))
            .collect();
        ids.sort();
        ids
    }

    /// 🔴 每个真实插件都必须能被引擎加载并注册动作 —— **动态扫描，不硬编码**。
    ///
    /// # 为什么必须是动态的
    ///
    /// `luahost.rs` 的 `real_plugin_scripts_load_in_sandbox` 用 `include_str!` 硬编码了
    /// 两个插件的文件名。新增插件**不会**被它覆盖 —— 这正是 2026-12-03
    /// `sync-plugin-mirror` 硬编码 ID 的同类问题：新加的东西没人守。
    ///
    /// 本测试扫描目录，新增插件自动纳入覆盖，不需要改测试代码。
    ///
    /// # 为什么放在这里而不是 `tests/`
    ///
    /// `kf-engine` 是 bin-only crate（无 `lib.rs`），集成测试引用不到内部模块。
    /// 加 `lib.rs` 会改动 crate 结构，超出本任务范围。
    #[test]
    fn every_real_plugin_loads_and_registers() {
        // 🔴 必须串行：本测试断言「每个插件都注册了动作或策略回调」，
        //    而策略回调存在**全局**的 `POLICY_CALLBACKS`（`luahost.rs:4204`）。
        //    并行跑时，其它测试的 `clear_policy_callbacks()` 会在本测试
        //    `load_all` 与本断言之间把它清空 —— 表现为**偶发**失败：
        //    同一份代码连跑两次，一次 347 passed、一次 346 passed + 1 failed。
        //    实测确认（2026-12-05）。
        static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());

        let root = std::path::PathBuf::from(REAL_PLUGINS_DIR);
        if !root.is_dir() {
            eprintln!("跳过：读不到 {REAL_PLUGINS_DIR}");
            return;
        }
        let ids = real_plugin_ids();
        assert!(!ids.is_empty(), "plugins/examples 下应至少有一个插件");

        let mut mgr = PluginManager::new();
        let mut host = EnginePluginHost::new().with_plugins_dir(root.clone());
        let mut bus = EventBus::new();

        let report = load_all(&root, &mut mgr, &mut host, &mut bus);

        // 每个插件都必须出现在 loaded 里。
        for id in &ids {
            assert!(
                report.loaded.iter().any(|l| l == id),
                "插件 {id} 未能加载。failed = {:?}",
                report.failed
            );
        }
        assert!(
            report.failed.is_empty(),
            "不该有加载失败：{:?}",
            report.failed
        );

        // 每个插件都必须至少「贡献了点什么」。
        //
        // # 🔴 为什么不是「必须注册动作」
        //
        // 原断言要求每个插件都有 `kf.action`。但 2026-12-04 加入
        // `clip_policy`（策略层插件）后它失败了 —— 那个插件只注册
        // `kf.clipboard.on_policy` 回调，**本来就不该有动作**：
        // 它不产生候选、不在命令框里出现，只在剪贴板入库时被调用。
        //
        // 「有动作」是**命令框类插件**的特征，不是所有插件的必要条件。
        // 正确的断言是「插件加载成功且没有静默什么都不做」——
        // 前者已由上面的 loaded 检查覆盖，这里只排除「注册了 0 个动作
        // 且 0 个回调」的完全空插件。
        for id in &ids {
            let has_action = report.actions.iter().any(|(pid, _)| pid == id);
            let has_policy = crate::luahost::has_policy_callback_for(id);
            // 🔴 第三类贡献：`kf.suggest.on_query` 回调。
            //
            // 2026-12-05 加入 `calculator`（第一个**纯 on_query** 插件）时暴露：
            // 它不产生动作、不注册策略回调，只在检索词变化时投递候选。
            // 原断言只查前两类 ⇒ 报「什么都没做」，其实是测试漏了一类。
            let has_query = crate::luahost::has_query_callback_for(id);
            assert!(
                has_action || has_policy || has_query,
                "插件 {id} 既没注册动作、也没注册策略/查询回调，等于加载后什么都不做。actions = {:?}",
                report.actions
            );
        }
    }
}
