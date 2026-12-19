//! 命令框会话期间的输入法守卫：**非搜索模式锁英文，搜索模式放开中文**。
//!
//! 对应 AHK：`bin/lib/core/CommandImeGuard.ahk`（99 行）。
//!
//! # 这个模块解决什么问题
//!
//! 命令框弹出后，用户有两类互斥的输入意图：
//!
//! | 场景 | 期望 |
//! |---|---|
//! | 打缩写命令（`se` → 打开设置面板） | **锁英文** —— 不因聚焦命令框被系统切成中文，Shift 也切不出中文 |
//! | 按前置键（空格）进入搜索 | **放开中文** —— 允许切中文输入法，能打中文检索词 |
//!
//! 两者冲突，所以需要**第二个 provider 去覆盖第一个**（见下方「与 ImeInputHost 的关系」）。
//!
//! # 🔴 「锁英文」的真实机制 —— 与设计文档不一致，以源码为准
//!
//! `docs/design-ime-guard.md` 的 §4/§5 描述的是 v2「布局切换」方案：
//! `LoadKeyboardLayout("00000409")` + `PostMessage(hwnd, 0x0050, 0, HKL)`。
//!
//! **但现行实现里没有一行布局切换代码。** 实机全文 grep `CommandImeGuard.ahk`：
//! `LoadKeyboardLayout` / `PostMessage` / `0x0050` **零命中**。
//! 落地的是 **v4「恢复历史形态」**（`CommandImeGuard.ahk:8-11`、`:53-59`）：
//!
//! ```text
//! suppress_keycap := false
//!   ⇒ MakeCapsHook 建 InputHook("", …)（无 V）
//!   ⇒ 吞掉文本键，物理键到不了命令框窗口
//!   ⇒ 命令框线程的 IME 上下文永远收不到键，组合无从发生
//!   ⇒ 无论系统输入法是中是英，框内只出现引擎投递的英文字符
//! ```
//!
//! 也就是说：**锁英文不需要「切布局」，只需要让 IME 彻底不参与**。这条链是
//! `CONTRACTS.md:886-891`（§3.12 根因）的直接推论。
//!
//! ⚠ 设计文档未同步（仍写布局切换）。移植按**实际实现**，不按文档。
//!
//! # 证伪记录（为什么不能用 IMM / TSF / 拦 Shift）
//!
//! 这张表摘自 `docs/design-ime-guard.md:10-27, 112-117` 与
//! `CommandImeGuard.ahk:11`。**保留它比保留代码更重要** —— 否则下一个人会把
//! 同样的路再走一遍。
//!
//! | # | 曾经的想法 | 为什么不行 |
//! |---|---|---|
//! | 1 | 跨进程 `ImmGetContext` 读写命令框的 HIMC | **证伪**：HIMC 是**进程本地句柄**，跨进程/跨线程恒返回 0（探针 `lastErr=203`，前台窗口 `hIMC=0`，`notepad` 同样 0）。命令框是独立进程，引擎主进程**无法**直接读写其 HIMC |
//! | 2 | `ImmSetConversionStatus` 直接改中英模式 | 同上：HIMC 取不到就没有可操作的对象 |
//! | 3 | 引擎进程读组合串做浮层回显（v2） | **证伪**：`ImmGetCompositionStringW` 只能取本线程上下文，浮层恒空。且用户**否决**该方案（要求字母直接显示在命令框内） |
//! | 4 | TSF 全局 compartment 读/写中英模式 | **证伪**：`CLSID_TF_ThreadMgr` → `REGDB_E_CLASSNOTREG`；改 `TF_CreateThreadMgr` 免 COM 路径可过，但 `ITfThreadMgr::Activate` 在 AHK 主线程 DllCall **直接挂死**（须跳过），`GetGlobalCompartment`(vtable idx14) 调用即抛异常（kf_p2b/p2c/p2d 探针） |
//! | 5 | 查 IME 开关状态做条件锁（v3 思路） | **证伪**：查询恒 `-1` ⇒ 分支从未生效（与 `ImeInputHost.ahk:18-21` 同源，是「中文打不出」的死因链） |
//! | 6 | 拦截 Shift 防切换（v1） | **已废弃**：只防会话中途切换，不解决「聚焦命令框即被系统切成中文」的根因 |
//!
//! ⇒ **结论：不查任何 IME 状态、不做任何布局切换，只覆盖显示层标志。**
//!
//! # ⚠ 架构边界：上屏中文不经 InputHook 回调（必须知道）
//!
//! `CommandImeGuard.ahk:17-22` 原文，逐条保留：
//!
//! - 命令框透传时，中文上屏以 `WM_CHAR` **直达命令框窗口**，**不经 `InputHook` 回调**；
//! - 因此插件的 `OnChar` 只能拿到**按键**（英文/拼音），**拿不到上屏中文**；
//! - 所以：
//!   - 命令框「**能显示/能输入**中文」—— 切透传可达成 ✓
//!   - Everything 的「**中文检索匹配词**」—— 仍靠「选中文字」（`SelectionContext`）✓ 这是可靠通道
//!
//! ⇒ 「搜索模式允许中文输入」的准确含义是**命令框恢复了中文输入法能力**，
//! 而不是「引擎能读到中文检索词」。搜索匹配中文文件名请先选中。
//!
//! # 与 ImeInputHost 的关系（🔴 注册顺序是硬约束）
//!
//! `ImeInputHost` **恒置透传**（`SuppressKeycap := true`，hook 恒 `V`）。
//! 本模块在**非搜索会话**把 `SuppressKeycap` **覆盖为 `false`**（历史锁英），
//! 搜索时再置 `true` + `KeyOpt V`（放开中文）。
//!
//! 两者都实现 `CommandInputHooks` provider 契约，**本模块必须注册在 `ImeInputHost`
//! 之后**（后注册后生效）—— 旧 `templates/keyflux.tmpl:51-57` 曾固定此顺序（模板已删）；
//! 现行注册顺序见 `kf-engine/src/main.rs`。
//! 顺序反了 ⇒ 本模块被覆盖 ⇒ 锁英文静默失效。
//!
//! **模块化 / 插件无关**：本模块只依赖 `CommandInputHooks` + `CommandDisplay`（core）。
//! `everything_search` 触发搜索时调 `UnlockForSearch`；插件缺失时无此调用，
//! 本模块零影响（`InSession` 由 `OnSessionEnd` 复位）。
//!
//! 快路径红线不适用：本模块只在命令框输入期被调用。
//!
//! # 与 AHK 的对应
//!
//! | AHK | 本模块 |
//! |---|---|
//! | `static InSession` | [CommandImeGuard::is_in_session] |
//! | `static SearchMode` | [CommandImeGuard::is_search_mode] |
//! | `static TEXT_KEYS` | [TEXT_KEYS] |
//! | `CommandDisplay.SuppressKeycap := false`（`OnSessionBegin`） | [CommandImeGuard::on_session_begin] 的返回值（**由调用方写回**） |
//! | `OnSessionEnd`（不触碰该标志） | [CommandImeGuard::on_session_end]（**故意无返回值**） |
//! | `OnChar/OnKey => false` | [CommandImeGuard::on_char] / [CommandImeGuard::on_key] |
//! | `UnlockForSearch(ih)` | [CommandImeGuard::unlock_for_search] |
//! | `ih.KeyOpt(TEXT_KEYS, "V")` | [TextKeyVisibilityHook]（**由调用方注入**） |
//!
//! 🔴 **`SuppressKeycap` 不作为本结构体字段**（与 `imehost.rs` 同一决策）：
//! 它属于显示层（`CommandDisplay`）。这里只**产出**要写回的值，不持有它 ——
//! 单一职责：本模块退役时，显示层的状态不该跟着消失。

