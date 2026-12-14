//! 选中动作菜单与 N 键链式等待的**纯逻辑**。
//!
//! AHK 侧对应：`bin/lib/rules/SelectedAction/Menu.ahk`（283 行，`class SelectedAction`
//! 的第二段）+ `bin/lib/rules/SelectedAction.ahk:80-112`（链式热键拆分）。
//!
//! # 这个模块做什么
//!
//! 用户选中文本或文件后按主快捷键。配置里**同一匹配组**有多条 entry 时弹一个
//! 无焦点小窗，按数字选一条执行：
//!
//! ```text
//! 按主键 ──> 组内 1 条 ──> 直接执行（不进本模块）
//!        └─> 组内多条 ──> 弹菜单（1-9）
//!                          ├─> 按数字 1-9 ──> 执行对应项
//!                          ├─> Esc         ──> 取消
//!                          ├─> 重复按主键  ──> 取消
//!                          └─> 5 秒无输入  ──> 取消
//! ```
//!
//! N 键链式热键（物理键数 ≥ 3）走另一条路：头部热键触发后，尾部按键按**顺序**
//! 逐个匹配，全部命中才执行；按错任何键、Esc、5 秒超时都取消。
//!
//! # 为什么是这个形态
//!
//! AHK 原实现把「菜单窗口」「InputHook 等待」「全局 Suspend」「热键停用/恢复」
//! 「淡入淡出定时器」全塞在 `static` 方法里，任何一条判定都无法单独验证 ——
//! 想测「按 0 会不会误执行第一项」就得真的开 GUI 再按键盘。
//!
//! 这里按可测性切开：
//!
//! | 层 | 内容 | 是否碰 Win32/GUI |
//! |---|---|---|
//! | [`MenuLayout`] | 序号 1-9 收集 + 菜单文本生成 | 否 |
//! | [`resolve_end`] | 结束原因 → 执行 / 取消 | 否 |
//! | [`MainKeyReq`] | 主键重复判定（vk + 修饰符） | 否 |
//! | [`ChainMatcher`] | 链式按键逐键推进 | 否 |
//! | [`Generation`] | 代际号（让过期定时器自杀） | 否 |
//! | [`FadeRun`] | 透明度渐变逐帧推进 | 否 |
//! | [`MenuSurface`] | 建窗 / 设透明度 / 隐藏 / 存活查询 | **是**（trait，可 mock） |
//!
//! 前六层在任何平台都能单测；第七层在真实 Windows 上由引擎侧实现。
//!
//! 🔴 **本模块不持有任何全局状态**（Suspend、主热键启停、窗口引用）。
//! AHK 把这三样都放在 `class` 的 `static` 字段里跨线程共享
//! （`Dispatch.ahk:11-16`）；Rust 侧由调用方持有，本模块只**产出意图**。
//! 这样本模块退役时，调用方的全局状态不会跟着消失。
//!
//! # 与 AHK 的对应
//!
//! | AHK | 本模块 |
//! |---|---|
//! | `_RunMenu`（`Menu.ahk:19-95`）序号收集 `:21-32` | [`build_menu`] |
//! | `InputHook("T5", "{Esc}123456789")`（`:61`） | [`MENU_TIMEOUT_MS`] + [`is_timed_out`] |
//! | `chosen := byKey[ih.EndKey]`（`:86-94`） | [`resolve_end`] |
//! | `_IsMainKey`（`:181-207`） | [`parse_main_key_req`] + [`is_main_key_repeat`] |
//! | `_ChainWait`（`:105-151`） | [`ChainMatcher`] |
//! | `_ChainOnKey`（`:157-174`） | [`ChainMatcher::on_key`] |
//! | `MenuSeq`（`Dispatch.ahk:16`） | [`Generation`] |
//! | `_Fade`（`:250-282`） | [`FadeRun`] |
//! | `InputTipWindow(...)`（`:52`） | [`MENU_TIP_PARAMS`] |
//! | `HotkeyHeadHasModifier`（`SelectedAction.ahk:129-131`） | [`hotkey_head_has_modifier`] |
//! | 链式热键拆分（`SelectedAction.ahk:86-101`） | [`split_chain_hotkey`] |
//! | `ExtractWaitKey`（`KeymapManager.ahk:652-659`） | [`extract_wait_key`] |
//!
//! # 从 AHK 继承的踩坑记录（原注释译成中文保留）
//!
//! 1. 🔴 **菜单期间必须先停用主热键**（`Menu.ahk:34-36`）。热键线程正阻塞在
//!    `ih.Wait()`，`MaxThreadsPerHotkey=1` 下重复按压**不会**重入热键回调，
//!    按键只会落进 InputHook。不停用的话，`Trigger` 的重入取消分支
//!    （`Dispatch.ahk:29-32`）永远不触发，菜单就没法用主键取消。
//!    本模块不管这件事 —— 由调用方在 [`open_menu`] 前后成对做。
//!
//! 2. 🔴 **`ih.Start()` 必须显式调用**（`Menu.ahk:71`）。漏了会让 `Wait()`
//!    立刻以 `Stopped` 返回，表现为「菜单一闪就没了」，**没有任何报错**。
//!    所以 [`EndReason::Stopped`] 在本模块里被映射成「取消」而不是「出错」。
//!
//! 3. 🔴 **先置全透明再 Show**（`Menu.ahk:55`）。顺序反了会闪一下不透明，
//!    用户看到的是「菜单先白闪一下再淡入」。见 [`MenuSurface::open_window`] 的
//!    `initial_alpha` 参数。
//!
//! 4. 🔴 **Suspend 必须尊重进入前状态**（`Menu.ahk:38-41`）。无条件
//!    `Suspend(false)` 会把用户主动按下的「暂停 KeyFlux」误恢复 —— 用户以为
//!    引擎还停着，实际已经在拦键。调用方必须记 `was_suspended`。
//!
//! 5. 🔴 **开窗/等待必须包在 try/finally 里**（`Menu.ahk:43-46`，评审 M2）。
//!    任何异常路径不还原，就会泄漏「主热键停用 + 全局挂起」状态，
//!    之后**所有按键失灵**且日志里只有一条不相关的异常。
//!
//! 6. 🔴 **淡出被新代际顶替时必须补执行关闭回调**（`Menu.ahk:246-248`，评审 M3）。
//!    重复按主键连按两次会触发两次关闭；后一次把 `MenuWindow` 引用清空并
//!    递增代际号，前一次的淡出定时器因此自杀 —— 而它本该负责 `Hide()`。
//!    不补执行就留下**幽灵窗**：看得见、点不掉、没人持有引用。见
//!    [`FadeStep::Abandon`] 的 `run_done`。
//!
//! 7. **修饰键探测失败按「非主键重复」处理**（`Menu.ahk:202-203`）。不打断
//!    热键链；否则表现为「某热键偶发不触发」而日志里没有任何线索。
//!
//! 8. **组合前缀键按住期间的自动重复必须忽略**（`Menu.ahk:162-163`）。按住
//!    `k1` 时系统会持续发 keydown，不忽略会立刻判「按错」取消整条链。
//!
//! 9. `SetTimer` 不能传静态方法引用（`SelectedAction.ahk:75-77`）。AHK v2
//!    抛 `ValueError: Invalid callback function`，必须用闭包包一层。Rust 侧
//!    没有 AHK 回调模型，此坑不适用；记录在此是为了避免移植者去「模拟」它。
//!
//! # 与 AHK 的行为差异（有意为之）
//!
//! 1. **Esc 单独识别**为 [`CancelReason::Escape`]。AHK 里 Esc 只是「EndKey 但不在
//!    byKey 里」，落进取消分支。结果一致，但原因更精确、日志更好读。
//! 2. [`MenuSurface::open_window`] 把 AHK 的「建窗」与「Show」合成一步，并要求
//!    实现者在显示**之前**应用 `initial_alpha`（见踩坑 3）。
//! 3. 本模块**不**做 Suspend / 主热键启停（踩坑 1、4）—— 那是调用方的状态。
//! 4. [`EndReason::Unknown`] 是新增变体：AHK 的 `Wait()` 只会返回
//!    `EndKey` / `Timeout` / `Stopped` 三种，Rust 侧要能表达「拿到了别的」。
//!
//! # 〔待确认〕
//!
//! - `ih.EndKey` 在 Esc 时的**确切字符串**。按 AHK v2 键名应为 `Escape`，
//!   但未在真机打印验证。本模块同时接受 `Escape` 与 `Esc`（大小写不敏感）。
//! - 同一匹配组内 `key` 重复时，AHK 用 `byKey[String(k)] := e` 覆盖
//!   （后者胜）而菜单文本**两行都显示**。生成端 key 在组内从 1 递增，
//!   理论上不会重复，所以这多半是不可达路径。本模块**原样保留**该行为
//!   （见 `duplicate_key_later_entry_wins` 测试），不擅自「修正」。
//! - 热键串里 `+` 既表示 Shift 修饰符，也可能是键名本身。当前按 AHK 原逻辑
//!   一律当 Shift 处理（`Menu.ahk:190`）；未发现生产配置触发此歧义。
//! - 菜单超时是否随按键重置。AHK 的 `InputHook("T5")` 是**整体**超时；本模块
//!   按此实现（[`MENU_TIMEOUT_MS`]），但未在真机验证「按无关键不延长」。

use std::fmt;

/// 菜单等待超时（毫秒）。
///
/// AHK `InputHook("T5", "{Esc}123456789")`（`Menu.ahk:61`）：`T5` = 5 秒。
///
/// 🔴 这是**整个菜单**的超时，不是「每次按键后重新计时」。按一下无关键不会
/// 延长它 —— 因为无关键既不在 EndKeys 里也不会被 KeyOpt 捕获，InputHook 只是
/// 继续等。保持与 AHK 一致。
pub const MENU_TIMEOUT_MS: u64 = 5000;

/// 菜单可选序号下界（含）。
///
/// AHK `if (k < 1 || k > 9) continue`（`Menu.ahk:24`）。
pub const MIN_MENU_KEY: u8 = 1;

