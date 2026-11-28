//! 选中内容处理器（`bin/lib/rules/SelectedAction/Handlers.ahk`，127 行）。
//!
//! # 这个模块做什么
//!
//! 用户在任意程序里选中一段内容，按快捷键，选中的东西交给某个「处理器」落地：
//!
//! | AHK 函数 | 行号 | 本模块 | 副作用 |
//! |---|---|---|---|
//! | `DownloadMagnet` | 13-23 | [`download_magnet`] | 用系统默认 BT 工具打开磁力链 |
//! | `CheckMagnetHandler` | 30-42 | [`check_magnet_handler`] | 读注册表（只读） |
//! | `OpenRegistryKey` | 50-67 | [`open_registry_key`] | 写注册表 + 重启 regedit |
//! | `RunReplaced` | 76-85 | [`run_replaced`] | 逐行启动命令 |
//! | `RunScriptWithSelected` | 105-112 | [`run_script_with_selected`] | 写临时脚本 + 启动 AHK |
//! | `ToAHKString` | 120-126 | [`to_ahk_string`] | 无（纯函数） |
//!
//! `QuoteIfSpace`（92-98 行）**不在本模块实现** —— 见下节。
//!
//! # 复用的已有能力（重要：不要重写）
//!
//! 移植前逐一核对过 `kf-core`，以下能力**已存在**，本模块直接调用：
//!
//! | AHK | 已有实现 | 复用方式 |
//! |---|---|---|
//! | `QuoteIfSpace` | `execctx::quote_if_space` | 直接调用，逐字节等价 |
//! | `SelectionContext.Normalize` | `execctx::ExecContext::expand` | 构造上下文后调 `expand` |
//! | `magnet_no_handler` / `registry_open_failed` 文案 | `translation::Translation::get` | 本模块只产出**键名** |
//!
//! 本模块**只**实现 Handlers.ahk 独有的部分：首行提取、磁力链分发、
//! 注册表定位、命令替换、脚本落地。
//!
//! # 与 `planexpand` 的分工（容易混淆）
//!
//! | | `planexpand::expand_plan` | 本模块 `run_replaced` |
//! |---|---|---|
//! | 输入 | `ActionPlan`（结构化动作） | 命令**字符串**模板 |
//! | 加引号的对象 | `target` 字段整体 | 替换进去的**选中内容** |
//! | 用途 | 热键动作（TypeID 1） | 选中动作的 `open` / `run` 行为 |
//!
//! 🔴 **两者不能互换**。`run_replaced` 的模板形如 `code.exe %selected%`，
//! 加引号必须只包住路径，不能包住整条命令 —— 详见 [`build_run_commands`]。
//!
//! # 为什么没有 Win32
//!
//! 六个函数里有五个要碰系统（读注册表、杀进程、启动程序、写文件）。全部抽到
//! [`HandlerHost`]，本模块只剩**决策**：
//!
//! ```text
//! 选中内容 ──> 决策（本模块，可单测） ──> HandlerHost ──> Win32
//! ```
//!
//! # 提示文案由调用方落地
//!
//! AHK 的 `Tip(Translation().magnet_no_handler, -2500)` 在本模块变成
//! [`HandlerOutcome::UserNotice`]，只携带**文案键**。
//!
//! 理由与 `imehost::SessionEffect` 一致（`imehost.rs:48-50`）：
//! 模块**产出**要展示什么，不持有展示层。这样本模块退役时 UI 状态不跟着消失，
//! 而且测试可以断言「该提示哪个键」而不去比对中英文案。

use crate::execctx::{self, ExecContext, ExpandError};

/// `regedit` 记住上次位置的注册表键（`Handlers.ahk:55`）。
///
/// # 为什么是这条路
///
/// regedit 启动时读这个值自动定位（系统内置行为），因此**不需要管理员权限**，
/// 也不需要第三方工具。代价是必须重启 regedit —— 它只在启动时读一次。
pub const REGEDIT_LASTKEY_KEY: &str =
    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Applets\Regedit";

/// 上条键里存放路径的值名。
pub const REGEDIT_LASTKEY_VALUE: &str = "LastKey";

/// `magnet:` 协议处理器的注册位置（`Handlers.ahk:32`）。
///
/// `HKCR` 是 `HKLM\Software\Classes` 与 `HKCU\Software\Classes`
/// 的**合并视图**，普通用户权限即可读。
pub const MAGNET_COMMAND_KEY: &str = r"HKCR\magnet\shell\open\command";

/// 注册表编辑器进程名。
pub const REGEDIT_PROCESS: &str = "regedit.exe";

/// 等待 regedit 退出的上限（毫秒；`Handlers.ahk:64` 的 2 秒）。
///
/// 🔴 regedit 没有「未保存的修改」这个概念，强杀是安全的（`Handlers.ahk:47` 的注释）。
/// 但**必须等它真的退出**再启动新的 —— 否则新实例检测到已有实例会转去激活旧窗口，
/// 而旧窗口还停在旧路径上。
pub const REGEDIT_KILL_TIMEOUT_MS: u64 = 2000;

/// 文案键：未注册磁力链处理器（`Handlers.ahk:19`）。
///
/// 文案本身在 `translation::Translation`，本模块只给键。
pub const NOTICE_MAGNET_NO_HANDLER: &str = "magnet_no_handler";

/// 文案键：注册表路径无法定位（`Handlers.ahk:59`）。
pub const NOTICE_REGISTRY_OPEN_FAILED: &str = "registry_open_failed";

/// 临时脚本文件名（`Handlers.ahk:106` 的 `data\selected_action_cache.ahk`）。
pub const SCRIPT_FILE_NAME: &str = "selected_action_cache.ahk";

