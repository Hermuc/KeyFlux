//! 列表控件的键盘钩子。
//!
//! # 为什么自己写一个，而不是复用 `clipcmd::KeyboardHook`
//!
//! 那是 `clipcmd` 的**私有**类型（`struct KeyboardHook`，无 `pub`），
//! 且它的回调直接把结果写进 `clipcmd` 模块自己的原子量。
//! 要复用就得把 `clipcmd` 的私有实现提升为公共 API —— 那会动到已验证的
//! 剪贴板生产路径，风险大于复制这 80 行。
//!
//! 等阶段 5 下线 `clipcmd` 时，本文件自然成为唯一实现。
//!
//! # 为什么用低级钩子而不是 `GetAsyncKeyState` 轮询
//!
//! `clipcmd` 踩过这个坑（`clipcmd.rs:258` 的注释）：`GetAsyncKeyState` 的
//! 低位是**全局**键盘状态，用户在别的窗口正常打字时按的回车会被当成选择操作，
//! 实测「浮层刚出现就立刻选中并粘贴」。
//!
//! 低级钩子的回调极简（只写原子量 + 返回），不阻塞系统键盘。

use std::sync::atomic::{AtomicU32, Ordering};

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    VK_BACK, VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_SHIFT, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, SetWindowsHookExW, UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT, WH_KEYBOARD_LL,
    WM_KEYDOWN, WM_SYSKEYDOWN,
};

/// 钩子捕获的按键编码（0 = 无）。
///
/// 与 `clipcmd` 的 `HK_*` 常量同值，便于将来合并。
pub const HK_UP: u32 = 1;
pub const HK_DOWN: u32 = 2;
pub const HK_ENTER: u32 = 3;
pub const HK_ESC: u32 = 4;
pub const HK_BACKSPACE: u32 = 5;
/// Ctrl+数字：10 = 数字 0，11 = 1 … 19 = 9。
pub const HK_DIGIT_BASE: u32 = 10;

/// 排队的按键（环形缓冲，单生产者单消费者）。0 = 空槽。
///
/// # 🔴 为什么必须是队列而不是单槽（2026-12-05 自查第 4 轮）
///
/// 早先是一个 `AtomicU32` + `store` —— 后到的键**直接覆盖**前一个。
/// 主循环大约 16ms 轮询一次，用户快速连按（比如 ↓ 然后立即 Enter，
/// 或 Ctrl+1 接着 Ctrl+2）时，中间那些键根本到不了 `poll_action`。
///
/// 字符那边一开始就是 256 槽环形队列，按键却只有单槽 —— 同一条链路上
/// 两种处理方式，属于实现不一致而非有意设计。
///
/// 容量 32：远超一次轮询间隔内可能按下的键数，溢出时静默丢弃最新的
/// （与字符缓冲同策略：宁可丢新的，也不破坏已排队的顺序）。
const KEY_CAP: usize = 32;
static KEY_BUF: [AtomicU32; KEY_CAP] = {
    #[allow(clippy::declare_interior_mutable_const)]
    const Z: AtomicU32 = AtomicU32::new(0);
    [Z; KEY_CAP]
};
static KEY_HEAD: AtomicU32 = AtomicU32::new(0);
static KEY_TAIL: AtomicU32 = AtomicU32::new(0);

/// 排队的可打印字符（环形缓冲，单生产者单消费者）。
///
/// # 为什么要锁存字符而不是让主循环读 `ToUnicode`
///
/// 钩子回调里**不能**做重活（`LowLevelHooksTimeout` 会卸载钩子）。
/// 但字符又必须在按键那一刻翻译（之后键盘状态可能已变）。
/// 折中：回调里只做 `ToUnicodeEx` 这类纯计算 + 写缓冲，主循环批量取走。
const CHAR_CAP: usize = 256;
static CHAR_BUF: [AtomicU32; CHAR_CAP] = {
    #[allow(clippy::declare_interior_mutable_const)]
    const Z: AtomicU32 = AtomicU32::new(0);
    [Z; CHAR_CAP]
};
static CHAR_HEAD: AtomicU32 = AtomicU32::new(0);
static CHAR_TAIL: AtomicU32 = AtomicU32::new(0);