/// 菜单可选序号上界（含）。同上。
///
/// 🔴 9 而不是 10：菜单只显示**单个数字位**，按 0 不会选中任何项。这条边界
/// 由 `key_zero_is_dropped` 与 `key_ten_is_dropped` 两个测试钉住 —— 曾经
/// 把判断写成「k > 10」时，按 0 会静默执行第一项。
pub const MAX_MENU_KEY: u8 = 9;

/// 淡入每帧增量（`Menu.ahk:252` `delta := (alphaTo > alphaFrom) ? 32 : -48`）。
pub const FADE_IN_DELTA: i32 = 32;

/// 淡出每帧增量（同上一行）。
///
/// 🔴 与淡入**不对称**是有意的：淡出更快（6 帧）让菜单消失得干脆，淡入更慢
/// （8 帧）避免突然出现。不要「统一成一个值」。
pub const FADE_OUT_DELTA: i32 = -48;

/// 渐变定时器间隔（毫秒）。`Menu.ahk:281` `SetTimer(step, 16)`。
pub const FADE_STEP_MS: u64 = 16;

/// 完全不透明的 alpha 值。`Menu.ahk:59` `this._Fade(hwnd, 0, 255, seq)`。
pub const FADE_FULL_ALPHA: i32 = 255;

/// 完全透明的 alpha 值。
pub const FADE_MIN_ALPHA: i32 = 0;

/// 菜单小窗的构造参数（`Menu.ahk:52` `InputTipWindow(text, 12, 6, 4, 12, 8)`）。
///
/// 🔴 **与 `InputTipWindow` 的默认形参不同**。默认是 `12, 2, 2, 9, 7`
/// （`bin/lib/core/InputTipWindow.ahk:8`，也就是 `inputtip.rs` 里
/// `TipConfig::from_ahk_defaults` 那套）。菜单传的是 `12, 6, 4, 12, 8`。
///
/// 为什么不一样：菜单内容是**多行列表**，需要更大的内边距（6/4）让每行不挤在
/// 一起，也需要更大的鼠标偏移（12/8）让箭头不压住第一行序号。直接复用提示窗的
/// 默认值，菜单窗会比 AHK 版窄一圈、贴鼠标更近 —— 视觉上明显不同但**不会报错**，
/// 属于「改错了也测不出来」的那类偏差。由
/// `menu_tip_params_differ_from_the_default_tip_window` 钉住。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MenuTipParams {
    /// 字号（磅）。
    pub font_size: u32,
    /// 文本内边距 X。
    pub margin_x: u32,
    /// 文本内边距 Y。
    pub margin_y: u32,
    /// 相对鼠标的 X 偏移。
    pub offset_x: i32,
    /// 相对鼠标的 Y 偏移。
    pub offset_y: i32,
}

/// 菜单窗参数（`Menu.ahk:52`）。见 [`MenuTipParams`] 的说明。
pub const MENU_TIP_PARAMS: MenuTipParams = MenuTipParams {
    font_size: 12,
    margin_x: 6,
    margin_y: 4,
    offset_x: 12,
    offset_y: 8,
};

/// 菜单窗口句柄。
///
/// 用 `u64` 而不是平台 `HWND`：本 crate 不引入 `windows-sys`，句柄只作为
/// **不透明标识**在 trait 两侧传递 —— 任何比较、存储都不需要解引用它。
pub type WindowId = u64;

/// 菜单里的一条候选（本模块只关心「序号」与「显示名」）。
///
/// # 为什么只有两个字段
///
/// AHK 的 entry 有 8 列（`SelectedAction.ahk:33-36`：matchType / matchValue /
/// key / behavior / action / actionValue / workingDir / name）。菜单**只用到**
/// `key`（序号）和 `name`（显示）。其余 6 列由执行层（`Execute.ahk`）消费。
///
/// 所以这里只要两列，另加一个「原数组下标」（见 `MenuLayout::items()`）：
/// 调用方拿下标回自己的 `Vec` 取完整 entry。这样本模块不需要对 entry 泛型化，
/// 也不会把执行层的字段拖进纯逻辑层。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MenuEntryRef<'a> {
    /// 菜单序号。AHK 侧是 JSON 数字，所以用 `i32` 表达 —— 0、10、负数
    /// 都是「不合法」而不是「不可能出现」，必须能被表示出来才能被拒绝。
    pub key: i32,
    /// 菜单上显示的名字。
    pub name: &'a str,
}

/// 一个已构建好的菜单：序号 → 原 entries 下标 + 渲染好的文本。
///
/// 对应 `_RunMenu` 里的 `byKey` 与 `menuText`（`Menu.ahk:20-32`）。
///
/// 🔴 **只能由 [`build_menu`] 构造**（字段私有）。手工 `Vec::new()` 一个空
/// layout 会让「菜单没有可选项」和「菜单有一项但没显示」变得无法区分。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuLayout {
    /// 序号 → 原 entries 下标，按序号**首次出现**顺序排列。
    items: Vec<(u8, usize)>,
    /// 渲染好的菜单文本，行间换行，**末尾无换行**。
    text: String,
}

impl MenuLayout {
    /// 序号 → entries 下标映射，按首次出现顺序。
    pub fn items(&self) -> &[(u8, usize)] {
        &self.items
    }

    /// 渲染好的菜单文本（末行无换行）。
    ///
    /// 对应 AHK 的 `RTrim(menuText, 换行符)`（`Menu.ahk:52`）。
    pub fn text(&self) -> &str {
        &self.text
    }

    /// 可选序号个数。
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// 是否没有任何可选项。
    ///
    /// 🔴 正常路径下**永远为 false**：`build_menu` 在无有效序号时返回 `None`。
    /// 保留是因为「一个空的菜单」在语义上仍然可表达，调用方判一下比 `unwrap` 安全。
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// 按结束键名查对应的 entries 下标。
    ///
    /// # 为什么参数是 `&str` 而不是数字
    ///
    /// AHK 的 `ih.EndKey` 是**键名字符串**（`Menu.ahk:87-88` 直接拿它查
    /// `byKey`）。保持字符串接口，调用方不需要自己把 `EndKey` 转成数字 ——
    /// 那样每次都得处理「不是数字怎么办」，而这个判断本来就该在这里。
    ///
    /// 0 / 10 / Escape / 空串全部返回 `None`。
    pub fn lookup(&self, key: &str) -> Option<usize> {
        let k: u8 = key.parse().ok()?;
        self.items
            .iter()
            .find(|slot| slot.0 == k)
            .map(|slot| slot.1)
    }
}

/// 从 entries 里收集序号 1-9，生成菜单。
///
/// 对应 `Menu.ahk:20-32`。
///
/// # 返回
///
/// - `None`：一条合法序号都没有 ⇒ **不开菜单**（AHK `if (byKey.Count == 0) return`，
///   `:30-32`）
/// - `Some(layout)`：至少一条，可以开菜单
///
/// # 🔴 越界序号是「跳过」而不是「报错」
///
/// AHK 是 `if (k < 1 || k > 9) continue`。跳过后如果一条都不剩，整个菜单
/// 不弹 —— 这比「弹一个空窗」好，也比「panic」好：配置写错不该让引擎崩。
///
/// # 🔴 重复序号的既有行为
///
/// AHK 用 `byKey[String(k)] := e`：后一条**覆盖**前一条的映射，但 `menuText`
/// 两行都追加。所以菜单会显示两行同序号，按该数字执行**后一条**。
/// 本函数原样保留（见 `duplicate_key_later_entry_wins`）。生成端不会产生这种
/// 数据，所以这是不可达路径 —— 但「不可达」不等于「可以随便改」。
pub fn build_menu(entries: &[MenuEntryRef<'_>]) -> Option<MenuLayout> {
    let mut items: Vec<(u8, usize)> = Vec::new();
    let mut lines: Vec<String> = Vec::new();

    for (idx, e) in entries.iter().enumerate() {
        // 🔴 边界用常量 + range::contains，不写「e.key < 1 || e.key > 9」：
        //    后者一旦有人把 9 改成 10，10 就会漏进来。用常量让边界只有一处定义。
        if !(i32::from(MIN_MENU_KEY)..=i32::from(MAX_MENU_KEY)).contains(&e.key) {
            continue;
        }
        let k = e.key as u8;
        // AHK 无条件追加文本行，即使该序号已被占用。
        lines.push(format!("{k}. {}", e.name));
        // 🔴 不能写成 `match items.iter_mut().find(..) { Some(s) => s.1 = idx, None => items.push(..) }`
        //    —— iter_mut 的可变借用覆盖整个 match，None 分支再 push 会报 E0499。
        //    先 position（只读借用，立即结束）再索引，两段借用互不重叠。
        match items.iter().position(|slot| slot.0 == k) {
            // 覆盖映射，不改变顺序（与 AHK Map 的赋值语义一致）
            Some(pos) => items[pos].1 = idx,
            None => items.push((k, idx)),
        }
    }

    if items.is_empty() {
        return None;
    }

    // 用 join 而不是「逐行 push 换行再 RTrim」：若 name 自身含换行，
    // 逐行 push + 去掉尾部换行会与 AHK 的 RTrim（去**所有**尾部换行）分叉。
    // join 天然保证末尾无换行，且与 AHK 结果逐字节一致。
    Some(MenuLayout {
        items,
        text: lines.join("\n"),
    })
}

/// 菜单等待的结束原因。
///
/// 对应 AHK `ih.Wait()` 的返回值（`Menu.ahk:72`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    /// 按下了 EndKeys 里的某个键（数字 1-9 或 Esc）。具体是哪个看
    /// [`resolve_end`] 的 `end_key` 参数。
    EndKey,
    /// 5 秒内没有任何结束键。
    Timeout,
    /// InputHook 被外部 `Stop()` —— 即「重复按主键」或重入取消
    /// （`Menu.ahk:213-218`）。
    Stopped,
    /// `Wait()` 返回了上面三种之外的值。
    ///
    /// AHK 侧不会发生，但 Rust 侧从字符串解析时可能出现（拼写差异、版本变化）。
    /// 🔴 归为「取消」而不是「出错」：菜单出问题绝不能导致误执行某一条 entry。
    Unknown,
}

