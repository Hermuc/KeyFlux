//! 热键表 + 模式栈 + 非阻塞单击判定。
//!
//! 解决两个真实架构缺陷：
//!
//! 缺陷 1：AHK 的 KeyWait 是**阻塞**的（KeymapManager.ahk:338 `KeyWait(this.WaitKey)`）。
//!   在低级键盘钩子回调里阻塞 = 卡死全系统键盘。必须改成事件驱动状态机。
//!
//! 缺陷 2：AHK 的模式切换是 O(n)（KeymapManager.ahk:379-392 遍历 M 全部热键 On/Off）。
//!   Rust 只需切换一个「当前模式表指针」，O(1)。

use std::collections::HashMap;

// ═══════════════ 缺陷 2：O(1) 热键表 ═══════════════

/// 把配置里的热键名（如 `"RShift"` / `"*CapsLock"` / `"^j"`）解析成
/// `(vk, Binding)`，供注册进全局表。
///
/// # 与 `BindingPlan` 的关系
///
/// `BindingPlan` 解析的是**模式内子热键**（配置里的 `key` 字段，形如 `"f"`）。
/// 本函数解析的是**主热键**（引导键 / `selectedAction.hotkey`），语法更宽：
/// 允许修饰符前缀、允许 `*` 通配。
///
/// # 语法（对照 AHK）
///
/// | 前缀 | 含义 |
/// |---|---|
/// | `*` | 通配：无论修饰符状态都触发（AHK 的 `*`） |
/// | `^` | 需要 Ctrl |
/// | `!` | 需要 Alt |
/// | `+` | 需要 Shift |
/// | `#` | 需要 Win |
///
/// 前缀可以组合，顺序任意（AHK 允许 `^!a` 与 `!^a`）。
///
/// # 🔴 `RShift` 这种「修饰键本身当热键」的情形
///
/// `RShift` 是键名，不是前缀。按下它时 `Mods.shift` 会是 `true`，
/// 而 `Binding.require_shift` 为 `false` —— 两者不匹配会导致**永远不触发**。
///
/// 所以这里对「修饰键自身」自动置 `wildcard = true`，与 AHK 的
/// `*RShift` 行为一致（AHK 对单修饰键热键内部就是这么处理的）。
pub fn parse_hotkey_name(name: &str) -> Option<(u16, Binding)> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }

    let mut wildcard = false;
    let mut require_ctrl = false;
    let mut require_alt = false;
    let mut require_shift = false;
    let mut require_win = false;

    // 逐个剥离修饰符前缀。`*` 不是修饰符，是通配标记。
    let mut rest = trimmed;
    loop {
        let c = rest.chars().next()?;
        match c {
            '*' => wildcard = true,
            '^' => require_ctrl = true,
            '!' => require_alt = true,
            '+' => require_shift = true,
            '#' => require_win = true,
            _ => break,
        }
        rest = &rest[1..];
    }
    if rest.is_empty() {
        return None;
    }

    let vk = crate::chord::key_name_to_vk_pub(rest)?;

    // 修饰键自身当热键时，它按下时必然带对应修饰状态。
    // 不置 wildcard 会让 require_* 全为 false 的 Binding 永远匹配不上。
    const MODIFIER_VKS: [u16; 10] = [
        0xA0, 0xA1, // LShift / RShift
        0xA2, 0xA3, // LCtrl / RCtrl
        0xA4, 0xA5, // LAlt / RAlt
        0x5B, 0x5C, // LWin / RWin
        0x10, 0x11, // 通用 Shift / Ctrl
    ];
    if MODIFIER_VKS.contains(&vk) {
        wildcard = true;
    }

    Some((
        vk,
        Binding {
            action_id: SELECTED_ACTION_ACTION_ID.to_string(),
            wildcard,
            require_shift,
            require_ctrl,
            require_alt,
            require_win,
            // 「选中动作」是特殊热键，不参与窗口守卫（HK-07）。
            guard: Default::default(),
        },
    ))
}

/// 选中动作在热键表里使用的 action_id。
///
/// 与 `kf-engine` 的 `SELECTED_ACTION_ID` 必须是同一个串 —— 钩子发出它，
/// `run_action_by_id` 认出它。定义在这里是因为 `parse_hotkey_name` 要写进
/// `Binding.action_id`，而 `kf-core` 不能依赖 `kf-engine`。
pub const SELECTED_ACTION_ACTION_ID: &str = "@selected-action";

/// 单个按键绑定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    pub action_id: String,
    /// 对应 AHK 热键前缀 `*`：无论修饰符是否按下都触发。
    ///
    /// 🔴 实测生产配置里**所有引导键都是 `*` 开头**（`*CapsLock`/`*f`/`*j`/`*3`/`*;`/`*.`）。
    /// 若缺少此字段，按 Shift 时这些热键会全部失效。
    pub wildcard: bool,
    pub require_shift: bool,
    pub require_ctrl: bool,
    pub require_alt: bool,
    pub require_win: bool,
    /// 窗口守卫（HK-07）。
    ///
    /// # 为什么放在 `Binding` 而不是动作层
    ///
    /// AHK 的守卫是**热键级**的（`KeymapManager.ahk:184-190` 的 `conditionMap`
    /// 挂在 `ActionList` 上，而 `ActionList` 属于一条热键）。
    /// 放到动作层会变成「执行了才发现条件不满足」—— 动作已经开始跑了。
    ///
    /// 绝大多数绑定是 `HotkeyGuard::none()`（生产配置 259 条全无守卫），
    /// 判定成本是一次 `is_unguarded()` 的枚举比较，可忽略。
    pub guard: crate::hotkeyguard::HotkeyGuard,
}

/// 一个模式的热键表。
///
/// 关键设计：用 `[Option<Box<[Binding]>>; 256]` 直接按 vk 索引，
/// 而非 HashMap —— 钩子回调是热路径，每次按键都走，要避开哈希计算。
/// 实测参考：256 项指针数组 = 2KB，可全部驻留 L1。
pub struct ModeTable {
    by_vk: Box<[Option<Box<[Binding]>>; 256]>,
    /// 模式内按到未绑定的键时，是否退出模式并把该键透传。
    ///
    /// 只有**鼠标模式**为 true（`KeymapManager.ahk:623-640` 的
    /// `TaskSwitchKeymap` 同款语义：鼠标模式下按任意键退出鼠标模式）。
    ///
    /// 🔴 CapsLock 等普通模式必须为 false —— 否则误触一个未绑定的键
    /// 就会退出模式，用户会觉得「按了没反应还退出了」。
    pub exit_and_forward: bool,
}

impl ModeTable {
    pub fn new() -> Self {
        // Box::new([const { None }; 256]) 需 Rust 1.79+；用 Vec 转换保持兼容
        let v: Vec<Option<Box<[Binding]>>> = (0..256).map(|_| None).collect();
        let arr: Box<[Option<Box<[Binding]>>; 256]> = v.into_boxed_slice().try_into().unwrap();
        Self {
            by_vk: arr,
            exit_and_forward: false,
        }
    }

    pub fn insert(&mut self, vk: u16, b: Binding) {
        if vk > 255 {
            return;
        } // 越界静默忽略，对应 AHK「无效热键跳过」
        let slot = &mut self.by_vk[vk as usize];
        match slot {
            Some(list) => {
                let mut v: Vec<Binding> = list.to_vec();
                v.push(b);
                *slot = Some(v.into_boxed_slice());
            }
            None => {
                *slot = Some(vec![b].into_boxed_slice());
            }
        }
    }

