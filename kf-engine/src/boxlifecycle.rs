//! 命令框生命周期的**唯一决策出口**。
//!
//! # ⚠️ 改动禁区（先读这张表再动手）
//!
//! 这里的每一条都对应一次**真实回归**，都让用户实际踩到了。
//! 改这个模块或它周围的主循环前，逐条对照：
//!
//! | # | 不变量 | 破坏后的症状 | 回归测试 |
//! |---|---|---|---|
//! | 1 | 出栈那一轮**不许**关框（`just_exited_mode`） | 按 CapsLock 框闪一下就没了，show 音效听不见 | `the_round_that_exited_the_mode_does_not_close_the_box` |
//! | 2 | 待收尾命令未到期时**不许**被「再按引导键」抢关 | 输入 `fe` 的最后一击，框立刻消失 | `pending_command_is_not_closed_early_by_the_reopen_rule` |
//! | 3 | 关闭后**必须**同步 `ABBR.mark_hidden()` + `clear_focus()` | `is_visible()` 恒真 ⇒ 每轮再关 ⇒ cancel 音效无限循环，只能杀进程 | `closing_once_leaves_nothing_pending` |
//! | 4 | 取走待执行命令后**不许**再返回 `ExecutePending` | 命令每轮重放，音效刷屏 | `executing_clears_the_pending_slot` |
//! | 5 | `Finished` **无**音效，`UserCancel` **有**音效 | 正常执行完也响 cancel，用户以为出错了 | `finished_close_is_silent` |
//! | 6 | `FINISH_DELAY_MS` 不许设 0 | ≤1 帧有丢终止字符的风险 | `session.rs` 的 `assert_eq!(FINISH_DELAY_MS, 30)` |
//!
//! ## 第 3 条是最贵的一条
//!
//! 它不在 `decide()` 里，而在**调用方**（`main.rs` 的两个分支）。
//! `decide()` 是纯函数、只看输入，测试再全也覆盖不到「调用方忘了同步状态」。
//! 2026-11-30 解耦时就是这样漏的：`decide` 的 12 个测试全绿，
//! 但主循环漏了 `mark_hidden()`，线上立刻无限循环。
//!
//! 🔴 **改 `decide` 的返回值时，必须同步检查 `main.rs` 里对应的 `match` 分支。**
//!
//! ## 第 5 条的音效语义来自协议
//!
//! `0x403`（取消）带音效、`0x402`（收尾）不带，见 `command-input/src/protocol.rs`
//! 与 AHK `type9_keyflux.ahk:77-96`。改这里等于改协议，要三处一起动。
//!
//! # 为什么要有这个模块
//!
//! 这个 bug 修了六轮才收敛，根因不在音频、不在钩子，而在**关闭判定散落四处**：
//!
//! | 原位置 | 判定 |
//! |---|---|
//! | `main.rs` 旧 L2668 | `take_cancel()` |
//! | `main.rs` 旧 L2675 | `take_close()` |
//! | `main.rs` 旧 L2789 | `is_visible() && gate_depth() <= 1` |
//! | `main.rs` 旧 L3123 | 执行后 `hide()` |
//!
//! 四处**互不知情**。修好其中一处，另一处就在同一轮里抢先执行 ——
//! 实测症状：
//!
//! - 修 `just_exited_mode` 后，命令框能留住了，但输入完整命令时又被
//!   「再按引导键」那条判定抢关，比 `FINISH_DELAY_MS` 走完还早。
//! - 用户看到「最后一个字母输入的瞬间命令框就关闭并执行了」。
//!
//! 把它们收进一个**纯函数**，好处是：
//!
//! 1. 决策可以穷举测试（本模块的测试就是那六轮 bug 的回归集）。
//! 2. 新增路径必须先经过 `decide`，绕不过去。
//! 3. 主循环里只剩「喂输入 → 拿动作 → 执行」，不再有判定。
//!
//! # 与 AHK 的对应
//!
//! AHK 侧没有这层抽象 —— 它靠 `InputHook` 的**阻塞语义**天然串行：
//! `EnterCapslockAbbr` 里 `ih.Wait()` 阻塞到会话结束，再按 CapsLock 进不来。
//! Rust 的动作是非阻塞的（只置标志），所以必须自己维护状态机。
//!
//! 三个收尾原因对应 AHK 的三条消息：
//!
//! | 原因 | 协议 | 音效 | AHK 对应 |
//! |---|---|---|---|
//! | [`CloseReason::UserCancel`] | `0x403` | 有（cancel.wav） | `CANCEL_COMMAND_INPUT` |
//! | [`CloseReason::Finished`] | `0x402` | 无 | `HIDE_COMMAND_INPUT` |
//! | [`CloseReason::SearchCancel`] | `0x403` | 有 | 搜索模式的 Esc |

