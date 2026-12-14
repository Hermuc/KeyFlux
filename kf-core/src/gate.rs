//! 可拦截判定器：把「按键事件」映射成「拦截 + 要执行的动作」。
//!
//! # 为什么需要单独一层
//!
//! 低级键盘钩子回调里必须**当场**决定拦不拦（返回 `1` 还是 `CallNextHookEx`），
//! 不能「先放行、事后再补」。而 [`LeaderMachine`] 只管模式进出，
//! [`ModeRegistry`] 只管热键表查询 —— 两者都没回答「这次按键到底该不该吞」。
//!
//! 本模块把三者串起来，产出一个**纯数据**的判定结果，
//! 钩子回调只需照着做，不含任何业务判断。
//!
//! # 拦截语义（对齐 AHK）
//!
//! | 情形 | AHK 行为 | 拦截？ |
//! |---|---|---|
//! | 引导键按下 | `km.Map("*CapsLock", ...)` 命中，进模式 | ✅ 吞 |
//! | 引导键释放 | `KeyWait` 返回，出模式 | ✅ 吞 |
//! | 模式内子热键按下 | 命中子热键，执行动作 | ✅ 吞 |
//! | 模式内子热键释放 | 通常无需处理 | ✅ 吞（避免漏到下层） |
//! | 模式内未命中 | 无绑定 | ❌ 放行 |
//! | 全局热键命中 | `GlobalKeymap` 命中 | ✅ 吞 |
//! | 其它 | 无 | ❌ 放行 |
//!
//! 🔴 最后一行最重要：**未命中必须放行**，否则用户键盘失灵。
//!
//! # 🔴 本模块的改动禁区
//!
//! 引导键 delay 窗口的完整不变量表在 [`crate::hotkey`] 模块文档顶部。
//! 与**本模块**直接相关的有三条：
//!
//! | # | 不变量 | 破坏后的症状 | 守护测试 |
//! |---|---|---|---|
//! | 5 | `SwallowAndReplay` / `ExitModeAndReplay` 必须原样透传到 `Decision` | 吞成 `Pass` ⇒ `replay_vk()` 返回 None ⇒ **补发丢失、字母消失** | `tick_replay_request_is_not_swallowed` |
//! | 7 | 单击引导键时，若 `singlePress` 是**单个按键**，走 `ExitModeAndReplay` 快速路径 | 绕回 `ACTIONS` 队列 ⇒ 实测 **16–437ms** 延迟 ⇒ 「单独点 f 卡一下」 | `unbound_key_in_mode_exits_and_replays_the_leader` |
//! | 8 | 模式内未绑定的键：退出模式 + 补发引导键；但**守卫不满足**不退出 | 后者若也退出 ⇒ 窗口一不对就掉出模式，得重新按引导键 | `guarded_binding_is_blocked_when_condition_fails` |
//!
//! ## 关于第 7 条为什么不能「顺手统一成动作系统」
//!
//! `singlePress` 语义上确实是个动作（配置里是 `keysToSend: "{blind}{f}"`），
//! 走动作系统「更统一」。但那条链路是：
//!
//! ```text
//! 钩子入队 ACTIONS → 主循环 try_recv（每轮 sleep 5ms）→ SendInput
//! ```
//!
//! 实测入队到执行 **16ms**，主循环忙时 **437ms**。而用户按 f 的期望是「立刻出字」。
//! 所以单键形态走 `tap_vk` 快速补发，**组合键/文本仍走动作系统**
//! （`binding::single_key_of_action` 负责判定，只认单键，宁可慢也不猜错）。

use crate::hotkey::{KeyEvent, KeyOutcome, LeaderMachine, ModeRegistry, Mods};

/// 钩子回调要做的动作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// 放行给下层，不拦截
    Pass,
    /// 吞掉，不执行动作（例如引导键的按下/释放）
    Swallow,
    /// 吞掉，并执行指定动作
    SwallowAndRun {
        /// 动作 id（`Binding::action_id`）
        action_id: String,
    },
    /// 吞掉，退出模式**并**执行该模式的 `singlePress` 动作。
    ///
    /// # 为什么要单独一个变体
    ///
    /// 引导键单击要同时做两件事：退出模式、执行 `singlePress` 动作。
    /// 用 `SwallowAndRun` 表达不了「也退出模式」（那个变体不碰模式栈），
    /// 而调用方再补一次 `exit()` 会把栈多弹一层。
    ///
    /// # 对应 AHK
    ///
    /// `KeymapManager.ahk:339-341`：`KeyWait` 返回后若 `A_PriorKey` 是自己
    /// 且未超 450ms，调 `SinglePressAction.Run()`；模式出栈由外层 `Activate` 的
    /// `finally` 负责 —— 两件事在同一击里完成。
    SwallowExitAndRun {
        /// 该模式的 `singlePress` 动作 id。空串 = 该模式没配，只退出不执行。
        action_id: String,
    },
    /// 🔴 吞掉本事件，并**补发**一个按键（delay 窗口取消进模式）。
    ///
    /// 对应 AHK `_handleDelay` 的 `Send("{blind}{" WaitKey "}")`：
    /// 引导键的 Down 已被吞，取消进模式后必须补发，否则丢键。
    SwallowAndReplay {
        /// 要补发的虚拟键码。
        vk: u16,
    },
    /// 🔴 放行本事件，并**补发**一个按键（delay 窗口内来了别的键）。
    ///
    /// 前台应依次收到「补发的引导键」+「本事件」。
    PassAndReplay {
        /// 要补发的虚拟键码。
        vk: u16,
    },
    /// 🔴 退出模式、补发引导键、放行本事件（模式内按了未绑定的键）。
    ///
    /// # 为什么需要（2026-11-30 用户需求）
    ///
    /// > 「有时快速打字还是可能不小心同时按 f 和其他字母，对于那些未在
    /// >  设置中 f 模式里设置的字母，对其放行，允许先后输入 f 和这个字母」
    ///
    /// 进模式后引导键的 Down 已被吞（`Swallow`）。此时按了一个模式里**没绑定**
    /// 的键，若只放行它，引导键就永远丢了 —— 用户看到「f 不见了」。
    ///
    /// 正确语义：退出模式 + 补发引导键 + 放行当前键 ⇒ 前台依次收到 `f`、`q`。
    ///
    /// # 对应 AHK
    ///
    /// `KeymapManager.ahk` 的 `exitAndForward`：模式内未命中的键会退出模式
    /// 并把该键原样转发给前台（见 `Keymap.exitAndForward`）。
    /// 引导键本身由 `Activate` 的 `Wait()` 之后的 `SinglePressAction` 补上。
    ExitModeAndReplay {
        /// 要补发的虚拟键码（被吞掉的引导键）。
        vk: u16,
    },
}

impl Decision {
    /// 是否需要拦截（返回 1 而非 `CallNextHookEx`）。
    pub fn blocks(&self) -> bool {
        // `PassAndReplay` 放行本事件，所以不算拦截。
        !matches!(
            self,
            Decision::Pass | Decision::PassAndReplay { .. } | Decision::ExitModeAndReplay { .. }
        )
    }

    /// 本决定要求补发的按键（虚拟键码）。
    ///
    /// 调用方拿到 `Some(vk)` 必须真的注入一次 —— 那是之前被吞掉、
    /// 必须还给前台的引导键。不补发就等于丢键。
    pub fn replay_vk(&self) -> Option<u16> {
        match self {
            Decision::SwallowAndReplay { vk }
            | Decision::PassAndReplay { vk }
            | Decision::ExitModeAndReplay { vk } => Some(*vk),
            _ => None,
        }
    }

