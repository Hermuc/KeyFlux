//! 面板内的按键捕获：点一个按钮，然后抓用户按下的那个键（单键或组合键）。
//!
//! # 为什么必须自己装钩子
//!
//! reactor 没有任何窗口级键盘事件（`ViewContext` 只暴露 color-scheme / window-size；
//! `KeyDown` 在私有 COM vtable 里拿不到，见 `app/views.rs` 的 `window_accelerators` 文档）。
//! 现成的 `KeyAccelerators` 只能绑**枚举里写死的那几个键**，无法「捕获用户按下的任意键」。
//! 所以这里用 `WH_KEYBOARD_LL` 低级键盘钩子 —— 与 `platform/window_picker.rs` 同源做法。
//!
//! # 三条硬约束（沿用 window_picker 的铁律）
//!
//! 1. **回调严格 O(1)**：只写几个原子量就 `CallNextHookEx`。回调里做任何可能阻塞的事
//!    （锁、跨进程消息、文件 IO）都会逼近系统的 `LowLevelHooksTimeout`（默认 300ms），
//!    被系统静默摘钩并拖慢全系统键盘。
//! 2. **钩子绝不泄漏**：会话结束（成功/超时/出错）统一走同一段清理，RAII 不参与是因为
//!    钩子必须在本线程卸载，而本函数是阻塞式的一次调用。
//! 3. **只跑在调用线程**：低级钩子的回调在**安装它的线程**上被调用，所以本模块用
//!    阻塞式 API（`capture_blocking`），由调用方放进后台线程（`spawn_background`）。
//!
//! # 输出格式
//!
//! 与 KeyFlux 的 AHK 热键语法对齐：
//! * 修饰键前缀 `^`（Ctrl）/ `!`（Alt）/ `+`（Shift）/ `#`（Win），顺序固定；
//! * 键名用 AHK 习惯（`A`-`Z`、`0`-`9`、`F1`-`F24`、`CapsLock`、`RShift`、`Space`、`Tab` …）；
//! * 单按修饰键（如只按右 Shift）输出 `RShift` 而不是 `+RShift`。
//!
//! 这样捕获结果可以直接交给 `Shell::sa_set_hotkey`（它按同一套语法校验冲突）。

#![allow(unsafe_code)]

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, HHOOK, KBDLLHOOKSTRUCT, MSG, PM_REMOVE, PeekMessageW,
    SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP,
    WM_SYSKEYDOWN, WM_SYSKEYUP,
};

/// 捕获到的键（虚拟键码）。0 = 还没捕获。
static CAPTURED_VK: AtomicU32 = AtomicU32::new(0);
/// 捕获时刻是否按着修饰键（位掩码，见 `MOD_*`）。
static CAPTURED_MODS: AtomicU32 = AtomicU32::new(0);
/// 回调已经写入结果（泵线程据此退出）。
static CAPTURED: AtomicBool = AtomicBool::new(false);

const MOD_CTRL: u32 = 1;
const MOD_ALT: u32 = 2;
const MOD_SHIFT: u32 = 4;
const MOD_WIN: u32 = 8;

/// 记录首个捕获结果；已捕获后不再覆盖（快速连按两个键时保留先按下的键）。
///
/// 返回 `true` 表示本次写入生效。Release/Acquire 配对保证泵线程读到标志时
/// `CAPTURED_VK` / `CAPTURED_MODS` 已可见。
fn record_capture(vk: u16, mods: u32) -> bool {
    if CAPTURED.load(Ordering::Acquire) {
        return false;
    }
    CAPTURED_VK.store(u32::from(vk), Ordering::Relaxed);
    CAPTURED_MODS.store(mods, Ordering::Relaxed);
    CAPTURED.store(true, Ordering::Release);
    true
}