use crate::imehost::SessionEffect;

/// `ih.KeyOpt(TEXT_KEYS, "V")` 的可注入形态。
///
/// # 为什么是闭包而不是 trait
///
/// AHK 侧这一步是「对一个**可能不存在**的对象调用一个**可能抛异常**的方法」：
///
/// ```ahk
/// if (ih && ih.HasProp("KeyOpt")) {            ; ih 可能为 0，也可能不支持 KeyOpt
///   ih.KeyOpt(CommandImeGuard.TEXT_KEYS, "V")  ; 可能抛异常
///   CommandDisplay.SuppressKeycap := true      ; ← 只有上一行成功才执行
/// }
/// ```
///
/// 三段语义正好对应 Rust 的 `Option<&mut dyn FnMut() -> Result<(), String>>`：
///
/// | AHK | Rust |
/// |---|---|
/// | `ih = 0` 或 `!ih.HasProp("KeyOpt")` | 传 `None` |
/// | `ih.KeyOpt(...)` 正常返回 | 闭包返回 `Ok(())` |
/// | `ih.KeyOpt(...)` 抛异常 | 闭包返回 `Err(消息)`（消息进日志） |
///
/// 用闭包而非 trait：只有一个方法、无状态、调用方每会话现取 `ih` —— trait 只会多
/// 一层样板。用 `dyn` 而非泛型参数：泛型会让「没有钩子」这一分支写不出干净的 `None`。
///
/// 🔴 **返回 `Err` 时调用方必须放弃写回 `suppress_keycap`** ——
/// 见 [SearchUnlock::should_suppress_keycap]。
pub type TextKeyVisibilityHook<'a> = &'a mut (dyn FnMut() -> Result<(), String> + 'a);

/// 需要放开中文的文本键（`CommandImeGuard.ahk:47-48` 的 `TEXT_KEYS`）。
///
/// 内容 = 26 个小写字母 + 10 个数字 + `{Space}` + `{Backspace}`，共 **38** 个
/// 空格分隔的 token，供 `KeyOpt` 一次传入。
///
/// 为什么是这些键：拼音组合与候选确认只需要「字母 / 数字 / 空格」，加 `{Backspace}`
/// 供 IME 组合期删组合串。
///
/// # 🔴 `{Backspace}` 在这里的真实用途 —— 2026-09-21 订正（`CommandImeGuard.ahk:41-46`）
///
/// 命令框 exe 全二进制**只有一处** `WM_CHAR`(0x0102) 比较点，退格分支
/// （`wParam 0x08`）嵌套其中；`WM_KEYDOWN` 比较点为 **0** ⇒
/// **物理退格不会删除命令框文字**。
///
/// 故「删显示」只能靠引擎**投递** `WM_CHAR(0x08)`，投递必须**恒开**
/// （见 `CommandDisplay.EchoBackspace` 的注释）。
///
/// **本行的 `{Backspace}` 只决定物理键是否透传给窗口（供 IME 组合期用），与显示删除
/// 无关** —— 别再据此推断「投递可省」。这条订正是真机缺陷的记录，丢掉它会让人第二次
/// 踩同一个坑。
pub const TEXT_KEYS: &str = concat!(
    "a b c d e f g h i j k l m n o p q r s t u v w x y z",
    " 0 1 2 3 4 5 6 7 8 9 {Space} {Backspace}",
);

/// [CommandImeGuard::unlock_for_search] 的结果 —— 调用方据此决定写回什么。
///
/// 四种分支与 `CommandImeGuard.ahk:85-98` 逐行对应：
///
/// | AHK | 本枚举 | `search_mode` | 显示层 |
/// |---|---|---|---|
/// | `if (!InSession) return`（:86-87） | [NotInSession](SearchUnlock::NotInSession) | **不动** | **不动** |
/// | `if (ih && ih.HasProp("KeyOpt"))` 为假（:90） | [NoHook](SearchUnlock::NoHook) | `true` | **不动** |
/// | `KeyOpt` 成功（:91-93） | [Unlocked](SearchUnlock::Unlocked) | `true` | 写回 `true` |
/// | `catch as e`（:95-97） | [HookFailed](SearchUnlock::HookFailed) | `true` | 🔴 **不得写回** |
///
/// ⚠ 注意 `search_mode := true` 在 AHK 里位于 `try` **之外**（:88）：只要在会话中，
/// 无论钩子是否可用、是否失败，`search_mode` 都已置 `true`。这是有意的 ——
/// 「进入搜索模式」是**逻辑事实**（插件已触发），与 IME 物理操作是否成功无关。
///
/// # 为什么标 `#[must_use]`
///
/// 忽略这个返回值，就等价于「忘记把 `suppress_keycap` 写回显示层」——
/// 而这正是本模块唯一会造成**用户可见故障**的缺陷形态（见
/// [SearchUnlock::should_suppress_keycap]）。让编译器提醒调用方必须处理，
/// 比写在文档里可靠。确实要忽略时写 `let _ = …`，语义即「明知而不做」。
#[must_use]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchUnlock {
    /// 不在命令框会话中：AHK 直接 `return`，**什么都没动**。
    ///
    /// 调用方**不得**写回任何显示层状态，也不该记日志 —— 这是正常路径
    /// （插件在会话外被调用，理论上不该发生，但必须零影响）。
    NotInSession,

    /// 在会话中，但调用方没有可操作的输入钩子（AHK `ih = 0` 或无 `KeyOpt`）。
    ///
    /// `search_mode` 已置 `true`，但**显示层与钩子都不动**。
    ///
    /// 这是**正常**分支：钩子对象在会话外被回收，或插件拿到了失效的 `ih`。
    /// 不记日志（AHK 里走的是 `if` 为假，不进 `catch`）。
    NoHook,

    /// 在会话中且钩子**已成功**设为可见（`KeyOpt(TEXT_KEYS, "V")` 返回成功）。
    ///
    /// 调用方**必须**写回 `CommandDisplay.SuppressKeycap := true`：
    /// 物理键从此透传给命令框窗口，显示由 IME / 原生路径接管，再投递就是二次显示。
    Unlocked,

    /// 在会话中，钩子存在但设为可见时**失败**（AHK 的 `catch as e` 分支）。
    ///
    /// 携带异常消息，供调用方记日志（AHK：
    /// `EngineLogWarn("CommandImeGuard.UnlockForSearch", e.Message)`）。
    ///
    /// 🔴 **此时绝不能写回 `suppress_keycap := true`** —— 见
    /// [SearchUnlock::should_suppress_keycap]。
    HookFailed(String),
}