/// 外部副作用的注入点。
///
/// # 为什么这些方法长这样
///
/// 每个方法都**一一对应** AHK 的一个内置函数，参数也照抄 AHK 的语义：
///
/// | 方法 | AHK |
/// |---|---|
/// | [`read_registry_string`](HandlerHost::read_registry_string) | `RegRead` |
/// | [`write_registry_string`](HandlerHost::write_registry_string) | `RegWrite` |
/// | [`process_exists`](HandlerHost::process_exists) | `ProcessExist` |
/// | [`close_process_and_wait`](HandlerHost::close_process_and_wait) | `ProcessClose` + `ProcessWaitClose` |
/// | [`run`](HandlerHost::run) | `Run` |
/// | [`write_text_file`](HandlerHost::write_text_file) | `FileOpen` 写模式 |
pub trait HandlerHost {
    /// 读注册表字符串值（REG_SZ）。
    ///
    /// `value_name` 为 `None` 表示读**键的默认值** —— AHK 的
    /// `RegRead("HKCR\magnet\shell\open\command")` 不带值名，读的正是默认值。
    ///
    /// 键不存在、值不存在、权限不足一律返回 `None`。
    /// 🔴 **不要区分「不存在」与「读不到」**：`Handlers.ahk:37-39` 明确
    /// 说明了未注册 `magnet:` 是正常状态，不是故障。
    fn read_registry_string(&mut self, key_path: &str, value_name: Option<&str>) -> Option<String>;

    /// 写注册表字符串值（REG_SZ）。
    ///
    /// 🔴 **实现必须自动创建缺失的键**。AHK 的 `RegWrite` 就是这么做的
    /// （`Handlers.ahk:55`），而 `Applets\Regedit` 这个键在从未打开过
    /// 注册表编辑器的机器上**不存在**。少了这一步，首次使用必定失败。
    fn write_registry_string(
        &mut self,
        key_path: &str,
        value_name: &str,
        value: &str,
    ) -> Result<(), String>;

    /// 进程是否在运行（按映像名，如 `regedit.exe`）。
    fn process_exists(&mut self, name: &str) -> bool;

    /// 结束进程并最多等待 `timeout_ms` 毫秒。
    ///
    /// 返回是否在超时前确实退出。调用方可以忽略 —— AHK 也忽略了
    /// `ProcessWaitClose` 的返回值。
    fn close_process_and_wait(&mut self, name: &str, timeout_ms: u64) -> bool;

    /// 运行程序 / URL / 完整命令行（AHK 的 `Run(target, working_dir)`）。
    fn run(&mut self, target: &str, working_dir: Option<&str>) -> Result<(), String>;

    /// 覆盖写 UTF-8 文本文件。
    ///
    /// 🔴 **不负责 BOM** —— BOM 的有无是「这个文件给谁读」的知识，属于本模块，
    /// 见 [`run_script_with_selected`]。
    fn write_text_file(&mut self, path: &str, content: &str) -> Result<(), String>;
}

/// 处理器的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandlerOutcome {
    /// 选中内容为空（或首行为空），什么也没做。
    ///
    /// AHK 的 `if not (line) { return }`。
    SkippedEmpty,
    /// 已执行，无话可说。
    Done,
    /// 需要向用户提示。
    ///
    /// `key` 是 [`crate::translation`] 的文案键；`detail` 是给日志用的
    /// 诊断串（对应 AHK 的 `EngineLogWarn`），可以为空。
    UserNotice {
        key: &'static str,
        detail: Option<String>,
    },
}

/// 处理器执行失败。
///
/// # 为什么区分 `Template` 与 `Host`
///
/// 两者处置方式完全不同：模板错是**配置问题**（用户该改配置），宿主错是
/// **环境问题**（重试或换环境）。混成一个 `String` 会让调用方只能笼统报错。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandlerError {
    /// 命令模板引用了未定义变量。
    Template(ExpandError),
    /// 宿主操作失败（启动程序 / 写文件 / 写注册表）。
    Host(String),
}

impl std::fmt::Display for HandlerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Template(e) => write!(f, "template: {e:?}"),
            Self::Host(m) => write!(f, "host: {m}"),
        }
    }
}

impl std::error::Error for HandlerError {}

/// 临时脚本的落地位置。
///
/// # 为什么参数化而不是硬编码
///
/// AHK 用 `A_WorkingDir`（引擎工作目录）拼出三个路径。Rust 侧不该假设进程
/// cwd 是什么 —— 那是调用方的知识。这里把三处都做成字段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptLayout {
    /// 临时脚本路径（AHK：引擎根 + `data\selected_action_cache.ahk`）。
    pub script_path: String,
    /// AHK 解释器路径（AHK：引擎根 + `bin\AutoHotkey64.exe`）。
    pub interpreter: String,
    /// 脚本运行时的工作目录（AHK：引擎根 + `data`）。
    ///
    /// 🔴 **不是脚本所在目录的巧合**：脚本内容里的相对路径按这个目录解析，
    /// AHK 原实现就把它设成了 `data`（`Handlers.ahk:111`）。
    pub working_dir: String,
}

impl ScriptLayout {
    /// 按引擎根目录拼出三个路径（等价于 AHK 的 `A_WorkingDir` 展开）。
    ///
    /// 路径分隔符统一用反斜杠：目标平台是 Windows，且 AHK 侧硬编码的就是反斜杠。
    pub fn under_root(root: &str) -> Self {
        // 🔴 去掉尾部（可能重复的）分隔符，并把正斜杠统一成反斜杠：
        //    调用方传 "D:/KeyFlux" 与 "D:\KeyFlux\" 必须得到同一个结果，
        //    否则拼出来的路径风格取决于调用方，无法断言。
        let root = root.trim_end_matches(['\\', '/']).replace('/', "\\");
        Self {
            script_path: format!("{root}\\data\\{SCRIPT_FILE_NAME}"),
            interpreter: format!("{root}\\bin\\AutoHotkey64.exe"),
            working_dir: format!("{root}\\data"),
        }
    }
}

