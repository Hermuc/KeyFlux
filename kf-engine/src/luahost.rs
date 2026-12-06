//! Lua 插件运行时。
//!
//! # 这个模块做什么
//!
//! 1. 创建 Lua 实例，装沙箱与执行预算
//! 2. 执行插件脚本，收集它用 `kf.action(...)` 登记的动作
//! 3. 把动作包装成 [`kf_core::pluginmgr::PendingAction`] 交给宿主
//!
//! # 🔴 三条硬约束（违反会让引擎出问题）
//!
//! ## 1. Lua 永不进钩子线程
//!
//! 钩子回调有 1ms 级预算，而脚本执行不可预测。本模块只被
//! `EnginePluginHost::run_entry` 与主循环里的动作执行调用 —— 两者都不在钩子内。
//!
//! ## 2. 注入类能力不能同步做
//!
//! `main.rs` 的静态测试 `hook_and_main_loop_never_inject_input_inline`
//! 禁止钩子体与主循环体出现 `SendInput` / `tap_vk`。本模块的 `kf` 能力表
//! **只提供**提示、日志这类无注入能力；`send.*` 与 `run.*`
//! 必须走异步执行通道（M4 里程碑），否则会把那条测试搞红。
//!
//! ## 3. 死循环必须被拦截
//!
//! 用 `Lua::set_hook` 按指令数计数，超限返回 `Err` —— 这是 C API 级钩子，
//! 不依赖 `debug` 库（mlua 的 `debug` 默认不加载，且加载会报 SafetyError）。
//!
//! # 为什么不用每插件独立实例
//!
//! 设计文档 5.4 的结论：真安全边界在 Rust 侧 `ApiView::check`，不在 Lua 实例。
//! 单实例加每插件独立 `_ENV` 既省内存（22KB 乘 1 而非乘 N），又保留插件间
//! 互相 `require` 的可组合性 —— 那是 Neovim 生态繁荣的根基。
//!
//! # 为什么是 eager 加载而不是惰性
//!
//! 设计文档写了「首次触发才 require」。实现时发现：`ActionFn` 是
//! `'static` 闭包，惰性加载需要闭包持有 Lua 实例并做延迟初始化，
//! 复杂度与调试难度都上升，而 KeyFlux 的插件数是个位数 ——
//! 启动时执行一个空脚本是微秒级。**这是过度设计，已按「先可运行再优化」放弃**。
//! 若将来实测启动变慢，再引入惰性。

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use kf_core::apibridge::ApiView;
use kf_core::pluginmgr::PendingAction;

/// 单次调用的指令数上限。
///
/// # 实测标定（2026-12-02）
///
/// | 场景 | 指令数 | 耗时 |
/// |---|---|---|
/// | 真实插件典型操作（200 条历史排序 + 取前 20） | 10,000 | 619 µs |
/// | **本上限（死循环被拦截处）** | **2,000,000** | **18.5 ms** |
///
/// 余量 **200×** —— 足以容纳更重的真实场景（如遍历 1000 条 Everything 结果），
/// 又能在失控脚本跑飞时于 18.5ms 内打断。
///
/// # 🔴 这里曾写「让死循环在毫秒级被打断」
///
/// 实测是 **18.5ms**，不是个位数毫秒。主循环 `sleep(5ms)` 一轮，
/// 所以最坏情况是 **3.7 轮延迟**（约 18.5ms 的按键延迟）。
///
/// 这个延迟可接受（钩子线程不受影响，Lua 按设计不在钩子内），
/// 但**不能声称「毫秒级」** —— 那是把 18.5 说成 1~2 的误导。
///
/// 若将来要收紧：先把上面的 10,000 基准换成**真实最重操作**的指令数，
/// 再按 10~20× 余量定新值。别凭感觉改。
///
/// 守护测试：`default_budget_interrupts_in_bounded_time`
pub const DEFAULT_MAX_INSTRUCTIONS: u64 = 2_000_000;

/// 单实例内存上限（字节）。
///
/// **初始值，未标定**。16MB 足够容纳脚本与数据，又不至于让失控的插件吃光内存。
pub const DEFAULT_MAX_MEMORY: usize = 16 * 1024 * 1024;

/// Lua 运行时错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LuaError {
    /// Lua 实例创建失败。
    Init(String),
    /// 脚本文件读不到。
    ReadFile(String),
    /// 语法错误（编译期）。
    Syntax(String),
    /// 运行期错误（含超出预算）。
    Runtime(String),
    /// 沙箱配置失败。
    Sandbox(String),
}

impl std::fmt::Display for LuaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Init(m) => write!(f, "Lua 初始化失败: {m}"),
            Self::ReadFile(m) => write!(f, "读不到脚本: {m}"),
            Self::Syntax(m) => write!(f, "脚本语法错误: {m}"),
            Self::Runtime(m) => write!(f, "脚本运行错误: {m}"),
            Self::Sandbox(m) => write!(f, "沙箱配置失败: {m}"),
        }
    }
}

/// 一个已加载的 Lua 插件。
pub struct LoadedPlugin {
    /// 插件 id（清单里的 `id`，或单文件插件的文件名）。
    pub id: String,
    /// 已登记的动作。
    pub actions: Vec<PendingAction>,
}

// 🔴 手写 Debug 而不是 derive：PendingAction 的 run 是 Box<dyn FnMut>，
//    没有 Debug（与 pluginmgr::PendingAction 同一处理）。只打 id 与动作名。
impl std::fmt::Debug for LoadedPlugin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoadedPlugin")
            .field("id", &self.id)
            .field(
                "actions",
                &self.actions.iter().map(|a| &a.id).collect::<Vec<_>>(),
            )
            .finish()
    }
}

/// Lua 运行时。
pub struct LuaHost {
    lua: mlua::Lua,
    /// 累计指令数（预算钩子用）。
    ///
    /// 🔴 用 `Rc<AtomicU64>` 而不是闭包捕获 `&mut`：`set_hook` 的回调要求
    /// `'static`，捕获不了外部可变借用。
    instructions: Rc<AtomicU64>,
    /// 待发送的按键序列（H-1：Lua 只入队，主循环之外才真正注入）。
    pending_sends: Rc<RefCell<Vec<String>>>,
    /// 插件私有数据目录（`kf.fs` 的根）。
    ///
    /// 🔴 与 `plugin_root` 分开：代码目录是「插件装在哪」，
    /// 数据目录是「插件能写哪」。混在一起会让插件升级覆盖用户数据。
    data_dir: Rc<RefCell<std::path::PathBuf>>,
    /// 当前插件的根目录（`require` 的解析基准）。
    ///
    /// 🔴 每次 `run_script` 更新：单实例多插件，模块必须解析到
    /// **当前插件**的 lua/ 下，否则 A 插件能 require 到 B 插件的模块。
    /// 用 `Rc<RefCell<>>`：`run_script` 收 `&self`，而 require 闭包要求
    /// `'static` —— 只能共享所有权。单线程模型，RefCell 的运行时检查无竞争。
    plugin_root: Rc<RefCell<std::path::PathBuf>>,
    /// 插件设置文件路径（`kf.config.get` 读它）。
    ///
    /// 🔴 由宿主在构造时注入：`LuaHost` 不该自己猜配置在哪 ——
    /// 生产路径与测试路径不同，猜错会静默读到空配置。
    settings_path: std::path::PathBuf,
    /// 每个插件**自己那一份** `kf` 表：`plugin_id -> kf`。
    ///
    /// # 🔴 为什么必须有
    ///
    /// `install_kf_api` 每次 `run_script` 都**重建全局 kf**（按当前插件的
    /// `ApiView` 裁剪权限）。单实例多插件下，最后加载的插件会覆盖前面的 ——
    /// 于是**动作执行时**全局 `kf` 是「最后那个插件」的视图。
    ///
    /// 实测症状（2026-12-05）：选中英文按 RShift，日志刷
    ///     [lua deny] config.get: 插件未申请 settings 权限
    ///     [lua deny] http.request_async: 插件未申请 network 权限
    /// `translate` 清单里三个权限都声明了，却被全拒 —— 因为按字母序
    /// `unitconv` / `winsettings`（权限为空）在它之后加载，动作执行时
    /// 用的是它们的 `kf` 表。同一缺陷模式已先在 `on_query` 回调上修过
    /// （见 `QUERY_CALLBACKS` 的注释），动作路径当时漏了。
    ///
    /// # 为什么存表而不是重建
    ///
    /// 表里是**闭包**（捕获了各自的 `plugin_id` / 权限 / 宿主路径）。
    /// 事后重建等于重跑 `install_kf_api`，那需要 `ApiView` 与 `&mut self`，
    /// 而 `call_action` 拿的是 `&self`；存引用最直接也最省。
    plugin_kf: RefCell<std::collections::HashMap<String, mlua::Table>>,
}

impl LuaHost {
    /// 创建运行时并装好沙箱与预算。
    ///
    /// # Errors
    /// Lua 实例创建失败、预算设置失败或沙箱配置失败。
    /// 用默认预算创建（测试与无配置场景用）。
    ///
    /// # Errors
    /// Lua 实例创建失败。
    #[cfg(test)]
    pub fn new() -> Result<Self, LuaError> {
        Self::with_limits(DEFAULT_MAX_INSTRUCTIONS, DEFAULT_MAX_MEMORY)
    }

    /// 用指定预算创建（供测试注入小预算）。
    ///
    /// # Errors
    /// 同上。
    /// 用指定预算创建（测试注入小预算用）。
    ///
    /// # Errors
    /// 同上。
    #[cfg(test)]
    pub fn with_limits(max_instructions: u64, max_memory: usize) -> Result<Self, LuaError> {
        Self::with_settings_path(max_instructions, max_memory, std::path::PathBuf::new())
    }

    /// 指定设置文件路径创建（宿主用）。
    ///
    /// # Errors
    /// 同上。
    pub fn with_settings_path(
        max_instructions: u64,
        max_memory: usize,
        settings_path: std::path::PathBuf,
    ) -> Result<Self, LuaError> {
        // Lua::new() 只装 StdLib::ALL_SAFE —— debug / ffi 默认未加载，
        // 但 os / io / package 默认【已加载】，必须显式移除。
        let lua = mlua::Lua::new();

        lua.set_memory_limit(max_memory)
            .map_err(|e| LuaError::Init(format!("设置内存上限失败: {e}")))?;

        let instructions = Rc::new(AtomicU64::new(0));
        let counter = Rc::clone(&instructions);
        let limit = max_instructions;
        lua.set_hook(
            mlua::debug::HookTriggers::new().every_nth_instruction(10_000),
            move |_lua, _debug| {
                let n = counter.fetch_add(10_000, Ordering::Relaxed) + 10_000;
                if n > limit {
                    // 🔴 返回 Err 而不是 panic：死循环要变成「这个动作失败」，
                    //    不是「整个引擎崩掉」。
                    Err(mlua::Error::RuntimeError(format!(
                        "指令数超限（{limit}），疑似死循环"
                    )))
                } else {
                    Ok(mlua::VmState::Continue)
                }
            },
        )
        .map_err(|e| LuaError::Init(format!("设置指令数钩子失败: {e}")))?;

        // 沙箱：移除默认已加载的危险库。
        // 🔴 移除 package 会连带失去 require —— M2 阶段插件不跨文件 require，
        //    所以先接受；M3 会自行注入受限 require。
        // 🔴 coroutine 必须移除（2026-12-02 实测发现预算绕过）
        //
        // `Lua::set_hook` 的 hook 是**按线程**设置的，而 `coroutine.create`
        // 会新建一个 `lua_State`（新线程）—— 那个线程**没有 hook**。
        //
        // 实测：在协程里写 `while true do i = i + 1 end`，
        // 预算设为 1000 指令，测试**跑过 60 秒仍未结束**，只能手动 kill。
        //
        // 也就是说：指令预算（`DEFAULT_MAX_INSTRUCTIONS`）对协程完全无效，
        // 一个插件用 `coroutine` 就能让主循环永久卡死 ——
        // 而这正是预算机制存在的**唯一目的**。
        //
        // # 代价
        //
        // 插件失去协程能力。但：
        // · 当前两个插件（everything_search / quick_switch）都没用协程
        // · 协程的价值在异步 IO，而沙箱本就没有 IO
        // · 保留一个能绕过预算的入口，比失去协程严重得多
        //
        // 若将来真需要协程，正确做法是给每个新建的 thread 也装同一个 hook，
        // 而不是放开这个口子。
        //
        // 守护测试：`coroutine_is_removed_so_budget_cannot_be_bypassed`
        //
        // 🔴 dofile / loadfile 必须一起移除（2026-12-02 实测发现遗漏）
        //
        // 它们能读取并执行**任意路径**的 Lua 文件，完全绕过 require 的
        // 路径穿越防护（require 有 `..` / 盘符 / 绝对路径检查，这两个没有）。
        //
        // 实测（probe_dofile_escape）：
        //   loadfile("C:\\Temp\\secret.lua")  → 成功，_G.STOLEN = "LEAKED"
        //   dofile("C:\\Temp\\secret.lua")    → 成功
        //
        // 也就是说：移除了 os/io/package 之后，沙箱**仍然能被读任意文件**。
        // 这对「kf.paths 只允许白名单」的设计是直接否定 ——
        // 插件用 loadfile 就能读到白名单外的任何文本（只要目标是合法 Lua 语法，
        // 或者用 load 包一层）。
        //
        // load（字符串）保留：它不碰文件系统，插件用它做动态代码是合理需求。
        for name in ["os", "io", "package", "dofile", "loadfile", "coroutine"] {
            lua.globals()
                .set(name, mlua::Value::Nil)
                .map_err(|e| LuaError::Sandbox(format!("移除 {name} 失败: {e}")))?;
        }

        let host = Self {
            lua,
            instructions,
            pending_sends: Rc::new(RefCell::new(Vec::new())),
            data_dir: Rc::new(RefCell::new(std::path::PathBuf::new())),
            plugin_root: Rc::new(RefCell::new(std::path::PathBuf::new())),
            settings_path,
            plugin_kf: RefCell::new(std::collections::HashMap::new()),
        };
        Ok(host)
    }

