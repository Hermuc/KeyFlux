//! 命令框 IME 透传模式的启闭开关（`CONTRACTS.md §3.12` 冻结契约）。
//!
//! # 这个模块做什么
//!
//! **只做一件事**：在命令框输入会话开始时，告诉显示层「别投递字符了，物理键
//! 会自己显示」。就这些。
//!
//! ```text
//! 会话开始 ──> on_session_begin() ──> Some(抑制投递) ──> 调用方写回显示层
//! 会话结束 ──> on_session_end()   ──> Some(恢复投递)
//! ```
//!
//! # 为什么这么简单，以及为什么必须写下这段历史
//!
//! 这个功能在 AHK 侧经历了 **6 次证伪**才收敛到 19 行逻辑。原文件 109 行里
//! 90 行是「试过什么、为什么不行」的记录。那些记录**必须保留**，否则下一个人
//! 会重走同样的路。下面逐条复述（来源：`bin/lib/core/ImeInputHost.ahk:4-27`、
//! `CONTRACTS.md:893-908`）：
//!
//! | # | 曾经的想法 | 为什么不行 |
//! |---|---|---|
//! | 1 | 原软件对输入法有硬性限制 | 不存在：`DisableIME()` 全仓零调用点 |
//! | 2 | 皮肤 `keyColor`/`keyOpacity` 能只去框留字 | 不可行：描边与字符同源一支画刷 |
//! | 3 | `InputHook` 结构上无法承载 IME | 表述过重，真正根因见下 |
//! | 4 | 引擎进程能读 IME 组合串做浮层回显 | 证伪：`ImmGetContext` 只取本线程上下文 |
//! | 5 | 🔴 跨进程读 IME 开关状态做条件透传 | **v3 的死因**：HIMC 是进程本地句柄 |
//! | 6 | 🔴 TSF 全局 compartment 读中英模式 | **证伪**：`Activate` 在 AHK 主线程挂死 |
//!
//! **真正的根因**（第 3 条的正确表述）：`InputHook("", ...)` 不带 `V` 选项 ⇒
//! 默认**不可见** ⇒ 吞掉文本键 ⇒ 物理键到不了命令框窗口 ⇒ IME 上下文永远收不到键。
//!
//! 官方文档那句「不支持 IME」的实际含义是：钩子在按键抵达 IME **之前**就把它翻译
//! 成 ASCII。**`V`（可见）模式下物理键会透传到焦点窗口的 IME 上下文**，组合、候选、
//! 上屏全部由输入法原生完成。
//!
//! 所以现行方案是：**不查任何 IME 状态，透传恒开**。
//!
//! # 与 AHK 的对应
//!
//! | AHK | 本模块 |
//! |---|---|
//! | `static Enabled` | [`ImeInputHost::enabled`] |
//! | `static InSession` | [`ImeInputHost::in_session`] |
//! | `CommandDisplay.SuppressKeycap` | [`SessionEffect::suppress_keycap`]（**由调用方写回**） |
//! | `OnSessionBegin/OnSessionEnd` | [`ImeInputHost::on_session_begin`] / [`on_session_end`] |
//! | `OnChar/OnKey => false` | [`ImeInputHost::on_char`] / [`on_key`] |
//!
//! 🔴 **`SuppressKeycap` 不作为本结构体字段**：它属于显示层（`CommandDisplay`）。
//! 这里只**产出**要写回的值，不持有它。理由是单一职责 —— 本模块退役时，显示层
//! 的状态不该跟着消失。

/// 一次会话操作对显示层的影响。
///
/// 调用方拿到后**负责写回** `CommandDisplay.SuppressKeycap`。
///
/// 只有 `Some(...)` 才需要写回；`None` 表示「本模块未启用，什么也别做」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionEffect {
    /// 是否关闭字符投递通道。
    ///
    /// `true` = 透传模式：物理键原生显示/删除，投递即二次。
    /// `false` = 历史形态：由 `EchoChar`/`EchoBackspace` 投递显示。
    pub suppress_keycap: bool,
}

/// 命令框透传模式的启闭开关。
///
/// 纯逻辑，不碰任何 Win32 调用 —— 因此可以在任何平台单测。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ImeInputHost {
    /// 功能总开关（模板默认启用）。
    enabled: bool,
    /// 是否处于命令框输入会话。
    in_session: bool,
}

impl ImeInputHost {
    /// 新建，默认**未启用**。
    ///
    /// AHK 侧 `Enabled := false`，由模板调 `Enable()` 打开。默认关闭是因为
    /// 未启用时命令框行为必须与历史形态完全一致（回退自洽）。
    pub fn new() -> Self {
        Self::default()
    }

    /// 启用透传模式。
    pub fn enable(&mut self) {
        self.enabled = true;
    }

    /// 停用并复位全部状态。
    ///
    /// # 为什么返回 `Some` 而不是 `None`
    ///
    /// AHK 的 `Disable()` **无条件**把 `SuppressKeycap` 置回 `false`（
    /// `ImeInputHost.ahk:107`），即使从未启用过。这是有意的：停用意味着「回到
    /// 历史形态」，不管之前是什么状态，显示层都该恢复投递。
    ///
    /// 所以这里也返回 `Some(false)` —— 与 AHK 一致。
    pub fn disable(&mut self) -> SessionEffect {
        self.enabled = false;
        self.in_session = false;
        SessionEffect {
            suppress_keycap: false,
        }
    }