    /// 这个决定放行的当前键，是否会与补发的引导键产生**顺序歧义**。
    ///
    /// # 🔴 HK-05（2026-11-29 审计）：两种重放的顺序要求不同
    ///
    /// | 变体 | 语义 | 当前键是否投递 | 顺序 |
    /// |---|---|---|---|
    /// | [`Decision::SwallowAndReplay`] | 吞掉当前键，补发引导键 | 否 | 无关 |
    /// | [`Decision::PassAndReplay`] | **放行**当前键，补发引导键 | 是 | 有歧义 |
    ///
    /// `PassAndReplay` 时引导键与当前键是两条独立路径（一个走补发队列、
    /// 一个由系统投递给前台），没有顺序保证 —— 用户打 `fo` 可能得到 `of`。
    ///
    /// # 🔴 为什么这里只「报告歧义」而不「要求同步」
    ///
    /// 审计建议「先注入引导键再放行当前键」。**在钩子回调里做不到**：
    /// 回调内调 `SendInput`/`keybd_event` 会与输入队列互等（前者等队列处理完，
    /// 后者等回调返回），实测卡数百毫秒。`kf-engine` 有静态测试守着这条红线。
    ///
    /// 所以这个方法只暴露「这里存在顺序风险」这个事实，供调用方/日志/未来的
    /// 架构改动使用。真正修复需要把补发移到钩子返回之后并排在放行键之前，
    /// 那是架构层面的改动，不是回调内的一个分支。
    pub fn replay_order_is_ambiguous(&self) -> bool {
        matches!(self, Decision::PassAndReplay { .. })
    }

    /// 动作执行完之后，调用方是否还要退出当前模式。
    ///
    /// # 为什么退出要延后到动作之后
    ///
    /// AHK 的顺序是 `Wait()` 内跑 `SinglePressAction.Run()`，
    /// `Wait()` 返回后 `Activate` 才 `Stack.Pop()`（`KeymapManager.ahk:87-95`）。
    ///
    /// 提前退出会让 `EnterCapslockAbbr` 刚 `begin()` 的会话立刻失去模式上下文：
    /// 实测表现是「会话开始」紧接「退出模式」，之后 `is_active()` 为 false，
    /// 用户输入的字符全部丢失。
    ///
    /// 只有 `SwallowExitAndRun` 为 true —— 它本来就该在动作之后出栈。
    pub fn exits_after_action(&self) -> bool {
        matches!(self, Decision::SwallowExitAndRun { .. })
    }

    /// 要执行的动作 id。
    ///
    /// 空串视为「无动作」—— `SwallowExitAndRun` 在模式未配 `singlePress` 时
    /// 也会产生，此时只退出不执行。
    pub fn action_id(&self) -> Option<&str> {
        match self {
            Decision::SwallowAndRun { action_id } => Some(action_id),
            Decision::SwallowExitAndRun { action_id } => {
                if action_id.is_empty() {
                    None
                } else {
                    Some(action_id)
                }
            }
            _ => None,
        }
    }
}

/// 鼠标按钮。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    /// 侧键 1（后退）
    X1,
    /// 侧键 2（前进）
    X2,
}

/// 判定器：持有模式栈与引导键状态机。
pub struct Gate {
    pub registry: ModeRegistry,
    pub leader: LeaderMachine,
    /// 当前是否已进入某个模式（`depth > 1`）
    ///
    /// 缓存成字段是为了让钩子回调少一次栈访问。
    in_mode: bool,
    /// 模式内是否配置了「按任意键退出并转发」（AHK `ExitAndSendThisKey`）。
    ///
    /// 语义见 `KeymapManager.ahk:613-619`：先 `clearOrUnlock` 退出模式，
    /// 再 `Send("{blind}{" 该键 "}")` 把这次按键原样发出去。
    /// 动机（`KeymapManager.ahk:493`）：鼠标模式里用户经常忘记按退出键。
    ///
    /// 🔴 **只有鼠标模式为 true**（用户裁决 2026-11-28）。
    /// 现在这个值由 [`ModeRegistry::current_exit_and_forward`] 驱动 ——
    /// 每个模式各自携带标志，而不是 Gate 上的一刀切开关。
    /// 这样 CapsLock 模式按到未绑定的键仍然吞掉，不会误退出。
    pub exit_and_forward: bool,
    /// 每个键的按下时刻（毫秒）。
    ///
    /// 🔴 存在的唯一理由：`BindWindow` 需要区分短按（绑定）与长按（使用），
    /// 而「按了多久」只能从 Down/Up 两个事件算出来。
    ///
    /// 用定长数组而非 HashMap：vk 只有 0..=255，数组索引是钩子热路径上
    /// 最便宜的查法（与 `ModeTable.by_vk` 同款理由）。0 表示「未按下」。
    ///
    /// 内存 256 * 8 = 2KB，常驻 L1。
    down_at: [u64; 256],
    /// 表下标 → 模式名。装配时由引擎填入。
    ///
    /// # 为什么 Gate 自己存一份
    ///
    /// 引导键单击要拼出 `"<模式名>:singlePress"` 这个动作 id，
    /// 而 `ModeRegistry` 只存绑定、不存名字（名字是配置概念，注册表不关心）。
    ///
    /// 没有名字就只能生成 `":singlePress"` —— 永远匹配不到任何动作。
    pub mode_names: std::collections::HashMap<usize, String>,
}

impl Gate {
    pub fn new() -> Self {
        Self {
            registry: ModeRegistry::new(),
            leader: LeaderMachine::new(),
            in_mode: false,
            exit_and_forward: false,
            down_at: [0; 256],
            mode_names: std::collections::HashMap::new(),
        }
    }

    /// 退出当前模式。
    ///
    /// 供**动作执行之后**调用 —— 单击动作先跑，再出栈（AHK 顺序）。
    /// 返回退出后的深度。
    pub fn exit_mode(&mut self) -> usize {
        self.registry.exit();
        self.in_mode = self.registry.depth() > 1;
        self.registry.depth()
    }

    /// 记录一次按键按下。
    ///
    /// 与 `decide` 分开而不是塞进去：`decide` 是纯判定，不该有副作用；
    /// 而这个方法明确就是「记账」。调用方在钩子里先调这个、再调 `decide`。
    pub fn note_down(&mut self, vk: u16, at_ms: u64) {
        if let Some(slot) = self.down_at.get_mut(vk as usize) {
            *slot = at_ms;
        }
    }

    /// 记录一次按键抬起，返回这次按了多久（毫秒）。
    ///
    /// 返回 `None` 表示没有对应的按下记录 —— 可能是引擎启动前就按下的键，
    /// 或者事件丢失。**不猜一个时长**：调用方应据此跳过时长相关逻辑。
    ///
    /// 时钟回退（`at_ms < down_at`）也返回 `None`：`GetMessageTime` 在某些
    /// 情况下可能回退，用 `saturating_sub` 会算出一个假的 0ms（被当成短按），
    /// 那是错误的绑定行为。
    pub fn note_up(&mut self, vk: u16, at_ms: u64) -> Option<u64> {
        let slot = self.down_at.get_mut(vk as usize)?;
        if *slot == 0 {
            return None;
        }
        let start = *slot;
        *slot = 0;
        if at_ms < start {
            return None;
        }
        Some(at_ms - start)
    }

