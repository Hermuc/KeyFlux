//! 命令框（CapsLock / 分号缩写）会话的全部状态。
//!
//! # 这个模块解决什么问题
//!
//! 命令框会话的状态原先散在 `main.rs` 的 9 个全局原子量里：
//!
//! | 原子量 | 谁置位 | 谁消费 |
//! |---|---|---|
//! | `ABBR_OPEN_REQUESTED` | 动作线程 | 主循环 |
//! | `ABBR_CLOSE_REQUESTED` | 主循环 / 收尾 | 主循环 |
//! | `ABBR_CANCEL_REQUESTED` | 钩子 / 主循环 | 主循环 |
//! | `ABBR_BOX_VISIBLE` | 主循环 | 钩子 + 主循环 |
//! | `ABBR_NEEDS_FOCUS` | 主循环 | 钩子 |
//! | `ABBR_FOCUS_TRIES` | 钩子 | 钩子 |
//! | `ABBR_ECHO_DELIVER` | 主循环 | 钩子 |
//! | `ABBR_BACKSPACE_PENDING` | 主循环（raw） | 主循环（字符消费） |
//! | `ABBR_SCOPE_REQUESTED` | 动作线程 | 主循环 |
//!
//! 每个量都有「谁置位、谁消费、何时清」的隐含约定，散落 47 处引用。
//! 漏掉任一条就是一个 bug —— 2026-11-29 的几轮回归（CapsLock 关不掉、
//! 焦点丢失、退格失效）都源于此。
//!
//! 现在这些约定**只在这里**表达一次：
//!
//! - [`AbbrBox::mark_hidden`] 同时清 `needs_focus`（隐藏后不该再夺焦点）；
//! - [`AbbrBox::request_focus`] 同时把重试计数归零；
//! - [`AbbrBox::take_open`] 一次性取出作用域并复位（避免上次的 semicolon 泄漏）。
//!
//! # 线程模型
//!
//! - **动作线程 / 钩子线程**只 `store`（[request_open] / [request_cancel] / [request_backspace] …）
//! - **主循环**负责 `swap(false)` 消费并真正干活
//! - **钩子线程**还会**读** `is_visible` / `echo_deliver` / `needs_focus` 来做放行判定
//!
//! 全是原子操作，钩子回调里不会加锁（`LowLevelHooksTimeout` 的硬约束）。

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;

/// 默认作用域：CapsLock 命令框。
pub const SCOPE_CAPSLOCK: &str = "capslock";
/// 分号缩写的作用域。
pub const SCOPE_SEMICOLON: &str = "semicolon";

/// 命令框会话状态。
pub struct AbbrBox {
    // ── 请求位（动作线程 / 钩子 → 主循环）
    open: AtomicBool,
    close: AtomicBool,
    cancel: AtomicBool,
    backspace: AtomicBool,

    // ── 会话状态（主循环写，钩子读）
    visible: AtomicBool,
    /// `true` = `EchoMode::Deliver`（历史形态）：钩子要**吞掉**字符键，显示靠投递。
    echo_deliver: AtomicBool,
    needs_focus: AtomicBool,
    focus_tries: AtomicU32,

    /// 下一次 `request_open` 用的作用域。读后复位为 [`SCOPE_CAPSLOCK`]。
    scope: Mutex<&'static str>,
}

impl AbbrBox {
    pub const fn new() -> Self {
        Self {
            open: AtomicBool::new(false),
            close: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
            backspace: AtomicBool::new(false),
            visible: AtomicBool::new(false),
            // 默认按「历史形态」起步：AHK `CommandImeGuard` 在非搜索会话把
            // `SuppressKeycap` 置 false，即「吞键 + 投递」。
            echo_deliver: AtomicBool::new(true),
            needs_focus: AtomicBool::new(false),
            focus_tries: AtomicU32::new(0),
            scope: Mutex::new(SCOPE_CAPSLOCK),
        }
    }

    // ───────────────────────── 请求位 ─────────────────────────

    /// 动作线程请求打开命令框（`EnterCapslockAbbr` / `EnterSemicolonAbbr`）。
    ///
    /// `scope` 决定用哪张缩写表；随请求一起交给主循环，取出即复位。
    pub fn request_open(&self, scope: &'static str) {
        if let Ok(mut g) = self.scope.lock() {
            *g = scope;
        }
        self.open.store(true, Ordering::SeqCst);
    }