    /// 命令框显示前调用。
    ///
    /// 🔴 **恒置透传，不查任何 IME 状态**（`CONTRACTS.md:947-949` 硬约束 1）。
    /// 状态查询已整体证伪 —— v3 的「按查询结果置位」正是中文打不出的直接死因。
    ///
    /// 未启用时返回 `None`：调用方什么也不用做。
    pub fn on_session_begin(&mut self) -> Option<SessionEffect> {
        if !self.enabled {
            return None;
        }
        self.in_session = true;
        Some(SessionEffect {
            suppress_keycap: true,
        })
    }

    /// 输入结束后调用：复位透传。
    ///
    /// **不触碰用户输入法状态** —— 本模块只读不写。
    pub fn on_session_end(&mut self) -> Option<SessionEffect> {
        if !self.enabled {
            return None;
        }
        self.in_session = false;
        Some(SessionEffect {
            suppress_keycap: false,
        })
    }

    /// 字符回调。透传模式下无额外职责，**恒返回 `false`**（不消费）。
    ///
    /// # 为什么保留一个恒 `false` 的函数
    ///
    /// 它实现 `CommandInputHooks` 的 provider 契约。provider 在分发链**末尾**
    /// （插件先注册、引擎后注册），本 provider 的存在不改变任何字符的去向。
    /// 保留是为了让注册链完整、且将来若需要在此拦截时有位置。
    pub fn on_char(&self) -> bool {
        false
    }

    /// 按键回调。同上，**恒返回 `false`**。
    pub fn on_key(&self) -> bool {
        false
    }

    /// 功能是否已启用。
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// 是否处于会话中。
    pub fn is_in_session(&self) -> bool {
        self.in_session
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_disabled() {
        // 未启用时命令框行为必须与历史形态一致（回退自洽）
        let h = ImeInputHost::new();
        assert!(!h.is_enabled());
        assert!(!h.is_in_session());
    }

    #[test]
    fn disabled_host_does_nothing_on_session_begin() {
        // 🔴 未启用时调用方不该收到任何写回指令
        let mut h = ImeInputHost::new();
        assert_eq!(h.on_session_begin(), None);
        assert!(!h.is_in_session(), "未启用时不该进入会话");
    }

    #[test]
    fn enabled_host_suppresses_on_begin() {
        let mut h = ImeInputHost::new();
        h.enable();
        assert_eq!(
            h.on_session_begin(),
            Some(SessionEffect {
                suppress_keycap: true
            })
        );
        assert!(h.is_in_session());
    }

    #[test]
    fn enabled_host_restores_on_end() {
        let mut h = ImeInputHost::new();
        h.enable();
        h.on_session_begin();
        assert_eq!(
            h.on_session_end(),
            Some(SessionEffect {
                suppress_keycap: false
            })
        );
        assert!(!h.is_in_session());
    }

    #[test]
    fn disable_always_restores_even_if_never_enabled() {
        // 🔴 AHK 的 Disable() 无条件置 false（ImeInputHost.ahk:107）。
        //    「停用 = 回到历史形态」，不管之前什么状态。
        let mut h = ImeInputHost::new();
        assert_eq!(
            h.disable(),
            SessionEffect {
                suppress_keycap: false
            }
        );
    }

    #[test]
    fn disable_resets_session_flag() {
        let mut h = ImeInputHost::new();
        h.enable();
        h.on_session_begin();
        assert!(h.is_in_session());
        h.disable();
        assert!(!h.is_in_session(), "停用必须复位会话标志，否则泄漏");
        assert!(!h.is_enabled());
    }

    #[test]
    fn re_enable_after_disable_works() {
        // 回退后再启用必须能正常进入会话（不能残留状态）
        let mut h = ImeInputHost::new();
        h.enable();
        h.on_session_begin();
        h.disable();
        h.enable();
        assert_eq!(
            h.on_session_begin(),
            Some(SessionEffect {
                suppress_keycap: true
            })
        );
    }

    #[test]
    fn session_end_when_not_in_session_still_restores() {
        // 防御：没开会话也收到结束通知时，仍要保证显示层回到投递状态
        let mut h = ImeInputHost::new();
        h.enable();
        assert_eq!(
            h.on_session_end(),
            Some(SessionEffect {
                suppress_keycap: false
            })
        );
    }

    #[test]
    fn on_char_and_on_key_never_consume() {
        // 🔴 provider 在分发链末尾，存在不改变任何字符去向（CONTRACTS 硬约束 4）
        let mut h = ImeInputHost::new();
        h.enable();
        h.on_session_begin();
        assert!(!h.on_char(), "透传模式下不消费字符");
        assert!(!h.on_key(), "透传模式下不消费按键");
    }

    #[test]
    fn full_lifecycle_is_symmetric() {
        // 完整生命周期：开始抑制、结束恢复，前后状态一致
        let mut h = ImeInputHost::new();
        let before_enabled = h.is_enabled();
        let before_session = h.is_in_session();

        h.enable();
        let begin = h.on_session_begin().expect("启用后应有指令");
        assert!(begin.suppress_keycap);
        let end = h.on_session_end().expect("应有指令");
        assert!(!end.suppress_keycap);

        assert_eq!(h.is_enabled(), !before_enabled);
        assert_eq!(h.is_in_session(), before_session);
    }
}