/// 命中命令后的收尾延迟（ms）。
///
/// 与 AHK `CommandInputHooks.FinishDelayMs := 30` 一致。
///
/// # ⚠️ 改动禁区第 6 条：不要设 0，也不要随手调大
///
/// 这个数字同时被两个相反的约束夹着：
///
/// | 值 | 后果 |
/// |---|---|
/// | **0 / ≤1 帧（<17ms）** | 终止字符来不及上屏 ⇒ 用户看到「最后一个字母不显示」 |
/// | **150ms** | AHK 首版的值，被用户判为「太慢」 |
/// | **30ms（当前）** | ≈2 帧（60Hz），既保证上屏又不拖沓 |
///
/// 原因：终止字符要经 `EchoTerminalChar` 补投，而「投递 → 命令框处理 → 绘制」
/// 需要 1~2 个绘制周期。投完立刻隐藏，那个字符就丢了。
///
/// 🔴 用户实测反馈过「能看清 fe 了，但停留太久」—— 那是**动作执行慢**，
///    不是这个常量的问题。调它之前先量 PENDING → RUN-START → HIDE 三段耗时。
pub const FINISH_DELAY_MS: u64 = 30;

/// 命令框为什么关。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseReason {
    /// 用户主动取消：Esc、再按引导键。**有 cancel 音效**。
    UserCancel,
    /// 命中命令、执行完毕。**无音效**（AHK 的 `HIDE_COMMAND_INPUT`）。
    Finished,
    /// 搜索模式下的 Esc。**有 cancel 音效**。
    ///
    /// 目前搜索模式的 Esc 由 `esearchcmd` 直接调 `commandbox::cancel()`，
    /// 还没并进来。保留这个变体是为了让三个收尾原因在类型上完整 ——
    /// 将来迁移时不必改 `plays_cancel_sound` 的穷举。
    #[allow(dead_code)]
    SearchCancel,
}

impl CloseReason {
    /// 该原因是否播放 cancel 音效。
    ///
    /// 判据来自协议：`0x403` 带音效、`0x402` 不带
    /// （`command-input/src/protocol.rs` 与 AHK `type9_keyflux.ahk:77-96`）。
    pub fn plays_cancel_sound(self) -> bool {
        matches!(self, CloseReason::UserCancel | CloseReason::SearchCancel)
    }
}

/// 主循环该对命令框做什么。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoxAction {
    /// 什么都不做。
    None,
    /// 关闭命令框。
    Close(CloseReason),
    /// 到点执行待收尾的命令，执行完再关。
    ExecutePending { scope: String, command: String },
}

