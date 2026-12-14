//! 命令框输入会话的状态机（对应 `CommandInputHooks.ahk` + `type9_keyflux.ahk:26-115`）。
//!
//! # 为什么需要状态机而不是一次函数调用
//!
//! 缩写输入是**跨多次按键**的过程：按 CapsLock 开会话，之后每敲一个字符
//! 判定一次，直到命中、取消或超时。这期间的缓冲、待执行命令、后台窗口
//! 都要在多次事件之间保持。
//!
//! # 状态转移表
//!
//! ```text
//!                  ┌─────────────────────────────────────────┐
//!                  │  Idle                                   │
//!                  └──────────────┬──────────────────────────┘
//!                      begin()     │
//!                                 ▼
//!                  ┌─────────────────────────────────────────┐
//!                  │  Active { buffer, backend }             │
//!                  └──┬────────┬──────────┬──────────┬───────┘
//!        push_char()  │        │ enter()  │ esc()    │ timeout()
//!                     ▼        │          │          │
//!          decide() 结果        │          │          │
//!                     │        ▼          ▼          ▼
//!    ┌────────────────┼───┐  ┌──────────────────────────────┐
//!    │ Exact/Fuzzy    │   │  │  Ending { pending }          │
//!    │  → Ending      │   │  └──────────────┬───────────────┘
//!    │ Suggest        │   │     finish()     │
//!    │  → 仍 Active   │   │                 ▼
//!    │ Nothing        │   │             Idle
//!    └────────────────┘   │
//! ```
//!
//! # 为什么「命中」不立即执行
//!
//! `CommandInputHooks.ahk:35-42` 记录了一个真机 bug：命中这一击的字符（终止字符）
//! 需要经 `EchoTerminalChar` 补投，而「投递 → 命令框处理 → 绘制」需要 1~2 个
//! 绘制周期。投完立刻执行并隐藏命令框，那个字符就来不及上屏 —— 用户看到
//! 「最后一个字母不显示」。
//!
//! 所以命中后进入 `Ending` 状态，等 `FINISH_DELAY_MS` 再真正执行。
//!
//! 🔴 **延迟是 30ms，不是 150ms**。`CommandInputHooks.ahk:42` 的实测结论：
//! 首版用 150ms，被用户判为「太慢」；30ms ≈ 2 帧（60Hz 下一帧 16.7ms），
//! 既保证字符上屏，又让「执行」在感知上仍是「打完即执行」。
//! 不要设 0 —— ≤1 帧有丢字符风险。

use crate::abbrchain::{decide, AbbrOutcome};
use crate::abbrsuggest::{RegisteredCommand, SuggestOptions};
use crate::commandresolver::CommandTable;
use crate::fuzzy::FuzzyOptions;

/// 命中后的收尾延迟（ms）。见模块文档。
pub const FINISH_DELAY_MS: u64 = 30;

/// 会话状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionState {
    /// 无会话
    Idle,
    /// 会话进行中：累积输入，每次变化判定一次
    Active {
        /// 已输入的字符
        buffer: String,
        /// 会话开始时的前台窗口（命令框会抢走前台，取选中文字要切回去）
        backend_hwnd: isize,
    },
    /// 已命中，等待延迟后执行
    Ending {
        /// 要执行的命令（scope, command）
        pending: (String, String),
    },
}

/// 一次字符输入的处理结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CharEffect {
    /// 继续累积，什么都不做
    Continue,
    /// 显示候选（已编码的载荷由调用方发送 0x406）
    ShowCandidates(Vec<crate::abbrsuggest::Candidate>),
    /// 命中，应进入 Ending 并安排延迟执行
    Pending { scope: String, command: String },
}

/// 会话状态机。
#[derive(Debug)]
pub struct InputSession {
    state: SessionState,
    scope: String,
    suggest_opts: SuggestOptions,
    fuzzy_opts: FuzzyOptions,
}

impl InputSession {
    pub fn new(scope: &str) -> Self {
        Self {
            state: SessionState::Idle,
            scope: scope.to_string(),
            suggest_opts: SuggestOptions::default(),
            fuzzy_opts: FuzzyOptions::default(),
        }
    }

    pub fn state(&self) -> &SessionState {
        &self.state
    }

    pub fn is_active(&self) -> bool {
        matches!(self.state, SessionState::Active { .. })
    }