/// 取走一个排队的按键（0 = 没有）。
pub fn take_key() -> u32 {
    let tail = KEY_TAIL.load(Ordering::Acquire);
    let head = KEY_HEAD.load(Ordering::Acquire);
    if tail == head {
        return 0;
    }
    let code = KEY_BUF[(tail as usize) % KEY_CAP].load(Ordering::Relaxed);
    KEY_TAIL.store(tail.wrapping_add(1), Ordering::Release);
    code
}

/// 入队一个按键（钩子回调里调用，必须无锁无分配）。
fn push_key(k: u32) {
    let head = KEY_HEAD.load(Ordering::Relaxed);
    let tail = KEY_TAIL.load(Ordering::Acquire);
    if head.wrapping_sub(tail) >= KEY_CAP as u32 {
        return; // 满了就丢最新的
    }
    KEY_BUF[(head as usize) % KEY_CAP].store(k, Ordering::Relaxed);
    KEY_HEAD.store(head.wrapping_add(1), Ordering::Release);
}

/// 取走全部排队的字符。
pub fn take_chars() -> String {
    let mut out = String::new();
    loop {
        let tail = CHAR_TAIL.load(Ordering::Acquire);
        let head = CHAR_HEAD.load(Ordering::Acquire);
        if tail == head {
            break;
        }
        let idx = (tail as usize) % CHAR_CAP;
        let code = CHAR_BUF[idx].load(Ordering::Relaxed);
        CHAR_TAIL.store(tail.wrapping_add(1), Ordering::Release);
        if let Some(c) = char::from_u32(code) {
            out.push(c);
        }
    }
    out
}

/// 清空队列（显示前调用，避免上一次残留）。
pub fn reset() {
    KEY_HEAD.store(0, Ordering::Relaxed);
    KEY_TAIL.store(0, Ordering::Relaxed);
    CHAR_HEAD.store(0, Ordering::Relaxed);
    CHAR_TAIL.store(0, Ordering::Relaxed);
}

fn push_char(ch: char) {
    let head = CHAR_HEAD.load(Ordering::Relaxed);
    let tail = CHAR_TAIL.load(Ordering::Acquire);
    if head.wrapping_sub(tail) >= CHAR_CAP as u32 {
        return; // 满了就丢：搜索串不需要精确到每个字符
    }
    CHAR_BUF[(head as usize) % CHAR_CAP].store(ch as u32, Ordering::Relaxed);
    CHAR_HEAD.store(head.wrapping_add(1), Ordering::Release);
}

/// 低级键盘钩子。`install` 到 `drop` 之间生效。
pub struct ListHook {
    hook: HHOOK,
}

impl ListHook {
    pub fn install() -> Option<Self> {
        reset();
        // SAFETY: 钩子过程只写原子量 + 返回，不阻塞、不分配、不调 Lua。
        let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(proc_hook), None, 0) };
        match hook {
            Ok(h) => Some(Self { hook: h }),
            Err(e) => {
                crate::hooklog::push(format!("    · [uilist] 安装键盘钩子失败: {e}"));
                None
            }
        }
    }
}

impl Drop for ListHook {
    fn drop(&mut self) {
        unsafe {
            let _ = UnhookWindowsHookEx(self.hook);
        }
    }
}