impl SearchUnlock {
    /// 调用方是否应当把 `CommandDisplay.SuppressKeycap` 写回 `true`。
    ///
    /// # 🔴 只有 [Unlocked](SearchUnlock::Unlocked) 返回 `true`，这是防丢字的硬约束
    ///
    /// AHK 里这两步是**有依赖顺序**的（`CommandImeGuard.ahk:91-93`）：
    ///
    /// ```ahk
    /// ih.KeyOpt(TEXT_KEYS, "V")              ; ① 物理键透传
    /// CommandDisplay.SuppressKeycap := true  ; ② 关掉投递
    /// ```
    ///
    /// ① 抛异常时 ② **不执行**。若违反这个顺序（或无视失败强行写回），后果是：
    ///
    /// ```text
    /// 钩子没设成 V  ⇒ 物理键不透传 ⇒ 命令框收不到键
    /// 投递又被关掉    ⇒ 引擎也不投递
    /// ⇒ 字符两个通道都断了：用户打的字一个都不出现
    /// ```
    ///
    /// 把这个判断收进 API，是为了让「防丢字」成为**类型能保证的事**，而不是靠调用方
    /// 记得 `if` 顺序。
    pub fn should_suppress_keycap(&self) -> bool {
        matches!(self, SearchUnlock::Unlocked)
    }