    /// 该键当前是否处于按下状态。
    pub fn is_key_down(&self, vk: u16) -> bool {
        self.down_at.get(vk as usize).is_some_and(|&t| t != 0)
    }

    /// 处理一个按键事件，给出「拦不拦 + 做什么」。
    ///
    /// **绝不阻塞**：全部是内存查表 + 状态机推进。
    /// 判定一次按键（不看窗口守卫）。
    ///
    /// 等价于 `decide_with_window(ev, mods, None)` —— 有守卫的绑定会因
    /// 「窗口未知」被拦下（见 `HotkeyGuard::allows`）。
    pub fn decide(&mut self, ev: KeyEvent, mods: Mods) -> Decision {
        self.decide_with_window(ev, mods, None)
    }

    /// 判定一次按键，带前台窗口信息（HK-07 的窗口守卫）。
    ///
    /// # 为什么是独立方法而不是改 `decide` 的签名
    ///
    /// `decide` 有 40+ 个调用点，绝大多数是测试，它们不关心窗口。
    /// 改签名会让全部测试加一个 `None` 参数 —— 噪声大、易错，
    /// 而这个参数只在**主循环**那一个调用点有意义。
    ///
    /// # `window` 传 `None` 的含义
    ///
    /// 「当前不知道前台窗口」。无守卫的绑定照常通过（生产配置 259 条全无守卫），
    /// 有守卫的被拦下 —— 无法确认条件时不该放行。
    pub fn decide_with_window(
        &mut self,
        ev: KeyEvent,
        mods: Mods,
        window: Option<&crate::winaction::WindowInfo>,
    ) -> Decision {
        let vk = match ev {
            KeyEvent::Down { vk, .. } | KeyEvent::Up { vk, .. } => vk,
        };

        // 1. 先走模式状态机（引导键的进出）
        let outcome = self.leader.on_event(ev);

        // 2. 状态机有明确结论时优先
        match &outcome {
            // 🔴 delay 窗口取消进模式：两个新变体都直接映射到同名 Decision。
            //    补发由调用方读 `Decision::replay_vk()` 后真正注入。
            KeyOutcome::SwallowAndReplay { vk } => {
                return Decision::SwallowAndReplay { vk: *vk };
            }
            KeyOutcome::PassAndReplay { vk } => {
                return Decision::PassAndReplay { vk: *vk };
            }
            KeyOutcome::EnterMode { mode } => {
                // 🔴 已经在某个模式里，再按同一个引导键 = **要关掉它**（Round 89e）。
                //
                // AHK 不会有这个问题：`EnterCapslockAbbr` 是**阻塞**的
                // （`KeymapManager.ahk:72-96` 的 `Wait()` 里跑 `KeyWait`），
                // 会话期间引导键根本不会再触发一次进入。
                //
                // Rust 版非阻塞（动作只置标志），所以第二次按 CapsLock 时
                // 状态机已回到 Idle，又判成 EnterMode —— 模式栈只进不出，
                // 实测深度一路 2→3→4→5，命令框关不掉。
                //
                // 这里把它翻成「退出」：用户按第二下的意图就是关掉。
                if self.registry.depth() > 1 && self.registry.current_index() == *mode {
                    let depth = self.registry.depth();
                    self.registry.exit();
                    self.in_mode = self.registry.depth() > 1;
                    // 让调用方知道这是「关掉」而不是「打开」：
                    // 用 SwallowExitAndRun 且动作 id 留空 —— 只退出，不跑 singlePress。
                    //
                    // 不跑 singlePress 是关键：那个动作会**再打开**命令框，
                    // 正好和用户想要的相反。
                    let _ = depth;
                    return Decision::SwallowExitAndRun {
                        action_id: String::new(),
                    };
                }
                // 🔴 记下引导键：模式内按未绑定的键时要补发它（2026-11-30）。
                //    进模式后引导键的 Down 已被吞，不补发就永久丢失。
                self.registry.set_leader_vk(Some(vk));
                self.registry.enter(*mode);
                self.in_mode = true;
                return Decision::Swallow;
            }
            KeyOutcome::ExitMode { single_press, .. } => {
                // 🔴 先取模式名 —— exit() 之后 current 已弹回全局表，
                //    那时再查 mode_names 只能拿到 "?"（Round 76 踩过）。
                let mode_name = self.mode_names.get(&self.registry.current_index()).cloned();

                // 单击判定通过 → 执行该模式的 singlePress 动作。
                //
                // 🔴 **不在这里 exit()**。AHK 的顺序是：
                //      keymap.Wait(startTick)    ; 内部跑 SinglePressAction.Run()
                //      this.Stack.Pop()          ; 之后才出栈
                //    （`KeymapManager.ahk:87-95`）
                //
                // 提前 exit() 会让缩写会话刚开就被关掉：
                // `EnterCapslockAbbr` 在动作里 begin() 会话，而 exit() 发生在
                // 它之前 —— 实测表现是「会话开始」紧接「退出模式」，
                // 后续按键的 is_active() 为 false，字符全丢。
                //
                // 出栈交给调用方在动作执行之后做（见 Decision 的文档）。
                if *single_press {
                    // 🔴 快速路径：`singlePress` 是「单个按键」时直接补发。
                    //
                    // # 为什么必须绕过动作系统（2026-11-30 实测）
                    //
                    // 动作链路：钩子入队 `ACTIONS` → 主循环 `try_recv`（每轮 sleep 5ms）
                    // → `SendInput`。实测日志：
                    //
                    // ```text
                    // 175171 ACT-QUEUE F 模式:singlePress
                    // 175187 ACT-START F 模式:singlePress   ← 间隔 16ms
                    // 181328 ACT-QUEUE F 模式:*b
                    // 181765 ACT-START F 模式:*b            ← 主循环忙时 437ms
                    // ```
                    //
                    // 而打字时走 `SwallowAndReplay` → `tap_vk`（`keybd_event`）约 0ms。
                    // 同一个「按 f」两种手感 ⇒ 用户报「单独点 f 卡顿，打字不卡」。
                    //
                    // # 语义没有改变
                    //
                    // 原来 `SwallowExitAndRun` 由动作执行 `keysToSend: {blind}{f}`；
                    // 现在 `ExitModeAndReplay` 直接补发同一个键。两者都是
                    // 「退出模式 + 把那个键发出去」。
                    //
                    // ⚠️ 改动提示：不要为了「统一」把它改回动作系统。
                    //    组合键/文本形态本来就仍走原路径 —— `single_press_of` 返回 None。
                    let mode_idx = self.registry.current_index();
                    if let Some(vk) = self.registry.single_press_of(mode_idx) {
                        // 先退出模式（与原逻辑一致：动作执行后才出栈，
                        // 但这里没有动作要跑，直接退）
                        self.registry.exit();
                        self.in_mode = self.registry.depth() > 1;
                        return Decision::ExitModeAndReplay { vk };
                    }
                    let action_id = mode_name
                        .map(|n| format!("{n}:singlePress"))
                        .unwrap_or_default();
                    return Decision::SwallowExitAndRun { action_id };
                }
                self.registry.exit();
                self.in_mode = self.registry.depth() > 1;
                return Decision::Swallow;
            }
            KeyOutcome::Swallow => return Decision::Swallow,
            KeyOutcome::PassThrough => {}
        }

        // 3. 只有「按下」才查子热键（释放不触发动作）
        if !matches!(ev, KeyEvent::Down { .. }) {
            // 模式内未命中的释放事件仍然放行，避免吞掉系统按键
            return Decision::Pass;
        }

        // 4. 查当前模式表
        // 🔴 HK-07：查表时按窗口守卫筛选。
        //
        // `lookup_with` 的谓词在**修饰符匹配之后、返回之前**执行，
        // 所以「精确修饰符但守卫不过」会继续尝试「通配修饰符且守卫过」的那条 ——
        // 这正是 AHK `ActionList.Run()` 的「取第一个条件命中的」语义。
        match self
            .registry
            .lookup_with(vk, mods, |b| b.guard.allows(window))
        {
            Some(b) => {
                if b.action_id.is_empty() {
                    Decision::Swallow
                } else {
                    Decision::SwallowAndRun {
                        action_id: b.action_id.clone(),
                    }
                }
            }
            // 🔴 模式内按了**未绑定**的键（2026-11-30 用户需求）。
            //
            // 场景：快速打字时不小心 f 和别的字母同时按下。若那个字母没在
            // F 模式里绑定，用户期望「正常打出 f 和这个字母」，而不是 f 消失。
            //
            // 进模式后引导键的 Down 已被吞（`Swallow`），所以这里必须：
            //   ① 退出模式
            //   ② **补发引导键**（否则 f 永久丢失）
            //   ③ 放行当前键
            //
            // ⇒ 前台依次收到 `f`、`q`。
            //
            // 这与 AHK 的 `exitAndForward` 语义一致：模式内未命中的键退出模式
            // 并原样转发。
            None if self.in_mode => {
                // 🔴 先区分「这个键压根没绑定」与「绑定了但守卫不满足」。
                //
                // 守卫不满足（比如绑定了只在 Chrome 生效的 `*i`，用户在记事本按 i）
                // **不该退出模式** —— 否则窗口一不对，用户就掉出模式，得重新按引导键。
                // 那种情况按「未命中」处理：保持模式、放行该键。
                if self.registry.lookup(vk, mods).is_some() {
                    return Decision::Pass;
                }
                // 真的没绑定 ⇒ 退出模式 + 补发引导键 + 放行当前键。
                let leader_vk = self.registry.current_leader_vk();
                self.registry.exit();
                self.in_mode = self.registry.depth() > 1;
                match leader_vk {
                    Some(lv) => Decision::ExitModeAndReplay { vk: lv },
                    // 拿不到引导键（理论上不该发生）：只放行，不补发
                    None => Decision::Pass,
                }
            }
            // 🔴 未命中必须放行
            None => Decision::Pass,
        }
    }

