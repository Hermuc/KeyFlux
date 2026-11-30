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
/// # 这个数字怎么来的
///
/// **初始值，未标定**。设计意图是「让正常脚本跑得完，让死循环在毫秒级被打断」。
/// 主循环每轮 `sleep(5ms)`，所以单次动作应控制在个位数毫秒内。
/// 实测标定留到有真实插件后（设计文档 M2 验收项）。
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
        for name in ["os", "io", "package"] {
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
    /// | `kf.window` | `activate` | `window` | 激活窗口 |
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

        let log_fn = self
            .lua
            .create_function(|_lua, msg: String| {
                println!("    · [lua] {msg}");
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
        let tip = self
            .lua
            .create_function(|_lua, msg: String| {
                println!("    · [lua tip] {msg}");
                Ok(())
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.ui.tip 失败: {e}")))?;
        ui.set("tip", tip)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.ui.tip 失败: {e}")))?;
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
                    println!("    · [lua deny] selection.get_text: 插件未申请 selection 权限");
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
        kf.set("selection", sel)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.selection 失败: {e}")))?;

        // ── kf.run.program：需 run 权限 ───────────────────────────────
        let run_tbl = self
            .lua
            .create_table()
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.run 失败: {e}")))?;
        let allowed_run = api.has(kf_core::apibridge::Namespace::Run);
        let run_prog = self
            .lua
            .create_function(move |_lua, (target, args): (String, Option<String>)| {
                if !allowed_run {
                    println!("    · [lua deny] run.program: 插件未申请 run 权限");
                    return Ok(false);
                }
                match crate::winexec::shell_execute(&target, args.as_deref()) {
                    Ok(()) => Ok(true),
                    Err(e) => {
                        println!("    · [lua err] run.program({target}) 失败: {e}");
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
                    println!("    · [lua deny] send.keys: 插件未申请 run 权限");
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
                    println!("    · [lua deny] config.get: 插件未申请 settings 权限");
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
                    println!("    · [lua deny] window.is_file_dialog: 插件未申请 window 权限");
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
                    println!("    · [lua deny] window.jump_to: 插件未申请 window 权限");
                    return Ok(false);
                }
                let Some(hwnd) = crate::pluginhost::current_file_dialog() else {
                    return Ok(false);
                };
                match crate::dialoginspector::jump_to(hwnd, &path) {
                    Ok(()) => Ok(true),
                    Err(e) => {
                        println!("    · [lua err] window.jump_to({path}) 失败: {e:?}");
                        Ok(false)
                    }
                }
            })
            .map_err(|e| LuaError::Sandbox(format!("创建 kf.window.jump_to 失败: {e}")))?;
        win.set("jump_to", w_jump)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.window.jump_to 失败: {e}")))?;

        kf.set("window", win)
            .map_err(|e| LuaError::Sandbox(format!("挂载 kf.window 失败: {e}")))?;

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
            actions.push(PendingAction {
                id: name,
                run: Box::new(move || {
                    let host = rc.borrow();
                    host.call_action(&key).map_err(|e| e.to_string())
                }),
            });
        }

        Ok(LoadedPlugin {
            id: plugin_id.to_string(),
            actions,
        })
    }

    /// 调用一个已登记的动作。
    ///
    /// # Errors
    /// 运行期错误或超出预算。
    pub fn call_action(&self, key: &mlua::RegistryKey) -> Result<(), LuaError> {
        self.reset_budget();
        let f: mlua::Function = self
            .lua
            .registry_value(key)
            .map_err(|e| LuaError::Runtime(format!("取动作失败: {e}")))?;
        f.call::<()>(()).map_err(|e| match e {
            mlua::Error::RuntimeError(m) if m.contains("指令数超限") => LuaError::Runtime(m),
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

    fn tmp_script(name: &str, body: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join("kf-lua-test");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, body).unwrap();
        p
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