    /// 失败时携带的异常消息（其余分支为 `None`）。
    ///
    /// 供调用方决定是否记日志，不必自己 `match` 全部四种。
    pub fn failure_message(&self) -> Option<&str> {
        match self {
            SearchUnlock::HookFailed(msg) => Some(msg.as_str()),
            _ => None,
        }
    }
}

/// 命令框会话期间的输入法守卫。
///
/// 纯逻辑，不碰任何 Win32 调用 —— 因此可以在任何平台单测。
///
/// # 🔴 本模块**没有** `Enabled` 闸门（与 [ImeInputHost](crate::imehost::ImeInputHost) 不同）
///
/// `ImeInputHost` 有 `static Enabled`，未启用时所有回调返回 `None`。本模块
/// （`CommandImeGuard.ahk:35-38`）只有两个状态字段，`OnSessionBegin` **无条件**生效。
///
/// 所以「关掉锁英文」的唯一手段是**移除注册调用**（旧实现注释掉 `keyflux.tmpl:57`；现行注册点见 `kf-engine/src/main.rs`），
/// 不是调某个 `disable()`。这是有意为之：锁英文是命令框的**基础行为**，不该有第二个
/// 开关让用户误配。移植时**不要好心补一个 `enabled` 字段** —— 那会改变默认行为
/// （默认值若为 `false`，锁英文就静默失效了）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CommandImeGuard {
    /// 是否处于命令框输入会话（AHK `static InSession`）。
    in_session: bool,
    /// 是否已进入搜索模式（AHK `static SearchMode`）。
    search_mode: bool,
}

impl CommandImeGuard {
    /// 新建，默认**不在会话、不在搜索模式**。
    pub fn new() -> Self {
        Self::default()
    }

    /// 命令框显示前调用（AHK `OnSessionBegin`，`CommandImeGuard.ahk:53-59`）。
    ///
    /// 返回**必须由调用方写回** `CommandDisplay.SuppressKeycap` 的效果。
    ///
    /// # 三件事，顺序与 AHK 一致
    ///
    /// 1. `in_session := true`
    /// 2. `search_mode := false` —— **复位上一次会话的搜索模式**。
    ///    上一次会话若进了搜索模式，`on_session_end` 虽已复位，但这里再置一次是防御：
    ///    会话边界上不该残留任何上一轮的输入法状态。
    /// 3. 返回 `suppress_keycap: false` ⇒ **锁英文**（机制见模块文档）。
    ///
    /// # 🔴 为什么返回 `false` 就是「锁英文」
    ///
    /// `false` ⇒ `MakeCapsHook` 建 `InputHook("", …)`（无 `V`）⇒ 吞掉文本键
    /// ⇒ 命令框的 IME 上下文永远收不到键 ⇒ 组合无从发生 ⇒ 框内只有引擎投递的英文字符。
    ///
    /// 这不是「把输入法切成英文」，而是「**让输入法彻底不参与**」—— 所以无论系统当前
    /// 是中文还是英文，结果都一样，也不需要任何 IME 状态查询（查询路径已整体证伪，
    /// 见模块文档的证伪记录表）。
    ///
    /// # 🔴 这个返回值会**覆盖** `ImeInputHost` 置的 `true`
    ///
    /// 前提是本模块注册在 `ImeInputHost` **之后**（旧模板曾固定该顺序；现行注册见 `kf-engine/src/main.rs`）。
    /// 顺序反了 ⇒ 本模块的 `false` 被 `true` 覆盖 ⇒ 锁英文静默失效。
    pub fn on_session_begin(&mut self) -> SessionEffect {
        self.in_session = true;
        self.search_mode = false;
        SessionEffect {
            suppress_keycap: false,
        }
    }