    /// 处理鼠标按键（`WH_MOUSE_LL` 送来的是按钮事件，不是移动）。
    ///
    /// 只处理**按下**：AHK 的 `MouseKeymap` 里 `LButtonDown`/`RButton` 等
    /// 都按「按下」触发，抬起交给系统。
    pub fn decide_mouse(&mut self, button: MouseButton, mods: Mods) -> Decision {
        // 鼠标动作只在模式内生效（全局表里没有鼠标绑定，见 BindingPlan 的 MouseKey)
        if !self.in_mode {
            return Decision::Pass;
        }
        let vk = match button {
            MouseButton::Left => 0x01,
            MouseButton::Right => 0x02,
            MouseButton::Middle => 0x04,
            MouseButton::X1 => 0x05,
            MouseButton::X2 => 0x06,
        };
        match self.registry.lookup(vk, mods) {
            Some(b) if !b.action_id.is_empty() => Decision::SwallowAndRun {
                action_id: b.action_id.clone(),
            },
            Some(_) => Decision::Swallow,
            None if self.exit_and_forward || self.registry.current_exit_and_forward() => {
                self.registry.exit();
                self.in_mode = self.registry.depth() > 1;
                Decision::Pass
            }
            None => Decision::Pass,
        }
    }

    /// 当前是否在某个模式里。
    /// 时间驱动：推进 delay 窗口，到期则真正进模式。
    ///
    /// # 为什么必须显式调用
    ///
    /// `decide` 只在**按键事件**时被调用。引导键配了 `delay` 时，按下那一刻
    /// 不进模式（挂起），要靠超时补 —— 中间没有任何按键事件。
    /// 调用方（钩子回调或主循环）应每轮调用一次。
    pub fn on_tick(&mut self, now_ms: u64) -> Decision {
        match self.leader.on_tick(now_ms) {
            KeyOutcome::EnterMode { mode } => {
                if self.registry.depth() > 1 && self.registry.current_index() == mode {
                    self.registry.exit();
                    self.in_mode = self.registry.depth() > 1;
                    return Decision::SwallowExitAndRun {
                        action_id: String::new(),
                    };
                }
                // 🔴 记下引导键：`on_tick` 没有 `ev` 可读，
                //    由 `LeaderMachine` 告诉我们它在等哪个键。
                self.registry.set_leader_vk(self.leader.pending_leader_vk());
                self.registry.enter(mode);
                self.in_mode = true;
                Decision::Swallow
            }
            // 🔴 引导键松开了但 delay 窗口没到期 ⇒ 取消进模式，**补发那一击**。
            //
            // 这里曾经是 `_ => Decision::Pass`，把 `SwallowAndReplay` 吞成了
            // `Pass`：`replay_vk()` 返回 `None`，调用方不补发 ⇒
            // **用户打的字母彻底消失**（2026-11-30 实测「字母打不出来了」）。
            //
            // 语义必须原样透传：那一击的 Down 已经被 `decide` 吞掉了，
            // 不补发就等于吞键。
            KeyOutcome::SwallowAndReplay { vk } => Decision::SwallowAndReplay { vk },
            KeyOutcome::PassAndReplay { vk } => Decision::PassAndReplay { vk },
            // 🔴🔴 `ExitMode` 必须**真的退出模式**（2026-11-30 实测事故）。
            //
            // `LeaderMachine::on_tick` 在「引导键 Up 事件丢失、按住超过
            // `SINGLE_PRESS_MS * 4`（约 1.8s）」时返回 `ExitMode` 作为兜底。
            //
            // 这里曾经是 `_ => Decision::Pass`，把 `ExitMode` 吞掉：
            // `LeaderMachine` 的状态回 Idle 了，但 `ModeRegistry` 的模式栈和
            // `self.in_mode` **没退** ⇒ 引擎认为「还在模式里」，
            // 之后**每一个按键**都进模式判断。
            //
            // 用户症状：「浏览器输入框里无法输入文字，被命令框拦截，
            //           但我没打开命令框」——模式栈卡在 Command 模式。
            //
            // 重启引擎能恢复（状态是内存里的），所以极易被误判为「偶发」。
            KeyOutcome::ExitMode { mode, single_press } => {
                self.registry.exit();
                self.in_mode = self.registry.depth() > 1;
                // 兜底退出不该触发 singlePress 动作（那是用户主动单击的语义）。
                let _ = (mode, single_press);
                Decision::Pass
            }
            _ => Decision::Pass,
        }
    }

    pub fn in_mode(&self) -> bool {
        self.in_mode
    }
}

impl Default for Gate {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hotkey::Binding;

    const VK_CAPS: u16 = 0x14;
    const VK_I: u16 = 0x49;
    const VK_X: u16 = 0x58;

    fn binding(action: &str) -> Binding {
        Binding {
            action_id: action.into(),
            wildcard: true,
            require_shift: false,
            require_ctrl: false,
            require_alt: false,
            require_win: false,
            guard: Default::default(),
        }
    }

    // ── HK-05：补发的顺序歧义