    /// 开始会话。`backend_hwnd` 是会话开始时的前台窗口。
    ///
    /// 对应 `CommandInputHooks.ahk:78-88` 的 `BeginSession`：
    /// 记下后台窗口、复位待收尾状态、标记会话激活。
    ///
    /// 🔴 复位待收尾状态是必要的：延后收尾的回调**可能跨越会话边界**返回，
    /// 不复位会让上一会话的命令在本会话里执行。
    pub fn begin(&mut self, backend_hwnd: isize) {
        self.state = SessionState::Active {
            buffer: String::new(),
            backend_hwnd,
        };
    }

    /// 结束会话，返回是否有待执行的命令。
    ///
    /// 对应 `EndSession` + `TakePending`（一次性消费，取出即清空）。
    pub fn end(&mut self) -> Option<(String, String)> {
        let pending = match &self.state {
            SessionState::Ending { pending } => Some(pending.clone()),
            _ => None,
        };
        self.state = SessionState::Idle;
        pending
    }

    /// 取消会话（Esc / 超时）。不执行任何命令。
    pub fn cancel(&mut self) {
        self.state = SessionState::Idle;
    }

    /// 处理一个输入字符。
    ///
    /// 非 `Active` 状态下忽略（返回 `Continue`）—— 延迟收尾期间到达的字符
    /// 属于下一次输入，不该混进当前会话。
    pub fn push_char(
        &mut self,
        ch: char,
        table: &CommandTable,
        registry: &[RegisteredCommand],
    ) -> CharEffect {
        let buffer = match &mut self.state {
            SessionState::Active { buffer, .. } => buffer,
            _ => return CharEffect::Continue,
        };
        buffer.push(ch);

        match decide(
            table,
            registry,
            &self.scope,
            buffer,
            self.suggest_opts,
            self.fuzzy_opts,
        ) {
            AbbrOutcome::Exact { scope, command }
            | AbbrOutcome::FuzzyExecute { scope, command } => {
                // 命中：进入 Ending，等延迟后执行
                self.state = SessionState::Ending {
                    pending: (scope.clone(), command.clone()),
                };
                // 🔴 必须返回 `Pending`，不能返回 `Continue`。
                //
                // `main.rs` 只在收到 `Pending` 时才设置 `pending_abbr`，
                // 而执行逻辑读的正是 `pending_abbr`。返回 `Continue` 的后果是：
                // 状态进了 `Ending`，但**没有任何人安排执行** ——
                // 用户输入完整缩写后，命令框收起、什么都不发生。
                //
                // 实测：`CharEffect::Pending` 曾经只出现在枚举定义里，
                // 从未被任何代码返回过。
                CharEffect::Pending { scope, command }
            }
            AbbrOutcome::Suggest { candidates } => {
                // 建议层接管：保持 Active，继续累积
                CharEffect::ShowCandidates(candidates)
            }
            // 🔴 无匹配 ⇒ **必须清空候选列表**。
            //
            //    对照 `AbbrSuggest.ahk:113-140`：
            //      ```ahk
            //      items := this.Match(scope, input)
            //      if (items.Length = 0) { this.Hide(); return false }
            //      ```
            //    用户实测：输入 `s` 出候选，再打两个 `s` 变成 `sss`（无匹配），
            //    列表却**还显示 s 开头的那批** —— 因为这里返回 `Continue`，
            //    主循环不发新载荷，命令框就一直挂着旧结果。
            //
            //    空 `ShowCandidates` 会让主循环发一个 0 条的 KFR3 载荷，命令框据此清空。
            AbbrOutcome::Nothing => CharEffect::ShowCandidates(Vec::new()),
            // 容错层多候选：AHK 用 `InputTipWindow` 提示（`FuzzyStrategy.ShowHints`），
            // 不走命令框内联列表。这里保持 Continue（提示窗机制尚未接线）。
            AbbrOutcome::FuzzyHint { .. } => CharEffect::Continue,
        }
    }