    /// 查表：一次数组索引 + 少量比较。
    ///
    /// # HK-07：按窗口守卫筛选
    ///
    /// `allows` 决定一条绑定的守卫是否放行。传 `|_| true` 即「不看守卫」
    /// （等于旧行为，供不关心窗口的调用方使用）。
    ///
    /// # 🔴 语义照抄 AHK `ActionList.Run()`（`KeymapManager.ahk:192-210`）
    ///
    /// AHK 遍历同一键的所有动作，**取第一个条件命中的**执行（`break`），
    /// 且 `conditionType == 0` 的那条只作兜底（记住但不 break）。
    ///
    /// 所以这里的顺序是「先找精确修饰符 + 守卫通过的，再找通配修饰符 + 守卫通过的」，
    /// 而不是「先按修饰符挑一个，再看守卫」——
    /// 后者会在守卫不通过时直接返回 None，即使后面还有一条守卫能通过的。
    pub fn lookup_with(
        &self,
        vk: u16,
        mods: Mods,
        allows: impl Fn(&Binding) -> bool,
    ) -> Option<&Binding> {
        if vk > 255 {
            return None;
        }
        let list = self.by_vk[vk as usize].as_ref()?;
        // 优先级：精确修饰符匹配 > 通配（`*`）匹配。
        // 例：`^a` 与 `*a` 共存时，按 Ctrl+A 命中 `^a`，单独按 A 命中 `*a`。
        list.iter()
            .find(|b| !b.wildcard && b.matches_exactly(mods) && allows(b))
            .or_else(|| list.iter().find(|b| b.wildcard && allows(b)))
    }

    /// 查表（不看窗口守卫）。
    pub fn lookup(&self, vk: u16, mods: Mods) -> Option<&Binding> {
        self.lookup_with(vk, mods, |_| true)
    }
}

impl Binding {
    /// 修饰符是否精确匹配（不含通配语义）。
    fn matches_exactly(&self, mods: Mods) -> bool {
        self.require_shift == mods.shift
            && self.require_ctrl == mods.ctrl
            && self.require_alt == mods.alt
            && self.require_win == mods.win
    }
}

impl Default for ModeTable {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Mods {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub win: bool,
}

impl Mods {
    /// 是否按住了任何修饰键。
    pub fn has_any(&self) -> bool {
        self.ctrl || self.alt || self.shift || self.win
    }
}

/// 模式注册表：持有所有模式表，切换只改 current 索引 —— O(1)。
pub struct ModeRegistry {
    tables: Vec<ModeTable>,
    current: usize,
    /// 模式栈（用于嵌套模式返回），存的是 tables 的下标
    stack: Vec<usize>,
}

impl ModeRegistry {
    pub fn new() -> Self {
        Self {
            tables: vec![ModeTable::new()],
            current: 0,
            stack: vec![0],
        }
    }

    pub fn add_mode(&mut self) -> usize {
        self.tables.push(ModeTable::new());
        self.tables.len() - 1
    }

    pub fn table_mut(&mut self, idx: usize) -> &mut ModeTable {
        &mut self.tables[idx]
    }

    /// 进入模式：只 push 一个下标。O(1)。
    /// 对比 AHK：KeymapManager.ahk:379-392 要遍历该模式全部热键逐个 Hotkey(..., "On")。
    pub fn enter(&mut self, idx: usize) {
        self.stack.push(idx);
        self.current = idx;
    }

    /// 退出模式：弹栈。O(1)。
    pub fn exit(&mut self) -> Option<usize> {
        if self.stack.len() <= 1 {
            return None;
        }
        let left = self.stack.pop().unwrap();
        self.current = *self.stack.last().unwrap();
        Some(left)
    }

    /// 查键：**先查当前模式，未命中再回退到全局表**。
    ///
    /// # 🔴 回退到全局表是必须的（Round 71 修）
    ///
    /// `KeymapManager.ahk:81` 进模式只调 `keymap.Enable(parent)` —— 开的是**该模式
    /// 自己的**热键；`:91` 出模式只 `keymap.Disable()`。
    /// `GlobalKeymap` 的热键**从未被 Disable**，所以整个会话期间一直有效。
    ///
    /// 原实现只查 `self.current`，进模式后全局热键全部失效。
    /// 生产配置里 `selectedAction.hotkey = "RShift"` 注册在全局表 ⇒
    /// **按 CapsLock 进模式后，RShift 选中动作就失灵了**。
    ///
    /// # 优先级：模式覆盖全局
    ///
    /// 先查当前表，命中即返回。这样模式内可以重绑同一个键覆盖全局行为，
    /// 与 AHK 的 HotIf 优先级一致（更具体的上下文优先）。
    ///
    /// # 为什么 `current == 0` 时不查两次
    ///
    /// 那是全局表本身，查一次就够了。
    pub fn lookup(&self, vk: u16, mods: Mods) -> Option<&Binding> {
        self.lookup_with(vk, mods, |_| true)
    }

    /// 带窗口守卫筛选的查表（HK-07）。
    ///
    /// `allows` 的语义与 [`ModeTable::lookup_with`] 相同：
    /// 它在修饰符匹配之后、返回之前执行，所以守卫不通过的绑定
    /// 不会挡住同一 vk 上后面那条守卫能通过的。
    pub fn lookup_with(
        &self,
        vk: u16,
        mods: Mods,
        allows: impl Fn(&Binding) -> bool,
    ) -> Option<&Binding> {
        let hit = self.tables[self.current].lookup_with(vk, mods, &allows);
        if hit.is_some() || self.current == 0 {
            return hit;
        }
        self.tables[0].lookup_with(vk, mods, allows)
    }

    /// 当前模式是否「未命中就退出并透传」。
    ///
    /// 只有鼠标模式为 true，见 [`ModeTable::exit_and_forward`]。
    pub fn current_exit_and_forward(&self) -> bool {
        self.tables[self.current].exit_and_forward
    }

    /// 设置某个模式的「未命中就退出并透传」标志。
    /// 读某个模式的标志（供测试与装配用）。
    pub fn tables_is_exit_and_forward(&self, idx: usize) -> bool {
        self.tables[idx].exit_and_forward
    }

    pub fn set_exit_and_forward(&mut self, idx: usize, on: bool) {
        self.tables[idx].exit_and_forward = on;
    }

    pub fn depth(&self) -> usize {
        self.stack.len()
    }

    /// 已注册的模式表总数（含初始的全局表）。
    ///
    /// 与 [`Self::depth`] 的区别：`depth` 是**栈深度**（当前嵌套了几层），
    /// `table_count` 是**表数量**（一共建了几个模式）。混用会导致日志误导。
    pub fn table_count(&self) -> usize {
        self.tables.len()
    }

    /// 当前生效的表下标（0 = 全局表）。
    ///
    /// # 与 [`Self::depth`] 的区别
    ///
    /// `depth` 是**栈深度**，本函数是**当前表在 `tables` 里的下标**。
    /// 两者不相等：先 enter(2) 再 exit()，depth 回到 1，current 也回到 0；
    /// 但如果 enter(2) 后 enter(3)，depth 是 3，current 是 3 —— 纯属巧合。
    ///
    /// 日志显示模式名要用**下标**（`mode_names` 按下标索引）。
    pub fn current_index(&self) -> usize {
        self.current
    }

    /// 把状态机输出应用到模式栈。
    ///
    /// 返回值描述**实际发生了什么**，调用方可据此记日志或断言。
    ///
    /// 🔴 关键：`ExitMode` 携带的 `mode` 是**期望退出**的模式。若栈顶不是它，
    /// 说明状态机与栈已失步（例如漏了一次 Enter）。此时仍然弹栈以免卡死，
    /// 但通过 [`StackChange::Exited`] 的 `expected != actual` 暴露出来，
    /// 而不是静默地把错误的模式弹掉。
    pub fn apply(&mut self, outcome: KeyOutcome) -> StackChange {
        match outcome {
            KeyOutcome::EnterMode { mode } => {
                // enter 对「已锁定模式」会返回 Err，此处模式栈没有锁定概念，
                // 但保留返回值以便将来接入锁定时不丢信息。
                self.enter(mode);
                StackChange::Entered(mode)
            }
            KeyOutcome::ExitMode { mode, single_press } => {
                let actual = self.exit();
                StackChange::Exited {
                    expected: mode,
                    actual,
                    single_press,
                }
            }
            _ => StackChange::None,
        }
    }
}

/// [`ModeRegistry::apply`] 的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StackChange {
    /// 没有改变栈
    None,
    /// 进入了某个模式
    Entered(usize),
    /// 退出了某个模式。`expected` 是状态机想要的，`actual` 是栈顶真实弹出的。
    /// 两者不等 = 失步，调用方应告警。
    Exited {
        expected: usize,
        actual: Option<usize>,
        single_press: bool,
    },
}