impl EndReason {
    /// 把 AHK `Wait()` 的返回串映射成枚举。
    ///
    /// AHK 的字符串比较默认大小写不敏感（`CaseSense Off`），这里同样用
    /// `eq_ignore_ascii_case`。
    pub fn from_ahk(s: &str) -> Self {
        if s.eq_ignore_ascii_case("EndKey") {
            Self::EndKey
        } else if s.eq_ignore_ascii_case("Timeout") {
            Self::Timeout
        } else if s.eq_ignore_ascii_case("Stopped") {
            Self::Stopped
        } else {
            Self::Unknown
        }
    }
}

/// 菜单为什么被取消。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelReason {
    /// 按了 Esc。
    Escape,
    /// 5 秒超时。
    Timeout,
    /// 重复按了主键（或重入触发）。
    ///
    /// 对应 `Menu.ahk:213-218` 的 `_CancelMenu` ⇒ `Wait()` 返回 `Stopped`。
    RepeatMainKey,
    /// 按了菜单外的键（`EndKey` 但不在序号表里）。
    ///
    /// 🔴 正常路径不可达：EndKeys 只列了 `{Esc}123456789`（`Menu.ahk:61`）。
    /// 保留是因为「拿到一个不在表里的 EndKey」必须有确定行为，而不是 `unwrap`。
    Unmapped,
    /// 结束原因无法识别。
    Unknown,
}

impl CancelReason {
    /// 稳定的英文短标识，供日志与测试断言使用。
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Escape => "escape",
            Self::Timeout => "timeout",
            Self::RepeatMainKey => "repeat-main-key",
            Self::Unmapped => "unmapped-key",
            Self::Unknown => "unknown",
        }
    }
}

impl fmt::Display for CancelReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let zh = match self {
            Self::Escape => "按 Esc 取消",
            Self::Timeout => "5 秒超时取消",
            Self::RepeatMainKey => "重复按主键取消",
            Self::Unmapped => "按了菜单外的键",
            Self::Unknown => "未知结束原因",
        };
        f.write_str(zh)
    }
}

/// 菜单结束后的动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuOutcome {
    /// 执行 `entries` 的第 N 项（**原数组下标**，不是序号）。
    ///
    /// 🔴 是下标不是序号：序号 1 对应下标 0。混用会让「按 2 执行第 3 项」
    /// 这类错位一路静默下去。
    Execute(usize),
    /// 取消，窗口关闭后什么都不做。
    Cancelled(CancelReason),
}

/// 把结束原因翻译成「执行哪一项」或「取消」。
///
/// 对应 `Menu.ahk:86-94`：
///
/// ```text
/// chosen := ""
/// if (endReason == "EndKey" && byKey.Has(ih.EndKey))
///   chosen := byKey[ih.EndKey]
/// this._CloseMenu()
/// if (chosen != "") this._Execute(chosen, selected)
/// ```
///
/// # 🔴 参数 `end_key` 只在 [`EndReason::EndKey`] 时有意义
///
/// 其他结束原因下 AHK 的 `ih.EndKey` 可能是空串或上次的值，**不可信**。
/// 所以用 `Option<&str>` 强制调用方显式表达「这次没有结束键」，
/// 而不是传空串让人猜。
pub fn resolve_end(reason: EndReason, end_key: Option<&str>, layout: &MenuLayout) -> MenuOutcome {
    match reason {
        EndReason::EndKey => {
            let Some(key) = end_key else {
                // EndKey 却没有键名：数据不一致，按「按了表外的键」取消。
                return MenuOutcome::Cancelled(CancelReason::Unmapped);
            };
            // Esc 在 AHK 里走的是「EndKey 但不在 byKey」分支（见模块文档「行为差异」1）
            if key.eq_ignore_ascii_case("Escape") || key.eq_ignore_ascii_case("Esc") {
                return MenuOutcome::Cancelled(CancelReason::Escape);
            }
            match layout.lookup(key) {
                Some(idx) => MenuOutcome::Execute(idx),
                None => MenuOutcome::Cancelled(CancelReason::Unmapped),
            }
        }
        EndReason::Timeout => MenuOutcome::Cancelled(CancelReason::Timeout),
        EndReason::Stopped => MenuOutcome::Cancelled(CancelReason::RepeatMainKey),
        EndReason::Unknown => MenuOutcome::Cancelled(CancelReason::Unknown),
    }
}

/// 菜单是否已超时。
///
/// 🔴 边界取 **`>=`**：`InputHook("T5")` 在满 5 秒那一刻返回 `Timeout`，
/// 所以 4999ms 还没超时、5000ms 已经超时。写成 `>` 会让菜单多挂 1ms ——
/// 这种偏差测不出来，但边界值得钉死，否则将来有人改成
/// `>= MENU_TIMEOUT_MS + 1` 也不会有人发现。
pub fn is_timed_out(elapsed_ms: u64) -> bool {
    elapsed_ms >= MENU_TIMEOUT_MS
}

/// 修饰键当前是否按下。
///
/// 对应 AHK 的 `GetKeyState("Control"/"Shift"/"Alt"/"LWin"/"RWin")`
/// （`Menu.ahk:187-198`）。
///
/// 🔴 **不区分左右**（`LWin`/`RWin` 合成一个 `win`）：AHK 原实现里
/// Ctrl/Shift/Alt 也不分侧，方向性只由热键定义约束。加左右区分会让
/// `>^p` 在用户按右 Ctrl 时判不出「重复主键」。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ModState {
    /// Shift 是否按下。
    pub shift: bool,
    /// Ctrl 是否按下。
    pub ctrl: bool,
    /// Alt 是否按下。
    pub alt: bool,
    /// Win（左或右）是否按下。
    pub win: bool,
}

/// 主键的重复判定依据。
///
/// 对应 `_IsMainKey` 用到的两样东西（`Menu.ahk:181-207`）：
/// 主键的 **vk**，以及**原热键串里声明了哪些修饰符**。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MainKeyReq {
    /// 去掉修饰符与组合段后的主键名（`ExtractWaitKey` 的结果）。
    ///
    /// 仅供日志与测试断言；判定用 [`Self::vk`]。
    pub key_name: String,
    /// 主键的虚拟键码。`None` = 键名无法识别（AHK `GetKeyVK` 返回 0）。
    pub vk: Option<u16>,
    /// 热键串里出现加号 ⇒ 要求 Shift 按下。
    pub need_shift: bool,
    /// 热键串里出现脱字符 ⇒ 要求 Ctrl 按下。
    pub need_ctrl: bool,
    /// 热键串里出现叹号 ⇒ 要求 Alt 按下。
    pub need_alt: bool,
    /// 热键串里出现井号 ⇒ 要求 Win 按下。
    pub need_win: bool,
}

/// 从 AHK 热键串解析主键的重复判定依据。
///
/// 对应 `_IsMainKey` 前半段（`Menu.ahk:183-186`）+ `ExtractWaitKey`
/// （`KeymapManager.ahk:652-659`）。
///
/// # 🔴 修饰符看的是**原串**，不是 `ExtractWaitKey` 的结果
///
/// AHK `:187-198` 检查的是 `InStr(hotkeyStr, "^")` —— `hotkeyStr` 是
/// 传进来的原始串（`">^p"`）。若改成检查 `wait_key`（`"p"`），
/// 修饰符要求永远为假，「重复主键取消」就完全失效。
pub fn parse_main_key_req(hotkey: &str) -> MainKeyReq {
    let key_name = extract_wait_key(hotkey).to_string();
    let vk = if key_name.is_empty() {
        None
    } else {
        crate::chord::key_name_to_vk(&key_name).map(|(vk, _)| vk)
    };

    MainKeyReq {
        need_shift: hotkey.contains('+'),
        need_ctrl: hotkey.contains('^'),
        need_alt: hotkey.contains('!'),
        need_win: hotkey.contains('#'),
        key_name,
        vk,
    }
}

/// 这个按键是不是「重复按下的主键」。
///
/// 对应 `Menu.ahk:181-207`。是 ⇒ 取消菜单。
///
/// # 判定顺序与 AHK 一致
///
/// 1. vk 必须相同（`GetKeyVK(waitKey) != vk` ⇒ 否）
/// 2. 热键声明了 Ctrl ⇒ Ctrl 必须按下
/// 3. Shift；4. Alt；5. Win
///
/// # 🔴 未知键名永远返回 `false`
///
/// AHK 里 `GetKeyVK` 返回 0，而真实 vk 不会是 0 ⇒ 判定失败。这里用
/// `Option` 显式表达同一件事：**判不出来就不取消**（踩坑 7）。
/// 反过来（判不出来就取消）会让主键偶发失效，且日志里只有「菜单莫名关了」。
pub fn is_main_key_repeat(req: &MainKeyReq, pressed_vk: u16, mods: ModState) -> bool {
    let Some(want) = req.vk else {
        return false;
    };
    if want != pressed_vk {
        return false;
    }
    if req.need_ctrl && !mods.ctrl {
        return false;
    }
    if req.need_shift && !mods.shift {
        return false;
    }
    if req.need_alt && !mods.alt {
        return false;
    }
    if req.need_win && !mods.win {
        return false;
    }
    true
}

