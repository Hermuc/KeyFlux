//! AHK 热键字符串 → 结构化按键描述。
//!
//! # 实测语法范围（data/config.json）
//!
//! | 形态 | 实例 |
//! |---|---|
//! | `*` 通配前缀 | `*CapsLock` / `*f` / `*j` / `*3` / `*;` / `*.` |
//! | 纯键名 | `RButton` / `Tab` / `XButton1` / `f` |
//! | 修饰符组合 | `!CapsLock` / `RAlt` / `^!{tab}` |
//! | 伪热键（非真实按键） | `customHotkeys` / `capslockAbbr` / `semicolonAbbr` / `settings` |

use crate::hotkey::{Binding, Mods};

/// 按键所属设备。
///
/// 🔴 必须区分：`*LButton` / `*WheelUp` 这类鼠标键**也能解析出 VK 码**（0x01/0x02…），
/// 但低级键盘钩子（`WH_KEYBOARD_LL`）永远收不到它们。若不加区分，绑定表里会出现
/// 永远不可能命中的项，日志会误导排查方向。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Device {
    /// 键盘键（含 CapsLock / F1-F24 / 媒体键）
    Keyboard,
    /// 鼠标键（需 `WH_MOUSE_LL`，本阶段不处理）
    Mouse,
}

/// 解析后的热键。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedHotkey {
    /// 虚拟键码
    pub vk: u16,
    /// 所属设备（键盘 / 鼠标）
    pub device: Device,
    /// AHK `*` 前缀：无论修饰符如何都触发
    pub wildcard: bool,
    /// 修饰符要求（wildcard 为真时忽略）
    pub mods: Mods,
}

impl ParsedHotkey {
    /// 转成热键表里的 [`Binding`]（无窗口守卫）。
    pub fn to_binding(&self, action_id: impl Into<String>) -> Binding {
        self.to_binding_with_guard(action_id, crate::hotkeyguard::HotkeyGuard::none())
    }

    /// 转成带窗口守卫的 [`Binding`]（HK-07）。
    ///
    /// 守卫来自配置的 `conditionType` + `winTitle`；无守卫时调用
    /// [`to_binding`](Self::to_binding) 即可。
    pub fn to_binding_with_guard(
        &self,
        action_id: impl Into<String>,
        guard: crate::hotkeyguard::HotkeyGuard,
    ) -> Binding {
        Binding {
            action_id: action_id.into(),
            wildcard: self.wildcard,
            require_shift: self.mods.shift,
            require_ctrl: self.mods.ctrl,
            require_alt: self.mods.alt,
            require_win: self.mods.win,
            guard,
        }
    }
}

/// 特殊值：`customHotkeys` 表示「全局热键表」而不是独立模式。
///
/// AHK 侧证据（`bin/lib/core/KeymapManager.ahk:20-23`）：
/// ```ahk
/// static NewKeymap(globalHotkey, name, delay, disableAt) {
///   if globalHotkey == "customHotkeys" {
///     return this.GlobalKeymap      // ← 直接返回全局表，不建新模式
///   }
/// ```
///
/// 所以此模式的 `hotkeys` 必须注册到**全局表（index 0）**，
/// 而不是跳过 —— 否则 `!\'`（重载）/ `!+\'`（暂停）/ `!f17` 全部失效。
pub const GLOBAL_HOTKEY_MODE: &str = "customHotkeys";

/// 伪热键：不是真实按键，也不承载子热键绑定。
///
/// 注意 `customHotkeys` **不在**此列 —— 它是全局表，见 [`GLOBAL_HOTKEY_MODE`]。
pub const PSEUDO_HOTKEYS: &[&str] = &["capslockAbbr", "semicolonAbbr", "settings", "singlePress"];

/// 是否为伪热键（不注册真实按键）。
pub fn is_pseudo_hotkey(s: &str) -> bool {
    PSEUDO_HOTKEYS.contains(&s)
}

/// 键名 → VK 码。只覆盖实测配置出现的键 + 常用键。
pub(crate) fn key_name_to_vk(name: &str) -> Option<(u16, Device)> {
    key_name_to_vk_inner(name)
}