    /// 取走打开请求并返回作用域；无请求返回 `None`。
    pub fn take_open(&self) -> Option<&'static str> {
        if !self.open.swap(false, Ordering::SeqCst) {
            return None;
        }
        let scope = match self.scope.lock() {
            Ok(mut g) => {
                let v = *g;
                // 复位：上次的 semicolon 不该泄漏到下次。
                *g = SCOPE_CAPSLOCK;
                v
            }
            Err(_) => SCOPE_CAPSLOCK,
        };
        Some(scope)
    }

    /// 主循环请求普通收尾（`0x402`，**无音效**）。
    ///
    /// 对应 AHK 的 `HIDE_COMMAND_INPUT`：命中执行完后的收尾。
    pub fn request_close(&self) {
        self.close.store(true, Ordering::SeqCst);
    }

    /// 取走普通收尾请求。
    pub fn take_close(&self) -> bool {
        self.close.swap(false, Ordering::SeqCst)
    }

    /// 请求用户取消（`0x403`，**有 cancel 音效**）。
    ///
    /// 对应 AHK 的 `CANCEL_COMMAND_INPUT`：Esc / 再按引导键。
    pub fn request_cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    /// 取走取消请求。
    pub fn take_cancel(&self) -> bool {
        self.cancel.swap(false, Ordering::SeqCst)
    }

    /// 请求一次退格处理（钩子/主循环置位，主循环消费）。
    ///
    /// 命令框只认 `WM_CHAR(0x08)` 删除（`CommandDisplay.ahk:132-143` 的反汇编证据），
    /// 物理退格在框里没有任何原生删除路径 —— 所以必须由引擎投递。
    pub fn request_backspace(&self) {
        self.backspace.store(true, Ordering::SeqCst);
    }

    /// 取走退格请求。
    pub fn take_backspace(&self) -> bool {
        self.backspace.swap(false, Ordering::SeqCst)
    }

    // ───────────────────────── 会话状态 ─────────────────────────

    /// 命令框当前是否可见。钩子据此决定放行/吞键/关闭。
    pub fn is_visible(&self) -> bool {
        self.visible.load(Ordering::SeqCst)
    }

    /// 标记命令框已显示。`needs_keyboard_focus` 决定是否登记「需要夺焦点」。
    ///
    /// # 为什么需要这个参数（对齐 AHK 的两种形态）
    ///
    /// `CommandDisplay.ActivateCommandWindow` 只在**透传形态**下调用 ——
    /// `CommandDisplay.ahk:74-78`：`if (SuppressKeycap && !ActivateCommandWindow()) ...`。
    ///
    /// - **透传形态**（`PassThrough`）：物理键要进命令框，必须先真正拿到键盘焦点；
    /// - **历史形态**（`Deliver`）：字符由引擎投递、物理键被吞掉，命令框只是镜像显示，
    ///   **不需要也不该**夺焦点 —— 夺了反而把用户的光标从原来的位置挪走。
    ///
    /// 两个动作（显示 + 视情况夺焦点）绑在同一次调用里是刻意的：分开写就会出现
    /// 「显示了但忘了夺焦点」——那正是 2026-11-29 的回归。
    pub fn mark_visible(&self, needs_keyboard_focus: bool) {
        self.visible.store(true, Ordering::SeqCst);
        if needs_keyboard_focus {
            self.needs_focus.store(true, Ordering::SeqCst);
            self.focus_tries.store(0, Ordering::SeqCst);
        } else {
            self.needs_focus.store(false, Ordering::SeqCst);
        }
    }

    /// 标记命令框已隐藏，并**自动**清掉「需要夺焦点」。
    ///
    /// 隐藏后还留着 needs_focus，下一次按键会去做无意义的夺焦点尝试。
    pub fn mark_hidden(&self) {
        self.visible.store(false, Ordering::SeqCst);
        self.needs_focus.store(false, Ordering::SeqCst);
    }

    /// 当前会话是否「字符靠投递显示」（历史形态）。
    ///
    /// `true` 时钩子必须**吞掉**字符键：物理键放行会打进用户原来的输入框，
    /// 而引擎又往命令框投一份 ⇒ 两个窗口同时输入（2026-11-29 实测）。
    pub fn echo_deliver(&self) -> bool {
        self.echo_deliver.load(Ordering::SeqCst)
    }

    /// 记录本次会话的显示形态（主循环在会话开始时调用）。
    pub fn set_echo_deliver(&self, deliver: bool) {
        self.echo_deliver.store(deliver, Ordering::SeqCst);
    }

    // ───────────────────────── 焦点 ─────────────────────────

    /// 是否还需要把键盘焦点夺到命令框。
    pub fn needs_focus(&self) -> bool {
        self.needs_focus.load(Ordering::SeqCst)
    }

    /// 放弃夺焦点（成功，或重试用尽）。
    pub fn clear_focus(&self) {
        self.needs_focus.store(false, Ordering::SeqCst);
    }

    /// 递增并返回本次会话的重试序号（从 1 开始）。
    pub fn next_focus_try(&self) -> u32 {
        self.focus_tries.fetch_add(1, Ordering::SeqCst) + 1
    }
}

