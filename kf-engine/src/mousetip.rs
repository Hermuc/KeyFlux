//! 鼠标模式跟随提示窗（T4-07）。
//!
//! # 对应 AHK
//!
//! `templates/keyflux.tmpl:66`：
//! ```ahk
//! mouseTip := {{ if .Options.Mouse.ShowTip }}InputTipWindow("{{ .Options.Mouse.TipSymbol }}",,,, 20, 16){{ else }}false{{ end }}
//! ```
//!
//! 然后传给**两个**键位图（`slow` 与 `fast`），两者共用同一个对象。
//!
//! # 显示时机（`KeymapManager.ahk:501-514`）
//!
//! ```ahk
//! _moveMouse(directionX, directionY, thisHotkey) {
//!   MouseMove(...)
//!   (this.mouseTip && this.mouseTip.Show())   ; 首次移动后
//!   release := KeyWait(key, this.delay1)
//!   while !release {
//!     MouseMove(...)
//!     (this.mouseTip && this.mouseTip.Show()) ; 每次重复移动后
//!     release := KeyWait(key, this.delay2)
//!   }
//! }
//! ```
//!
//! 隐藏时机：`clearOrUnlock` 里三处 `this.mouseTip.Hide()`（`:557,566,570`）——
//! 即**退出鼠标模式时**。
//!
//! # 🔴 `Show()` 不带参数
//!
//! 所以提示窗始终显示构造时传入的 `tipSymbol`（生产配置是 `🐶`），
//! **不显示当前档位**。审计写的「显示当前档位」是误读 ——
//! AHK 从来没有这个行为。
//!
//! # 🔴 生产配置 `showTip: false`
//!
//! 实测 `data/config.json` 的 `options.mouse.showTip` 是 `false`。
//! 也就是说这个功能**在当前配置下不触发**。
//! 实现它是为了让配置项真的生效，不是因为有用户在用。
//!
//! # 为什么不用全局 `static`
//!
//! `WinTipRenderer` 内含 `HWND`（裸指针），不是 `Sync`，
//! 放进 `static Mutex` 编译不过。命令框那个提示窗也是主循环局部变量
//! （`main.rs` 的 `let mut tip_renderer = ...`），这里保持一致：
//! 状态与配置是全局的（只含 `bool`/`String`），渲染器由调用方持有并传入。

use std::sync::Mutex;

/// 是否启用（来自 `options.mouse.showTip`）。
static ENABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 显示用的符号（来自 `options.mouse.tipSymbol`）。
static SYMBOL: Mutex<String> = Mutex::new(String::new());

/// 用配置初始化。引擎启动时调一次。
pub fn configure(show_tip: bool, tip_symbol: &str) {
    use std::sync::atomic::Ordering;
    ENABLED.store(show_tip, Ordering::SeqCst);
    if let Ok(mut s) = SYMBOL.lock() {
        *s = tip_symbol.to_string();
    }
}

/// 配置里是否开启了提示窗。
pub fn is_enabled() -> bool {
    use std::sync::atomic::Ordering;
    ENABLED.load(Ordering::SeqCst)
}

/// 当前配置的符号（未配置时返回空串）。
pub fn symbol() -> String {
    SYMBOL.lock().map(|s| s.clone()).unwrap_or_default()
}

/// 「下一次主循环迭代要显示提示窗」的请求标志。
///
/// 执行器（`winexec`）碰不到渲染器，只能置标志；
/// 主循环每轮用 [`take_show_request`] 取走并真正显示。
static SHOW_REQUESTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 请求显示（由执行器在鼠标移动后调用）。
pub fn request_show() {
    use std::sync::atomic::Ordering;
    SHOW_REQUESTED.store(true, Ordering::SeqCst);
}

/// 取走显示请求。返回 `true` 表示这一轮需要显示。
pub fn take_show_request() -> bool {
    use std::sync::atomic::Ordering;
    SHOW_REQUESTED.swap(false, Ordering::SeqCst)
}

/// 提示窗的状态机持有者。
///
/// 与渲染器成对出现，由主循环持有：
///
/// ```text
/// let mut tip = mousetip::MouseTip::new();
/// // 每次鼠标移动后：
/// tip.show(&mut renderer);
/// // 退出鼠标模式时：
/// tip.hide(&mut renderer);
/// ```
pub struct MouseTip {
    state: kf_core::inputtip::TipState,
}

impl Default for MouseTip {
    fn default() -> Self {
        Self::new()
    }
}

impl MouseTip {
    pub fn new() -> Self {
        Self {
            state: kf_core::inputtip::TipState::new(),
        }
    }

    /// 显示提示窗（每次鼠标移动后调用）。
    ///
    /// 未启用时什么都不做 —— 这是生产配置的现状（`showTip: false`）。
    #[cfg(windows)]
    pub fn show(&mut self, renderer: &mut super::tipwin::WinTipRenderer) {
        if !is_enabled() {
            return;
        }
        let sym = symbol();
        if sym.is_empty() {
            return;
        }
        let mouse = super::tipwin::mouse_pos();
        let screen = super::tipwin::screen_size();
        // `addition = false` ⇒ 每次都把文本设成符号，而不是往后追加。
        // AHK 的 `Show()` 不带文本参数，效果等价于「保持当前内容」；
        // 这里显式重设，避免首次调用时显示 `TipState` 默认的 23 个空格。
        if let Ok(action) = self.state.show(&sym, false, mouse, screen) {
            kf_core::inputtip::apply(renderer, &action, &sym);
        }
    }

    /// 隐藏提示窗（退出鼠标模式时调用）。
    #[cfg(windows)]
    pub fn hide(&mut self, renderer: &mut super::tipwin::WinTipRenderer) {
        kf_core::inputtip::apply(renderer, &kf_core::inputtip::TipAction::Hide, "");
    }

    #[cfg(not(windows))]
    pub fn show(&mut self, _renderer: &mut ()) {}

    #[cfg(not(windows))]
    pub fn hide(&mut self, _renderer: &mut ()) {}
}