/// 供 `sendseq` 使用的公开包装：只取 VK，不关心设备。
pub(crate) fn key_name_to_vk_pub(name: &str) -> Option<u16> {
    key_name_to_vk_inner(name).map(|(vk, _)| vk)
}

fn key_name_to_vk_inner(name: &str) -> Option<(u16, Device)> {
    let upper = name.to_ascii_uppercase();

    // 单字母 A-Z（'A' = 0x41）与数字 0-9（'0' = 0x30）
    if upper.len() == 1 {
        let c = upper.chars().next()?;
        if c.is_ascii_alphanumeric() {
            return Some((c as u16, Device::Keyboard));
        }
    }

    let (vk, dev): (u16, Device) = match upper.as_str() {
        // 符号（OEM 键）
        ";" => (0xBA, Device::Keyboard),
        "." => (0xBE, Device::Keyboard),
        "," => (0xBC, Device::Keyboard),
        "/" => (0xBF, Device::Keyboard),
        "\\" => (0xDC, Device::Keyboard),
        "-" => (0xBD, Device::Keyboard),
        "=" => (0xBB, Device::Keyboard),
        "[" => (0xDB, Device::Keyboard),
        "]" => (0xDD, Device::Keyboard),
        "'" => (0xDE, Device::Keyboard),
        "`" => (0xC0, Device::Keyboard),
        // 功能键
        "CAPSLOCK" => (0x14, Device::Keyboard),
        "SPACE" => (0x20, Device::Keyboard),
        "TAB" => (0x09, Device::Keyboard),
        "ENTER" => (0x0D, Device::Keyboard),
        "ESC" | "ESCAPE" => (0x1B, Device::Keyboard),
        "BACKSPACE" => (0x08, Device::Keyboard),
        "DELETE" | "DEL" => (0x2E, Device::Keyboard),
        "INSERT" => (0x2D, Device::Keyboard),
        "HOME" => (0x24, Device::Keyboard),
        "END" => (0x23, Device::Keyboard),
        "PAGEUP" => (0x21, Device::Keyboard),
        "PAGEDOWN" => (0x22, Device::Keyboard),
        // 🔴 `appskey` 是 TypeID 7 的 valueID 17（textfeature.rs:32）。
        //    缺它会让 `Send("{blind}{appskey}")` 静默变成空操作 —— 实测发现。
        "APPSKEY" | "APPS" => (0x5D, Device::Keyboard),
        "PRINTSCREEN" => (0x2C, Device::Keyboard),
        "SCROLLLOCK" => (0x91, Device::Keyboard),
        "NUMLOCK" => (0x90, Device::Keyboard),
        "PAUSE" | "BREAK" => (0x13, Device::Keyboard),
        "NUMPAD0" => (0x60, Device::Keyboard),
        "NUMPAD1" => (0x61, Device::Keyboard),
        "NUMPAD2" => (0x62, Device::Keyboard),
        "NUMPAD3" => (0x63, Device::Keyboard),
        "NUMPAD4" => (0x64, Device::Keyboard),
        "NUMPAD5" => (0x65, Device::Keyboard),
        "NUMPAD6" => (0x66, Device::Keyboard),
        "NUMPAD7" => (0x67, Device::Keyboard),
        "NUMPAD8" => (0x68, Device::Keyboard),
        "NUMPAD9" => (0x69, Device::Keyboard),
        "UP" => (0x26, Device::Keyboard),
        "DOWN" => (0x28, Device::Keyboard),
        "LEFT" => (0x25, Device::Keyboard),
        "RIGHT" => (0x27, Device::Keyboard),
        // 修饰符（作为独立键时）
        //
        // 🔴 AHK 同时接受 `LControl` 与 `LCtrl` 两种写法（Round 74 补）。
        //    只认长名会让配置里写 `LCtrl` 的热键**静默失效** ——
        //    `parse_hotkey_name` 返回 None，注册时被跳过，用户按了没反应。
        "LCONTROL" | "LCTRL" => (0xA2, Device::Keyboard),
        "RCONTROL" | "RCTRL" => (0xA3, Device::Keyboard),
        "LSHIFT" => (0xA0, Device::Keyboard),
        "RSHIFT" => (0xA1, Device::Keyboard),
        "LALT" => (0xA4, Device::Keyboard),
        "RALT" => (0xA5, Device::Keyboard),
        "LWIN" => (0x5B, Device::Keyboard),
        "RWIN" => (0x5C, Device::Keyboard),
        // 鼠标按钮 —— 单独返回 Mouse 设备，绑定层据此跳过
        "LBUTTON" => return Some((0x01, Device::Mouse)),
        "RBUTTON" => return Some((0x02, Device::Mouse)),
        "MBUTTON" => return Some((0x04, Device::Mouse)),
        "XBUTTON1" => return Some((0x05, Device::Mouse)),
        "XBUTTON2" => return Some((0x06, Device::Mouse)),
        "WHEELUP" => return Some((0x00, Device::Mouse)),
        "WHEELDOWN" => return Some((0x00, Device::Mouse)),
        // 媒体键
        "MEDIA_NEXT" => (0xB0, Device::Keyboard),
        "MEDIA_PREV" => (0xB1, Device::Keyboard),
        "MEDIA_STOP" => (0xB2, Device::Keyboard),
        "MEDIA_PLAY_PAUSE" => (0xB3, Device::Keyboard),
        "VOLUME_MUTE" => (0xAD, Device::Keyboard),
        "VOLUME_DOWN" => (0xAE, Device::Keyboard),
        "VOLUME_UP" => (0xAF, Device::Keyboard),
        _ => {
            // F1-F24（F1 = 0x70）
            if let Some(rest) = upper.strip_prefix('F') {
                if let Ok(n) = rest.parse::<u16>() {
                    if (1..=24).contains(&n) {
                        return Some((0x6F + n, Device::Keyboard));
                    }
                }
            }
            return None;
        }
    };

    Some((vk, dev))
}

