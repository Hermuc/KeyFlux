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

/// 解析后的热键。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedHotkey {
    /// 虚拟键码
    pub vk: u16,
    /// AHK `*` 前缀：无论修饰符如何都触发
    pub wildcard: bool,
    /// 修饰符要求（wildcard 为真时忽略）
    pub mods: Mods,
}

impl ParsedHotkey {
    /// 转成热键表里的 [`Binding`]。
    pub fn to_binding(&self, action_id: impl Into<String>) -> Binding {
        Binding {
            action_id: action_id.into(),
            wildcard: self.wildcard,
            require_shift: self.mods.shift,
            require_ctrl: self.mods.ctrl,
            require_alt: self.mods.alt,
            require_win: self.mods.win,
        }
    }
}

/// 伪热键：这些不是真实按键，而是生成端用来标记特殊模式。
///
/// 来源：templates/keyflux.tmpl 的 NewKeymap(...) 调用点。
pub const PSEUDO_HOTKEYS: &[&str] = &[
    "customHotkeys",
    "capslockAbbr",
    "semicolonAbbr",
    "settings",
    "singlePress",
];

/// 是否为伪热键（不注册真实按键）。
pub fn is_pseudo_hotkey(s: &str) -> bool {
    PSEUDO_HOTKEYS.contains(&s)
}

/// 键名 → VK 码。只覆盖实测配置出现的键 + 常用键。
fn key_name_to_vk(name: &str) -> Option<u16> {
    let upper = name.to_ascii_uppercase();

    // 单字母 A-Z（'A' = 0x41）与数字 0-9（'0' = 0x30）
    if upper.len() == 1 {
        let c = upper.chars().next()?;
        if c.is_ascii_alphanumeric() {
            return Some(c as u16);
        }
    }

    Some(match upper.as_str() {
        // 符号（OEM 键）
        ";" => 0xBA,
        "." => 0xBE,
        "," => 0xBC,
        "/" => 0xBF,
        "\\" => 0xDC,
        "-" => 0xBD,
        "=" => 0xBB,
        "[" => 0xDB,
        "]" => 0xDD,
        "'" => 0xDE,
        "`" => 0xC0,
        // 功能键
        "CAPSLOCK" => 0x14,
        "SPACE" => 0x20,
        "TAB" => 0x09,
        "ENTER" => 0x0D,
        "ESC" | "ESCAPE" => 0x1B,
        "BACKSPACE" => 0x08,
        "DELETE" | "DEL" => 0x2E,
        "INSERT" => 0x2D,
        "HOME" => 0x24,
        "END" => 0x23,
        "PAGEUP" => 0x21,
        "PAGEDOWN" => 0x22,
        "UP" => 0x26,
        "DOWN" => 0x28,
        "LEFT" => 0x25,
        "RIGHT" => 0x27,
        // 修饰符（作为独立键时）
        "LCONTROL" => 0xA2,
        "RCONTROL" => 0xA3,
        "LSHIFT" => 0xA0,
        "RSHIFT" => 0xA1,
        "LALT" => 0xA4,
        "RALT" => 0xA5,
        "LWIN" => 0x5B,
        "RWIN" => 0x5C,
        // 鼠标按钮
        "LBUTTON" => 0x01,
        "RBUTTON" => 0x02,
        "MBUTTON" => 0x04,
        "XBUTTON1" => 0x05,
        "XBUTTON2" => 0x06,
        // 媒体键
        "MEDIA_NEXT" => 0xB0,
        "MEDIA_PREV" => 0xB1,
        "MEDIA_STOP" => 0xB2,
        "MEDIA_PLAY_PAUSE" => 0xB3,
        "VOLUME_MUTE" => 0xAD,
        "VOLUME_DOWN" => 0xAE,
        "VOLUME_UP" => 0xAF,
        _ => {
            // F1-F24（F1 = 0x70）
            if let Some(rest) = upper.strip_prefix('F') {
                if let Ok(n) = rest.parse::<u16>() {
                    if (1..=24).contains(&n) {
                        return Some(0x6F + n);
                    }
                }
            }
            return None;
        }
    })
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

    let vk = key_name_to_vk(key).ok_or_else(|| format!("unknown key name: {key}"))?;
    Ok(ParsedHotkey { vk, wildcard, mods })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_every_real_hotkey_from_config() {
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
        assert_eq!(p.mods, Mods::default());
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
}