impl StackChange {
    /// 是否发生了「期望与实际不一致」的失步。
    pub fn is_desync(&self) -> bool {
        matches!(self, StackChange::Exited { expected, actual, .. } if *actual != Some(*expected))
    }
}

impl Default for ModeRegistry {
    fn default() -> Self {
        Self::new()
    }
}

// ═══════════════ 缺陷 1：非阻塞按键状态机 ═══════════════

/// 一次引导键会话的状态。
///
/// AHK 版（KeymapManager.ahk:335-343）：
///   KeyWait(this.WaitKey)                                    ← 阻塞
///   if (A_PriorKey = this.WaitKey && A_TickCount - startTick < 450)
///       this.SinglePressAction.Run()
///
/// Rust 版：拆成三个事件，全部非阻塞。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionState {
    /// 无会话
    Idle,
    /// 引导键已按下，等待释放。start_ms 用于 450ms 单击判定。
    AwaitRelease {
        leader_vk: u16,
        /// 已进入的模式。退出时用它回到正确的位置。
        mode: usize,
        start_ms: u64,
        other_key_pressed: bool,
        /// 🔴 延迟进模式的截止时刻（`Some` = 仍在 delay 窗口内，尚未进模式）。
        ///
        /// 对应 AHK `KeymapManager.ahk:46-67` 的 `_handleDelay`：
        /// 引导键按下后等 `delay` 毫秒；窗口内松开或按别的键就取消进模式。
        pending_until: Option<u64>,
    },
}

/// 钩子事件（由平台层翻译 Win32 消息得到）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyEvent {
    Down { vk: u16, at_ms: u64 },
    Up { vk: u16, at_ms: u64 },
}

impl KeyEvent {
    /// 事件的时刻（毫秒）。
    pub fn at_ms(&self) -> u64 {
        match self {
            Self::Down { at_ms, .. } | Self::Up { at_ms, .. } => *at_ms,
        }
    }
}

/// 状态机输出。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyOutcome {
    /// 放行给下层（默认）
    PassThrough,
    /// 吞掉（结束键）
    Swallow,
    /// 退出模式回到父模式。
    ///
    /// `single_press` = 本次释放同时满足「单击」判定（对应 AHK 的 SinglePressAction.Run）。
    /// 🔴 曾有的 bug：状态机只返回 SinglePress/PassThrough 而**永不返回退出信号**，
    ///    导致模式进去就出不来（AHK 的 Wait 返回后必然出栈，见 KeymapManager.ahk:89-95）。
    ExitMode { mode: usize, single_press: bool },
    /// 触发模式进入
    EnterMode { mode: usize },
    /// 🔴 吞掉本事件，并**补发**一个按键（delay 窗口取消进模式时用）。
    ///
    /// 对应 AHK `_handleDelay` 的 `Send("{blind}{" WaitKey "}")`：
    /// 引导键在窗口内被吞了，取消进模式后必须补发出去，
    /// 否则用户点一下 `f` 什么也得不到。
    SwallowAndReplay { vk: u16 },
    /// 🔴 放行本事件，并**补发**一个按键（delay 窗口内来了别的键）。
    ///
    /// 典型路径：用户打 `fo` ⇒ `f` 的 Down 已吞，`o` 到达时
    /// 放行 `o` 并补发 `f`，前台依次收到 `f` `o`。
    PassAndReplay { vk: u16 },
}

/// 450ms 单击判定阈值。来源：KeymapManager.ahk:339。
pub const SINGLE_PRESS_MS: u64 = 450;

pub struct LeaderMachine {
    pub state: SessionState,
    /// 引导键 → 模式表下标
    leader_bindings: HashMap<u16, (usize, u64, bool)>,
    /// 🔴 最近被 delay 窗口取消的引导键（vk, 取消时刻）。
    ///
    /// AHK 的 `_handleDelay` 取消后，后续重复事件直接放行（`KeyWait` 只等物理松开）。
    /// 而 Rust 版若每次都重新挂起，会造成模式快速进出 + 重复注入 ——
    /// 用户实测「电脑卡顿、磁盘占用高」。
    ///
    /// 用这个标记区分「取消后的重复」与「新的按下」：
    /// 同一键在取消后短时间内再次按下，直接放行，不重新挂起。
    cancelled_leader: Option<(u16, u64)>,
}

impl LeaderMachine {
    pub fn new() -> Self {
        Self {
            state: SessionState::Idle,
            leader_bindings: HashMap::new(),
            cancelled_leader: None,
        }
    }

    /// 该虚拟键码是否是引导键。
    pub fn is_leader(&self, vk: u16) -> bool {
        self.leader_bindings.contains_key(&vk)
    }

    /// 绑定引导键，无延迟。`wildcard = true` 表示任意修饰符都命中（AHK 的 `*f`）。
    pub fn bind_leader(&mut self, vk: u16, mode: usize) {
        self.bind_leader_with_wildcard(vk, mode, 0, true);
    }

    /// 绑定引导键，指定延迟。`wildcard` 见 [`bind_leader`]。
    pub fn bind_leader_with_delay(&mut self, vk: u16, mode: usize, delay_ms: u64) {
        self.bind_leader_with_wildcard(vk, mode, delay_ms, true);
    }

    /// 绑定引导键，指定延迟与是否通配修饰符。
    ///
    /// `wildcard = true`：任意修饰符都命中（AHK 的 `*f`）。
    /// `wildcard = false`：只匹配无修饰符（AHK 的裸 `f`）。
    pub fn bind_leader_with_wildcard(
        &mut self,
        vk: u16,
        mode: usize,
        delay_ms: u64,
        wildcard: bool,
    ) {
        self.leader_bindings.insert(vk, (mode, delay_ms, wildcard));
    }

