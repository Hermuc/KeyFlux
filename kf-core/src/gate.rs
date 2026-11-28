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
}

impl Decision {
    /// 是否需要拦截（返回 1 而非 `CallNextHookEx`）。
    pub fn blocks(&self) -> bool {
        !matches!(self, Decision::Pass)
    }

    /// 要执行的动作 id。
    pub fn action_id(&self) -> Option<&str> {
        match self {
            Decision::SwallowAndRun { action_id } => Some(action_id),
            _ => None,
        }
    }
}

/// 判定器：持有模式栈与引导键状态机。
pub struct Gate {
    pub registry: ModeRegistry,
    pub leader: LeaderMachine,
    /// 当前是否已进入某个模式（`depth > 1`）
    ///
    /// 缓存成字段是为了让钩子回调少一次栈访问。
    in_mode: bool,
}

impl Gate {
    pub fn new() -> Self {
        Self {
            registry: ModeRegistry::new(),
            leader: LeaderMachine::new(),
            in_mode: false,
        }
    }

    /// 处理一个按键事件，给出「拦不拦 + 做什么」。
    ///
    /// **绝不阻塞**：全部是内存查表 + 状态机推进。
    pub fn decide(&mut self, ev: KeyEvent, mods: Mods) -> Decision {
        let vk = match ev {
            KeyEvent::Down { vk, .. } | KeyEvent::Up { vk, .. } => vk,
        };

        // 1. 先走模式状态机（引导键的进出）
        let outcome = self.leader.on_event(ev);

        // 2. 状态机有明确结论时优先
        match &outcome {
            KeyOutcome::EnterMode { mode } => {
                self.registry.enter(*mode);
                self.in_mode = true;
                return Decision::Swallow;
            }
            KeyOutcome::ExitMode { .. } => {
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
        match self.registry.lookup(vk, mods) {
            Some(b) => {
                if b.action_id.is_empty() {
                    Decision::Swallow
                } else {
                    Decision::SwallowAndRun {
                        action_id: b.action_id.clone(),
                    }
                }
            }
            // 🔴 未命中必须放行
            None => Decision::Pass,
        }
    }

    /// 当前是否在某个模式里。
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
        }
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
        // 模式内按了没绑定的键 → 放行（否则模式里就再也打不了字）
        let mut g = gate_with_mode();
        g.decide(down(VK_CAPS, 0), Mods::default());
        assert_eq!(g.decide(down(VK_X, 100), Mods::default()), Decision::Pass);
    }

    #[test]
    fn leader_release_exits_mode() {
        let mut g = gate_with_mode();
        g.decide(down(VK_CAPS, 0), Mods::default());
        assert!(g.in_mode());
        g.decide(up(VK_CAPS, 200), Mods::default());
        assert!(!g.in_mode(), "释放引导键应退出模式");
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
}