impl Default for AbbrBox {
    fn default() -> Self {
        Self::new()
    }
}

/// 进程内唯一的命令框状态。
pub static ABBR: AbbrBox = AbbrBox::new();

#[cfg(test)]
mod tests {
    use super::*;

    /// 打开请求带作用域，取出后复位为 capslock。
    #[test]
    fn take_open_returns_scope_and_resets() {
        let b = AbbrBox::new();
        assert_eq!(b.take_open(), None, "无请求时应为 None");

        b.request_open(SCOPE_SEMICOLON);
        assert_eq!(b.take_open(), Some(SCOPE_SEMICOLON));
        assert_eq!(b.take_open(), None, "取走后再取应为 None");

        // 复位：下一次打开默认回到 capslock。
        b.request_open(SCOPE_CAPSLOCK);
        assert_eq!(b.take_open(), Some(SCOPE_CAPSLOCK));
    }

    /// 显示时自动登记夺焦点；隐藏时自动清除。
    ///
    /// 这条守住 2026-11-29 的回归：显示与夺焦点必须同步，不能靠调用方记得。
    #[test]
    fn mark_visible_and_hidden_keep_focus_flag_in_sync() {
        let b = AbbrBox::new();
        assert!(!b.is_visible());
        assert!(!b.needs_focus());

        b.mark_visible(true);
        assert!(b.is_visible());
        assert!(b.needs_focus(), "透传形态显示后必须自动登记夺焦点");

        // 历史形态：显示但不夺焦点（AHK 的 ActivateCommandWindow 只在透传时调）。
        b.mark_hidden();
        b.mark_visible(false);
        assert!(b.is_visible());
        assert!(!b.needs_focus(), "历史形态不该夺焦点");

        b.mark_hidden();
        assert!(!b.is_visible());
        assert!(!b.needs_focus(), "隐藏后必须自动清掉夺焦点");
    }

    /// 重试计数从 1 开始，且 mark_visible 会归零。
    #[test]
    fn focus_tries_start_at_one_and_reset_on_show() {
        let b = AbbrBox::new();
        assert_eq!(b.next_focus_try(), 1);
        assert_eq!(b.next_focus_try(), 2);
        b.mark_visible(true);
        assert_eq!(b.next_focus_try(), 1, "每次显示都要重新计数");
    }

    /// 两种收尾互不干扰：普通收尾与用户取消各走各的。
    #[test]
    fn close_and_cancel_are_independent() {
        let b = AbbrBox::new();
        b.request_close();
        assert!(b.take_close());
        assert!(!b.take_cancel(), "普通收尾不该触发取消音效");

        b.request_cancel();
        assert!(b.take_cancel());
        assert!(!b.take_close());
    }

    /// 退格请求一次性消费。
    #[test]
    fn backspace_request_is_one_shot() {
        let b = AbbrBox::new();
        assert!(!b.take_backspace());
        b.request_backspace();
        assert!(b.take_backspace());
        assert!(!b.take_backspace());
    }
}