    /// 绑定引导键，并指定进入模式的延迟（毫秒）。
    ///
    /// `delay = 0` 与 [`bind_leader`] 完全等价。
    /// `delay > 0` 时按下先挂起，见 [`SessionState::AwaitRelease::pending_until`]。
    /// 处理一个按键事件。**绝不阻塞**。
    ///
    /// # delay 语义（对齐 AHK `KeymapManager.ahk:46-67` 的 `_handleDelay`）
    ///
    /// 引导键配了 `delay > 0` 时，按下**先吞掉**，进入窗口期：
    ///
    /// | 窗口内发生 | 结果 |
    /// |---|---|
    /// | 松开引导键 | 取消进模式，补发这一击（`SwallowAndReplay`） |
    /// | 按了别的键 | 取消进模式，放行该键 + 补发引导键（`PassAndReplay`） |
    /// | 什么也没发生，到期 | 进模式（`EnterMode`，由 `on_tick` 产出） |
    ///
    /// 🔴 **Down 必须被吞**：放行会让用户先看到一个 f 再进模式。
    /// 🔴 **取消时必须补发**：引导键的 Down 已被吞，不补发就等于丢键。
    pub fn on_event(&mut self, ev: KeyEvent) -> KeyOutcome {
        match (self.state.clone(), ev) {
            // 引导键按下
            (SessionState::Idle, KeyEvent::Down { vk, at_ms }) => {
                // 🔴 若这是「刚被取消的引导键」的重复，直接放行（AHK 的 KeyWait 行为）。
                //
                //    AHK 取消进模式后只等物理松开，重复事件不再触发任何逻辑。
                //    没有这段，每次重复都会重新挂起，造成模式快速进出 + 重复注入。
                // 🔴 若这个键刚被取消（长按期间），直接放行，**不再重新挂起**。
                //
                //    AHK 的 `KeyWait` 在整个按住期间只等物理松开，重复事件不再触发任何逻辑。
                //    所以标记必须持续到**物理松开**，而不是 200ms。
                //
                //    此前用 200ms 窗口：窗口一过标记清除，后续重复又挂起，tick 到期进模式 ——
                //    用户实测「依旧可以长按 F」。
                // 🔴 若这个键刚被取消，直接放行（AHK 的 KeyWait 行为）。
                //
                //    AHK 取消后只等物理松开，重复事件不再触发任何逻辑。
                //    标记持续到「超时」而非「Up」，因为取消后的 Up 也会清除标记，
                //    导致无法区分「取消后的重复」与「新的按下」。
                //    窗口取 500ms：覆盖正常人按住一个键的时长（重复周期 33ms × 15）。
                if let Some((cancelled_vk, cancelled_at)) = self.cancelled_leader {
                    if cancelled_vk == vk && at_ms.saturating_sub(cancelled_at) < 500 {
                        return KeyOutcome::PassThrough;
                    }
                    if at_ms.saturating_sub(cancelled_at) >= 500 {
                        self.cancelled_leader = None;
                    }
                }
                match self.leader_bindings.get(&vk).copied() {
                    Some((mode, delay_ms, _wildcard)) => {
                        if delay_ms == 0 {
                            self.state = SessionState::AwaitRelease {
                                leader_vk: vk,
                                mode,
                                start_ms: at_ms,
                                other_key_pressed: false,
                                pending_until: None,
                            };
                            KeyOutcome::EnterMode { mode }
                        } else {
                            self.state = SessionState::AwaitRelease {
                                leader_vk: vk,
                                mode,
                                start_ms: at_ms,
                                other_key_pressed: false,
                                pending_until: Some(at_ms.saturating_add(delay_ms)),
                            };
                            // 🔴 吞掉：AHK 的 InputHook 期间引导键不落到前台。
                            KeyOutcome::Swallow
                        }
                    }
                    None => KeyOutcome::PassThrough,
                }
            }
            // 等待期间按了别的键
            (
                SessionState::AwaitRelease {
                    leader_vk,
                    mode,
                    start_ms,
                    pending_until,
                    ..
                },
                KeyEvent::Down { vk, .. },
            ) if vk != leader_vk => {
                if pending_until.is_some() {
                    // 🔴 delay 窗口内 ⇒ 用户在正常打字，引导键只是恰好同键。
                    //    取消进模式：放行当前键 + 补发引导键。
                    //    对应 AHK `Send("{blind}{" WaitKey "}{" EndKey "}")`。
                    self.state = SessionState::Idle;
                    return KeyOutcome::PassAndReplay { vk: leader_vk };
                }
                self.state = SessionState::AwaitRelease {
                    leader_vk,
                    mode,
                    start_ms,
                    other_key_pressed: true,
                    pending_until,
                };
                KeyOutcome::PassThrough
            }
            // 🔴 等待期间**重复**按了引导键（Windows 的按键重复）
            //
            // 按住 F 时系统每 ~33ms 发一次 `Down`。AHK 的 `InputHook` 把
            // 「所有键」都设为 EndKey（`KeymapManager.ahk:49`），重复事件一到就
            // `EndReason != Timeout` → 取消进模式 → 补发。所以 AHK 版**长按 F 不进模式**。
            //
            // 对齐这个行为：重复事件也取消进模式并补发。
            (
                SessionState::AwaitRelease {
                    leader_vk,
                    pending_until: Some(_),
                    ..
                },
                KeyEvent::Down { vk, .. },
            ) if vk == leader_vk => {
                self.state = SessionState::Idle;
                self.cancelled_leader = Some((leader_vk, ev.at_ms())); // 0 = 占位，见下方说明
                KeyOutcome::SwallowAndReplay { vk: leader_vk }
            }
            // 引导键释放
            (
                SessionState::AwaitRelease {
                    leader_vk,
                    mode,
                    start_ms,
                    other_key_pressed,
                    pending_until,
                },
                KeyEvent::Up { vk, at_ms },
            ) if vk == leader_vk => {
                self.state = SessionState::Idle;
                if pending_until.is_some() {
                    // 🔴 窗口内松开 ⇒ 用户只是点了一下引导键（打字）。
                    //    取消进模式，**补发这一击**（Down 已被吞）。
                    //    AHK 同款：`Send("{blind}{" WaitKey "}")`。
                    //
                    //    🔴 上一版的缺陷正是这里：返回 EnterMode 让 Up 被吞，
                    //    而 Down 被放行 ⇒ 前台见按下不见抬起 ⇒ 键卡住。
                    self.cancelled_leader = Some((leader_vk, at_ms));
                    return KeyOutcome::SwallowAndReplay { vk: leader_vk };
                }
                let is_single =
                    !other_key_pressed && at_ms.saturating_sub(start_ms) < SINGLE_PRESS_MS;
                KeyOutcome::ExitMode {
                    mode,
                    single_press: is_single,
                }
            }
            _ => KeyOutcome::PassThrough,
        }
    }

    /// 超时驱动：delay 到期进模式；key-up 丢失时兜底退出。
    ///
    /// AHK 版靠 `InputHook` 的 `T` 超时与 `KeyWait` 的阻塞保证；
    /// Rust 版必须显式驱动 —— 调用方每轮调一次。
    pub fn on_tick(&mut self, now_ms: u64) -> KeyOutcome {
        // 🔴 delay 到期 ⇒ 现在才真正进模式（AHK 的 Timeout 分支）。
        if let SessionState::AwaitRelease {
            mode,
            leader_vk,
            pending_until: Some(deadline),
            ..
        } = self.state
        {
            if now_ms >= deadline {
                self.state = SessionState::AwaitRelease {
                    leader_vk,
                    mode,
                    start_ms: now_ms,
                    other_key_pressed: false,
                    pending_until: None,
                };
                return KeyOutcome::EnterMode { mode };
            }
        }
        if let SessionState::AwaitRelease { mode, start_ms, .. } = self.state {
            if now_ms.saturating_sub(start_ms) > SINGLE_PRESS_MS * 4 {
                self.state = SessionState::Idle;
                return KeyOutcome::ExitMode {
                    mode,
                    single_press: false,
                };
            }
        }
        KeyOutcome::PassThrough
    }
}
impl Default for LeaderMachine {
    fn default() -> Self {
        Self::new()
    }
}

// ═══════════════ 测试 ═══════════════

#[cfg(test)]
mod tests {
    use super::*;

    fn bind(action: &str) -> Binding {
        Binding {
            action_id: action.into(),
            wildcard: false,
            require_shift: false,
            require_ctrl: false,
            require_alt: false,
            require_win: false,
            guard: Default::default(),
        }
    }

    fn bind_wildcard(action: &str) -> Binding {
        Binding {
            wildcard: true,
            ..bind(action)
        }
    }

    // ── 缺陷 2 的验证：O(1) 模式切换 ──