/// 一轮的输入信号。
///
/// 全部是**观察值**，不是命令 —— `decide` 只读它，不改任何外部状态。
#[derive(Debug, Clone, Default)]
pub struct BoxInput {
    /// 用户取消请求（`ABBR.take_cancel()`）。
    pub cancel_requested: bool,
    /// 普通收尾请求（`ABBR.take_close()`）。
    pub close_requested: bool,
    /// 命令框当前是否可见。
    pub visible: bool,
    /// 模式栈深度。
    pub gate_depth: usize,
    /// 本轮是否刚执行过「单击后的模式出栈」。
    ///
    /// 出栈那一轮**不能**关框：出栈是「这一击结束了，框留着等用户打字」，
    /// 而关框是「用户又按了一次，不要了」。两者语义相反，
    /// 但 `is_visible() && depth <= 1` 在两个时刻都为真。
    pub just_exited_mode: bool,
    /// 当前是否在缩写会话里。
    ///
    /// 目前 `decide` 不直接用它 —— 会话状态已经隐含在 `visible` 与
    /// `gate_depth` 里。保留是因为它是**观察值**，将来若需要「会话已结束
    /// 但框还在」这类判定时必须有它；删掉会让那类判定又退回读全局。
    #[allow(dead_code)]
    pub session_active: bool,
}

/// 命令框生命周期状态机。
///
/// 只在主循环里存在一份；钩子回调**不碰**它。
#[derive(Debug, Default)]
pub struct BoxLifecycle {
    /// 待收尾的命令：`(scope, command, 到期时刻 ms)`。
    pending: Option<(String, String, u64)>,
}

impl BoxLifecycle {
    pub fn new() -> Self {
        Self { pending: None }
    }

    /// 登记一条待收尾命令（命中精确层时调用）。
    ///
    /// `now_ms` 与调用方时钟同源。到期后 `decide` 返回
    /// [`BoxAction::ExecutePending`]。
    pub fn schedule_execute(&mut self, scope: String, command: String, now_ms: u64) {
        self.pending = Some((scope, command, now_ms.saturating_add(FINISH_DELAY_MS)));
    }

    /// 立即执行（回车选候选、点选回推用）。
    ///
    /// 与 [`Self::schedule_execute`] 共用同一个槽位，避免两套执行逻辑漂移 ——
    /// AHK 侧也只有一条 `FinishCapslockAbbr`。
    pub fn execute_now(&mut self, scope: String, command: String) {
        self.pending = Some((scope, command, 0));
    }

    /// 是否有待收尾命令。
    ///
    /// 主循环目前用 `decide` 的返回值判断，不需要单独问。
    /// 保留给测试与将来的调试面板。
    #[allow(dead_code)]
    pub fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// 取走待收尾命令（执行完后由调用方清理）。
    pub fn take_pending(&mut self) -> Option<(String, String)> {
        self.pending.take().map(|(s, c, _)| (s, c))
    }

    /// 会话结束时清空（Esc / 超时等非执行路径）。
    ///
    /// 主循环目前靠 `decide` 在 cancel/close 分支内部清空，不需要单独调。
    /// 保留是给「超时会话」这类不走 decide 的收尾路径用，以及测试。
    #[allow(dead_code)]
    pub fn clear_pending(&mut self) {
        self.pending = None;
    }

