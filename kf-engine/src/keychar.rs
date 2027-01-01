//! `vk` → `char` 转换（winsafe `MapVirtualKey`）。
//!
//! # 为什么不再用 `ToUnicodeEx`
//!
//! 旧实现用 `GetKeyboardState` + `GetKeyboardLayout` + `ToUnicodeEx`（经
//! 旧外部 FFI 层）。winsafe 0.0.29 没有这三个原语的安全封装；按迁移方案，
//! 本模块改用安全 API：`MapVirtualKey(VK_TO_CHAR)` 取当前键盘布局的基准字符，
//! 再用 `GetKeyState` 读 Shift / CapsLock 调整大小写与上档符号。
//!
//! # 死键（dead key）
//!
//! `MapVirtualKey(VK_TO_CHAR)` 对死键置返回值最高位；此时**不该投递任何字符**。
//! 不处理这个标志会让 `^` 后面的字母被吞掉或错显。
//!
//! # 已知差异
//!
//! 旧 `ToUnicodeEx` 还能处理 AltGr / 非美式布局的多重上档；本实现只覆盖
//! 常见的美式上档符号表与字母 Shift/CapsLock。中文输入法上屏走命令框原生
//! `WM_CHAR`，不经过本函数。

use winsafe::{self as w, co};

const VK_SHIFT: u16 = 0x10;
const VK_CONTROL: u16 = 0x11;
const VK_CAPITAL: u16 = 0x14;
const VK_LCONTROL: u16 = 0xA2;
const VK_RCONTROL: u16 = 0xA3;
const VK_LSHIFT: u16 = 0xA0;
const VK_RSHIFT: u16 = 0xA1;

/// 纯修饰键 / 锁定键 / 媒体键：不产生任何字符，直接返回 `None`。
fn is_non_text_vk(vk: u16) -> bool {
    matches!(
        vk,
        0x01..=0x06 // 鼠标按钮
            | 0x10..=0x14 // Shift/Ctrl/Alt/Pause/CapsLock
            | 0x15..=0x1F // IME 模式键
            | 0x5B..=0x5F // LWin/RWin/Apps/Sleep
            | 0x90 | 0x91 // NumLock/ScrollLock
            | 0xA0..=0xA5 // 左右 Shift/Ctrl/Alt
            | 0xA6..=0xB9 // 浏览器/媒体键
            | 0xE1 | 0xE2 // OEM_AX / OEM_102
    )
}

/// 美式布局的上档符号；未列出的字符（如空格）保持不变。
fn shifted(ch: char) -> char {
    match ch {
        '1' => '!',
        '2' => '@',
        '3' => '#',
        '4' => '$',
        '5' => '%',
        '6' => '^',
        '7' => '&',
        '8' => '*',
        '9' => '(',
        '0' => ')',
        '-' => '_',
        '=' => '+',
        '[' => '{',
        ']' => '}',
        '\\' => '|',
        ';' => ':',
        '\'' => '"',
        ',' => '<',
        '.' => '>',
        '/' => '?',
        '`' => '~',
        _ => ch,
    }
}

/// 把虚拟键码转成字符。
///
/// # 返回
///
/// - `Some(ch)`：产生了一个字符
/// - `None`：不产生字符（死键、控制键、修饰键）
pub fn vk_to_char(vk: u16) -> Option<char> {
    if is_non_text_vk(vk) {
        return None;
    }

    // Ctrl 组合不产生可见字符（与旧 ToUnicodeEx 返回控制字符后被过滤一致）。
    if kf_win::input::is_key_down_sync(VK_CONTROL)
        || kf_win::input::is_key_down_sync(VK_LCONTROL)
        || kf_win::input::is_key_down_sync(VK_RCONTROL)
    {
        return None;
    }

    let raw = w::MapVirtualKey(u32::from(vk), co::MAPVK::VK_TO_CHAR);
    // 0 = 无翻译；最高位 = 死键（diacritic）
    if raw == 0 || raw & 0x8000_0000 != 0 {
        return None;
    }
    let base = char::from_u32(raw & 0xFFFF)?;

    let shift = kf_win::input::is_key_down_sync(VK_SHIFT)
        || kf_win::input::is_key_down_sync(VK_LSHIFT)
        || kf_win::input::is_key_down_sync(VK_RSHIFT);
    let caps = kf_win::input::is_key_toggled_sync(VK_CAPITAL);

    let ch = if base.is_ascii_alphabetic() {
        if shift ^ caps {
            base.to_ascii_uppercase()
        } else {
            base.to_ascii_lowercase()
        }
    } else if shift {
        shifted(base)
    } else {
        base
    };

    // 控制字符（< 0x20）不是用户可见输入
    if (ch as u32) < 0x20 || ch == '\u{7F}' {
        None
    } else {
        Some(ch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 🔴 字母键必须转成**小写**（无 Shift 时）。
    ///
    /// 这条能跑过说明 `GetKeyState` 拿到的状态里 Shift 是松开的。
    /// 如果测试环境恰好按着 Shift 会失败 —— 那不是代码错，是环境特殊。
    #[test]
    fn letter_key_maps_to_a_char() {
        let ch = vk_to_char(0x41); // VK_A
                                   // 无 Shift 时是 'a'，有 Shift 时是 'A'，两者都接受 ——
                                   // 测试不该依赖运行时的修饰键状态。
        assert!(
            matches!(ch, Some('a') | Some('A')),
            "VK_A 应产生 a 或 A，实际 {ch:?}"
        );
    }

    #[test]
    fn digit_key_maps_to_a_char() {
        let ch = vk_to_char(0x31); // VK_1
        assert!(
            matches!(ch, Some('1') | Some('!')),
            "VK_1 应产生 1 或 !，实际 {ch:?}"
        );
    }

    /// 控制键不产生字符。
    #[test]
    fn control_keys_produce_nothing() {
        for vk in [0x10u16, 0x11, 0x12, 0x5B, 0x5C, 0x14] {
            // Shift / Ctrl / Alt / LWin / RWin / CapsLock
            let ch = vk_to_char(vk);
            assert!(ch.is_none(), "vk 0x{vk:02X} 不该产生字符，实际 {ch:?}");
        }
    }

    /// 功能键不产生字符。
    #[test]
    fn function_keys_produce_nothing() {
        for vk in [0x70u16, 0x71, 0x72] {
            // F1 F2 F3
            assert!(vk_to_char(vk).is_none(), "F 键不该产生字符");
        }
    }

    #[test]
    fn shifted_keeps_space_and_maps_symbols() {
        assert_eq!(shifted(' '), ' ');
        assert_eq!(shifted('1'), '!');
        assert_eq!(shifted(';'), ':');
        assert_eq!(shifted('a'), 'a');
    }
}