/// 低级键盘钩子回调。
///
/// 🔴 只做三件事：读 `vkCode`、读修饰键状态、写原子量。绝不加锁、绝不分配。
///
/// # 为什么不能在「任何键按下」时立刻提交（2026-12-13 实测踩到）
///
/// 第一版在 `WM_KEYDOWN` 就提交，于是按 `Ctrl+Shift+K` 时，**Ctrl 先按下**、
/// 钩子立刻把结果定成 `LCtrl` —— 用户明明按的是组合键，热键框里却出现 `LCtrl`。
///
/// 现在分三种情况：
///
/// | 事件 | 处理 |
/// |---|---|
/// | 修饰键**按下** | **不提交**（它可能只是组合键的前缀，也可能是单按热键的前半，都要等松开才判定） |
/// | 普通键**按下** | 提交：这个键 + 此刻按着的修饰键 |
/// | 修饰键**松开**且期间没按过普通键 | 提交该修饰键本身（`RShift` 这类热键） |
///
/// 这样组合键的修饰键总能先按住，而单按修饰键依然可捕获。
unsafe extern "system" fn keyboard_proc(code: i32, wparam: usize, lparam: isize) -> isize {
    if code >= 0 {
        let msg = wparam as u32;
        // SAFETY: code >= 0 时 Win32 保证 lparam 指向本次回调有效的 KBDLLHOOKSTRUCT；
        //         只读取 vkCode，不跨回调保存引用。
        let kb = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
        let vk = kb.vkCode as u16;
        if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
            // 修饰键按下时**什么都不做**：它可能只是组合键的前缀，也可能是
            // 「单按修饰键」热键的前半 —— 两者都要等到松开才能判定，见下面的 KEYUP 分支。
            // （这里曾经还写一个 LONE_MODIFIER 原子量，但它从未被读取，属死代码。）
            // 已经捕获后不再覆盖：快速连按两个普通键时保留先按下的键。
            if !is_modifier_vk(vk) {
                let _ = record_capture(vk, current_modifiers());
            }
        } else if msg == WM_KEYUP || msg == WM_SYSKEYUP {
            // 松开一个修饰键，且期间没有任何普通键被按过 ⇒ 用户就是想把它本身设成热键。
            if is_modifier_vk(vk) {
                let _ = record_capture(vk, 0);
            }
        }
    }
    // SAFETY: 原样透传系统传入的参数；hhk 为 null 时 CallNextHookEx 忽略该参数。
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

/// 当前按着的修饰键（位掩码）。
///
/// `GetAsyncKeyState` 是轻量 API（不跨进程、不加锁），可以在钩子回调里用。
fn current_modifiers() -> u32 {
    let mut mods = 0u32;
    // SAFETY: 无参数、无副作用。
    unsafe {
        if GetAsyncKeyState(i32::from(VK_CONTROL)) < 0 {
            mods |= MOD_CTRL;
        }
        if GetAsyncKeyState(i32::from(VK_MENU)) < 0 {
            mods |= MOD_ALT;
        }
        if GetAsyncKeyState(i32::from(VK_SHIFT)) < 0 {
            mods |= MOD_SHIFT;
        }
        if GetAsyncKeyState(i32::from(VK_LWIN)) < 0 || GetAsyncKeyState(i32::from(VK_RWIN)) < 0 {
            mods |= MOD_WIN;
        }
    }
    mods
}

/// 低级钩子的 RAII 守卫：正常返回、早返回或 panic 展开都保证卸载钩子。
struct HookGuard(HHOOK);

impl Drop for HookGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: self.0 来自成功的 SetWindowsHookExW，且每个守卫只卸载一次。
            unsafe {
                let _ = UnhookWindowsHookEx(self.0);
            }
        }
    }
}

/// 阻塞式捕获一个按键组合。
///
/// * 成功：返回 AHK 风格的热键串（如 `^+a`、`RShift`）；
/// * 超时 / 装钩子失败：返回 `Err`（调用方转成用户可见提示）。
///
/// 🔴 必须在后台线程调用（本函数会装钩子并跑消息泵直到捕获或超时）。
pub fn capture_blocking(timeout_ms: u64) -> Result<String, String> {
    CAPTURED_VK.store(0, Ordering::Relaxed);
    CAPTURED_MODS.store(0, Ordering::Relaxed);
    CAPTURED.store(false, Ordering::Release);

    // SAFETY: 标准钩子安装；hmod 传 0 表示「本进程模块」，低级钩子允许。
    let hook =
        unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), std::ptr::null_mut(), 0) };
    if hook.is_null() {
        return Err("无法安装键盘钩子（可能被安全软件拦截）".to_string());
    }
    // 从此刻起所有退出路径（含 panic 展开）都由守卫卸载钩子。
    let _guard = HookGuard(hook);

    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut msg = MSG::default();
    let mut result: Option<Result<String, String>> = None;
    while Instant::now() < deadline {
        // 抽干消息队列：低级钩子的回调要靠它被调用。
        // SAFETY: msg 是有效局部变量；PM_REMOVE 抽走消息。
        while unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
            // SAFETY: msg 来自成功的 PeekMessageW；TranslateMessage/DispatchMessageW
            //         只在本线程消息泵内消费该合法消息。
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if CAPTURED.load(Ordering::Acquire) {
            let vk = CAPTURED_VK.load(Ordering::Relaxed) as u16;
            let mods = CAPTURED_MODS.load(Ordering::Relaxed);
            result = Some(format_chord(vk, mods));
            break;
        }
        // 10ms 一轮：既不让 CPU 空转，也不至于让用户觉得「按了没反应」。
        std::thread::sleep(Duration::from_millis(10));
    }
    result.unwrap_or_else(|| Err("等待按键超时".to_string()))
}