/// 取选中内容的**首行并去两端空白**。
///
/// # 与 AHK 的差异（刻意修正）
///
/// AHK 是「按 LF 拆分取第一段，再 `Trim`」。`Trim` 的默认 `OmitChars`
/// 是空格与制表符，**不含回车**。而 Windows 剪贴板的换行是 CRLF，于是首行
/// 实际带着一个尾部回车。
///
/// 这个回车会跟着进入注册表路径或 `magnet:` 链接，让它们**永远打不开**
/// （带回车的键路径不存在，带回车的协议 URL 不被识别）。
/// 所以这里连回车一起去掉。
///
/// 空内容返回空串（AHK 对空串做同样拆分，也得到一个空段）。
pub fn first_line_trimmed(content: &str) -> &str {
    content
        .split('\n')
        .next()
        .unwrap_or("")
        .trim_matches([' ', '\t', '\r'])
}

/// 把选中内容拆成逐行列表（多文件时每行一个路径）。
///
/// # 与 AHK 的差异（刻意修正）
///
/// AHK 的 `RunReplaced` 按 LF 拆分后**不 Trim**（`Handlers.ahk:82`），
/// 所以 CRLF 内容里每行都带尾部回车。
///
/// 后果是真实可复现的：资源管理器复制多个文件时，剪贴板文本是
/// 路径 + CRLF + 路径，逐行 `Run` 得到「程序 + 带尾部回车的路径」——
/// 路径末尾多一个控制字符，程序打不开。
///
/// 这里去掉行尾回车，但**不做完整 Trim**：行首行尾的空格可能是用户选中内容的
/// 一部分，静默吃掉会改变语义（与 [`first_line_trimmed`] 的 Trim 不同 ——
/// 那是因为 AHK 原本就 Trim）。
///
/// 空内容返回单元素空串 —— 与 AHK 的 `StrSplit` 一致，不是空列表。
pub fn split_selection_lines(content: &str) -> Vec<&str> {
    content
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect()
}