    /// 🔴 进入模式后，**全局热键仍然有效**（Round 71 补）。
    ///
    /// # AHK 的语义
    ///
    /// `KeymapManager.ahk:81` 进模式只调 `keymap.Enable(parent)` —— 开的是**该模式
    /// 自己的**热键；`:91` 出模式只 `keymap.Disable()`。`GlobalKeymap` 的热键
    /// **从未被 Disable**，所以整个会话期间一直有效。
    ///
    /// # 这条测试暴露的真实缺陷
    ///
    /// `lookup` 原先只查 `self.current` 一张表，进模式后全局热键全部失效。
    /// 生产配置里 `selectedAction.hotkey = "RShift"` 注册在全局表 ⇒
    /// **按 CapsLock 进模式后，RShift 选中动作就失灵了**。
    ///
    /// # 为什么之前的 725 个测试没抓到
    ///
    /// 实测：给 `lookup` 加上回退后**全部 725 个测试仍然通过** ——
    /// 没有任何测试同时建立「全局表有条目」+「进入模式」+「查全局键」三个条件。
    /// 🔴 `current_index` 与 `depth` 不是同一个数。
    ///
    /// 这条是补的：变异「current_index 返回 stack.len()」时**测试仍全绿**，
    /// 说明没有任何测试区分两者。
    ///
    /// 为什么必须区分：`mode_names` 是按**表下标**索引的，不是按深度。
    /// 用错会让模式名显示成 `?`（Round 76 实测踩到）。
    #[test]
    fn current_index_is_not_depth() {
        let mut reg = ModeRegistry::new();
        // 初始：只有全局表，index 0，depth 1 —— 两者就不相等
        assert_eq!(reg.current_index(), 0);
        assert_eq!(reg.depth(), 1, "全局表就是 depth 1");

        let a = reg.add_mode();
        let b = reg.add_mode();
        // 先进 a 再进 b：depth = 3，但 current 是 b 的下标 = 2。
        //
        // 🔴 第一版直接 `enter(b)`（跳过 a），那时 depth=2 而 b 的下标也是 2，
        //    两者碰巧相等，`assert_ne!` 失败 —— 是我构造的场景不对，
        //    不是代码错。嵌套两层才看得出区别。
        reg.enter(a);
        reg.enter(b);
        assert_eq!(reg.current_index(), b, "current 应是表下标");
        assert_eq!(reg.depth(), 3, "depth 是栈深度");
        assert_ne!(reg.current_index(), reg.depth(), "嵌套两层才区分得开");

        // 退一层：current 回到 a，depth 回到 2
        reg.exit();
        assert_eq!(reg.current_index(), a);
        assert_eq!(reg.depth(), 2);
    }

    #[test]
    fn global_binding_still_fires_inside_a_mode() {
        let mut reg = ModeRegistry::new();
        let mode = reg.add_mode();

        // 全局表放一个键（模拟 selectedAction.hotkey = RShift）
        reg.table_mut(0).insert(
            0xA1,
            Binding {
                action_id: "selected_action".to_string(),
                wildcard: false,
                require_shift: false,
                require_ctrl: false,
                require_alt: false,
                require_win: false,
                guard: Default::default(),
            },
        );
        // 模式表放另一个键
        reg.table_mut(mode).insert(
            0x46,
            Binding {
                action_id: "mode_action".to_string(),
                wildcard: false,
                require_shift: false,
                require_ctrl: false,
                require_alt: false,
                require_win: false,
                guard: Default::default(),
            },
        );

        let no_mods = Mods {
            shift: false,
            ctrl: false,
            alt: false,
            win: false,
        };

        // 未进模式：全局键有效
        assert!(
            reg.lookup(0xA1, no_mods).is_some(),
            "未进模式时全局键应有效"
        );

        // 进入模式
        reg.enter(mode);

        // 🔴 关键断言：模式内全局键**仍然有效**
        assert!(
            reg.lookup(0xA1, no_mods).is_some(),
            "进入模式后全局键必须仍然有效（AHK: GlobalKeymap 从未 Disable）"
        );
        // 模式自己的键也有效
        assert_eq!(
            reg.lookup(0x46, no_mods).map(|b| b.action_id.as_str()),
            Some("mode_action")
        );
    }

    // ---- 主热键名解析（Round 74）----

    /// 🔴 `RShift` 这种「修饰键自身当热键」必须自动通配。
    ///
    /// 按下 RShift 时 `Mods.shift` 为 true，而 require_shift 为 false。
    /// 不置 wildcard 就**永远匹配不上** —— 用户按 RShift 什么都不会发生。
    #[test]
    fn modifier_key_as_hotkey_is_automatically_wildcard() {
        let (vk, b) = parse_hotkey_name("RShift").unwrap();
        assert_eq!(vk, 0xA1);
        assert!(
            b.wildcard,
            "修饰键自身必须通配，否则按下时的 shift 状态会挡住它"
        );
        assert!(
            !b.require_shift,
            "不该要求 shift —— 那会变成「Shift+Shift」"
        );
        assert_eq!(b.action_id, SELECTED_ACTION_ACTION_ID);
    }

    #[test]
    fn all_modifier_keys_are_wildcard() {
        for name in ["LShift", "RShift", "LCtrl", "RCtrl", "LAlt", "RAlt"] {
            let (_, b) = parse_hotkey_name(name).unwrap();
            assert!(b.wildcard, "{name} 应当通配");
        }
    }

    #[test]
    fn ordinary_key_is_not_wildcard() {
        let (vk, b) = parse_hotkey_name("F").unwrap();
        assert_eq!(vk, 0x46);
        assert!(!b.wildcard, "普通字母不该通配");
        assert!(!b.require_shift && !b.require_ctrl);
    }

    #[test]
    fn parses_modifier_prefixes() {
        let (vk, b) = parse_hotkey_name("^!j").unwrap();
        assert_eq!(vk, 0x4A);
        assert!(b.require_ctrl && b.require_alt);
        assert!(!b.require_shift && !b.require_win);
    }

    #[test]
    fn parses_wildcard_prefix() {
        let (_, b) = parse_hotkey_name("*CapsLock").unwrap();
        assert!(b.wildcard);
    }

    #[test]
    fn empty_or_prefix_only_is_rejected() {
        assert!(parse_hotkey_name("").is_none());
        assert!(parse_hotkey_name("   ").is_none());
        assert!(parse_hotkey_name("^!").is_none(), "只有前缀没有键名应拒绝");
        assert!(parse_hotkey_name("*").is_none());
    }

    #[test]
    fn unknown_key_name_is_rejected() {
        assert!(parse_hotkey_name("NoSuchKey").is_none());
    }

    /// 模式内同名键优先于全局键（局部覆盖全局）。
    #[test]
    fn mode_binding_shadows_the_global_one() {
        let mut reg = ModeRegistry::new();
        let mode = reg.add_mode();
        let mk = |id: &str| Binding {
            action_id: id.to_string(),
            wildcard: false,
            require_shift: false,
            require_ctrl: false,
            require_alt: false,
            require_win: false,
            guard: Default::default(),
        };
        reg.table_mut(0).insert(0x46, mk("global_f"));
        reg.table_mut(mode).insert(0x46, mk("mode_f"));
        let no_mods = Mods {
            shift: false,
            ctrl: false,
            alt: false,
            win: false,
        };
        reg.enter(mode);
        assert_eq!(
            reg.lookup(0x46, no_mods).map(|b| b.action_id.as_str()),
            Some("mode_f"),
            "模式内的绑定应覆盖全局的"
        );
    }
    #[test]
    fn mode_switch_is_constant_work() {
        let mut reg = ModeRegistry::new();
        let a = reg.add_mode();
        let b = reg.add_mode();
        reg.table_mut(a).insert(0x41, bind("a-action"));
        reg.table_mut(b).insert(0x41, bind("b-action"));

        // 全局表无 0x41
        assert_eq!(reg.lookup(0x41, Mods::default()), None);

        // 进入模式 a —— 只改指针，不遍历任何热键
        reg.enter(a);
        assert_eq!(
            reg.lookup(0x41, Mods::default()).unwrap().action_id,
            "a-action"
        );

        // 切到模式 b
        reg.enter(b);
        assert_eq!(
            reg.lookup(0x41, Mods::default()).unwrap().action_id,
            "b-action"
        );

        // 退出回到 a
        reg.exit();
        assert_eq!(
            reg.lookup(0x41, Mods::default()).unwrap().action_id,
            "a-action"
        );
    }