/// 把（虚拟键码, 修饰键位掩码）格式化成 AHK 热键串。
fn format_chord(vk: u16, mods: u32) -> Result<String, String> {
    let name = vk_to_ahk_name(vk).ok_or_else(|| format!("不支持的按键（VK 0x{vk:02X}）"))?;
    // 单按修饰键：输出键名本身（`RShift`），不加 `+` 前缀 ——
    // 否则 `+RShift` 会被解析成「Shift + RShift」，语义不同。
    if is_modifier_vk(vk) {
        return Ok(name.to_string());
    }
    let mut out = String::new();
    if mods & MOD_CTRL != 0 {
        out.push('^');
    }
    if mods & MOD_ALT != 0 {
        out.push('!');
    }
    if mods & MOD_SHIFT != 0 {
        out.push('+');
    }
    if mods & MOD_WIN != 0 {
        out.push('#');
    }
    out.push_str(name);
    Ok(out)
}

/// 是不是修饰键（左右分开判定，因为配置里用 `RShift` 这种写法）。
fn is_modifier_vk(vk: u16) -> bool {
    matches!(
        vk,
        0x10 | 0x11 | 0x12        // Shift / Ctrl / Alt（通用）
            | 0xA0 | 0xA1         // LShift / RShift
            | 0xA2 | 0xA3         // LCtrl / RCtrl
            | 0xA4 | 0xA5         // LAlt / RAlt
            | 0x5B | 0x5C // LWin / RWin
    )
}

/// 虚拟键码 → AHK 键名。
///
/// 只覆盖键盘实际能按到的范围（字母/数字/功能键/常用编辑键/修饰键）。
/// 未收录的返回 `None` —— 上层提示「不支持的按键」，而不是静默写入一个错串。
fn vk_to_ahk_name(vk: u16) -> Option<&'static str> {
    Some(match vk {
        0x30..=0x39 => match vk {
            0x30 => "0",
            0x31 => "1",
            0x32 => "2",
            0x33 => "3",
            0x34 => "4",
            0x35 => "5",
            0x36 => "6",
            0x37 => "7",
            0x38 => "8",
            _ => "9",
        },
        0x41 => "A",
        0x42 => "B",
        0x43 => "C",
        0x44 => "D",
        0x45 => "E",
        0x46 => "F",
        0x47 => "G",
        0x48 => "H",
        0x49 => "I",
        0x4A => "J",
        0x4B => "K",
        0x4C => "L",
        0x4D => "M",
        0x4E => "N",
        0x4F => "O",
        0x50 => "P",
        0x51 => "Q",
        0x52 => "R",
        0x53 => "S",
        0x54 => "T",
        0x55 => "U",
        0x56 => "V",
        0x57 => "W",
        0x58 => "X",
        0x59 => "Y",
        0x5A => "Z",
        0x70..=0x87 => F_KEYS[(vk - 0x70) as usize],
        0x08 => "Backspace",
        0x09 => "Tab",
        0x0D => "Enter",
        0x1B => "Escape",
        0x20 => "Space",
        0x21 => "PgUp",
        0x22 => "PgDn",
        0x23 => "End",
        0x24 => "Home",
        0x25 => "Left",
        0x26 => "Up",
        0x27 => "Right",
        0x28 => "Down",
        0x2D => "Insert",
        0x2E => "Delete",
        0x14 => "CapsLock",
        0x10 => "Shift",
        0x11 => "Ctrl",
        0x12 => "Alt",
        0xA0 => "LShift",
        0xA1 => "RShift",
        0xA2 => "LCtrl",
        0xA3 => "RCtrl",
        0xA4 => "LAlt",
        0xA5 => "RAlt",
        0x5B => "LWin",
        0x5C => "RWin",
        // 符号键（US 布局、未按 Shift 时）
        0xBA => ";",
        0xBB => "=",
        0xBC => ",",
        0xBD => "-",
        0xBE => ".",
        0xBF => "/",
        0xC0 => "`",
        0xDB => "[",
        0xDC => "\\",
        0xDD => "]",
        0xDE => "'",
        _ => return None,
    })
}