/// 把虚拟键翻译成可打印字符。
///
/// # 为什么只处理最简情形
///
/// 完整实现要处理 CapsLock/死键/输入法。搜索框只需要「能打字母数字与常用符号」，
/// 中文搜索走 IME 是另一件事（当前不支持，与 `clipcmd` 一致）。
///
/// # 🔴 符号与 Shift 必须支持
///
/// 早先只处理了字母与数字，导致搜 `2026-04-24`、`a.mp3` 这类**带符号的文件名**
/// 根本打不出来 —— 而剪贴板历史里绝大多数就是文件名，符号极其常见。
///
/// `shift` 由上档键（Shift）决定：Shift 时数字出 `!@#$`，符号出 `_>?:` 等。
fn vk_to_char(vk: u32, shift: bool) -> Option<char> {
    // 字母 A-Z
    if (0x41..=0x5A).contains(&vk) {
        let c = char::from_u32(vk)?;
        return Some(if shift { c } else { c.to_ascii_lowercase() });
    }
    // 数字 0-9（主键盘区）与其上档符号
    if (0x30..=0x39).contains(&vk) {
        if shift {
            const UPPER: [char; 10] = [')', '!', '@', '#', '$', '%', '^', '&', '*', '('];
            return Some(UPPER[(vk - 0x30) as usize]);
        }
        return char::from_u32(vk);
    }
    // OEM 符号键（美式 104 键盘）
    let c = match vk {
        0x20 => ' ',
        0xBD => {
            if shift {
                '_'
            } else {
                '-'
            }
        } // OEM_MINUS
        0xBE => {
            if shift {
                '>'
            } else {
                '.'
            }
        } // OEM_PERIOD
        0xBC => {
            if shift {
                '<'
            } else {
                ','
            }
        } // OEM_COMMA
        0xBF => {
            if shift {
                '?'
            } else {
                '/'
            }
        } // OEM_2
        0xBA => {
            if shift {
                ':'
            } else {
                ';'
            }
        } // OEM_1
        0xDB => {
            if shift {
                '{'
            } else {
                '['
            }
        } // OEM_4
        0xDD => {
            if shift {
                '}'
            } else {
                ']'
            }
        } // OEM_6
        0xDC => {
            if shift {
                '|'
            } else {
                '\\'
            }
        } // OEM_5
        0xDE => {
            if shift {
                '"'
            } else {
                '\''
            }
        } // OEM_7
        0xBB => {
            if shift {
                '+'
            } else {
                '='
            }
        } // OEM_PLUS
        0xC0 => {
            if shift {
                '~'
            } else {
                '`'
            }
        } // OEM_3
        _ => return None,
    };
    Some(c)
}