    #[test]
    fn lookup_respects_modifiers() {
        let mut t = ModeTable::new();
        t.insert(0x41, bind("plain"));
        t.insert(
            0x41,
            Binding {
                action_id: "ctrl-a".into(),
                wildcard: false,
                require_shift: false,
                require_ctrl: true,
                require_alt: false,
                require_win: false,
                guard: Default::default(),
            },
        );
        assert_eq!(t.lookup(0x41, Mods::default()).unwrap().action_id, "plain");
        let ctrl = Mods {
            ctrl: true,
            ..Default::default()
        };
        assert_eq!(t.lookup(0x41, ctrl).unwrap().action_id, "ctrl-a");
    }

    #[test]
    fn out_of_range_vk_is_ignored_not_panic() {
        let mut t = ModeTable::new();
        t.insert(999, bind("x")); // 不应 panic
        assert_eq!(t.lookup(999, Mods::default()), None);
    }

    // ── 缺陷 1 的验证：非阻塞状态机 ──

    #[test]
    fn single_press_within_450ms_fires() {
        // 对应 KeymapManager.ahk:339 的 A_TickCount - startTick < 450
        let mut m = LeaderMachine::new();
        m.bind_leader(0x14, 1); // CapsLock
        assert_eq!(
            m.on_event(KeyEvent::Down {
                vk: 0x14,
                at_ms: 1000
            }),
            KeyOutcome::EnterMode { mode: 1 }
        );
        assert_eq!(
            m.on_event(KeyEvent::Up {
                vk: 0x14,
                at_ms: 1100
            }),
            KeyOutcome::ExitMode {
                mode: 1,
                single_press: true
            }
        );
    }

    #[test]
    fn hold_over_450ms_is_not_single_press() {
        let mut m = LeaderMachine::new();
        m.bind_leader(0x14, 1);
        m.on_event(KeyEvent::Down {
            vk: 0x14,
            at_ms: 1000,
        });
        assert_eq!(
            m.on_event(KeyEvent::Up {
                vk: 0x14,
                at_ms: 1600
            }),
            KeyOutcome::ExitMode {
                mode: 1,
                single_press: false
            }
        );
    }

    #[test]
    fn other_key_during_hold_cancels_single_press() {
        // 对应 A_PriorKey != this.WaitKey 的情形
        let mut m = LeaderMachine::new();
        m.bind_leader(0x14, 1);
        m.on_event(KeyEvent::Down {
            vk: 0x14,
            at_ms: 1000,
        });
        m.on_event(KeyEvent::Down {
            vk: 0x41,
            at_ms: 1050,
        }); // 按了 A
        assert_eq!(
            m.on_event(KeyEvent::Up {
                vk: 0x14,
                at_ms: 1100
            }),
            KeyOutcome::ExitMode {
                mode: 1,
                single_press: false
            }
        );
    }

    #[test]
    fn state_machine_never_blocks_on_any_input_sequence() {
        // 核心断言：任意事件序列都不会「卡住」——每个事件都有返回值
        let mut m = LeaderMachine::new();
        m.bind_leader(0x14, 1);
        let seq = [
            KeyEvent::Down { vk: 0x14, at_ms: 0 },
            KeyEvent::Down {
                vk: 0x41,
                at_ms: 10,
            },
            KeyEvent::Up {
                vk: 0x41,
                at_ms: 20,
            },
            KeyEvent::Up {
                vk: 0x14,
                at_ms: 30,
            },
            KeyEvent::Down {
                vk: 0x14,
                at_ms: 40,
            },
            KeyEvent::Up {
                vk: 0x14,
                at_ms: 50,
            },
        ];
        for ev in seq {
            let _ = m.on_event(ev);
        } // 不 panic 即通过
        assert_eq!(m.state, SessionState::Idle);
    }

    #[test]
    fn lost_keyup_recovers_via_tick() {
        // AHK 的 KeyWait 会永久阻塞；Rust 必须有超时兜底
        let mut m = LeaderMachine::new();
        m.bind_leader(0x14, 1);
        m.on_event(KeyEvent::Down { vk: 0x14, at_ms: 0 });
        assert!(matches!(m.state, SessionState::AwaitRelease { .. }));
        let out = m.on_tick(5000); // 远超 4×450ms
        assert_eq!(
            out,
            KeyOutcome::ExitMode {
                mode: 1,
                single_press: false
            },
            "超时必须退出模式，不能永久卡住"
        );
        assert_eq!(m.state, SessionState::Idle);
    }

    // ── 回归测试：三个曾存在的 Critical bug ──

    #[test]
    fn wildcard_binding_fires_regardless_of_modifiers() {
        // bug 2：实测配置所有引导键都是 `*` 前缀（*CapsLock/*f/*j/*3/*;/*.）
        // 若 Binding 无 wildcard 字段，按 Shift 时这些热键会全部失效
        let mut t = ModeTable::new();
        t.insert(0x46, bind_wildcard("f-action")); // `*f`

        // 无修饰符
        assert_eq!(
            t.lookup(0x46, Mods::default()).unwrap().action_id,
            "f-action"
        );
        // 按 Shift（这是 bug 会漏掉的情形）
        let shift = Mods {
            shift: true,
            ..Default::default()
        };
        assert_eq!(
            t.lookup(0x46, shift).unwrap().action_id,
            "f-action",
            "`*f` 必须在按 Shift 时仍然触发"
        );
        // 按 Ctrl+Alt
        let combo = Mods {
            ctrl: true,
            alt: true,
            ..Default::default()
        };
        assert!(t.lookup(0x46, combo).is_some());
    }

    #[test]
    fn exact_match_wins_over_wildcard() {
        // `^a` 与 `*a` 共存时，Ctrl+A 应命中 `^a`
        let mut t = ModeTable::new();
        t.insert(0x41, bind_wildcard("wildcard-a"));
        t.insert(
            0x41,
            Binding {
                action_id: "ctrl-a".into(),
                wildcard: false,
                require_shift: false,
                require_ctrl: true,
                require_alt: false,
                require_win: false,
                guard: Default::default(),
            },
        );
        let ctrl = Mods {
            ctrl: true,
            ..Default::default()
        };
        assert_eq!(t.lookup(0x41, ctrl).unwrap().action_id, "ctrl-a");
        assert_eq!(
            t.lookup(0x41, Mods::default()).unwrap().action_id,
            "wildcard-a"
        );
    }

    #[test]
    fn mode_exits_on_leader_release() {
        // bug 3：状态机曾只返回 SinglePress/PassThrough 而永不返回退出信号
        let mut m = LeaderMachine::new();
        m.bind_leader(0x14, 7);

        assert_eq!(
            m.on_event(KeyEvent::Down { vk: 0x14, at_ms: 0 }),
            KeyOutcome::EnterMode { mode: 7 }
        );

        // 长按后释放：必须退出模式（single_press=false）
        let out = m.on_event(KeyEvent::Up {
            vk: 0x14,
            at_ms: 2000,
        });
        assert_eq!(
            out,
            KeyOutcome::ExitMode {
                mode: 7,
                single_press: false
            },
            "释放引导键必须退出模式"
        );
        assert_eq!(m.state, SessionState::Idle);
    }

    #[test]
    fn mode_exit_carries_mode_id_for_nested_modes() {
        // 嵌套模式：退出信号必须带回正确的 mode 下标
        let mut m = LeaderMachine::new();
        m.bind_leader(0x14, 3);
        m.on_event(KeyEvent::Down { vk: 0x14, at_ms: 0 });
        assert_eq!(
            m.on_event(KeyEvent::Up {
                vk: 0x14,
                at_ms: 50
            }),
            KeyOutcome::ExitMode {
                mode: 3,
                single_press: true
            }
        );
    }

    // ── ModeRegistry::apply 的测试（kf-engine 依赖它维护模式栈）──

    #[test]
    fn apply_enter_pushes_mode() {
        let mut reg = ModeRegistry::new();
        let m = reg.add_mode();
        let change = reg.apply(KeyOutcome::EnterMode { mode: m });
        assert_eq!(change, StackChange::Entered(m));
        assert_eq!(reg.depth(), 2);
        assert!(!change.is_desync());
    }