    /// 输入结束后调用（AHK `OnSessionEnd`，`CommandImeGuard.ahk:62-65`）。
    ///
    /// # 🔴 **故意没有返回值** —— 它不触碰 `CommandDisplay.SuppressKeycap`
    ///
    /// AHK 原实现只有两个赋值（`:63-64`），**没有** `SuppressKeycap := false`。
    /// 对照 [ImeInputHost::on_session_end](crate::imehost::ImeInputHost::on_session_end)
    /// 是**有**这一句的（`ImeInputHost.ahk:80`）。
    ///
    /// 差异不是遗漏，是**职责划分**：显示层标志的所有权归 `ImeInputHost`，由它负责
    /// 复位。两者注册在同一条 provider 链上，`EndSession` 会依次通知，结果都是
    /// `false`，所以行为等价 —— 但**所有权只有一个**。
    ///
    /// ⚠ 若 `ImeInputHost` 被模板注释掉、只剩本模块：`on_session_begin` 置
    /// `false`，`on_session_end` 不动 ⇒ 仍是 `false` —— 自洽，无需补救。
    ///
    /// 🔴 **不要「统一修复」成返回 `SessionEffect { suppress_keycap: false }`**：
    /// 那会让两个模块都声称拥有该标志，将来任何一方改语义都会互相踩。
    pub fn on_session_end(&mut self) {
        self.in_session = false;
        self.search_mode = false;
    }

    /// 字符回调（AHK `OnChar`，`CommandImeGuard.ahk:68-70`）：**透明旁路**，
    /// 恒 `false`。
    ///
    /// 本模块不消费字符：锁英文靠历史形态吞键（`InputHook` 无 `V`），放开中文靠
    /// `KeyOpt V`，两件事都不需要在本层拦键。
    pub fn on_char(&self) -> bool {
        false
    }

    /// 按键回调（AHK `OnKey`，`CommandImeGuard.ahk:73-75`）：同上，恒 `false`。
    pub fn on_key(&self) -> bool {
        false
    }

    /// 进入搜索模式：**放开中文**（AHK `UnlockForSearch`，`CommandImeGuard.ahk:85-98`）。
    ///
    /// 由 `everything_search` 的触发键（空格）命中时调用
    /// （`plugins/examples/everything_search/src/EverythingSession.ahk:188`）。
    ///
    /// # 行为（与 AHK 逐行对应）
    ///
    /// 1. **不在会话中 ⇒ 直接返回** [NotInSession](SearchUnlock::NotInSession)，
    ///    `search_mode` 都不动（AHK `:86-87`）。
    /// 2. `search_mode := true` —— 在钩子检查**之前**（AHK `:88`）。
    /// 3. 无钩子 ⇒ [NoHook](SearchUnlock::NoHook)，副作用不做。
    /// 4. 有钩子 ⇒ 调用注入的 `set_text_keys_visible`：
    ///    - `Ok` ⇒ [Unlocked](SearchUnlock::Unlocked)（调用方写回
    ///      `suppress_keycap := true`）；
    ///    - `Err` ⇒ [HookFailed](SearchUnlock::HookFailed)（🔴 **不得**写回，防丢字）。
    ///
    /// # 为什么 `search_mode` 在副作用之前置位
    ///
    /// 「进入搜索模式」是**逻辑事实**（插件已触发，命令框徽标/前台/种子采集都会跟上），
    /// 与「IME 物理键能否透传」是两件事。后者失败不该回滚前者 —— 否则搜索功能会因为
    /// 一个钩子对象失效而整体不可用。
    ///
    /// # 重复调用是无害的
    ///
    /// AHK 没有幂等保护，本实现也**不添加**：`KeyOpt(…, "V")` 重复设置仍是 `V`，
    /// 外部效果幂等。加保护反而会掩盖「上一次钩子失败、这次该重试」的场景。
    ///
    /// # 参数
    ///
    /// `set_text_keys_visible`：`None` = 没有可操作的钩子（AHK `ih = 0`）。
    /// 生产代码传
    /// `Some(&mut || ih.key_opt(TEXT_KEYS, "V").map_err(|e| e.message))`。
    pub fn unlock_for_search(
        &mut self,
        set_text_keys_visible: Option<TextKeyVisibilityHook<'_>>,
    ) -> SearchUnlock {
        // AHK:86-87 —— 会话外完全不动，连 search_mode 都不置。
        if !self.in_session {
            return SearchUnlock::NotInSession;
        }

        // AHK:88 —— 在钩子检查之前置位，与 try 块无关。
        self.search_mode = true;

        // AHK:90 —— if (ih && ih.HasProp("KeyOpt"))：没有可操作的钩子就到此为止。
        let Some(set_visible) = set_text_keys_visible else {
            return SearchUnlock::NoHook;
        };

        // AHK:91-93 —— ① 设可见成功，② 才允许关投递。这个顺序由
        // SearchUnlock::should_suppress_keycap 在 API 层强制。
        match set_visible() {
            Ok(()) => SearchUnlock::Unlocked,
            // AHK:95-97 —— 异常只记日志（调用方用 failure_message() 取），不传播。
            Err(message) => SearchUnlock::HookFailed(message),
        }
    }