unsafe extern "system" fn proc_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code < 0 {
        return CallNextHookEx(None, code, wparam, lparam);
    }
    let is_down = wparam.0 as u32 == WM_KEYDOWN || wparam.0 as u32 == WM_SYSKEYDOWN;
    if !is_down {
        // 只处理按下：Up 事件放行，避免影响别的程序
        return CallNextHookEx(None, code, wparam, lparam);
    }

    let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
    let vk = kb.vkCode;

    // Ctrl+数字 → 直接选中
    let ctrl = unsafe {
        (windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(VK_CONTROL.0 as i32) as u16)
            & 0x8000
            != 0
    };
    if ctrl && (0x30..=0x39).contains(&vk) {
        push_key(HK_DIGIT_BASE + (vk - 0x30));
        return LRESULT(1); // 吞掉，不让数字漏进下面的窗口
    }

    let hk = match vk {
        v if v == VK_UP.0 as u32 => Some(HK_UP),
        v if v == VK_DOWN.0 as u32 => Some(HK_DOWN),
        v if v == VK_RETURN.0 as u32 => Some(HK_ENTER),
        v if v == VK_ESCAPE.0 as u32 => Some(HK_ESC),
        v if v == VK_BACK.0 as u32 => Some(HK_BACKSPACE),
        _ => None,
    };
    if let Some(k) = hk {
        push_key(k);
        return LRESULT(1);
    }

    // Shift 状态决定上档符号（Shift+2 = '@'）
    let shift = unsafe {
        (windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(VK_SHIFT.0 as i32) as u16)
            & 0x8000
            != 0
    };

    // 可打印字符：存起来供搜索框用，但**不吞掉**（用户可能只是想打字）
    if let Some(c) = vk_to_char(vk, shift) {
        push_char(c);
    }
    CallNextHookEx(None, code, wparam, lparam)
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 🔴 2026-12-05 自查第 4 轮：按键必须按顺序排队，不能互相覆盖。
    ///
    /// 早先是单个 AtomicU32 + store —— 后到的键覆盖前一个，
    /// 快速连按（↓ 然后立即 Enter）会丢掉前面的键。
    #[test]
    fn keys_are_queued_in_order() {
        reset();
        push_key(HK_DOWN);
        push_key(HK_ENTER);
        push_key(HK_ESC);
        assert_eq!(take_key(), HK_DOWN, "第一个进的最先出");
        assert_eq!(take_key(), HK_ENTER);
        assert_eq!(take_key(), HK_ESC);
        assert_eq!(take_key(), 0);
    }

    /// 队列满时丢弃**最新**的键，已排队的不受影响（与字符缓冲同策略）。
    #[test]
    fn key_queue_drops_when_full() {
        reset();
        for _ in 0..KEY_CAP {
            push_key(HK_DOWN);
        }
        push_key(HK_ENTER); // 第 33 个，应被丢弃
        let mut n = 0;
        while take_key() != 0 {
            n += 1;
        }
        assert_eq!(n, KEY_CAP, "容量应为 {KEY_CAP}");
    }

    /// 空队列取键返回 0（不是 panic）。
    #[test]
    fn empty_queue_returns_zero() {
        reset();
        assert_eq!(take_key(), 0);
    }

    /// reset 清空队列。
    #[test]
    fn reset_clears_key_queue() {
        push_key(HK_ENTER);
        reset();
        assert_eq!(take_key(), 0);
    }

    /// 串行化：这些用例都动全局环形缓冲。
    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// 守护：reset 后队列为空。
    #[test]
    fn reset_clears_queue() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        assert_eq!(take_key(), 0);
        assert_eq!(take_chars(), "");
    }

    /// 守护：按键取走即清零（不会被读两次）。
    #[test]
    fn take_key_is_consuming() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        push_key(HK_ENTER);
        assert_eq!(take_key(), HK_ENTER);
        assert_eq!(take_key(), 0, "第二次取必须为空");
    }

    /// 守护：字符按 FIFO 顺序取出。
    #[test]
    fn chars_fifo() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        push_char('a');
        push_char('b');
        push_char('c');
        assert_eq!(take_chars(), "abc");
        assert_eq!(take_chars(), "", "取完应为空");
    }

    /// Shift 必须出上档符号，否则搜 `2026-04-24` 打不出 `-`。
    #[test]
    fn shift_produces_upper_symbols() {
        assert_eq!(vk_to_char(0xBD, false), Some('-'));
        assert_eq!(vk_to_char(0xBD, true), Some('_'));
        assert_eq!(vk_to_char(0xBE, false), Some('.'));
        assert_eq!(vk_to_char(0xBE, true), Some('>'));
        assert_eq!(vk_to_char(0x32, false), Some('2'));
        assert_eq!(vk_to_char(0x32, true), Some('@'));
    }

    /// 字母默认小写（匹配大小写不敏感），Shift 时大写。
    #[test]
    fn letters_respect_shift() {
        assert_eq!(vk_to_char(0x41, false), Some('a'));
        assert_eq!(vk_to_char(0x41, true), Some('A'));
    }

    /// 文件名里最常见的符号必须能打出来。
    #[test]
    fn common_filename_chars_are_typeable() {
        for vk in [0xBD_u32, 0xBE_u32, 0x20_u32] {
            assert!(vk_to_char(vk, false).is_some(), "vk={vk:#x} 打不出来");
        }
    }
    #[test]
    fn ring_drops_when_full() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        for _ in 0..(CHAR_CAP + 10) {
            push_char('x');
        }
        let got = take_chars();
        assert_eq!(got.len(), CHAR_CAP, "不应超过容量");
        assert!(got.chars().all(|c| c == 'x'));
    }
}