/// 从热键串里取出「主键名」。
///
/// 对应 `ExtractWaitKey`（`KeymapManager.ahk:652-659`）：
///
/// ```ahk
/// waitKey := Trim(hotkey, " #!^+<>*~$")
/// if InStr(waitKey, "&") {
///   sp := StrSplit(waitKey, "&")
///   waitKey := Trim(sp[2])
/// }
/// return waitKey
/// ```
///
/// # 例
///
/// ```text
/// ">^p"        -> "p"        （去掉侧别与脱字符）
/// "*CapsLock"  -> "CapsLock" （去掉星号）
/// "j & k"      -> "k"        （组合取第二段）
/// "^!{tab}"    -> "{tab}"    （花括号不在 trim 集里）
/// ""           -> ""
/// ```
///
/// 🔴 trim 字符集是 AHK 硬编码的「空格 # ! ^ + < > * ~ $」，**不含花括号**。
/// 所以用 `trim_matches` 精确指定字符，不要换成 `trim_start()` —— 后者会把
/// 键名里的空格也吃掉（虽然键名不含空格，但语义上不该扩大范围）。
pub fn extract_wait_key(hotkey: &str) -> &str {
    let t = hotkey
        .trim_matches(|c| matches!(c, ' ' | '#' | '!' | '^' | '+' | '<' | '>' | '*' | '~' | '$'));
    match t.find('&') {
        // '&' 是 1 字节，idx+1 落在字符边界上
        Some(idx) => t[idx + 1..].trim(),
        None => t,
    }
}

/// 头段是不是「带修饰键的普通热键」。
///
/// 对应 `HotkeyHeadHasModifier`（`SelectedAction.ahk:129-131`）：
/// 含 AHK 修饰符字符即视为是。
///
/// 🔴 链式 UI 生成端只产生**侧别前缀**（`<^ >^ <! >! <+ >+ <# >#`）形式，
/// 纯键名不含这些字符。所以这个判定在真实数据上是精确的；若将来出现
/// 键名本身带加号的热键，会误判成「修饰链」。〔待确认〕
pub fn hotkey_head_has_modifier(part: &str) -> bool {
    part.contains('^') || part.contains('!') || part.contains('+') || part.contains('#')
}

/// 一条 N 键链式热键的拆解结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainSpec {
    /// 头部热键 —— 注册给 AHK 的那一段。
    ///
    /// - 纯键链 `j & k & l` ⇒ `j & k`（AHK 原生自定义组合，只支持两键）
    /// - 修饰链 `<^j & k & l` ⇒ `<^j`（普通修饰热键）
    pub head: String,
    /// 尾部按键，按顺序逐个匹配。
    pub remaining: Vec<String>,
}

/// 把 N 键链式热键拆成「头部热键 + 尾部顺序匹配」。
///
/// 对应 `SelectedAction.ahk:86-112`。
///
/// # 为什么必须拆
///
/// AHK 原生自定义组合只支持**两键**（`j & k`）。三键及以上没有原生写法，
/// 只能拆：头部注册一个热键，触发后用 InputHook 等剩余键。
///
/// # 返回 `None` 的两种情况
///
/// - 只有一段（`">^p"`）⇒ 普通热键，不走链式
/// - 两段且头段无修饰符（`"j & k"`）⇒ 原生组合够用，不走链式
///
/// # 为什么修饰链不能写成 `LCtrl & j`
///
/// `SelectedAction.ahk:84-85` 原注释：组合不能混修饰键，且那样会把 LCtrl
/// 全局注册为前缀键，改变系统里单独按 LCtrl 的行为（副作用）。
///
/// # 参数里的空格
///
/// AHK 是 `StrSplit(hotkeyName, "&", " ")` —— 第三参数 `OmitChars` 已在
/// 分割时去掉空格，代码里又 `Trim` 一次（冗余但无害）。这里同样对每段 trim。
pub fn split_chain_hotkey(hotkey: &str) -> Option<ChainSpec> {
    let parts: Vec<&str> = hotkey.split('&').map(str::trim).collect();
    let head = parts.first().copied().unwrap_or("").trim();
    if head.is_empty() {
        return None;
    }

    let head_is_mod = parts.len() >= 2 && hotkey_head_has_modifier(head);

    // AHK: parts.Length >= 3 || headIsMod
    if parts.len() < 3 && !head_is_mod {
        return None;
    }

    if head_is_mod {
        // 修饰链：头段原样注册，尾部从第二段开始
        Some(ChainSpec {
            head: head.to_string(),
            remaining: parts[1..].iter().map(|s| s.trim().to_string()).collect(),
        })
    } else {
        // 纯键链：头两段合成自定义组合，尾部从第三段开始
        Some(ChainSpec {
            head: format!("{head} & {}", parts[1].trim()),
            remaining: parts[2..].iter().map(|s| s.trim().to_string()).collect(),
        })
    }
}

/// 链式等待中一次按键的处理结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChainStep {
    /// 组合前缀键按住期间的自动重复 —— 忽略，不推进也不取消。
    Ignore,
    /// 命中，序列已推进，还剩 `left` 个键。
    Advance {
        /// 剩余待按的键数。
        left: usize,
    },
    /// 全部命中，链完成 ⇒ 执行。
    Complete,
    /// 按错了 ⇒ 取消本次链。
    Mismatch,
    /// 代际号已过期（另一次菜单/链已开始）⇒ 本次输入整条忽略。
    Stale,
}

/// 链式按键的顺序匹配器。
///
/// 对应 `_ChainWait`（`Menu.ahk:105-151`）+ `_ChainOnKey`（`:157-174`）。
///
/// # 为什么是个结构体而不是三个函数
///
/// 状态有三样且必须一致：剩余键序列、前缀键、代际号。拆成散函数时，
/// 「推进后忘了检查代际」这类错误没有任何编译期提示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainMatcher {
    remaining: Vec<String>,
    /// 组合首键（小写），用于忽略按住期间的自动重复（踩坑 8）。
    prefix_key: String,
    seq: u64,
}

impl ChainMatcher {
    /// 新建。
    ///
    /// # 参数
    ///
    /// - `combo`：头部热键（[`ChainSpec::head`]），如 `j & k` 或 `<^j`
    /// - `remaining`：尾部按键序列
    /// - `seq`：本次链的代际号（取自 [`Generation::bump`]）
    ///
    /// # 前缀键的取法（`Menu.ahk:127-130`）
    ///
    /// ```text
    /// prefixKey := StrLower(Trim(StrSplit(combo, "&")[1]))
    /// if HotkeyHeadHasModifier(prefixKey)
    ///   prefixKey := StrLower(ExtractWaitKey(prefixKey))
    /// ```
    ///
    /// 即：`j & k` ⇒ `j`；`<^j` ⇒ `j`（`ExtractWaitKey` 剥掉侧别与脱字符）。
    pub fn new(combo: &str, remaining: Vec<String>, seq: u64) -> Self {
        let first = combo.split('&').next().unwrap_or("").trim();
        let prefix = if hotkey_head_has_modifier(first) {
            extract_wait_key(first)
        } else {
            first
        };
        Self {
            remaining,
            prefix_key: prefix.to_lowercase(),
            seq,
        }
    }

    /// 剩余待按的键。
    pub fn remaining(&self) -> &[String] {
        &self.remaining
    }

    /// 本次链的代际号。
    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// 是否已全部命中。
    pub fn is_complete(&self) -> bool {
        self.remaining.is_empty()
    }

    /// 处理一次按键。
    ///
    /// 对应 `_ChainOnKey`（`Menu.ahk:157-174`），判定顺序**完全一致**：
    ///
    /// 1. 代际号不符 ⇒ `Stale`（`:158-160`）
    /// 2. 等于前缀键 ⇒ `Ignore`（`:162-163`，自动重复）
    /// 3. 不等于 `remaining[0]` ⇒ `Mismatch`（`:165-168`，按错取消）
    /// 4. 推进；空了 ⇒ `Complete`（`:169-173`）
    ///
    /// 🔴 **第 1 步必须在最前**。放到后面的话，一次过期按键会先推进
    /// `remaining` 再发现代际不符 —— 状态已经脏了。
    ///
    /// 🔴 比较**大小写不敏感**：AHK 用 `StrLower` 包了两边
    /// （`:161` 与 `:165`）。`GetKeyName(vk)` 返回的键名大小写不定
    /// （大写 J 还是小写 j 取决于键），不折叠就会「按对键却判按错」。
    pub fn on_key(&mut self, pressed: &str, current_seq: u64) -> ChainStep {
        if current_seq != self.seq {
            return ChainStep::Stale;
        }

        let k = pressed.to_lowercase();

        if k == self.prefix_key {
            return ChainStep::Ignore;
        }

        // 先取副本再 remove，避免同时持有不可变与可变借用
        let front = match self.remaining.first() {
            Some(f) => f.to_lowercase(),
            None => return ChainStep::Complete,
        };
        if front != k {
            return ChainStep::Mismatch;
        }

        self.remaining.remove(0);
        if self.remaining.is_empty() {
            ChainStep::Complete
        } else {
            ChainStep::Advance {
                left: self.remaining.len(),
            }
        }
    }
}

/// 菜单代际号。
///
/// 对应 `static MenuSeq`（`Dispatch.ahk:16`）。
///
/// # 它解决什么
///
/// 淡入/淡出是**异步定时器**（每 16ms 一帧）。菜单开关时若有旧定时器还在跑，
/// 两个渐变会互相拉扯（`Menu.ahk:221-223` 原注释）。每次开关自增代际号，
/// 旧定时器发现自己过期就自杀。
///
/// # 为什么单独一个类型
///
/// `u64` 裸奔时「该自增的地方忘了自增」是静默的 —— 定时器会一直跑下去。
/// 包成类型后，取值必须走 [`Self::bump`]，读必须走 [`Self::is_current`]，
/// 至少能让 review 看见调用点。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Generation(u64);

impl Generation {
    /// 从 0 开始。
    pub fn new() -> Self {
        Self(0)
    }

    /// 自增并返回新值。对应 AHK 的 `this.MenuSeq++` 后读 `seq := this.MenuSeq`。
    ///
    /// 用 `wrapping_add` 而不是加号：debug 构建里溢出会 panic。
    /// 实际永远到不了 `u64::MAX`（每次开关自增一次），但「不可能」不该写成
    /// 「会崩」。
    pub fn bump(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(1);
        self.0
    }