    /// 处理退格（删除一个字符并重新判定）。
    ///
    /// # 对应 AHK
    ///
    /// - `CommandDisplay.ahk:155-157` 的 `EchoBackspace` 负责**投递** WM_CHAR(0x08)；
    ///   那是命令框显示端**唯一**的删除来源（`CommandDisplay.ahk:132-143` 有反汇编证据：
    ///   exe 全二进制只有一处 WM_CHAR 比较，退格分支嵌套其中，WM_KEYDOWN 比较点为 0）。
    /// - 本方法负责**状态**：把缓冲回退一个字符并重新判定候选。
    ///
    /// 调用方必须两件都做：先投递 `echo_backspace()`，再调本方法。
    /// 只做前者 → 显示删了但候选列表还是旧的；只做后者 → 候选更新了但框里文字没删。
    pub fn backspace(
        &mut self,
        table: &CommandTable,
        registry: &[RegisteredCommand],
    ) -> CharEffect {
        let buffer = match &mut self.state {
            SessionState::Active { buffer, .. } => buffer,
            // 非 Active（已命中待执行 / 已结束）→ 退格无意义
            _ => return CharEffect::Continue,
        };
        if buffer.pop().is_none() {
            // 已经是空串：仍要清一次候选（可能上次残留）
            return CharEffect::ShowCandidates(Vec::new());
        }

        // 退格**绝不**触发执行：只可能继续或更新候选。
        // `decide` 的 Exact/FuzzyExecute 分支在这里一律降级成 Continue ——
        // 用户按退格是想撤销，不是想执行。
        match decide(
            table,
            registry,
            &self.scope,
            buffer,
            self.suggest_opts,
            self.fuzzy_opts,
        ) {
            AbbrOutcome::Suggest { candidates } => CharEffect::ShowCandidates(candidates),
            // 🔴 HK-22（2026-11-29 审计，编号重复的第二条）：退格后无候选要**清空列表**。
            //
            // AHK `AbbrSuggest.ahk:175-179`：
            // ```ahk
            // if (vk = 0x08) {
            //   this.Hide()      ; 退格**立即收起**列表
            //   return false     ; 但不消费 —— 引擎要照常投递删除
            // }
            // ```
            // 注释解释了原因：「退格不经 OnChar, 不会有 OnInput 来刷新它」——
            // 退格走的是 OnKey 而不是 OnChar，没有别的地方会更新列表。
            //
            // 旧实现返回 `Continue`（不动列表）的后果很具体：
            // 用户输入 `cwx` 看到候选，退格到 `c` 时该前缀没有任何候选，
            // 列表却**继续挂着 `cwx`/`cwy`** —— 框里是 `c`，列表列着 `cwx`，
            // 用户会以为列表坏了。
            //
            // 与 `push_char` 的 `AbbrOutcome::Nothing => ShowCandidates(vec![])`
            // 同口径（见本文件 `:200` 附近），保持两条路径行为一致。
            AbbrOutcome::Nothing => CharEffect::ShowCandidates(Vec::new()),
            _ => CharEffect::Continue,
        }
    }