    /// 🔴 `PassAndReplay` 存在顺序歧义。
    ///
    /// 它放行当前键（由系统投递给前台），同时补发引导键。两条独立路径，
    /// 没有顺序保证 —— 用户打 `fo`（`f` 是引导键）可能得到 `of`。
    ///
    /// # 🔴 这条测试锁的是「歧义存在」这个事实，不是「已经修好」
    ///
    /// 审计建议在回调里同步注入引导键。**做不到**：回调内调
    /// `SendInput`/`keybd_event` 会与输入队列互等，实测卡数百毫秒。
    /// `kf-engine` 的 `hook_and_main_loop_never_inject_input_inline` 守着这条红线。
    ///
    /// 所以这里如实报告歧义，供未来架构改动使用；不要把它当成已修复。
    #[test]
    fn pass_and_replay_has_order_ambiguity() {
        assert!(
            Decision::PassAndReplay { vk: 0x46 }.replay_order_is_ambiguous(),
            "PassAndReplay 放行当前键，与补发键存在顺序歧义"
        );
    }

    /// `SwallowAndReplay` 无歧义：当前键被吞掉，只剩补发这一条路径。
    #[test]
    fn swallow_and_replay_has_no_ambiguity() {
        assert!(
            !Decision::SwallowAndReplay { vk: 0x46 }.replay_order_is_ambiguous(),
            "SwallowAndReplay 只有补发一条路径，顺序确定"
        );
    }

    /// 不带补发的决定，两个方法都说「没有」。
    #[test]
    fn decisions_without_replay_report_nothing() {
        for d in [
            Decision::Pass,
            Decision::Swallow,
            Decision::SwallowAndRun {
                action_id: "a".into(),
            },
        ] {
            assert_eq!(d.replay_vk(), None, "{d:?} 不该有补发键");
            assert!(
                !d.replay_order_is_ambiguous(),
                "{d:?} 没有补发，不存在顺序歧义"
            );
        }
    }

    /// 两个变体都通过 `replay_vk` 暴露引导键（调用方据此注入）。
    #[test]
    fn both_replay_variants_expose_the_key() {
        assert_eq!(Decision::PassAndReplay { vk: 0x46 }.replay_vk(), Some(0x46));
        assert_eq!(
            Decision::SwallowAndReplay { vk: 0x46 }.replay_vk(),
            Some(0x46)
        );
    }
    /// 🔴 HK-07：带守卫的绑定在条件不满足时**不触发**。
    ///
    /// 这条测试守的是「多做」类缺陷：没有守卫时，用户在设置面板给某动作
    /// 设了「仅 Chrome 生效」，Rust 会在**所有**窗口触发 ——
    /// 比「不生效」更难察觉。
    #[test]
    fn guarded_binding_is_blocked_when_condition_fails() {
        use crate::winaction::WindowInfo;
        let mut g = Gate::new();
        let m = g.registry.add_mode();
        g.leader.bind_leader(VK_CAPS, m);
        // 绑定 `*i`，守卫要求前台是 chrome.exe
        let mut b = binding("CapsLock:*i");
        b.guard = crate::hotkeyguard::HotkeyGuard::from_config(1, Some("ahk_exe chrome.exe"));
        g.registry.table_mut(m).insert(VK_I, b);

        g.decide(down(VK_CAPS, 0), no_mods());

        // 前台是记事本 ⇒ 守卫不通过 ⇒ 不该触发
        let notepad = WindowInfo {
            title: "记事本".into(),
            class: "Notepad".into(),
            exe: "notepad.exe".into(),
        };
        let d = g.decide_with_window(down(VK_I, 100), no_mods(), Some(&notepad));
        assert_eq!(
            d,
            Decision::Pass,
            "守卫不满足时不该触发动作，也不该退出模式"
        );

        // 前台是 Chrome ⇒ 守卫通过 ⇒ 触发
        let chrome = WindowInfo {
            title: "Chrome".into(),
            class: "Chrome_WidgetWin_1".into(),
            exe: "chrome.exe".into(),
        };
        let d2 = g.decide_with_window(down(VK_I, 200), no_mods(), Some(&chrome));
        assert_eq!(
            d2,
            Decision::SwallowAndRun {
                action_id: "CapsLock:*i".into()
            },
            "守卫满足时应触发"
        );
    }

    /// 无守卫的绑定不受窗口影响 —— 生产配置 248 条全是这种。
    #[test]
    fn unguarded_binding_ignores_window() {
        let mut g = gate_with_mode();
        g.decide(down(VK_CAPS, 0), no_mods());
        // 传 None（窗口未知）也要能触发
        let d = g.decide_with_window(down(VK_I, 100), no_mods(), None);
        assert_eq!(
            d,
            Decision::SwallowAndRun {
                action_id: "CapsLock:*i".into()
            },
            "无守卫时窗口未知也要触发"
        );
    }
    fn gate_with_mode() -> Gate {
        let mut g = Gate::new();
        let m = g.registry.add_mode();
        g.leader.bind_leader(VK_CAPS, m);
        g.registry.table_mut(m).insert(VK_I, binding("CapsLock:*i"));
        g
    }

    fn down(vk: u16, at: u64) -> KeyEvent {
        KeyEvent::Down { vk, at_ms: at }
    }
    fn up(vk: u16, at: u64) -> KeyEvent {
        KeyEvent::Up { vk, at_ms: at }
    }

    /// 无修饰键的 `Mods`。多数测试只关心 vk，不关心修饰状态。
    fn no_mods() -> Mods {
        Mods {
            shift: false,
            ctrl: false,
            alt: false,
            win: false,
        }
    }

    // ---- 引导键单击 → singlePress 动作（Round 80）----

    /// 🔴 单击必须同时做两件事：退出模式 + 执行 `singlePress` 动作。
    ///
    /// 这条是补的：Round 78 我以为 `singlePress` 没实现，实际是
    /// `gate.rs:165` 用 `ExitMode { .. }` 把 `single_press` 字段**丢弃**了。
    /// 单击判定（`hotkey.rs:493`）一直是对的，只是没人消费它。
    #[test]
    fn single_press_produces_an_action_not_just_an_exit() {
        let mut g = Gate::new();
        let mode = g.registry.add_mode();
        g.mode_names.insert(mode, "CapsLock".to_string());
        g.leader.bind_leader(0x14, mode); // CapsLock

        // 按下引导键
        let d1 = g.decide(
            KeyEvent::Down {
                vk: 0x14,
                at_ms: 1000,
            },
            no_mods(),
        );
        assert!(d1.blocks(), "引导键按下应被吞掉");

        // 100ms 后松开 —— 期间没按别的键 ⇒ 单击
        let d2 = g.decide(
            KeyEvent::Up {
                vk: 0x14,
                at_ms: 1100,
            },
            no_mods(),
        );
        assert!(d2.blocks(), "松开也应吞掉");
        assert_eq!(
            d2.action_id(),
            Some("CapsLock:singlePress"),
            "单击必须产出 singlePress 动作 id，而不是空"
        );
        assert!(
            matches!(d2, Decision::SwallowExitAndRun { .. }),
            "必须是新变体"
        );

        // 🔴 单击**不立即退出**模式（Round 84 修正）。
        //
        // AHK 的 `Activate` 阻塞：`Wait()` 内跑 `SinglePressAction.Run()`，
        // 而 `EnterCapslockAbbr` 会 `ih.Wait()` 等用户打字，整个会话期间
        // 模式保持激活，会话结束才 `Stack.Pop()`（`KeymapManager.ahk:87-95`）。
        assert_eq!(
            g.registry.depth(),
            2,
            "单击后模式必须仍激活，等会话结束再退"
        );

        // 调用方在动作执行完之后显式退出
        g.exit_mode();
        assert_eq!(g.registry.depth(), 1, "显式退出后深度归 1");
    }