    /// 当前值。
    pub fn current(self) -> u64 {
        self.0
    }

    /// 某个代际号是否仍是当前代。
    ///
    /// `false` ⇒ 持有该号的任务（淡入淡出、链式匹配）应当自杀。
    pub fn is_current(self, seq: u64) -> bool {
        self.0 == seq
    }
}

/// 一次透明度渐变的规格。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FadeSpec {
    /// 起始 alpha。🔴 这个值**不会**被本模块写进窗口 —— AHK 在
    /// `Show()` 之前单独设了 0（`Menu.ahk:55`），渐变第一帧就是
    /// `from + delta`。保持同样的语义，避免多一帧重复设置。
    pub from: i32,
    /// 目标 alpha（0 或 255）。
    pub to: i32,
    /// 代际号。
    pub seq: u64,
}

/// 渐变推进一帧的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FadeStep {
    /// 中间帧：把窗口设成这个 alpha，下一帧继续。
    Continue(i32),
    /// 终帧：把窗口设成这个 alpha，本次渐变结束 ⇒ 调用方执行关闭回调。
    Finish(i32),
    /// 被顶替 / 窗口已不存在：停止定时器。
    ///
    /// `run_done` 为 `true` 时，调用方**必须补执行关闭回调**
    /// （`hide_window`）—— 见踩坑 6 与 `Menu.ahk:246-248`。
    Abandon {
        /// 是否要补执行关闭回调。
        run_done: bool,
    },
}

/// 逐帧推进的透明度渐变。
///
/// 对应 `_Fade`（`Menu.ahk:250-282`）。
///
/// # 🔴 为什么 `Abandon` 要区分淡入淡出
///
/// 被新代际顶替时：
///
/// - **淡出**被顶替：顶替方已清空窗口引用且**不会**再隐藏 —— 被顶替者
///   不补执行就留下幽灵窗（踩坑 6）。所以 `run_done = true`。
/// - **淡入**被顶替：窗口由它的关闭方负责，补隐藏反而会提前收窗。
///   所以 `run_done = false`。
///
/// AHK 用 `alphaTo == 0` 表达这个区别（`:258`），本模块用
/// `to == FADE_MIN_ALPHA`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FadeRun {
    spec: FadeSpec,
    alpha: i32,
    delta: i32,
    done: bool,
}

impl FadeRun {
    /// 按规格新建。
    ///
    /// 增量选择与 AHK 一致（`Menu.ahk:252`）：`to > from` ⇒
    /// [`FADE_IN_DELTA`]，否则 [`FADE_OUT_DELTA`]。
    ///
    /// 🔴 `from == to` 时落到 else 分支取 -48（AHK 三元表达式的行为）。
    /// 实际不会出现（调用方只会传 0→255 / 255→0），但保持与 AHK 逐字一致。
    pub fn new(spec: FadeSpec) -> Self {
        let delta = if spec.to > spec.from {
            FADE_IN_DELTA
        } else {
            FADE_OUT_DELTA
        };
        Self {
            spec,
            alpha: spec.from,
            delta,
            done: false,
        }
    }

    /// 本次渐变的规格。
    pub fn spec(&self) -> FadeSpec {
        self.spec
    }

    /// 推进一帧。
    ///
    /// # 参数
    ///
    /// `still_current`：调用方查出来的「本次渐变仍然有效」。
    /// 判据是 `gen.is_current(spec.seq) && surface.window_alive(win)` ——
    /// 本模块不碰窗口，所以由调用方算好传进来。
    ///
    /// # 已结束后再调用
    ///
    /// 返回 `Abandon { run_done: false }`。这是防御分支：AHK 在结束时
    /// `SetTimer(step, 0)` 关掉定时器（`:255`、`:268`），正常不会再被调。
    pub fn next(&mut self, still_current: bool) -> FadeStep {
        if self.done {
            return FadeStep::Abandon { run_done: false };
        }
        if !still_current {
            self.done = true;
            return FadeStep::Abandon {
                run_done: self.spec.to == FADE_MIN_ALPHA,
            };
        }

        self.alpha = self.alpha.saturating_add(self.delta);
        let reached = if self.delta > 0 {
            self.alpha >= self.spec.to
        } else {
            self.alpha <= self.spec.to
        };

        if reached {
            self.done = true;
            FadeStep::Finish(self.spec.to)
        } else {
            FadeStep::Continue(self.alpha)
        }
    }
}

/// 菜单窗口与主热键的宿主能力。
///
/// # 为什么是 trait
///
/// 这是本模块**唯一**需要 Win32/GUI 的地方。抽成 trait 后：
///
/// - 纯逻辑测试用 mock 实现，任何平台可跑
/// - Windows 实现留在引擎侧，`kf-core` 不引入 `Win32_UI_WindowsAndMessaging`
///
/// # 实现者必须保证的事
///
/// 1. 🔴 **`initial_alpha` 必须在显示之前应用**（踩坑 3）。反了会闪
///    一下不透明 —— 用户看到「菜单先白闪再淡入」。
/// 2. 🔴 **显示不得激活窗口**。`InputTipWindow` 用
///    `+Disabled + NoActivate`（`bin/lib/core/InputTipWindow.ahk:14`、`:46`）。
///    抢走焦点，用户的下一个按键就打不进菜单了。
/// 3. **窗口创建一次、复用**。每次 `open_window` 都重建窗口会让菜单闪烁
///    并抢走 Z 序。
/// 4. **`hide_window` 要复位透明度**（`WinSetTransparent("Off")`，
///    `Menu.ahk:234`）。只隐藏不复位，下次显示会从上次的 alpha 开始。
pub trait MenuSurface {
    /// 建窗并显示，返回句柄；失败返回 `None`（对应 AHK 建窗抛异常 ⇒ 不开菜单）。
    fn open_window(&mut self, text: &str, initial_alpha: i32) -> Option<WindowId>;

    /// 设置窗口透明度（0 = 全透明，255 = 不透明）。
    fn set_alpha(&mut self, win: WindowId, alpha: i32);

    /// 隐藏窗口并复位透明度属性。
    fn hide_window(&mut self, win: WindowId);

    /// 窗口是否仍然存在（`WinExist("ahk_id " hwnd)`，`Menu.ahk:254`）。
    fn window_alive(&self, win: WindowId) -> bool;
}

/// 打开菜单：建窗 + 启动淡入。
///
/// 对应 `Menu.ahk:47-59`。
///
/// # 返回
///
/// - `None`：窗口创建失败 ⇒ 不开菜单（AHK 建窗抛异常，被 try/finally 捕获）
/// - `Some((win, fade))`：把 `fade` 喂给定时器，每 16ms 调一次
///   [`FadeRun::next`] 并 [`MenuSurface::set_alpha`]
///
/// # 🔴 代际号先自增，再建窗
///
/// AHK `this.MenuSeq++` 在 try **之前**（`:47`），所以建窗失败时
/// 代际号也已经前进了。保持同样顺序 —— 否则建窗失败留下的旧定时器不会自杀。
///
/// # 调用方还要做的事（本模块不做）
///
/// 1. 停用主热键（踩坑 1）
/// 2. 记 `was_suspended` 并置挂起（踩坑 4）
/// 3. 全部包在 try/finally 里还原（踩坑 5）
pub fn open_menu<S: MenuSurface>(
    surface: &mut S,
    layout: &MenuLayout,
    gen: &mut Generation,
) -> Option<(WindowId, FadeRun)> {
    let seq = gen.bump();
    let win = surface.open_window(layout.text(), FADE_MIN_ALPHA)?;
    Some((
        win,
        FadeRun::new(FadeSpec {
            from: FADE_MIN_ALPHA,
            to: FADE_FULL_ALPHA,
            seq,
        }),
    ))
}