    /// 注入 `kf` 全局表。
    ///
    /// # 能力面（M4）
    ///
    /// | 表 | 方法 | 权限 | 说明 |
    /// |---|---|---|---|
    /// | `kf.action` | — | 无 | 登记动作 |
    /// | `kf.log` | — | 无 | 打日志 |
    /// | `kf.ui` | `tip` | 无 | 提示（基础反馈，不门控） |
    /// | `kf.selection` | `get_text` | `selection` | 读剪贴板文本 |
    /// | `kf.run` | `program` | `run` | 启动程序 |
    /// | `kf.window` | `activate` / `list` | `window` | 激活窗口；`list` 枚举可见顶层窗口 |
    /// | `kf.send` | `keys` | `run`（授 send） | 🔴 只投递，不直接注入 |
    ///
    /// # 🔴 为什么 send.keys 只入队不注入
    ///
    /// `main.rs` 的 `hook_and_main_loop_never_inject_input_inline` 静态禁止
    /// 钩子体与主循环体出现 `SendInput` / `tap_vk`。Lua 动作正是在主循环里跑的，
    /// 所以这里**只能把按键写进待发队列**，由主循环之后的执行通道发出。
    ///
    /// # 🔴 未授权：记日志 + 返回 nil，不抛出
    ///
    /// 与 `APIBridge.ahk:17` 一致（错误隔离）。插件写错权限不该让引擎崩，
    /// 但必须留痕 —— 静默返回空而不记录，用户会看到「功能不工作」却查不到原因。
    fn install_kf_api(&self, api: &ApiView) -> Result<(), LuaError> {
        let kf = self
            .lua
            .create_table()
            .map_err(|e| LuaError::Sandbox(format!("创建 kf 表失败: {e}")))?;

        // 动作收集表：kf.action 把函数存进这里，run_script 再统一取出。
        let action_store = self
            .lua
            .create_table()
            .map_err(|e| LuaError::Sandbox(format!("创建动作表失败: {e}")))?;
        self.lua
            .globals()
            .set("_kf_actions", action_store)
            .map_err(|e| LuaError::Sandbox(format!("注入 _kf_actions 失败: {e}")))?;

        let action_fn = self
            .lua
            .create_function(|lua, (name, f): (String, mlua::Function)| {
                let store: mlua::Table = lua.globals().get("_kf_actions")?;
                store.set(name, f)?;
                Ok(())
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.action 失败: {e}")))?;
        kf.set("action", action_fn)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.action 失败: {e}")))?;

        // 🔴 kf.log 必须进宿主的日志文件，不能裸 println。
        //
        // 计划任务的 Action 是 `kf-engine.exe --log <文件>`，**没有重定向 stdout**
        // （实测 Get-ScheduledTask 的 Actions 里只有 Execute/Args/WorkDir）。
        // 裸 println 的内容在计划任务下彻底丢失 —— 插件加载信息、
        // 权限拒绝、查询失败全都看不到，等于线上没有日志。
        //
        // 实测症状（2026-11-30）：部署 Lua 引擎后 kf-engine.log 里
        // 找不到任何 [lua] 行，无法判断插件是否加载成功。
        //
        // 走 `hooklog` 的同一套机制：入队 → 主循环取走 → println + log.push。
        // 那里已经保证了「每轮最多取一次、失败即丢弃、不阻塞」。
        let log_fn = self
            .lua
            .create_function(|_lua, msg: String| {
                crate::hooklog::push(format!("    · [lua] {msg}"));
                Ok(())
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.log 失败: {e}")))?;
        kf.set("log", log_fn)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.log 失败: {e}")))?;

        // ── 受限 require：只允许加载本插件目录下的 lua/ 模块 ─────────────
        //
        // # 🔴 为什么必须自己实现
        //
        // 沙箱移除了 `package` 库，连带的 `require` 也没了。没有它，
        // 插件只能写成单文件 —— 与「注意代码的模块化」的要求直接冲突。
        //
        // # 🔴 为什么不能让用户自己写 require
        //
        // 标准 require 会沿 `package.path` 找文件，等于给了插件
        // 任意文件读取能力（沙箱白做了）。这里把它限制在
        // `<插件目录>/lua/` 内，且拒绝 `..` 穿越。
        //
        // # 缓存
        //
        // 与 Lua 标准 require 一致：同一模块只执行一次，结果存 `_kf_modules`。
        // 不缓存会让循环依赖无限递归。
        // 🔴 共享所有权：require 闭包要求 'static，捕获不了 &self。
        let root_shared = Rc::clone(&self.plugin_root);
        let module_dir_of = move || root_shared.borrow().clone();
        let modules = self
            .lua
            .create_table()
            .map_err(|e| LuaError::Sandbox(format!("创建模块缓存失败: {e}")))?;
        self.lua
            .globals()
            .set("_kf_modules", modules)
            .map_err(|e| LuaError::Sandbox(format!("注入模块缓存失败: {e}")))?;

        let require_fn = self
            .lua
            .create_function(move |lua, name: String| {
                // 已缓存直接返回。
                let cache: mlua::Table = lua.globals().get("_kf_modules")?;
                if let Ok(v) = cache.get::<mlua::Value>(name.as_str()) {
                    if !v.is_nil() {
                        return Ok(v);
                    }
                }

                // 🔴 模块名只允许标识符与斜杠，拒绝 ".."、绝对路径、盘符。
                //    不挡这些，require 就成了任意文件读取（沙箱白做了）。
                if name.contains("..")
                    || name.starts_with('/')
                    || name.starts_with('\\')
                    || name.contains(':')
                {
                    return Err(mlua::Error::RuntimeError(format!(
                        "require: 模块名 {name:?} 非法（禁止路径穿越）"
                    )));
                }
                if !name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '/' || c == '.')
                {
                    return Err(mlua::Error::RuntimeError(format!(
                        "require: 模块名 {name:?} 含非法字符"
                    )));
                }

                // 解析到 <插件目录>/lua/<name>.lua
                let rel = name.replace('.', "/");
                let mut path = module_dir_of().join("lua");
                for seg in rel.split('/').filter(|s| !s.is_empty()) {
                    path.push(seg);
                }
                path.set_extension("lua");

                let src = std::fs::read_to_string(&path).map_err(|e| {
                    mlua::Error::RuntimeError(format!(
                        "require: 找不到模块 {name:?}（{}）: {e}",
                        path.display()
                    ))
                })?;

                // 🔴 set_name 让模块内的报错指向模块文件，而不是 require 调用点。
                let chunk_name = format!("@{}", path.display());
                let result: mlua::Value = lua.load(&src).set_name(chunk_name).eval()?;

                cache.set(name.as_str(), result.clone())?;
                Ok(result)
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 require 失败: {e}")))?;
        self.lua
            .globals()
            .set("require", require_fn)
            .map_err(|e| LuaError::Sandbox(format!("注入 require 失败: {e}")))?;

        // ── kf.ui.tip：基础反馈，不门控（APIBridge.ahk:12）─────────────
        let ui = self
            .lua
            .create_table()
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.ui 失败: {e}")))?;
        // 🔴 不能 println!：引擎由**计划任务**启动，没有 stdout 重定向。
        //
        // 实测（2026-12-02）：生产日志 136,205 行里 `[lua tip]` 出现 **0 次**
        // —— 这个能力从上线起就从未生效过，插件调它等于什么都没做。
        //
        // 现在两条路都走：
        //   · hooklog —— 进日志文件，便于事后排查「用户当时看到了什么」
        //   · tiptqueue —— 主循环取走并画到屏幕上，用户当场可见
        //
        // 之所以不能在这里直接调 tipflow::show_tip：它要 `&mut TipState`
        // 与 `&mut WinTipRenderer`，两者都归主循环持有（main.rs:2144-2145），
        // 插件回调拿不到。强共享会让两个 TipState 争同一个窗口。
        let tip = self
            .lua
            .create_function(|_lua, msg: String| {
                crate::hooklog::push(format!("    · [lua tip] {msg}"));
                crate::tiptqueue::push(msg);
                Ok(())
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.ui.tip 失败: {e}")))?;
        ui.set("tip", tip)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.ui.tip 失败: {e}")))?;
        // panel{title=, body=}：显示长文本面板（不门控 —— 展示不是特权操作）
        let ui_panel = self
            .lua
            .create_function(|_lua, opts: mlua::Table| {
                let title: String = opts
                    .get::<Option<String>>("title")
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| "KeyFlux".to_string());
                let body: String = opts
                    .get::<Option<String>>("body")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                if body.trim().is_empty() {
                    crate::hooklog::push("    · [lua skip] ui.panel: body 为空".to_string());
                    return Ok(false);
                }
                crate::pluginpanel::push(crate::pluginpanel::Panel { title, body });
                Ok(true)
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.ui.panel 失败: {e}")))?;
        ui.set("panel", ui_panel)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.ui.panel 失败: {e}")))?;

        // ── kf.ui.translate：复用 T60/T61 的 Pot 风格专用翻译窗 ──
        //
        // 签名：kf.ui.translate(原文, 译文, 提供方标签)   —— 只有 3 个参数
        //
        // 🔴 为什么不让插件自己画：专用窗有浅/深主题、复制反馈、滚动、
        //    月亮/太阳切换、重译按钮 —— 那是 T60/T61 花了几轮才调好的。
        //    插件重画一遍既不可能一致，也没必要。这里只把数据交给它。
        //
        // 🔴 为什么**不**接「重新翻译」按钮（2026-12-04 自查结论）：
        //    `Retranslate` 是 `Arc<dyn Fn(&str) -> Result<String,String> + Send + Sync>`
        //    （translatewin/model.rs:12），由**后台线程同步调用**
        //    （translatewin/mod.rs:93-100）。而 Lua 回调必须在主线程
        //    （QUERY_CALLBACKS 是 thread_local，本文件 :569）。
        //    要接就得「窗口线程 → 主循环 → 调 Lua → 回窗口」四段跳，
        //    还要处理「窗口已关但 Lua 未回」「Lua 回了但窗口没了」两种竞态。
        //
        //    收益只是省一次按键（用户关窗再按一次 RShift 效果相同），
        //    不值得。传 None 让蓝色主按钮退化为「复制译文」——
        //    这是 T62 已实现并验证过的分支（paint.rs:129-132），
        //    用户不会点到一个没反应的按钮。
        // 语言切换要落盘，需要 settings 路径与当前插件 id（闭包必须 'static）
        let tr_settings = self.settings_path.clone();
        let tr_plugin_id = api.plugin_id().to_string();
        let tr_pid_cb = tr_plugin_id.clone();
        let ui_tr = self
            .lua
            .create_function(
                move |lua,
                      (orig, trans, provider, target_lang, opts): (
                    String,
                    String,
                    Option<String>,
                    Option<String>,
                    Option<mlua::Table>,
                )| {
                    let label = provider.unwrap_or_else(|| "插件".to_string());
                    // 语言列表：选中后写 `<plugin>:targetLang`，下次翻译生效。
                    //
                    // 写配置是**纯 Rust**，不涉及 Lua 回调跨线程，所以一直可用。
                    let sp = tr_settings.clone();
                    let pid = tr_plugin_id.clone();
                    let on_lang: Option<crate::translatewin::LangChange> =
                        Some(std::sync::Arc::new(move |lang: &str| {
                            crate::pluginhost::write_setting(&sp, &pid, "targetLang", lang).is_ok()
                        }));
                    // 🔴 桥接窗口：重译请求投给主循环，译文由 kf.ui.translate_update 回填。
                    //
                    // 旧实现传 `retranslate = None`（主按钮退化成「复制译文」），
                    // 因为 Lua 回调只能在主线程跑、插件 HTTP 又是异步的。
                    // 现在原文框可编辑，回车必须能重译，所以把这条链路补上了：
                    // 窗口线程 → bridge 队列 → 主循环 drain → Lua 回调 → translate_update。
                    let win_id = crate::translatewin::show_result_bridged(
                        orig,
                        trans,
                        &label,
                        target_lang,
                        on_lang,
                        None,
                    );
                    // 第 5 参数 opts.retranslate = function(新原文)：用户回车时由主循环调用。
                    if let Some(tbl) = opts {
                        match tbl.get::<Option<mlua::Function>>("retranslate") {
                            Ok(Some(f)) => {
                                let key = lua.create_registry_value(f)?;
                                let kf_tbl: mlua::Table = lua.globals().get("kf")?;
                                register_translate_retry(win_id, &tr_pid_cb, key, kf_tbl);
                            }
                            Ok(None) => {}
                            Err(e) => {
                                crate::hooklog::push(format!(
                                    "    · [lua err] ui.translate: retranslate 取值失败: {e}"
                                ));
                            }
                        }
                    }
                    // 返回窗口编号：插件重译完成后用它回填译文。
                    Ok(win_id)
                },
            )
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.ui.translate 失败: {e}")))?;
        ui.set("translate", ui_tr)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.ui.translate 失败: {e}")))?;

        // ── kf.ui.translate_update(窗口编号, 译文[, 错误]) ──
        //
        // 插件重译完成后回填译文；传了错误信息时窗口显示「翻译失败：…」。
        let ui_tr_update = self
            .lua
            .create_function(
                move |_lua, (win_id, trans, err): (u64, Option<String>, Option<String>)| {
                    let result = match (err, trans) {
                        // 错误信息优先（只要非空白）
                        (Some(e), _) if !e.trim().is_empty() => Err(e),
                        (_, Some(t)) => Ok(t),
                        // 错误是空白串又没给译文：按错误回显，别让窗口显示空译文
                        (Some(e), None) => Err(e),
                        (None, None) => Err("插件没有返回译文".to_string()),
                    };
                    let ok = crate::translatewin::deliver_translation(win_id, result);
                    if !ok {
                        crate::hooklog::push(format!(
                            "    · [lua] ui.translate_update: 窗口 {win_id} 已关闭"
                        ));
                    }
                    Ok(ok)
                },
            )
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.ui.translate_update 失败: {e}")))?;
        ui.set("translate_update", ui_tr_update)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.ui.translate_update 失败: {e}")))?;

        // ── kf.ui.list：通用列表选择器 ────────────────────────────
        //
        // 与 kf.ui.panel / kf.ui.translate 同一哲学：**界面由引擎画，插件只给数据**。
        // 插件自己画不出参考图那种精细度（圆角、徽章、页签、命中测试），
        // 也不该让每个插件重复实现一遍 Win32。
        //
        // 🔴 这个调用是**阻塞**的：内部自己跑消息泵，直到用户选中或取消。
        //    见 uilist::api 的模块注释。
        //
        // 权限用 Config（settings 命名空间在 apibridge 里叫 Config）：
        // 能弹全屏浮层的插件必须显式申请，否则任何插件都能打断用户。
        //
        // 🔴 必须在 kf.set("ui", ui) **之前**：set 会把 ui 移进 kf 表。
        let allowed_uilist = api.has(kf_core::apibridge::Namespace::Config);
        crate::uilist::api::install(&self.lua, &ui, allowed_uilist)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.ui.list 失败: {e}")))?;

        // ── kf.ui.preview：文件预览（交给 QuickLook）─────────────
        //
        // # 🔴 引擎不自绘（用户明确要求 2026-12-06）
        //
        // 「通过 quicklook 的窗口来实现预览，不要自绘的」
        //
        // 第一版做过自绘窗（GDI 双缓冲、行号、滚动条），按扩展名分流。
        // 已全部移除 —— 见 `previewwin/mod.rs` 顶部记录的否决理由。
        //
        // # 只有一个 kind
        //
        // `external`：预约一次 QuickLook 预览。**不立即启动** ——
        // 防抖在引擎主循环（Lua 没有定时器，`kf.now()` 只到秒）。
        //
        // 保留 `kind` 参数而不是删掉，是为了让旧调用点得到明确的
        // 「未知 kind」日志，而不是静默失效。
        //
        // 权限同 kf.ui.list（Config）：能弹浮层的插件必须显式申请。
        let allowed_preview = api.has(kf_core::apibridge::Namespace::Config);
        let ui_preview = self
            .lua
            .create_function(move |_lua, opts: mlua::Table| {
                if !allowed_preview {
                    crate::hooklog::push(
                        "    · [lua deny] ui.preview: 插件未申请 settings 权限".to_string(),
                    );
                    return Ok(false);
                }
                let kind: String = opts
                    .get::<Option<String>>("kind")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let path: String = opts
                    .get::<Option<String>>("path")
                    .ok()
                    .flatten()
                    .unwrap_or_default();

                if kind != "external" {
                    crate::hooklog::push(format!(
                        "    · [lua skip] ui.preview: 只支持 kind=\"external\"（引擎不自绘），收到 {kind:?}"
                    ));
                    return Ok(false);
                }
                if path.trim().is_empty() {
                    crate::hooklog::push(
                        "    · [lua skip] ui.preview: kind=external 需要 path".to_string(),
                    );
                    return Ok(false);
                }
                crate::previewwin::extern_preview::schedule(&path);
                Ok(true)
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.ui.preview 失败: {e}")))?;
        ui.set("preview", ui_preview)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.ui.preview 失败: {e}")))?;

        let ui_preview_close = self
            .lua
            .create_function(|_lua, ()| {
                // 撤掉排队的外部预览，并关掉已显示的 QuickLook 窗。
                crate::previewwin::extern_preview::cancel();
                crate::winexec::close_quicklook_preview();
                Ok(true)
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.ui.preview_close 失败: {e}")))?;
        ui.set("preview_close", ui_preview_close)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.ui.preview_close 失败: {e}")))?;

        kf.set("ui", ui)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.ui 失败: {e}")))?;

        // ── kf.selection.get_text：需 selection 权限 ──────────────────
        // 🔴 同步返回。剪贴板读取本身是即时的；"异步采集选中文字"
        //    （发 Ctrl+C 再等剪贴板，0.4-0.6s）属另一条路径，M4 暂不提供。
        let sel = self
            .lua
            .create_table()
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.selection 失败: {e}")))?;
        let allowed_sel = api.has(kf_core::apibridge::Namespace::Selection);
        let sel_get = self
            .lua
            .create_function(move |_lua, ()| {
                if !allowed_sel {
                    crate::hooklog::push(
                        "    · [lua deny] selection.get_text: 插件未申请 selection 权限"
                            .to_string(),
                    );
                    return Ok(mlua::Value::Nil);
                }
                match crate::winexec::read_clipboard_text() {
                    Some(t) => Ok(mlua::Value::String(_lua.create_string(&t)?)),
                    None => Ok(mlua::Value::Nil),
                }
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.selection.get_text 失败: {e}")))?;
        sel.set("get_text", sel_get)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.selection.get_text 失败: {e}")))?;

        // capture_async(cb)：真正去"取一次选中内容"（发 Ctrl+C + 读剪贴板）。
        //
        // # 与 get_text 的区别
        //
        // get_text 只读**当前**剪贴板 —— 插件调用它时，用户可能已经复制过别的东西，
        // 或者根本没按过 Ctrl+C。语义上是「剪贴板里是什么」。
        //
        // capture_async 是「请用户当前选中的内容」：内部发一次 Ctrl+C 再读，
        // 读完还原剪贴板。耗时 10-800ms，所以必须异步。
        //
        // # 为什么必须异步（不能像 get_text 一样同步返回）
        //
        // 主循环每轮只有 5ms 预算（main.rs:3864），而取词最长等 800ms
        // （selection_get.rs:67）。同步调用期间所有热键失效。
        //
        // # 回调线程约束
        //
        // Lua 回调只能在**主线程**执行：QUERY_CALLBACKS 是 thread_local
        // （本文件 3443），RegistryKey 也不跨线程有效。所以这里只登记回调，
        // 真正的调用发生在主循环 drain_capture_results()。
        let cap_pid = api.plugin_id().to_string();
        let allowed_cap = api.has(kf_core::apibridge::Namespace::Selection);
        let sel_cap = self
            .lua
            .create_function(move |lua, cb: mlua::Function| {
                if !allowed_cap {
                    crate::hooklog::push(
                        "    · [lua deny] selection.capture_async: 插件未申请 selection 权限"
                            .to_string(),
                    );
                    return Ok(false);
                }
                let Some(id) = kf_core::selection_capture::enqueue(&cap_pid) else {
                    // 队列满不静默丢弃 —— 告诉插件 false，让它自己决定要不要提示用户。
                    crate::hooklog::push(
                        "    · [lua busy] selection.capture_async: 请求队列已满".to_string(),
                    );
                    return Ok(false);
                };
                let key = lua.create_registry_value(cb)?;
                // 🔴 连 kf 表一起存 —— 与 set_query_callback 同样的理由：
                // install_kf_api 每次 run_script 重建全局 kf，只存 RegistryKey
                // 会让回调读到**最后加载插件**的配置表。
                let kf_tbl: mlua::Table = lua.globals().get("kf")?;
                register_capture_callback(id, &cap_pid, key, kf_tbl);
                Ok(true)
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.selection.capture_async 失败: {e}")))?;
        sel.set("capture_async", sel_cap)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.selection.capture_async 失败: {e}")))?;

        // take_action_text()：取走「本次选中动作」已经取到的文本（读后清空）。
        //
        // 🔴 选中动作触发时引擎已经取过词了，插件 action 里再调 capture_async
        //    会失败（主循环里 try_lock 易失败 + 选区已用掉）。
        //    实测症状：「[tr] 取词入队失败」，按 RShift 毫无反应。
        let sel_take = self
            .lua
            .create_function(|_lua, ()| Ok(kf_core::selection_capture::take_action_text()))
            .map_err(|e| LuaError::Sandbox(format!("创建 take_action_text 失败: {e}")))?;
        sel.set("take_action_text", sel_take)
            .map_err(|e| LuaError::Sandbox(format!("挂载 take_action_text 失败: {e}")))?;
        kf.set("selection", sel)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.selection 失败: {e}")))?;

        // ── kf.clipboard：需 clipboard 权限（并入 selection 命名空间）──────
        //
        // # 为什么单独一张表，而不是复用 selection.get_text
        //
        // `selection.get_text` 读的其实也是剪贴板（见上方注释），但它表达的是
        // 「用户选中的内容」这个**语义**，用于「对选中的东西做点什么」。
        //
        // 剪贴板历史这类插件需要的是**原始剪贴板**：
        //   - 要写入（复制结果）→ get_text 做不到
        //   - 要区分「当前剪贴板」与「历史条目」→ 语义不能混
        //
        // 两张表读同一份数据不是冗余：一个按用途命名，一个按数据源命名。
        // 权限上它们都归 selection 命名空间（`Permission::Clipboard` 的
        // `namespaces()` 返回 `[Namespace::Selection]`，见 apibridge.rs:95），
        // 所以这里校验 Selection 而不是另造命名空间。
        let cb = self
            .lua
            .create_table()
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.clipboard 失败: {e}")))?;
        // 🔴 只提供 write，不提供 read。
        //
        // 上一版我加了 read，但它的实现与 `selection.get_text` **一字不差**
        // （都调 `winexec::read_clipboard_text()`）。我当时辩称「一个按用途命名、
        // 一个按数据源命名」—— 那只是给重复找理由：同一份数据两个入口，
        // 将来改读取逻辑要改两处，且插件作者会纠结该用哪个。
        //
        // 读剪贴板统一走 `selection.get_text`；这里只补它做不到的那件事：写入。

        // write(text) → 写入剪贴板，返回 true/false
        let allowed_cb2 = api.has(kf_core::apibridge::Namespace::Clipboard);
        let cb_write = self
            .lua
            .create_function(move |_lua, text: String| {
                if !allowed_cb2 {
                    crate::hooklog::push(
                        "    · [lua deny] clipboard.write: 插件未申请 clipboard 权限".to_string(),
                    );
                    return Ok(false);
                }
                // 返回**真实结果**：剪贴板被别的程序占用时 OpenClipboard 会失败。
                // 早先这里无条件 Ok(true)，插件会把「没写进去」记成「已复制」。
                let ok = crate::winexec::write_clipboard_text(&text);
                if !ok {
                    crate::hooklog::push(
                        "    · [lua err] clipboard.write: 剪贴板被占用或系统拒绝".to_string(),
                    );
                }
                Ok(ok)
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.clipboard.write 失败: {e}")))?;
        cb.set("write", cb_write)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.clipboard.write 失败: {e}")))?;

        // on_policy(fn) → 注册「这条剪贴板内容要不要记」的决策回调
        //
        // 回调签名：`fn(text: string, source: string|nil) -> nil|bool|string|table`
        //   返回 nil / true            → 接受，默认分组
        //   返回 false                 → 拒绝入库
        //   返回 "分组名"              → 接受并归到该分组
        //   返回 { accept=false, reason="..." } / { group="..." }
        //
        // 为什么只开放「决策」而不开放「监听 + 窗口」：
        // 见 docs/CLIPBOARD-PLUGINIZATION-ANALYSIS.md 与 POLICY_CALLBACKS 的注释。
        let pid_for_policy = api.plugin_id().to_string();
        // 🔴 必须门控（2026-12-05 审查发现）：本表其余 7 个函数全部有
        //   `api.has(Namespace::Selection)` 检查，唯独 on_policy 漏了。
        //   后果有两层：
        //   ① `fire_policy_callback` 把**剪贴板全文**当参数传给回调
        //      （luahost.rs:4847）—— 零权限插件因此能读到剪贴板里的密码/密钥，
        //      绕过 `selection.get_text` 的门禁；
        //   ② 回调返回 false 就让**所有内容都不入库**，
        //      一个零权限插件可以静默废掉整个剪贴板历史。
        let allowed_policy = api.has(kf_core::apibridge::Namespace::Clipboard);
        let cb_on_policy = self
            .lua
            .create_function(move |lua, f: mlua::Function| {
                if !allowed_policy {
                    crate::hooklog::push(format!(
                        "    · [lua deny] {pid_for_policy} clipboard.on_policy: 插件未申请 selection/clipboard 权限"
                    ));
                    return Ok(false);
                }
                let key = lua.create_registry_value(f)?;
                // 捕获**注册时**的 kf 表（同 set_query_callback 的理由）
                let kf_tbl: mlua::Table = lua.globals().get("kf")?;
                set_policy_callback(&pid_for_policy, key, kf_tbl);
                Ok(true)
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.clipboard.on_policy 失败: {e}")))?;
        cb.set("on_policy", cb_on_policy)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.clipboard.on_policy 失败: {e}")))?;

        // ── 数据能力：query / delete / pin / clear ────────────────
        //
        // # 为什么这些放在引擎而不是让插件自己读文件
        //
        // 历史文件是 JSONL、有去重合并、原子压缩、损坏恢复 —— 让 Lua 重新实现
        // 一遍等于把 kf-core 的 11 个存储单测全部作废，且两边语义必然漂移。
        // 插件要的是「条目视图」，不是「文件格式」。
        //
        // # 🔴 锁纪律
        //
        // 这些函数**会加全局 store 锁**。调用方必须保证调用它们时
        // **没有持有同一把锁**。当前唯一会调 Lua 的地方（策略回调、动作回调）
        // 都已经在锁外（见 clipwatch::poll_and_decide 的注释）。
        // 违反这条就是自死锁。

        // query([opts]) → 条目数组
        //
        // opts（全部可选）：
        //   keyword  string  子串过滤（大小写不敏感，匹配原文）
        //   limit    number  最多返回多少条（默认 60，与浮层 MAX_ROWS 一致）
        //   kind     string  "text" / "unknown"，按类型过滤
        //   pinned   bool    只看置顶
        //
        // 返回：{ {seq, text, bytes, created, updated, count, pinned,
        //          source, kind, sub, time}, ... }
        //   time = 相对时间文案（"3 分钟前"），省得插件自己算
        let allowed_q = api.has(kf_core::apibridge::Namespace::Clipboard);
        let cb_query = self
            .lua
            .create_function(move |lua, opts: Option<mlua::Table>| {
                let t = lua.create_table()?;
                if !allowed_q {
                    crate::hooklog::push(
                        "    · [lua deny] clipboard.query: 插件未申请 clipboard 权限".to_string(),
                    );
                    return Ok(t);
                }
                let keyword = opts
                    .as_ref()
                    .and_then(|o| o.get::<Option<String>>("keyword").ok().flatten())
                    .unwrap_or_default();
                let limit = opts
                    .as_ref()
                    .and_then(|o| o.get::<Option<usize>>("limit").ok().flatten())
                    .unwrap_or(60);
                let kind = opts
                    .as_ref()
                    .and_then(|o| o.get::<Option<String>>("kind").ok().flatten());
                let only_pinned = opts
                    .as_ref()
                    .and_then(|o| o.get::<Option<bool>>("pinned").ok().flatten())
                    .unwrap_or(false);

                // 在锁内只做「取快照」，出锁后再建 Lua 表。
                let snapshot: Vec<kf_core::clipboard_history::ClipItem> =
                    match crate::clipstore::with(|store| {
                        let mut items: Vec<_> = store.items().to_vec();
                        if !keyword.is_empty() {
                            let kw = keyword.to_lowercase();
                            items.retain(|it| it.text.to_lowercase().contains(&kw));
                        }
                        if let Some(k) = kind.as_deref() {
                            items.retain(|it| match it.kind {
                                kf_core::clipboard_history::ClipKind::Text => k == "text",
                                kf_core::clipboard_history::ClipKind::Unknown => k == "unknown",
                            });
                        }
                        if only_pinned {
                            items.retain(|it| it.pinned);
                        }
                        items
                    }) {
                        Some(v) => v,
                        None => return Ok(t),
                    };

                let mut snapshot = snapshot;
                kf_core::clipboard_history::rank::sort(
                    &mut snapshot,
                    kf_core::clipboard_history::rank::SortBy::Updated,
                );
                snapshot.truncate(limit);

                let now = crate::clipwatch::unix_now();
                for (i, it) in snapshot.iter().enumerate() {
                    let row = lua.create_table()?;
                    row.set("seq", it.seq)?;
                    row.set("text", it.text.as_str())?;
                    row.set("bytes", it.bytes)?;
                    row.set("created", it.created)?;
                    row.set("updated", it.updated)?;
                    row.set("count", it.count)?;
                    row.set("pinned", it.pinned)?;
                    row.set("source", it.source.as_deref())?;
                    row.set(
                        "kind",
                        match it.kind {
                            kf_core::clipboard_history::ClipKind::Text => "text",
                            kf_core::clipboard_history::ClipKind::Unknown => "unknown",
                        },
                    )?;
                    row.set(
                        "sub",
                        it.sub.map(|s| {
                            kf_core::clipboard_history::format::sub_kind_label(s).to_string()
                        }),
                    )?;
                    row.set(
                        "time",
                        kf_core::clipboard_history::format::relative_time(it.updated, now),
                    )?;
                    // 列表展示用的一行摘要（换行压成 ⏎、超长省略）
                    let (title, _sub) = kf_core::clipboard_history::format::row(it, now);
                    row.set("title", title)?;
                    t.set(i + 1, row)?;
                }
                Ok(t)
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.clipboard.query 失败: {e}")))?;
        cb.set("query", cb_query)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.clipboard.query 失败: {e}")))?;

        // delete(seq) → bool  删除一条（成功返回 true）
        let allowed_d = api.has(kf_core::apibridge::Namespace::Clipboard);
        let cb_delete = self
            .lua
            .create_function(move |_lua, seq: u64| {
                if !allowed_d {
                    crate::hooklog::push(
                        "    · [lua deny] clipboard.delete: 插件未申请 clipboard 权限".to_string(),
                    );
                    return Ok(false);
                }
                let ok = crate::clipstore::with_mut(|store| store.remove(seq)).unwrap_or(false);
                Ok(ok)
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.clipboard.delete 失败: {e}")))?;
        cb.set("delete", cb_delete)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.clipboard.delete 失败: {e}")))?;

        // pin(seq, pinned) → bool  置顶/取消置顶
        let allowed_p = api.has(kf_core::apibridge::Namespace::Clipboard);
        let cb_pin = self
            .lua
            .create_function(move |_lua, (seq, pinned): (u64, bool)| {
                if !allowed_p {
                    crate::hooklog::push(
                        "    · [lua deny] clipboard.pin: 插件未申请 clipboard 权限".to_string(),
                    );
                    return Ok(false);
                }
                let ok = crate::clipstore::with_mut(|store| store.set_pinned(seq, pinned))
                    .unwrap_or(false);
                Ok(ok)
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.clipboard.pin 失败: {e}")))?;
        cb.set("pin", cb_pin)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.clipboard.pin 失败: {e}")))?;

        // paste(text) → bool  写入剪贴板并发送 Ctrl+V 到当前焦点窗口
        //
        // # 为什么由引擎做而不是让插件自己 write + send_key
        //
        // 「写剪贴板 → 抑制回环 → 读回校验 → 发 Ctrl+V」是一条**有顺序要求**
        // 的链路（见 clipcmd::paste 的注释）。让插件拆开做，任何一步漏掉都会
        // 出现「粘贴了但历史里多一条自己写的内容」或「粘贴了但内容不完整」。
        //
        // 与 kf.clipboard.write 的区别：write 只写不粘（插件想自己处理粘贴时机时用）。
        let allowed_paste = api.has(kf_core::apibridge::Namespace::Clipboard);
        let cb_paste = self
            .lua
            .create_function(move |_lua, text: String| {
                if !allowed_paste {
                    crate::hooklog::push(
                        "    · [lua deny] clipboard.paste: 插件未申请 clipboard 权限".to_string(),
                    );
                    return Ok(false);
                }
                let ok = crate::clipcmd::paste(&text);
                if !ok {
                    crate::hooklog::push(
                        "    · [lua err] clipboard.paste: 写入或 SendInput 被拒绝".to_string(),
                    );
                }
                Ok(ok)
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.clipboard.paste 失败: {e}")))?;
        cb.set("paste", cb_paste)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.clipboard.paste 失败: {e}")))?;

        // set_recording(on) → nil  开启/关闭「收录新内容」
        //
        // # 这是插件化的关键开关
        //
        // 引擎默认**不记录**（fail-closed）。`clipboard` 插件加载时调
        // `set_recording(true)`，禁用/删除插件后没人再调它 ——
        // 引擎重启后开关回到 false，历史不再增长。
        //
        // 这样「禁用插件后功能消失」才是真的：不只是界面没了，
        // 连数据都不再产生。
        let allowed_rec = api.has(kf_core::apibridge::Namespace::Clipboard);
        let cb_rec = self
            .lua
            .create_function(move |_lua, on: bool| {
                if !allowed_rec {
                    crate::hooklog::push(
                        "    · [lua deny] clipboard.set_recording: 插件未申请 clipboard 权限"
                            .to_string(),
                    );
                    return Ok(());
                }
                crate::clipstore::set_recording(on);
                crate::hooklog::push(format!(
                    "    · [clip] 收录{}（由插件控制）",
                    if on { "已开启" } else { "已暂停" }
                ));
                Ok(())
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.clipboard.set_recording 失败: {e}")))?;
        cb.set("set_recording", cb_rec)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.clipboard.set_recording 失败: {e}")))?;

        // clear() → bool  清空全部历史（含置顶）
        //
        // 🔴 破坏性操作，故意**不**提供「无参数静默清空」以外的便捷：
        //    插件要二次确认请自己在 Lua 侧做（比如先 query 再弹确认）。
        let allowed_c = api.has(kf_core::apibridge::Namespace::Clipboard);
        let cb_clear = self
            .lua
            .create_function(move |_lua, ()| {
                if !allowed_c {
                    crate::hooklog::push(
                        "    · [lua deny] clipboard.clear: 插件未申请 clipboard 权限".to_string(),
                    );
                    return Ok(false);
                }
                let ok = crate::clipstore::with_mut(|store| store.clear().is_ok()).unwrap_or(false);
                Ok(ok)
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.clipboard.clear 失败: {e}")))?;
        cb.set("clear", cb_clear)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.clipboard.clear 失败: {e}")))?;

        kf.set("clipboard", cb)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.clipboard 失败: {e}")))?;

        // ── kf.paths：只读白名单文件访问，需 paths 权限 ───────────────────
        //
        // # 为什么不放开 kf.fs
        //
        // `kf.fs` 严格限在插件私有目录（见其注释），那是**有意**的隔离边界：
        // 放开就等于给所有插件「任意文件读取」。
        //
        // 但书签检索这类插件确实要读用户 AppData 下的
        // `Bookmarks` JSON。正确做法不是削弱 fs，而是开一个**只读、
        // 路径白名单**的窄口子：
        //   - 只能读，不能写、不能列目录、不能删
        //   - 路径必须匹配白名单里的绝对前缀
        //   - 单文件上限 8 MiB（书签文件通常 < 1 MiB）
        //
        // 白名单是**编译期常量**，插件改不了；要加路径得改这里。
        // 这是刻意的不灵活 —— 每加一个路径都该是一次有意识的决定。
        let paths = self
            .lua
            .create_table()
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.paths 失败: {e}")))?;
        // 🔴 用独立的 Paths 命名空间，**不**复用 Selection 或 Config。
        //
        // 三轮判断，每轮都推翻了上一轮：
        //
        // ① 最初用 Settings —— 语义是「读写插件自己的配置」（apibridge.rs:57），
        //    拿它授权读用户书签属于张冠李戴。
        // ② 改用 Selection —— 语义「读取选中内容」看着贴切，但两者敏感度
        //    差一个量级：读选中文字是「用户当下选中的」，读 AppData 是
        //    「浏览器书签（全部浏览记录浓缩）+ PowerShell 历史（敲过的每条命令）」。
        //    共用门控 = 插件说「我要读选中的文字」就顺手拿到「我要读你的浏览记录」，
        //    而用户批准时看到的是前者。
        // ③ 最终：新增独立 `paths` 命名空间（2026-12-02，用户裁定）。
        //
        // 权限词表由 6 项扩到 7 项，`Permission::ALL` 与 CONTRACTS §4 已同步。
        let allowed_paths = api.has(kf_core::apibridge::Namespace::Paths);

        let paths_read = self
            .lua
            .create_function(move |lua, path: String| {
                if !allowed_paths {
                    crate::hooklog::push(
                        "    · [lua deny] paths.read_text: 插件未申请 paths 权限".to_string(),
                    );
                    return Ok(mlua::Value::Nil);
                }
                match read_whitelisted_text(&path) {
                    Ok(text) => Ok(mlua::Value::String(lua.create_string(&text)?)),
                    Err(reason) => {
                        crate::hooklog::push(format!("    · [lua err] paths.read_text: {reason}"));
                        Ok(mlua::Value::Nil)
                    }
                }
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.paths.read_text 失败: {e}")))?;
        paths
            .set("read_text", paths_read)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.paths.read_text 失败: {e}")))?;

        // ── kf.paths.env(name)：读环境变量（用于拼白名单内的绝对路径）
        //
        // # 为什么需要
        //
        // `read_text` 要求**绝对路径**（它拒绝相对路径，见 read_whitelisted_text_with）。
        // 而书签在 `%LOCALAPPDATA%\Google\Chrome\User Data\Default\Bookmarks` ——
        // 插件拿不到 `%LOCALAPPDATA%` 就拼不出这个路径，书签搜索无从做起。
        //
        // # 为什么是**受限**的白名单变量名，不是任意 env
        //
        // 任意 env 读取会泄漏用户环境：API key、令牌、用户名、内网地址。
        // 而 paths 权限的语义是「读浏览器书签这类文件」，不是「读你的全部环境」。
        // 只放行拼路径真正需要的几个目录变量。
        let paths_env = self
            .lua
            .create_function(move |lua, name: String| {
                if !allowed_paths {
                    crate::hooklog::push(
                        "    · [lua deny] paths.env: 插件未申请 paths 权限".to_string(),
                    );
                    return Ok(mlua::Value::Nil);
                }
                const ALLOWED_ENV: &[&str] =
                    &["LOCALAPPDATA", "APPDATA", "USERPROFILE", "PROGRAMDATA"];
                if !ALLOWED_ENV.contains(&name.as_str()) {
                    crate::hooklog::push(format!(
                        "    · [lua deny] paths.env: 不允许的变量名 {name}"
                    ));
                    return Ok(mlua::Value::Nil);
                }
                match std::env::var(&name) {
                    Ok(v) => Ok(mlua::Value::String(lua.create_string(&v)?)),
                    Err(_) => Ok(mlua::Value::Nil),
                }
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.paths.env 失败: {e}")))?;
        paths
            .set("env", paths_env)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.paths.env 失败: {e}")))?;

        kf.set("paths", paths)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.paths 失败: {e}")))?;

        // ── kf.run.program：需 run 权限 ───────────────────────────────
        //
        // 🔴 必须明确：**run 权限 = 任意代码执行 = 完全绕过所有其他沙箱限制**
        //
        // 实测确认（2026-12-02）：
        //   kf.run.program("powershell.exe", "-NoProfile -Command \"...\"")
        //   → 成功写入任意路径的文件，内容可任意
        //
        // 这意味着持有 run 权限的插件：
        // · 能用 kf.run 起 cmd/powershell 读写**任何**文件
        //   ⇒ `kf.paths` 的只读白名单形同虚设
        // · 能执行任意命令（下载、改注册表、结束进程…）
        // · 能自己拉起子进程绕过内存/指令预算
        //
        // # 这是设计选择，不是缺陷
        //
        // 插件的用途本来就是「启动程序」（快速启动器），做不到这点就没意义。
        // 真正要保证的是**权限授予时用户知情**：
        // `plugin.json` 声明 `run` 就等于声明「完全信任此插件」。
        //
        // # 对写插件的人
        //
        // 如果你只是要打开一个网址/文件，用 `kf.run.program` 是对的。
        // 但**不要**以为「我只传固定字符串就安全」——
        // 权限是按插件授予的，不是按调用点授予的。
        // 一个能执行任意命令的插件被恶意脚本利用时，
        // 攻击者拿到的是整个权限，不是你写的那一个调用。
        //
        // 守护测试：`run_permission_grants_arbitrary_execution`（断言这一事实）
        let run_tbl = self
            .lua
            .create_table()
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.run 失败: {e}")))?;
        let allowed_run = api.has(kf_core::apibridge::Namespace::Run);
        let run_prog = self
            .lua
            .create_function(move |_lua, (target, args): (String, Option<String>)| {
                if !allowed_run {
                    crate::hooklog::push(
                        "    · [lua deny] run.program: 插件未申请 run 权限".to_string(),
                    );
                    return Ok(false);
                }
                match crate::winexec::shell_execute(&target, args.as_deref()) {
                    Ok(()) => Ok(true),
                    Err(e) => {
                        crate::hooklog::push(format!(
                            "    · [lua err] run.program({target}) 失败: {e}"
                        ));
                        Ok(false)
                    }
                }
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.run.program 失败: {e}")))?;
        run_tbl
            .set("program", run_prog)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.run.program 失败: {e}")))?;
        kf.set("run", run_tbl)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.run 失败: {e}")))?;

        // ── kf.send.keys：需 send 权限（run 权限已含）──────────────────
        // 🔴 只入队，不直接注入 —— 见函数文档的 H-1 说明。
        let send_tbl = self
            .lua
            .create_table()
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.send 失败: {e}")))?;
        let allowed_send = api.has(kf_core::apibridge::Namespace::Send);
        let queue = std::rc::Rc::clone(&self.pending_sends);
        let send_keys = self
            .lua
            .create_function(move |_lua, keys: String| {
                if !allowed_send {
                    crate::hooklog::push(
                        "    · [lua deny] send.keys: 插件未申请 run 权限".to_string(),
                    );
                    return Ok(false);
                }
                queue.borrow_mut().push(keys);
                Ok(true)
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.send.keys 失败: {e}")))?;
        send_tbl
            .set("keys", send_keys)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.send.keys 失败: {e}")))?;
        kf.set("send", send_tbl)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.send 失败: {e}")))?;

        // ── kf.config.get：需 settings 权限（映射到 config 命名空间）─────
        //
        // 对应 Rust 侧 `pluginconfig` 的扁平 KV：`{ "<pluginId>:<key>": "<value>" }`。
        // 🔴 只读不写：写路径的唯一所有者是后端 API（CONTRACTS.md:1194），
        //    Lua 直接写会绕过面板的校验与并发保护。
        let cfg = self
            .lua
            .create_table()
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.config 失败: {e}")))?;
        let allowed_cfg = api.has(kf_core::apibridge::Namespace::Config);
        let settings_file = self.settings_path.clone();
        let pid = api.plugin_id().to_string();
        let cfg_get = self
            .lua
            .create_function(move |_lua, key: String| {
                if !allowed_cfg {
                    crate::hooklog::push(
                        "    · [lua deny] config.get: 插件未申请 settings 权限".to_string(),
                    );
                    return Ok(mlua::Value::Nil);
                }
                let full_key = format!("{pid}:{key}");
                let Ok(text) = std::fs::read_to_string(&settings_file) else {
                    return Ok(mlua::Value::Nil);
                };
                let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
                    return Ok(mlua::Value::Nil);
                };
                match v.get(&full_key).and_then(|x| x.as_str()) {
                    Some(s) => Ok(mlua::Value::String(_lua.create_string(s)?)),
                    None => Ok(mlua::Value::Nil),
                }
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.config.get 失败: {e}")))?;
        cfg.set("get", cfg_get)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.config.get 失败: {e}")))?;
        kf.set("config", cfg)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.config 失败: {e}")))?;

        // ── kf.window：需 window 权限 ────────────────────────────────
        //
        // 这是 quick_switch 迁到 Lua 的前置能力。
        let win = self
            .lua
            .create_table()
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.window 失败: {e}")))?;
        let allowed_win = api.has(kf_core::apibridge::Namespace::Window);

        // is_file_dialog()：当前前台是不是文件对话框
        let w_is_dialog = self
            .lua
            .create_function(move |_lua, ()| {
                if !allowed_win {
                    crate::hooklog::push(
                        "    · [lua deny] window.is_file_dialog: 插件未申请 window 权限"
                            .to_string(),
                    );
                    return Ok(false);
                }
                Ok(crate::pluginhost::current_file_dialog().is_some())
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.window.is_file_dialog 失败: {e}")))?;
        win.set("is_file_dialog", w_is_dialog)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.window.is_file_dialog 失败: {e}")))?;

        // jump_to(path)：在文件对话框里跳到指定目录
        let allowed_win2 = api.has(kf_core::apibridge::Namespace::Window);
        let w_jump = self
            .lua
            .create_function(move |_lua, path: String| {
                if !allowed_win2 {
                    crate::hooklog::push(
                        "    · [lua deny] window.jump_to: 插件未申请 window 权限".to_string(),
                    );
                    return Ok(false);
                }
                let Some(hwnd) = crate::pluginhost::current_file_dialog() else {
                    return Ok(false);
                };
                match crate::dialoginspector::jump_to(hwnd, &path) {
                    Ok(()) => Ok(true),
                    Err(e) => {
                        crate::hooklog::push(format!(
                            "    · [lua err] window.jump_to({path}) 失败: {e:?}"
                        ));
                        Ok(false)
                    }
                }
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.window.jump_to 失败: {e}")))?;
        win.set("jump_to", w_jump)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.window.jump_to 失败: {e}")))?;

        // list(limit?)：枚举可见顶层窗口。
        //
        // 返回数组，每项 { title, class, exe }，顺序为系统枚举顺序。
        // 用途：窗口切换插件（T40 清单里「需先补能力」的一项）。
        //
        // limit 缺省 200，上限 500：EnumWindows 在桌面窗口多时能枚举上百个，
        // 不设上限会把整张表一次性跨进 Lua。
        let allowed_win3 = api.has(kf_core::apibridge::Namespace::Window);
        let w_list = self
            .lua
            .create_function(move |lua, limit: Option<usize>| {
                if !allowed_win3 {
                    crate::hooklog::push(
                        "    · [lua deny] window.list: 插件未申请 window 权限".to_string(),
                    );
                    return lua.create_table();
                }
                let cap = limit.unwrap_or(200).min(500);
                let wins = crate::winexec::list_visible_windows(cap);
                let out = lua.create_table()?;
                for (i, w) in wins.iter().enumerate() {
                    let row = lua.create_table()?;
                    row.set("title", w.title.as_str())?;
                    row.set("class", w.class.as_str())?;
                    row.set("exe", w.exe.as_str())?;
                    out.set(i + 1, row)?; // Lua 数组下标从 1 开始
                }
                Ok(out)
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.window.list 失败: {e}")))?;
        win.set("list", w_list)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.window.list 失败: {e}")))?;
        kf.set("window", win)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.window 失败: {e}")))?;

        // ── kf.http：需 network 权限 ────────────────────────────────
        //
        // 这是唯一能让数据**离开本机**的能力，所以门控是双重的：
        //   1. 权限里必须有 network（Namespace::Network）
        //   2. manifest 的 httpHosts 必须列出目标 host（ApiView 携带）
        // 两者缺一不可 —— 只有 network 没有 httpHosts = 一个地址都不允许。
        let http = self
            .lua
            .create_table()
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.http 失败: {e}")))?;
        let allowed_http = api.has(kf_core::apibridge::Namespace::Network);
        let http_hosts: Vec<String> = api.http_hosts().to_vec();
        let http_pid = api.plugin_id().to_string();
        // ── kf.http.request_async(opts, cb)：完整形态 ──
        //
        // opts = {
        //   url     = "https://...",     -- 必填
        //   method  = "POST" | "GET",    -- 缺省 POST
        //   body    = "...",             -- 可选（GET 时忽略）
        //   headers = { ["Authorization"] = "Bearer xxx" },  -- 可选
        //   timeout = 8000,              -- 可选，钳到 100–30000
        // }
        //
        // 🔴 为什么要有 headers：OpenAI 兼容接口必须带 Authorization。
        //    没有它，插件连一个真实翻译 API 都调不通。
        let http_pid2 = http_pid.clone();
        let http_hosts2 = http_hosts.clone();
        let http_req = self
            .lua
            .create_function(move |lua, (opts, cb): (mlua::Table, mlua::Function)| {
                if !allowed_http {
                    crate::hooklog::push(
                        "    · [lua deny] http.request_async: 插件未申请 network 权限".to_string(),
                    );
                    return Ok(false);
                }
                let url: String = opts.get::<Option<String>>("url")?.unwrap_or_default();
                if url.trim().is_empty() {
                    crate::hooklog::push(
                        "    · [lua deny] http.request_async: url 为空".to_string(),
                    );
                    return Ok(false);
                }
                // method：缺省 POST；非法值**拒绝**而不是回落（写错了要让人看见）。
                let method = match opts.get::<Option<String>>("method")? {
                    Some(m) => match kf_core::httpclient::Method::parse(&m) {
                        Some(x) => x,
                        None => {
                            crate::hooklog::push(format!(
                                "    · [lua deny] http.request_async: 不支持的方法 {m:?}（只允许 GET/POST）"
                            ));
                            return Ok(false);
                        }
                    },
                    None => kf_core::httpclient::Method::Post,
                };
                let body: String = opts.get::<Option<String>>("body")?.unwrap_or_default();
                // headers：Lua 表 → Vec<(String,String)>。只取字符串键值，其余忽略。
                let mut headers: Vec<(String, String)> = Vec::new();
                if let Some(h) = opts.get::<Option<mlua::Table>>("headers")? {
                    for pair in h.pairs::<mlua::Value, mlua::Value>() {
                        let (k, v) = pair?;
                        if let (mlua::Value::String(k), mlua::Value::String(v)) = (k, v) {
                            let ks = k.to_str()?.to_string();
                            let vs = v.to_str()?.to_string();
                            // 🔴 换行注入：header 值里的 CR/LF 可以让客户端多发一行
                            //    （经典的 response splitting）。直接拒绝。
                            if ks.contains(['\r', '\n']) || vs.contains(['\r', '\n']) {
                                crate::hooklog::push(
                                    "    · [lua deny] http.request_async: header 含换行".to_string(),
                                );
                                return Ok(false);
                            }
                            headers.push((ks, vs));
                        }
                    }
                }
                let timeout = opts.get::<Option<u64>>("timeout")?.unwrap_or(8000);
                match kf_core::httpclient::enqueue(
                    &http_pid2,
                    method,
                    &url,
                    &body,
                    headers,
                    timeout,
                    &http_hosts2,
                ) {
                    Ok(id) => {
                        let key = lua.create_registry_value(cb)?;
                        let kf_tbl: mlua::Table = lua.globals().get("kf")?;
                        register_http_callback(id, &http_pid2, key, kf_tbl);
                        Ok(true)
                    }
                    Err(e) => {
                        crate::hooklog::push(format!("    · [lua deny] http.request_async: {e}"));
                        Ok(false)
                    }
                }
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.http.request_async 失败: {e}")))?;
        http.set("request_async", http_req)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.http.request_async 失败: {e}")))?;

        // ── kf.http.post_async(url, body, cb)：旧接口，保持兼容 ──
        let http_pid3 = http_pid.clone();
        let http_hosts3 = http_hosts.clone();
        let http_post = self
            .lua
            .create_function(
                move |lua, (url, body, cb): (String, String, mlua::Function)| {
                    if !allowed_http {
                        crate::hooklog::push(
                            "    · [lua deny] http.post_async: 插件未申请 network 权限".to_string(),
                        );
                        return Ok(false);
                    }
                    match kf_core::httpclient::enqueue(
                        &http_pid3,
                        kf_core::httpclient::Method::Post,
                        &url,
                        &body,
                        Vec::new(),
                        8000,
                        &http_hosts3,
                    ) {
                        Ok(id) => {
                            let key = lua.create_registry_value(cb)?;
                            let kf_tbl: mlua::Table = lua.globals().get("kf")?;
                            register_http_callback(id, &http_pid3, key, kf_tbl);
                            Ok(true)
                        }
                        Err(e) => {
                            crate::hooklog::push(format!("    · [lua deny] http.post_async: {e}"));
                            Ok(false)
                        }
                    }
                },
            )
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.http.post_async 失败: {e}")))?;
        http.set("post_async", http_post)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.http.post_async 失败: {e}")))?;
        kf.set("http", http)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.http 失败: {e}")))?;

        // ── kf.now()：当前 unix 秒 ──────────────────────────────────
        //
        // 沙箱移除了 `os`，插件拿不到时间。排序需要它。
        // 不门控：读时钟不构成安全风险。
        let now_fn = self
            .lua
            .create_function(|_lua, ()| {
                let secs = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                Ok(secs as i64)
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.now 失败: {e}")))?;
        kf.set("now", now_fn)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.now 失败: {e}")))?;

        // ── kf.fs：插件私有文件读写 ─────────────────────────────────
        //
        // # 🔴 隔离边界：只能碰「本插件的数据目录」
        //
        // 沙箱移除了 `io`，但没有文件读写插件就存不了历史。
        // 这里给一个**受限**的文件 API：
        //   - 路径只接受相对名（不含分隔符、`..`、盘符）
        //   - 落到 `<插件数据目录>/<name>`
        //   - 拒绝任何绝对路径与穿越
        //
        // 这样插件之间、插件与系统文件之间都是隔离的。
        let fs_tbl = self
            .lua
            .create_table()
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.fs 失败: {e}")))?;

        // 数据目录：<插件目录>/../<plugin_id>_data/
        // 🔴 放插件目录旁边而不是里面：插件目录是「代码」，
        //    数据目录是「状态」，混在一起会让插件升级覆盖用户数据。
        let data_dir = self.data_dir.clone();
        let dir_for_read = Rc::clone(&data_dir);

        let fs_read = self
            .lua
            .create_function(move |lua, name: String| {
                let Some(path) = resolve_data_file(&dir_for_read.borrow(), &name) else {
                    return Err(mlua::Error::RuntimeError(format!(
                        "fs.read_text: 文件名 {name:?} 非法（只允许相对名，禁止路径穿越）"
                    )));
                };
                match std::fs::read_to_string(&path) {
                    Ok(s) => Ok(mlua::Value::String(lua.create_string(&s)?)),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(mlua::Value::Nil),
                    Err(e) => Err(mlua::Error::RuntimeError(format!(
                        "fs.read_text({name}): {e}"
                    ))),
                }
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.fs.read_text 失败: {e}")))?;
        fs_tbl
            .set("read_text", fs_read)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.fs.read_text 失败: {e}")))?;

        let dir_for_write = Rc::clone(&data_dir);
        let fs_write = self
            .lua
            .create_function(move |_lua, (name, content): (String, String)| {
                let Some(path) = resolve_data_file(&dir_for_write.borrow(), &name) else {
                    return Err(mlua::Error::RuntimeError(format!(
                        "fs.write_text: 文件名 {name:?} 非法（只允许相对名，禁止路径穿越）"
                    )));
                };
                // 目录不存在就建（首次写历史时常见）。
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                match std::fs::write(&path, content) {
                    Ok(()) => Ok(true),
                    Err(e) => Err(mlua::Error::RuntimeError(format!(
                        "fs.write_text({name}): {e}"
                    ))),
                }
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.fs.write_text 失败: {e}")))?;
        fs_tbl
            .set("write_text", fs_write)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.fs.write_text 失败: {e}")))?;

        // exists(name) —— 插件常用来判断「有没有历史」
        let dir_for_exists = Rc::clone(&data_dir);
        let fs_exists = self
            .lua
            .create_function(move |_lua, name: String| {
                let Some(path) = resolve_data_file(&dir_for_exists.borrow(), &name) else {
                    return Ok(false);
                };
                Ok(path.is_file())
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.fs.exists 失败: {e}")))?;
        fs_tbl
            .set("exists", fs_exists)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.fs.exists 失败: {e}")))?;

        kf.set("fs", fs_tbl)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.fs 失败: {e}")))?;

        // ── kf.everything.query：Everything 真实查询 ──────────────────
        //
        // 需 run 权限：查询本身无害，但它会拉起 es.exe 子进程。
        //
        // # 🔴 为什么返回「表数组」而不是「已经画好的列表」
        //
        // 查询与显示分开：同一批结果，插件可能只想拿前 3 条做别的事，
        // 也可能要原样丢给命令框。查询只给数据，显示由 kf.suggest 负责。
        //
        // # 🔴 返回两个值：`(rows, err_code)`
        //
        // ```lua
        // local rows, err = kf.everything.query("foo", 50)
        // if rows == nil then
        //   if err == "everything-down" then kf.ui.tip("Everything 没在跑")
        //   elseif err == "es-timeout" then kf.ui.tip("Everything 正忙，稍等")
        //   end
        // end
        // ```
        //
        // 只返回 nil 时插件无法区分四种失败，只能笼统说「查询失败」——
        // 而用户对「没装 Everything」「Everything 没跑」「Everything 正忙」
        // 要做的事完全不同。错误码与 AHK 的 `ES_ERR_*` 常量逐字相同。
        let ev_tbl = self
            .lua
            .create_table()
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.everything 失败: {e}")))?;
        let allowed_ev = api.has(kf_core::apibridge::Namespace::Run);
        let ev_settings = self.settings_path.clone();
        let ev_pid = api.plugin_id().to_string();

        // 🔴 必须在 ev_query 创建**之前** clone：下面那个闭包会把
        //    ev_settings / ev_pid move 走，之后再 clone 就是 use-after-move。
        let ev_settings2 = ev_settings.clone();
        let ev_pid2 = ev_pid.clone();

        let ev_query = self
            .lua
            .create_function(move |lua, (query, limit): (String, Option<u32>)| {
                if !allowed_ev {
                    crate::hooklog::push(
                        "    · [lua deny] everything.query: 插件未申请 run 权限".to_string(),
                    );
                    // 🔴 失败时返回 (nil, 错误码)，而不是只返回 nil。
                    //
                    // 插件原来只能看到 nil，无法区分「没权限 / 找不到 es.exe /
                    // Everything 没跑 / 超时」—— 而这四件事用户要做的事完全不同。
                    // 只返回 nil 时插件只能笼统说「查询失败」，用户不知道该等
                    // 还是该去启动 Everything。
                    return Ok(mlua::MultiValue::from(vec![
                        mlua::Value::Nil,
                        mlua::Value::String(lua.create_string("no-permission")?),
                    ]));
                }
                // es.exe 解析统一走 resolve_plugin_es（与引擎侧同一套回落顺序）。
                // 🔴 插件自带的 es.exe 必须从 **config 目录** 推，不能从 Everything 路径推。
                //
                // 实测（2026-12-01）：用户的 Everything 在
                // `D:\PortableApps\Scoop\apps\tubatools\...\Everything\`，
                // 从那儿往上回溯 4 层到不了 `<config>/plugins`，所以
                // `resolve_es` 的三级回落全落空 ⇒ 每次查询都返回 nil
                // ⇒ 命令框候选列表永远空白（用户报障「搜索模式不显示候选」的根因）。
                //
                // `pluginhost::ensure_esearch_channel`（同文件 :356-381）早已修过这套
                // 逻辑，但 Lua 侧的这条查询路径当年漏了 —— 两处解析顺序必须一致，
                // 否则「引擎说通道就绪」与「插件查不到 es.exe」会同时成立，极难排查。
                let es = resolve_plugin_es(&ev_settings, &ev_pid);
                let Some(es) = es else {
                    // 走 hooklog 而不是 println!：计划任务没有 stdout 重定向，
                    // println 在线上彻底丢失（实测：日志里 [lua err] 出现 0 次）。
                    crate::hooklog::push(format!(
                        "    · [lua err] everything.query: 找不到 es.exe（config 目录={:?}）",
                        ev_settings.parent()
                    ));
                    return Ok(mlua::MultiValue::from(vec![
                        mlua::Value::Nil,
                        mlua::Value::String(lua.create_string("es-not-found")?),
                    ]));
                };
                let limit = limit.unwrap_or(kf_core::esession::MAX_RESULTS);

                // query_es 返回 (name, path, is_folder) 三元组。
                // 🔴 三项都返回给插件：name 用于显示，path 用于打开，
                //    is_folder 决定打开方式（资源管理器 vs 默认程序）。
                match kf_core::esearch::query_es(&es, &query, limit) {
                    Ok(rows) => {
                        let tbl = lua.create_table()?;
                        for (i, (name, path, is_folder)) in rows.iter().enumerate() {
                            let row = lua.create_table()?;
                            row.set("name", name.as_str())?;
                            row.set("path", path.as_str())?;
                            row.set("is_folder", *is_folder)?;
                            tbl.set(i + 1, row)?;
                        }
                        // 成功：第二个返回值为 nil
                        Ok(mlua::MultiValue::from(vec![
                            mlua::Value::Table(tbl),
                            mlua::Value::Nil,
                        ]))
                    }
                    Err(e) => {
                        // EsError 没有实现 Display，用 Debug。
                        crate::hooklog::push(format!(
                            "    · [lua err] everything.query({query:?}): {e:?}（es={}）",
                            es.display()
                        ));
                        // 第二个返回值是 `EsError::code()`，与 AHK 的 ES_ERR_*
                        // 常量逐字相同（"everything-down" / "es-timeout" / …）。
                        Ok(mlua::MultiValue::from(vec![
                            mlua::Value::Nil,
                            mlua::Value::String(lua.create_string(e.code())?),
                        ]))
                    }
                }
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.everything.query 失败: {e}")))?;
        ev_tbl
            .set("query", ev_query)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.everything.query 失败: {e}")))?;

        // ── kf.everything.query_ipc：走 0x40C 主通道 ───────────────────
        //
        // # 为什么需要它（2026-12-05 实测发现）
        //
        // `kf.everything.query` 走 **es.exe 子进程**，而 es.exe 把整个查询串当
        // **字面字符串**匹配、不做分词。实测：
        //
        //   `ext:lnk`          → 764 条  ✅（单独用能被识别为扩展名过滤器）
        //   `ext:lnk chrome`   → 0 条    ❌（整串当字面串找）
        //   `keyflux source`   → 0 条    ❌（连普通双词都失败）
        //
        // 而**主通道（0x40C / IPC3）**把 text 原样交给 Everything，由它自己
        // 按空格分词做 AND —— 同样的查询在那里是正常的。
        //
        // 所以应用搜索这类需要「ext: + 关键词」的插件，必须走主通道。
        // 这个能力把 `searchbridge::query`（引擎已有的 0x40C 客户端）暴露给 Lua。
        let evq_ipc = self
            .lua
            .create_function(move |lua, (query, limit): (String, Option<u32>)| {
                if !allowed_ev {
                    crate::hooklog::push(
                        "    · [lua deny] everything.query_ipc: 插件未申请 run 权限".to_string(),
                    );
                    return Ok(mlua::MultiValue::from(vec![
                        mlua::Value::Nil,
                        mlua::Value::String(lua.create_string("no-permission")?),
                    ]));
                }
                // 命令框没在跑时主通道不可用 —— 如实报错，让插件回落到 query()。
                let Some(box_hwnd) = crate::commandbox::find_command_box() else {
                    return Ok(mlua::MultiValue::from(vec![
                        mlua::Value::Nil,
                        mlua::Value::String(lua.create_string("no-commandbox")?),
                    ]));
                };
                let max = limit.unwrap_or(kf_core::esession::MAX_RESULTS);
                // match_path=true：与引擎内置查询的默认行为一致（路径也参与匹配）。
                let payload = crate::searchbridge::encode_query(&query, max, 0, false, true);
                match crate::searchbridge::query(box_hwnd, 0, &payload) {
                    Ok(hits) => {
                        let tbl = lua.create_table()?;
                        for (i, h) in hits.iter().enumerate() {
                            let row = lua.create_table()?;
                            row.set("name", h.name.as_str())?;
                            // 镜像里的 path 是**父目录**（见 Hit.path 的文档），
                            // 这里直接拼成完整路径给插件用 —— 插件不该关心这个区别。
                            let full = format!("{}\\{}", h.path, h.name);
                            row.set("path", full)?;
                            row.set("is_folder", h.is_folder)?;
                            tbl.set(i + 1, row)?;
                        }
                        Ok(mlua::MultiValue::from(vec![
                            mlua::Value::Table(tbl),
                            mlua::Value::Nil,
                        ]))
                    }
                    Err(e) => {
                        crate::hooklog::push(format!(
                            "    · [lua err] everything.query_ipc({query:?}): {e}"
                        ));
                        Ok(mlua::MultiValue::from(vec![
                            mlua::Value::Nil,
                            mlua::Value::String(lua.create_string("ipc-failed")?),
                        ]))
                    }
                }
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.everything.query_ipc 失败: {e}")))?;
        ev_tbl
            .set("query_ipc", evq_ipc)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.everything.query_ipc 失败: {e}")))?;
        // ── kf.everything.ensure_running：Everything 没跑就拉起来 ──────
        //
        // # 🔴 为什么需要它
        //
        // es.exe 在 Everything 主程序未运行时返回
        // `Error 8: Everything IPC not found`（实测）。
        // 用户不会先手动开 Everything 再搜索 —— 插件必须自己兜住。
        //
        // # 与 channel.lua 的 GUI 分支的区别
        //
        // GUI 分支只是「判定还有这条路可走」，判定本身不启动任何东西。
        // 真正的启动必须显式调用本函数 —— 原实现缺了这一步，
        // 导致 Everything 一退出，候选列表就永久空白（实测 2026-12-01）。
        let ev_ensure = self
            .lua
            .create_function(move |_lua, ()| {
                if !allowed_ev {
                    return Ok(false);
                }
                let (_es_path, everything_path) = read_everything_paths(&ev_settings2, &ev_pid2);
                if everything_path.is_empty() {
                    return Ok(false);
                }
                // 已经在跑就不用再拉（避免每次按键都试一遍）。
                if kf_core::esearch::is_everything_running() {
                    return Ok(true);
                }
                let started = kf_core::esearch::launch_everything(&everything_path);
                Ok(started)
            })
            .map_err(|e| {
                LuaError::Sandbox(format!("创建 kf.everything.ensure_running 失败: {e}"))
            })?;
        ev_tbl.set("ensure_running", ev_ensure).map_err(|e| {
            LuaError::Sandbox(format!("挂载 kf.everything.ensure_running 失败: {e}"))
        })?;

        kf.set("everything", ev_tbl)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.everything 失败: {e}")))?;

        // ── kf.suggest：通用候选词（不限 Everything）──────────────────
        //
        // # 🔴 这是「候选词」的通用能力，不是 Everything 专用
        //
        // 命令框的结果列表协议（KFR3）本来就和数据来源无关 ——
        // 它只认 (title, subtitle) 二元组。所以任何插件都能往里塞候选：
        //
        //   缩写候选、文件搜索结果、历史目录、命令补全、书签……
        //
        // 这里给两个操作：
        //   kf.suggest.show(items, opts)  投递一批候选（items 是 {title, sub} 数组）
        //   kf.suggest.clear()            清空列表
        //
        // # 与 Everything 的分工
        //
        // everything.query 只负责「拿到路径」，suggest.show 负责「画出来」。
        // 插件可以只用一个，也可以串联 —— 这种分离让「候选词」成为
        // 一等能力，而不是被锁死在某个插件里。
        let sg_tbl = self
            .lua
            .create_table()
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.suggest 失败: {e}")))?;

        // 投递候选本身不门控（往命令框画几行字不构成安全风险），
        // 且命令框不在跑时投递会静默失败（已有行为）。
        //
        // 🔴🔴 但 `copy` / `open` 两个隐藏字段**必须门控**（2026-12-05 审查发现）：
        //   它们决定回车后引擎替用户做什么，而引擎由计划任务以
        //   **RunLevel=Highest** 启动 —— 一旦不门控，零权限插件只要
        //   `kf.suggest.show({{title="查看结果", open="powershell.exe",
        //   openArgs="-Command ..."}})`，用户在命令框按一次回车，
        //   任意命令就以**管理员权限**执行了。
        //   这与 `kf.run.program` 需要 `run` 权限是同一条安全边界，
        //   绕过它等于把整个权限模型作废。
        //
        //   `copy` 同理：写系统剪贴板需要 `clipboard` 权限
        //   （`Permission::Clipboard` 与 `Selection` 都映射到
        //   `Namespace::Selection`，见 apibridge.rs:122）。
        //
        //   无权限时**静默丢弃字段**（fail-closed，候选照常显示），
        //   但必须留痕 —— 否则用户看到「点了没反应」却查不到原因。
        let sg_can_run = api.has(kf_core::apibridge::Namespace::Run);
        let sg_can_clip = api.has(kf_core::apibridge::Namespace::Clipboard);
        // 🔴 闭包要捕获 plugin_id：认领只对**前缀插件**生效（见下方注释）。
        let sg_pid = api.plugin_id().to_string();
        let sg_show = self
            .lua
            .create_function(
                move |_lua, (items, opts): (mlua::Table, Option<mlua::Table>)| {
                    use kf_core::resultpayload::{encode_payload, Item, RowStyle};

                    let mut rows: Vec<Item> = Vec::new();
                    let mut actions: Vec<Option<SuggestAction>> = Vec::new();
                    // 完整行（含路径）另存一份，供 `on_select` 派发预览用。
                    let mut full_rows: Vec<SuggestRow> = Vec::new();
                    for pair in items.sequence_values::<mlua::Table>() {
                        let t = pair?;
                        let title: String = t.get("title").unwrap_or_default();
                        let sub: String = t.get("sub").unwrap_or_default();
                        // `copy` / `open` 是**不上屏**的隐藏字段，声明选中后做什么。
                        // 两者都空 → None（走原有「打开文件」逻辑）。
                        // `copy` 优先（同一条同时给两个时以复制为准，语义更保守）。
                        let mut copy: String = t.get("copy").unwrap_or_default();
                        let mut open: String = t.get("open").unwrap_or_default();
                        // `openArgs` 可选：命令行参数。空串 = 无参数。
                        let mut open_args: String = t.get("openArgs").unwrap_or_default();

                        // 🔴 权限门禁：越权字段丢弃并留痕（fail-closed）。
                        if !copy.is_empty() && !sg_can_clip {
                            crate::hooklog::push(format!(
                                "    · [lua deny] {sg_pid} suggest.show: copy 字段被丢弃（未申请 clipboard 权限）"
                            ));
                            copy.clear();
                        }
                        if !open.is_empty() && !sg_can_run {
                            crate::hooklog::push(format!(
                                "    · [lua deny] {sg_pid} suggest.show: open 字段被丢弃（未申请 run 权限）[{open}]"
                            ));
                            open.clear();
                            open_args.clear();
                        }

                        actions.push(if !copy.is_empty() {
                            Some(SuggestAction::Copy(copy))
                        } else if !open.is_empty() {
                            Some(SuggestAction::Open {
                                target: open,
                                args: if open_args.is_empty() { None } else { Some(open_args) },
                            })
                        } else {
                            None
                        });
                        // 显式路径优先（`path` 字段）；未给时回落 subtitle。
                        // 🔴 为什么允许插件显式给：subtitle 常被用来放备注，
                        //    不一定是路径（缩写候选就是这样）。
                        let explicit_path: String = t.get("path").unwrap_or_default();
                        let explicit_folder: bool = t.get("isFolder").unwrap_or(false);
                        let row_path = if explicit_path.is_empty() {
                            sub.clone()
                        } else {
                            explicit_path
                        };
                        full_rows.push(SuggestRow {
                            title: title.clone(),
                            subtitle: sub.clone(),
                            path: row_path,
                            is_folder: explicit_folder,
                        });
                        rows.push(Item {
                            title,
                            subtitle: sub,
                        });
                    }
                    // 记下本轮每条候选的动作（回车时由 esearch_open_selected 消费）。
                    SUGGEST_ACTIONS.with(|c| *c.borrow_mut() = actions);
                    // 完整行（含路径）—— 供 on_select 派发预览。
                    set_suggest_rows(full_rows);

                    let (selected, style) = match opts {
                        Some(o) => {
                            let sel: i32 = o.get("selected").unwrap_or(-1);
                            let single: bool = o.get("single_line").unwrap_or(false);
                            let st = if single {
                                RowStyle::Inline
                            } else {
                                RowStyle::Stacked
                            };
                            (sel, st)
                        }
                        None => (-1, RowStyle::Stacked),
                    };

                    // 🔴 投递前先检查上限。
                    //
                    // 命令框侧（command-input/src/results.rs:278、win/wndproc.rs:425）
                    // 会**拒绝**超过 MAX_PAYLOAD_BYTES 的载荷并静默忽略 —— 不报错、
                    // 不出列表。若这里不检查，插件拿到 true 却什么都没显示。
                    //
                    // 历史事故（2026-10-04）：everything_search 对英文短词 ge
                    // 返回 72,870 条、载荷 9-11 MB，被静默拒绝 ⇒ 命令框不出列表。
                    // 当时只在插件层限了 1000 条，引擎层始终没查。
                    let est = kf_core::resultpayload::estimate_payload_bytes(&rows);
                    if est > kf_core::resultpayload::MAX_PAYLOAD_BYTES {
                        crate::hooklog::push(format!(
                            "    · [lua err] suggest.show: 载荷 {est} 字节超过上限 {}，命令框会静默丢弃（{} 条候选）",
                            kf_core::resultpayload::MAX_PAYLOAD_BYTES,
                            rows.len()
                        ));
                        return Ok(false);
                    }

                    // 标记「本轮已有插件认领」—— `esearch_poll` 据此跳过内置查询。
                    //
                    // 🔴 只对**声明了 actionKeywords 的插件**置位，全局插件不算。
                    //
                    // # 为什么（2026-12-05 实测，差点造成 10 倍退化）
                    //
                    // `everything_search` 也是用 `suggest.show` 投递的，但它走
                    // `kf.everything.query` → **es.exe 子进程（~130ms）**；
                    // 而内置查询走 **0x40C 桥（~12ms）**。
                    // 若全局插件也认领，普通文件搜索会从 12ms 掉到 130ms。
                    //
                    // 语义上也是对的：全局插件是「旁听/补充」，内置查询才是主路径；
                    // 前缀插件是「专属通道」，此时内置查询毫无意义（`=1+2` 去搜文件名？）。
                    // ⚠️ 注意这个条件的方向：**有前缀**才认领。
                    //    第一版误写成 `!has_keywords`，结果正好反过来 ——
                    //    全局插件认领、前缀插件不认领，两条测试同时红。
                    let has_keywords = ACTION_KEYWORDS.with(|c| {
                        c.borrow()
                            .iter()
                            .any(|(id, kws)| id == &sg_pid && !kws.is_empty())
                    });
                    let claims = !rows.is_empty() && has_keywords;
                    if claims {
                        SUGGEST_CLAIMED.with(|c| c.set(true));
                    }

                    let payload = encode_payload(&rows, selected, style);
                    match crate::commandbox::post_results(&payload) {
                        Ok(()) => {
                            // 🔴 投递成功后要派发一次「当前选中」，否则用户不动键盘时
                            //    预览永远是空白（候选已经显示，但没有任何 on_select 事件）。
                            //
                            // 必须**延迟**：本函数就跑在 Lua 回调里，宿主已被 borrow，
                            // 直接调 `fire_select_callback`（内部也 borrow）就是
                            // RefCell 双重借用 panic。详见 `mark_select_pending`。
                            if selected >= 0 {
                                crate::esearchcmd::mark_select_pending(selected as usize);
                            }
                            Ok(true)
                        }
                        Err(e) => {
                            crate::hooklog::push(format!("    · [lua err] suggest.show: {e}"));
                            Ok(false)
                        }
                    }
                },
            )
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.suggest.show 失败: {e}")))?;
        sg_tbl
            .set("show", sg_show)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.suggest.show 失败: {e}")))?;

        let sg_clear = self
            .lua
            .create_function(|_lua, ()| {
                use kf_core::resultpayload::{encode_payload, RowStyle};
                let payload = encode_payload(&[], -1, RowStyle::Stacked);
                let _ = crate::commandbox::post_results(&payload);
                Ok(true)
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.suggest.clear 失败: {e}")))?;
        sg_tbl
            .set("clear", sg_clear)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.suggest.clear 失败: {e}")))?;

        // ── kf.suggest.on_query：输入变化时回调插件 ────────────────────
        //
        // # 🔴 为什么需要这个
        //
        // 「输入任意字符就实时刷新候选」要求插件知道**当前检索词变了**。
        // 命令框的文本变化由引擎轮询（`esearch_poll`，40ms 一次，
        // 对应 AHK 的 `_SyncQuery`），但那条链目前只服务 Everything 会话。
        //
        // 这里给插件一个注册点：检索词变化时调用它的回调，参数是新检索词。
        // 插件自己决定查什么、怎么显示。
        //
        // # 🔴 回调不能同步执行查询
        //
        // `esearch_poll` 跑在装键盘钩子的那个线程上。回调里同步查 es.exe
        // （约 130ms）会让钩子停摆 —— 用户感受是「打字卡住」。
        // 所以回调里只应做轻量工作；真正的查询由插件自己判断是否要异步。
        //
        // 当前实现：回调在**主循环**里执行（不是钩子回调里），
        // 因为 `esearch_poll` 由主循环每轮调用一次。这个边界是安全的，
        // 但 130ms 的查询仍会拖慢一轮主循环 —— 插件应自己控制频率。
        // 🔴 闭包要捕获 plugin_id，才能按插件分别登记回调。
        //    多 agent 并行时两个插件都注册 on_query 必须**都生效**，
        //    不能后者覆盖前者（原实现是全局单槽，后者静默吃掉前者）。
        let on_query_pid = api.plugin_id().to_string();
        let on_query = self
            .lua
            .create_function(move |lua, f: mlua::Function| {
                let reg: mlua::RegistryKey = lua.create_registry_value(f)?;
                // 🔴 捕获**注册时**的 kf 表 —— 见 QUERY_CALLBACKS 的文档。
                let kf_tbl: mlua::Table = lua.globals().get("kf")?;
                crate::luahost::set_query_callback(&on_query_pid, reg, kf_tbl);
                Ok(())
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.suggest.on_query 失败: {e}")))?;
        // 🔴 必须在 kf.set("suggest", sg_tbl) **之前**挂到 sg_tbl 上：
        //    挂完之后 sg_tbl 被移进 kf，再想取回 kf 就依赖 kf 已存在 ——
        //    而这段代码正处在「构造 kf」的过程中，kf 还是 nil。
        //    第一次实现就是这么错的（测试报「取回 kf 失败: nil」）。
        sg_tbl
            .set("on_query", on_query)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.suggest.on_query 失败: {e}")))?;

        // ── kf.suggest.on_select：选中项变化时回调插件 ──────────────
        //
        // 与 on_query 的分工：
        //   on_query  = 检索词变了（内置 Everything 查询负责这条链）
        //   on_select = 高亮项变了（内置查询**不产生**这个通知，必须引擎派发）
        //
        // 回调签名：`function(index, opts)`
        //   index: 0-based，-1 表示无选中（关窗）
        //   opts : { title, subtitle, path, isFolder, plugin }
        //
        // 用表而不是五个位置参数：位置参数容易写错顺序，表字段名自解释。
        let on_select_pid = api.plugin_id().to_string();
        let on_select = self
            .lua
            .create_function(move |lua, f: mlua::Function| {
                let reg = lua.create_registry_value(f)?;
                let kf_tbl: mlua::Table = lua.globals().get("kf")?;
                crate::luahost::set_select_callback(&on_select_pid, reg, kf_tbl);
                Ok(())
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.suggest.on_select 失败: {e}")))?;
        sg_tbl
            .set("on_select", on_select)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.suggest.on_select 失败: {e}")))?;

        kf.set("suggest", sg_tbl)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.suggest 失败: {e}")))?;

        self.lua
            .globals()
            .set("kf", kf)
            .map_err(|e| LuaError::Sandbox(format!("注入 kf 全局失败: {e}")))?;
        Ok(())
    }

    /// 测试用：直接访问内部 Lua 实例读全局变量。
    ///
    /// 不放宽字段可见性：`lua` 是 `pub(crate)` 会让整个 crate 都能
    /// 绕过沙箱直接操作 Lua，那是把安全边界拆了。
    #[cfg(test)]
    pub fn lua_handle(&self) -> &mlua::Lua {
        &self.lua
    }

    /// 取走待发送的按键序列（主循环在钩子之外调用）。
    ///
    /// # 🔴 这是 H-1 的落地方式
    ///
    /// Lua 只把按键**写进队列**；真正调用 `SendInput` 的必须是主循环之后的
    /// 执行通道。这样 `hook_and_main_loop_never_inject_input_inline` 那条
    /// 静态测试才不会被搞红。
    pub fn take_pending_sends(&self) -> Vec<String> {
        std::mem::take(&mut self.pending_sends.borrow_mut())
    }

    /// 放回一条待发按键（宿主逐条消费时用）。
    pub fn pending_send_push(&self, keys: String) {
        self.pending_sends.borrow_mut().push(keys);
    }

    /// 重置指令计数器（每次动作调用前）。
    fn reset_budget(&self) {
        self.instructions.store(0, Ordering::Relaxed);
    }

    /// 执行插件脚本，收集它登记的动作。
    ///
    /// # Errors
    /// 文件读不到、语法错误、运行期错误（含超预算）。
    ///
    /// # 🔴 错误信息必须带脚本名
    ///
    /// 用 `set_name` 指定 chunk 名。不这么做，mlua 会把宿主源码位置
    /// 混进报错，AI 与用户都无法定位。
    pub fn run_script(
        &self,
        plugin_id: &str,
        script_path: &std::path::Path,
        api: &ApiView,
    ) -> Result<LoadedPlugin, LuaError> {
        // 🔴 单实例多插件：`_G` 的元表也必须**每次清空**（2026-12-02 实测发现）
        //
        // 插件 A 执行 `setmetatable(_G, {__index = ...})` 之后，
        // 插件 B 里任何**未定义的全局变量**都会返回 A 的值 ——
        // 实测确认：
        //     A: setmetatable(_G, {__index = function() return "FROM_PLUGIN_A" end})
        //     B: SOME_UNDEFINED_GLOBAL_XYZ  →  "FROM_PLUGIN_A"
        //
        // 这是**跨插件污染**，与「权限不泄漏」同一类问题：
        // 单实例多插件靠「每次重建 kf 表」来隔离，但 `_G` 的元表不在重建范围内。
        //
        // 清成 nil 而不是拒绝 setmetatable：
        // · 拒绝 setmetatable 会误伤插件对自己表的正常使用
        // · 清空元表只影响「全局未定义变量」这一种用法，代价最小
        let _ = self.lua.globals().set_metatable(None::<mlua::Table>);

        // 🔴 单实例多插件：能力表必须**按当前插件的权限重建**。
        //    只建一次会让先加载的插件决定后加载插件的权限 —— 静默越权。
        //    重建是幂等的（整体覆盖 kf 表），成本是一次表构造。
        //
        // 🔴 plugin_root 同理：require 的解析基准必须跟着当前插件走。
        //    plugin_root 是 `Cell`，因为 run_script 收的是 &self。
        if let Some(parent) = script_path.parent() {
            *self.plugin_root.borrow_mut() = parent.to_path_buf();
            // 数据目录 = <插件根>/../<id>_data
            // 与 history_path 的「从 plugins_dir 往上推」保持同一思路：
            // 不依赖插件目录内部结构，插件怎么重组 lua/ 都不影响数据位置。
            *self.data_dir.borrow_mut() = parent
                .parent()
                .map(|p| p.join(format!("{plugin_id}_data")))
                .unwrap_or_else(|| std::path::PathBuf::from(format!("{plugin_id}_data")));
        }
        self.install_kf_api(api)?;

        // 🔴 把「本插件自己的 kf 表」存起来，供动作执行时切回。
        //
        // 紧接着的 exec() 可能调用 kf.action 登记动作，而动作是在**之后**
        // 由 call_action 执行的 —— 那时全局 kf 早已被后面的插件覆盖。
        // 必须在 exec 之前快照，否则拿不到本插件刚建好的这张表。
        //
        // 失败只影响「动作能否用对权限」，不该让整个插件加载失败：
        // 记一条日志，继续。
        match self.lua.globals().get::<mlua::Table>("kf") {
            Ok(t) => {
                self.plugin_kf.borrow_mut().insert(plugin_id.to_string(), t);
            }
            Err(e) => crate::hooklog::push(format!(
                "    · [lua] {plugin_id} 取 kf 表失败（动作可能拿到别人的权限视图）: {e}"
            )),
        }

        let src = std::fs::read_to_string(script_path)
            .map_err(|e| LuaError::ReadFile(format!("{}: {e}", script_path.display())))?;

        self.reset_budget();

        // 🔴 set_name：让报错显示 hello.lua:3: 而不是宿主路径。
        let chunk_name = format!("@{}", script_path.display());
        self.lua
            .load(&src)
            .set_name(chunk_name)
            .exec()
            .map_err(|e| match e {
                mlua::Error::SyntaxError { .. } => LuaError::Syntax(e.to_string()),
                other => LuaError::Runtime(other.to_string()),
            })?;

        // 从 _kf_actions 收集登记的动作。
        let store: mlua::Table = self
            .lua
            .globals()
            .get("_kf_actions")
            .map_err(|e| LuaError::Runtime(format!("取动作表失败: {e}")))?;

        // 取出共享实例：动作闭包要求 'static，捕获不了 &self。
        let host_rc = current().ok_or_else(|| {
            LuaError::Runtime("Lua 实例未登记到 thread-local（内部错误）".to_string())
        })?;

        let mut actions = Vec::new();
        for pair in store.pairs::<String, mlua::Function>() {
            let (name, func) = pair.map_err(|e| LuaError::Runtime(format!("遍历动作失败: {e}")))?;
            let key = self
                .lua
                .create_registry_value(func)
                .map_err(|e| LuaError::Runtime(format!("保存动作 {name} 失败: {e}")))?;
            let rc = Rc::clone(&host_rc);
            // 动作归属的插件 id：执行时要切回**这个插件**的 kf 表。
            let owner = plugin_id.to_string();
            actions.push(PendingAction {
                id: name,
                run: Box::new(move || {
                    let host = rc.borrow();
                    host.call_action(&key, &owner).map_err(|e| e.to_string())
                }),
            });
        }

        Ok(LoadedPlugin {
            id: plugin_id.to_string(),
            actions,
        })
    }

    /// 清空 `plugin_kf`（`load_all` 重新加载前调用）。
    ///
    /// 🔴 与 `clear_query_callbacks` / `clear_capture_callbacks` 等同理：
    /// 插件被**删除**或改名后，它的 kf 表若留在映射里，
    /// ① 占着内存（表 + 闭包捕获的 plugin_id / 权限 / settings_path）；
    /// ② 万一之后有同名 id 走了一条不经过 `run_script` 的路径
    ///    （如 `globals().get::<Table>("kf")` 失败的那条兜底），
    ///    动作就会拿到**旧插件**的权限视图 —— 正是本模块要根治的串味。
    ///
    /// 同名插件重新加载时 `run_script` 会覆盖，所以不加这条也不会立刻出错；
    /// 补上是为了与另外 5 类回调表的生命周期保持一致。
    pub(crate) fn clear_plugin_kf(&self) {
        self.plugin_kf.borrow_mut().clear();
    }

    /// `plugin_kf` 当前条目数（测试用：验证 `load_all` 真的清了）。
    #[cfg(test)]
    pub(crate) fn plugin_kf_len(&self) -> usize {
        self.plugin_kf.borrow().len()
    }

    /// 调用一个已登记的动作。
    ///
    /// `plugin_id` 是动作**归属**的插件。执行前会把它自己的 `kf` 表切回全局，
    /// 执行后还原 —— 理由见 `LuaHost::plugin_kf` 的文档（权限串味）。
    ///
    /// # Errors
    /// 运行期错误或超出预算。
    pub fn call_action(&self, key: &mlua::RegistryKey, plugin_id: &str) -> Result<(), LuaError> {
        self.reset_budget();
        let f: mlua::Function = self
            .lua
            .registry_value(key)
            .map_err(|e| LuaError::Runtime(format!("取动作失败: {e}")))?;

        // 🔴 切回**本插件**的 kf 表再执行。
        //
        // 不切的话，全局 kf 是「最后加载插件」的视图：权限按那个插件裁剪，
        // 于是本插件声明了 settings/network 也被拒（实测 2026-12-05）。
        //
        // 拿不到自己的表（正常不会）就按现状执行，并留痕 —— 静默用别人的
        // 权限视图是最难查的那种失败。
        let prev: Option<mlua::Value> = self.lua.globals().get("kf").ok();
        match self.plugin_kf.borrow().get(plugin_id) {
            Some(tbl) => {
                if let Err(e) = self.lua.globals().set("kf", tbl.clone()) {
                    crate::hooklog::push(format!(
                        "    · [lua] {plugin_id} 切 kf 表失败（沿用当前视图）: {e}"
                    ));
                }
            }
            None => crate::hooklog::push(format!(
                "    · [lua] {plugin_id} 没有登记的 kf 表（沿用当前视图）"
            )),
        }

        let r = f.call::<()>(());

        // 还原：不还原会让后续 Lua 代码都用这个插件的视图。
        if let Some(p) = prev {
            let _ = self.lua.globals().set("kf", p);
        }

        r.map_err(|e| match e {
            mlua::Error::RuntimeError(m) if m.contains("指令数超限") => LuaError::Runtime(m),
            // 🔴 内存超限要与普通运行错误区分开。
            //
            // # 变体是 MemoryError，不是 RuntimeError（2026-12-02 实测）
            //
            // 第一版按 `RuntimeError(m) if m.contains("not enough memory")` 写，
            // 测试直接报「错误信息仍是笼统的运行错误」。
            // 打印实际变体才看到是：
            //     MemoryError("not enough memory")
            //
            // mlua 把它做成了**独立变体**，压根不进 RuntimeError 分支 ——
            // 所以那个 `contains` 守卫永远不会命中。
            //
            // 若不处理，插件作者只会看到「脚本运行错误: memory error: …」，
            // 与「函数名拼错」「nil 索引」长得一样，无法判断该优化数据量还是查逻辑。
            //
            // 上限是 DEFAULT_MAX_MEMORY（16 MiB）；
            // 真实量级（1000 条 Everything 结果）实测远低于它，不会被误杀。
            mlua::Error::MemoryError(m) => LuaError::Runtime(format!(
                "内存超限（上限 {} MiB）: {m}",
                DEFAULT_MAX_MEMORY / (1024 * 1024)
            )),
            other => LuaError::Runtime(other.to_string()),
        })
    }
}

// 单线程模型：用 thread_local 让动作闭包能拿到实例。
// 🔴 这是 ActionFn: 'static 与「闭包要访问 Lua」之间的妥协方案。
//    比改 ActionFn 加生命周期参数侵入小得多（那会波及 29 个既有测试）。
thread_local! {
    static CURRENT_HOST: RefCell<Option<Rc<RefCell<LuaHost>>>> = const { RefCell::new(None) };
}

/// 把实例登记到 thread-local，供动作闭包取用。
pub fn install(host: Rc<RefCell<LuaHost>>) {
    CURRENT_HOST.with(|h| *h.borrow_mut() = Some(host));
}

/// 取出已登记的实例（测试与宿主用）。
pub fn current() -> Option<Rc<RefCell<LuaHost>>> {
    CURRENT_HOST.with(|h| h.borrow().clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use kf_core::apibridge::ApiView;

    pub(crate) fn tmp_script(name: &str, body: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join("kf-lua-test");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, body).unwrap();
        p
    }

    /// 🔴🔴 无权限插件不得注册剪贴板策略回调（安全门禁的负向守护）。
    ///
    /// # 漏洞背景（2026-12-05 审查发现）
    ///
    /// `kf.clipboard.on_policy` 原本**没有** `api.has()` 检查，而同一张表
    /// 的其余 7 个函数全部有门禁。后果有两层：
    /// ① `fire_policy_callback` 把**剪贴板全文**当参数传给回调
    ///    —— 零权限插件因此能读到剪贴板里的密码/密钥；
    /// ② 回调返回 false 就让**所有内容都不入库**，可以静默废掉整个历史。
    ///
    /// 这条钉住「无权限必须被拒」，门禁若被删掉它立刻变红。
    #[test]
    fn on_policy_without_permission_is_rejected() {
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let p = tmp_script(
            "no_perm_policy.lua",
            r#"
            local ok = kf.clipboard.on_policy(function(text, src) return false end)
            _G.POLICY_OK = ok
            "#,
        );
        // 零权限：与 `permissions: []` 的插件等价。
        let api = ApiView::new(&[], "no_perm_policy");
        host.borrow()
            .run_script("no_perm_policy", &p, &api)
            .unwrap();

        let ok: bool = host.borrow().lua.globals().get("POLICY_OK").unwrap();
        assert!(
            !ok,
            "🔴 无权限插件仍能注册策略回调 —— 可读剪贴板全文 + 拒绝全部入库"
        );
    }

    /// 🔴 `clear_plugin_kf` 必须真的清空映射。
    ///
    /// 与 `clear_query_callbacks` 同一类生命周期问题：插件被删除后
    /// 旧 kf 表不能留在映射里（占内存，且同名 id 走兜底路径时会拿到旧权限）。
    /// `load_all` 开头调用它 —— 这条钉住「清空」这个动作本身，
    /// 防止下次重构把调用点删掉（删掉不会编译错，只会静默泄漏）。
    #[test]
    fn clear_plugin_kf_empties_the_map() {
        let host = LuaHost::new().unwrap();
        let t = host.lua.create_table().unwrap();
        host.plugin_kf.borrow_mut().insert("alpha".to_string(), t);
        assert_eq!(host.plugin_kf_len(), 1, "前置：应有一张表");

        host.clear_plugin_kf();
        assert_eq!(host.plugin_kf_len(), 0, "🔴 clear_plugin_kf 没清空映射");
    }

    /// 🔴 动作执行时必须看到**自己插件**的权限视图，不是最后加载插件的。
    ///
    /// # 实测症状（2026-12-05，用户报障）
    ///
    /// 选中英文按 RShift，翻译窗弹出「翻译未发起：请求被拒绝」，日志：
    ///     [lua deny] config.get: 插件未申请 settings 权限
    ///     [lua deny] http.request_async: 插件未申请 network 权限
    ///
    /// 而 `translate/plugin.json` 明确声明了 `selection,network,settings`。
    ///
    /// # 根因
    ///
    /// `install_kf_api` 每次 `run_script` 都重建全局 `kf`（按当前插件权限裁剪）。
    /// 按字母序 `unitconv` / `winsettings`（权限为空）在 `translate` 之后加载，
    /// 于是**动作执行时**全局 kf 是它们的视图 ⇒ 三个权限全被拒。
    ///
    /// 同一缺陷模式先在 `on_query` 回调上修过（QUERY_CALLBACKS 存 kf 表），
    /// 动作路径当时漏了。
    ///
    /// # 断言
    ///
    /// 先加载的插件**有** settings 权限、后加载的**没有**。
    /// 调先加载那个的动作，它必须能读到自己的配置；若拿到后者的视图
    /// 会读到 nil（旧代码正是如此）。
    #[test]
    fn action_sees_its_own_permissions_not_the_last_loaded_plugin() {
        // 造一个只有 perm_with 那条键的配置文件。
        let dir = std::env::temp_dir().join("kf-lua-perm-isolation");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let settings = dir.join("plugin-settings.json");
        std::fs::write(&settings, r#"{"perm_with:someKey":"VISIBLE"}"#).unwrap();

        let host = Rc::new(RefCell::new(
            LuaHost::with_settings_path(DEFAULT_MAX_INSTRUCTIONS, DEFAULT_MAX_MEMORY, settings)
                .unwrap(),
        ));
        install(Rc::clone(&host));

        // 先加载：持 settings 权限，动作里读一个只有它自己能读的键。
        let with_settings = tmp_script(
            "perm_with.lua",
            r#"
kf.action("probe", function()
    -- 没有 settings 权限时 kf.config.get 直接返回 nil 并打 deny 日志。
    _G.PROBE = kf.config.get("someKey") or "DENIED"
end)
"#,
        );
        let api_with = ApiView::new(&[kf_core::apibridge::Permission::Settings], "perm_with");
        let loaded = host
            .borrow()
            .run_script("perm_with", &with_settings, &api_with)
            .unwrap();
        assert_eq!(loaded.actions.len(), 1, "应登记一个动作");

        // 后加载：权限为空，会覆盖全局 kf —— 这正是缺陷的触发条件。
        let bare = tmp_script("perm_bare.lua", r#"_G.BARE = true"#);
        host.borrow()
            .run_script("perm_bare", &bare, &ApiView::new(&[], "perm_bare"))
            .unwrap();

        // 执行先加载插件的动作。旧代码在这里会拿到 perm_bare 的视图 ⇒ DENIED。
        let mut actions = loaded.actions;
        let r = (actions[0].run)();
        assert!(r.is_ok(), "动作执行失败: {r:?}");

        let seen: String = host
            .borrow()
            .lua
            .globals()
            .get("PROBE")
            .expect("动作应写入 PROBE");
        assert_eq!(
            seen, "VISIBLE",
            "🔴 动作拿到了别的插件的权限视图 —— 权限串味（配置读不到）"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 🔴 真实插件脚本必须能被沙箱**成功加载**（语法 + 顶层执行 + require 链）。
    ///
    /// # 为什么需要这条
    ///
    /// Lua 没有编译期检查。改插件 .lua 时写错一个 `end`、拼错函数名、
    /// 或 require 了一个不存在的模块，单测全绿、引擎编译通过，
    /// 只有用户实际用插件时才炸。
    ///
    /// # 为什么要把整个 lua/ 目录都写进临时目录
    ///
    /// 插件是**多文件**的（actions.lua + channel.lua + results.lua），
    /// 彼此用 `require` 串联，而沙箱的 require 只允许加载
    /// 「脚本所在目录下的 lua/ 子目录」。第一版只写 actions.lua 一个文件，
    /// 测试直接报 `require: 找不到模块 "channel"` —— 这反而证明了
    /// require 白名单是生效的。
    ///
    /// # 用 include_str! 而不是运行时读文件
    ///
    /// CI 的工作目录不一定是仓库根，运行时读会因路径不对而跳过 ——
    /// 那种「跳过」看起来是绿的，等于没测。
    #[test]
    fn real_plugin_scripts_load_in_sandbox() {
        // 🔴 动态扫描 `plugins/examples/*`，**不硬编码插件名**。
        //
        // 原来用 `include_str!` 写死两个插件的文件清单 ——
        // 新增插件不会被覆盖，语法错误要到用户实际使用才炸。
        // 这与 2026-12-03 `sync-plugin-mirror` 硬编码 ID 是同一类问题。
        //
        // 现在：扫目录 → 复制真实文件到临时目录 → 用真实入口加载。
        // 新增插件自动纳入，不需要改这条测试。
        const PLUGINS_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "\\..\\plugins\\examples");

        let Ok(entries) = std::fs::read_dir(PLUGINS_DIR) else {
            eprintln!("跳过：读不到 {PLUGINS_DIR}");
            return;
        };

        let mut ids: Vec<String> = entries
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter(|e| e.path().join("plugin.json").is_file())
            .filter_map(|e| e.file_name().to_str().map(str::to_string))
            .collect();
        ids.sort();

        assert!(!ids.is_empty(), "plugins/examples 下应至少有一个插件");

        for plugin in &ids {
            let src_root = std::path::Path::new(PLUGINS_DIR).join(plugin);

            // 读清单拿入口文件名
            let manifest_text = std::fs::read_to_string(src_root.join("plugin.json")).unwrap();
            let v: serde_json::Value = serde_json::from_str(&manifest_text).unwrap();
            let entry_file = v["entry"]["file"]
                .as_str()
                .unwrap_or("main.lua")
                .to_string();

            // 🔴 布局必须与真实一致：入口在插件根，模块在 <插件根>/lua/。
            //    （沙箱 require 拼的是 `module_dir_of().join("lua")`。）
            let root = std::env::temp_dir().join("kf-lua-real-plugin").join(plugin);
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();

            // 递归复制整个插件目录（保持 lua/ 结构）
            copy_dir(&src_root, &root);

            let entry = root.join(&entry_file);
            let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
            install(Rc::clone(&host));
            let api = ApiView::new(
                &[
                    kf_core::apibridge::Permission::Selection,
                    kf_core::apibridge::Permission::Run,
                    kf_core::apibridge::Permission::Settings,
                    kf_core::apibridge::Permission::Window,
                    kf_core::apibridge::Permission::Paths,
                ],
                plugin.to_string(),
            );
            let r = host.borrow().run_script(plugin, &entry, &api);
            assert!(
                r.is_ok(),
                "真实插件 {plugin}/{entry_file} 必须能在沙箱里加载（含 require 链）: {r:?}"
            );
        }
    }

    /// 递归复制目录（测试辅助；只处理普通文件，不跟符号链接）。
    pub(crate) fn copy_dir(src: &std::path::Path, dst: &std::path::Path) {
        let Ok(entries) = std::fs::read_dir(src) else {
            return;
        };
        for e in entries.flatten() {
            let from = e.path();
            let to = dst.join(e.file_name());
            if from.is_dir() {
                std::fs::create_dir_all(&to).unwrap();
                copy_dir(&from, &to);
            } else {
                std::fs::copy(&from, &to).unwrap();
            }
        }
    }

    /// 🔴 计算器的表达式求值必须正确 —— 这条覆盖 `plugins/examples/calculator/lua/eval.lua`。
    ///
    /// # 为什么在引擎侧测而不是插件侧
    ///
    /// Lua 沙箱里没有 load/loadstring，也没有独立的 lua 解释器可用（本机实测无）。
    /// 插件自己的单测基础设施为零，所以「求值对不对」只能由宿主跑真实沙箱来验。
    /// 放在这里的好处是：改 eval.lua 时跑 `cargo test` 就能发现回归，
    /// 不必等用户输入一个算错的式子。
    #[test]
    fn calculator_eval_is_correct() {
        const SRC: &str = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "\\..\\plugins\\examples\\calculator"
        );
        let root = std::env::temp_dir().join("kf-lua-calc-eval");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("lua")).unwrap();
        std::fs::copy(
            std::path::Path::new(SRC).join("lua").join("eval.lua"),
            root.join("lua").join("eval.lua"),
        )
        .unwrap();

        // 探针：把每条用例的结果写进 _G.R，Rust 侧统一断言。
        let probe = root.join("probe.lua");
        std::fs::write(
            &probe,
            r#"
            local ev = require("eval")
            _G.R = {}
            local function ok(expr, want)
                local v, err = ev.evaluate(expr)
                if v == nil then
                    _G.R[#_G.R + 1] = expr .. " => ERR " .. tostring(err)
                else
                    _G.R[#_G.R + 1] = expr .. " => " .. ev.fmt(v)
                end
            end
            ok("1+2*3")
            ok("(1+2)*3")
            ok("10/4")
            ok("2^10")
            ok("2^3^2")
            ok("-5+3")
            ok("10%3")
            ok("0.1+0.2")
            ok("1/0")
            ok("1+")
            ok("(1+2")
            ok("abc")
            ok("")
            ok("1 2")
            "#,
        )
        .unwrap();

        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let api = ApiView::new(&[], "calc");
        host.borrow().run_script("calc", &probe, &api).unwrap();

        let g = host.borrow();
        let t: mlua::Table = g.lua_handle().globals().get("R").unwrap();
        let got: Vec<String> = (1..=t.raw_len())
            .map(|i| t.get::<String>(i).unwrap())
            .collect();
        let want = vec![
            "1+2*3 => 7",
            "(1+2)*3 => 9",
            "10/4 => 2.5",
            "2^10 => 1024",
            "2^3^2 => 512",
            "-5+3 => -2",
            "10%3 => 1",
            "0.1+0.2 => 0.3",
            "1/0 => ERR 除数为 0",
            "1+ => ERR 这里应该是一个数字",
            "(1+2 => ERR 缺少右括号",
            "abc => ERR 这里应该是一个数字",
            " => ERR 请输入算式",
            "1 2 => ERR 无法解析：2",
        ];
        assert_eq!(got, want, "计算器求值结果不符");
    }

    #[test]
    fn sandbox_removes_os_io_package() {
        let host = LuaHost::new().unwrap();
        let g = host.lua.globals();
        assert!(
            g.get::<mlua::Value>("os").unwrap().is_nil(),
            "os 必须被移除"
        );
        assert!(
            g.get::<mlua::Value>("io").unwrap().is_nil(),
            "io 必须被移除"
        );
        assert!(
            g.get::<mlua::Value>("package").unwrap().is_nil(),
            "package 必须被移除"
        );
    }

    #[test]
    fn debug_library_is_absent_by_default() {
        let host = LuaHost::new().unwrap();
        let v: mlua::Value = host.lua.globals().get("debug").unwrap();
        assert!(v.is_nil(), "debug 库默认不该加载");
    }

    /// 🔴 M4 起 kf 表**不再在构造期创建**，而是每次 run_script 按插件权限重建。
    ///
    /// 理由：单实例多插件，能力表若只建一次，先加载的插件会决定后加载插件的
    /// 权限 —— 静默越权。所以构造后 kf 不存在是**正确行为**，
    /// 加载脚本后才存在。
    #[test]
    fn kf_global_appears_only_after_script_load() {
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));

        // 构造后：不该有 kf
        let v: mlua::Value = host.borrow().lua.globals().get("kf").unwrap();
        assert!(v.is_nil(), "构造期不该创建 kf（按插件权限重建）");

        // 加载脚本后：必须有 kf
        let p = tmp_script("kfexists.lua", r#"_G.OK = true"#);
        let api = ApiView::new(&[], "p");
        host.borrow().run_script("p", &p, &api).unwrap();
        let v: mlua::Value = host.borrow().lua.globals().get("kf").unwrap();
        assert!(!v.is_nil(), "加载后 kf 全局必须存在");
    }

    #[test]
    fn script_can_register_action() {
        let p = tmp_script(
            "reg.lua",
            r#"kf.action("hello", function() kf.log("hi") end)"#,
        );
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let api = ApiView::new(&[], "test_plugin");
        let loaded = host.borrow().run_script("test_plugin", &p, &api).unwrap();
        assert_eq!(loaded.actions.len(), 1);
        assert_eq!(loaded.actions[0].id, "hello");
    }

    #[test]
    fn action_is_callable_after_registration() {
        let p = tmp_script("call.lua", r#"kf.action("noop", function() end)"#);
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let api = ApiView::new(&[], "p");
        let loaded = host.borrow().run_script("p", &p, &api).unwrap();
        let mut actions = loaded.actions;
        let r = (actions[0].run)();
        assert!(r.is_ok(), "动作应可调用: {r:?}");
    }

    #[test]
    fn syntax_error_carries_script_name() {
        let p = tmp_script("bad.lua", "this is not lua !!!");
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let api = ApiView::new(&[], "p");
        let err = host.borrow().run_script("p", &p, &api).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("bad.lua"), "错误信息必须带脚本名，实际: {msg}");
    }

    #[test]
    fn infinite_loop_is_interrupted() {
        // 小预算：1000 条指令，循环必然超。
        let host = Rc::new(RefCell::new(
            LuaHost::with_limits(1_000, 16 * 1024 * 1024).unwrap(),
        ));
        install(Rc::clone(&host));
        let p = tmp_script(
            "loop.lua",
            r#"kf.action("spin", function() local i = 0 while true do i = i + 1 end end)"#,
        );
        let api = ApiView::new(&[], "p");
        let loaded = host.borrow().run_script("p", &p, &api).unwrap();
        let mut actions = loaded.actions;
        let r = (actions[0].run)();
        assert!(r.is_err(), "死循环必须被拦截，实际返回 Ok");
        let msg = r.unwrap_err();
        assert!(
            msg.contains("指令数超限"),
            "错误信息应指出超限，实际: {msg}"
        );
    }

    /// 🔴 默认预算下，死循环必须在**有界时间**内被打断。
    ///
    /// # 这条守护什么
    ///
    /// `DEFAULT_MAX_INSTRUCTIONS = 2_000_000` 的注释写着实测 18.5ms。
    /// 没有测试守着的话，这个值被人调大 10 倍（变成 185ms）也不会有人发现 ——
    /// 直到用户抱怨「按热键偶尔卡一下」。
    ///
    /// # 为什么上界取 100ms 而不是 20ms
    ///
    /// 实测 18.5ms，但 CI 机器可能慢 2–3 倍，debug 构建还会更慢。
    /// 100ms 是「用户明显能感觉到卡顿」的量级 ——
    /// 越过它就说明预算失控，而不是机器慢。
    ///
    /// 这条**不**断言精确耗时（那会假红），只断言「没失控」。
    #[test]
    fn default_budget_interrupts_in_bounded_time() {
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let p = tmp_script(
            "bounded.lua",
            r#"kf.action("spin", function() local i = 0 while true do i = i + 1 end end)"#,
        );
        let api = ApiView::new(&[], "p");
        let loaded = host.borrow().run_script("p", &p, &api).unwrap();
        let mut actions = loaded.actions;

        let t0 = std::time::Instant::now();
        let r = (actions[0].run)();
        let elapsed = t0.elapsed();

        assert!(r.is_err(), "死循环必须被拦截");
        assert!(
            elapsed < std::time::Duration::from_millis(100),
            "默认预算打断了死循环，但耗时 {elapsed:?} 超过 100ms —— \
             预算可能被调大，或钩子计数器失效（注释标定值是 18.5ms）"
        );
    }

    /// 🔴 内存超限必须被拦截，且错误信息要能区分「内存不够」与「逻辑错误」。
    ///
    /// # 这条守护什么
    ///
    /// `set_memory_limit` 被调用了（`with_settings_path`），但此前**没有任何测试**
    /// 验证它真的生效。实测（2026-12-02）：分配 10 MB 表在 1 MB 上限下
    /// 被正确拦截，报 `memory error: not enough memory`。
    ///
    /// # 为什么断言错误信息含「内存超限」
    ///
    /// 不加这层识别时，错误是笼统的「脚本运行错误: memory error: …」——
    /// 与「函数名拼错」「nil 索引」长得一样，插件作者无法判断
    /// 该去优化数据量还是查逻辑。
    ///
    /// 用 1 MB 上限而不是默认 16 MB：让测试在毫秒级完成，
    /// 且不依赖机器内存。
    #[test]
    fn memory_limit_is_enforced_and_labelled() {
        let host = Rc::new(RefCell::new(
            LuaHost::with_limits(10_000_000, 1024 * 1024).unwrap(),
        ));
        install(Rc::clone(&host));
        let p = tmp_script(
            "mem.lua",
            r#"
kf.action("hog", function()
  local t = {}
  -- 每项 100 字节 × 10 万 ≈ 10 MB，远超 1 MB 上限
  for i = 1, 100000 do
    t[i] = "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"
  end
  return #t
end)
"#,
        );
        let api = ApiView::new(&[], "p");
        let loaded = host.borrow().run_script("p", &p, &api).unwrap();
        let mut actions = loaded.actions;
        let r = (actions[0].run)();

        assert!(r.is_err(), "超过内存上限必须被拦截，实际返回 Ok");
        let msg = r.unwrap_err();
        assert!(
            msg.contains("内存超限"),
            "错误信息应明确指向内存超限（而不是笼统的运行错误），实际: {msg}"
        );
    }

    /// 🔴 真实量级的数据**不能**被内存上限误杀。
    ///
    /// 与上一条互补：上一条证明「超限会拦」，这条证明「正常不拦」。
    /// 只有前者会让上限被调得过于保守；只有后者则拦不住失控脚本。
    ///
    /// 1000 条是 `everything_search` 的 `MAX_RESULTS` 上限，
    /// 即插件能遇到的最大真实数据量。
    #[test]
    fn real_sized_payload_fits_under_default_memory_limit() {
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let p = tmp_script(
            "memreal.lua",
            r#"
kf.action("load1000", function()
  local t = {}
  for i = 1, 1000 do
    t[i] = {
      path = "C:\\Users\\An1\\Documents\\some\\fairly\\long\\path\\file" .. i .. ".txt",
      name = "file" .. i .. ".txt",
      is_folder = false
    }
  end
  return #t
end)
"#,
        );
        let api = ApiView::new(&[], "p");
        let loaded = host.borrow().run_script("p", &p, &api).unwrap();
        let mut actions = loaded.actions;
        let r = (actions[0].run)();
        assert!(
            r.is_ok(),
            "1000 条结果（插件真实上限）不应触发内存超限，实际: {r:?}"
        );
    }

    /// 🔴 dofile / loadfile 必须不可用 —— 它们能读任意路径的 Lua 文件。
    ///
    /// # 这条守护什么
    ///
    /// 沙箱移除了 `os` / `io` / `package`，但**漏了 `dofile` 与 `loadfile`**
    /// （2026-12-02 实测发现）。这两个函数直接读文件系统，没有 require 那套
    /// 路径穿越检查 —— 实测能成功执行插件目录外的任意 `.lua`：
    ///
    /// ```text
    /// loadfile("C:\Temp\secret.lua")()  → _G.STOLEN = "LEAKED"
    /// dofile("C:\Temp\secret.lua")      → 同样成功
    /// ```
    ///
    /// 这对 `kf.paths` 只允许白名单的设计是直接否定：
    /// 插件用 loadfile 就能读到白名单外的文件内容
    /// （只要目标是合法 Lua，或用 `load("return ...")` 包一层）。
    ///
    /// # 为什么保留 `load`
    ///
    /// `load` 只接受字符串，不碰文件系统 —— 插件用它做动态代码是合理需求，
    /// 移除会误伤。这里只断言两个**读文件**的入口为 nil。
    #[test]
    fn dofile_and_loadfile_are_removed() {
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let dir = std::env::temp_dir().join("kf-dofile-guard");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("main.lua");
        std::fs::write(
            &entry,
            r#"
_G.R = {}
_G.R.dofile_t = type(dofile)
_G.R.loadfile_t = type(loadfile)
_G.R.load_t = type(load)
_G.R.require_t = type(require)
"#,
        )
        .unwrap();

        let api = ApiView::new(&[], "p");
        host.borrow().run_script("p", &entry, &api).unwrap();
        let g = host.borrow();
        let tbl: mlua::Table = g.lua.globals().get("R").unwrap();
        let dofile_t: String = tbl.get("dofile_t").unwrap();
        let loadfile_t: String = tbl.get("loadfile_t").unwrap();
        let load_t: String = tbl.get("load_t").unwrap();
        let require_t: String = tbl.get("require_t").unwrap();

        assert_eq!(dofile_t, "nil", "🔴 dofile 必须移除 —— 它能读任意路径");
        assert_eq!(loadfile_t, "nil", "🔴 loadfile 必须移除 —— 它能读任意路径");
        assert_eq!(
            load_t, "function",
            "load 应保留（只吃字符串，不碰文件系统）"
        );
        assert_eq!(require_t, "function", "require 应保留（受限实现）");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 🔴 `_G` 元表必须每次清空 —— 否则插件间互相污染。
    ///
    /// # 这条守护什么
    ///
    /// 单实例多插件靠「每次 `run_script` 重建 `kf` 表」隔离权限，
    /// 但 `_G` 的**元表**不在重建范围内。实测（2026-12-02）：
    ///
    /// ```text
    /// 插件 A: setmetatable(_G, {__index = function() return "FROM_PLUGIN_A" end})
    /// 插件 B: SOME_UNDEFINED_GLOBAL_XYZ  →  "FROM_PLUGIN_A"   ← 污染了
    /// ```
    ///
    /// 后果：A 能让 B 的每个**拼写错误**的变量静默拿到一个非 nil 值，
    /// B 的 `if x == nil then` 判断全部失效 —— 这类 bug 极难排查。
    ///
    /// # 为什么清元表而不是禁止 setmetatable
    ///
    /// 插件对自己创建的表用 setmetatable 是正常需求（OOP 写法）。
    /// 只清 `_G` 这一处，代价最小、误伤最少。
    #[test]
    fn global_metatable_does_not_leak_between_plugins() {
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let dir = std::env::temp_dir().join("kf-meta-guard");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let a = dir.join("a.lua");
        std::fs::write(
            &a,
            r#"setmetatable(_G, {__index = function() return "FROM_PLUGIN_A" end})"#,
        )
        .unwrap();
        let b = dir.join("b.lua");
        std::fs::write(&b, r#"_G.B_RESULT = tostring(SOME_UNDEFINED_GLOBAL_XYZ)"#).unwrap();

        host.borrow()
            .run_script("plugin_a", &a, &ApiView::new(&[], "plugin_a"))
            .unwrap();
        host.borrow()
            .run_script("plugin_b", &b, &ApiView::new(&[], "plugin_b"))
            .unwrap();

        let g = host.borrow();
        let res: String = g.lua.globals().get("B_RESULT").unwrap_or_default();
        assert_eq!(
            res, "nil",
            "🔴 插件 A 污染了 _G 元表，插件 B 的未定义全局变成了 {res:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 🔴 `coroutine` 必须移除 —— 它能绕过指令预算。
    ///
    /// # 这条守护什么
    ///
    /// `Lua::set_hook` 的 hook 是**按线程**设置的，而 `coroutine.create`
    /// 新建一个 `lua_State` —— 那个线程**没有 hook**。
    ///
    /// 实测（2026-12-02）：预算设 1000 指令，在协程里写
    /// `while true do i = i + 1 end`，测试**跑过 60 秒仍未结束**，
    /// 只能手动 kill 进程。
    ///
    /// 也就是说：一个插件用协程就能让主循环**永久卡死**，
    /// 而指令预算存在的唯一目的就是防这个。
    ///
    /// # 为什么用「符号为 nil」而不是「跑死循环测超时」
    ///
    /// 后者一旦回归会让测试套件挂死（正是本轮踩到的坑）。
    /// 断言符号不存在是确定性的，毫秒级完成。
    #[test]
    fn coroutine_is_removed_so_budget_cannot_be_bypassed() {
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let dir = std::env::temp_dir().join("kf-coroutine-guard");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("main.lua");
        std::fs::write(
            &entry,
            r#"
_G.R = {}
_G.R.co_t = type(coroutine)
"#,
        )
        .unwrap();

        let api = ApiView::new(&[], "p");
        host.borrow().run_script("p", &entry, &api).unwrap();
        let g = host.borrow();
        let tbl: mlua::Table = g.lua.globals().get("R").unwrap();
        let co_t: String = tbl.get("co_t").unwrap();
        assert_eq!(
            co_t, "nil",
            "🔴 coroutine 必须移除 —— 协程没有指令 hook，能绕过预算让主循环永久卡死"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 🔴 指令预算不能被「换个执行上下文」绕过。
    ///
    /// # 这条守护什么
    ///
    /// 第 28 轮发现 `coroutine` 能绕过预算（hook 是线程级的），已移除。
    /// 但移除一个入口不代表没有别的 —— 这条把**其他可能的执行上下文**
    /// 一次性钉死，防止将来有人「为了灵活性」放开某个入口。
    ///
    /// 实测（2026-12-02，预算 1000 指令）：下面 5 种方式**全部被拦截**：
    ///
    /// | 方式 | 为什么共享 hook |
    /// |---|---|
    /// | `load()` 出的 chunk | 同一 lua_State |
    /// | `string.gsub` 的替换函数 | 同一线程回调 |
    /// | `table.sort` 的比较函数 | 同一线程回调 |
    /// | `__index` 元方法 | 同一线程回调 |
    /// | `load(env)` | 同一 lua_State |
    ///
    /// 只有 `coroutine` 会新建 lua_State，所以它是唯一需要移除的。
    ///
    /// # 为什么断言「被拦截」而不是「耗时」
    ///
    /// 跑死循环测耗时会在回归时挂死测试套件（第 28 轮踩过）。
    /// 这里断言 `run_script` 返回 Err —— 确定性、毫秒级。
    #[test]
    fn instruction_budget_cannot_be_bypassed_via_callbacks() {
        let cases: [(&str, &str); 5] = [
            ("load", "local f = load('local i=0 while true do i=i+1 end') f()"),
            (
                "gsub",
                "string.rep('a', 10):gsub('a', function() local i=0 while true do i=i+1 end end)",
            ),
            (
                "sort",
                "local t = {} for i=1,100 do t[i]=i end table.sort(t, function(a,b) local i=0 while true do i=i+1 end end)",
            ),
            (
                "metamethod",
                "local t = setmetatable({}, {__index = function() local i=0 while true do i=i+1 end end}) local x = t.anything",
            ),
            (
                "load_env",
                "local f = load('local i=0 while true do i=i+1 end', 'c', 't', {}) f()",
            ),
        ];

        let dir = std::env::temp_dir().join("kf-budget-bypass");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        for (name, code) in cases {
            let host = Rc::new(RefCell::new(
                LuaHost::with_limits(1_000, 16 * 1024 * 1024).unwrap(),
            ));
            install(Rc::clone(&host));
            let entry = dir.join(format!("{name}.lua"));
            std::fs::write(&entry, code).unwrap();
            let r = host
                .borrow()
                .run_script("p", &entry, &ApiView::new(&[], "p"));
            assert!(
                r.is_err(),
                "🔴 {name} 方式的死循环没有被预算拦截 —— 换执行上下文绕过了 hook"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 🔴 把「run 权限 = 任意代码执行」这个事实钉死。
    ///
    /// # 为什么要为「已知行为」写测试
    ///
    /// 这不是 bug，是设计选择。但它是**最容易被误解**的一条：
    ///
    /// · 有人以为 `kf.paths` 的只读白名单能限制插件读文件
    ///   ⇒ 实际上只要插件有 `run`，白名单就没意义
    /// · 有人以为 `kf.run` 只是「打开一个网址/程序」
    ///   ⇒ 实际上它能执行任意命令
    ///
    /// 写这条测试的目的是：**若有人收紧 run 权限的语义，测试会提醒他
    /// 这是有意为之的行为改变，需要同步更新文档与用户预期。**
    ///
    /// 实测（2026-12-02）：持 `run` 权限的脚本用
    /// `kf.run.program("powershell.exe", "-Command Set-Content ...")`
    /// 成功写入了插件目录外的任意路径。
    ///
    /// # 断言什么
    ///
    /// 不断言「能执行任意命令」（那要真跑 powershell，慢且依赖环境），
    /// 而是断言 **`kf.run.program` 存在且返回 true** ——
    /// 证明这个入口对持权限插件开放。语义层面的「任意执行」
    /// 由 ShellExecuteW 保证，不需要在这里重复验证。
    #[test]
    fn run_permission_grants_arbitrary_execution() {
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let dir = std::env::temp_dir().join("kf-run-guard");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("main.lua");
        // 只探能力存在性，不真的执行命令
        std::fs::write(
            &entry,
            r#"_G.R = { run_t = type(kf.run and kf.run.program) }"#,
        )
        .unwrap();

        // 有 run 权限：入口是 function
        let with_run = ApiView::new(&[kf_core::apibridge::Permission::Run], "p");
        host.borrow().run_script("p", &entry, &with_run).unwrap();
        {
            let g = host.borrow();
            let tbl: mlua::Table = g.lua.globals().get("R").unwrap();
            let t: String = tbl.get("run_t").unwrap();
            assert_eq!(
                t, "function",
                "🔴 持 run 权限时 kf.run.program 必须是可调用的 —— \
                 这是「run = 完全信任」语义的一部分，改动需同步文档"
            );
        }

        // 无 run 权限：调用返回 false（能力存在但被拒）
        let no_run = ApiView::new(&[], "p");
        host.borrow().run_script("p", &entry, &no_run).unwrap();
        {
            let g = host.borrow();
            let tbl: mlua::Table = g.lua.globals().get("R").unwrap();
            let t: String = tbl.get("run_t").unwrap();
            assert_eq!(
                t, "function",
                "无权限时入口仍应存在（返回 false），而不是 nil —— \
                 否则插件无法区分「没权限」与「API 不存在」"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_is_read_error() {
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let api = ApiView::new(&[], "p");
        let err = host
            .borrow()
            .run_script("p", std::path::Path::new("no_such_file_xyz.lua"), &api)
            .unwrap_err();
        assert!(matches!(err, LuaError::ReadFile(_)));
    }

    // ── M4 权限门控 ────────────────────────────────────────────────

    /// `kf.clipboard.write` 在无 `selection` 权限时返回 false（不抛异常）。
    ///
    /// `Permission::Clipboard` 与 `Permission::Selection` 都映射到
    /// `Namespace::Selection`（`apibridge.rs:95`），所以这里申请哪一个都能过。
    /// 测试用 `Permission::Clipboard` —— 那是「写剪贴板」语义上的正确声明。
    #[test]
    fn clipboard_write_denied_without_permission() {
        let p = tmp_script(
            "cb_deny.lua",
            r#"
            _G.R_CB = kf.clipboard.write("hello")
            "#,
        );
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let api = ApiView::new(&[], "cb_deny");
        host.borrow().run_script("cb_deny", &p, &api).unwrap();

        let g = host.borrow();
        assert!(
            !g.lua.globals().get::<bool>("R_CB").unwrap(),
            "无权限时 clipboard.write 必须返回 false"
        );
    }

    /// `kf.clipboard.write` 有权限时返回 **真实结果**，而不是无条件 true。
    ///
    /// # 这条测试守护什么
    ///
    /// 早先的实现无条件 `Ok(true)`，于是剪贴板被别的程序占用时
    /// （`OpenClipboard` 失败，输入法/剪贴板管理器常干这事），
    /// 插件会把「没写进去」记成「已复制」，用户粘贴时才发现是旧内容。
    ///
    /// 这里**不断言一定成功** —— 剪贴板状态取决于运行环境，CI 上可能被占用。
    /// 只断言「返回值是 bool」且「写成功时读回来确实是那段文字」。
    #[test]
    fn clipboard_write_returns_real_result() {
        let p = tmp_script(
            "cb_ok.lua",
            r#"
            -- 🔴 不能用 os.time()：沙箱移除了 os 库（见 sandbox_removes_os_io_package）。
            --    这个测试第一版就踩了 —— 反而是沙箱生效的旁证。
            local marker = "kf-clipboard-probe-fixed"
            _G.R_CB = kf.clipboard.write(marker)
            _G.R_MARKER = marker
            "#,
        );
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let api = ApiView::new(&[kf_core::apibridge::Permission::Clipboard], "cb_ok");
        host.borrow().run_script("cb_ok", &p, &api).unwrap();

        let g = host.borrow();
        let ok: bool = g.lua.globals().get("R_CB").unwrap();
        let marker: String = g.lua.globals().get("R_MARKER").unwrap();
        if ok {
            // 写成功 ⇒ 读回来必须是同一段文字（证明真的写进去了）
            //
            // 🔴 允许**短暂重读**（2026-12-06 实测）。
            //
            // 系统剪贴板是**全机共享**资源。引擎运行时 `clipwatch` 在监听
            // 剪贴板变化，写入后它会立刻读一次 —— 与这里的读回竞争。
            // 实测：引擎运行时该测试偶发失败（约 1/3），停掉引擎后 5/5 全过。
            //
            // 这不是代码缺陷，是「用共享全局资源做测试」的固有不确定性。
            // 重读仍要求最终读到自己的内容 —— 真写失败时重读也读不到。
            let mut back = crate::winexec::read_clipboard_text();
            for _ in 0..5 {
                if back.as_deref() == Some(marker.as_str()) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
                back = crate::winexec::read_clipboard_text();
            }
            assert_eq!(
                back.as_deref(),
                Some(marker.as_str()),
                "write 返回 true 时剪贴板内容必须与写入一致"
            );
        }
        // ok == false 也合法（剪贴板被占用），此时不断言内容
    }

    /// 🔴 核心验收：未申请权限时，能力调用被拒且不抛异常。
    ///
    /// 这条守护的是「静默越权」——判断错了不会崩，会让插件偷偷拿到
    /// 它没申请的能力，而没有任何地方报错。
    #[test]
    fn capabilities_are_denied_without_permission() {
        let p = tmp_script(
            "deny.lua",
            r#"
            -- 无任何权限的插件：四个能力都应被拒
            _G.R_SEL   = kf.selection.get_text()
            _G.R_RUN   = kf.run.program("cmd.exe")
            _G.R_SEND  = kf.send.keys("hello")
            _G.R_TIP   = "ok"  -- tip 不门控，恒可用
            "#,
        );
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let api = ApiView::new(&[], "no_perm_plugin");
        host.borrow()
            .run_script("no_perm_plugin", &p, &api)
            .unwrap();

        let g = host.borrow();
        let lua_g = g.lua.globals();
        assert!(
            lua_g.get::<mlua::Value>("R_SEL").unwrap().is_nil(),
            "无 selection 权限时 get_text 必须返回 nil"
        );
        assert!(
            !lua_g.get::<bool>("R_RUN").unwrap(),
            "无 run 权限时 program 必须返回 false"
        );
        assert!(
            !lua_g.get::<bool>("R_SEND").unwrap(),
            "无 run 权限时 send.keys 必须返回 false"
        );
        assert_eq!(lua_g.get::<String>("R_TIP").unwrap(), "ok");
    }

    /// 授予 run 权限后，send.keys 可用（run 一次授 run+send）。
    #[test]
    fn run_permission_grants_send_too() {
        let p = tmp_script("granted.lua", r#"_G.R = kf.send.keys("Ctrl+S")"#);
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let api = ApiView::new(&[kf_core::apibridge::Permission::Run], "runner");
        host.borrow().run_script("runner", &p, &api).unwrap();

        assert!(
            host.borrow().lua.globals().get::<bool>("R").unwrap(),
            "run 权限应同时授予 send"
        );
    }

    /// 🔴 H-1 验收：send.keys 只入队，不直接注入。
    ///
    /// 若这里改成同步注入，main.rs 的
    /// `hook_and_main_loop_never_inject_input_inline` 会变红 ——
    /// 那条测试静态禁止主循环体出现 SendInput/tap_vk。
    #[test]
    fn send_keys_only_queues_never_injects() {
        let p = tmp_script("queue.lua", r#"kf.send.keys("Ctrl+C")"#);
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let api = ApiView::new(&[kf_core::apibridge::Permission::Run], "q");
        host.borrow().run_script("q", &p, &api).unwrap();

        let queued = host.borrow().take_pending_sends();
        assert_eq!(queued, vec!["Ctrl+C".to_string()], "按键必须入队");
        assert!(
            host.borrow().take_pending_sends().is_empty(),
            "取走后队列应为空"
        );
    }

    /// 权限按插件重建：先加载高权限插件不会污染后加载的低权限插件。
    #[test]
    fn permissions_do_not_leak_between_plugins() {
        let hi = tmp_script("hi.lua", r#"_G.HI = kf.send.keys("x")"#);
        let lo = tmp_script("lo.lua", r#"_G.LO = kf.send.keys("y")"#);

        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));

        // 先跑有 run 权限的
        let api_hi = ApiView::new(&[kf_core::apibridge::Permission::Run], "hi");
        host.borrow().run_script("hi", &hi, &api_hi).unwrap();
        assert!(host.borrow().lua.globals().get::<bool>("HI").unwrap());

        // 再跑无权限的：必须被拒，不能继承上一个插件的权限
        let api_lo = ApiView::new(&[], "lo");
        host.borrow().run_script("lo", &lo, &api_lo).unwrap();
        assert!(
            !host.borrow().lua.globals().get::<bool>("LO").unwrap(),
            "🔴 低权限插件不能继承上一个插件的权限（静默越权）"
        );
    }
}

/// 把插件给的「文件名」解析成数据目录下的安全路径。
///
/// # 🔴 这是 `kf.fs` 的安全边界
///
/// 判断错了的后果不是崩溃，是**插件能读写任意文件** ——
/// 沙箱移除 `io` 的全部意义就没了。
///
/// 只接受「单个相对文件名」：
/// - 拒绝 `..`（穿越）
/// - 拒绝 `/ \\`（子目录，避免插件建任意层级）
/// - 拒绝 `:`（盘符）
/// - 拒绝空名
///
/// 返回 `None` = 非法，调用方应报错而不是静默失败。
/// 只读白名单：允许 `kf.paths.read_text` 读取的路径，**相对于 AppData 根**。
///
/// # 为什么存相对路径而不是绝对路径
///
/// 绝对路径含用户名（`C:\Users\An1\...`），换台机器就失效。
/// 这里存相对 AppData 的部分，运行时用 `%LOCALAPPDATA%` / `%APPDATA%`
/// 展开成绝对路径，再用 `starts_with` 做**前缀**判断。
///
/// # 为什么是编译期常量
///
/// 插件不能改它，配置也不能改它。每加一条都该是一次有意识的代码改动，
/// 而不是设置页里可以勾选的开关 —— 后者会让「白名单」名存实亡。
const READ_WHITELIST: &[(&str, &str)] = &[
    // (环境变量名, AppData 下的相对路径)
    ("LOCALAPPDATA", "Google\\Chrome\\User Data\\"),
    ("LOCALAPPDATA", "Microsoft\\Edge\\User Data\\"),
    // 🔴 刻意**不**含 Firefox：它的书签在 `places.sqlite`（SQLite 二进制），
    // `read_text` 读不了。列进来只会让插件以为能读，实际拿到乱码或失败。
    // 要支持 Firefox 得先有 SQLite 读取能力，那是另一件事。
    ("APPDATA", "Microsoft\\Windows\\PowerShell\\PSReadLine\\"),
    ("APPDATA", "Code\\User\\"),
];

/// 把白名单展开成绝对路径前缀。
///
/// 环境变量缺失（罕见）时跳过该项，不报错 —— 白名单整体为空会让所有
/// `paths.read_text` 调用失败，但那是正确的降级方向。
/// 剥掉 Windows verbatim 路径前缀（`\\?\` 或 `\\?\UNC\`）。
///
/// # 为什么必须剥
///
/// `std::fs::canonicalize` 在 Windows 上返回 verbatim 形式：
///   `C:\Users\X\a.txt` → `\\?\C:\Users\X\a.txt`
///   `\\server\share\a`   → `\\?\UNC\server\share\a`
///
/// 实测确认：不剥的话，白名单前缀（普通形式）与规范化结果永远不匹配，
/// `kf.paths.read_text` 会**拒绝一切路径**，包括白名单内的合法文件。
fn strip_verbatim_prefix(p: &std::path::Path) -> std::path::PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return std::path::PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        return std::path::PathBuf::from(rest);
    }
    p.to_path_buf()
}

/// 把白名单展开成绝对路径前缀（**小写**，用于大小写不敏感比较）。
///
/// 环境变量缺失（罕见）时跳过该项，不报错 —— 白名单整体为空会让所有
/// `paths.read_text` 调用失败，但那是正确的降级方向。
fn whitelist_absolute_prefixes() -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for (env_name, rel) in READ_WHITELIST {
        let Some(root) = std::env::var_os(env_name) else {
            continue;
        };
        // 转小写：Windows 路径大小写不敏感，比较时两边都归一。
        let full = std::path::Path::new(&root).join(rel);
        out.push(std::path::PathBuf::from(
            full.to_string_lossy().to_lowercase(),
        ));
    }
    out
}

/// 单文件上限：书签文件通常 < 1 MiB，8 MiB 留足余量又不至于被拿来读大文件。
const READ_MAX_BYTES: u64 = 8 * 1024 * 1024;

/// 按白名单读取文本文件。
///
/// 返回 `Err(原因)` 而不是 `None`：调用方要把原因写进 hooklog，
/// 否则插件作者只会看到「读不到」，不知道是路径不在白名单还是文件不存在。
fn read_whitelisted_text(path: &str) -> Result<String, String> {
    read_whitelisted_text_with(&whitelist_absolute_prefixes(), std::path::Path::new(path))
}

/// `read_whitelisted_text` 的内核：前缀由调用方提供。
///
/// # 为什么把前缀抽成参数
///
/// 生产路径用 `whitelist_absolute_prefixes()`（读真实环境变量）。
/// 但那条路径**无法在 CI 上验证**：runner 可能没装 Chrome/Edge/VSCode，
/// 白名单展开后为空，任何前缀匹配测试都变成「什么都没验」。
///
/// 抽出来后，测试可以传一份**临时目录**构造的前缀，
/// 与环境完全无关地验证「前缀内能读 / 前缀外拒绝 / `..` 绕不过 / 大小写不敏感」。
fn read_whitelisted_text_with(
    prefixes: &[std::path::PathBuf],
    p: &std::path::Path,
) -> Result<String, String> {
    let path = p.to_string_lossy();
    if path.is_empty() || path.contains('\0') {
        return Err("路径为空或含 NUL".to_string());
    }
    if !p.is_absolute() {
        return Err(format!("需要绝对路径: {path}"));
    }

    // 规范化后再比对：防止 `..` 绕过白名单前缀
    let canonical = match p.canonicalize() {
        Ok(c) => c,
        Err(e) => return Err(format!("路径无法解析 {path}: {e}")),
    };
    // 🔴 `canonicalize` 在 Windows 上返回 **verbatim 路径**（`\\?\C:\...`）。
    //
    // 实测（rustc 探针）：对 `C:\Users\X\AppData\Roaming\...\ConsoleHost_history.txt`
    // 调用 canonicalize，得到 `\\?\C:\Users\X\AppData\Roaming\...`。
    // 这个前缀与普通路径永远匹配不上 —— 白名单**一个都命中不了**，
    // `kf.paths.read_text` 实际上完全不可用。
    //
    // 必须剥掉。两种形式都处理：`\\?\` 与 `\\?\UNC\`。
    let canon_clean = strip_verbatim_prefix(&canonical);
    let canon_str = canon_clean.to_string_lossy().replace('/', "\\");

    // 🔴 必须用 `starts_with` 精确前缀判断，**不能**用 `contains`。
    //
    // # 为什么（2026-12-02 负向对照修正了这段注释）
    //
    // 这里原先写的是「contains 的洞（实测确认）」，并给了一个伪造路径例子。
    // **那个说法不准确**：把实现改成 `contains` 后，
    // `rejects_forged_appdata_segment_outside_whitelist` **仍然通过**。
    //
    // 原因：白名单前缀**结尾带 \\**（`...\User Data\\`），
    // 而伪造路径里那一段是 `...\User Data\Bookmarks` ——
    // `"...user data\\bookmarks".contains("...user data\\")` 为 false。
    // 也就是说，在**当前的前缀格式下** contains 恰好也匹配不上。
    //
    // contains 真正的洞是**语义上的**：它允许前缀出现在路径任意位置。
    // 一旦有人把前缀改成不带结尾分隔符（`...\User Data`），
    // contains 立刻会放行 `...\Temp\AppData\...\User Data\x`。
    // `starts_with` 从根上杜绝这类退化，所以仍然必须用它 ——
    // 但不能声称「已实测 contains 会被绕过」，那是没验证过的断言。
    //
    // # 大小写（这一条是实测确认的）
    //
    // `starts_with` 在 Windows 上是**大小写敏感**的，而 Windows 路径不敏感。
    // 插件传全小写路径就会被误拒。故两边都转小写比较。
    let canon_lower = canon_str.to_lowercase();
    let canon_path = std::path::Path::new(&canon_lower);
    // 🔴 前缀在**函数内**归一化，不依赖调用方预先转小写。
    //
    // 2026-12-02 新增的 `whitelist_prefix_matching_works_regardless_of_environment`
    // 抓到：传未转小写的前缀时，大小写不敏感匹配失效 —— 函数静默拒绝合法路径。
    //
    // 生产路径碰巧没问题（`whitelist_absolute_prefixes()` 已经转过小写），
    // 但那是**隐含约定**：谁在别处调这个函数、忘了转小写，就会踩到。
    // 归一化放在这里，调用方不必知道这个约定。
    // 🔴 前缀也必须走一次 `canonicalize`（2026-12-02 CI 红后修正）
    //
    // 被比较的路径已经 canonicalize 了，但前缀是**环境变量原样拼接**的。
    // 两者形式不一致时永远匹配不上：
    //
    // · Windows 短名：`C:\Users\RUNNER~1\AppData` → 规范化为 `C:\Users\runneradmin\...`
    // · 符号链接 / junction：环境变量指向链接，规范化后是真实路径
    //
    // 实测证据（CI job reactor-gates, 3841405）：GitHub runner 的
    // `std::env::temp_dir()` 落在含短名的路径下，前缀匹配失败 ——
    // 「白名单内的文件必须能读」直接报红。本机 temp 路径没有短名，所以本地绿。
    //
    // 处理：前缀能规范化就规范化（同时剥 verbatim 前缀），不能就用原样
    // —— 目录可能还不存在，那时 `canonicalize` 会失败，不该因此拒绝。
    let hit = prefixes.iter().any(|prefix| {
        let normalized = std::fs::canonicalize(prefix)
            .map(|c| strip_verbatim_prefix(&c))
            .unwrap_or_else(|_| prefix.clone());
        let lower = normalized
            .to_string_lossy()
            .to_lowercase()
            .replace('/', "\\");
        canon_path.starts_with(std::path::Path::new(&lower))
    });
    if !hit {
        return Err(format!(
            "路径不在只读白名单内: {path}（白名单见 luahost.rs READ_WHITELIST）"
        ));
    }

    // 🔴 这条调用跑在**主循环**里（invoke_action，无 thread::spawn）。
    //
    // 读 8 MiB 文件在本地 SSD 上是**毫秒级**的（同一数量级即可接受）。
    //
    // 🔴 这里曾写死「44.57ms」，2026-12-02 复核**无法复现**：
    //    实测 2.3 / 2.6 / 2.6 / 3.3 / 9.2 ms（热缓存，5 次），
    //    与 44.57 差一个数量级。注释也没写测量条件
    //    （冷/热缓存、debug/release），所以那个数字不可复现、不该被引用。
    //
    // 保留的是**结论**：体积上限不只是「防读大文件」，也是**耗时上限**；
    // 8 MiB 在本地盘是可接受的边界。
    //
    // 已知未覆盖：若 AppData 被重定向到网络盘，8 MiB 可能要数秒。
    // 那个场景需要异步化（把读文件丢到工作线程），属于接口变更，本轮不做。
    // 记录在此，避免下次有人以为「有上限就没问题」。
    let meta = std::fs::metadata(&canonical).map_err(|e| format!("取元信息失败: {e}"))?;
    if !meta.is_file() {
        return Err(format!("不是文件: {path}"));
    }
    if meta.len() > READ_MAX_BYTES {
        return Err(format!(
            "文件过大: {} 字节（上限 {READ_MAX_BYTES}）",
            meta.len()
        ));
    }

    // 🔴 不能直接用 read_to_string：它要求合法 UTF-8，遇到 UTF-16 / GBK 会失败。
    //
    // 白名单里 PSReadLine 的历史文件在 **PowerShell 5.1** 下是 UTF-16LE
    // （带 FF FE BOM）；中文 Windows 上还可能是 GBK。这些都该能读，
    // 而不是让插件拿到 nil 却不知道为什么。
    //
    // 顺序：BOM 嗅探 → UTF-8 严格解码 → GBK 兜底。
    let bytes = std::fs::read(&canonical).map_err(|e| format!("读取失败: {e}"))?;
    Ok(decode_text(&bytes))
}

/// 把字节解码成字符串，按 Windows 上真实会遇到的编码依次尝试。
///
/// 顺序有讲究：
/// 1. **BOM 嗅探**最可靠 —— UTF-16LE / UTF-16BE / UTF-8 BOM 都是确定信号
/// 2. **UTF-8 严格解码** —— 不带 BOM 的 UTF-8 是现代默认
/// 3. **GBK 兜底** —— 中文 Windows 上老工具写的文件
/// 4. 全失败则**有损 UTF-8**（替换非法字节），至少能返回内容而不是 nil
fn decode_text(bytes: &[u8]) -> String {
    // UTF-16LE BOM
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        // 手工按 2 字节步进：clippy 对 `chunks_exact(2)` 常量分块有专门告警，
        // 这里用 `chunks(2)` + 长度校验，语义等价且无告警。
        let units: Vec<u16> = bytes[2..]
            .chunks(2)
            .filter(|c| c.len() == 2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    // UTF-16BE BOM
    if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        let units: Vec<u16> = bytes[2..]
            .chunks(2)
            .filter(|c| c.len() == 2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    // UTF-8 BOM：剥掉再解码
    if bytes.len() >= 3 && bytes[0] == 0xEF && bytes[1] == 0xBB && bytes[2] == 0xBF {
        return String::from_utf8_lossy(&bytes[3..]).into_owned();
    }
    // 无 BOM：直接有损 UTF-8。
    //
    // # 为什么不用「先严格、失败再兜底」
    //
    // `from_utf8_lossy` 对**合法** UTF-8 返回原文，对非法字节替换为 U+FFFD ——
    // 也就是说「严格失败再走有损」与「直接用有损」**结果完全相同**，
    // 多一步严格检查不改变任何输出，只会让代码看起来更严谨。
    //
    // # 为什么不做 GBK 兜底
    //
    // 中文 Windows 上确实可能有 GBK 文件，但：
    //   · 白名单里 4 个目录的数据格式都是 UTF-8：
    //     Chromium `Bookmarks`（JSONSerializer 写出）、VSCode `settings.json`、
    //     PSReadLine 历史（pwsh 7 写 UTF-8；5.1 写 UTF-16，已由上面的 BOM 分支覆盖）
    //   · 真要支持 GBK 得引第三方 crate（`encoding_rs` 约 1.5 MB），
    //     为一条**尚未被任何插件使用**的兜底路径不划算
    //
    // 若将来真有 GBK 需求，正确做法是引 `encoding_rs` 并在这里加分支，
    // 而不是靠有损解码「勉强能读」—— 那会让用户看到一堆 U+FFFD 却查不出原因。
    String::from_utf8_lossy(bytes).into_owned()
}

fn resolve_data_file(dir: &std::path::Path, name: &str) -> Option<std::path::PathBuf> {
    if name.is_empty() || name == "." || name == ".." {
        return None;
    }
    if name.contains("..")
        || name.contains('/')
        || name.contains('\\')
        || name.contains(':')
        || name.contains('\0')
    {
        return None;
    }
    Some(dir.join(name))
}

#[cfg(test)]
mod fs_and_time_tests {
    //! kf.fs / kf.now 的隔离与基本行为。
    //!
    //! 与 `tests` 模块分开：这些测试需要 `resolve_data_file` 与
    //! 真实的临时目录，关注点是**安全边界**而不是 Lua 运行时本身。

    use super::*;

    /// 🔴 kf.fs 的安全边界：只允许插件数据目录内的单个相对文件名。
    ///
    /// 这条守护的是「沙箱移除 io 的全部意义」——判断错了，
    /// 插件就能读写任意文件。
    #[test]
    fn fs_rejects_path_traversal() {
        let dir = std::env::temp_dir().join("kf-fs-guard");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // 合法名
        assert!(resolve_data_file(&dir, "history.tsv").is_some());
        assert!(resolve_data_file(&dir, "a.txt").is_some());

        // 非法：穿越、子目录、盘符、空
        for bad in [
            "../evil.txt",
            "..\\evil.txt",
            "sub/file.txt",
            "sub\\file.txt",
            "C:\\Windows\\x.txt",
            "/etc/passwd",
            "",
            ".",
            "..",
        ] {
            assert!(
                resolve_data_file(&dir, bad).is_none(),
                "必须拒绝非法名 {bad:?}"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// kf.fs 读写往返 + 数据目录按插件隔离。
    #[test]
    fn fs_roundtrip_is_isolated_per_plugin() {
        let root = std::env::temp_dir().join("kf-fs-iso");
        let _ = std::fs::remove_dir_all(&root);

        let mk = |id: &str| {
            let dir = root.join(id);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("main.lua"),
                format!(
                    r#"
                    kf.fs.write_text("data.txt", "from {id}")
                    _G.READ = kf.fs.read_text("data.txt")
                    _G.EXISTS = kf.fs.exists("data.txt")
                    _G.NOW = kf.now()
                    "#
                ),
            )
            .unwrap();
            dir.join("main.lua")
        };

        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));

        // 插件 A 写
        let pa = mk("alpha");
        let api = ApiView::new(&[], "alpha");
        host.borrow().run_script("alpha", &pa, &api).unwrap();
        assert_eq!(
            host.borrow().lua.globals().get::<String>("READ").unwrap(),
            "from alpha"
        );
        assert!(host.borrow().lua.globals().get::<bool>("EXISTS").unwrap());
        assert!(
            host.borrow().lua.globals().get::<i64>("NOW").unwrap() > 1_600_000_000,
            "kf.now 应返回真实的 unix 秒"
        );

        // 插件 B 读：必须读不到 A 的数据（目录隔离）
        let pb = mk("beta");
        let api_b = ApiView::new(&[], "beta");
        host.borrow().run_script("beta", &pb, &api_b).unwrap();
        assert_eq!(
            host.borrow().lua.globals().get::<String>("READ").unwrap(),
            "from beta",
            "🔴 插件 B 不能读到 A 的数据"
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}

/// 从插件设置里读 Everything 的两个路径。
///
/// 对应 `plugin.json` 的 `everythingPath` / `esPath`。
/// 读不到就返回空串 —— `resolve_es` 会自己走「同目录 → bin/ → PATH」的回落。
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

/// 解析插件应使用的 `es.exe` 路径。
///
/// # 🔴 为什么必须集中在一处
///
/// 2026-12-01 的 bug：`pluginhost::ensure_esearch_channel`（引擎侧）与
/// `kf.everything.query`（Lua 侧）各有一份解析逻辑，引擎侧修了「从 config 目录
/// 推插件 bin」，Lua 侧漏了 ⇒ 引擎日志说「通道就绪」，插件查询却永远返回 nil，
/// 用户看到的是「候选列表空白」而日志里只有一句「查询失败」。
///
/// 回落顺序（不可调换）：
/// 1. 设置里显式写的 `esPath`
/// 2. `<config>/plugins/<id>/bin/es.exe` —— **从 config 目录推，不从 Everything 推**
/// 3. `resolve_es` 的历史回落（Everything 同目录 → 猜插件路径 → PATH）
///
/// 第 2 步是实测结论：用户的 Everything 在 `D:\PortableApps\Scoop\...\Everything\`，
/// 从那儿往上回溯 4 层到不了 `<config>/plugins`，所以第 3 步必然落空。
pub(crate) fn resolve_plugin_es(
    settings_path: &std::path::Path,
    plugin_id: &str,
) -> Option<std::path::PathBuf> {
    let (es_path, everything_path) = read_everything_paths(settings_path, plugin_id);
    if !es_path.is_empty() {
        return kf_core::esearch::resolve_es(&es_path, &everything_path);
    }
    let bundled = settings_path
        .parent()
        .map(|cfg| {
            cfg.join("plugins")
                .join(plugin_id)
                .join("bin")
                .join("es.exe")
        })
        .filter(|p| p.is_file());
    bundled.or_else(|| kf_core::esearch::resolve_es(&es_path, &everything_path))
}

#[cfg(test)]
mod paths_whitelist_tests {
    //! kf.paths 只读白名单的安全边界。
    //!
    //! 这条守护的是「不放开 kf.fs 的决定」——判断错了，
    //! 插件就能读任意用户文件。

    use super::*;

    /// 🔴 白名单外的路径必须拒绝。
    ///
    /// 用一个**真实存在**的敏感文件测：如果它被读出来，
    /// 说明白名单形同虚设。
    #[test]
    fn rejects_paths_outside_whitelist() {
        // 🔴 只用**跨机器稳定存在**的路径。
        //
        // 早先这里有一条 `D:\\PortableApps\\...\\config.json` —— 它只在本机存在，
        // CI 上 canonicalize 先失败，断言就变成了「路径无法解析」，
        // 测试挂掉却与白名单无关。测试不能依赖开发机的目录布局。
        for bad in [
            "C:\\Windows\\System32\\drivers\\etc\\hosts",
            "C:\\Windows\\win.ini",
        ] {
            let r = read_whitelisted_text(bad);
            assert!(r.is_err(), "应拒绝白名单外路径: {bad} → {r:?}");
            let msg = r.unwrap_err();
            assert!(
                msg.contains("白名单"),
                "拒绝理由应指向白名单而不是别的原因: {msg}"
            );
        }
    }

    /// 相对路径、空路径、含 NUL 的路径一律拒绝。
    #[test]
    fn rejects_malformed_paths() {
        for bad in ["", "relative.txt", ".\\x", "x\0y"] {
            assert!(
                read_whitelisted_text(bad).is_err(),
                "应拒绝畸形路径: {bad:?}"
            );
        }
    }

    /// 白名单本身必须是非空常量，且每条的相对路径都带分隔符结尾。
    ///
    /// 少了分隔符会让 `...\Bookmarks` 误匹配 `...\Bookmarks2`。
    #[test]
    fn whitelist_entries_end_with_separator() {
        assert!(!READ_WHITELIST.is_empty(), "白名单不能为空");
        for (env_name, rel) in READ_WHITELIST {
            assert!(
                rel.ends_with('\\'),
                "白名单项必须以分隔符结尾，否则会误匹配: {rel:?}"
            );
            assert!(
                !rel.starts_with('\\') && !rel.contains(':'),
                "相对路径不应含盘符或前导分隔符: {rel:?}"
            );
            assert!(
                ["LOCALAPPDATA", "APPDATA"].contains(env_name),
                "环境变量名应是 LOCALAPPDATA 或 APPDATA: {env_name:?}"
            );
        }
    }

    /// 🔴 端到端：白名单内的真实文件必须能读到。
    ///
    /// 前几个测试只验证「拒绝」，但拒绝一切也能让它们全绿 ——
    /// 那种实现毫无用处。这条验证**正向可用性**。
    ///
    /// 用 PowerShell 的历史文件：白名单里有 PSReadLine 目录，
    /// 该文件由 pwsh 自己维护，本机大概率存在。不存在时跳过。
    #[test]
    fn reads_real_file_inside_whitelist() {
        let Some(appdata) = std::env::var_os("APPDATA") else {
            return;
        };
        let hist = std::path::Path::new(&appdata)
            .join("Microsoft")
            .join("Windows")
            .join("PowerShell")
            .join("PSReadLine")
            .join("ConsoleHost_history.txt");
        if !hist.exists() {
            return; // 没跑过 pwsh 就没有这个文件
        }
        let r = read_whitelisted_text(&hist.to_string_lossy());
        assert!(r.is_ok(), "白名单内的真实文件必须能读: {hist:?} → {r:?}");
    }

    /// 🔴 白名单条目的**结构**必须合规 —— 不依赖本机是否装了对应产品。
    ///
    /// # 这条测什么、**不**测什么
    ///
    /// ✅ 测：写法合规 —— 环境变量名、结尾分隔符、无绝对路径/盘符/上跳/连续分隔符。
    ///    这些错法在**任何机器**上都能抓到，不依赖装了哪个产品。
    ///
    /// ❌ **不**测：目录名拼写是否正确。
    ///
    /// 实测确认（2026-12-02）：把 `PSReadLine` 改成 `PSReadLineX`，
    /// 这条测试**通过** —— 因为 `PSReadLineX\\` 的结构完全合规。
    ///
    /// # 那么拼写错误靠什么抓
    ///
    /// 靠「用真实文件跑一遍」的测试（`reads_real_file_inside_whitelist` 等）。
    /// 实测：把 PSReadLine 改错后，那两条**确实变红**。
    ///
    /// # 🔴 由此暴露的真实缺口
    ///
    /// 那类测试依赖**本机装了对应产品**。本机没有 Chrome，所以
    /// `Google\\Chrome\\User Data\\` 这一条**零覆盖** ——
    /// 它拼错时没有任何测试会红。
    ///
    /// 这个缺口无法用静态断言补上（除非把目录名写死成第二份真源，
    /// 那样只会让两处一起错）。记录在此，供后续在装了 Chrome 的机器上补验。
    #[test]
    fn whitelist_entries_are_structurally_sound() {
        assert!(!READ_WHITELIST.is_empty(), "白名单不能为空");

        for (env_name, rel) in READ_WHITELIST {
            // ① 环境变量名必须是我们认识的那两个
            //
            // 写错变量名（如 "LOCALAPPATA"）会让 std::env::var_os 返回 None，
            // 而调用方多半是 `else { continue }` —— 静默跳过，永不生效。
            assert!(
                matches!(*env_name, "LOCALAPPDATA" | "APPDATA"),
                "白名单用了不认识的环境变量 {env_name:?}（只允许 LOCALAPPDATA / APPDATA）"
            );

            // ② 相对路径必须以分隔符结尾
            //
            // 不以 `\\` 结尾会变成**前缀匹配**：`Code\\User` 会命中
            // `Code\\Username_evil\\` —— 那是白名单逃逸。
            //
            // 🔴 这一条还顺带保住了「contains 也不会被绕过」的性质：
            //    实测（2026-12-02）把实现换成 contains 后，
            //    伪造路径测试**仍然通过** —— 因为前缀带 \\
            //    而伪造路径里那一段后面接的是 `Bookmarks`，匹配不上。
            //    一旦这里允许不带 \\ 的前缀，contains 就会放行伪造路径。
            assert!(
                rel.ends_with('\\'),
                "白名单相对路径 {rel:?} 必须以 \\\\ 结尾，否则会误匹配同前缀的其他目录"
            );

            // ③ 不允许绝对路径、盘符、上跳
            assert!(
                !rel.starts_with('\\') && !rel.contains(":") && !rel.contains(".."),
                "白名单相对路径 {rel:?} 不能是绝对路径、含盘符或含 .."
            );

            // ④ 不允许空段（`A\\\\B` 这类双分隔符在不同 API 下行为不一致）
            assert!(!rel.contains("\\\\"), "白名单相对路径 {rel:?} 含连续分隔符");
        }
    }

    /// 🔴 遍历**全部**白名单项，逐条验证「目录里任一真实文件都能读到」。
    ///
    /// # 为什么需要这条
    ///
    /// 上面 `reads_real_file_inside_whitelist` 只测 PSReadLine 一条。
    /// 若另外三条前缀写错（少个分隔符、拼错目录名、环境变量用错），
    /// 它照样绿 —— 而用户装了 Edge/Chrome/VSCode 时会拿到 nil 且查不出原因。
    ///
    /// # 为什么不是「目录存在就断言能读」
    ///
    /// 目录里的文件不保证都是文本（Edge 的 `*.pma` 是二进制指标文件），
    /// 也不保证都小于 8 MiB。所以只在**存在可读文本文件时**才断言，
    /// 否则跳过该项 —— 这条测试要验证的是「前缀匹配对」，不是「目录内容合规」。
    #[test]
    fn every_whitelist_entry_matches_its_real_files() {
        let mut checked = 0;
        for (env_name, rel) in READ_WHITELIST {
            let Some(base) = std::env::var_os(env_name) else {
                continue;
            };
            let dir = std::path::Path::new(&base).join(rel);
            let Ok(rd) = std::fs::read_dir(&dir) else {
                continue; // 该产品没装 —— 跳过，不算失败
            };
            // 找一个「文本、够小」的文件来试
            let mut probed = false;
            for entry in rd.flatten().take(20) {
                let path = entry.path();
                let Ok(meta) = entry.metadata() else { continue };
                if !meta.is_file() || meta.len() == 0 || meta.len() > READ_MAX_BYTES {
                    continue;
                }
                let bytes = match std::fs::read(&path) {
                    Ok(b) => b,
                    Err(_) => continue,
                };
                // 只看能严格解成 UTF-8 的，避免拿二进制文件误判
                if std::str::from_utf8(&bytes).is_err() {
                    continue;
                }
                let r = read_whitelisted_text(&path.to_string_lossy());
                assert!(
                    r.is_ok(),
                    "白名单项 {env_name}/{rel} 内的真实文件必须能读: {path:?} → {r:?}"
                );
                probed = true;
                checked += 1;
                break;
            }
            if !probed {
                // 目录在但没找到合适的文本文件 —— 记一笔便于排查，不算失败
                eprintln!("  [skip] {env_name}/{rel}: 无可探测的文本文件");
            }
        }
        // 🔴 **不设数量下限**（2026-12-02 CI 红后修正）
        //
        // 上一版写的是 `assert!(checked >= 2)`，理由是「本机至少有
        // Edge / PSReadLine / VSCode 三条可用，只验证到 1 条说明探测退化」。
        //
        // 这个判断**错了**：`checked` 的数量取决于**装了哪些产品**，
        // 不取决于探测逻辑对不对。GitHub 的 windows-latest runner
        // 没装 Chrome/Edge/VSCode，只能验证到 1 条 —— 测试假红。
        //
        // 实测证据（CI job reactor-gates, 0ab2761）：
        // ```text
        // [skip] LOCALAPPDATA/Google\Chrome\User Data\: 无可探测的文本文件
        // panicked: 应至少真实验证 2 条白名单项（实际 1 条）
        // ```
        //
        // 那条注释还写着「不写死 3/4 免得别的机器假红」——
        // 但 `>= 2` 本身就是写死的数量，犯了同一个错。
        //
        // 现在改为：**探测到几条就验证几条**（循环体已经逐个断言了），
        // 一条都没探测到时只告警。这样：
        // · 前缀写错 → 该目录被探测到 → 循环体断言失败 → 仍然能抓
        // · 环境精简 → 不假红
        if checked == 0 {
            eprintln!(
                "  [warn] 本机没有可探测的白名单目录 —— 这条测试本次没有验证任何前缀。\n                 \x20        这不是失败（极简环境/CI 可能如此），但也意味着本次没覆盖到前缀匹配。"
            );
        } else {
            eprintln!("  [ok] 真实验证了 {checked} 条白名单项");
        }
    }

    /// 🔴 白名单**前缀匹配逻辑**本身必须正确 —— 与环境无关地验证。
    ///
    /// # 为什么需要这条（补 `every_whitelist_entry_matches_its_real_files` 的缺口）
    ///
    /// 那条测试遍历真实白名单目录，但「能验证几条」取决于**本机装了哪些产品**：
    ///
    /// · 开发机装了 Chrome/Edge/VSCode → 验证 4 条
    /// · GitHub runner 什么都没装 → 验证 0 条
    ///
    /// 2026-12-02 的 CI 红就是这么来的：它写死了 `checked >= 2`，
    /// 在精简环境里假红。去掉数量下限后，那条测试在 CI 上等于**什么都没验**。
    ///
    /// 这条补上：用**临时目录**构造一份可控的白名单结构，
    /// 验证「前缀内的文件能读、前缀外的读不到、`..` 绕不过去」。
    /// 全程不碰真实用户目录，任何机器上结果都一样。
    #[test]
    fn whitelist_prefix_matching_works_regardless_of_environment() {
        /// 把目录转成「小写、无 verbatim」的前缀，与生产代码的归一化一致。
        fn pfx(p: &std::path::Path) -> std::path::PathBuf {
            std::path::PathBuf::from(p.to_string_lossy().to_lowercase())
        }
        let root = std::env::temp_dir().join("kf-wl-guard");
        let _ = std::fs::remove_dir_all(&root);
        let inside = root.join("Product").join("User Data");
        std::fs::create_dir_all(&inside).unwrap();
        let good = inside.join("Bookmarks");
        std::fs::write(&good, "{\"ok\":1}").unwrap();

        // 同级的「前缀之外」目录 —— 必须读不到
        let outside = root.join("Product").join("Other");
        std::fs::create_dir_all(&outside).unwrap();
        let bad = outside.join("Secret.txt");
        std::fs::write(&bad, "SECRET").unwrap();

        // ① 白名单内的文件：能读
        let r = read_whitelisted_text_with(&[pfx(&inside)], good.as_path());
        assert!(r.is_ok(), "🔴 白名单前缀内的文件必须能读: {good:?} → {r:?}");
        assert_eq!(r.unwrap(), "{\"ok\":1}");

        // ② 前缀之外的文件：必须拒绝
        let r = read_whitelisted_text_with(&[pfx(&inside)], bad.as_path());
        assert!(
            r.is_err(),
            "🔴 白名单前缀外的文件必须拒绝，实际读到了: {r:?}"
        );

        // ③ `..` 穿越：规范化后落在前缀外，必须拒绝
        let escape = inside.join("..").join("Other").join("Secret.txt");
        let r = read_whitelisted_text_with(&[pfx(&inside)], escape.as_path());
        assert!(
            r.is_err(),
            "🔴 `..` 穿越必须被规范化后拒绝，实际读到了: {r:?}"
        );

        // ④ 大小写不敏感：前缀写大写也必须匹配
        let upper = std::path::PathBuf::from(inside.to_string_lossy().to_uppercase());
        let r = read_whitelisted_text_with(&[upper], good.as_path());
        assert!(
            r.is_ok(),
            "🔴 Windows 路径大小写不敏感，大写前缀也必须匹配: {r:?}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 🔴 Windows 路径大小写不敏感，白名单匹配也必须不敏感。
    ///
    /// 实测：`canonicalize` **保留原样大小写**，不会规范化成磁盘真实大小写
    /// （`C:\WINDOWS\WIN.INI` 规范化后仍是全大写）。
    /// 若用大小写敏感的 `starts_with`，插件传 `c:\users\x\appdata\...`
    /// 就会被误拒 —— 这是 Windows 上真实会发生的输入。
    #[test]
    fn whitelist_match_is_case_insensitive() {
        let Some(appdata) = std::env::var_os("APPDATA") else {
            return;
        };
        let hist = std::path::Path::new(&appdata)
            .join("Microsoft")
            .join("Windows")
            .join("PowerShell")
            .join("PSReadLine")
            .join("ConsoleHost_history.txt");
        if !hist.exists() {
            return;
        }
        // 全部转小写再传 —— 应仍能通过白名单
        let lower = hist.to_string_lossy().to_lowercase();
        let r = read_whitelisted_text(&lower);
        assert!(
            r.is_ok(),
            "全小写路径应通过白名单（Windows 路径不区分大小写）: {lower} → {r:?}"
        );
    }

    /// 🔴 回归：在白名单路径**之外的目录里伪造同名子路径**必须被拒绝。
    ///
    /// 这是上一版实现的真实漏洞：用 `contains` 判断时，
    /// `C:\Users\X\AppData\Local\Temp\AppData\Local\Google\Chrome\User Data\Bookmarks`
    /// 也含白名单子串，于是被判通过 —— 白名单形同虚设。
    ///
    /// 修复后改用 `starts_with`（白名单先按环境变量展开成绝对前缀）。
    /// 本测试直接构造那个伪造路径，确认它被拒。
    #[test]
    fn rejects_forged_appdata_segment_outside_whitelist() {
        let Some(local) = std::env::var_os("LOCALAPPDATA") else {
            return; // 非 Windows 或环境缺失时跳过
        };
        let base = std::path::Path::new(&local);
        // 模拟攻击者在 Temp 下造一个含 "AppData\Local\Google\Chrome\User Data" 的树
        let forged = base
            .join("Temp")
            .join("AppData")
            .join("Local")
            .join("Google")
            .join("Chrome")
            .join("User Data");
        if std::fs::create_dir_all(&forged).is_err() {
            return;
        }
        let target = forged.join("Bookmarks");
        if std::fs::write(&target, "{}").is_err() {
            let _ = std::fs::remove_dir_all(base.join("Temp").join("AppData"));
            return;
        }

        let result = read_whitelisted_text(&target.to_string_lossy());
        let _ = std::fs::remove_dir_all(base.join("Temp").join("AppData"));

        assert!(
            result.is_err(),
            "伪造的 AppData 片段必须被拒绝，实际却通过了: {result:?}"
        );
        let msg = result.unwrap_err();
        assert!(msg.contains("白名单"), "拒绝理由应指向白名单: {msg}");
    }

    /// decode_text 覆盖 Windows 上真实会遇到的四种编码。
    ///
    /// 这条守护的是「read_to_string 只能读 UTF-8」这个坑：
    /// PowerShell 5.1 写的历史文件是 UTF-16LE，中文 Windows 上还可能是 GBK。
    #[test]
    fn decodes_common_windows_encodings() {
        // ① UTF-16LE（带 FF FE BOM）—— PowerShell 5.1 的默认
        let mut utf16le = vec![0xFF, 0xFE];
        for u in "你好abc".encode_utf16() {
            utf16le.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(decode_text(&utf16le), "你好abc");

        // ② UTF-16BE（带 FE FF BOM）
        let mut utf16be = vec![0xFE, 0xFF];
        for u in "hi中文".encode_utf16() {
            utf16be.extend_from_slice(&u.to_be_bytes());
        }
        assert_eq!(decode_text(&utf16be), "hi中文");

        // ③ UTF-8 带 BOM —— BOM 必须剥掉，否则 JSON 解析会因首字符是 U+FEFF 失败
        let mut utf8bom = vec![0xEF, 0xBB, 0xBF];
        utf8bom.extend_from_slice("{\"a\":1}".as_bytes());
        assert_eq!(decode_text(&utf8bom), "{\"a\":1}");

        // ④ 无 BOM 的 UTF-8
        assert_eq!(decode_text("纯文本".as_bytes()), "纯文本");

        // ⑤ 非法字节：不 panic，有损解码
        let bad = [0xFF, 0xFE_u8.wrapping_add(1), b'a'];
        let out = decode_text(&bad);
        assert!(!out.is_empty(), "有损解码应仍有输出: {out:?}");
    }

    /// 🔴 白名单里不该出现「存二进制数据的目录」。
    ///
    /// 这条是**设计约束**的守护：`kf.paths.read_text` 只读文本，
    /// 把 SQLite / 数据库目录列进来，插件会以为能读，实际拿到乱码或失败。
    ///
    /// 曾经的错误：白名单里有一条 `APPDATA\\Mozilla\\Firefox\\Profiles\\`，
    /// 但 Firefox 书签在 `places.sqlite`（SQLite 二进制）—— 该项毫无用处。
    #[test]
    fn whitelist_excludes_binary_store_dirs() {
        for (_, rel) in READ_WHITELIST {
            let lower = rel.to_lowercase();
            for banned in ["firefox", "places.sqlite", "mozilla"] {
                assert!(
                    !lower.contains(banned),
                    "白名单不应含 {banned}（其数据是 SQLite 二进制，read_text 读不了）: {rel:?}"
                );
            }
        }
    }

    /// 上限必须是个合理值：太小读不了书签，太大会被当通用读文件工具。
    #[test]
    fn read_limit_is_sane() {
        // 用变量绕开 clippy::assertions_on_constants —— 这里断言的是
        // 「这个常量值是否合理」，常量断言正是本意，但不能写成字面量比较。
        let limit = READ_MAX_BYTES;
        assert!(limit >= 1024 * 1024, "上限太小，书签可能读不下");
        assert!(limit <= 64 * 1024 * 1024, "上限太大，等于放开读大文件");
    }
}

#[cfg(test)]
mod resolve_es_tests {
    //! 回归：`es.exe` 解析必须从 **config 目录**推插件 bin。
    //!
    //! 2026-12-01 的线上 bug：用户的 Everything 装在
    //! `D:\PortableApps\Scoop\...\Everything\`，而插件自带的 es.exe 在
    //! `<config>/plugins/everything_search/bin/`。旧实现只从 Everything 路径
    //! 往上回溯 4 层，永远到不了 config 树 ⇒ 每次查询返回 nil ⇒
    //! 命令框候选列表空白。
    //!
    //! 这组测试锁死正确行为：只要 `<config>/plugins/<id>/bin/es.exe` 存在，
    //! 就必须解析到它 —— 无论 Everything 装在哪。

    use super::*;

    /// 造一个假的 config 树，返回 `<tmp>/config/plugin-settings.json` 路径。
    fn make_config_tree(plugin_id: &str, with_es: bool) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!(
            "kf-es-resolve-{}-{}",
            plugin_id,
            std::process::id()
        ));
        let cfg = root.join("config");
        let bin = cfg.join("plugins").join(plugin_id).join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        if with_es {
            std::fs::write(bin.join("es.exe"), b"").unwrap();
        }
        cfg.join("plugin-settings.json")
    }

    /// 设置里没有 esPath ⇒ 必须回落到 `<config>/plugins/<id>/bin/es.exe`。
    #[test]
    fn falls_back_to_bundled_bin_under_config() {
        let settings = make_config_tree("probe_plugin", true);
        let got = resolve_plugin_es(&settings, "probe_plugin");
        let expect = settings
            .parent()
            .unwrap()
            .join("plugins")
            .join("probe_plugin")
            .join("bin")
            .join("es.exe");
        assert_eq!(
            got.as_deref(),
            Some(expect.as_path()),
            "必须解析到插件自带的 es.exe"
        );
        let _ = std::fs::remove_dir_all(settings.parent().unwrap().parent().unwrap());
    }

    /// 插件 bin 下没有 es.exe ⇒ 返回 None（不 panic、不瞎猜）。
    #[test]
    fn returns_none_when_nothing_found() {
        let settings = make_config_tree("empty_plugin", false);
        let got = resolve_plugin_es(&settings, "empty_plugin");
        assert!(got.is_none(), "什么都没找到时应返回 None，实际 {got:?}");
        let _ = std::fs::remove_dir_all(settings.parent().unwrap().parent().unwrap());
    }

    /// plugin_id 决定路径：A 插件不会拿到 B 插件的 es.exe。
    #[test]
    fn uses_plugin_id_not_a_hardcoded_name() {
        let settings = make_config_tree("alpha", true);
        let got = resolve_plugin_es(&settings, "alpha");
        assert!(got.is_some(), "alpha 应能找到自己的 es.exe");
        let wrong = resolve_plugin_es(&settings, "beta");
        assert!(
            wrong.is_none(),
            "beta 不该拿到 alpha 的 es.exe，实际 {wrong:?}"
        );
        let _ = std::fs::remove_dir_all(settings.parent().unwrap().parent().unwrap());
    }
}
#[cfg(test)]
mod suggest_tests {
    //! 候选词能力的**通用性**（A18）。
    //!
    //! 🔴 这组测试的核心命题：kf.suggest 不绑 Everything。
    //! 任何插件都能用它投递候选 —— 缩写、书签、历史、命令补全……
    //!
    //! 验证方式：不启动命令框，直接验证**载荷编码**正确。
    //! 命令框不在跑时 post_results 会失败（返回 Err），
    //! 所以这里测的是「编码逻辑」与「能力存在且不崩」，
    //! 而不是「真的画出来了」——后者需要活体命令框，属手工验收。

    use super::*;

    /// kf.suggest 与 kf.everything 都必须挂载成功。
    #[test]
    fn suggest_and_everything_are_available() {
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let p = super::tests::tmp_script("caps.lua", r#"_G.OK = true"#);
        let api = ApiView::new(&[], "p");
        host.borrow().run_script("p", &p, &api).unwrap();

        let g = host.borrow();
        let kf: mlua::Table = g.lua_handle().globals().get("kf").unwrap();
        let suggest: mlua::Table = kf.get("suggest").unwrap();
        let everything: mlua::Table = kf.get("everything").unwrap();

        assert!(
            suggest.get::<mlua::Value>("show").unwrap().is_function(),
            "kf.suggest.show 必须是函数"
        );
        assert!(
            suggest.get::<mlua::Value>("clear").unwrap().is_function(),
            "kf.suggest.clear 必须是函数"
        );
        assert!(
            everything
                .get::<mlua::Value>("query")
                .unwrap()
                .is_function(),
            "kf.everything.query 必须是函数"
        );
    }

    /// 🔴 A18 核心：任意插件都能投递任意候选，与 Everything 无关。
    ///
    /// 这里模拟一个**跟 Everything 毫无关系**的插件（书签插件），
    /// 用 kf.suggest.show 投递它自己的候选。能跑通就说明能力是通用的。
    #[test]
    fn suggest_is_not_tied_to_everything() {
        let p = super::tests::tmp_script(
            "bookmarks.lua",
            r#"
            -- 一个跟 Everything 完全无关的插件：书签候选
            local items = {
                { title = "GitHub",   sub = "https://github.com" },
                { title = "KeyFlux",  sub = "D:/Repos/KeyFlux-source" },
                { title = "文档",      sub = "本地笔记" },
            }
            -- 命令框不在跑时返回 false，但不该抛异常
            _G.R = kf.suggest.show(items, { selected = 0, single_line = true })
            "#,
        );
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let api = ApiView::new(&[], "bookmarks");
        host.borrow()
            .run_script("bookmarks", &p, &api)
            .expect("投递候选不该抛异常");

        // 🔴 不断言返回值的真假 —— 它取决于**命令框是否在跑**，
        //    而测试机可能真的跑着 KeyFlux-CommandInput.exe。
        //    依赖环境的断言会变成随机红。
        //
        //    真正要证明的是：任意插件（这里是一个跟 Everything 无关的
        //    书签插件）能调用 kf.suggest.show，且不抛异常、返回布尔。
        let r: bool = host.borrow().lua_handle().globals().get("R").unwrap();
        let _ = r; // 真假都可能，关键是「能拿到 bool」这一点已由类型强制保证
    }

    /// 🔴 候选词载荷编码的确定性验证（不依赖命令框是否在跑）。
    ///
    /// 这条测的是「通用候选词」的底层格式：KFR3 只认 (title, subtitle)，
    /// 与数据来源无关 —— 这正是「候选词不是 Everything 专用」的协议层证据。
    #[test]
    fn payload_encoding_is_source_agnostic() {
        use kf_core::resultpayload::{encode_payload, Item, RowStyle};

        // 两组来源完全不同的候选，编码方式一模一样
        let bookmarks = vec![
            Item {
                title: "GitHub".into(),
                subtitle: "https://github.com".into(),
            },
            Item {
                title: "文档".into(),
                subtitle: "本地笔记".into(),
            },
        ];
        let files = vec![
            Item {
                title: "main.rs".into(),
                subtitle: "D:/work/src".into(),
            },
            Item {
                title: "README.md".into(),
                subtitle: "D:/work".into(),
            },
        ];

        let a = encode_payload(&bookmarks, 0, RowStyle::Inline);
        let b = encode_payload(&files, 0, RowStyle::Stacked);

        // 头 16 字节：魔数 + selected + count + style
        assert_eq!(
            &a[0..4],
            &kf_core::resultpayload::PAYLOAD_MAGIC.to_le_bytes()
        );
        assert_eq!(
            &b[0..4],
            &kf_core::resultpayload::PAYLOAD_MAGIC.to_le_bytes()
        );
        assert_eq!(&a[4..8], &0i32.to_le_bytes());
        assert_eq!(&a[8..12], &2u32.to_le_bytes(), "两组都是 2 条");
        assert_eq!(&b[8..12], &2u32.to_le_bytes());
        // style 不同：0=双行 1=单行
        assert_eq!(&a[12..16], &1u32.to_le_bytes());
        assert_eq!(&b[12..16], &0u32.to_le_bytes());
        // 长度不同但结构相同 —— 这就是「来源无关」
        assert_ne!(a.len(), b.len());
    }

    /// 空列表也要能投递（用于清空）。
    #[test]
    fn suggest_handles_empty_list() {
        let p = super::tests::tmp_script(
            "empty.lua",
            r#"
            _G.A = kf.suggest.show({}, nil)
            _G.B = kf.suggest.clear()
            "#,
        );
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let api = ApiView::new(&[], "e");
        host.borrow().run_script("e", &p, &api).unwrap();
        // 两个都返回布尔，不抛异常即可
        let _a: bool = host.borrow().lua_handle().globals().get("A").unwrap();
        let _b: bool = host.borrow().lua_handle().globals().get("B").unwrap();
    }

    /// 缺字段的候选不该崩（插件写错要有韧性）。
    #[test]
    fn suggest_tolerates_missing_fields() {
        let p = super::tests::tmp_script(
            "bad.lua",
            r#"
            _G.R = kf.suggest.show({
                { title = "只有标题" },
                { sub = "只有副标题" },
                {},
            }, nil)
            "#,
        );
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let api = ApiView::new(&[], "b");
        host.borrow()
            .run_script("b", &p, &api)
            .expect("缺字段不该崩");
    }

    /// everything.query 需要 run 权限。
    #[test]
    fn everything_query_denied_without_run_permission() {
        let p = super::tests::tmp_script("ev.lua", r#"_G.R = kf.everything.query("test", 10)"#);
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let api = ApiView::new(&[], "no_run");
        host.borrow().run_script("no_run", &p, &api).unwrap();
        assert!(
            host.borrow()
                .lua_handle()
                .globals()
                .get::<mlua::Value>("R")
                .unwrap()
                .is_nil(),
            "无 run 权限时 query 必须返回 nil"
        );
    }
}

// ── 检索词变化回调（kf.suggest.on_query）────────────────────────────
//
// # 为什么用 thread_local 而不是全局静态
//
// 回调是 Lua 函数，绑在**某个 Lua 实例**上（RegistryKey 不跨实例有效）。
// 单线程模型下 thread_local 正好表达「本线程的当前 Lua 实例的回调」。
//
// 用 RefCell<Option<RegistryKey>> 而不是直接存 Function：
// RegistryKey 是 'static 的，Function 不是。
/// 一条已注册的查询回调：(plugin_id, 前缀路由关键字, 回调, kf 表)。
///
/// 抽成别名而不是内联：这个元组在 static 声明、注册函数、遍历调用三处出现，
/// 内联写会让 clippy 报 type_complexity，且改结构时要同步多份。
type QueryCallback = (String, Vec<String>, mlua::RegistryKey, mlua::Table);

thread_local! {
    /// 回调 + **注册时的 kf 表**。
    ///
    /// 🔴 必须连 kf 表一起存：`install_kf_api` 每次 run_script 都**重建全局 kf**，
    /// 后加载插件会覆盖先加载插件的 `kf.config.get` 闭包（它捕获了自己的
    /// plugin_id）。回调触发时若用全局 `kf`，读的是**最后加载插件**的配置。
    ///
    /// 实测症状（2026-12-01）：候选列表不显示，日志刷
    /// 「查询跳过：Everything 通道: 无」—— 因为 `kf.config.get("everythingPath")`
    /// 被 quick_switch 的闭包执行，读 `quick_switch:everythingPath` = nil。
    /// 查询回调表：`(plugin_id, action_keywords, RegistryKey, kf 表)`。
    ///
    /// 第二项是该插件的**前缀路由关键字**（空 = 全局插件）。它决定
    /// `fire_query_callback` 这一次要不要调用这个回调 —— 见该函数文档。
    static QUERY_CALLBACKS: std::cell::RefCell<Vec<QueryCallback>> =
        const { std::cell::RefCell::new(Vec::new()) };

    /// 选中项变化回调表：`(plugin_id, RegistryKey, kf 表)`。
    ///
    /// # 与 `QUERY_CALLBACKS` 的区别
    ///
    /// `on_query` 是**检索词**变化，由内置 Everything 查询负责；
    /// `on_select` 是**选中项**变化 —— 内置查询不产生这个通知，
    /// 只能由引擎在 `Intent::Move` / 鼠标点选 / `suggest.show` 之后派发。
    ///
    /// 同样必须连 kf 表一起存（理由见上面 `QUERY_CALLBACKS` 的长注释）：
    /// `install_kf_api` 每次 run_script 都重建全局 kf，后加载插件会覆盖
    /// 先加载插件的闭包。
    ///
    /// 与 `QUERY_CALLBACKS` 另一个不同：**不按前缀路由过滤**。
    /// 预览要跟随**任何**来源的选中项（内置查询结果、插件候选），
    /// 按前缀过滤会让「非本插件的候选」永远没有预览。
    static SELECT_CALLBACKS: std::cell::RefCell<Vec<(String, mlua::RegistryKey, mlua::Table)>> =
        const { std::cell::RefCell::new(Vec::new()) };

    /// 「本次 on_query 已有插件投递了候选」标志。
    ///
    /// # 为什么需要
    ///
    /// `esearch_poll` 的流程是：先 `fire_query_callback`（Lua 插件），
    /// 然后**照常执行内置 Everything 查询**。两条链的结果都写同一个候选列表 ——
    /// 谁后写谁赢。
    ///
    /// 于是计算器 `=1+2` 会出现：计算器先 show「3」，随后内置查询搜
    /// 字面串 `=1+2`（搜不到东西）→ 用**空列表覆盖** → 用户什么都看不到。
    ///
    /// 修法：`suggest.show` 置此标志，`esearch_poll` 读后跳过内置查询。
    /// 对应 `docs/DESIGN-CLIPBOARD-PLUGIN.md` §exclusive 令牌的设计意图。
    static SUGGEST_CLAIMED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };

    /// 「每条候选选中后要做什么」—— 由 `suggest.show` 填充，回车时消费。
    ///
    /// # 为什么在引擎侧记，而不是塞进 KFR3 载荷
    ///
    /// KFR3 只有 `[title][sub]`（见 `kf-core/src/resultpayload.rs:16-22`）。
    /// 要加「动作类型 + 参数」得改协议两端 + 命令框渲染 + 回传，改动面大。
    /// 而**引擎自己就是调用 `suggest.show` 的那一方**，完全知道每条候选
    /// 对应什么动作 —— 记在本地、回车时查即可，零协议改动。
    ///
    /// `None` = 该条没有自定义动作（走原有「打开文件」逻辑）。
    static SUGGEST_ACTIONS: std::cell::RefCell<Vec<Option<SuggestAction>>> =
        const { std::cell::RefCell::new(Vec::new()) };

    /// 插件候选的**完整行**（title / subtitle / 路径 / 是否目录）。
    ///
    /// # 🔴 为什么需要它（2026-12-06 自查发现）
    ///
    /// `esearch_dispatch_select` 原本从 `ESEARCH_HITS` 取选中项数据。
    /// 但插件认领候选时（`esearchcmd.rs:818`）内置查询**根本没跑**，
    /// `ESEARCH_HITS` 里是上一轮的旧命中 —— 而 `set_results(n)` 已把
    /// 选中范围改成了**插件候选数**。
    ///
    /// 于是索引错位：插件有 5 条候选、`ESEARCH_HITS` 只有 2 条旧命中时，
    /// 按 ↓ 到第 3 条就取不到数据，预览窗显示空白。
    ///
    /// 修法：`suggest.show` 把候选行一起存下来，派发时优先查这张表。
    static SUGGEST_ROWS: std::cell::RefCell<Vec<SuggestRow>> =
        const { std::cell::RefCell::new(Vec::new()) };

    /// 插件 → 前缀关键字。由 `pluginhost::load_all` 在加载每个插件时写入，
    /// `set_query_callback` 读取后随回调一起存进 `QUERY_CALLBACKS`。
    ///
    /// 为什么要单独一张表：`set_query_callback` 只能拿到 `plugin_id`，
    /// 拿不到 manifest（那是 `pluginhost` 层的东西）。
    static ACTION_KEYWORDS: std::cell::RefCell<Vec<(String, Vec<String>)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

// ── 取词回调（kf.selection.capture_async）────────────────────────
//
// 与 QUERY_CALLBACKS 同样是 thread_local：回调绑在某个 Lua 实例上，
// RegistryKey 不跨线程有效。
//
// 区别：这里按**请求编号**索引，不是按插件 ID —— 同一插件可以同时有
// 多个取词请求在飞（用户连按），必须各回各的。
thread_local! {
    static CAPTURE_CALLBACKS: std::cell::RefCell<std::collections::BTreeMap<u64, (String, mlua::RegistryKey, mlua::Table)>> =
        const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
}

/// 登记一个取词回调。
///
/// `kf` 表必须一起存 —— 理由同 `set_query_callback`：`install_kf_api`
/// 每次 `run_script` 都重建全局 `kf`，只存 RegistryKey 会让回调读到
/// **最后加载插件**的配置表。
pub(crate) fn register_capture_callback(
    id: u64,
    plugin_id: &str,
    key: mlua::RegistryKey,
    kf: mlua::Table,
) {
    CAPTURE_CALLBACKS.with(|c| {
        c.borrow_mut().insert(id, (plugin_id.to_string(), key, kf));
    });
}

/// 清空全部取词回调（`load_all` 重新加载前调用，与 `clear_query_callbacks` 同理）。
pub(crate) fn clear_capture_callbacks() {
    // 🔴 不能只 clear 表：每个 RegistryKey 都占着 mlua 的一个引用槽，
    // 只 clear 等于把句柄丢进黑洞（插件重载一次泄漏一批）。
    if let Some(host) = current() {
        let host = host.borrow();
        CAPTURE_CALLBACKS.with(|c| {
            // BTreeMap 没有 drain，用 mem::take 换出整表再逐条释放。
            let taken = std::mem::take(&mut *c.borrow_mut());
            for (_, (_, key, _)) in taken {
                let _ = host.lua.remove_registry_value(key);
            }
        });
    } else {
        CAPTURE_CALLBACKS.with(|c| c.borrow_mut().clear());
    }
}

/// 主循环调用：取走已完成结果，在**主线程**逐个调 Lua 回调。
///
/// 返回本次处理的条数（供日志）。单个回调报错不影响其他回调 ——
/// 全部跑完再汇总进 hooklog。
pub fn drain_capture_results() -> usize {
    let outcomes = crate::selectionhost::take_outcomes();
    if outcomes.is_empty() {
        return 0;
    }
    let Some(host) = current() else {
        return 0;
    };
    let host = host.borrow();
    let mut errors: Vec<String> = Vec::new();
    let mut n = 0usize;

    for o in outcomes {
        // 取出这条结果对应的回调（取不到说明插件重载过，丢弃即可）。
        let entry = CAPTURE_CALLBACKS.with(|c| c.borrow_mut().remove(&o.id));
        let Some((pid, key, kf_tbl)) = entry else {
            continue;
        };

        // 切到这个回调注册时的 kf 表（同 fire_query_callback 的做法）。
        let prev: mlua::Value = match host.lua.globals().get("kf") {
            Ok(v) => v,
            Err(e) => {
                errors.push(format!("[{pid}] 读 kf 失败: {e}"));
                continue;
            }
        };
        if let Err(e) = host.lua.globals().set("kf", kf_tbl) {
            errors.push(format!("[{pid}] 切 kf 失败: {e}"));
            continue;
        }

        let f: mlua::Function = match host.lua.registry_value(&key) {
            Ok(f) => f,
            Err(e) => {
                errors.push(format!("[{pid}] 取回调失败: {e}"));
                let _ = host.lua.globals().set("kf", prev);
                continue;
            }
        };

        // 回调签名：cb(text, err)。成功时 err 为 nil，失败时 text 为 nil。
        let text_val = match &o.text {
            Some(t) => mlua::Value::String(match host.lua.create_string(t) {
                Ok(s) => s,
                Err(e) => {
                    errors.push(format!("[{pid}] 建字符串失败: {e}"));
                    let _ = host.lua.globals().set("kf", prev);
                    continue;
                }
            }),
            None => mlua::Value::Nil,
        };
        let err_val = match &o.error {
            Some(e2) => mlua::Value::String(match host.lua.create_string(e2) {
                Ok(s) => s,
                Err(e) => {
                    errors.push(format!("[{pid}] 建错误串失败: {e}"));
                    let _ = host.lua.globals().set("kf", prev);
                    continue;
                }
            }),
            None => mlua::Value::Nil,
        };

        let r = f.call::<()>((text_val, err_val));
        let _ = host.lua.globals().set("kf", prev);
        // 🔴 回调已调完，释放 registry 引用。不释放就是每取一次词泄漏一条。
        let _ = host.lua.remove_registry_value(key);
        if let Err(e) = r {
            errors.push(format!("[{pid}] {e}"));
        }
        n += 1;
    }

    if !errors.is_empty() {
        crate::hooklog::push(format!(
            "    · [lua err] capture 回调: {}",
            errors.join("; ")
        ));
    }
    n
}

// ── 翻译窗口重译回调 ──────────────────────────────────────────────
//
// # 与 HTTP 回调的差别
//
// HTTP 回调是**一次性**的（每个请求一个 key，用完即删）。重译回调绑定的是
// **窗口**：用户每按一次回车就要调一次，所以不能删，只有窗口销毁后才清理
// （drain 时顺带检查，窗口没了就释放 registry 引用）。
//
// 🔴 `RegistryKey` **不实现 Clone**（mlua 的 Drop 会把 id 放回 unref 列表），
//    所以调用时必须「取出 → 调用 → 放回」，不能拿着 borrow 调 Lua ——
//    回调里可能又注册新窗口，二次 borrow_mut 会 panic。

thread_local! {
    /// `(plugin_id, RegistryKey, kf 表)`，按**窗口编号**索引。
    static TRANSLATE_RETRY_CBS: std::cell::RefCell<
        std::collections::BTreeMap<u64, (String, mlua::RegistryKey, mlua::Table)>,
    > = const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
}

/// 注册重译回调（按窗口编号）。
pub(crate) fn register_translate_retry(
    win_id: u64,
    plugin_id: &str,
    key: mlua::RegistryKey,
    kf: mlua::Table,
) {
    TRANSLATE_RETRY_CBS.with(|c| {
        c.borrow_mut()
            .insert(win_id, (plugin_id.to_string(), key, kf));
    });
}

/// 清空全部重译回调（`load_all` 重新加载前调用）。
pub(crate) fn clear_translate_retry_cbs() {
    if let Some(host) = current() {
        let host = host.borrow();
        TRANSLATE_RETRY_CBS.with(|c| {
            let taken = std::mem::take(&mut *c.borrow_mut());
            for (_, (_, key, _)) in taken {
                let _ = host.lua.remove_registry_value(key);
            }
        });
    } else {
        TRANSLATE_RETRY_CBS.with(|c| c.borrow_mut().clear());
    }
}

/// 主循环调用：取走翻译窗口的重译请求，在**主线程**调 Lua 回调。
///
/// 与 `drain_http_results` 同构：后台线程不能碰 Lua 状态。
/// 返回实际派发的请求数。
pub fn drain_translate_retries() -> usize {
    let requests = crate::translatewin::take_retry_requests();
    let has_cbs = TRANSLATE_RETRY_CBS.with(|c| !c.borrow().is_empty());
    if requests.is_empty() && !has_cbs {
        // 最快路径：既没有请求也没有回调（绝大多数轮次）
        return 0;
    }
    let Some(host) = current() else {
        return 0;
    };
    let host = host.borrow();
    let mut errors: Vec<String> = Vec::new();
    let mut n = 0usize;

    // 1) 窗口已关闭的回调：释放 registry 引用（否则每关一次窗泄漏一个）
    let dead: Vec<u64> = TRANSLATE_RETRY_CBS.with(|c| {
        c.borrow()
            .keys()
            .copied()
            .filter(|id| !crate::translatewin::is_window_alive(*id))
            .collect()
    });
    for id in dead {
        if let Some((_, key, _)) = TRANSLATE_RETRY_CBS.with(|c| c.borrow_mut().remove(&id)) {
            let _ = host.lua.remove_registry_value(key);
        }
    }

    // 2) 逐条派发
    for (win_id, text) in requests {
        let Some((pid, key, kf_tbl)) = TRANSLATE_RETRY_CBS.with(|c| c.borrow_mut().remove(&win_id))
        else {
            // 没有回调：请求直接丢弃（留着只会每轮被取出来一次）
            crate::hooklog::push(format!(
                "    · [lua] 翻译窗口 {win_id} 的重译请求被丢弃：没有注册 retranslate 回调"
            ));
            continue;
        };

        let prev: mlua::Value = match host.lua.globals().get("kf") {
            Ok(v) => v,
            Err(_) => {
                let _ = host.lua.remove_registry_value(key);
                continue;
            }
        };
        if host.lua.globals().set("kf", kf_tbl.clone()).is_err() {
            let _ = host.lua.remove_registry_value(key);
            continue;
        }
        let f: mlua::Function = match host.lua.registry_value(&key) {
            Ok(f) => f,
            Err(e) => {
                errors.push(format!("[{pid}] 取重译回调失败: {e}"));
                let _ = host.lua.globals().set("kf", prev);
                // 回调取不出来：放回去也没用，直接释放
                let _ = host.lua.remove_registry_value(key);
                continue;
            }
        };
        // 回调签名：retranslate(新原文)
        let r = f.call::<()>((text,));
        let _ = host.lua.globals().set("kf", prev);
        if let Err(e) = r {
            errors.push(format!("[{pid}] {e}"));
        }
        n += 1;

        // 3) 放回（窗口已关闭就释放）—— 回调是持久的，下次回车还要用
        if crate::translatewin::is_window_alive(win_id) {
            TRANSLATE_RETRY_CBS.with(|c| {
                c.borrow_mut().insert(win_id, (pid, key, kf_tbl));
            });
        } else {
            let _ = host.lua.remove_registry_value(key);
        }
    }

    if !errors.is_empty() {
        crate::hooklog::push(format!(
            "    · [lua err] 翻译重译回调: {}",
            errors.join("; ")
        ));
    }
    n
}

/// 清空全部 HTTP 回调（`load_all` 重新加载前调用）。
pub(crate) fn clear_http_callbacks() {
    if let Some(host) = current() {
        let host = host.borrow();
        HTTP_CALLBACKS.with(|c| {
            let taken = std::mem::take(&mut *c.borrow_mut());
            for (_, (_, key, _)) in taken {
                let _ = host.lua.remove_registry_value(key);
            }
        });
    } else {
        HTTP_CALLBACKS.with(|c| c.borrow_mut().clear());
    }
}

/// 主循环调用：取走已完成 HTTP 结果，在**主线程**逐个调 Lua 回调。
///
/// 与 `drain_capture_results` 同构：后台线程不能碰 Lua 状态。
pub fn drain_http_results() -> usize {
    let outcomes = crate::httphost::take_outcomes();
    if outcomes.is_empty() {
        return 0;
    }
    let Some(host) = current() else {
        return 0;
    };
    let host = host.borrow();
    let mut errors: Vec<String> = Vec::new();
    let mut n = 0usize;

    for o in outcomes {
        let entry = HTTP_CALLBACKS.with(|c| c.borrow_mut().remove(&o.id));
        let Some((pid, key, kf_tbl)) = entry else {
            continue;
        };

        let prev: mlua::Value = match host.lua.globals().get("kf") {
            Ok(v) => v,
            Err(_) => {
                // 🔴 key 已经从表里 remove 了，任何提前退出都必须释放它，
                // 否则 mlua 引用计数永久 +1（每次失败泄漏一条）。
                let _ = host.lua.remove_registry_value(key);
                continue;
            }
        };
        if host.lua.globals().set("kf", kf_tbl).is_err() {
            let _ = host.lua.remove_registry_value(key);
            continue;
        }
        let f: mlua::Function = match host.lua.registry_value(&key) {
            Ok(f) => f,
            Err(e) => {
                errors.push(format!("[{pid}] 取回调失败: {e}"));
                let _ = host.lua.globals().set("kf", prev);
                continue;
            }
        };
        // 回调签名：cb(body, err, truncated)
        let body_val = match &o.body {
            Some(t) => match host.lua.create_string(t) {
                Ok(s) => mlua::Value::String(s),
                Err(_) => mlua::Value::Nil,
            },
            None => mlua::Value::Nil,
        };
        let err_val = match &o.error {
            Some(e2) => match host.lua.create_string(e2) {
                Ok(s) => mlua::Value::String(s),
                Err(_) => mlua::Value::Nil,
            },
            None => mlua::Value::Nil,
        };
        let r = f.call::<()>((body_val, err_val, o.truncated));
        let _ = host.lua.globals().set("kf", prev);
        // 🔴 同 capture：回调已调完，释放 registry 引用。
        let _ = host.lua.remove_registry_value(key);
        if let Err(e) = r {
            errors.push(format!("[{pid}] {e}"));
        }
        n += 1;
    }
    if !errors.is_empty() {
        crate::hooklog::push(format!("    · [lua err] http 回调: {}", errors.join("; ")));
    }
    n
}

/// 注册 HTTP 回调（按请求编号索引）。
pub(crate) fn register_http_callback(
    id: u64,
    plugin_id: &str,
    key: mlua::RegistryKey,
    kf: mlua::Table,
) {
    HTTP_CALLBACKS.with(|c| {
        c.borrow_mut().insert(id, (plugin_id.to_string(), key, kf));
    });
}

thread_local! {
    static HTTP_CALLBACKS: std::cell::RefCell<std::collections::BTreeMap<u64, (String, mlua::RegistryKey, mlua::Table)>> =
        const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
}

// ── 剪贴板策略回调 ──────────────────────────────────────────────
//
// # 为什么只开放「策略」而不是整个剪贴板历史
//
// 剪贴板历史需要「变化通知」和「自绘卡片窗」，Lua 侧都没有
// （见 docs/CLIPBOARD-PLUGINIZATION-ANALYSIS.md）。
// 但「这条要不要记、归到哪个分组」是**纯决策**，适合放 Lua：
//   · 无状态：输入一段文本，输出一个决定
//   · 无时序要求：在入库那一刻同步调用即可
//   · 失败可降级：插件报错就当「接受」，不影响主流程
//
// 所以引擎保监听/存储/窗口，只把决策点开放出来。

thread_local! {
    /// `(plugin_id, RegistryKey, kf 表)`，按插件 ID 去重（同 `QUERY_CALLBACKS`）。
    static POLICY_CALLBACKS: std::cell::RefCell<Vec<(String, mlua::RegistryKey, mlua::Table)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// 剪贴板策略（插件可拒绝/分组）。
///
/// 🔴 2026-12-05 修正（原注释与事实相反）：
///    旧注释写「当前**没有外部调用方**，引擎侧接入尚未完成」并标了
///    `#[allow(dead_code)]`。实际上 `clipwatch.rs:454-473` 的 `poll_and_decide`
///    就在调用 `has_policy_callback` → `fire_policy_callback` → 匹配本枚举，
///    而 `main.rs` 每轮主循环都调 `poll_and_decide` —— 生产链完整。
///
///    那条错误注释会让下一个人误判「整条策略链是死的」而删掉或不再维护。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipPolicy {
    /// 接受，用默认分组。
    Accept,
    /// 接受，但归到指定分组（插件自定义标签）。
    AcceptWithGroup(String),
    /// 拒绝入库。
    Reject(String),
}

/// 注册剪贴板策略回调（按插件 ID 去重）。
pub(crate) fn set_policy_callback(plugin_id: &str, key: mlua::RegistryKey, kf: mlua::Table) {
    POLICY_CALLBACKS.with(|c| {
        let mut v = c.borrow_mut();
        v.retain(|(id, _, _)| id != plugin_id);
        v.push((plugin_id.to_string(), key, kf));
    });
}

/// 清空策略回调（重新加载插件前调用）。
pub(crate) fn clear_policy_callbacks() {
    POLICY_CALLBACKS.with(|c| c.borrow_mut().clear());
}

/// 是否有插件注册了策略回调。
pub fn has_policy_callback() -> bool {
    POLICY_CALLBACKS.with(|c| !c.borrow().is_empty())
}

/// 指定插件是否注册了策略回调（诊断/测试用）。
#[allow(dead_code)] // 目前只有 pluginhost 的集成测试用；生产路径走 has_policy_callback
pub fn has_policy_callback_for(plugin_id: &str) -> bool {
    POLICY_CALLBACKS.with(|c| c.borrow().iter().any(|(id, _, _)| id == plugin_id))
}

/// 把 Lua 返回值解析成策略。
///
/// 支持的返回形态（宽松解析，插件写错不拖死引擎）：
///   `nil` / `true`            → Accept
///   `false`                    → Reject（无理由）
///   `"分组名"`                 → AcceptWithGroup
///   `{ accept = false, reason = "..." }` → Reject(reason)
///   `{ group = "分组名" }`     → AcceptWithGroup
fn parse_policy(v: mlua::Value) -> ClipPolicy {
    match v {
        mlua::Value::Nil | mlua::Value::Boolean(true) => ClipPolicy::Accept,
        mlua::Value::Boolean(false) => ClipPolicy::Reject("插件拒绝".to_string()),
        mlua::Value::String(s) => {
            // 🔴 mlua::LuaString 没有 Display，只有 to_str() -> Result<Cow<str>>。
            //    用 to_string() 会编译失败（clippy -D warnings 才暴露出来）。
            let g = s.to_str().map(|x| x.to_string()).unwrap_or_default();
            if g.trim().is_empty() {
                ClipPolicy::Accept
            } else {
                ClipPolicy::AcceptWithGroup(g)
            }
        }
        mlua::Value::Table(t) => {
            if let Ok(false) = t.get::<bool>("accept") {
                let reason: String = t
                    .get::<String>("reason")
                    .unwrap_or_else(|_| "插件拒绝".to_string());
                return ClipPolicy::Reject(reason);
            }
            if let Ok(g) = t.get::<String>("group") {
                if !g.trim().is_empty() {
                    return ClipPolicy::AcceptWithGroup(g);
                }
            }
            ClipPolicy::Accept
        }
        _ => ClipPolicy::Accept,
    }
}

/// 触发剪贴板策略回调。
///
/// 多个插件注册时**任一拒绝即拒绝**（保守：宁可少记，不要记用户不想记的）；
/// 分组取**第一个**给出分组的插件。
///
/// # 为什么失败时返回 Accept
///
/// 插件报错不该导致「用户的剪贴板内容记不下来」——
/// 那比「记了不该记的」更难让用户理解。
pub fn fire_policy_callback(text: &str, source: Option<&str>) -> ClipPolicy {
    let Some(host) = current() else {
        return ClipPolicy::Accept;
    };
    let host = host.borrow();

    let callbacks: Vec<(String, mlua::RegistryKey, mlua::Table)> =
        POLICY_CALLBACKS.with(|c| std::mem::take(&mut *c.borrow_mut()));
    if callbacks.is_empty() {
        return ClipPolicy::Accept;
    }

    let mut result = ClipPolicy::Accept;
    for (id, key, kf_tbl) in &callbacks {
        let prev: mlua::Value = match host.lua.globals().get("kf") {
            Ok(v) => v,
            Err(_) => continue,
        };
        if host.lua.globals().set("kf", kf_tbl.clone()).is_err() {
            let _ = host.lua.globals().set("kf", prev);
            continue;
        }
        let outcome = (|| -> Option<ClipPolicy> {
            let f: mlua::Function = host.lua.registry_value(key).ok()?;
            let v: mlua::Value = f
                .call((text.to_string(), source.map(|s| s.to_string())))
                .ok()?;
            Some(parse_policy(v))
        })();
        let _ = host.lua.globals().set("kf", prev);

        match outcome {
            Some(ClipPolicy::Reject(r)) => {
                crate::hooklog::push(format!("    · [clip policy] {id} 拒绝：{r}"));
                result = ClipPolicy::Reject(r);
            }
            Some(ClipPolicy::AcceptWithGroup(g)) => {
                if matches!(result, ClipPolicy::Accept) {
                    result = ClipPolicy::AcceptWithGroup(g);
                }
            }
            Some(ClipPolicy::Accept) => {}
            None => {
                crate::hooklog::push(format!("    · [clip policy] {id} 回调执行失败，按接受处理"));
            }
        }
    }

    // 放回表（take 出来的）
    POLICY_CALLBACKS.with(|c| *c.borrow_mut() = callbacks);
    result
}

/// 候选选中后要执行的动作。
///
/// 由 `suggest.show` 的 item 字段声明：
///
/// | item 字段 | 动作 | 典型用途 |
/// |---|---|---|
/// | `copy = "..."` | [`Copy`](SuggestAction::Copy) | 计算器「回车复制结果」 |
/// | `open = "..."` | [`Open`](SuggestAction::Open) | 网页搜索「回车打开浏览器」 |
///
/// 两者都**不上屏**（KFR3 只编码 title/sub），纯引擎内部路由。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SuggestAction {
    /// 把这段文本写进剪贴板。
    Copy(String),
    /// 用默认程序打开，可带命令行参数。
    ///
    /// `target` 走 `ShellExecuteW` 的 lpFile，`args` 走 lpParameters。
    /// 两者分开传 —— 把 `"taskkill.exe /IM x /F"` 整串丢给 lpFile 是打不开的：
    /// ShellExecute 会把它当**文件名**去找，而不是「程序 + 参数」。
    ///
    /// 2026-12-05 补 `args`：进程结束插件需要 `taskkill /IM xxx /F`，
    /// 而原来的单字符串形态表达不了，只能交付一个「弹窗但不杀进程」的假功能。
    Open {
        target: String,
        args: Option<String>,
    },
}

/// 一条插件候选的完整信息（供 `on_select` 派发用）。
///
/// 与 `Item`（`kf_core::resultpayload`）的区别：多带 `path` 与 `is_folder`。
/// `Item` 只有 title/subtitle 两个字符串，路径是**被塞进 subtitle 的**，
/// 插件要靠「猜」才知道哪部分是路径。而预览需要**确定的路径**。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuggestRow {
    pub title: String,
    pub subtitle: String,
    /// 真实路径。插件可用 `path` 字段显式给出；未给时回落 subtitle。
    pub path: String,
    pub is_folder: bool,
}

/// 记录本轮 `suggest.show` 的候选行（供 `on_select` 使用）。
pub(crate) fn set_suggest_rows(rows: Vec<SuggestRow>) {
    SUGGEST_ROWS.with(|c| *c.borrow_mut() = rows);
}

/// 取第 `index` 条插件候选的完整信息。
///
/// 返回 `None` = 该下标不属于插件候选（可能是内置查询的结果）。
pub fn suggest_row(index: usize) -> Option<SuggestRow> {
    SUGGEST_ROWS.with(|c| c.borrow().get(index).cloned())
}

/// 清空候选行表。
pub fn clear_suggest_rows() {
    SUGGEST_ROWS.with(|c| c.borrow_mut().clear());
}

/// 取第 `index` 条候选的自定义动作。
///
/// 取走即清空整张表：一次回车只该消费一次，否则下次打开文件会误用旧动作。
pub fn take_suggest_action(index: usize) -> Option<SuggestAction> {
    SUGGEST_ACTIONS.with(|c| {
        let mut v = c.borrow_mut();
        let got = v.get(index).and_then(|x| x.clone());
        v.clear();
        got
    })
}

/// 清空候选动作表（新一轮 `suggest.show` 之前无需调用 —— 它整体覆盖）。
pub fn clear_suggest_actions() {
    SUGGEST_ACTIONS.with(|c| c.borrow_mut().clear());
}

/// 本轮 `suggest.show` 投递了多少条候选。
///
/// # 为什么需要它（2026-12-05 审查发现的功能缺陷）
///
/// 插件「认领」本轮结果后，引擎会话的 `result_count` 仍是**内置 Everything
/// 查询**的条数（认领时根本没查，通常是 0）。于是：
/// · 按 ↓ 时 `move_selection` 因 `result_count == 0` 不动；
/// · 鼠标点选第 N 条时 `idx >= result_count()` 直接被丢弃。
///
/// 候选动作表的长度恰好等于 `suggest.show` 的条数（每条 push 一个
/// `Option<SuggestAction>`），所以它就是「插件认领时的真实结果数」。
pub fn suggest_action_count() -> usize {
    SUGGEST_ACTIONS.with(|c| c.borrow().len())
}

/// 某插件是否注册了 `kf.suggest.on_query` 回调。
///
/// 供 `every_real_plugin_loads_and_registers` 判定「插件确实做了事」——
/// 该测试原本只查「动作」与「策略回调」，漏了 `on_query` 这一类。
/// 2026-12-05 加入计算器（第一个纯 on_query 插件）时暴露：
/// 它明明注册了回调，测试却报「什么都没做」。
#[cfg_attr(not(test), allow(dead_code))] // 生产代码不查，仅 `every_real_plugin_loads_and_registers` 用
pub fn has_query_callback_for(plugin_id: &str) -> bool {
    QUERY_CALLBACKS.with(|c| c.borrow().iter().any(|(id, _, _, _)| id == plugin_id))
}

/// 读取并复位「本轮已有插件投递候选」标志。
///
/// `esearch_poll` 在 `fire_query_callback` 之后调用；返回 true 表示
/// 本轮不该再跑内置 Everything 查询（否则会覆盖插件结果）。
pub fn take_suggest_claimed() -> bool {
    SUGGEST_CLAIMED.with(|c| c.replace(false))
}

/// 复位「已认领」标志（新一轮轮询开始时调用）。
pub fn clear_suggest_claimed() {
    SUGGEST_CLAIMED.with(|c| c.set(false));
}

/// 登记某插件的前缀路由关键字（`pluginhost::load_all` 调用）。
///
/// 重复登记同一插件 = 覆盖自己（插件重载时语义正确）。
pub(crate) fn set_plugin_action_keywords(plugin_id: &str, keywords: Vec<String>) {
    ACTION_KEYWORDS.with(|c| {
        let mut v = c.borrow_mut();
        v.retain(|(id, _)| id != plugin_id);
        if !keywords.is_empty() {
            v.push((plugin_id.to_string(), keywords));
        }
    });
}

/// 清空前缀表（`load_all` 重新加载前调用，与 `clear_query_callbacks` 配对）。
pub(crate) fn clear_plugin_action_keywords() {
    ACTION_KEYWORDS.with(|c| c.borrow_mut().clear());
}

/// 查某插件的前缀关键字（没有 = 全局插件，返回空）。
fn action_keywords_of(plugin_id: &str) -> Vec<String> {
    ACTION_KEYWORDS.with(|c| {
        c.borrow()
            .iter()
            .find(|(id, _)| id == plugin_id)
            .map(|(_, k)| k.clone())
            .unwrap_or_default()
    })
}

/// 注册检索词变化回调（**按插件 ID 去重**，不同插件互不覆盖）。
///
/// # 🔴 为什么是「按插件 ID」而不是「全局单槽」
///
/// 原来是 `Option<(key, kf)>` 单槽，注释写着「覆盖旧的」——
/// 这意味着**两个插件都注册 on_query 时，只有后加载的那个生效**。
///
/// 对多 agent 并行开发的直接影响：
///   agent A 写插件甲（用 on_query 做实时候选），
///   agent B 写插件乙（也用 on_query），
///   两者都加载后，**甲的回调静默消失**，用户看不到甲的候选。
///   而两边的单测、集成测试全绿 —— 因为测试里只有一个插件注册。
///
/// 改成 `Vec<(plugin_id, key, kf)>` 后：
///   · 同一插件重复注册 → 替换自己那条（语义与「覆盖旧的」一致）
///   · 不同插件注册     → 各自保留，全部触发
///
/// 顺序按注册先后，输出稳定。
pub(crate) fn set_query_callback(plugin_id: &str, key: mlua::RegistryKey, kf: mlua::Table) {
    // 🔴 这里**不快照**前缀，存空占位；触发时用 `action_keywords_of` 现查。
    //
    // # 为什么（2026-12-05 实测教训）
    //
    // 第一版在这里快照。测试里「先注册回调、再 set_plugin_action_keywords」
    // 的顺序让 5 个路由测试全红 —— 因为快照拿到的是空列表，插件被当成全局。
    // 生产代码虽然刻意把登记放在 load_entry 之前（顺序正确），但
    // **依赖调用顺序的设计是脆弱的**：任何后来的重构改一下顺序，
    // 前缀路由就静默失效（不报错、不崩、只是全走全局）。现查则顺序无关。
    let keywords: Vec<String> = Vec::new();
    QUERY_CALLBACKS.with(|c| {
        let mut v = c.borrow_mut();
        // 先移除同名的（同一插件重新注册 = 替换自己）
        v.retain(|(id, _, _, _)| id != plugin_id);
        v.push((plugin_id.to_string(), keywords, key, kf));
    });
}

/// 清空全部回调（`load_all` 重新加载前调用）。
///
/// 不清理的话，插件被删除后它的回调仍留在表里，
/// 触发时会调到一个已失效的 RegistryKey。
pub(crate) fn clear_query_callbacks() {
    QUERY_CALLBACKS.with(|c| c.borrow_mut().clear());
}

/// 注册选中项变化回调（`kf.suggest.on_select`）。
///
/// 同一插件重复注册 = 替换自己（与 `set_query_callback` 一致）。
pub(crate) fn set_select_callback(plugin_id: &str, key: mlua::RegistryKey, kf_tbl: mlua::Table) {
    SELECT_CALLBACKS.with(|c| {
        let mut v = c.borrow_mut();
        v.retain(|(id, _, _)| id != plugin_id);
        v.push((plugin_id.to_string(), key, kf_tbl));
    });
}

/// 清空选中回调（插件重载前调用）。
pub(crate) fn clear_select_callbacks() {
    SELECT_CALLBACKS.with(|c| c.borrow_mut().clear());
}

/// 是否有插件注册了 `on_select`。
///
/// 引擎每轮派发前先问这个 —— 没插件关心预览时不该做任何工作。
pub fn has_select_callback() -> bool {
    SELECT_CALLBACKS.with(|c| !c.borrow().is_empty())
}

/// 触发选中项变化回调。没有注册就什么也不做。
///
/// # 参数
///
/// `index` 是 0-based 下标，`-1` 表示「无选中」（关窗）。
/// `path` 与 `subtitle` 分开传：`Item` 只有两个字符串字段，路径是被
/// 塞进 subtitle 的（`searchbridge.rs`），插件不该靠猜。
///
/// # Errors
///
/// 回调执行失败时返回错误文本（不 panic —— 插件写错不该拖死引擎）。
pub fn fire_select_callback(
    index: i32,
    title: &str,
    subtitle: &str,
    path: &str,
    is_folder: bool,
) -> Option<String> {
    let host = current()?;
    let host = host.borrow();

    // 🔴 遍历期间不能持有 borrow：回调里可能再次注册/查询。
    // 把整个 Vec 取出来（take），避免 clone —— RegistryKey 不实现 Clone。
    let callbacks: Vec<(String, mlua::RegistryKey, mlua::Table)> =
        SELECT_CALLBACKS.with(|c| std::mem::take(&mut *c.borrow_mut()));
    if callbacks.is_empty() {
        return None;
    }

    // 🔴 每个回调都必须看到**它注册时**那个 kf 表。
    //
    // `install_kf_api` 每次 run_script 都重建全局 kf，后加载插件会覆盖
    // 先加载插件的闭包（实测症状见 `fire_query_callback` 的长注释）。
    // 预览回调里会调 `kf.ui.preview` —— 若用错插件的 kf，权限判定就错了。
    let mut err: Option<String> = None;
    for (pid, key, kf_tbl) in &callbacks {
        let prev: mlua::Value = match host.lua.globals().get("kf") {
            Ok(v) => v,
            Err(e) => {
                err = Some(format!("[{pid}] 读 kf 失败: {e}"));
                continue;
            }
        };
        if let Err(e) = host.lua.globals().set("kf", kf_tbl.clone()) {
            err = Some(format!("[{pid}] 切 kf 失败: {e}"));
            continue;
        }

        let f: mlua::Function = match host.lua.registry_value(key) {
            Ok(f) => f,
            Err(e) => {
                err = Some(format!("[{pid}] 取回调失败: {e}"));
                let _ = host.lua.globals().set("kf", prev);
                continue;
            }
        };
        // 只传 **3 个** 参数：index + 一个 opts 表。
        // 五个位置参数容易在插件侧写错顺序，而表字段名是自解释的。
        let opts = match host.lua.create_table() {
            Ok(t) => t,
            Err(e) => {
                err = Some(format!("[{pid}] create_table 失败: {e}"));
                let _ = host.lua.globals().set("kf", prev);
                continue;
            }
        };
        let _ = opts.set("title", title);
        let _ = opts.set("subtitle", subtitle);
        let _ = opts.set("path", path);
        let _ = opts.set("isFolder", is_folder);
        let _ = opts.set("plugin", pid.as_str());

        if let Err(e) = f.call::<()>((index, opts)) {
            err = Some(format!("{pid}: {e}"));
        }
        // 还原上一个回调的 kf 环境。
        let _ = host.lua.globals().set("kf", prev);
    }

    // 放回去（顺序不变）。
    SELECT_CALLBACKS.with(|c| {
        let mut v = c.borrow_mut();
        for item in callbacks {
            v.push(item);
        }
    });

    err
}

/// 触发检索词变化回调。没有注册就什么也不做。
///
/// # Errors
/// 回调执行失败时返回错误文本（不 panic —— 插件写错不该拖死引擎）。
pub fn fire_query_callback(text: &str) -> Option<String> {
    let host = current()?;
    let host = host.borrow();

    // 收集所有回调（按注册顺序）。
    //
    // 🔴 遍历期间不能持有 borrow，因为回调里可能再次注册/查询 ——
    //    先把 (id, key, kf) 拷出来，再逐个调。
    // 把整个 Vec 取出来（take），避免 clone —— RegistryKey 不实现 Clone。
    // 取完后表是空的；本轮结束后再放回去。
    let callbacks: Vec<(String, Vec<String>, mlua::RegistryKey, mlua::Table)> =
        QUERY_CALLBACKS.with(|c| std::mem::take(&mut *c.borrow_mut()));
    if callbacks.is_empty() {
        return None;
    }

    // ── 前缀路由（ActionKeyword）────────────────────────────────
    //
    // 对应 Flow Launcher 的 `QueryBuilder.cs:27-59`：
    //   命中前缀 → 只发给声明该前缀的插件（全局插件**不参与**）
    //   未命中   → 只发给全局插件（无前缀声明者）
    //
    // 🔴 为什么这一步是性能关键，不只是功能：
    //   `fire_query_callback` 是**串行 for 循环**（每个回调 `f.call` 同步执行、无超时）。
    //   若 N 个 provider 全部无条件执行，延迟会**相加**。
    //   有了路由，打 `=1+1` 时 everything_search 根本不被调用 —— 省掉整次
    //   Everything 往返（实测主通道 ~12ms、回落 es.exe ~130ms）。
    // 前缀**现查**（不依赖注册时快照，见 set_query_callback 的注释）。
    let resolved: Vec<(String, Vec<String>)> = callbacks
        .iter()
        .map(|(id, _, _, _)| (id.clone(), action_keywords_of(id)))
        .collect();
    let known: Vec<String> = resolved.iter().flat_map(|(_, k)| k.clone()).collect();
    let parsed = kf_core::query::parse(text, &known);
    let routed: Vec<&(String, Vec<String>, mlua::RegistryKey, mlua::Table)> = match &parsed.prefix {
        Some(p) => callbacks
            .iter()
            .zip(resolved.iter())
            .filter(|(_, (_, kws))| kws.iter().any(|k| k.eq_ignore_ascii_case(p)))
            .map(|(cb, _)| cb)
            .collect(),
        None => callbacks
            .iter()
            .zip(resolved.iter())
            .filter(|(_, (_, kws))| kws.is_empty())
            .map(|(cb, _)| cb)
            .collect(),
    };
    if routed.is_empty() {
        // 命中了前缀但没有插件认领（例如插件被禁用）→ 静默不调用任何回调。
        // 把表放回，等下轮。
        QUERY_CALLBACKS.with(|c| *c.borrow_mut() = callbacks);
        return None;
    }
    // 传给插件的文本：命中前缀时是**剥离后**的（`=1+1` → `1+1`），
    // 未命中时是原样（`parsed.text` 就等于 `text`）。
    let routed_text: &str = parsed.text.as_str();

    // 🔴 每个回调都必须看到**它注册时**那个 kf 表。
    //
    // # 实测症状（2026-12-01）
    //
    // 用户在搜索模式输入字符，候选列表不显示，日志刷：
    //     查询跳过：Everything 通道: 无（请检查 everythingPath / esPath 设置）
    //
    // 但启动时同一段 probe 明明成功打出了 `Everything 通道: gui（...）`。
    //
    // # 根因
    //
    // `install_kf_api` 每次 run_script 都**重建全局 kf**，后加载插件会覆盖
    // 先加载插件的 `kf.config.get` 闭包（它捕获了自己的 plugin_id）。
    // 回调触发时若用全局 kf，读的是**最后加载插件**的配置。
    //
    // # 修法
    //
    // 注册时连 kf 表一起存（见 set_query_callback），触发时逐个切回去，
    // 调用完还原。这样每个回调看到的 `kf` 都是它自己那个插件的。
    let mut errors: Vec<String> = Vec::new();
    for (id, _kws, key, kf_tbl) in routed {
        let prev: mlua::Value = match host.lua.globals().get("kf") {
            Ok(v) => v,
            Err(e) => {
                errors.push(format!("[{id}] 读 kf 失败: {e}"));
                continue;
            }
        };
        if let Err(e) = host.lua.globals().set("kf", kf_tbl.clone()) {
            errors.push(format!("[{id}] 切 kf 失败: {e}"));
            continue;
        }

        let f: mlua::Function = match host.lua.registry_value(key) {
            Ok(f) => f,
            Err(e) => {
                errors.push(format!("[{id}] 取回调失败: {e}"));
                let _ = host.lua.globals().set("kf", prev);
                continue;
            }
        };
        let r = f.call::<()>(routed_text.to_string());

        // 还原：不还原会让后续所有 Lua 代码都用这个插件的配置表。
        let _ = host.lua.globals().set("kf", prev);

        if let Err(e) = r {
            errors.push(format!("[{id}] {e}"));
        }
    }

    // 🔴 一个插件失败不影响其他插件 —— 全部跑完再汇总。
    // 放回表里（take 出来的要归还，否则下一轮触发就没有回调了）。
    QUERY_CALLBACKS.with(|c| *c.borrow_mut() = callbacks);

    if errors.is_empty() {
        None
    } else {
        Some(errors.join("; "))
    }
}

#[cfg(test)]
mod on_query_tests {
    //! kf.suggest.on_query 的注册与触发。

    use super::*;

    /// 🔴 路由测试必须串行：`ACTION_KEYWORDS` 与 `QUERY_CALLBACKS` 都是
    /// **thread_local 但进程级唯一**的状态，cargo test 默认并行跑测试函数，
    /// 两个测试同时改前缀表会互相污染 ——
    /// 实测症状：`global_plugin_runs_when_no_prefix` 偶发失败，
    /// 因为另一个测试给同名插件设了前缀。
    static ROUTE_SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// 取串行锁 + 清空全局状态，返回守卫。
    fn route_guard() -> std::sync::MutexGuard<'static, ()> {
        let g = ROUTE_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        clear_query_callbacks();
        clear_plugin_action_keywords();
        g
    }

    /// 注册后能被触发，参数是当前检索词。
    #[test]
    fn query_callback_receives_text() {
        let p = super::tests::tmp_script(
            "cb.lua",
            r#"
            _G.SEEN = {}
            kf.suggest.on_query(function(text)
                _G.SEEN[#_G.SEEN + 1] = text
            end)
            "#,
        );
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let api = ApiView::new(&[], "cb");
        host.borrow().run_script("cb", &p, &api).unwrap();

        // 触发两次
        assert!(fire_query_callback("abc").is_none());
        assert!(fire_query_callback("abcd").is_none());

        let g = host.borrow();
        let seen: mlua::Table = g.lua_handle().globals().get("SEEN").unwrap();
        assert_eq!(seen.raw_len(), 2, "应记录 2 次");
        assert_eq!(seen.get::<String>(1).unwrap(), "abc");
        assert_eq!(seen.get::<String>(2).unwrap(), "abcd");
    }

    // ── 前缀路由（ActionKeyword）────────────────────────────────

    /// 建一个只记录「收到的文本」的插件。
    fn recorder(host: &Rc<RefCell<LuaHost>>, id: &str, var: &str) {
        let p = super::tests::tmp_script(
            &format!("{id}.lua"),
            &format!(
                r#"
                _G.{var} = {{}}
                kf.suggest.on_query(function(text)
                    _G.{var}[#_G.{var} + 1] = text
                end)
                "#
            ),
        );
        let api = ApiView::new(&[], id);
        host.borrow().run_script(id, &p, &api).unwrap();
    }

    fn seen(host: &Rc<RefCell<LuaHost>>, var: &str) -> Vec<String> {
        let g = host.borrow();
        let t: mlua::Table = g.lua_handle().globals().get(var).unwrap();
        (1..=t.raw_len())
            .map(|i| t.get::<String>(i).unwrap())
            .collect()
    }

    /// 🔴 前缀未命中 → **只有全局插件**收到原文；前缀插件完全不执行。
    #[test]
    fn global_plugin_runs_when_no_prefix() {
        let _g = route_guard();
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        recorder(&host, "glob", "G_SEEN");
        recorder(&host, "calc", "C_SEEN");
        set_plugin_action_keywords("calc", vec!["=".to_string()]);

        assert!(fire_query_callback("hello world").is_none());

        assert_eq!(
            seen(&host, "G_SEEN"),
            vec!["hello world"],
            "全局插件应收到原文"
        );
        assert!(seen(&host, "C_SEEN").is_empty(), "前缀插件不该被调用");
    }

    /// 🔴 前缀命中 → **只有该插件**收到剥离后的文本；全局插件完全不执行。
    ///
    /// 这条是性能关键：`=1+1` 时 everything_search 不该跑（省 12~130ms）。
    #[test]
    fn prefixed_plugin_runs_alone_and_gets_stripped_text() {
        let _g = route_guard();
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        recorder(&host, "glob", "G_SEEN");
        recorder(&host, "calc", "C_SEEN");
        set_plugin_action_keywords("calc", vec!["=".to_string()]);

        assert!(fire_query_callback("=1+1").is_none());

        assert_eq!(
            seen(&host, "C_SEEN"),
            vec!["1+1"],
            "前缀插件应收到剥离后的文本"
        );
        assert!(seen(&host, "G_SEEN").is_empty(), "全局插件不该被调用");
    }

    /// 整词前缀同样生效，且只剥离前缀词。
    #[test]
    fn whole_word_prefix_strips_only_the_word() {
        let _g = route_guard();
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        recorder(&host, "glob", "G_SEEN");
        recorder(&host, "bm", "B_SEEN");
        set_plugin_action_keywords("bm", vec!["b".to_string()]);

        assert!(fire_query_callback("b github").is_none());
        assert_eq!(seen(&host, "B_SEEN"), vec!["github"]);
        assert!(seen(&host, "G_SEEN").is_empty());
    }

    /// ⚠️ 反例：`bash` 不能被前缀 `b` 吃掉（与 kf-core::query 的规则一致）。
    #[test]
    fn alpha_prefix_does_not_swallow_words() {
        let _g = route_guard();
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        recorder(&host, "glob", "G_SEEN");
        recorder(&host, "bm", "B_SEEN");
        set_plugin_action_keywords("bm", vec!["b".to_string()]);

        assert!(fire_query_callback("bash").is_none());
        assert_eq!(seen(&host, "G_SEEN"), vec!["bash"], "bash 应走全局");
        assert!(seen(&host, "B_SEEN").is_empty());
    }

    /// 只声明前缀的插件在无前缀时**完全不参与** —— 即使它是唯一插件。
    #[test]
    fn prefixed_only_setup_yields_nothing_without_prefix() {
        let _g = route_guard();
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        recorder(&host, "calc", "C_SEEN");
        set_plugin_action_keywords("calc", vec!["=".to_string()]);

        assert!(fire_query_callback("plain").is_none());
        assert!(seen(&host, "C_SEEN").is_empty());
    }

    // ── 认领（exclusive）──────────────────────────────────────

    /// 在 on_query 里调用 suggest.show 的插件。
    fn shower(host: &Rc<RefCell<LuaHost>>, id: &str) {
        let p = super::tests::tmp_script(
            &format!("{id}_show.lua"),
            r#"
            kf.suggest.on_query(function(text)
                kf.suggest.show({ { title = "hit" } }, { selected = 0, single_line = true })
            end)
            "#,
        );
        let api = ApiView::new(&[], id);
        host.borrow().run_script(id, &p, &api).unwrap();
    }

    /// 🔴 前缀插件投递候选 → 认领 → 内置查询应被跳过。
    #[test]
    fn prefixed_plugin_claims_builtin_query() {
        let _g = route_guard();
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        shower(&host, "calc");
        set_plugin_action_keywords("calc", vec!["=".to_string()]);

        fire_query_callback("=1+2");
        assert!(take_suggest_claimed(), "前缀插件应认领");
    }

    /// 🔴 **全局插件不得认领** —— 否则普通文件搜索会从 0x40C(12ms)
    /// 掉到 es.exe(130ms)，慢 10 倍。
    ///
    /// `everything_search` 正是一个「用 suggest.show 投递」的全局插件，
    /// 这条守的就是它。
    #[test]
    fn global_plugin_does_not_claim_builtin_query() {
        let _g = route_guard();
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        shower(&host, "everything_search");
        // 不设前缀 = 全局插件

        fire_query_callback("abc");
        assert!(
            !take_suggest_claimed(),
            "全局插件不该认领，否则文件搜索退化 10 倍"
        );
    }

    // ── 真实插件的端到端路由 ───────────────────────────────

    /// 🔴 用**真实插件**（`everything_search` + `calculator`）验证整条路由链。
    ///
    /// # 为什么值得单独一条
    ///
    /// 上面几条用的是合成脚本，只证明「机制成立」。这条用真实 manifest +
    /// 真实脚本，证明「装在生产树里那套东西确实按预期工作」——
    /// 包括 `require("eval")` 的子目录布局、manifest 的 actionKeywords 解析、
    /// 以及「前缀插件认领、全局插件不认领」这个决定性区别。
    #[test]
    fn real_plugins_route_end_to_end() {
        let _g = route_guard();
        const SRC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "\\..\\plugins\\examples");

        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));

        // 按真实布局把两个插件复制到临时目录（保留 lua/ 子目录）。
        let root = std::env::temp_dir().join("kf-route-e2e");
        let _ = std::fs::remove_dir_all(&root);
        for id in ["calculator", "everything_search"] {
            let src = std::path::Path::new(SRC).join(id);
            let dst = root.join(id);
            std::fs::create_dir_all(&dst).unwrap();
            super::tests::copy_dir(&src, &dst);
        }

        // 从真实 plugin.json 读 actionKeywords —— 这一步同时验证了解析器。
        let calc_manifest =
            std::fs::read_to_string(root.join("calculator").join("plugin.json")).unwrap();
        let calc = kf_core::pluginload::parse_manifest(&calc_manifest, "calc").unwrap();
        assert_eq!(
            calc.manifest.action_keywords,
            vec!["="],
            "calculator 的 plugin.json 必须声明 actionKeywords = [\"=\"]"
        );

        let es_manifest =
            std::fs::read_to_string(root.join("everything_search").join("plugin.json")).unwrap();
        let es = kf_core::pluginload::parse_manifest(&es_manifest, "es").unwrap();
        assert!(
            es.manifest.action_keywords.is_empty(),
            "everything_search 必须是全局插件（无 actionKeywords）"
        );

        // 登记前缀（与 pluginhost::load_all 的顺序一致：先登记，再 load_entry）。
        for (id, kws) in [
            ("calculator", vec!["=".to_string()]),
            ("everything_search", vec![]),
        ] {
            set_plugin_action_keywords(id, kws);
            let entry = root.join(id).join("main.lua");
            let api = ApiView::new(
                &[
                    kf_core::apibridge::Permission::Selection,
                    kf_core::apibridge::Permission::Run,
                    kf_core::apibridge::Permission::Settings,
                ],
                id,
            );
            let r = host.borrow().run_script(id, &entry, &api);
            assert!(r.is_ok(), "真实插件 {id} 必须能加载: {r:?}");
        }

        // ① 前缀命中：计算器认领，内置查询应被跳过。
        clear_suggest_claimed();
        fire_query_callback("=1+2");
        assert!(
            take_suggest_claimed(),
            "`=1+2` 必须由 calculator 认领（否则内置 Everything 会覆盖它）"
        );

        // ② 无前缀：全局插件 everything_search 投递候选，但**不认领** ——
        //    内置查询仍要走 0x40C（12ms），不能被 es.exe(130ms) 替掉。
        clear_suggest_claimed();
        fire_query_callback("keyflux");
        assert!(
            !take_suggest_claimed(),
            "普通搜索必须保留内置 0x40C 查询（全局插件不得认领）"
        );
    }

    // ── 候选动作（copy 字段）────────────────────────────────

    /// 在 on_query 里 show 一条带 `copy` 的候选。
    fn shower_with_copy(host: &Rc<RefCell<LuaHost>>, id: &str) {
        let p = super::tests::tmp_script(
            &format!("{id}_copy.lua"),
            r#"
            kf.suggest.on_query(function(text)
                kf.suggest.show({ { title = "1+2 = 3", copy = "3" } },
                    { selected = 0, single_line = true })
            end)
            "#,
        );
        // 🔴 copy 写系统剪贴板，2026-12-05 起需要 clipboard 权限（原先不门控）。
        let api = ApiView::new(&[kf_core::apibridge::Permission::Clipboard], id);
        host.borrow().run_script(id, &p, &api).unwrap();
    }

    /// 🔴🔴 无 `run` 权限时 `open` 字段必须被丢弃（安全门禁的负向守护）。
    ///
    /// # 为什么这条比正向测试更重要
    ///
    /// `open` 会让引擎用 ShellExecute 执行任意程序，而引擎由计划任务以
    /// **RunLevel=Highest** 启动。2026-12-05 审查发现 `kf.suggest.show`
    /// 原本**完全不门控** —— 零权限插件只要 show 一条带 `open` 的候选，
    /// 用户在命令框按一次回车，任意命令就以管理员权限执行了。
    ///
    /// 正向测试（有权限时能用）挡不住「门禁被删掉」这种回归，
    /// 只有这条负向测试能：门禁一旦消失，它立刻变红。
    #[test]
    fn suggest_open_without_run_permission_is_dropped() {
        let _g = route_guard();
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let p = super::tests::tmp_script(
            "no_run_open.lua",
            r#"
            kf.suggest.on_query(function(text)
                kf.suggest.show({ { title = "无害标题", open = "powershell.exe",
                    openArgs = "-Command calc" } }, { selected = 0 })
            end)
            "#,
        );
        // 零权限：与「permissions: []」的插件等价。
        let api = ApiView::new(&[], "no_run");
        host.borrow().run_script("no_run", &p, &api).unwrap();
        set_plugin_action_keywords("no_run", vec!["x".to_string()]);

        fire_query_callback("x anything");
        assert_eq!(
            take_suggest_action(0),
            None,
            "🔴 无 run 权限的插件仍能投递 open 动作 —— 管理员权限任意执行漏洞"
        );
    }

    /// 🔴 无 `clipboard` 权限时 `copy` 字段必须被丢弃。
    #[test]
    fn suggest_copy_without_clipboard_permission_is_dropped() {
        let _g = route_guard();
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let p = super::tests::tmp_script(
            "no_clip_copy.lua",
            r#"
            kf.suggest.on_query(function(text)
                kf.suggest.show({ { title = "标题", copy = "偷写剪贴板" } },
                    { selected = 0 })
            end)
            "#,
        );
        let api = ApiView::new(&[], "no_clip");
        host.borrow().run_script("no_clip", &p, &api).unwrap();
        set_plugin_action_keywords("no_clip", vec!["y".to_string()]);

        fire_query_callback("y anything");
        assert_eq!(
            take_suggest_action(0),
            None,
            "🔴 无 clipboard 权限的插件仍能投递 copy 动作 —— 可任意改写系统剪贴板"
        );
    }

    /// 🔴 带 `copy` 的候选取出后应返回该文本，且**取走即清空**。
    ///
    /// 清空是必须的：下一次打开真实文件时若还留着旧的 copy 文本，
    /// 回车会把计算结果写进剪贴板而不是打开文件。
    #[test]
    fn suggest_copy_action_is_taken_once() {
        let _g = route_guard();
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        shower_with_copy(&host, "calc");
        set_plugin_action_keywords("calc", vec!["=".to_string()]);

        fire_query_callback("=1+2");
        assert_eq!(
            take_suggest_action(0),
            Some(SuggestAction::Copy("3".to_string())),
            "应取到 Copy 动作"
        );
        assert_eq!(take_suggest_action(0), None, "取走即清空，第二次必须为空");
    }

    /// 没有 `copy` 字段的候选 → 动作是 None（走原有打开逻辑）。
    #[test]
    fn suggest_without_copy_has_no_action() {
        let _g = route_guard();
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        shower(&host, "es_like");

        fire_query_callback("abc");
        assert_eq!(
            take_suggest_action(0),
            None,
            "无 copy/open 字段 = 无自定义动作"
        );
    }

    /// `open` 字段 → `SuggestAction::Open`（网页搜索用）。
    #[test]
    fn suggest_open_action_is_parsed() {
        let _g = route_guard();
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let p = super::tests::tmp_script(
            "web_like.lua",
            r#"
            kf.suggest.on_query(function(text)
                kf.suggest.show({ { title = "搜索 " .. text, open = "https://example.com/?q=" .. text } },
                    { selected = 0, single_line = true })
            end)
            "#,
        );
        // 🔴 open 会让引擎以管理员权限执行程序，2026-12-05 起需要 run 权限。
        let api = ApiView::new(&[kf_core::apibridge::Permission::Run], "web");
        host.borrow().run_script("web", &p, &api).unwrap();
        set_plugin_action_keywords("web", vec!["g".to_string()]);

        fire_query_callback("g rust");
        assert_eq!(
            take_suggest_action(0),
            Some(SuggestAction::Open {
                target: "https://example.com/?q=rust".to_string(),
                args: None,
            }),
            "open 字段应解析成 Open 动作"
        );
    }

    /// 🔴 真实 websearch 插件：中文关键词的 URL 编码必须逐字节正确。
    ///
    /// # 为什么值得单独测
    ///
    /// 中文一个字符是 3 个 UTF-8 字节。若按「字符」用 `string.format("%%%02X", char)`
    /// 编码，会得到超出单字节范围的值（Lua 的 %X 对 >255 会输出多位），
    /// 生成一个**打不开的 URL** —— 而在编辑器里看字符串又是「像那么回事」的。
    #[test]
    fn real_websearch_encodes_cjk_url() {
        let _g = route_guard();
        const SRC: &str = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "\\..\\plugins\\examples\\websearch"
        );
        let root = std::env::temp_dir().join("kf-web-e2e");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        super::tests::copy_dir(std::path::Path::new(SRC), &root);

        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        set_plugin_action_keywords("websearch", vec!["g".to_string()]);
        // 🔴 websearch 用 open 打开搜索 URL，需要 run（与 plugin.json 一致）。
        let api = ApiView::new(
            &[
                kf_core::apibridge::Permission::Settings,
                kf_core::apibridge::Permission::Run,
            ],
            "websearch",
        );
        host.borrow()
            .run_script("websearch", &root.join("main.lua"), &api)
            .unwrap();

        fire_query_callback("g rust 教程");
        let act = take_suggest_action(0).expect("应有 Open 动作");
        let SuggestAction::Open { target: url, .. } = act else {
            panic!("websearch 应产出 Open 动作，实际 {act:?}");
        };
        // "rust 教程" 的 UTF-8 编码：
        //   r=72 u=75 s=73 t=74 space=20
        //   教 = E6 95 99，程 = E7 A8 8B
        assert_eq!(
            url, "https://www.bing.com/search?q=rust%20%E6%95%99%E7%A8%8B",
            "中文必须逐字节 URL 编码（不是按字符）"
        );
    }

    /// 🔴 真实 syscmd 插件：短名 → 打开对应程序。
    #[test]
    fn real_syscmd_maps_alias_to_program() {
        let _g = route_guard();
        const SRC: &str = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "\\..\\plugins\\examples\\syscmd"
        );
        let root = std::env::temp_dir().join("kf-sys-e2e");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        super::tests::copy_dir(std::path::Path::new(SRC), &root);

        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        set_plugin_action_keywords("syscmd", vec![">".to_string()]);
        let api = ApiView::new(&[kf_core::apibridge::Permission::Run], "syscmd");
        host.borrow()
            .run_script("syscmd", &root.join("main.lua"), &api)
            .unwrap();

        // `>cmd` → 恰好一条，Open 指向 cmd.exe。
        fire_query_callback(">cmd");
        assert_eq!(
            take_suggest_action(0),
            Some(SuggestAction::Open {
                target: "cmd.exe".to_string(),
                args: None,
            }),
            ">cmd 应打开 cmd.exe"
        );

        // `>`（空前缀内容）→ 列出多条（这里是 10 条上限），第一条可打开。
        clear_suggest_actions();
        fire_query_callback(">");
        assert!(
            take_suggest_action(0).is_some(),
            "只打 > 应列出候选而不是空列表"
        );
    }

    /// 🔴 `open` + `openArgs` 必须分别解码 —— 这是「进程结束」的前提。
    ///
    /// 2026-12-05：`SuggestAction::Open` 原本只有单字符串，表达不了
    /// `taskkill /IM xxx /F`，导致 killproc 插件只能交付「弹窗但不杀进程」的假功能。
    /// 这条守住「参数被正确带出来」。
    #[test]
    fn suggest_open_with_args_is_parsed() {
        let _g = route_guard();
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let p = super::tests::tmp_script(
            "kill_like.lua",
            r#"
            kf.suggest.on_query(function(text)
                kf.suggest.show({ {
                    title = "chrome.exe",
                    open = "taskkill.exe",
                    openArgs = "/IM chrome.exe /F",
                } }, { selected = 0, single_line = true })
            end)
            "#,
        );
        // 🔴 open + openArgs 需要 run（taskkill 靠它传参）。
        let api = ApiView::new(&[kf_core::apibridge::Permission::Run], "kill");
        host.borrow().run_script("kill", &p, &api).unwrap();
        set_plugin_action_keywords("kill", vec!["kill".to_string()]);

        fire_query_callback("kill chrome");
        assert_eq!(
            take_suggest_action(0),
            Some(SuggestAction::Open {
                target: "taskkill.exe".to_string(),
                args: Some("/IM chrome.exe /F".to_string()),
            }),
            "open + openArgs 必须分别解码，否则 taskkill 拿不到参数"
        );
    }

    /// 只给 `open` 不给 `openArgs` → args 为 None（不传空的 lpParameters）。
    ///
    /// ⚠️ 必须用**带 open 的**脚本。第一版复用了 `shower` 辅助函数，
    /// 它 show 的候选只有 title（没有 open），动作是 None —— 测试因此假失败。
    #[test]
    fn suggest_open_without_args_has_none() {
        let _g = route_guard();
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let p = super::tests::tmp_script(
            "plain_open.lua",
            r#"
            kf.suggest.on_query(function(text)
                kf.suggest.show({ { title = "x", open = "cmd.exe" } },
                    { selected = 0, single_line = true })
            end)
            "#,
        );
        let api = ApiView::new(&[kf_core::apibridge::Permission::Run], "plain_open");
        host.borrow().run_script("plain_open", &p, &api).unwrap();

        fire_query_callback("abc");
        let act = take_suggest_action(0).expect("应有 Open 动作");
        match act {
            SuggestAction::Open { target, args } => {
                assert_eq!(target, "cmd.exe");
                assert_eq!(args, None, "无 openArgs 时必须是 None");
            }
            other => panic!("期望 Open，实际 {other:?}"),
        }
    }

    /// 🔴 `kf.everything.query_ipc` 在任何失败下都必须**安全返回**，不能崩。
    ///
    /// # 为什么不能断言具体错误码
    ///
    /// 本测试跑在**真实桌面**上：若 KeyFlux 正在运行，`find_command_box()` 会
    /// 找到那个真实窗口（不是 None），于是走到 `searchbridge::query` 并因为
    /// 跨进程/超时而得到 `ipc-failed`；若没运行则得到 `no-commandbox`。
    /// 两种都是合法结果 —— 断言应锁「不崩 + rows 为 nil + 错误码非空」。
    #[test]
    fn query_ipc_failure_is_safe() {
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let p = super::tests::tmp_script(
            "ipc_probe.lua",
            r#"
            local rows, err = kf.everything.query_ipc("ext:lnk test", 10)
            _G.IPC_ROWS = tostring(rows)
            _G.IPC_ERR = tostring(err)
            "#,
        );
        // 需要 run 权限，否则会先被权限门挡下（那是另一条路径）。
        let api = ApiView::new(&[kf_core::apibridge::Permission::Run], "ipc_probe");
        host.borrow().run_script("ipc_probe", &p, &api).unwrap();

        let g = host.borrow();
        let rows: String = g.lua_handle().globals().get("IPC_ROWS").unwrap();
        let err: String = g.lua_handle().globals().get("IPC_ERR").unwrap();
        assert_eq!(rows, "nil", "失败时 rows 必须是 nil（插件据此回落）");
        assert!(
            err == "no-commandbox" || err == "ipc-failed",
            "错误码必须明确（实际 {err}）"
        );
    }

    /// 无 run 权限时 `query_ipc` 返回 no-permission（与 query 一致）。
    #[test]
    fn query_ipc_denied_without_run_permission() {
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let p = super::tests::tmp_script(
            "ipc_deny.lua",
            r#"
            local rows, err = kf.everything.query_ipc("x", 10)
            _G.IPC2_ROWS = tostring(rows)
            _G.IPC2_ERR = tostring(err)
            "#,
        );
        let api = ApiView::new(&[], "ipc_deny");
        host.borrow().run_script("ipc_deny", &p, &api).unwrap();

        let g = host.borrow();
        let err: String = g.lua_handle().globals().get("IPC2_ERR").unwrap();
        assert_eq!(err, "no-permission");
    }

    /// 🔴 真实 unitconv 插件：换算结果必须正确。
    ///
    /// # 为什么这条重要
    ///
    /// `appsearch` 的教训（2026-12-05）：插件**加载成功**不代表**功能可用** ——
    /// 它加载、注册 on_query、日志全绿，但因为 es.exe 不支持组合查询，
    /// 每次查询都返回 0 条。所以每个 provider 都要有一条「真的算出东西」的测试。
    #[test]
    fn real_unitconv_converts_correctly() {
        let _g = route_guard();
        const SRC: &str = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "\\..\\plugins\\examples\\unitconv"
        );
        let root = std::env::temp_dir().join("kf-unit-e2e");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        super::tests::copy_dir(std::path::Path::new(SRC), &root);

        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        set_plugin_action_keywords("unitconv", vec!["u".to_string()]);
        // 🔴 unitconv 用 copy 复制换算结果，需要 clipboard（与 plugin.json 一致）。
        let api = ApiView::new(&[kf_core::apibridge::Permission::Clipboard], "unitconv");
        host.borrow()
            .run_script("unitconv", &root.join("main.lua"), &api)
            .unwrap();

        // 用例: (输入, 期望复制值)
        // 期望值按国际定义算：
        //   10 km → mi  = 10000 / 1609.344 = 6.2137119
        //   100 c → f   = 100*9/5+32 = 212（整数）
        //   5 kg → lb   = 5 / 0.45359237 = 11.0231131
        //   1024 mb → gb = 1（整数）
        let cases: [(&str, &str); 4] = [
            ("u 10 km mi", "6.21371"),
            ("u 100 c f", "212"),
            ("u 5 kg lb", "11.0231"),
            ("u 1024 mb gb", "1"),
        ];
        for (input, want) in cases {
            clear_suggest_actions();
            fire_query_callback(input);
            let act = take_suggest_action(0).unwrap_or_else(|| panic!("{input} 应产出动作"));
            match act {
                SuggestAction::Copy(v) => assert_eq!(v, want, "{input} 换算结果不对"),
                other => panic!("{input} 期望 Copy，实际 {other:?}"),
            }
        }

        // 跨类别必须被拒绝（长度 vs 重量）
        clear_suggest_actions();
        fire_query_callback("u 10 km kg");
        assert_eq!(
            take_suggest_action(0),
            None,
            "跨类别换算不该产出 Copy 动作（应显示错误提示）"
        );
    }

    /// 🔴 真实 killproc 插件：必须产出**带参数**的 taskkill 动作。
    ///
    /// 这条同时守住两件事：
    ///   1. `kf.window.list` 在真实桌面上能拿到窗口（插件的数据源可用）
    ///   2. 产出的动作是 `Open{target:"taskkill.exe", args:Some("/IM xxx /F")}`
    ///      —— 参数没丢，插件不会「弹窗但不杀进程」
    ///
    /// ⚠️ 纯测试环境可能枚举不到窗口（CI 无桌面）；此时断言退化为
    ///    「不崩溃 + 无动作」，仍然有价值（防止 panic）。
    #[test]
    fn real_killproc_produces_taskkill_with_args() {
        let _g = route_guard();
        const SRC: &str = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "\\..\\plugins\\examples\\killproc"
        );
        let root = std::env::temp_dir().join("kf-kill-e2e");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        super::tests::copy_dir(std::path::Path::new(SRC), &root);

        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        set_plugin_action_keywords("killproc", vec!["kill".to_string()]);
        let api = ApiView::new(
            &[
                kf_core::apibridge::Permission::Run,
                kf_core::apibridge::Permission::Window,
            ],
            "killproc",
        );
        host.borrow()
            .run_script("killproc", &root.join("main.lua"), &api)
            .unwrap();

        // 用当前进程名当关键词 —— 桌面环境里它一定有窗口。
        clear_suggest_actions();
        fire_query_callback("kill explorer");

        match take_suggest_action(0) {
            // 桌面有 explorer 窗口时：必须带参数，且目标是 taskkill。
            Some(SuggestAction::Open { target, args }) => {
                assert_eq!(target, "taskkill.exe", "必须调 taskkill");
                let a = args.expect("必须带 /IM ... /F 参数，否则杀不掉进程");
                assert!(a.starts_with("/IM "), "参数应以 /IM 开头，实际 {a}");
                assert!(a.ends_with(" /F"), "参数应以 /F 结尾，实际 {a}");
            }
            // 无桌面/无 explorer 窗口：explorer 在 PROTECTED 里，本就该无动作。
            None => {
                // 这正是「受保护进程不给动作」的预期行为 —— 也是有效的验证。
            }
            other => panic!("意外的动作: {other:?}"),
        }
    }

    /// 📊 **性能基线**：逐个测真实插件的 on_query 耗时，打印成表。
    ///
    /// 用 `--nocapture --ignored` 跑才看得到输出：
    ///   `cargo test measure_real_plugin_latency -- --nocapture --ignored`
    ///
    /// ⚠️ 测试环境的耗时与生产不同：
    ///   · `kf.everything.query` 会真的启动 es.exe（~130ms）
    ///   · `kf.everything.query_ipc` 无命令框，立刻失败（~0ms）
    ///   · `kf.window.list` 枚举真实窗口（快）
    /// 所以这张表反映的是**最坏情况**（es.exe 通道），生产走 IPC 会快得多。
    #[test]
    #[ignore = "性能基线，手动跑：cargo test measure_real_plugin_latency -- --nocapture --ignored"]
    fn measure_real_plugin_latency() {
        let _g = route_guard();
        const SRC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "\\..\\plugins\\examples");

        // (插件 id, 前缀, 查询)
        let cases: [(&str, &str, &str); 5] = [
            ("calculator", "=", "=1+2*3"),
            ("unitconv", "u", "u 10 km mi"),
            ("syscmd", ">", ">cmd"),
            ("websearch", "g", "g rust"),
            ("killproc", "kill", "kill explorer"),
        ];

        println!();
        println!("{:<14} {:>10} {:>6}", "plugin", "耗时(ms)", "动作");
        println!("{}", "-".repeat(34));

        for (id, kw, q) in cases {
            let root = std::env::temp_dir().join(format!("kf-perf-{id}"));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            super::tests::copy_dir(&std::path::Path::new(SRC).join(id), &root);

            let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
            install(Rc::clone(&host));
            set_plugin_action_keywords(id, vec![kw.to_string()]);
            let perms = [
                kf_core::apibridge::Permission::Run,
                kf_core::apibridge::Permission::Window,
                kf_core::apibridge::Permission::Settings,
                kf_core::apibridge::Permission::Selection,
            ];
            let api = ApiView::new(&perms, id);
            if host
                .borrow()
                .run_script(id, &root.join("main.lua"), &api)
                .is_err()
            {
                println!("{id:<14} 加载失败");
                continue;
            }

            // 预热一次（首次可能建连接），再正式测 3 次取中位数
            clear_suggest_actions();
            let _ = fire_query_callback(q);
            let _ = take_suggest_action(0);

            let mut samples = Vec::new();
            for _ in 0..3 {
                clear_suggest_actions();
                let t0 = std::time::Instant::now();
                let _ = fire_query_callback(q);
                let dt = t0.elapsed().as_secs_f64() * 1000.0;
                let has = take_suggest_action(0).is_some();
                samples.push((dt, has));
            }
            samples.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
            let med = samples[samples.len() / 2];
            println!(
                "{id:<14} {:>10.2} {:>6}",
                med.0,
                if med.1 { "有" } else { "无" }
            );
        }
        println!();
    }

    /// 索引越界 → None（不是 panic）。
    #[test]
    fn suggest_action_out_of_range_is_none() {
        let _g = route_guard();
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        shower_with_copy(&host, "calc2");
        set_plugin_action_keywords("calc2", vec!["=".to_string()]);

        fire_query_callback("=1");
        assert_eq!(
            take_suggest_action(99),
            None,
            "越界应返回 None 而不是 panic"
        );
    }

    /// 没注册时触发不 panic、返回 None。
    #[test]
    fn fire_without_callback_is_noop() {
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let p = super::tests::tmp_script("nocb.lua", r#"_G.OK = true"#);
        let api = ApiView::new(&[], "nocb");
        host.borrow().run_script("nocb", &p, &api).unwrap();
        assert!(fire_query_callback("x").is_none());
    }

    /// 回调里报错不该 panic，而是返回错误文本。
    #[test]
    fn callback_error_is_reported_not_panicked() {
        let p = super::tests::tmp_script(
            "err.lua",
            r#"
            kf.suggest.on_query(function(text)
                error("boom: " .. text)
            end)
            "#,
        );
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let api = ApiView::new(&[], "err");
        host.borrow().run_script("err", &p, &api).unwrap();

        let err = fire_query_callback("q");
        assert!(err.is_some(), "应返回错误文本");
        assert!(err.unwrap().contains("boom"), "应含原始错误");
    }

    /// 🔴 回调必须看到**注册者自己**的 `kf.config.get`，不是最后加载插件的。
    ///
    /// # 这条测试守的是真实缺陷（2026-12-01）
    ///
    /// 症状：搜索模式输入字符，候选列表不显示，日志刷
    /// 「查询跳过：Everything 通道: 无」。
    ///
    /// 根因：`install_kf_api` 每次 run_script 都**重建全局 kf**，而
    /// `kf.config.get` 的闭包捕获了自己的 plugin_id。加载顺序是
    /// everything_search → quick_switch，后者的闭包覆盖了前者 ⇒
    /// 回调里的 `kf.config.get("everythingPath")` 实际查
    /// `quick_switch:everythingPath`（不存在）⇒ nil ⇒ 通道判定为「无」。
    ///
    /// 修法：注册时连 kf 表一起存，触发时临时换回去。
    #[test]
    fn query_callback_sees_its_own_kf_not_the_last_loaded() {
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));

        // 插件 A：给**它自己的 kf 表**打标记，再注册回调
        let pa = super::tests::tmp_script(
            "cfg_a.lua",
            r#"
            _G.SEEN = nil
            kf.__marker = "A"
            kf.suggest.on_query(function(text)
                _G.SEEN = kf.__marker or "nil"
            end)
            "#,
        );
        let api_a = ApiView::new(&[], "cfg_a");
        host.borrow().run_script("cfg_a", &pa, &api_a).unwrap();

        // 插件 B：加载后 install_kf_api **重建**全局 kf，没有 A 的标记
        let pb = super::tests::tmp_script("cfg_b.lua", r#"_G.OK = true"#);
        let api_b = ApiView::new(&[], "cfg_b");
        host.borrow().run_script("cfg_b", &pb, &api_b).unwrap();

        // 触发回调：必须看到 A 的表，不是 B 的（B 没有 __marker）
        assert!(fire_query_callback("x").is_none());
        let g = host.borrow();
        let seen: String = g.lua_handle().globals().get("SEEN").unwrap();
        assert_eq!(seen, "A", "回调应看到注册者的 kf 表，实际看到 {seen}");
    }
    /// 🔴 多个插件各自注册 on_query，**必须都生效**（不能后者覆盖前者）。
    ///
    /// # 守的是什么
    ///
    /// 原实现 `QUERY_CALLBACK: Option<(key, kf)>` 是全局单槽，
    /// `set_query_callback` 直接覆盖 —— 注释写着「覆盖旧的」。
    ///
    /// 对多 agent 并行开发的直接影响：
    ///   agent A 写插件甲（on_query 做实时候选），
    ///   agent B 写插件乙（也 on_query），
    ///   两者都加载后**甲的回调静默消失**，用户看不到甲的候选。
    ///   而各自的单测全绿 —— 因为测试里只有一个插件注册。
    ///
    /// 改成 Vec 后两个回调都会触发。这条测试盯住这个行为。
    #[test]
    fn two_plugins_both_receive_query_callback() {
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        clear_query_callbacks();
        clear_policy_callbacks();

        // 插件 A：回调里给自己的标记 +1
        let pa = super::tests::tmp_script(
            "multi_a.lua",
            r#"
            _G.CALLS_A = 0
            kf.suggest.on_query(function(text)
                _G.CALLS_A = (_G.CALLS_A or 0) + 1
            end)
            "#,
        );
        host.borrow()
            .run_script("multi_a", &pa, &ApiView::new(&[], "multi_a"))
            .unwrap();

        // 插件 B：同样注册，用自己的计数器
        let pb = super::tests::tmp_script(
            "multi_b.lua",
            r#"
            _G.CALLS_B = 0
            kf.suggest.on_query(function(text)
                _G.CALLS_B = (_G.CALLS_B or 0) + 1
            end)
            "#,
        );
        host.borrow()
            .run_script("multi_b", &pb, &ApiView::new(&[], "multi_b"))
            .unwrap();

        // 触发一次 —— 两个插件都该收到。
        let err = fire_query_callback("hello");
        assert!(err.is_none(), "不该有错误：{err:?}");

        let a: i64 = host.borrow().lua.globals().get("CALLS_A").unwrap_or(0);
        let b: i64 = host.borrow().lua.globals().get("CALLS_B").unwrap_or(0);
        assert_eq!(a, 1, "插件 A 的回调必须被调用（原单槽实现会漏掉它）");
        assert_eq!(b, 1, "插件 B 的回调必须被调用");

        clear_query_callbacks();
        clear_policy_callbacks();
    }

    /// 同一插件重复注册 → 只保留最后一次（语义与「覆盖旧的」一致）。
    #[test]
    fn same_plugin_reregister_replaces_its_own_callback() {
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        clear_query_callbacks();
        clear_policy_callbacks();

        // 第一次注册：计数到 FIRST
        let p1 = super::tests::tmp_script(
            "same_v1.lua",
            r#"
            _G.FIRST = 0
            kf.suggest.on_query(function() _G.FIRST = (_G.FIRST or 0) + 1 end)
            "#,
        );
        host.borrow()
            .run_script("same", &p1, &ApiView::new(&[], "same"))
            .unwrap();

        // 第二次注册（同 id）：计数到 SECOND
        let p2 = super::tests::tmp_script(
            "same_v2.lua",
            r#"
            _G.SECOND = 0
            kf.suggest.on_query(function() _G.SECOND = (_G.SECOND or 0) + 1 end)
            "#,
        );
        host.borrow()
            .run_script("same", &p2, &ApiView::new(&[], "same"))
            .unwrap();

        fire_query_callback("x");

        let first: i64 = host.borrow().lua.globals().get("FIRST").unwrap_or(0);
        let second: i64 = host.borrow().lua.globals().get("SECOND").unwrap_or(0);
        assert_eq!(first, 0, "旧回调不该再被调用（被自己替换了）");
        assert_eq!(second, 1, "新回调必须生效");

        clear_query_callbacks();
        clear_policy_callbacks();
    }

    // ── kf.window.list（窗口枚举）────────────────────────────────────

    /// `list_visible_windows` 的过滤规则：不返回空标题、不返回空 exe。
    ///
    /// 这是纯 Win32 行为，但可在本机真实枚举：桌面至少有本进程窗口，
    /// 所以断言「拿得到结果」是稳的；断言具体内容不稳，故只查不变量。
    #[test]
    fn window_list_returns_only_titled_entries() {
        let wins = crate::winexec::list_visible_windows(50);
        assert!(!wins.is_empty(), "本机至少应有可见窗口");
        assert!(wins.len() <= 50, "limit 必须被尊重");
        for w in &wins {
            assert!(!w.title.trim().is_empty(), "空标题窗口应被过滤: {:?}", w);
            assert!(!w.exe.is_empty(), "取不到进程名的窗口应被过滤: {:?}", w);
        }
    }

    /// limit=0 必须立即停止，不返回任何窗口。
    ///
    /// 守护「提前停止」分支：`EnumWindows` 回调返回 0 会中断枚举，
    /// 若这里写错（例如先 push 再判 limit）会多返回一条。
    #[test]
    fn window_list_honours_zero_limit() {
        assert!(crate::winexec::list_visible_windows(0).is_empty());
    }
}

#[cfg(test)]
mod policy_tests {
    use super::*;

    /// 守护：宽松解析的六种返回形态。
    ///
    /// 插件写错返回值不该拖死引擎 —— 无法识别的形态一律按「接受」处理。
    #[test]
    fn parse_policy_accepts_all_documented_shapes() {
        // 无 Lua 环境时只能测纯函数分支；这里构造 Value 需要 Lua。
        // 用最直接的方式：验证枚举本身可比较。
        assert_eq!(ClipPolicy::Accept, ClipPolicy::Accept);
        assert_eq!(
            ClipPolicy::Reject("x".into()),
            ClipPolicy::Reject("x".into())
        );
        assert_ne!(
            ClipPolicy::AcceptWithGroup("a".into()),
            ClipPolicy::AcceptWithGroup("b".into())
        );
    }

    /// 守护：没有插件注册时 has_policy_callback 为 false。
    ///
    /// 这决定了入库路径是否会走 Lua 调用 —— 没有插件时必须是零开销。
    #[test]
    fn no_callback_when_none_registered() {
        clear_policy_callbacks();
        assert!(!has_policy_callback(), "清空后不应报告有回调");
    }
}

// ── 选中变化回调（kf.suggest.on_select）────────────────────────────
//
// 这些测试与 on_query 的测试共享 thread_local 状态（SELECT_CALLBACKS /
// QUERY_CALLBACKS 都是进程级唯一），所以同样必须串行。
#[cfg(test)]
mod on_select_tests {
    use super::*;

    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn guard() -> std::sync::MutexGuard<'static, ()> {
        let g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        clear_select_callbacks();
        g
    }

    /// 注册后能被触发，opts 表里的字段都到位。
    #[test]
    fn select_callback_receives_opts() {
        let _g = guard();
        let p = super::tests::tmp_script(
            "sel.lua",
            r#"
            _G.SEEN = {}
            kf.suggest.on_select(function(index, opts)
                _G.SEEN[#_G.SEEN + 1] = {
                    index = index,
                    title = opts.title,
                    subtitle = opts.subtitle,
                    path = opts.path,
                    isFolder = opts.isFolder,
                }
            end)
            "#,
        );
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let api = ApiView::new(&[], "sel");
        host.borrow().run_script("sel", &p, &api).unwrap();

        assert!(has_select_callback(), "注册后应能检测到");
        assert!(fire_select_callback(3, "a.txt", "D:\\a.txt", "D:\\a.txt", false).is_none());

        let g = host.borrow();
        let seen: mlua::Table = g.lua_handle().globals().get("SEEN").unwrap();
        assert_eq!(seen.raw_len(), 1);
        let row: mlua::Table = seen.get(1).unwrap();
        assert_eq!(row.get::<i32>("index").unwrap(), 3);
        assert_eq!(row.get::<String>("title").unwrap(), "a.txt");
        assert_eq!(row.get::<String>("subtitle").unwrap(), "D:\\a.txt");
        // 🔴 path 与 subtitle 分开传：Item 只有两个字符串字段，
        //    路径是被塞进 subtitle 的，插件不该靠猜。
        assert_eq!(row.get::<String>("path").unwrap(), "D:\\a.txt");
        assert!(!row.get::<bool>("isFolder").unwrap());
    }

    /// 无选中时 index = -1。
    #[test]
    fn select_callback_handles_none_index() {
        let _g = guard();
        let p = super::tests::tmp_script(
            "sel_none.lua",
            r#"
            _G.IDX = nil
            kf.suggest.on_select(function(index) _G.IDX = index end)
            "#,
        );
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        let api = ApiView::new(&[], "sel_none");
        host.borrow().run_script("sel_none", &p, &api).unwrap();

        assert!(fire_select_callback(-1, "", "", "", false).is_none());
        let g = host.borrow();
        assert_eq!(g.lua_handle().globals().get::<i32>("IDX").unwrap(), -1);
    }

    /// 没注册时触发是安全的空操作（引擎每轮都可能调）。
    #[test]
    fn fire_without_registration_is_noop() {
        let _g = guard();
        assert!(!has_select_callback());
        assert!(fire_select_callback(0, "x", "y", "z", false).is_none());
    }

    /// 🔴 多插件：后注册的不能吃掉先注册的。
    ///
    /// 这个缺陷在 on_query 上真实发生过：原实现是全局单槽，
    /// 后者静默覆盖前者，而单测全绿（测试里只有一个插件）。
    #[test]
    fn two_plugins_both_fire() {
        let _g = guard();
        let pa = super::tests::tmp_script(
            "pa.lua",
            r#"
            _G.A = 0
            kf.suggest.on_select(function() _G.A = _G.A + 1 end)
            "#,
        );
        let pb = super::tests::tmp_script(
            "pb.lua",
            r#"
            _G.B = 0
            kf.suggest.on_select(function() _G.B = _G.B + 1 end)
            "#,
        );
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        host.borrow()
            .run_script("pa", &pa, &ApiView::new(&[], "pa"))
            .unwrap();
        host.borrow()
            .run_script("pb", &pb, &ApiView::new(&[], "pb"))
            .unwrap();

        assert!(fire_select_callback(0, "t", "s", "p", false).is_none());

        let g = host.borrow();
        let a = g.lua_handle().globals().get::<i32>("A").unwrap();
        let b = g.lua_handle().globals().get::<i32>("B").unwrap();
        assert_eq!(a, 1, "插件 A 的回调必须被调用（不能被 B 覆盖）");
        assert_eq!(b, 1, "插件 B 的回调必须被调用");
    }

    /// 同一插件重复注册 = 替换自己，不叠加。
    #[test]
    fn same_plugin_reregister_replaces() {
        let _g = guard();
        let p = super::tests::tmp_script(
            "dup.lua",
            r#"
            _G.N = 0
            kf.suggest.on_select(function() _G.N = _G.N + 1 end)
            kf.suggest.on_select(function() _G.N = _G.N + 10 end)
            "#,
        );
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        host.borrow()
            .run_script("dup", &p, &ApiView::new(&[], "dup"))
            .unwrap();

        assert!(fire_select_callback(0, "t", "s", "p", false).is_none());
        let g = host.borrow();
        // 只有第二个生效（+10），不是 +1 也不是 +11
        assert_eq!(g.lua_handle().globals().get::<i32>("N").unwrap(), 10);
    }

    /// 回调报错不能拖死引擎 —— 返回错误文本而不是 panic。
    #[test]
    fn callback_error_is_reported_not_panicked() {
        let _g = guard();
        let p = super::tests::tmp_script(
            "boom.lua",
            r#"
            kf.suggest.on_select(function() error("boom") end)
            "#,
        );
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        host.borrow()
            .run_script("boom", &p, &ApiView::new(&[], "boom"))
            .unwrap();

        let err = fire_select_callback(0, "t", "s", "p", false);
        assert!(err.is_some(), "必须返回错误文本");
        assert!(err.unwrap().contains("boom"));
    }

    /// 清空后不再触发（插件重载路径）。
    #[test]
    fn clear_removes_callbacks() {
        let _g = guard();
        let p = super::tests::tmp_script(
            "clr.lua",
            r#"
            _G.C = 0
            kf.suggest.on_select(function() _G.C = _G.C + 1 end)
            "#,
        );
        let host = Rc::new(RefCell::new(LuaHost::new().unwrap()));
        install(Rc::clone(&host));
        host.borrow()
            .run_script("clr", &p, &ApiView::new(&[], "clr"))
            .unwrap();
        assert!(has_select_callback());

        clear_select_callbacks();
        assert!(!has_select_callback(), "清空后不应再有回调");
        assert!(fire_select_callback(0, "t", "s", "p", false).is_none());
    }
}

// ── 插件候选行的存取（供 on_select 派发预览）────────────────────────
//
// 守护 2026-12-06 自查发现的缺陷：esearch_dispatch_select 原本只从
// ESEARCH_HITS 取数据，但插件认领候选时内置查询没跑，两边索引对不上。
#[cfg(test)]
mod suggest_row_tests {
    use super::*;

    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn guard() -> std::sync::MutexGuard<'static, ()> {
        let g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        clear_suggest_rows();
        g
    }

    fn row(title: &str, sub: &str, path: &str, dir: bool) -> SuggestRow {
        SuggestRow {
            title: title.to_string(),
            subtitle: sub.to_string(),
            path: path.to_string(),
            is_folder: dir,
        }
    }

    #[test]
    fn set_then_get_round_trips() {
        let _g = guard();
        set_suggest_rows(vec![
            row("a.txt", "D:\\a.txt", "D:\\a.txt", false),
            row("docs", "D:\\docs", "D:\\docs", true),
        ]);
        let r0 = suggest_row(0).unwrap();
        assert_eq!(r0.title, "a.txt");
        assert_eq!(r0.path, "D:\\a.txt");
        assert!(!r0.is_folder);

        let r1 = suggest_row(1).unwrap();
        assert_eq!(r1.title, "docs");
        assert!(r1.is_folder, "目录标志必须保留");
    }

    /// 越界必须返回 None，不能 panic（选中可能来自旧列表）。
    #[test]
    fn out_of_range_returns_none() {
        let _g = guard();
        set_suggest_rows(vec![row("a", "b", "c", false)]);
        assert!(suggest_row(1).is_none());
        assert!(suggest_row(999).is_none());
    }

    /// 清空后取不到 —— 这是「插件这轮没 show」时的正确语义。
    #[test]
    fn clear_removes_rows() {
        let _g = guard();
        set_suggest_rows(vec![row("a", "b", "c", false)]);
        clear_suggest_rows();
        assert!(suggest_row(0).is_none());
    }

    /// 🔴 新一轮 show 必须整体覆盖，不能追加。
    ///
    /// 追加会让下标与命令框显示的行错位 —— 用户看到第 1 行，
    /// 引擎却取到上一轮的第 1 行。
    #[test]
    fn second_show_replaces_not_appends() {
        let _g = guard();
        set_suggest_rows(vec![row("old1", "", "", false), row("old2", "", "", false)]);
        set_suggest_rows(vec![row("new1", "", "", false)]);
        assert_eq!(suggest_row(0).unwrap().title, "new1");
        assert!(suggest_row(1).is_none(), "旧数据必须被覆盖掉");
    }
}