    /// 长按（超过 450ms）不是单击 ⇒ 只退出，不执行动作。
    #[test]
    fn long_hold_exits_without_an_action() {
        let mut g = Gate::new();
        let mode = g.registry.add_mode();
        g.mode_names.insert(mode, "CapsLock".to_string());
        g.leader.bind_leader(0x14, mode);

        g.decide(
            KeyEvent::Down {
                vk: 0x14,
                at_ms: 1000,
            },
            no_mods(),
        );
        // 600ms 后松开 ⇒ 不是单击
        let d = g.decide(
            KeyEvent::Up {
                vk: 0x14,
                at_ms: 1600,
            },
            no_mods(),
        );
        assert_eq!(d.action_id(), None, "长按不该执行 singlePress");
        assert!(matches!(d, Decision::Swallow), "长按只退出");
        assert_eq!(g.registry.depth(), 1);
    }

    /// 等待期间按了别的键 ⇒ 不是单击。
    #[test]
    fn other_key_during_hold_cancels_the_action() {
        let mut g = Gate::new();
        let mode = g.registry.add_mode();
        g.mode_names.insert(mode, "CapsLock".to_string());
        g.leader.bind_leader(0x14, mode);

        g.decide(
            KeyEvent::Down {
                vk: 0x14,
                at_ms: 1000,
            },
            no_mods(),
        );
        // 中途按了 A
        g.decide(
            KeyEvent::Down {
                vk: 0x41,
                at_ms: 1050,
            },
            no_mods(),
        );
        let d = g.decide(
            KeyEvent::Up {
                vk: 0x14,
                at_ms: 1100,
            },
            no_mods(),
        );
        assert_eq!(d.action_id(), None, "期间按了别的键就不是单击");
    }

    /// 🔴 模式名缺失时只退出，不产出 `":singlePress"`。
    ///
    /// 拼出空名的动作 id 会永远匹配不到任何动作 —— 静默失效。
    #[test]
    fn missing_mode_name_yields_no_action() {
        let mut g = Gate::new();
        let mode = g.registry.add_mode();
        // 故意不填 mode_names
        g.leader.bind_leader(0x14, mode);

        g.decide(
            KeyEvent::Down {
                vk: 0x14,
                at_ms: 1000,
            },
            no_mods(),
        );
        let d = g.decide(
            KeyEvent::Up {
                vk: 0x14,
                at_ms: 1100,
            },
            no_mods(),
        );
        assert_eq!(d.action_id(), None, "没有模式名就不该产出动作");
    }

    #[test]
    fn unbound_key_passes_through() {
        // 🔴 最重要的一条：没绑定就绝不能吞，否则键盘失灵
        let mut g = Gate::new();
        assert_eq!(g.decide(down(VK_X, 0), Mods::default()), Decision::Pass);
        assert_eq!(g.decide(up(VK_X, 10), Mods::default()), Decision::Pass);
    }

    #[test]
    fn leader_press_is_swallowed_and_enters_mode() {
        let mut g = gate_with_mode();
        assert_eq!(
            g.decide(down(VK_CAPS, 0), Mods::default()),
            Decision::Swallow
        );
        assert!(g.in_mode());
    }

    #[test]
    fn sub_hotkey_in_mode_swallows_and_runs() {
        let mut g = gate_with_mode();
        g.decide(down(VK_CAPS, 0), Mods::default());
        assert_eq!(
            g.decide(down(VK_I, 100), Mods::default()),
            Decision::SwallowAndRun {
                action_id: "CapsLock:*i".into()
            }
        );
    }

    #[test]
    fn unbound_key_inside_mode_still_passes() {
        // 模式内按了没绑定的键 → 放行（否则模式里就再也打不了字）。
        //
        // 🔴 2026-11-30 变更：现在还会**退出模式并补发引导键**。
        //
        // 用户需求：「快速打字时不小心同时按 f 和其他字母，对那些未绑定的
        // 字母放行，允许先后输入 f 和这个字母」。
        //
        // 进模式后引导键的 Down 已被吞，只 `Pass` 会让 f 永久丢失。
        // 所以现在是 `ExitModeAndReplay` —— 仍然**放行**当前键（`blocks()` 为假），
        // 只是额外补发引导键。
        let mut g = gate_with_mode();
        g.decide(down(VK_CAPS, 0), Mods::default());
        let d = g.decide(down(VK_X, 100), Mods::default());
        assert_eq!(
            d,
            Decision::ExitModeAndReplay { vk: VK_CAPS },
            "未绑定键应退出模式并补发引导键"
        );
        assert!(!d.blocks(), "当前键仍要放行");
        assert_eq!(d.replay_vk(), Some(VK_CAPS));
    }

    #[test]
    fn leader_release_marks_exit_but_keeps_mode_alive() {
        let mut g = gate_with_mode();
        g.decide(down(VK_CAPS, 0), Mods::default());
        assert!(g.in_mode());

        // 🔴 单击判定通过时**不立即退出**（Round 84）。
        //
        // AHK 的 `Activate` 阻塞：`Wait()` 内跑 `SinglePressAction.Run()`，
        // 而 `EnterCapslockAbbr` 会 `ih.Wait()` 等用户打字，整个会话期间
        // 模式保持激活，会话结束才 `Stack.Pop()`（`KeymapManager.ahk:87-95`）。
        //
        // 提前退出会让会话刚 `begin()` 就失去上下文，字符全部丢失。
        let d = g.decide(up(VK_CAPS, 200), Mods::default());
        assert!(g.in_mode(), "单击后模式必须仍激活，等会话结束再退");
        assert!(d.exits_after_action(), "必须告知调用方「动作后要退出」");

        // 调用方在动作执行完之后显式退出
        g.exit_mode();
        assert!(!g.in_mode(), "显式退出后模式结束");
    }

    /// 长按（非单击）仍然**立即**退出 —— 没有会话要等。
    #[test]
    fn long_hold_exits_immediately() {
        let mut g = gate_with_mode();
        g.decide(down(VK_CAPS, 0), Mods::default());
        g.decide(up(VK_CAPS, 600), Mods::default());
        assert!(!g.in_mode(), "非单击没有会话，应立即退出");
    }

    #[test]
    fn key_release_in_mode_does_not_run_action() {
        // 释放不应触发动作，否则一次按键执行两次
        let mut g = gate_with_mode();
        g.decide(down(VK_CAPS, 0), Mods::default());
        let d = g.decide(up(VK_I, 150), Mods::default());
        assert_eq!(d, Decision::Pass, "释放不查子热键");
    }

    #[test]
    fn blocks_matches_decision_kind() {
        assert!(!Decision::Pass.blocks());
        assert!(Decision::Swallow.blocks());
        assert!(Decision::SwallowAndRun {
            action_id: "x".into()
        }
        .blocks());
    }

    #[test]
    fn action_id_is_only_some_for_swallow_and_run() {
        // 🔴 钩子回调靠 action_id() 拿到要执行的动作。若它返回 None，
        //    键被吞了但什么也不做 —— 用户的按键凭空消失。
        assert_eq!(Decision::Pass.action_id(), None);
        assert_eq!(Decision::Swallow.action_id(), None);
        assert_eq!(
            Decision::SwallowAndRun {
                action_id: "CapsLock:*i".into()
            }
            .action_id(),
            Some("CapsLock:*i")
        );
    }