/// 解析 AHK 热键字符串。
///
/// 返回 `Err` 表示：伪热键、或键名未知。
pub fn parse_ahk_hotkey(s: &str) -> Result<ParsedHotkey, String> {
    let raw = s.trim();
    if raw.is_empty() {
        return Err("empty hotkey".into());
    }
    if is_pseudo_hotkey(raw) {
        return Err(format!("pseudo hotkey: {raw}"));
    }

    let mut mods = Mods::default();
    let mut wildcard = false;
    let mut rest = raw;

    // 逐字符剥前缀修饰符（每轮重新取首字符，因为 rest 会被缩短）
    while let Some(c) = rest.chars().next() {
        match c {
            '*' => {
                wildcard = true;
                rest = &rest[1..];
            }
            '^' => {
                mods.ctrl = true;
                rest = &rest[1..];
            }
            '!' => {
                mods.alt = true;
                rest = &rest[1..];
            }
            '+' => {
                mods.shift = true;
                rest = &rest[1..];
            }
            '#' => {
                mods.win = true;
                rest = &rest[1..];
            }
            // `~` = 不吞键、`$` = 钩子优先。本阶段只做影子记录，语义忽略。
            '~' | '$' => {
                rest = &rest[1..];
            }
            _ => break,
        }
    }

    // 花括号包裹的键名：{tab} / {esc}
    let key = if rest.starts_with('{') && rest.ends_with('}') && rest.len() > 2 {
        &rest[1..rest.len() - 1]
    } else {
        rest
    };

    if key.is_empty() {
        return Err(format!("no key name in: {raw}"));
    }

    let (vk, device) = key_name_to_vk(key).ok_or_else(|| format!("unknown key name: {key}"))?;
    Ok(ParsedHotkey {
        vk,
        device,
        wildcard,
        mods,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 旧生产配置里的 11 个热键形态快照（本测试不读配置文件，只钉住解析器覆盖）。
    #[test]
    fn parses_real_hotkeys_snapshot() {
        let real = [
            "*.",
            "*3",
            "*;",
            "*CapsLock",
            "*Space",
            "*f",
            "*j",
            "RButton",
            "Tab",
            "XButton1",
            "f",
        ];
        for h in real {
            let p = parse_ahk_hotkey(h).unwrap_or_else(|e| panic!("{h} 解析失败: {e}"));
            assert_eq!(p.wildcard, h.starts_with('*'), "{h} wildcard 标记错误");
        }
    }

    #[test]
    fn pseudo_hotkeys_are_rejected() {
        for p in ["customHotkeys", "capslockAbbr", "semicolonAbbr", "settings"] {
            assert!(parse_ahk_hotkey(p).is_err(), "{p} 应被识别为伪热键");
        }
    }

    #[test]
    fn wildcard_prefix_is_captured() {
        let p = parse_ahk_hotkey("*CapsLock").unwrap();
        assert!(p.wildcard);
        assert_eq!(p.vk, 0x14);
        assert_eq!(p.device, Device::Keyboard);
        assert_eq!(p.mods, Mods::default());
    }

    #[test]
    fn mouse_keys_report_mouse_device() {
        // 鼠标键也能解析出 vk，但设备必须标成 Mouse，否则绑定层会当成键盘键
        for k in ["*LButton", "*RButton", "*MButton", "*XButton1", "*XButton2"] {
            let p = parse_ahk_hotkey(k).unwrap();
            assert_eq!(p.device, Device::Mouse, "{k} 应标为鼠标设备");
        }
    }

    #[test]
    fn keyboard_keys_report_keyboard_device() {
        for k in ["*a", "*CapsLock", "F12", "*;"] {
            assert_eq!(parse_ahk_hotkey(k).unwrap().device, Device::Keyboard);
        }
    }

    #[test]
    fn modifier_prefixes_are_captured() {
        let p = parse_ahk_hotkey("^!a").unwrap();
        assert!(!p.wildcard);
        assert!(p.mods.ctrl && p.mods.alt);
        assert_eq!(p.vk, 0x41);
    }

    #[test]
    fn brace_wrapped_keys_parse() {
        assert_eq!(parse_ahk_hotkey("^!{tab}").unwrap().vk, 0x09);
        assert_eq!(parse_ahk_hotkey("{esc}").unwrap().vk, 0x1B);
    }

    #[test]
    fn function_keys_parse() {
        assert_eq!(parse_ahk_hotkey("F1").unwrap().vk, 0x70);
        assert_eq!(parse_ahk_hotkey("F12").unwrap().vk, 0x7B);
    }

    #[test]
    fn unknown_key_is_error_not_panic() {
        assert!(parse_ahk_hotkey("NotAKey").is_err());
        assert!(parse_ahk_hotkey("").is_err());
    }

    #[test]
    fn to_binding_carries_wildcard() {
        let p = parse_ahk_hotkey("*f").unwrap();
        let b = p.to_binding("act");
        assert!(b.wildcard);
        assert_eq!(b.action_id, "act");
    }

    #[test]
    fn every_type7_remap_target_resolves_to_a_vk() {
        // 反向校验：TypeID 7 的 remap 表（textfeature.rs:341-358）里每个名字
        // 都必须能被 key_name_to_vk 解析，否则 `Send("{blind}{target}")`
        // 会静默变成空操作。`appskey` 就是这样漏掉的（实测 valueID 17 无动作）。
        for v in 1..=40 {
            if let Some(target) = crate::textfeature::remap_value(v) {
                assert!(
                    key_name_to_vk(target).is_some(),
                    "remap valueID {v} 的目标 `{target}` 无法解析成 VK"
                );
            }
        }
    }

    #[test]
    fn every_type7_send_string_parses() {
        for v in 1..=40 {
            if let Some(keys) = crate::textfeature::send_value(v) {
                assert!(
                    crate::sendseq::parse_keys_to_send(keys).is_ok(),
                    "send valueID {v} 的按键串 `{keys}` 无法解析"
                );
            }
        }
    }

    #[test]
    fn appskey_resolves() {
        assert_eq!(key_name_to_vk_pub("appskey"), Some(0x5D));
    }
}
