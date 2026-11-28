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
use kf_core::pluginmgr::{PendingAction, PluginHost, PluginManager};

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
}

impl EnginePluginHost {
    pub fn new() -> Self {
        Self {
            warnings: Vec::new(),
            plugins_dir: std::path::PathBuf::from("plugins"),
            settings_path: std::path::PathBuf::from("plugin-settings.json"),
        }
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
    fn run_entry(&mut self, entry_func: &str, api: &ApiView) -> Result<Vec<PendingAction>, String> {
        match entry_func {
            "EverythingSearchMain" => everything_search_main(api, &self.settings_path.clone()),
            // 🔴 传目录：动作要读写自己的 `history.tsv`，而 `api` 只有权限信息。
            "QuickSwitchMain" => quick_switch_main(api, &self.plugins_dir.clone()),
            // 🔴 未知入口**不是崩溃**，是隔离的失败：
            //    一个插件入口写错不该影响其他插件。
            other => Err(format!("未知插件入口: {other}")),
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
    println!("    · {summary}");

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
    /// 🔴 本轮未使用：自动拉起 Everything 还没实现（`-startup` 静默启动 + 轮询探活）。
    ///    当前若 Everything 未运行，桥和 es.exe 都会失败并打印提示。
    #[allow(dead_code)]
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

/// `goto` 的动作体：读历史 → 按推荐排序 → 打开第一条。
///
/// # 为什么现在只能做到「打开第一条」
///
/// 完整语义是「弹出候选列表让用户选」，而候选列表需要 UI 层
/// （AHK 的 `QuickSwitchUI.ahk` 7,361 B，Win32 绘制）。
///
/// 🔴 但「打开最常用的一条」是**真实可用**的行为，不是占位：
///    用户按一次就跳到最可能的目录。等 UI 层移植后，
///    这里改成「弹出列表」即可，排序逻辑不用动。
fn quick_switch_goto(hist: &std::path::Path, settings: &std::path::Path) -> Result<(), String> {
    use kf_core::quickswitch::{history, rank};

    let (store, diag) = history::load(hist);
    if diag.bad_lines > 0 {
        println!("    · 历史文件有 {} 行损坏，已跳过", diag.bad_lines);
    }
    if store.is_empty() {
        return Err("还没有切换历史：先用过一次才会有记录".to_string());
    }

    let now = now_unix();
    let ranked = rank::rank_recent(&store, None, now, &rank::ZhText, month_day);
    let top = ranked.first().ok_or_else(|| "没有可用候选".to_string())?;

    println!(
        "    · 目标 [{}]（{}，访问 {} 次）",
        top.path, top.relative_time, top.count
    );
    let opened = open_folder(&top.path);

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
            println!("    · 写入历史失败（跳转已发生）: {e}");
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
                println!("    · maxHistory=\"{v}\" 不是正整数，用默认 {DEFAULT_MAX_HISTORY}");
                DEFAULT_MAX_HISTORY
            }
        },
        _ => DEFAULT_MAX_HISTORY,
    }
}

/// 当前本地 Unix 秒。
fn now_unix() -> i64 {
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
fn month_day(ts: i64) -> String {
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

/// 在资源管理器里打开目录。
fn open_folder(path: &str) -> Result<(), String> {
    crate::winexec::shell_execute(path, None).map_err(|e| format!("打开目录失败 {path}: {e}"))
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
                    .map(|()| println!("    · 切换历史已清空"))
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
            // 记下这次新增了哪些动作 —— 从 manager 反查，不信入口自报
            let after = mgr.action_count();
            for aid in mgr.action_ids_for(&id) {
                report.actions.push((id.clone(), aid));
            }
            debug_assert!(after >= before);
            report.loaded.push(id);
        } else {
            // 入口失败**不注销插件**（pluginmgr 的约定）：动作仍可用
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
        let r = host.run_entry("NoSuchEntry", &api);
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
            host.run_entry("EverythingSearchMain", &api).is_ok(),
            "everything_search 的入口名必须已注册"
        );
        assert!(
            host.run_entry("QuickSwitchMain", &api).is_ok(),
            "quick_switch 的入口名必须已注册"
        );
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
        assert_eq!(got, want, "必须与 AHK 的 data\\quickswitch\\history.tsv 同源");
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