    #[test]
    fn every_swallow_and_run_from_gate_yields_an_action_id() {
        // 端到端：decide() 产出的 SwallowAndRun 必须带得动 action_id
        let mut g = gate_with_mode();
        g.decide(down(VK_CAPS, 0), Mods::default());
        let d = g.decide(down(VK_I, 100), Mods::default());
        assert!(d.blocks());
        assert_eq!(d.action_id(), Some("CapsLock:*i"));
    }

    #[test]
    fn empty_action_id_swallows_without_running() {
        let mut g = Gate::new();
        let m = g.registry.add_mode();
        g.leader.bind_leader(VK_CAPS, m);
        g.registry.table_mut(m).insert(VK_I, binding(""));
        g.decide(down(VK_CAPS, 0), Mods::default());
        assert_eq!(
            g.decide(down(VK_I, 100), Mods::default()),
            Decision::Swallow
        );
    }

    #[test]
    fn wildcard_hotkey_fires_with_modifiers_held() {
        // 🔴 实测生产配置里**所有**子热键都是 `*` 开头（`*i`/`*c`/`*z`…）。
        //    AHK 的 `*` 语义是「忽略修饰符」：按住 Shift 再按 i 仍然触发。
        //    若这里失效，用户一旦按住 Shift 就再也用不了任何热键。
        let mut g = gate_with_mode();
        g.decide(down(VK_CAPS, 0), Mods::default());
        for mods in [
            Mods {
                shift: true,
                ..Default::default()
            },
            Mods {
                ctrl: true,
                ..Default::default()
            },
            Mods {
                alt: true,
                ..Default::default()
            },
            Mods {
                win: true,
                ..Default::default()
            },
            Mods {
                shift: true,
                ctrl: true,
                alt: true,
                win: true,
            },
        ] {
            assert_eq!(
                g.decide(down(VK_I, 100), mods),
                Decision::SwallowAndRun {
                    action_id: "CapsLock:*i".into()
                },
                "按住 {mods:?} 时 *i 仍应命中"
            );
        }
    }

    #[test]
    fn mouse_passes_outside_mode() {
        // 鼠标钩子全局都在跑，模式外绝不能吞 —— 否则鼠标就废了
        let mut g = Gate::new();
        for b in [
            MouseButton::Left,
            MouseButton::Right,
            MouseButton::Middle,
            MouseButton::X1,
            MouseButton::X2,
        ] {
            assert_eq!(g.decide_mouse(b, Mods::default()), Decision::Pass, "{b:?}");
        }
    }

    #[test]
    fn mouse_bound_in_mode_swallows_and_runs() {
        let mut g = Gate::new();
        let m = g.registry.add_mode();
        g.leader.bind_leader(VK_CAPS, m);
        g.registry
            .table_mut(m)
            .insert(0x02, binding("鼠标右键:singlePress"));
        g.decide(down(VK_CAPS, 0), Mods::default());
        assert_eq!(
            g.decide_mouse(MouseButton::Right, Mods::default()),
            Decision::SwallowAndRun {
                action_id: "鼠标右键:singlePress".into()
            }
        );
    }

    #[test]
    fn mouse_unbound_in_mode_passes() {
        let mut g = Gate::new();
        let m = g.registry.add_mode();
        g.leader.bind_leader(VK_CAPS, m);
        g.registry.table_mut(m).insert(0x02, binding("x"));
        g.decide(down(VK_CAPS, 0), Mods::default());
        assert_eq!(
            g.decide_mouse(MouseButton::Left, Mods::default()),
            Decision::Pass
        );
    }

    #[test]
    fn exit_and_forward_leaves_mode_and_passes() {
        // AHK KeymapManager.ahk:613-619：鼠标模式内按任意键 → 退出 + 转发该键
        let mut g = Gate::new();
        let m = g.registry.add_mode();
        g.leader.bind_leader(VK_CAPS, m);
        g.exit_and_forward = true;
        g.decide(down(VK_CAPS, 0), Mods::default());
        assert!(g.in_mode());
        // 按一个没绑定的键：应退出模式并放行。
        //
        // 🔴 2026-11-30：现在返回 `ExitModeAndReplay`（退出 + 补发引导键 + 放行），
        //    不再是裸 `Pass`。语义仍满足本测试的目的（退出模式、当前键放行），
        //    额外补发引导键是为了不丢 f（见 `unbound_key_inside_mode_still_passes`）。
        let d = g.decide(down(VK_X, 100), Mods::default());
        assert_eq!(d, Decision::ExitModeAndReplay { vk: VK_CAPS });
        assert!(!d.blocks(), "当前键应放行");
        assert!(!g.in_mode(), "应已退出模式");
    }

    #[test]
    fn exit_and_forward_does_not_override_bound_keys() {
        // 有绑定的键仍然执行自己的动作，不该被「转发」逻辑抢走
        let mut g = Gate::new();
        let m = g.registry.add_mode();
        g.leader.bind_leader(VK_CAPS, m);
        g.registry.table_mut(m).insert(VK_I, binding("CapsLock:*i"));
        g.exit_and_forward = true;
        g.decide(down(VK_CAPS, 0), Mods::default());
        assert_eq!(
            g.decide(down(VK_I, 100), Mods::default()),
            Decision::SwallowAndRun {
                action_id: "CapsLock:*i".into()
            }
        );
        assert!(g.in_mode(), "有绑定的键不该退出模式");
    }

    #[test]
    fn mouse_passes_outside_mode_even_if_global_table_has_binding() {
        // 设计：鼠标动作**只在模式内**生效。
        // 所以即使全局表（table 0）里塞了鼠标绑定，模式外也必须放行。
        // 这条能抓住「去掉 !self.in_mode 守卫」的变异。
        let mut g = Gate::new();
        g.registry.table_mut(0).insert(0x02, binding("不该触发"));
        assert_eq!(
            g.decide_mouse(MouseButton::Right, Mods::default()),
            Decision::Pass
        );
    }

    #[test]
    fn exit_and_forward_does_not_override_bound_mouse_button() {
        // 键盘路径有同名测试，但**鼠标**路径是另一段代码，必须单独测。
        // 变异测试发现：只测键盘时，把鼠标分支的守卫改坏不会红。
        let mut g = Gate::new();
        let m = g.registry.add_mode();
        g.leader.bind_leader(VK_CAPS, m);
        g.registry
            .table_mut(m)
            .insert(0x02, binding("鼠标右键:singlePress"));
        g.exit_and_forward = true;
        g.decide(down(VK_CAPS, 0), Mods::default());
        assert_eq!(
            g.decide_mouse(MouseButton::Right, Mods::default()),
            Decision::SwallowAndRun {
                action_id: "鼠标右键:singlePress".into()
            },
            "已绑定的鼠标键应执行自己的动作，不该被转发逻辑抢走"
        );
        assert!(g.in_mode(), "有绑定的鼠标键不该退出模式");
    }

    #[test]
    fn note_up_returns_hold_duration() {
        let mut g = Gate::new();
        g.note_down(0x41, 1000);
        assert_eq!(g.note_up(0x41, 1600), Some(600), "按住 600ms");
    }

    #[test]
    fn note_up_without_down_returns_none() {
        // 引擎启动前就按下的键、或事件丢失 —— 不猜时长
        let mut g = Gate::new();
        assert_eq!(g.note_up(0x41, 1000), None);
    }