    #[test]
    fn apply_exit_with_matching_mode_is_clean() {
        let mut reg = ModeRegistry::new();
        let m = reg.add_mode();
        reg.apply(KeyOutcome::EnterMode { mode: m });
        let change = reg.apply(KeyOutcome::ExitMode {
            mode: m,
            single_press: true,
        });
        assert_eq!(
            change,
            StackChange::Exited {
                expected: m,
                actual: Some(m),
                single_press: true
            }
        );
        assert!(!change.is_desync());
        assert_eq!(reg.depth(), 1);
    }

    #[test]
    fn apply_exit_with_wrong_mode_reports_desync() {
        // 这是 Critical bug 的回归测试：
        // 若状态机说「退出模式 7」但栈顶是模式 3，必须能检测出来，
        // 而不是静默把 3 弹掉。
        let mut reg = ModeRegistry::new();
        let m3 = reg.add_mode();
        let m7 = reg.add_mode();
        reg.apply(KeyOutcome::EnterMode { mode: m3 });
        let change = reg.apply(KeyOutcome::ExitMode {
            mode: m7,
            single_press: false,
        });
        assert!(
            change.is_desync(),
            "期望退出 {m7} 实际退出 {m3}，必须判为失步"
        );
        // 仍然弹栈以免卡死
        assert_eq!(reg.depth(), 1);
    }

    #[test]
    fn apply_exit_on_global_stack_does_not_underflow() {
        let mut reg = ModeRegistry::new();
        let change = reg.apply(KeyOutcome::ExitMode {
            mode: 5,
            single_press: false,
        });
        // 全局栈不可弹出
        assert_eq!(
            change,
            StackChange::Exited {
                expected: 5,
                actual: None,
                single_press: false
            }
        );
        assert!(change.is_desync());
        assert_eq!(reg.depth(), 1);
    }

    #[test]
    fn apply_passthrough_changes_nothing() {
        let mut reg = ModeRegistry::new();
        assert_eq!(reg.apply(KeyOutcome::PassThrough), StackChange::None);
        assert_eq!(reg.apply(KeyOutcome::Swallow), StackChange::None);
        assert_eq!(reg.depth(), 1);
    }

    #[test]
    fn unbound_key_is_transparent() {
        let mut m = LeaderMachine::new();
        assert_eq!(
            m.on_event(KeyEvent::Down { vk: 0x41, at_ms: 0 }),
            KeyOutcome::PassThrough
        );
        assert_eq!(m.state, SessionState::Idle);
    }

    #[test]
    fn new_mode_defaults_to_no_exit_and_forward() {
        // 🔴 默认必须是 false：CapsLock 等普通模式按到未绑定的键
        //    仍然吞掉，不会误退出。只有鼠标模式才显式打开。
        let mut r = ModeRegistry::new();
        let idx = r.add_mode();
        assert!(!r.tables_is_exit_and_forward(idx), "新模式默认不透传");
    }

    #[test]
    fn exit_and_forward_is_per_mode() {
        // 鼠标模式开、CapsLock 模式不开 —— 两者互不影响
        let mut r = ModeRegistry::new();
        let caps = r.add_mode();
        let mouse = r.add_mode();
        r.set_exit_and_forward(mouse, true);
        assert!(r.tables_is_exit_and_forward(mouse));
        assert!(
            !r.tables_is_exit_and_forward(caps),
            "CapsLock 模式不该受影响"
        );
    }

    #[test]
    fn current_exit_and_forward_follows_enter() {
        // 进入哪个模式就采用哪个模式的标志
        let mut r = ModeRegistry::new();
        let caps = r.add_mode();
        let mouse = r.add_mode();
        r.set_exit_and_forward(mouse, true);
        r.enter(caps);
        assert!(!r.current_exit_and_forward(), "在 CapsLock 模式里不透传");
        r.enter(mouse);
        assert!(r.current_exit_and_forward(), "在鼠标模式里透传");
        r.exit();
        assert!(!r.current_exit_and_forward(), "退回 CapsLock 后又不透传");
    }

    // ---- delay：AHK _handleDelay 的等价实现 ----

    /// 辅助：绑一个带 delay 的引导键。
    fn leader_with_delay(m: &mut LeaderMachine, vk: u16, mode: usize, delay: u64) {
        m.bind_leader_with_delay(vk, mode, delay);
    }

    /// 🔴 delay=0：按下即进模式（旧行为不变）。
    #[test]
    fn delay_zero_enters_mode_on_down() {
        let mut m = LeaderMachine::new();
        m.bind_leader(0x46, 9);
        assert_eq!(
            m.on_event(KeyEvent::Down {
                vk: 0x46,
                at_ms: 1000
            }),
            KeyOutcome::EnterMode { mode: 9 }
        );
    }

    /// 🔴 delay>0：按下先吞掉，不立即进模式（AHK 的 InputHook 等待期）。
    ///
    /// 关键：**Down 必须被吞**。若放行，用户会先看到一个 f 再进模式。
    #[test]
    fn delay_positive_swallows_the_down() {
        let mut m = LeaderMachine::new();
        leader_with_delay(&mut m, 0x46, 9, 100);
        assert_eq!(
            m.on_event(KeyEvent::Down {
                vk: 0x46,
                at_ms: 1000
            }),
            KeyOutcome::Swallow,
            "delay 窗口内引导键的 Down 必须吞掉"
        );
    }

    /// 🔴 delay 窗口内松开引导键 ⇒ 取消进模式，补发这一击。
    ///
    /// 用户快速点一下 f（打字）走这条路径：f 被吞了，必须补发回来。
    /// 对应 AHK `Send("{blind}{" WaitKey "}{" EndKey "}")`。
    #[test]
    fn up_within_delay_cancels_and_replays() {
        let mut m = LeaderMachine::new();
        leader_with_delay(&mut m, 0x46, 9, 100);
        let _ = m.on_event(KeyEvent::Down {
            vk: 0x46,
            at_ms: 1000,
        });
        assert_eq!(
            m.on_event(KeyEvent::Up {
                vk: 0x46,
                at_ms: 1050
            }),
            KeyOutcome::SwallowAndReplay { vk: 0x46 },
            "窗口内松开应吞掉 Up 并补发 f"
        );
        assert_eq!(m.state, SessionState::Idle, "取消后必须回到 Idle");
    }

    /// 🔴 delay 窗口内按了别的键 ⇒ 取消进模式，补发引导键，当前键放行。
    ///
    /// 用户打 `fo` 走这条：补发 f + 放行 o = `fo`。
    #[test]
    fn other_key_within_delay_cancels_and_passes_through() {
        let mut m = LeaderMachine::new();
        leader_with_delay(&mut m, 0x46, 9, 100);
        let _ = m.on_event(KeyEvent::Down {
            vk: 0x46,
            at_ms: 1000,
        });
        assert_eq!(
            m.on_event(KeyEvent::Down {
                vk: 0x4F,
                at_ms: 1030
            }),
            KeyOutcome::PassAndReplay { vk: 0x46 },
            "应放行 o 并补发 f"
        );
        assert_eq!(m.state, SessionState::Idle, "取消后必须回到 Idle");
    }

    /// 🔴 delay 到期 ⇒ 进模式，不补发（长按引导键的意图就是进模式）。
    #[test]
    fn tick_after_delay_enters_mode() {
        let mut m = LeaderMachine::new();
        leader_with_delay(&mut m, 0x46, 9, 100);
        let _ = m.on_event(KeyEvent::Down {
            vk: 0x46,
            at_ms: 1000,
        });
        assert_eq!(m.on_tick(1099), KeyOutcome::PassThrough, "未到期不动");
        assert_eq!(
            m.on_tick(1100),
            KeyOutcome::EnterMode { mode: 9 },
            "到期应进模式"
        );
    }