/// 把文本转义成 AHK v2 的**双引号字符串字面量**（含两端引号）。
///
/// # 转义规则（`Handlers.ahk:120-126`）
///
/// | 输入 | 输出 | 理由 |
/// |---|---|---|
/// | 反引号 | 两个反引号 | 反引号是 AHK 的转义符 |
/// | 双引号 | 反引号 + 双引号 | 不转义会让字面量提前结束 |
/// | LF | 反引号 + `n` | 🔴 见下 |
/// | CR | 反引号 + `r` | 🔴 见下 |
///
/// # 🔴 为什么必须处理换行（AHK 漏了）
///
/// AHK 的 `ToAHKString` **不转义换行**。选中多行文字时，生成的脚本里字符串
/// 字面量会跨行，而 AHK v2 的字符串字面量不允许跨行 ⇒ **语法错误** ⇒ 引擎弹出
/// 模态错误框（见 `RULES.md` 的「`#Warn` / 语法错误都弹模态框（假挂）」）。
///
/// 也就是说这个 handler 在多行选中时**完全不可用**，而且表现为引擎卡死。
/// 所以这里补上换行转义。
///
/// # 为什么一次遍历而不是两轮替换
///
/// AHK 的写法是「先翻倍反引号，再转义双引号」，**顺序不能反**：反了的话，
/// 第二遍插入的「反引号 + 双引号」里的反引号会被再翻倍一次。
/// 一次遍历逐字符判定，从结构上消除了顺序依赖。
pub fn to_ahk_string(text: &str) -> String {
    // 容量按最坏情况估：每个字符都可能翻倍，再加两个引号
    let mut out = String::with_capacity(text.len() * 2 + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '`' => out.push_str("``"),
            '"' => out.push_str("`\""),
            '\n' => out.push_str("`n"),
            '\r' => out.push_str("`r"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// 系统是否注册了 `magnet:` 协议的默认处理器。
///
/// 读 `HKCR\magnet\shell\open\command` 的**默认值**，非空即为已注册。
///
/// # 🔴 空串算「未注册」
///
/// 键存在但默认值是空串（安装残留、卸载未清）时，`Run` 依然会失败。
/// AHK 的判定是「值不为空串」（`Handlers.ahk:33`），所以这里也用
/// `!s.is_empty()` 而不是 `is_some()`。
pub fn check_magnet_handler<H: HandlerHost>(host: &mut H) -> bool {
    host.read_registry_string(MAGNET_COMMAND_KEY, None)
        .is_some_and(|cmd| !cmd.is_empty())
}

/// 用系统默认 BT 下载工具打开磁力链接（`Handlers.ahk:13-23`）。
///
/// # 为什么走 `magnet:` 协议关联
///
/// 不硬编码具体下载软件（qBittorrent / 迅雷 / Motrix …）—— 用户装什么就用什么，
/// 也不需要本模块知道它们的命令行。这是
/// `bin/behaviors/magnet_download/behavior.json` 写明的设计意图。
///
/// # 只取首行
///
/// 磁力链不可能跨行。选中多行时只用第一行（与 AHK 一致）。
pub fn download_magnet<H: HandlerHost>(
    host: &mut H,
    content: &str,
) -> Result<HandlerOutcome, HandlerError> {
    let line = first_line_trimmed(content);
    if line.is_empty() {
        return Ok(HandlerOutcome::SkippedEmpty);
    }
    if !check_magnet_handler(host) {
        return Ok(HandlerOutcome::UserNotice {
            key: NOTICE_MAGNET_NO_HANDLER,
            detail: None,
        });
    }
    host.run(line, None).map_err(HandlerError::Host)?;
    Ok(HandlerOutcome::Done)
}

/// 打开注册表编辑器并定位到选中键路径（`Handlers.ahk:50-67`）。
///
/// # 完整流程
///
/// ```text
/// 首行 Trim ──空──> SkippedEmpty
///    │
///    v
/// 写 LastKey ──失败──> UserNotice(registry_open_failed)
///    │
///    v
/// regedit 在跑？ ──是──> 强杀 + 等最多 2s
///    │
///    v
/// Run("regedit.exe")
/// ```
///
/// # 🔴 必须先杀再启
///
/// regedit 是**单实例**应用：已有实例在跑时，新进程会把请求转给旧窗口然后退出。
/// 旧窗口不会重读 `LastKey`，于是用户看到的是**上一次**的路径 ——
/// 表现成「点了没反应」。
///
/// 强杀是安全的：regedit 没有「未保存的修改」这个概念，改注册表是即时生效的。
///
/// # 与 AHK 的差异
///
/// AHK 写 `LastKey` 失败时同时 `EngineLogWarn` 记日志（`Handlers.ahk:58`）。
/// 本模块把错误串放进 [`HandlerOutcome::UserNotice`] 的 `detail`，
/// 由调用方决定记不记。
pub fn open_registry_key<H: HandlerHost>(
    host: &mut H,
    content: &str,
) -> Result<HandlerOutcome, HandlerError> {
    let path = first_line_trimmed(content);
    if path.is_empty() {
        return Ok(HandlerOutcome::SkippedEmpty);
    }

    if let Err(err) = host.write_registry_string(REGEDIT_LASTKEY_KEY, REGEDIT_LASTKEY_VALUE, path) {
        return Ok(HandlerOutcome::UserNotice {
            key: NOTICE_REGISTRY_OPEN_FAILED,
            detail: Some(format!("path={path} err={err}")),
        });
    }

    if host.process_exists(REGEDIT_PROCESS) {
        // 返回值刻意忽略：AHK 也不看 ProcessWaitClose 的结果，
        // 因为无论它是否及时退出，下一步都要启动 regedit。
        host.close_process_and_wait(REGEDIT_PROCESS, REGEDIT_KILL_TIMEOUT_MS);
    }

    host.run(REGEDIT_PROCESS, None)
        .map_err(HandlerError::Host)?;
    Ok(HandlerOutcome::Done)
}

/// 把占位符替换成选中内容后，生成要执行的命令行列表。
///
/// # 🔴 加引号的位置是**替换值**，不是整条命令
///
/// 这是本模块最容易写错的地方。AHK 是
/// `SelectionContext.Normalize(command, QuoteIfSpace(line))`
/// （`Handlers.ahk:79`）—— `QuoteIfSpace` 包的是 `line`（选中内容），
/// 然后才把它作为替换值塞进模板。
///
/// 对照 `planexpand::expand_plan`：那里是「先展开再对**结果**加引号」。
/// 对 `ActivateOrRun.target` 来说两者等价（target 只有一段），
/// 但对命令模板**不等价**：
///
/// ```text
/// 模板      code.exe %selected%
/// 选中内容  C:\Program Files\a.txt
///
/// 正确（本函数）  code.exe "C:\Program Files\a.txt"
/// 错误（整条包）  "code.exe C:\Program Files\a.txt"
/// ```
///
/// 所以这里**先** `quote_if_space(line)`，把它作为 `selected` 变量的值，
/// **再** `expand`。`quote_if_space` 本身复用 `execctx` 的实现。
///
/// # 多行 → 逐行各一条命令
///
/// AHK 在单行时走一次 `Run`，多行时逐条 `Run`（`Handlers.ahk:78-84`）。
/// 两条分支的**产物相同**，所以这里统一成「每行一条」，不再分叉 ——
/// 单行时就是长度 1 的列表。
///
/// # 空选中
///
/// 返回**一条**命令（占位符被替换成空串），不是空列表。这与 AHK 一致：
/// 上游 `Trigger` 已经在内容为空时提前返回（`Dispatch.ahk:34-37`），
/// 所以这条路径实际走不到。
///
/// # 错误
///
/// 模板引用了未定义变量时返回 `Err(ExpandError)`。见 `execctx` 模块文档：
/// 静默替换成空串会让用户以为动作成功。
pub fn build_run_commands(command: &str, content: &str) -> Result<Vec<String>, ExpandError> {
    let mut ctx = ExecContext::new();
    let mut out = Vec::new();
    for line in split_selection_lines(content) {
        // 🔴 加引号作用于**选中内容**，然后才作为变量值参与展开
        ctx.set_text("selected", execctx::quote_if_space(line));
        out.push(ctx.expand(command)?);
    }
    Ok(out)
}

/// 逐行执行替换后的命令（`Handlers.ahk:76-85`）。
///
/// # 遇错即停
///
/// AHK 的 `Run` 失败会抛异常，循环中断。这里同样在第一个失败处返回 `Err`，
/// **不继续执行剩余行** —— 否则用户会看到「一半成功一半失败」且无从判断停在哪。
pub fn run_replaced<H: HandlerHost>(
    host: &mut H,
    command: &str,
    content: &str,
    working_dir: Option<&str>,
) -> Result<HandlerOutcome, HandlerError> {
    let commands = build_run_commands(command, content).map_err(HandlerError::Template)?;
    for cmd in commands {
        host.run(&cmd, working_dir).map_err(HandlerError::Host)?;
    }
    Ok(HandlerOutcome::Done)
}

/// 生成临时 AHK 脚本的源码（`Handlers.ahk:107`）。
///
/// # 🔴 只替换 `%selected%`，不替换 `{selected}`
///
/// AHK 只做 `StrReplace(code, "%selected%", ToAHKString(content))` ——
/// **只有** `%selected%` 这一种形式。
///
/// 这与 [`build_run_commands`] 不同（那里两种都认，因为 `Normalize` 两种都替换）。
/// 这个不对称是 AHK 的现状，不是笔误：脚本片段里的花括号是 **AHK 自身语法**
/// （`Send("{Enter}")`、`{text}` 字面量前缀），无差别替换会破坏它们。
///
/// 替换值是**字符串字面量**（带引号、已转义），因为脚本里这个位置需要一个表达式：
///
/// ```text
/// 模板  MsgBox %selected%
/// 结果  MsgBox "选中的文字"
/// ```
pub fn build_script_source(code: &str, content: &str) -> String {
    code.replace("%selected%", &to_ahk_string(content))
}

/// 把 `%selected%` 替换成字符串字面量，写入临时脚本并用 AHK 执行
/// （`Handlers.ahk:105-112`）。
///
/// # 🔴 写文件必须带 BOM
///
/// AHK 是 `FileOpen(file, "w", "UTF-8")`。AHK v2 里 `UTF-8` 的语义是
/// 「**带 BOM** 的 UTF-8」，无 BOM 的写法是 `UTF-8-RAW`。
///
/// 这不是可选的细节：脚本内容含中文（选中内容原样嵌入）时，BOM 是解释器判定
/// 编码的**唯一可靠依据**。缺了它，某些环境会把脚本按 ANSI 解码，中文变乱码
/// 甚至语法错误。
///
/// 所以 BOM 由本模块加，[`HandlerHost::write_text_file`] 只负责写字节。
///
/// # 命令行形状
///
/// AHK 把解释器路径与脚本路径**无条件**加引号（不是条件加引号）——
/// AHK 就是这么写的，而且工作目录名完全可能含空格。
pub fn run_script_with_selected<H: HandlerHost>(
    host: &mut H,
    code: &str,
    content: &str,
    layout: &ScriptLayout,
) -> Result<HandlerOutcome, HandlerError> {
    let source = build_script_source(code, content);
    // 🔴 U+FEFF 前缀 = AHK 的 UTF-8（带 BOM）写入语义
    let with_bom = format!("\u{feff}{source}");
    host.write_text_file(&layout.script_path, &with_bom)
        .map_err(HandlerError::Host)?;

    let target = format!("\"{}\" \"{}\"", layout.interpreter, layout.script_path);
    host.run(&target, Some(&layout.working_dir))
        .map_err(HandlerError::Host)?;
    Ok(HandlerOutcome::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    // ────────────────────────────────────────────────────────────
    // 记录型宿主：只记录调用，不产生副作用
    // ────────────────────────────────────────────────────────────

    /// 一次宿主调用。
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Call {
        ReadRegistry(String, Option<String>),
        WriteRegistry(String, String, String),
        ProcessExists(String),
        CloseProcess(String, u64),
        Run(String, Option<String>),
        WriteFile(String, String),
    }

    #[derive(Default)]
    struct MockHost {
        calls: Vec<Call>,
        /// 注册表：(键路径, 值名) → 值。值名为 `None` 表示默认值。
        registry: BTreeMap<(String, Option<String>), String>,
        /// 当前在跑的进程名。
        running: Vec<String>,
        fail_write_registry: bool,
        fail_run: bool,
        fail_write_file: bool,
    }

    impl MockHost {
        fn new() -> Self {
            Self::default()
        }

        /// 预置一个注册表值。
        fn with_registry(mut self, key: &str, value_name: Option<&str>, value: &str) -> Self {
            self.registry.insert(
                (key.to_string(), value_name.map(str::to_string)),
                value.to_string(),
            );
            self
        }

        /// 预置一个正在运行的进程。
        fn with_running(mut self, name: &str) -> Self {
            self.running.push(name.to_string());
            self
        }

        /// 只保留 `Run` 调用，便于断言「启动了哪些命令、什么顺序」。
        fn runs(&self) -> Vec<&str> {
            self.calls
                .iter()
                .filter_map(|c| match c {
                    Call::Run(t, _) => Some(t.as_str()),
                    _ => None,
                })
                .collect()
        }

        /// 写过的文件内容。
        fn written_files(&self) -> Vec<(&str, &str)> {
            self.calls
                .iter()
                .filter_map(|c| match c {
                    Call::WriteFile(p, s) => Some((p.as_str(), s.as_str())),
                    _ => None,
                })
                .collect()
        }
    }

    impl HandlerHost for MockHost {
        fn read_registry_string(
            &mut self,
            key_path: &str,
            value_name: Option<&str>,
        ) -> Option<String> {
            self.calls.push(Call::ReadRegistry(
                key_path.to_string(),
                value_name.map(str::to_string),
            ));
            self.registry
                .get(&(key_path.to_string(), value_name.map(str::to_string)))
                .cloned()
        }

        fn write_registry_string(
            &mut self,
            key_path: &str,
            value_name: &str,
            value: &str,
        ) -> Result<(), String> {
            self.calls.push(Call::WriteRegistry(
                key_path.to_string(),
                value_name.to_string(),
                value.to_string(),
            ));
            if self.fail_write_registry {
                return Err("access denied".into());
            }
            self.registry.insert(
                (key_path.to_string(), Some(value_name.to_string())),
                value.to_string(),
            );
            Ok(())
        }

        fn process_exists(&mut self, name: &str) -> bool {
            self.calls.push(Call::ProcessExists(name.to_string()));
            self.running.iter().any(|p| p.eq_ignore_ascii_case(name))
        }

        fn close_process_and_wait(&mut self, name: &str, timeout_ms: u64) -> bool {
            self.calls
                .push(Call::CloseProcess(name.to_string(), timeout_ms));
            self.running.retain(|p| !p.eq_ignore_ascii_case(name));
            true
        }

        fn run(&mut self, target: &str, working_dir: Option<&str>) -> Result<(), String> {
            self.calls.push(Call::Run(
                target.to_string(),
                working_dir.map(str::to_string),
            ));
            if self.fail_run {
                return Err("spawn failed".into());
            }
            Ok(())
        }

        fn write_text_file(&mut self, path: &str, content: &str) -> Result<(), String> {
            self.calls
                .push(Call::WriteFile(path.to_string(), content.to_string()));
            if self.fail_write_file {
                return Err("disk full".into());
            }
            Ok(())
        }
    }

    fn layout() -> ScriptLayout {
        ScriptLayout::under_root(r"D:\KeyFlux")
    }

    // ────────────────────────────────────────────────────────────
    // 首行提取
    // ────────────────────────────────────────────────────────────

    #[test]
    fn first_line_takes_only_the_first_line() {
        // 磁力链/注册表路径不可能跨行，只用第一行（Handlers.ahk:14 / :51）
        assert_eq!(
            first_line_trimmed("magnet:?xt=urn:btih:abc\nmagnet:?xt=urn:btih:def"),
            "magnet:?xt=urn:btih:abc"
        );
    }

    #[test]
    fn first_line_is_trimmed_of_spaces_and_tabs() {
        assert_eq!(
            first_line_trimmed("  \tHKCU\\Software  \t"),
            "HKCU\\Software"
        );
    }

    #[test]
    fn first_line_strips_cr_from_crlf() {
        // 🔴 AHK 的 Trim 默认 OmitChars 不含 \r，首行会带尾巴。
        //    带 \r 的注册表路径/URL 永远打不开，所以这里必须去掉。
        assert_eq!(
            first_line_trimmed("HKCU\\Software\r\nHKCU\\Other"),
            "HKCU\\Software"
        );
        assert_eq!(first_line_trimmed("magnet:?x\r\n"), "magnet:?x");
    }

    #[test]
    fn first_line_of_empty_content_is_empty() {
        // 空内容 → 空串（Handlers.ahk:15 的「首行为空就返回」）
        assert_eq!(first_line_trimmed(""), "");
        assert_eq!(first_line_trimmed("\r\n"), "");
        assert_eq!(first_line_trimmed("   "), "");
    }

    // ────────────────────────────────────────────────────────────
    // 逐行拆分
    // ────────────────────────────────────────────────────────────

    #[test]
    fn split_lines_strips_cr_from_each_line() {
        // 🔴 AHK 的 RunReplaced 逐行不 Trim，CRLF 下每行都带 \r，
        //    导致「code.exe "C:\a.txt" + \r」打不开文件。
        assert_eq!(
            split_selection_lines("\"C:\\a.txt\"\r\n\"C:\\b.txt\""),
            vec!["\"C:\\a.txt\"", "\"C:\\b.txt\""]
        );
    }

    #[test]
    fn split_lines_of_empty_content_is_one_empty_line() {
        // 与 AHK 的 StrSplit 一致：一个空元素，不是空列表
        assert_eq!(split_selection_lines(""), vec![""]);
    }

    #[test]
    fn split_lines_keeps_leading_and_trailing_spaces() {
        // 刻意不做 Trim：空格可能是用户选中内容的一部分
        assert_eq!(split_selection_lines(" a \n b "), vec![" a ", " b "]);
    }

    // ────────────────────────────────────────────────────────────
    // AHK 字面量转义
    // ────────────────────────────────────────────────────────────

    #[test]
    fn ahk_string_wraps_in_double_quotes() {
        assert_eq!(to_ahk_string("abc"), "\"abc\"");
        assert_eq!(to_ahk_string(""), "\"\"");
    }

    #[test]
    fn ahk_string_doubles_backticks() {
        // 反引号是 AHK 的转义符，必须翻倍（Handlers.ahk:122）
        assert_eq!(to_ahk_string("`"), "\"``\"");
        assert_eq!(to_ahk_string("a`b"), "\"a``b\"");
    }

    #[test]
    fn ahk_string_escapes_double_quote() {
        // 引号必须转义，否则字面量提前结束（Handlers.ahk:124）
        // 期望值是 4 字符：引号 + 反引号 + 引号 + 引号
        assert_eq!(to_ahk_string("\""), "\"`\"\"");
        assert_eq!(to_ahk_string("say \"hi\""), "\"say `\"hi`\"\"");
    }

    #[test]
    fn ahk_string_escape_order_is_correct() {
        // 🔴 反引号与引号同时出现：顺序反了的话，第二遍插入的反引号会被再翻倍。
        //    输入 2 字符（反引号 + 引号）→ 输出 6 字符：引号 + 两个反引号 + 反引号 + 引号 + 引号
        let out = to_ahk_string("`\"");
        let chars: Vec<char> = out.chars().collect();
        assert_eq!(
            chars,
            vec!['"', '`', '`', '`', '"', '"'],
            "反引号翻倍后紧跟转义引号，实际得到 {out:?}"
        );
    }

    #[test]
    fn ahk_string_escapes_newlines() {
        // 🔴 AHK 的 ToAHKString 漏了换行，多行选中会生成跨行字符串 ⇒ 语法错误 ⇒
        //    引擎弹模态错误框。这里必须转义成反引号 n / 反引号 r。
        assert_eq!(to_ahk_string("a\nb"), "\"a`nb\"");
        assert_eq!(to_ahk_string("a\r\nb"), "\"a`r`nb\"");
    }

    #[test]
    fn ahk_string_leaves_other_chars_alone() {
        // 中文、制表符、反斜杠都不是 AHK 转义符
        assert_eq!(to_ahk_string("中文\tC:\\a"), "\"中文\tC:\\a\"");
    }

    // ────────────────────────────────────────────────────────────
    // 命令替换
    // ────────────────────────────────────────────────────────────

    #[test]
    fn run_commands_quote_only_the_selected_part() {
        // 🔴 本模块最易错的地方：引号包住的是**替换值**，不是整条命令。
        //    整条包成 "code.exe C:\Program Files\a.txt" 会被当成一个程序名。
        let cmds = build_run_commands("code.exe %selected%", "C:\\Program Files\\a.txt").unwrap();
        assert_eq!(cmds, vec!["code.exe \"C:\\Program Files\\a.txt\""]);
    }

    #[test]
    fn run_commands_do_not_quote_paths_without_spaces() {
        // 无空格不加引号，否则某些程序会收到带引号的路径而失败
        let cmds = build_run_commands("code.exe %selected%", "C:\\a.txt").unwrap();
        assert_eq!(cmds, vec!["code.exe C:\\a.txt"]);
    }

    #[test]
    fn run_commands_support_both_placeholder_forms() {
        // {selected} 是规范形，%selected% 是兼容形，两种都要认（execctx 已实现）
        assert_eq!(
            build_run_commands("code.exe {selected}", "a b").unwrap(),
            vec!["code.exe \"a b\""]
        );
        assert_eq!(
            build_run_commands("code.exe %selected%", "a b").unwrap(),
            vec!["code.exe \"a b\""]
        );
    }

    #[test]
    fn run_commands_run_once_per_line() {
        // 多文件 → 逐行各一条命令（Handlers.ahk:82-84）
        let cmds = build_run_commands("code.exe %selected%", "a.txt\r\nb.txt").unwrap();
        assert_eq!(cmds, vec!["code.exe a.txt", "code.exe b.txt"]);
    }

    #[test]
    fn run_commands_of_empty_selection_still_produce_one_command() {
        // 与 AHK 一致：占位符替换成空串，仍产生一条命令。
        // 实际到不了这里 —— 上游 Trigger 在内容为空时已提前返回（Dispatch.ahk:34-37）。
        assert_eq!(
            build_run_commands("code.exe %selected%", "").unwrap(),
            vec!["code.exe "]
        );
    }

    #[test]
    fn run_commands_fail_on_unknown_variable() {
        // 静默替换成空串会让用户以为动作成功（execctx 模块文档）
        assert_eq!(
            build_run_commands("code.exe {nope}", "a"),
            Err(ExpandError::UnknownVariable("nope".into()))
        );
    }

    // ────────────────────────────────────────────────────────────
    // 磁力链
    // ────────────────────────────────────────────────────────────

    #[test]
    fn magnet_handler_detected_when_command_registered() {
        let mut host =
            MockHost::new().with_registry(MAGNET_COMMAND_KEY, None, "\"C:\\qbt.exe\" \"%1\"");
        assert!(check_magnet_handler(&mut host));
    }

    #[test]
    fn magnet_handler_absent_when_key_missing() {
        // 未注册 magnet: 是**正常状态**，不是故障（Handlers.ahk:37-39）
        let mut host = MockHost::new();
        assert!(!check_magnet_handler(&mut host));
    }

    #[test]
    fn magnet_handler_absent_when_command_is_empty() {
        // 🔴 键存在但默认值为空串 ⇒ Run 依然会失败，必须算「未注册」
        let mut host = MockHost::new().with_registry(MAGNET_COMMAND_KEY, None, "");
        assert!(!check_magnet_handler(&mut host));
    }

    #[test]
    fn download_magnet_runs_first_line() {
        let mut host =
            MockHost::new().with_registry(MAGNET_COMMAND_KEY, None, "\"qbt.exe\" \"%1\"");
        let outcome = download_magnet(&mut host, "  magnet:?xt=urn:btih:abc  \nignored").unwrap();
        assert_eq!(outcome, HandlerOutcome::Done);
        assert_eq!(host.runs(), vec!["magnet:?xt=urn:btih:abc"]);
    }

    #[test]
    fn download_magnet_without_handler_asks_for_a_notice() {
        // 无处理器时**不启动任何程序**，只提示（Handlers.ahk:18-21）
        let mut host = MockHost::new();
        let outcome = download_magnet(&mut host, "magnet:?x").unwrap();
        assert_eq!(
            outcome,
            HandlerOutcome::UserNotice {
                key: NOTICE_MAGNET_NO_HANDLER,
                detail: None
            }
        );
        assert!(host.runs().is_empty(), "不该启动任何程序");
    }

    #[test]
    fn download_magnet_of_empty_content_does_nothing() {
        let mut host =
            MockHost::new().with_registry(MAGNET_COMMAND_KEY, None, "\"qbt.exe\" \"%1\"");
        assert_eq!(
            download_magnet(&mut host, "   ").unwrap(),
            HandlerOutcome::SkippedEmpty
        );
        assert!(host.calls.is_empty(), "空内容不该碰注册表也不该启动程序");
    }

    #[test]
    fn download_magnet_reports_host_failure() {
        let mut host =
            MockHost::new().with_registry(MAGNET_COMMAND_KEY, None, "\"qbt.exe\" \"%1\"");
        host.fail_run = true;
        assert!(matches!(
            download_magnet(&mut host, "magnet:?x"),
            Err(HandlerError::Host(_))
        ));
    }

    // ────────────────────────────────────────────────────────────
    // 注册表定位
    // ────────────────────────────────────────────────────────────

    #[test]
    fn open_registry_key_writes_lastkey_then_starts_regedit() {
        let mut host = MockHost::new();
        let outcome = open_registry_key(&mut host, "  HKCU\\Software\\Foo  ").unwrap();
        assert_eq!(outcome, HandlerOutcome::Done);
        assert_eq!(
            host.calls[0],
            Call::WriteRegistry(
                REGEDIT_LASTKEY_KEY.to_string(),
                REGEDIT_LASTKEY_VALUE.to_string(),
                "HKCU\\Software\\Foo".to_string()
            )
        );
        assert_eq!(host.runs(), vec!["regedit.exe"]);
    }

    #[test]
    fn open_registry_key_kills_existing_regedit_first() {
        // 🔴 regedit 单实例：不先杀旧实例，新进程会把请求转给旧窗口，
        //    旧窗口不重读 LastKey ⇒ 用户看到上一次的路径（表现为「点了没反应」）
        let mut host = MockHost::new().with_running(REGEDIT_PROCESS);
        open_registry_key(&mut host, "HKCU\\X").unwrap();

        let closed = host
            .calls
            .iter()
            .position(|c| matches!(c, Call::CloseProcess(..)));
        let ran = host.calls.iter().position(|c| matches!(c, Call::Run(..)));
        assert!(closed.is_some(), "在跑的 regedit 必须被结束");
        assert!(closed < ran, "必须先结束再启动");
        assert!(
            host.calls.contains(&Call::CloseProcess(
                REGEDIT_PROCESS.to_string(),
                REGEDIT_KILL_TIMEOUT_MS
            )),
            "等待上限应为 2 秒"
        );
    }

    #[test]
    fn open_registry_key_does_not_kill_when_regedit_absent() {
        let mut host = MockHost::new();
        open_registry_key(&mut host, "HKCU\\X").unwrap();
        assert!(
            !host
                .calls
                .iter()
                .any(|c| matches!(c, Call::CloseProcess(..))),
            "没在跑就不该有结束动作"
        );
    }

    #[test]
    fn open_registry_key_write_failure_tips_instead_of_running() {
        // 写 LastKey 失败 ⇒ 提示 + **不启动** regedit（启动了也定位不到）
        let mut host = MockHost::new();
        host.fail_write_registry = true;
        let outcome = open_registry_key(&mut host, "HKCU\\X").unwrap();
        match outcome {
            HandlerOutcome::UserNotice { key, detail } => {
                assert_eq!(key, NOTICE_REGISTRY_OPEN_FAILED);
                assert!(
                    detail.unwrap().contains("access denied"),
                    "诊断信息要带原始错误"
                );
            }
            other => panic!("应为 UserNotice，实际 {other:?}"),
        }
        assert!(host.runs().is_empty(), "写失败后不该启动 regedit");
    }

    #[test]
    fn open_registry_key_of_empty_content_does_nothing() {
        let mut host = MockHost::new();
        assert_eq!(
            open_registry_key(&mut host, "\r\n").unwrap(),
            HandlerOutcome::SkippedEmpty
        );
        assert!(host.calls.is_empty(), "空内容不该写注册表");
    }

    // ────────────────────────────────────────────────────────────
    // 命令替换执行
    // ────────────────────────────────────────────────────────────

    #[test]
    fn run_replaced_runs_every_line_with_working_dir() {
        let mut host = MockHost::new();
        run_replaced(
            &mut host,
            "code.exe %selected%",
            "a.txt\r\nb.txt",
            Some("D:\\proj"),
        )
        .unwrap();
        assert_eq!(host.runs(), vec!["code.exe a.txt", "code.exe b.txt"]);
        // 工作目录要一路传下去
        assert_eq!(
            host.calls
                .iter()
                .filter_map(|c| match c {
                    Call::Run(_, wd) => Some(wd.as_deref()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            vec![Some("D:\\proj"), Some("D:\\proj")]
        );
    }

    #[test]
    fn run_replaced_stops_at_first_failure() {
        // 与 AHK 的「Run 抛异常中断循环」一致：不继续跑剩余行
        let mut host = MockHost::new();
        host.fail_run = true;
        assert!(matches!(
            run_replaced(&mut host, "code.exe %selected%", "a\r\nb\r\nc", None),
            Err(HandlerError::Host(_))
        ));
        assert_eq!(host.runs().len(), 1, "第一行失败后不该继续");
    }

    #[test]
    fn run_replaced_propagates_template_error_without_running_anything() {
        let mut host = MockHost::new();
        assert!(matches!(
            run_replaced(&mut host, "code.exe {nope}", "a", None),
            Err(HandlerError::Template(ExpandError::UnknownVariable(_)))
        ));
        assert!(host.runs().is_empty(), "模板错时一行都不该执行");
    }

    // ────────────────────────────────────────────────────────────
    // 脚本落地
    // ────────────────────────────────────────────────────────────

    #[test]
    fn script_source_replaces_percent_form_with_literal() {
        // %selected% → 带引号、已转义的字符串字面量
        assert_eq!(
            build_script_source("MsgBox %selected%", "hello"),
            "MsgBox \"hello\""
        );
    }

    #[test]
    fn script_source_leaves_brace_form_untouched() {
        // 🔴 与 run_replaced 不同：脚本片段里的花括号是 AHK 自身语法，
        //    无差别替换会破坏 Send("{Enter}") 这类代码。AHK 也只替换 %selected%。
        assert_eq!(
            build_script_source("Send(\"{Enter}\")", "x"),
            "Send(\"{Enter}\")"
        );
        assert_eq!(
            build_script_source("Send(\"{text}{selected}\")", "x"),
            "Send(\"{text}{selected}\")"
        );
    }

    #[test]
    fn script_source_escapes_embedded_quotes() {
        // 选中内容含引号/换行时，脚本仍是合法 AHK
        let src = build_script_source("MsgBox %selected%", "say \"hi\"\nline2");
        assert_eq!(src, "MsgBox \"say `\"hi`\"`nline2\"");
    }

    #[test]
    fn script_is_written_with_utf8_bom_and_then_run() {
        // 🔴 AHK 的 FileOpen(..., "UTF-8") 带 BOM；缺了它中文内容可能被按 ANSI 解码
        let mut host = MockHost::new();
        run_script_with_selected(&mut host, "MsgBox %selected%", "中文", &layout()).unwrap();

        let files = host.written_files();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].0, r"D:\KeyFlux\data\selected_action_cache.ahk");
        assert_eq!(
            files[0].1, "\u{feff}MsgBox \"中文\"",
            "必须以 U+FEFF 开头，其后是替换后的脚本"
        );
    }

    #[test]
    fn script_interpreter_command_line_quotes_both_paths() {
        // AHK 无条件加引号（不是条件加引号）：工作目录名可能含空格
        let mut host = MockHost::new();
        run_script_with_selected(&mut host, "MsgBox 1", "", &layout()).unwrap();
        assert_eq!(
            host.runs(),
            vec![
                r#""D:\KeyFlux\bin\AutoHotkey64.exe" "D:\KeyFlux\data\selected_action_cache.ahk""#
            ]
        );
        // 工作目录是 data，不是脚本所在目录的巧合 —— 脚本里的相对路径按它解析
        assert_eq!(
            host.calls.iter().find_map(|c| match c {
                Call::Run(_, wd) => Some(wd.clone()),
                _ => None,
            }),
            Some(Some(r"D:\KeyFlux\data".to_string()))
        );
    }

    #[test]
    fn script_write_failure_does_not_run_interpreter() {
        let mut host = MockHost::new();
        host.fail_write_file = true;
        assert!(matches!(
            run_script_with_selected(&mut host, "MsgBox 1", "", &layout()),
            Err(HandlerError::Host(_))
        ));
        assert!(host.runs().is_empty(), "脚本没写成就不该启动解释器");
    }

    #[test]
    fn script_layout_tolerates_trailing_separator() {
        // 调用方可能传带尾分隔符或不带的根，都该得到同一个结果
        assert_eq!(
            ScriptLayout::under_root(r"D:\KeyFlux\"),
            ScriptLayout::under_root(r"D:\KeyFlux")
        );
        assert_eq!(
            ScriptLayout::under_root("D:/KeyFlux"),
            ScriptLayout::under_root(r"D:\KeyFlux")
        );
    }
}