/// 关闭菜单：递增代际号，启动淡出。
///
/// 对应 `_CloseMenu`（`Menu.ahk:224-240`）。
///
/// # 🔴 `from` 硬编码 255，不是「当前 alpha」
///
/// AHK 就是 `this._Fade(hwnd, 255, 0, seq, done)`（`:239`）。所以淡入中途
/// 被关闭时，窗口会从当前 alpha（比如 96）**跳**到 255 再淡出 —— 视觉上是
/// 闪亮一下。这是 AHK 的既有行为，本模块原样保留；改成「从当前 alpha 开始」
/// 会让淡出帧数从固定 6 帧变成变量，而 6 帧是调过的。
///
/// 调用方拿到 `FadeRun` 后每帧推进；收到 [`FadeStep::Finish`] 或
/// `Abandon { run_done: true }` 时执行 `surface.hide_window(win)`。
pub fn close_menu(gen: &mut Generation) -> FadeRun {
    let seq = gen.bump();
    FadeRun::new(FadeSpec {
        from: FADE_FULL_ALPHA,
        to: FADE_MIN_ALPHA,
        seq,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── 序号收集：1-9 边界 ──

    #[test]
    fn empty_entries_produce_no_menu() {
        // 没有任何 entry ⇒ 不开菜单（AHK byKey.Count == 0 时直接 return）
        let empty: Vec<MenuEntryRef<'static>> = Vec::new();
        assert_eq!(build_menu(&empty), None);
    }

    #[test]
    fn key_zero_is_dropped() {
        // 🔴 防边界写错：0 不是合法序号，绝不能变成第一项。
        //    把判断写成「k > 10」时，按 0 会静默执行第一项。
        let entries = [MenuEntryRef {
            key: 0, name: "零"
        }];
        assert_eq!(
            build_menu(&entries),
            None,
            "0 应被丢弃，一条不剩 ⇒ 不开菜单"
        );
    }

    #[test]
    fn key_ten_is_dropped() {
        // 🔴 防「k > 9 写成 k > 10」：10 是两位数，菜单上按不出来
        let entries = [MenuEntryRef {
            key: 10,
            name: "十",
        }];
        assert_eq!(build_menu(&entries), None);
    }

    #[test]
    fn negative_key_is_dropped() {
        // 配置里理论上不会出现负数，但 i32 能表达它就必须被正确拒绝
        let entries = [MenuEntryRef {
            key: -1,
            name: "负",
        }];
        assert_eq!(build_menu(&entries), None);
    }

    #[test]
    fn keys_one_and_nine_are_kept() {
        // 🔴 两个边界值本身必须保留 —— 只测「0 和 10 被丢」无法区分
        //    「边界正确」与「全部丢弃」
        let entries = [
            MenuEntryRef {
                key: 1, name: "首"
            },
            MenuEntryRef {
                key: 9, name: "尾"
            },
        ];
        let layout = build_menu(&entries).expect("1 与 9 都合法");
        assert_eq!(layout.items().to_vec(), vec![(1u8, 0usize), (9u8, 1usize)]);
        assert_eq!(layout.len(), 2);
        assert!(!layout.is_empty());
    }

    #[test]
    fn out_of_range_entries_do_not_shift_the_kept_ones() {
        // 中间夹一条非法序号，后面的合法项下标必须仍然指向**原数组位置**
        let entries = [
            MenuEntryRef {
                key: 1, name: "甲"
            },
            MenuEntryRef {
                key: 0,
                name: "非法",
            },
            MenuEntryRef {
                key: 2, name: "乙"
            },
        ];
        let layout = build_menu(&entries).expect("有两条合法");
        assert_eq!(layout.items().to_vec(), vec![(1u8, 0usize), (2u8, 2usize)]);
        assert_eq!(layout.lookup("2"), Some(2), "下标必须指向原数组第 3 项");
    }

    #[test]
    fn menu_text_has_no_trailing_newline() {
        // 对应 AHK 的 RTrim(menuText, 换行)（Menu.ahk:52）—— 末尾多一个换行会让
        // InputTipWindow 的 AutoSize 多算一行高度，底部出现空白条
        let entries = [
            MenuEntryRef {
                key: 1,
                name: "打开",
            },
            MenuEntryRef {
                key: 2,
                name: "复制",
            },
        ];
        let layout = build_menu(&entries).expect("两条合法");
        assert_eq!(layout.text(), "1. 打开\n2. 复制");
        assert!(!layout.text().ends_with('\n'), "末尾不能有换行");
    }

    #[test]
    fn duplicate_key_later_entry_wins() {
        // 🔴 钉住 AHK 的既有行为（Menu.ahk:27-28）：byKey 赋值覆盖，
        //    但 menuText 两行都追加。所以菜单显示两行同序号，按该数字执行**后者**。
        //    生成端不会产生这种数据，但「不可达」不等于「可以随便改」。
        let entries = [
            MenuEntryRef {
                key: 1, name: "先"
            },
            MenuEntryRef {
                key: 1, name: "后"
            },
        ];
        let layout = build_menu(&entries).expect("有合法项");
        assert_eq!(layout.len(), 1, "映射只有一条（后者覆盖前者）");
        assert_eq!(layout.lookup("1"), Some(1), "执行后者");
        assert_eq!(layout.text(), "1. 先\n1. 后", "文本两行都显示");
    }

    #[test]
    fn lookup_rejects_out_of_range_and_non_numeric_keys() {
        // EndKey 只可能是 1..9 或 Escape，但 lookup 必须对任何输入都有确定行为
        // —— 不能 panic，也不能把 "10" 误解析成 1
        let entries = [MenuEntryRef {
            key: 1, name: "甲"
        }];
        let layout = build_menu(&entries).expect("一条合法");
        assert_eq!(layout.lookup("1"), Some(0));
        assert_eq!(layout.lookup("0"), None);
        assert_eq!(layout.lookup("10"), None);
        assert_eq!(layout.lookup("Escape"), None);
        assert_eq!(layout.lookup(""), None);
    }

    // ── 结束原因 → 执行 / 取消 ──

    fn two_item_layout() -> MenuLayout {
        let entries = [
            MenuEntryRef {
                key: 1,
                name: "打开",
            },
            MenuEntryRef {
                key: 2,
                name: "复制",
            },
        ];
        build_menu(&entries).expect("两条合法")
    }

    #[test]
    fn end_key_one_to_nine_executes_that_entry() {
        // 序号 → 下标 的换算：按 "1" 执行 entries[0]，按 "2" 执行 entries[1]
        let layout = two_item_layout();
        assert_eq!(
            resolve_end(EndReason::EndKey, Some("1"), &layout),
            MenuOutcome::Execute(0)
        );
        assert_eq!(
            resolve_end(EndReason::EndKey, Some("2"), &layout),
            MenuOutcome::Execute(1)
        );
    }

    #[test]
    fn escape_cancels_menu() {
        // 🔴 防「Esc 被当成未映射键」和「Esc 误执行第一项」两种错。
        //    AHK 里 Esc 走 EndKey 但不在 byKey 的分支 ⇒ 取消。
        let layout = two_item_layout();
        assert_eq!(
            resolve_end(EndReason::EndKey, Some("Escape"), &layout),
            MenuOutcome::Cancelled(CancelReason::Escape)
        );
        // AHK 键名比较大小写不敏感
        assert_eq!(
            resolve_end(EndReason::EndKey, Some("escape"), &layout),
            MenuOutcome::Cancelled(CancelReason::Escape)
        );
        assert_eq!(
            resolve_end(EndReason::EndKey, Some("Esc"), &layout),
            MenuOutcome::Cancelled(CancelReason::Escape)
        );
    }

    #[test]
    fn end_key_outside_menu_is_unmapped() {
        // 按了表外的键（如 "0"）必须取消，绝不能落回第一项
        let layout = two_item_layout();
        assert_eq!(
            resolve_end(EndReason::EndKey, Some("0"), &layout),
            MenuOutcome::Cancelled(CancelReason::Unmapped)
        );
        // EndKey 但没有键名：数据不一致，按取消处理
        assert_eq!(
            resolve_end(EndReason::EndKey, None, &layout),
            MenuOutcome::Cancelled(CancelReason::Unmapped)
        );
    }

    #[test]
    fn timeout_cancels_menu() {
        let layout = two_item_layout();
        assert_eq!(
            resolve_end(EndReason::Timeout, None, &layout),
            MenuOutcome::Cancelled(CancelReason::Timeout)
        );
    }

    #[test]
    fn stopped_cancels_as_repeat_main_key() {
        // Stopped = InputHook 被外部 Stop（重复主键 / 重入）⇒ 取消
        let layout = two_item_layout();
        assert_eq!(
            resolve_end(EndReason::Stopped, None, &layout),
            MenuOutcome::Cancelled(CancelReason::RepeatMainKey)
        );
    }

    #[test]
    fn unknown_end_reason_cancels_and_never_executes() {
        // 🔴 菜单出任何异常都不能导致误执行某一条 entry
        let layout = two_item_layout();
        let out = resolve_end(EndReason::Unknown, Some("1"), &layout);
        assert_eq!(out, MenuOutcome::Cancelled(CancelReason::Unknown));
        assert!(!matches!(out, MenuOutcome::Execute(_)));
    }

    #[test]
    fn end_reason_from_ahk_strings() {
        assert_eq!(EndReason::from_ahk("EndKey"), EndReason::EndKey);
        assert_eq!(EndReason::from_ahk("Timeout"), EndReason::Timeout);
        assert_eq!(EndReason::from_ahk("Stopped"), EndReason::Stopped);
        // AHK 字符串比较默认大小写不敏感
        assert_eq!(EndReason::from_ahk("endkey"), EndReason::EndKey);
        assert_eq!(EndReason::from_ahk("Max"), EndReason::Unknown);
        assert_eq!(EndReason::from_ahk(""), EndReason::Unknown);
    }

    #[test]
    fn cancel_reason_display_is_chinese_and_non_empty() {
        // 取消原因要能直接进日志，不能是空串
        for r in [
            CancelReason::Escape,
            CancelReason::Timeout,
            CancelReason::RepeatMainKey,
            CancelReason::Unmapped,
            CancelReason::Unknown,
        ] {
            assert!(!r.to_string().is_empty());
            assert!(!r.as_str().is_empty());
        }
        assert!(CancelReason::Timeout.to_string().contains("超时"));
    }

    // ── 5 秒超时边界 ──

    #[test]
    fn timeout_boundary_4999_is_not_timed_out() {
        // 🔴 边界下方 1ms：还没超时
        assert!(!is_timed_out(4999));
    }

    #[test]
    fn timeout_boundary_5000_is_timed_out() {
        // 🔴 边界点本身算超时（InputHook 在满 5 秒那一刻返回 Timeout）
        assert!(is_timed_out(5000));
    }

    #[test]
    fn timeout_boundary_5001_is_timed_out() {
        // 🔴 边界上方 1ms：已超时。三条边界一起才能区分 >= 与 >
        assert!(is_timed_out(5001));
        assert!(!is_timed_out(0));
    }

    #[test]
    fn menu_timeout_constant_is_five_seconds() {
        // T5 = 5 秒。改成别的值会让菜单挂太久或太短，且不会有任何报错
        assert_eq!(MENU_TIMEOUT_MS, 5000);
        assert_eq!(FADE_STEP_MS, 16);
    }

    // ── 主键重复判定 ──

    fn vk_of(name: &str) -> u16 {
        crate::chord::key_name_to_vk(name)
            .map(|(vk, _)| vk)
            .expect("测试用键名必须有 vk")
    }

    #[test]
    fn extract_wait_key_strips_modifiers_and_picks_second_segment() {
        // 对应 KeymapManager.ahk:652-659
        assert_eq!(extract_wait_key(">^p"), "p");
        assert_eq!(extract_wait_key("*CapsLock"), "CapsLock");
        assert_eq!(extract_wait_key("j & k"), "k");
        assert_eq!(extract_wait_key("^!{tab}"), "{tab}");
        assert_eq!(extract_wait_key(""), "");
        assert_eq!(extract_wait_key("&"), "");
        // 🔴 花括号不在 trim 集里 —— 这是 AHK 的原样行为
        assert_eq!(extract_wait_key("{Esc}"), "{Esc}");
    }

    #[test]
    fn main_key_repeat_requires_matching_vk() {
        // 同一个 vk、修饰符满足 ⇒ 是重复主键
        let req = parse_main_key_req("^p");
        let p = vk_of("p");
        assert!(is_main_key_repeat(
            &req,
            p,
            ModState {
                ctrl: true,
                ..Default::default()
            }
        ));
        // 🔴 不同的 vk 绝不能判成重复主键 —— 否则菜单里按任意键都会关掉
        assert!(!is_main_key_repeat(
            &req,
            p.wrapping_add(1),
            ModState {
                ctrl: true,
                ..Default::default()
            }
        ));
    }

    #[test]
    fn main_key_repeat_requires_ctrl_when_hotkey_has_caret() {
        // 🔴 热键要求 Ctrl，但用户没按 Ctrl ⇒ 不是重复主键。
        //    少了这条，菜单里按一下裸 p 就会关掉菜单。
        let req = parse_main_key_req("^p");
        let p = vk_of("p");
        assert!(!is_main_key_repeat(&req, p, ModState::default()));
        assert!(is_main_key_repeat(
            &req,
            p,
            ModState {
                ctrl: true,
                ..Default::default()
            }
        ));
    }

    #[test]
    fn main_key_repeat_without_required_modifier_is_not_a_repeat() {
        // 反例对照：热键不含修饰符时，裸按就算重复主键
        let req = parse_main_key_req("*CapsLock");
        let vk = vk_of("CapsLock");
        assert!(!req.need_ctrl && !req.need_shift && !req.need_alt && !req.need_win);
        assert!(is_main_key_repeat(&req, vk, ModState::default()));
    }

    #[test]
    fn main_key_repeat_unknown_key_never_matches() {
        // 🔴 键名识别不了 ⇒ vk 为 None ⇒ 永不判成重复主键（踩坑 7）。
        //    反过来会让主键偶发失效且日志无线索。
        let req = parse_main_key_req("^notakey^");
        assert_eq!(req.vk, None);
        assert!(!is_main_key_repeat(&req, 0x41, ModState::default()));
        assert!(!is_main_key_repeat(&req, 0, ModState::default()));
    }

    #[test]
    fn parse_main_key_req_reads_modifiers_from_the_raw_string() {
        // 🔴 修饰符看原串：">^p" 的 wait_key 是 "p"（无脱字符），但 need_ctrl 必须为真
        let req = parse_main_key_req(">^p");
        assert_eq!(req.key_name, "p");
        assert!(req.need_ctrl);
        assert!(!req.need_shift);
        let req2 = parse_main_key_req("<!j");
        assert_eq!(req2.key_name, "j");
        assert!(req2.need_alt);
    }

    // ── 链式热键拆分 ──

    #[test]
    fn chain_split_three_plain_keys() {
        // "j & k & l" ⇒ 头部 "j & k"（AHK 原生两键组合），尾部 ["l"]
        let spec = split_chain_hotkey("j & k & l").expect("三键应链式");
        assert_eq!(spec.head, "j & k");
        assert_eq!(spec.remaining, vec!["l".to_string()]);
    }

    #[test]
    fn chain_split_modifier_head() {
        // "<^j & k & l" ⇒ 头部 "<^j"（普通修饰热键），尾部 ["k","l"]
        let spec = split_chain_hotkey("<^j & k & l").expect("修饰链应链式");
        assert_eq!(spec.head, "<^j");
        assert_eq!(spec.remaining, vec!["k".to_string(), "l".to_string()]);
    }

    #[test]
    fn chain_split_modifier_head_with_two_parts() {
        // "<^j & k" ⇒ 两段但头段有修饰符 ⇒ 仍要链式（AHK 原生组合不能混修饰键）
        let spec = split_chain_hotkey("<^j & k").expect("修饰链两段也要链式");
        assert_eq!(spec.head, "<^j");
        assert_eq!(spec.remaining, vec!["k".to_string()]);
    }

    #[test]
    fn two_key_combo_is_not_a_chain() {
        // "j & k" ⇒ AHK 原生自定义组合够用，不链式
        assert_eq!(split_chain_hotkey("j & k"), None);
    }

    #[test]
    fn single_hotkey_is_not_a_chain() {
        assert_eq!(split_chain_hotkey(">^p"), None);
        assert_eq!(split_chain_hotkey(""), None);
        assert_eq!(split_chain_hotkey("   "), None);
    }

    #[test]
    fn chain_split_four_keys_keeps_every_tail_key() {
        // 4 键：头部仍是两段，尾部 2 个 —— 防止「只取最后一段」的实现
        let spec = split_chain_hotkey("j & k & l & m").expect("四键应链式");
        assert_eq!(spec.head, "j & k");
        assert_eq!(spec.remaining, vec!["l".to_string(), "m".to_string()]);
    }

    #[test]
    fn hotkey_head_has_modifier_detects_all_four() {
        assert!(hotkey_head_has_modifier("<^j"));
        assert!(hotkey_head_has_modifier(">!j"));
        assert!(hotkey_head_has_modifier("<+j"));
        assert!(hotkey_head_has_modifier(">#j"));
        assert!(!hotkey_head_has_modifier("j"));
        assert!(!hotkey_head_has_modifier("CapsLock"));
    }

    // ── 链式匹配 ──

    #[test]
    fn chain_matcher_advances_and_completes() {
        // 顺序匹配：按对推进，全部命中返回 Complete
        let mut m = ChainMatcher::new("j & k", vec!["l".to_string()], 7);
        assert_eq!(m.remaining().len(), 1);
        assert_eq!(m.on_key("l", 7), ChainStep::Complete);
        assert!(m.is_complete());
        assert!(m.remaining().is_empty());
    }

    #[test]
    fn chain_matcher_two_tail_keys_advance_then_complete() {
        let mut m = ChainMatcher::new("<^j", vec!["k".to_string(), "l".to_string()], 3);
        assert_eq!(m.on_key("k", 3), ChainStep::Advance { left: 1 });
        assert!(!m.is_complete());
        assert_eq!(m.on_key("l", 3), ChainStep::Complete);
    }

    #[test]
    fn chain_matcher_mismatch_cancels() {
        // 🔴 按错任何键都取消 —— 不能「跳过」继续等
        let mut m = ChainMatcher::new("j & k", vec!["l".to_string()], 1);
        assert_eq!(m.on_key("m", 1), ChainStep::Mismatch);
        assert_eq!(m.remaining().len(), 1, "按错不能推进序列");
    }

    #[test]
    fn chain_matcher_ignores_prefix_autorepeat() {
        // 🔴 踩坑 8：按住组合首键时系统持续发 keydown，不忽略会立刻判「按错」
        let mut m = ChainMatcher::new("j & k", vec!["l".to_string()], 1);
        assert_eq!(m.on_key("j", 1), ChainStep::Ignore);
        assert_eq!(m.on_key("J", 1), ChainStep::Ignore, "大小写不敏感");
        assert_eq!(m.remaining().len(), 1);
        // 前缀键忽略后，正确的键仍然有效
        assert_eq!(m.on_key("l", 1), ChainStep::Complete);
    }

    #[test]
    fn chain_matcher_prefix_key_for_modifier_head_is_the_main_key() {
        // "<^j" 的前缀键是 "j"（ExtractWaitKey 剥掉侧别与脱字符），不是 "<^j"
        let mut m = ChainMatcher::new("<^j", vec!["k".to_string()], 1);
        assert_eq!(m.on_key("j", 1), ChainStep::Ignore);
        assert_eq!(m.on_key("<^j", 1), ChainStep::Mismatch);
    }

    #[test]
    fn chain_matcher_stale_generation_is_ignored() {
        // 🔴 代际校验必须在最前，否则过期按键会先推进序列再发现不符
        let mut m = ChainMatcher::new("j & k", vec!["l".to_string()], 5);
        assert_eq!(m.on_key("l", 4), ChainStep::Stale);
        assert_eq!(m.remaining().len(), 1, "过期按键不能推进状态");
        assert_eq!(m.on_key("l", 5), ChainStep::Complete);
    }

    #[test]
    fn chain_matcher_is_case_insensitive_on_tail_keys() {
        // GetKeyName(vk) 返回的键名大小写不定，不折叠会「按对键却判按错」
        let mut m = ChainMatcher::new("j & k", vec!["L".to_string()], 1);
        assert_eq!(m.on_key("l", 1), ChainStep::Complete);
    }

    // ── 代际号 ──

    #[test]
    fn generation_bump_invalidates_previous_seq() {
        // 🔴 这是「旧定时器自杀」的唯一机制：自增后旧号不再 current
        let mut g = Generation::new();
        assert_eq!(g.current(), 0);
        let a = g.bump();
        let b = g.bump();
        assert_eq!((a, b), (1, 2));
        assert!(!g.is_current(a), "旧代际必须失效");
        assert!(g.is_current(b));
    }

    // ── 淡入淡出 ──

    #[test]
    fn fade_in_takes_eight_steps_and_ends_at_full_alpha() {
        // 0→255，delta=32：7 次 Continue + 1 次 Finish(255)
        let mut f = FadeRun::new(FadeSpec {
            from: 0,
            to: 255,
            seq: 1,
        });
        let mut steps = Vec::new();
        loop {
            match f.next(true) {
                FadeStep::Continue(a) => steps.push(a),
                FadeStep::Finish(a) => {
                    assert_eq!(a, FADE_FULL_ALPHA, "终帧必须精确等于目标");
                    steps.push(a);
                    break;
                }
                FadeStep::Abandon { .. } => panic!("不该被顶替"),
            }
        }
        assert_eq!(steps, vec![32, 64, 96, 128, 160, 192, 224, 255]);
        assert_eq!(steps.len(), 8);
    }

    #[test]
    fn fade_out_takes_six_steps_and_ends_at_zero() {
        // 255→0，delta=-48：5 次 Continue + 1 次 Finish(0)
        let mut f = FadeRun::new(FadeSpec {
            from: 255,
            to: 0,
            seq: 1,
        });
        let mut steps = Vec::new();
        loop {
            match f.next(true) {
                FadeStep::Continue(a) => steps.push(a),
                FadeStep::Finish(a) => {
                    assert_eq!(a, FADE_MIN_ALPHA);
                    steps.push(a);
                    break;
                }
                FadeStep::Abandon { .. } => panic!("不该被顶替"),
            }
        }
        assert_eq!(steps, vec![207, 159, 111, 63, 15, 0]);
        assert_eq!(steps.len(), 6, "淡出比淡入快是有意的");
    }

    #[test]
    fn abandoned_fade_out_still_asks_for_done() {
        // 🔴 踩坑 6：淡出被新代际顶替时必须补执行关闭回调，否则留幽灵窗
        let mut f = FadeRun::new(FadeSpec {
            from: 255,
            to: 0,
            seq: 1,
        });
        assert_eq!(f.next(true), FadeStep::Continue(207));
        assert_eq!(f.next(false), FadeStep::Abandon { run_done: true });
    }

    #[test]
    fn abandoned_fade_in_does_not_ask_for_done() {
        // 淡入被顶替：窗口由它的关闭方负责，补隐藏会提前收窗
        let mut f = FadeRun::new(FadeSpec {
            from: 0,
            to: 255,
            seq: 1,
        });
        assert_eq!(f.next(false), FadeStep::Abandon { run_done: false });
    }

    #[test]
    fn fade_after_finish_does_not_repeat_done() {
        // 防御：结束时 AHK 已 SetTimer(step, 0)，再被调不能重复执行回调
        let mut f = FadeRun::new(FadeSpec {
            from: 0,
            to: 255,
            seq: 1,
        });
        while let FadeStep::Continue(_) = f.next(true) {}
        assert_eq!(f.next(true), FadeStep::Abandon { run_done: false });
    }

    #[test]
    fn fade_delta_is_asymmetric_by_design() {
        // 淡入 32 / 淡出 -48，不是对称值
        assert_eq!(FADE_IN_DELTA, 32);
        assert_eq!(FADE_OUT_DELTA, -48);
        let fin = FadeRun::new(FadeSpec {
            from: 0,
            to: 255,
            seq: 1,
        });
        let fout = FadeRun::new(FadeSpec {
            from: 255,
            to: 0,
            seq: 1,
        });
        assert!(fin.spec().to > fin.spec().from);
        assert!(fout.spec().to < fout.spec().from);
    }

    // ── 菜单窗参数 ──

    #[test]
    fn menu_tip_params_differ_from_the_default_tip_window() {
        // 🔴 菜单用的是 12/6/4/12/8（Menu.ahk:52），不是 InputTipWindow 的默认
        //    12/2/2/9/7。直接复用默认值 → 菜单窗窄一圈、贴鼠标更近，
        //    视觉明显不同但不会报错。
        let p = MENU_TIP_PARAMS;
        assert_eq!(p.font_size, 12);
        assert_eq!(p.margin_x, 6);
        assert_eq!(p.margin_y, 4);
        assert_eq!(p.offset_x, 12);
        assert_eq!(p.offset_y, 8);
        // 与提示窗默认值必须不同（防「顺手改成一样」）
        assert_ne!(p.margin_x, 2);
        assert_ne!(p.offset_x, 9);
    }

    // ── MenuSurface 编排 ──

    /// 记录收到的调用，供断言使用。
    #[derive(Default)]
    struct MockSurface {
        next_win: u64,
        opened: Vec<(WindowId, String, i32)>,
        alphas: Vec<(WindowId, i32)>,
        hidden: Vec<WindowId>,
        alive: bool,
        fail_open: bool,
    }

    impl MenuSurface for MockSurface {
        fn open_window(&mut self, text: &str, initial_alpha: i32) -> Option<WindowId> {
            if self.fail_open {
                return None;
            }
            self.next_win += 1;
            let win = self.next_win;
            self.opened.push((win, text.to_string(), initial_alpha));
            self.alive = true;
            Some(win)
        }

        fn set_alpha(&mut self, win: WindowId, alpha: i32) {
            self.alphas.push((win, alpha));
        }

        fn hide_window(&mut self, win: WindowId) {
            self.hidden.push(win);
            self.alive = false;
        }

        fn window_alive(&self, _win: WindowId) -> bool {
            self.alive
        }
    }

    #[test]
    fn open_menu_applies_initial_alpha_zero_before_show() {
        // 🔴 踩坑 3：必须先把窗口置全透明再显示，否则淡入前会闪一下不透明
        let layout = two_item_layout();
        let mut surface = MockSurface::default();
        let mut gen = Generation::new();

        let (win, fade) = open_menu(&mut surface, &layout, &mut gen).expect("窗口应创建");
        assert_eq!(surface.opened.len(), 1);
        assert_eq!(surface.opened[0].0, win);
        assert_eq!(
            surface.opened[0].1,
            layout.text(),
            "窗口拿到的是渲染好的文本"
        );
        assert_eq!(
            surface.opened[0].2, FADE_MIN_ALPHA,
            "initial_alpha 必须是 0"
        );
        assert_eq!(fade.spec().from, 0);
        assert_eq!(fade.spec().to, FADE_FULL_ALPHA);
        assert!(gen.is_current(fade.spec().seq));
    }

    #[test]
    fn open_menu_bumps_generation_even_when_window_creation_fails() {
        // 🔴 AHK 的 MenuSeq++ 在 try 之前（:47）—— 建窗失败时代际号也已前进，
        //    否则失败留下的旧定时器不会自杀
        let layout = two_item_layout();
        let mut surface = MockSurface {
            fail_open: true,
            ..Default::default()
        };
        let mut gen = Generation::new();

        assert_eq!(open_menu(&mut surface, &layout, &mut gen), None);
        assert_eq!(gen.current(), 1, "建窗失败也要自增代际号");
        assert!(surface.opened.is_empty());
    }

    #[test]
    fn full_menu_lifecycle_executes_second_entry() {
        // 端到端：开菜单 → 淡入跑完 → 按 2 → 淡出跑完 → 隐藏
        let layout = two_item_layout();
        let mut surface = MockSurface::default();
        let mut gen = Generation::new();

        let (win, mut fade) = open_menu(&mut surface, &layout, &mut gen).expect("窗口应创建");

        // 淡入
        let seq = fade.spec().seq;
        loop {
            match fade.next(gen.is_current(seq) && surface.window_alive(win)) {
                FadeStep::Continue(a) => surface.set_alpha(win, a),
                FadeStep::Finish(a) => {
                    surface.set_alpha(win, a);
                    break;
                }
                FadeStep::Abandon { .. } => panic!("不该被顶替"),
            }
        }
        assert_eq!(surface.alphas.last(), Some(&(win, FADE_FULL_ALPHA)));

        // 按 2 ⇒ 执行 entries[1]
        assert_eq!(
            resolve_end(EndReason::EndKey, Some("2"), &layout),
            MenuOutcome::Execute(1)
        );

        // 淡出
        let mut fade = close_menu(&mut gen);
        let seq = fade.spec().seq;
        loop {
            match fade.next(gen.is_current(seq) && surface.window_alive(win)) {
                FadeStep::Continue(a) => surface.set_alpha(win, a),
                FadeStep::Finish(a) => {
                    surface.set_alpha(win, a);
                    surface.hide_window(win);
                    break;
                }
                FadeStep::Abandon { run_done } => {
                    if run_done {
                        surface.hide_window(win);
                    }
                    break;
                }
            }
        }
        assert_eq!(surface.hidden, vec![win], "淡出结束后必须隐藏窗口");
        assert!(!surface.alive);
    }

    #[test]
    fn second_close_supersedes_the_first_fade() {
        // 🔴 踩坑 6 的完整场景：连按两次主键 ⇒ 两次 close_menu。
        //    第一次的淡出必须 Abandon{run_done:true} 并补隐藏，否则幽灵窗。
        let layout = two_item_layout();
        let mut surface = MockSurface::default();
        let mut gen = Generation::new();
        let (win, _fade_in) = open_menu(&mut surface, &layout, &mut gen).expect("窗口应创建");

        let mut first = close_menu(&mut gen);
        let first_seq = first.spec().seq;
        // 第一次推进一帧
        assert!(matches!(
            first.next(gen.is_current(first_seq)),
            FadeStep::Continue(_)
        ));
        // 第二次关闭：代际号前进，第一次的号失效
        let _second = close_menu(&mut gen);
        assert_eq!(
            first.next(gen.is_current(first_seq) && surface.window_alive(win)),
            FadeStep::Abandon { run_done: true },
            "被顶替的淡出必须要求补执行关闭回调"
        );
    }

    #[test]
    fn escape_during_menu_closes_the_window_without_executing() {
        // 🔴 端到端防回归：Esc 全程走完菜单生命周期后，窗口关闭且没有执行意图
        let layout = two_item_layout();
        let mut surface = MockSurface::default();
        let mut gen = Generation::new();
        let (win, _fade) = open_menu(&mut surface, &layout, &mut gen).expect("窗口应创建");

        let outcome = resolve_end(EndReason::EndKey, Some("Escape"), &layout);
        assert_eq!(
            outcome,
            MenuOutcome::Cancelled(CancelReason::Escape),
            "Esc 必须取消"
        );

        let mut fade = close_menu(&mut gen);
        let seq = fade.spec().seq;
        loop {
            match fade.next(gen.is_current(seq) && surface.window_alive(win)) {
                FadeStep::Continue(a) => surface.set_alpha(win, a),
                FadeStep::Finish(a) => {
                    surface.set_alpha(win, a);
                    surface.hide_window(win);
                    break;
                }
                FadeStep::Abandon { run_done } => {
                    if run_done {
                        surface.hide_window(win);
                    }
                    break;
                }
            }
        }
        assert_eq!(surface.hidden, vec![win]);
    }
}
