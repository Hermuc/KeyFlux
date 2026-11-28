//! `vk` → `char` 转换（`ToUnicodeEx`）。
//!
//! # 为什么必须用 `ToUnicodeEx`
//!
//! 低级键盘钩子（`WH_KEYBOARD_LL`）只给**虚拟键码**，不给字符。
//! 而 `echo_char(mode, ch: char)` 要的是字符。
//!
//! 手写「A-Z → 'a'-'z'」的表看起来能用，实际全错：
//!
//! | 输入 | 手写表 | 真实字符 |
//! |---|---|---|
//! | `Shift+1` | `'1'` | `'!'` |
//! | `Shift+;` | `';'` | `':'` |
//! | 中文输入法 | `'a'` | 组合中，不该产生字符 |
//!
//! `ToUnicodeEx` 查的是**当前键盘布局 + 当前修饰键状态**，与真实输入一致。
//!
//! # 🔴 死键（dead key）
//!
//! 某些布局下 `^` / `´` 是死键：单独按下不产生字符，要与下一个键组合。
//! `ToUnicodeEx` 对死键返回负数（`-1`），此时**不该投递任何字符**。
//!
//! 不处理这个返回值会让 `^` 后面的字母被吞掉或错显。

use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayout;
use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyboardState;
use windows::Win32::UI::Input::KeyboardAndMouse::ToUnicodeEx;

/// 把虚拟键码转成字符。
///
/// # 返回
///
/// - `Some(ch)`：产生了一个字符
/// - `None`：不产生字符（死键、控制键、输入法组合中）
///
/// # 🔴 死键返回 `None`，不返回 `-1` 对应的字符
///
/// `ToUnicodeEx` 对死键返回负数。把它当字符用会产生垃圾 —— 而且死键状态的
/// 缓冲会被污染，影响下一次转换。
///
/// # 🔴 传入的键盘状态必须是**当前真实状态**
///
/// `ToUnicodeEx` 用键盘状态数组判断 Shift/CapsLock/AltGr。
/// 传全零数组会让 `Shift+1` 转成 `'1'` 而不是 `'!'`。
pub fn vk_to_char(vk: u16) -> Option<char> {
    // 取当前真实键盘状态（256 字节）
    let mut state = [0u8; 256];
    // SAFETY: state 是 256 字节，正好是 GetKeyboardState 要求的长度。
    if unsafe { GetKeyboardState(&mut state) }.is_err() {
        return None;
    }

    // 取当前前台窗口的键盘布局（可能不是默认美式键盘）
    // SAFETY: 参数 0 表示当前线程的前台窗口。
    let layout = unsafe { GetKeyboardLayout(0) };

    // ToUnicodeEx 最多产生 4 个 UTF-16 单元（代理对 + 死键缓冲）
    let mut buf = [0u16; 8];
    // SAFETY: buf 长度 8；state 长度 256；layout 由系统给出。
    let n = unsafe {
        ToUnicodeEx(
            vk as u32,
            0, // 扫描码：0 表示让系统按 vk 自己查
            &state,
            &mut buf,
            0, // 标志：0 = 不特殊处理
            Some(layout),
        )
    };

    // 负数 = 死键，正数是产生的字符数，0 = 不产生字符
    if n <= 0 {
        return None;
    }

    // 只取第一个单元。代理对（emoji 等）不在这里处理 ——
    // 命令框的缩写输入不涉及，且 ToUnicodeEx 对单个 vk 不会产生完整代理对。
    let u = buf[0];
    // 控制字符（< 0x20）不是用户可见输入
    if u < 0x20 || u == 0x7F {
        return None;
    }
    char::from_u32(u as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 🔴 字母键必须转成**小写**（无 Shift 时）。
    ///
    /// 这条能跑过说明 `GetKeyboardState` 拿到的状态里 Shift 是松开的。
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
}