    /// **唯一的关闭决策点。**
    ///
    /// 优先级从上到下，先命中先返回：
    ///
    /// 1. 用户取消 → 立刻关（带音效）
    /// 2. 普通收尾请求 → 立刻关（无音效）
    /// 3. 待收尾命令到期 → 执行并关
    /// 4. 待收尾命令未到期 → **什么都不做**（关键：不许被第 5 条抢关）
    /// 5. 再按引导键（可见 且 深度 ≤1 且 非出栈轮）→ 取消关闭
    ///
    /// # 第 4 条为什么必须在第 5 条之前
    ///
    /// 这就是本次 bug 的正解。命中命令后 `abbr_session.end()` 让 `gate_depth`
    /// 降到 1，但 `visible` 此刻仍为真，于是第 5 条判定成立、抢在 30ms 之前关框。
    /// 只要还有待收尾命令，任何「再按引导键」的推断都是错的。
    pub fn decide(&mut self, input: &BoxInput, now_ms: u64) -> BoxAction {
        // 1. 用户取消
        if input.cancel_requested {
            self.pending = None;
            return BoxAction::Close(CloseReason::UserCancel);
        }
        // 2. 普通收尾
        if input.close_requested {
            self.pending = None;
            return BoxAction::Close(CloseReason::Finished);
        }
        // 3 / 4. 待收尾命令
        if let Some((scope, command, due)) = self.pending.clone() {
            if now_ms >= due {
                return BoxAction::ExecutePending { scope, command };
            }
            // 未到期：静默等待，**不许**落到下面的「再按引导键」判定。
            return BoxAction::None;
        }
        // 5. 再按引导键
        if !input.just_exited_mode && input.visible && input.gate_depth <= 1 {
            return BoxAction::Close(CloseReason::UserCancel);
        }
        BoxAction::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> BoxInput {
        BoxInput {
            visible: true,
            gate_depth: 1,
            ..BoxInput::default()
        }
    }

    // ── 回归：六轮 bug 的实际症状 ──

    /// 命中命令后的 30ms 内，**不许**被「再按引导键」抢关。
    ///
    /// 这是 2026-11-30 用户实测的那个 bug：输入 `fe` 的最后一个字母，
    /// 命令框在 `FINISH_DELAY_MS` 走完之前就关了。
    #[test]
    fn pending_command_is_not_closed_early_by_the_reopen_rule() {
        let mut lc = BoxLifecycle::new();
        lc.schedule_execute("capslock".into(), "fe".into(), 1000);
        // 此刻 visible 仍为真、深度已降到 1 —— 第 5 条会命中，但第 4 条先挡住。
        let a = lc.decide(&input(), 1010);
        assert_eq!(a, BoxAction::None, "未到期时不该关框");
    }

    /// 到期后执行并关。
    #[test]
    fn pending_command_executes_once_due() {
        let mut lc = BoxLifecycle::new();
        lc.schedule_execute("capslock".into(), "fe".into(), 1000);
        let a = lc.decide(&input(), 1000 + FINISH_DELAY_MS);
        assert_eq!(
            a,
            BoxAction::ExecutePending {
                scope: "capslock".into(),
                command: "fe".into()
            }
        );
    }

    /// 弹出那一轮（刚出栈）不该关框。
    ///
    /// 这是第一个 bug：`SwallowExitAndRun` 打开命令框后同一轮 `take_pending_exit`
    /// 把深度弹到 1，`visible && depth <= 1` 成立 ⇒ 立刻 cancel。
    #[test]
    fn the_round_that_exited_the_mode_does_not_close_the_box() {
        let mut lc = BoxLifecycle::new();
        let i = BoxInput {
            just_exited_mode: true,
            ..input()
        };
        assert_eq!(lc.decide(&i, 1000), BoxAction::None);
    }

    /// 出栈之后的下一轮，用户真按了引导键 → 关（带音效）。
    #[test]
    fn pressing_the_guide_key_again_closes_with_sound() {
        let mut lc = BoxLifecycle::new();
        let a = lc.decide(&input(), 1000);
        assert_eq!(a, BoxAction::Close(CloseReason::UserCancel));
        assert!(CloseReason::UserCancel.plays_cancel_sound());
    }

    /// 命令框不可见时，深度 ≤1 也不该产生动作。
    #[test]
    fn an_invisible_box_is_left_alone() {
        let mut lc = BoxLifecycle::new();
        let i = BoxInput {
            visible: false,
            ..input()
        };
        assert_eq!(lc.decide(&i, 1000), BoxAction::None);
    }

    /// 深度 > 1（还在引导键模式里）不关框。
    #[test]
    fn a_deeper_gate_keeps_the_box_open() {
        let mut lc = BoxLifecycle::new();
        let i = BoxInput {
            gate_depth: 2,
            ..input()
        };
        assert_eq!(lc.decide(&i, 1000), BoxAction::None);
    }

    // ── 三条收尾路径的优先级 ──

    /// 用户取消优先于待收尾命令：Esc 要能打断正在等待的收尾。
    #[test]
    fn user_cancel_beats_a_pending_command() {
        let mut lc = BoxLifecycle::new();
        lc.schedule_execute("capslock".into(), "fe".into(), 1000);
        let i = BoxInput {
            cancel_requested: true,
            ..input()
        };
        assert_eq!(
            lc.decide(&i, 1000),
            BoxAction::Close(CloseReason::UserCancel)
        );
        assert!(!lc.has_pending(), "取消后不该再执行");
    }

    /// 普通收尾（执行完）无音效 —— 与取消区分开。
    #[test]
    fn finished_close_is_silent() {
        let mut lc = BoxLifecycle::new();
        let i = BoxInput {
            close_requested: true,
            ..input()
        };
        let a = lc.decide(&i, 1000);
        assert_eq!(a, BoxAction::Close(CloseReason::Finished));
        assert!(
            !CloseReason::Finished.plays_cancel_sound(),
            "收尾不该响 cancel"
        );
    }

    /// 立即执行（回车选候选）不等 30ms。
    #[test]
    fn execute_now_does_not_wait_for_the_delay() {
        let mut lc = BoxLifecycle::new();
        lc.execute_now("capslock".into(), "mb".into());
        let a = lc.decide(&input(), 0);
        assert!(
            matches!(a, BoxAction::ExecutePending { .. }),
            "立即执行不该等 FINISH_DELAY_MS"
        );
    }

    /// 待收尾被取走后，下一轮回到「再按引导键」的正常判定。
    #[test]
    fn after_execution_the_state_is_clean() {
        let mut lc = BoxLifecycle::new();
        lc.schedule_execute("capslock".into(), "fe".into(), 0);
        let _ = lc.decide(&input(), 1000);
        let got = lc.take_pending();
        assert_eq!(got, Some(("capslock".to_string(), "fe".to_string())));
        assert!(!lc.has_pending(), "取走后必须为空，否则会重复执行");
    }

    /// 🔴 关一次之后必须回到 `None`，否则会无限循环。
    ///
    /// # 这条守的是 2026-11-30 的回归
    ///
    /// 解耦时 `decide()` 返回 `Close` 后，主循环漏了 `ABBR.mark_hidden()`，
    /// 于是 `is_visible()` 恒为真，下一轮又命中「再按引导键」的判定 ⇒
    /// 再次 `cancel()` ⇒ 自带音效 ⇒ **音效无限循环，只能杀进程**。
    ///
    /// `decide` 本身是无状态的（只看输入），所以这条测试只能证明「同样的
    /// 输入会得到同样的输出」—— 真正的状态同步在主循环里。
    /// 这里锁的是**调用方契约**：喂进来的 `visible` 必须反映真实状态。
    #[test]
    fn closing_once_leaves_nothing_pending() {
        let mut lc = BoxLifecycle::new();
        let a = lc.decide(&input(), 1000);
        assert_eq!(a, BoxAction::Close(CloseReason::UserCancel));
        assert!(!lc.has_pending(), "关闭后不该留下待执行命令");
    }

    /// 执行完命令后，状态机必须清空 —— 否则每轮都重放。
    #[test]
    fn executing_clears_the_pending_slot() {
        let mut lc = BoxLifecycle::new();
        lc.schedule_execute("capslock".into(), "fe".into(), 0);
        let a = lc.decide(&input(), 1000);
        assert!(matches!(a, BoxAction::ExecutePending { .. }));
        // 主循环拿到后必须取走；不取走就会每轮重复返回 ExecutePending。
        let _ = lc.take_pending();
        let b = lc.decide(&input(), 2000);
        assert!(
            !matches!(b, BoxAction::ExecutePending { .. }),
            "取走后不该再返回 ExecutePending，否则音效无限重放"
        );
    }
}