    /// 🔴 不卡键：delay 窗口内 Down 与 Up 的拦截决定必须一致。
    ///
    /// 上一版缺陷：Down 放行、Up 走 EnterMode 被吞 ⇒ 前台见按下不见抬起 ⇒ 键卡住。
    /// 用户实测「像自动按了 Ctrl」。本测试钉死这条。
    #[test]
    fn delay_window_never_leaves_a_key_stuck() {
        let mut m = LeaderMachine::new();
        leader_with_delay(&mut m, 0x46, 9, 100);
        let down = m.on_event(KeyEvent::Down {
            vk: 0x46,
            at_ms: 1000,
        });
        let up = m.on_event(KeyEvent::Up {
            vk: 0x46,
            at_ms: 1050,
        });
        let down_swallowed = matches!(
            down,
            KeyOutcome::Swallow | KeyOutcome::SwallowAndReplay { .. }
        );
        let up_swallowed = matches!(
            up,
            KeyOutcome::Swallow | KeyOutcome::SwallowAndReplay { .. }
        );
        assert_eq!(
            down_swallowed, up_swallowed,
            "Down 与 Up 必须同为吞或同为放行；不一致会让前台认为键一直按着（Down 吞={down_swallowed} Up 吞={up_swallowed}）"
        );
    }

    /// 🔴 端到端模拟：真实配置下打字 `foo` 必须得到 `foo`。
    ///
    /// F 模式引导键 = 裸 `f`，delay = 100ms。用户快速打 `foo`：
    ///   f↓(0ms) → o↓(60ms) → o↑(120ms) → f↑(130ms)
    ///
    /// 期望：
    ///   1. f↓ 被吞（挂起）
    ///   2. o↓ 到达时取消进模式 → PassAndReplay{f}（放行 o + 补发 f）
    ///   3. 后续 o 正常放行
    ///   4. f↑ 时状态已回 Idle，不再吞
    #[test]
    fn typing_foo_through_the_real_config_yields_foo() {
        let mut m = LeaderMachine::new();
        m.bind_leader_with_delay(0x46, 9, 100); // f -> F 模式, delay 100

        // 1. f 按下 → 吞（挂起）
        assert_eq!(
            m.on_event(KeyEvent::Down {
                vk: 0x46,
                at_ms: 1000
            }),
            KeyOutcome::Swallow,
            "f 的 Down 应被吞"
        );
        // 2. o 按下（60ms 后，窗口内）→ 放行 o 并补发 f
        assert_eq!(
            m.on_event(KeyEvent::Down {
                vk: 0x4F,
                at_ms: 1060
            }),
            KeyOutcome::PassAndReplay { vk: 0x46 },
            "o 应放行并补发 f"
        );
        // 3. f 抬起时状态已 Idle → 放行（不吞）
        assert_eq!(
            m.on_event(KeyEvent::Up {
                vk: 0x46,
                at_ms: 1130
            }),
            KeyOutcome::PassThrough,
            "f 抬起必须放行，否则前台认为 f 一直按着"
        );
    }

    /// 🔴 端到端模拟：长按 f 进模式（用户真的想用 F 模式）。
    ///
    /// f↓(0ms) → 停 150ms → tick(150ms) 应进模式。
    #[test]
    fn holding_f_enters_the_mode_after_the_delay() {
        let mut m = LeaderMachine::new();
        m.bind_leader_with_delay(0x46, 9, 100);
        let _ = m.on_event(KeyEvent::Down {
            vk: 0x46,
            at_ms: 1000,
        });
        assert_eq!(
            m.on_tick(1150),
            KeyOutcome::EnterMode { mode: 9 },
            "150ms 时应进模式"
        );
    }

    /// 🔴 长按引导键的重复事件必须取消进模式（与 AHK 一致）。
    ///
    /// Windows 的按键重复：按住 F 时系统每 ~33ms 发一次 `Down`。
    /// AHK 的 `InputHook` 把「任何键」都设为 EndKey（`KeymapManager.ahk:49`），
    /// 重复事件一到就 `EndReason != Timeout` → 取消进模式 → 补发。
    /// 所以 AHK 版**长按 F 不会进模式**（用户 2026-11-29 指出的正确行为）。
    ///
    /// 而当前实现：重复 `Down` 落在 `_ => PassThrough`，不取消等待，
    /// 等 100ms 到期后 `on_tick` 进模式 —— 这是行为偏差。
    #[test]
    fn key_repeat_cancels_the_delay_like_ahk_does() {
        let mut m = LeaderMachine::new();
        m.bind_leader_with_delay(0x46, 9, 100);
        // 1. f 按下 → 吞，挂起
        assert_eq!(
            m.on_event(KeyEvent::Down {
                vk: 0x46,
                at_ms: 1000
            }),
            KeyOutcome::Swallow
        );
        // 2. 33ms 后重复事件（还是 f，还是 Down）→ 必须取消进模式，补发
        assert_eq!(
            m.on_event(KeyEvent::Down {
                vk: 0x46,
                at_ms: 1033
            }),
            KeyOutcome::SwallowAndReplay { vk: 0x46 },
            "重复事件应像 AHK 一样取消进模式并补发"
        );
        assert_eq!(m.state, SessionState::Idle, "取消后必须回到 Idle");
        // 3. 之后 tick 绝不能再进模式
        assert_eq!(
            m.on_tick(1200),
            KeyOutcome::PassThrough,
            "取消后不得再进模式"
        );
    }

    /// 🔴 快速点按仍应进模式（不回归）。
    ///
    /// 点按 = Down 后 100ms 内没有重复事件（用户立刻松开），
    /// 此时 tick 到期进模式。
    #[test]
    fn quick_tap_still_enters_the_mode_after_delay() {
        let mut m = LeaderMachine::new();
        m.bind_leader_with_delay(0x46, 9, 100);
        let _ = m.on_event(KeyEvent::Down {
            vk: 0x46,
            at_ms: 1000,
        });
        // 没有重复事件，到期进模式
        assert_eq!(m.on_tick(1100), KeyOutcome::EnterMode { mode: 9 });
    }

    /// 🔴 重复事件只补发**一次**（与 AHK 一致）。
    ///
    /// AHK 的 `_handleDelay` 用 `InputHook`：重复事件第一次到达就结束循环，
    /// 只 `Send` 一次。而我的实现每次重复都返回 `SwallowAndReplay`，
    /// 按住 1 秒 = 30 次注入 —— 这就是用户实测的「电脑卡顿、磁盘占用高」。
    ///
    /// 正确行为：重复事件取消进模式后回到 Idle，后续重复只是普通按键，
    /// 不再触发补发。
    #[test]
    fn key_repeat_replays_only_once_not_every_time() {
        let mut m = LeaderMachine::new();
        m.bind_leader_with_delay(0x46, 9, 100);
        // 1. f 按下 → 吞，挂起
        assert_eq!(
            m.on_event(KeyEvent::Down {
                vk: 0x46,
                at_ms: 1000
            }),
            KeyOutcome::Swallow
        );
        // 2. 第一次重复 → 取消进模式，补发（AHK 行为）
        assert_eq!(
            m.on_event(KeyEvent::Down {
                vk: 0x46,
                at_ms: 1033
            }),
            KeyOutcome::SwallowAndReplay { vk: 0x46 },
            "第一次重复应取消并补发"
        );
        assert_eq!(m.state, SessionState::Idle, "取消后回 Idle");
        // 3. 🔴 第二次重复（短时间内同一键）→ 直接放行，**不再重新挂起**
        //    AHK 的 KeyWait 只等物理松开，重复事件不再触发任何逻辑。
        //    没有这段，每次重复都重新挂起 → 模式快速进出 + 重复注入。
        assert_eq!(
            m.on_event(KeyEvent::Down {
                vk: 0x46,
                at_ms: 1066
            }),
            KeyOutcome::PassThrough,
            "取消后的重复应直接放行，不再重新挂起"
        );
        // 4. 之后 tick 绝不能再进模式（已回 Idle 且标记未清除）
        assert_eq!(m.on_tick(1166), KeyOutcome::PassThrough);
    }
}