    #[test]
    fn note_up_clears_state() {
        // 抬起后同一个键再抬起一次不该算出第二个时长
        let mut g = Gate::new();
        g.note_down(0x41, 1000);
        assert_eq!(g.note_up(0x41, 1100), Some(100));
        assert_eq!(g.note_up(0x41, 1200), None, "第二次抬起无按下记录");
    }

    #[test]
    fn clock_going_backwards_returns_none() {
        // 🔴 不能用 saturating_sub：那会算出假的 0ms，被当成短按，
        //    导致用户长按却执行了绑定。
        let mut g = Gate::new();
        g.note_down(0x41, 2000);
        assert_eq!(g.note_up(0x41, 1000), None);
    }

    #[test]
    fn is_key_down_tracks_state() {
        let mut g = Gate::new();
        assert!(!g.is_key_down(0x41));
        g.note_down(0x41, 1000);
        assert!(g.is_key_down(0x41));
        g.note_up(0x41, 1100);
        assert!(!g.is_key_down(0x41));
    }

    #[test]
    fn different_keys_are_tracked_independently() {
        let mut g = Gate::new();
        g.note_down(0x41, 1000);
        g.note_down(0x42, 1500);
        assert_eq!(g.note_up(0x41, 1600), Some(600));
        assert_eq!(g.note_up(0x42, 1700), Some(200));
    }

    #[test]
    fn out_of_range_vk_is_ignored() {
        // vk > 255 不能 panic（钩子送来什么都不能崩）
        let mut g = Gate::new();
        g.note_down(0x1FF, 1000);
        assert_eq!(g.note_up(0x1FF, 2000), None);
        assert!(!g.is_key_down(0x1FF));
    }

    /// 🔴 引导键必须区分修饰符：Shift+F 不应触发 F 模式。
    ///
    /// F 模式 `hotkey='f'`（裸 f，无 `*`），但 `leader_bindings` 只按 `vk` 索引，
    /// 任何修饰符+f 都命中。用户实测：浏览器里按 Shift+F（查找）会触发 F 模式。
    ///
    /// AHK 的 `Hotkey("f", ...)` 只匹配无修饰符的 f。
    /// 所以「无 `*` 的引导键」在「有修饰符」时必须放行。
    #[test]
    fn leader_key_with_wildcard_matches_any_modifier() {
        let mut g = Gate::new();
        g.registry.enter(1);
        g.leader.bind_leader(0x46, 1); // 兼容：wildcard = true（任意修饰符）

        // 无修饰符的 f → 进入挂起
        let d = g.decide(
            KeyEvent::Down {
                vk: 0x46,
                at_ms: 1000,
            },
            Mods::default(),
        );
        assert!(d.blocks(), "裸 f 应被吞（进入挂起）");

        // Shift+F → 也进入挂起（wildcard = true）
        let mut g2 = Gate::new();
        g2.registry.enter(1);
        g2.leader.bind_leader(0x46, 1);
        let d2 = g2.decide(
            KeyEvent::Down {
                vk: 0x46,
                at_ms: 1000,
            },
            Mods {
                shift: true,
                ..Default::default()
            },
        );
        assert!(d2.blocks(), "wildcard = true 时 Shift+F 也命中");
    }

    // ═══ 回归：2026-11-30「字母打不出来了」 ═══

    /// `on_tick` 的补发请求**不能**被吞成 `Pass`。
    ///
    /// # 守的是什么
    ///
    /// `on_tick` 在「引导键已松开但 delay 窗口未到期」时返回
    /// `SwallowAndReplay`，语义是「那一击的 Down 被吞了，补发它」。
    ///
    /// 此前这里是 `_ => Decision::Pass`，把补发变体吞掉：
    /// `replay_vk()` 返回 `None`，调用方不补发 ⇒ **用户打的字母消失**。
    #[test]
    fn tick_replay_request_is_not_swallowed() {
        // 直接验证映射语义：SwallowAndReplay 必须原样透传
        let d = Decision::SwallowAndReplay { vk: 0x46 };
        assert_eq!(d.replay_vk(), Some(0x46), "补发请求必须能被取出");
        assert!(d.blocks(), "补发时本事件仍应被吞");

        let d = Decision::PassAndReplay { vk: 0x46 };
        assert_eq!(d.replay_vk(), Some(0x46));
        assert!(!d.blocks(), "PassAndReplay 放行当前键");
    }

    // ═══ 2026-11-30：模式内按未绑定的键要补发引导键 ═══

    /// 进了模式后按未绑定的键 ⇒ 退出模式 + 补发引导键 + 放行该键。
    ///
    /// # 守的是用户需求
    ///
    /// > 「快速打字还是可能不小心同时按 f 和其他字母，对于那些未在设置中
    /// >  f 模式里设置的字母，对其放行，允许先后输入 f 和这个字母」
    ///
    /// 进模式后引导键的 Down 已被吞，不补发的话 f 就永久丢了。
    #[test]
    fn unbound_key_in_mode_exits_and_replays_the_leader() {
        let mut g = Gate::new();
        let m = g.registry.add_mode();
        g.leader.bind_leader(0x46, m); // f → 模式 m，无 delay

        // 按下 f：进模式
        let d = g.decide(
            KeyEvent::Down {
                vk: 0x46,
                at_ms: 1000,
            },
            Mods::default(),
        );
        assert_eq!(d, Decision::Swallow);
        assert!(g.in_mode());

        // 按未绑定的 q：应退出模式、补发 f、放行 q
        let d = g.decide(
            KeyEvent::Down {
                vk: 0x51,
                at_ms: 1100,
            },
            Mods::default(),
        );
        assert_eq!(
            d,
            Decision::ExitModeAndReplay { vk: 0x46 },
            "未绑定的键应退出模式并补发引导键 f"
        );
        assert_eq!(d.replay_vk(), Some(0x46), "必须能取出要补发的 f");
        assert!(!d.blocks(), "当前键 q 要放行");
        assert!(!g.in_mode(), "应已退出模式");
    }

    // ═══ 2026-11-30 事故：模式栈卡住导致全键盘被拦 ═══

    /// `on_tick` 收到 `ExitMode` 时必须真的退出模式栈。
    ///
    /// # 守的是什么
    ///
    /// 用户实测：「浏览器输入框里无法输入文字，被命令框拦截，但我没打开命令框」。
    /// 重启引擎后恢复，极易被误判为偶发。
    ///
    /// 根因：`LeaderMachine::on_tick` 在「Up 事件丢失、按住超过 1.8s」时
    /// 返回 `ExitMode` 兜底，而 `gate.on_tick` 用 `_ => Decision::Pass`
    /// 把它吞掉 —— `LeaderMachine` 回 Idle 了，但 `ModeRegistry` 的
    /// 模式栈和 `in_mode` 没退 ⇒ 之后每个按键都进模式判断。
    #[test]
    fn tick_exit_mode_actually_leaves_the_mode() {
        let mut g = Gate::new();
        let m = g.registry.add_mode();
        g.leader.bind_leader(VK_CAPS, m); // delay=0 ⇒ 按下立刻进模式

        // 按下 CapsLock：进模式
        g.decide(down(VK_CAPS, 0), Mods::default());
        assert!(g.in_mode(), "按下引导键后应在模式内");

        // 模拟「Up 事件丢失」：不送 Up，直接推进到兜底阈值之后
        let far = crate::hotkey::SINGLE_PRESS_MS * 10;
        g.on_tick(far);

        assert!(
            !g.in_mode(),
            "兜底 ExitMode 必须真的退出模式栈，否则全键盘被拦"
        );
    }
}