/// F1..F24 的键名表（`vk_to_ahk_name` 按 0x70 起的偏移查）。
const F_KEYS: [&str; 24] = [
    "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12", "F13", "F14", "F15",
    "F16", "F17", "F18", "F19", "F20", "F21", "F22", "F23", "F24",
];

#[cfg(test)]
mod tests {
    use super::*;

    /// 字母键 + 修饰键前缀顺序（AHK 是 `^!+#`）。
    #[test]
    fn combos_are_formatted_in_ahk_order() {
        assert_eq!(format_chord(0x41, 0).unwrap(), "A");
        assert_eq!(format_chord(0x41, MOD_CTRL).unwrap(), "^A");
        assert_eq!(format_chord(0x41, MOD_CTRL | MOD_SHIFT).unwrap(), "^+A");
        assert_eq!(
            format_chord(0x41, MOD_CTRL | MOD_ALT | MOD_SHIFT | MOD_WIN).unwrap(),
            "^!+#A"
        );
    }

    /// 单按修饰键输出键名本身，不加前缀。
    #[test]
    fn lone_modifier_is_plain_name() {
        assert_eq!(format_chord(0xA1, MOD_SHIFT).unwrap(), "RShift");
        assert_eq!(format_chord(0x14, 0).unwrap(), "CapsLock");
    }

    /// 组合键里的修饰键必须被识别成修饰键（否则会像 2026-12-13 那次一样，
    /// 按 Ctrl+Shift+K 却把 Ctrl 当成主键提交）。
    #[test]
    fn modifier_vks_are_recognised() {
        for vk in [
            0x10u16, 0x11, 0x12, 0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0x5B, 0x5C,
        ] {
            assert!(is_modifier_vk(vk), "VK 0x{vk:02X} 应被识别为修饰键");
        }
        // 反例：字母键不能被当成修饰键，否则永远提交不了。
        for vk in [0x4Bu16, 0x41, 0x70, 0x20] {
            assert!(!is_modifier_vk(vk), "VK 0x{vk:02X} 不是修饰键");
        }
    }

    /// 功能键与常用键。
    #[test]
    fn function_and_editing_keys() {
        assert_eq!(format_chord(0x70, 0).unwrap(), "F1");
        assert_eq!(format_chord(0x87, 0).unwrap(), "F24");
        assert_eq!(format_chord(0x20, 0).unwrap(), "Space");
        assert_eq!(format_chord(0x09, 0).unwrap(), "Tab");
    }

    /// 未收录的键要报错，不能静默返回空串（否则会写进一个无效热键）。
    #[test]
    fn unknown_vk_is_an_error() {
        assert!(format_chord(0xFE, 0).is_err());
    }

    /// 快速连按两个普通键：第一个结果生效，第二个不得覆盖。
    #[test]
    fn first_captured_key_wins() {
        CAPTURED_VK.store(0, Ordering::Relaxed);
        CAPTURED_MODS.store(0, Ordering::Relaxed);
        CAPTURED.store(false, Ordering::Release);

        assert!(record_capture(0x41, MOD_CTRL));
        assert!(!record_capture(0x42, 0));
        assert_eq!(CAPTURED_VK.load(Ordering::Relaxed), 0x41u32);
        assert_eq!(CAPTURED_MODS.load(Ordering::Relaxed), MOD_CTRL);
        assert!(CAPTURED.load(Ordering::Acquire));

        // 复位全局原子量，避免影响同进程其它测试。
        CAPTURED_VK.store(0, Ordering::Relaxed);
        CAPTURED_MODS.store(0, Ordering::Relaxed);
        CAPTURED.store(false, Ordering::Release);
    }
}