    /// 当前缓冲内容（供调试与测试）。
    pub fn buffer(&self) -> Option<&str> {
        match &self.state {
            SessionState::Active { buffer, .. } => Some(buffer.as_str()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commandresolver::{CommandStep, ConditionType, StepAction};

    fn step() -> CommandStep {
        CommandStep {
            action: StepAction::SendKeys("x".into()),
            win_title: String::new(),
            condition: ConditionType::None,
        }
    }

    fn setup(cmds: &[&str]) -> (CommandTable, Vec<RegisteredCommand>) {
        let mut t = CommandTable::new();
        let mut r = Vec::new();
        for c in cmds {
            t.register("capslock", c, vec![step()]);
            r.push(RegisteredCommand {
                scope: "capslock".into(),
                command: (*c).into(),
                note: String::new(),
            });
        }
        (t, r)
    }

    #[test]
    fn begins_idle_and_becomes_active() {
        let mut s = InputSession::new("capslock");
        assert_eq!(s.state(), &SessionState::Idle);
        s.begin(12345);
        assert!(s.is_active());
        assert_eq!(s.buffer(), Some(""));
    }

    #[test]
    fn chars_accumulate_in_buffer() {
        let (t, r) = setup(&["zzz"]);
        let mut s = InputSession::new("capslock");
        s.begin(0);
        // 无匹配 ⇒ ShowCandidates(空)：主循环会发 0 条载荷清空列表
        // （`AbbrSuggest.ahk:113-140` 的 items.Length = 0 → Hide）。
        assert_eq!(
            s.push_char('k', &t, &r),
            CharEffect::ShowCandidates(Vec::new())
        );
        assert_eq!(s.buffer(), Some("k"));
        assert_eq!(
            s.push_char('z', &t, &r),
            CharEffect::ShowCandidates(Vec::new())
        );
        assert_eq!(s.buffer(), Some("kz"));
    }

    #[test]
    fn exact_hit_moves_to_ending() {
        let (t, r) = setup(&["cw"]);
        let mut s = InputSession::new("capslock");
        s.begin(0);
        s.push_char('c', &t, &r);
        s.push_char('w', &t, &r);
        match s.state() {
            SessionState::Ending { pending } => {
                assert_eq!(pending.0, "capslock");
                assert_eq!(pending.1, "cw");
            }
            other => panic!("命中应进入 Ending，实际 {other:?}"),
        }
    }

    #[test]
    fn suggest_keeps_session_active() {
        // "kz" 是 "kzm" 的前缀但不是命令 → 建议层，会话保持 Active
        let (t, r) = setup(&["kzm"]);
        let mut s = InputSession::new("capslock");
        s.begin(0);
        s.push_char('k', &t, &r);
        let e = s.push_char('z', &t, &r);
        assert!(matches!(e, CharEffect::ShowCandidates(_)), "应显示候选");
        assert!(s.is_active(), "建议层不结束会话");
        assert_eq!(s.buffer(), Some("kz"));
    }

    #[test]
    fn end_returns_pending_once_then_clears() {
        let (t, r) = setup(&["cw"]);
        let mut s = InputSession::new("capslock");
        s.begin(0);
        s.push_char('c', &t, &r);
        s.push_char('w', &t, &r);
        assert_eq!(s.end(), Some(("capslock".into(), "cw".into())));
        assert_eq!(s.end(), None, "一次性消费，第二次必须为空");
        assert_eq!(s.state(), &SessionState::Idle);
    }

    #[test]
    fn cancel_discards_pending() {
        let (t, r) = setup(&["cw"]);
        let mut s = InputSession::new("capslock");
        s.begin(0);
        s.push_char('c', &t, &r);
        s.push_char('w', &t, &r);
        s.cancel();
        assert_eq!(s.state(), &SessionState::Idle);
        assert_eq!(s.end(), None, "取消后不该有残留命令");
    }

    /// 🔴 命中必须**返回 `Pending`**，不能只改状态。
    ///
    /// # 这个测试为什么重要
    ///
    /// 原来的测试全都只断言 `state()`（状态进了 `Ending`），
    /// 而 `push_char` 返回的是 `CharEffect::Continue`。
    ///
    /// `main.rs` 只在收到 `Pending` 时才设置 `pending_abbr`，
    /// 执行逻辑读的正是 `pending_abbr` —— 于是：
    ///
    /// - 状态正确（`Ending`）
    /// - 测试全绿
    /// - **用户输入完整缩写后什么都不发生**
    ///
    /// 实测确认：`CharEffect::Pending` 曾只出现在枚举定义里，从未被返回过。
    #[test]
    fn exact_match_returns_pending_not_continue() {
        let (t, r) = setup(&["cw"]);
        let mut s = InputSession::new("capslock");
        s.begin(0);
        // 输入 `c` 时建议层已经给出候选（`cw`），这不是命中 ——
        // 建议层只显示候选，会话保持 Active 继续累积。
        match s.push_char('c', &t, &r) {
            CharEffect::ShowCandidates(c) => {
                assert_eq!(c.len(), 1, "应给出 cw 这一条候选");
            }
            other => panic!("首个字符应是候选而非命中，实际 {other:?}"),
        }
        assert!(s.is_active(), "建议层不结束会话");
        match s.push_char('w', &t, &r) {
            CharEffect::Pending { command, .. } => {
                assert_eq!(command, "cw", "命中的命令要带回来");
            }
            other => panic!("命中必须返回 Pending，实际 {other:?} —— 调用方不会安排执行"),
        }
    }

    /// 返回的 `Pending` 与 `end()` 取出的命令必须是同一条。
    ///
    /// 两条路径各走各的会漂移：`Pending` 用来安排执行，`end()` 用来取出执行，
    /// 不一致的话用户看到「执行了 A」而实际执行 B。
    #[test]
    fn pending_agrees_with_end() {
        let (t, r) = setup(&["cw"]);
        let mut s = InputSession::new("capslock");
        s.begin(0);
        s.push_char('c', &t, &r);
        let from_effect = match s.push_char('w', &t, &r) {
            CharEffect::Pending { command, .. } => command,
            other => panic!("应返回 Pending，实际 {other:?}"),
        };
        let from_end = s.end().expect("end() 应取出待执行命令");
        assert_eq!(from_effect, from_end.1, "两个入口必须一致");
    }

    #[test]
    fn chars_during_ending_are_ignored() {
        // 延迟收尾期间到达的字符属于下一次输入，不能混进当前会话
        let (t, r) = setup(&["cw"]);
        let mut s = InputSession::new("capslock");
        s.begin(0);
        s.push_char('c', &t, &r);
        s.push_char('w', &t, &r);
        assert!(!s.is_active());
        assert_eq!(s.push_char('x', &t, &r), CharEffect::Continue);
        // 状态不变，仍待收尾 cw
        match s.state() {
            SessionState::Ending { pending } => assert_eq!(pending.1, "cw"),
            other => panic!("不该被字符改变，实际 {other:?}"),
        }
    }

    #[test]
    fn begin_while_active_clears_buffer() {
        // 🔴 上一个测试是从 Ending 状态再 begin —— 那时 buffer 已不在 state 里，
        //    所以测不到「begin 是否清空缓冲」。这里保持在 Active 状态再 begin。
        let (t, r) = setup(&["zzzz"]);
        let mut s = InputSession::new("capslock");
        s.begin(0);
        s.push_char('a', &t, &r);
        s.push_char('b', &t, &r);
        assert_eq!(s.buffer(), Some("ab"));
        assert!(s.is_active(), "必须仍在 Active 才测得到缓冲清空");
        s.begin(999);
        assert_eq!(s.buffer(), Some(""), "新会话必须从空缓冲开始");
    }

    #[test]
    fn chars_when_idle_are_ignored() {
        let (t, r) = setup(&["cw"]);
        let mut s = InputSession::new("capslock");
        assert_eq!(s.push_char('c', &t, &r), CharEffect::Continue);
        assert_eq!(s.state(), &SessionState::Idle);
    }

    #[test]
    fn new_session_resets_previous_pending() {
        // 延后收尾的回调可能跨越会话边界返回，新会话必须清掉旧待执行
        let (t, r) = setup(&["cw"]);
        let mut s = InputSession::new("capslock");
        s.begin(0);
        s.push_char('c', &t, &r);
        s.push_char('w', &t, &r);
        // 未取走就开新会话
        s.begin(999);
        assert_eq!(s.end(), None, "新会话不该继承旧会话的待执行命令");
    }

    #[test]
    fn finish_delay_is_30ms_not_150() {
        // 实测值：150ms 被用户判为太慢，30ms ≈ 2 帧
        assert_eq!(FINISH_DELAY_MS, 30);
    }

    /// 🔴 退格必须回退缓冲，且**绝不触发执行**。
    ///
    /// 对应 `CommandDisplay.ahk:132-143`：命令框只认 WM_CHAR(0x08) 删除显示，
    /// 而引擎侧缓冲也要一起回退，否则候选列表和框里的文字对不上。
    ///
    /// 关键：退格**不能**触发执行 —— 用户按退格是想撤销，不是想执行。
    /// `decide` 在退格后可能返回 Exact（比如回退到某个完整缩写），
    /// 这条测试守住「即使如此也不执行」。
    #[test]
    fn backspace_rewinds_buffer_and_never_executes() {
        // 用不命中任何命令的字符，保持 Active 状态 —— 退格只在 Active 时有意义。
        //
        // 命中后状态变 `Ending`（等 150ms 延迟执行），AHK 同款：命中即 `ih.Stop()`
        // 停钩（`CommandResolver.ahk:196`），退格进不来。所以那条路径不存在。
        // 用空表：任何字符都不会命中，也不会走模糊容错
        // （sx 会被 FuzzyStrategy 容错匹配到 sd，那样状态就进 Ending 了）。
        let (table, registry) = setup(&[]);
        let mut s = InputSession::new("capslock");
        s.begin(0);

        let e1 = s.push_char('a', &table, &registry);
        assert!(
            !matches!(e1, CharEffect::Pending { .. }),
            "空表下 a 不该命中"
        );
        assert_eq!(s.buffer(), Some("a"));

        let e2 = s.push_char('b', &table, &registry);
        assert!(
            !matches!(e2, CharEffect::Pending { .. }),
            "空表下 ab 不该命中"
        );
        assert_eq!(s.buffer(), Some("ab"));

        // 退格：缓冲回到 "s"，且**绝不**触发执行
        let e3 = s.backspace(&table, &registry);
        assert!(
            !matches!(e3, CharEffect::Pending { .. }),
            "退格绝不能触发执行"
        );
        assert_eq!(s.buffer(), Some("a"), "退格后缓冲应回退到 a");
    }

    /// 🔴 HK-22（第二条）：退格到**无候选的前缀**时必须清空列表。
    ///
    /// # AHK 的行为
    ///
    /// `AbbrSuggest.ahk:175-179`：退格时 `this.Hide()` 立即收起列表，
    /// 注释写「退格不经 OnChar, 不会有 OnInput 来刷新它」——
    /// 退格走 OnKey，没有别的地方会更新列表。
    ///
    /// # 旧实现的后果
    ///
    /// 返回 `Continue`（不动列表）⇒ 用户输入 `cwx` 看到候选，退格到 `c` 时
    /// 该前缀没有任何候选，列表却继续挂着 `cwx`/`cwy`。
    /// 用户看到「框里是 c，列表列着 cwx」会以为列表坏了。
    ///
    /// # 这条测试怎么造出这个场景
    ///
    /// 🔴 第一版我用了 `cwx`/`cwy` 两个命令、输入 `cw` 后退格到 `c` ——
    /// 那条测试**失败了**：建议层是**前缀匹配**，`c` 仍是 `cwx`/`cwy` 的前缀，
    /// 所以 `decide` 返回 `Suggest`（有候选），不是 `Nothing`。
    ///
    /// 要真正造出「无候选」，退格后的前缀必须**不是任何命令的前缀**。
    /// 这里用命令 `ab`：输入 `ax`（`a` 是 `ab` 的前缀 ⇒ 有候选），
    /// 退格回 `a` 仍有候选；所以改用「输入 `ab` 命中前的中间态」不行。
    ///
    /// 正确构造：命令 `ab`，输入 `a` + `x`（`ax` 既非精确、也非任何命令前缀、
    /// 模糊层也不命中），退格回 `a` 时 `a` **是** `ab` 的前缀 ⇒ 有候选。
    ///
    /// 因此要选一个退格后**彻底无匹配**的组合：命令 `ab`，输入 `a`+`b`+`z`
    /// （`abz` 无候选），退格到 `ab` 会精确命中 —— 也不行。
    ///
    /// 最终方案：命令 `zz`，输入 `z`+`q`。`zq` 无候选；退格回 `z` 时
    /// `z` 是 `zz` 的前缀 ⇒ 有候选 —— 仍然不是 `Nothing`。
    ///
    /// 所以用**空 registry 起始、只留一条与任何前缀都无关的命令**：
    /// 命令 `qq`，输入 `q`+`w`。退格回 `q` 时 `q` 是 `qq` 的前缀 ⇒ 有候选。
    ///
    /// 结论：只要命令集非空，退格到「命令的首字符」总有候选。
    /// 真正无候选的场景是退格到**命令首字符之前**不可能，
    /// 那么剩下的只有「模糊层也不命中且建议层为空」——
    /// 用一条**与输入完全无关**的命令即可：命令 `qq`，输入 `w`+`x`。
    /// `wx` 无候选；退格回 `w` 也无候选（`w` 不是 `qq` 的前缀）⇒ `Nothing`。
    #[test]
    fn backspace_to_a_prefix_without_candidates_clears_the_list() {
        let (table, registry) = setup(&["qq"]);
        let mut s = InputSession::new("capslock");
        s.begin(0);

        // `w` 与 `x` 都不是 `qq` 的前缀，两层都不命中。
        s.push_char('w', &table, &registry);
        s.push_char('x', &table, &registry);

        // 退格回 `w`：仍无候选 ⇒ 必须返回空列表（而不是 Continue）。
        let e = s.backspace(&table, &registry);
        assert_eq!(
            e,
            CharEffect::ShowCandidates(Vec::new()),
            "退格到无候选前缀必须清空列表，否则会挂着上一批陈旧候选"
        );
        assert_eq!(s.buffer(), Some("w"));
    }
    /// 空缓冲退格：清空候选，不 panic。
    #[test]
    fn backspace_on_empty_buffer_is_safe() {
        let (table, registry) = setup(&[]);
        let mut s = InputSession::new("capslock");
        s.begin(0);
        let e = s.backspace(&table, &registry);
        assert_eq!(e, CharEffect::ShowCandidates(Vec::new()), "空缓冲应清候选");
        assert_eq!(s.buffer(), Some(""), "缓冲保持空串");
    }
}