    /// 是否处于命令框输入会话。
    pub fn is_in_session(&self) -> bool {
        self.in_session
    }

    /// 是否已进入搜索模式（会话内被 `unlock_for_search` 置位）。
    pub fn is_search_mode(&self) -> bool {
        self.search_mode
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::imehost::ImeInputHost;
    use std::cell::Cell;

    /// 把闭包显式擦成 trait object。
    ///
    /// 🔴 必需的辅助函数：`Option<&mut impl FnMut>` **不会**自动 coercion 成
    /// `Option<&mut dyn FnMut>` —— 类型 coercion 不穿透 `Option`。
    /// 少了这一步，每个测试都要写一遍显式标注，且报错信息指向不清。
    fn hook_ref<'a>(
        f: &'a mut (dyn FnMut() -> Result<(), String> + 'a),
    ) -> TextKeyVisibilityHook<'a> {
        f
    }

    #[test]
    fn new_guard_is_outside_session_and_not_searching() {
        // 初始状态必须「什么都不在」—— 否则第一次 BeginSession 之前就可能误改显示层。
        let g = CommandImeGuard::new();
        assert!(!g.is_in_session());
        assert!(!g.is_search_mode());
    }

    #[test]
    fn session_begin_locks_english_by_restoring_echo() {
        // 🔴 防的回归: 有人把返回值改成 suppress_keycap: true（跟 ImeInputHost 一样）。
        //    那会让命令框在非搜索会话也走透传 ⇒ 英文态弹框直接变中文输入，
        //    正是用户需求 #1「锁英文」要防的事（CommandImeGuard.ahk:5, :56-58）。
        let mut g = CommandImeGuard::new();
        let effect = g.on_session_begin();
        assert!(
            !effect.suppress_keycap,
            "会话开始必须恢复历史形态（吞键 + 投递英文）才能锁英文"
        );
        assert!(g.is_in_session());
    }

    #[test]
    fn session_begin_clears_stale_search_mode() {
        // 防的回归: 上一轮会话进了搜索模式（search_mode=true）后残留。
        // 若不在这里复位，下一次会话的「锁英文」会被上一次的搜索状态污染
        // （AHK :55 显式置 false，与 :64 的 OnSessionEnd 复位构成双保险）。
        let mut g = CommandImeGuard::new();
        g.on_session_begin();
        let _ = g.unlock_for_search(None);
        assert!(g.is_search_mode(), "前置条件：已进入搜索模式");

        g.on_session_begin(); // 模拟下一次会话（未经 end，防御性）
        assert!(!g.is_search_mode(), "会话开始必须清掉上一次的搜索模式");
    }

    #[test]
    fn session_end_clears_flags_only() {
        // 防的回归: on_session_end 顺手把 suppress_keycap 复位。
        // AHK 里这一步**没有**（CommandImeGuard.ahk:62-65 只有两个赋值），
        // 复位责任归 ImeInputHost（ImeInputHost.ahk:80）。见 on_session_end 的文档。
        let mut g = CommandImeGuard::new();
        g.on_session_begin();
        let _ = g.unlock_for_search(None);
        assert!(g.is_in_session() && g.is_search_mode());

        g.on_session_end();
        assert!(!g.is_in_session(), "会话结束必须清 in_session");
        assert!(!g.is_search_mode(), "会话结束必须清 search_mode");
        // 返回值是 () ⇒ 结构上不可能覆盖显示层标志（编译期保证，无需运行时断言）
    }

    #[test]
    fn unlock_outside_session_is_a_complete_no_op() {
        // 🔴 防的回归: 会话外调用时仍然置了 search_mode 或动了钩子。
        // AHK :86-87 的 if (!InSession) return 在 SearchMode := true **之前**，
        // 顺序写反会让「插件在会话外误调」变成状态污染。
        let mut g = CommandImeGuard::new();
        let calls = Cell::new(0);
        let mut hook = || -> Result<(), String> {
            calls.set(calls.get() + 1);
            Ok(())
        };

        let result = g.unlock_for_search(Some(hook_ref(&mut hook)));

        assert_eq!(result, SearchUnlock::NotInSession);
        assert!(!result.should_suppress_keycap());
        assert_eq!(calls.get(), 0, "会话外不该触碰钩子");
        assert!(!g.is_search_mode(), "会话外不该置 search_mode");
    }

    #[test]
    fn unlock_without_hook_only_sets_search_mode() {
        // 正常分支: 钩子对象已失效/被回收（AHK ih = 0）。搜索模式仍成立，
        // 但不碰显示层 —— 否则会关掉投递却没人接管显示（丢字）。
        let mut g = CommandImeGuard::new();
        g.on_session_begin();

        let result = g.unlock_for_search(None);

        assert_eq!(result, SearchUnlock::NoHook);
        assert!(!result.should_suppress_keycap(), "无钩子时绝不能关投递");
        assert!(g.is_search_mode(), "搜索模式是逻辑事实，与钩子无关");
        assert_eq!(result.failure_message(), None, "无钩子不是错误，不该记日志");
    }

    #[test]
    fn unlock_with_working_hook_reports_unlocked() {
        // 正常路径: 钩子成功设为 V ⇒ 调用方写回 suppress_keycap=true ⇒ 能打中文。
        let mut g = CommandImeGuard::new();
        g.on_session_begin();
        let calls = Cell::new(0);
        let mut hook = || -> Result<(), String> {
            calls.set(calls.get() + 1);
            Ok(())
        };

        let result = g.unlock_for_search(Some(hook_ref(&mut hook)));

        assert_eq!(result, SearchUnlock::Unlocked);
        assert!(result.should_suppress_keycap());
        assert_eq!(calls.get(), 1, "钩子必须被调用恰好一次");
        assert!(g.is_search_mode());
        assert_eq!(result.failure_message(), None);
    }

    #[test]
    fn hook_failure_must_not_suppress_keycap() {
        // 🔴 本模块最重要的一条回归守门（防丢字）。
        //    钩子没设成 V（物理键不透传）却关掉投递（引擎也不投）
        //    ⇒ 字符两个通道都断 ⇒ 用户打的字一个都不出现。
        //    AHK :91-93 靠 try 块内语句顺序保证；Rust 侧靠 should_suppress_keycap 收口。
        let mut g = CommandImeGuard::new();
        g.on_session_begin();
        let mut failing = || -> Result<(), String> { Err("KeyOpt 不可用".to_string()) };

        let result = g.unlock_for_search(Some(hook_ref(&mut failing)));

        assert_eq!(
            result,
            SearchUnlock::HookFailed("KeyOpt 不可用".to_string())
        );
        assert!(
            !result.should_suppress_keycap(),
            "钩子失败时必须保持投递通道开启，否则字符全丢"
        );
    }

    #[test]
    fn hook_failure_still_sets_search_mode() {
        // 防的回归: 把 search_mode := true 挪到 try 块内（或成功之后）。
        // AHK :88 在 try **之外** —— 副作用失败不回滚逻辑状态，
        // 否则一次钩子异常就会让整个搜索功能不可用。
        let mut g = CommandImeGuard::new();
        g.on_session_begin();
        let mut failing = || -> Result<(), String> { Err("boom".to_string()) };

        let _ = g.unlock_for_search(Some(hook_ref(&mut failing)));

        assert!(
            g.is_search_mode(),
            "钩子失败不该回滚搜索模式（AHK :88 在 try 之外）"
        );
    }

    #[test]
    fn hook_failure_message_is_surfaced_for_logging() {
        // AHK 的 catch 会 EngineLogWarn(..., e.Message)（:96）。
        // 本测试保证异常消息**能传到调用方**，而不是被静默吞掉 ——
        // 静默吞掉正是 ImeInputHost 那类缺陷的共同形态（CONTRACTS §3.12 硬约束 0）。
        let mut g = CommandImeGuard::new();
        g.on_session_begin();
        let mut failing =
            || -> Result<(), String> { Err("Missing a required parameter.".to_string()) };

        let result = g.unlock_for_search(Some(hook_ref(&mut failing)));

        assert_eq!(
            result.failure_message(),
            Some("Missing a required parameter."),
            "异常消息必须可取出，供调用方记日志"
        );
    }

    #[test]
    fn on_char_and_on_key_never_consume() {
        // 防的回归: 有人给本模块加上「搜索模式时消费字符」的逻辑。
        // 那会把 everything_search 的空格触发、以及 IME 上屏路径一起杀掉
        // （CONTRACTS §3.12 硬约束 4 的反面）。
        let mut g = CommandImeGuard::new();
        g.on_session_begin();
        let _ = g.unlock_for_search(None);

        assert!(!g.on_char(), "本模块不消费字符");
        assert!(!g.on_key(), "本模块不消费按键");
    }

    #[test]
    fn text_keys_cover_letters_digits_space_and_backspace() {
        // 防的回归: TEXT_KEYS 手抄时漏字符 / 打错分隔符。
        // 少一个字母 ⇒ 该字母在搜索模式下不透传 ⇒ IME 组合串里少一个字符（静默）。
        // AHK 原文是两段字符串拼接（:47-48），这里逐 token 核对。
        let tokens: Vec<&str> = TEXT_KEYS.split(' ').collect();
        assert_eq!(tokens.len(), 38, "26 字母 + 10 数字 + 2 特殊键");

        for c in 'a'..='z' {
            let s = c.to_string();
            assert!(tokens.contains(&s.as_str()), "缺少字母 {c}");
        }
        for d in '0'..='9' {
            let s = d.to_string();
            assert!(tokens.contains(&s.as_str()), "缺少数字 {d}");
        }
        assert!(tokens.contains(&"{Space}"));
        assert!(tokens.contains(&"{Backspace}"));
        assert_eq!(tokens.first(), Some(&"a"));
        assert_eq!(tokens.last(), Some(&"{Backspace}"));
    }

    #[test]
    fn ime_host_then_guard_reproduces_production_registration_order() {
        // 🔴 跨模块回归守门: 复现旧模板 templates/keyflux.tmpl:51-57（已删）的注册顺序
        //    （ImeInputHost 先、CommandImeGuard 后 ⇒ 后者覆盖前者）。
        //    顺序是「锁英文」能成立的**唯一前提**；现行注册点见 kf-engine/src/main.rs。
        //    本测试直接调函数，把正确语义钉在测试里。
        let mut host = ImeInputHost::new();
        host.enable();
        let mut guard = CommandImeGuard::new();

        // BeginSession: host 先置 true（透传），guard 覆盖为 false（锁英文）
        let from_host = host.on_session_begin().expect("host 已启用，应产出效果");
        assert!(from_host.suppress_keycap, "ImeInputHost 恒置透传");
        let from_guard = guard.on_session_begin();
        assert!(
            !from_guard.suppress_keycap,
            "CommandImeGuard 后注册 ⇒ 覆盖为锁英文"
        );

        // EndSession: host 复位为 false；guard 不产出效果（不触碰显示层）
        let end_host = host.on_session_end().expect("host 已启用，应产出效果");
        assert!(!end_host.suppress_keycap);
        guard.on_session_end();
        assert!(!guard.is_in_session());
    }

    #[test]
    fn unlock_after_session_end_is_ignored() {
        // 防的回归: 会话结束后插件仍调 unlock（异步回调竞态）。
        // 此时必须完全不动 —— 否则会把 suppress_keycap 写成 true，
        // 而下一个会话 BeginSession 之前，显示层就停在错误状态。
        let mut g = CommandImeGuard::new();
        g.on_session_begin();
        g.on_session_end();
        let calls = Cell::new(0);
        let mut hook = || -> Result<(), String> {
            calls.set(calls.get() + 1);
            Ok(())
        };

        let result = g.unlock_for_search(Some(hook_ref(&mut hook)));

        assert_eq!(result, SearchUnlock::NotInSession);
        assert_eq!(calls.get(), 0);
        assert!(!g.is_search_mode());
    }

    #[test]
    fn repeated_unlock_is_idempotent_on_the_outside() {
        // AHK 无幂等保护，本实现也不加（见 unlock_for_search 文档）。
        // 但外部效果必须幂等: 连调两次仍是 Unlocked，不会退化成 NoHook/失败。
        let mut g = CommandImeGuard::new();
        g.on_session_begin();
        let calls = Cell::new(0);
        let mut hook = || -> Result<(), String> {
            calls.set(calls.get() + 1);
            Ok(())
        };

        let first = g.unlock_for_search(Some(hook_ref(&mut hook)));
        let second = g.unlock_for_search(Some(hook_ref(&mut hook)));

        assert_eq!(first, SearchUnlock::Unlocked);
        assert_eq!(second, SearchUnlock::Unlocked);
        assert_eq!(calls.get(), 2, "两次调用都应真正执行（不静默跳过重试）");
        assert!(g.is_search_mode());
    }

    #[test]
    fn full_lifecycle_is_symmetric() {
        // 完整生命周期: 开始锁英文 → 搜索放开 → 结束复位。
        // 结束时状态回到与新建时一致（无泄漏）。
        let mut g = CommandImeGuard::new();
        let before = (g.is_in_session(), g.is_search_mode());

        let begin = g.on_session_begin();
        assert!(!begin.suppress_keycap);
        let unlock = g.unlock_for_search(None);
        assert_eq!(unlock, SearchUnlock::NoHook);
        g.on_session_end();

        assert_eq!((g.is_in_session(), g.is_search_mode()), before);
    }
}
