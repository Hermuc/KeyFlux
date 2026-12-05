//! 搜索模式下的英文字母大小写归一化。
//!
//! # 纯逻辑模块
//!
//! 本文件**不触碰任何 Win32 符号**：它只接收「一个字符 + Shift 是否按下」，
//! 返回该字符应该是什么。Shift 的真实状态由调用方（`win::wndproc`）读取。
//! 这样归一化规则可以完全脱离窗口 `cargo test`。
//!
//! # 要解决的问题
//!
//! 用户开着 CapsLock 进搜索模式打字，字母全是大写 —— 而搜索是**大小写不敏感**
//! 的（见 `textmatch` / `search` 里的折叠），大写不影响命中，但会让人觉得输入
//! 状态不受控。更实际的影响是：需要区分大小写的场景（正则、路径片段）里，
//! 用户得先关 CapsLock 才能打小写。
//!
//! # 规则
//!
//! 搜索模式下**忽略 CapsLock**：字母大小写只由 Shift 决定。
//!
//! | CapsLock | Shift | Windows 给的原字符 | 归一化后 |
//! |:---:|:---:|:---:|:---:|
//! | 开 | 没按 | `A` | `a` |
//! | 开 | 按住 | `a` | `A` |
//! | 关 | 没按 | `a` | `a`（不变） |
//! | 关 | 按住 | `A` | `A`（不变） |
//!
//! 也就是说：**输出只看 Shift**，CapsLock 被完全忽略。
//!
//! # 边界
//!
//! 只处理 ASCII 字母（`A-Z` / `a-z`）。以下一律原样返回：
//!   - 中文/日文等 IME 上屏的码元（不在字母区间）
//!   - 数字、标点、符号
//!   - 控制字符（退格 8、回车 13、Tab 9 等 —— 它们是 `Char` 事件里的命令，不是文本）

const UPPER_A: u16 = b'A' as u16;
const UPPER_Z: u16 = b'Z' as u16;
const LOWER_A: u16 = b'a' as u16;
const LOWER_Z: u16 = b'z' as u16;

/// `ch` 是否是 ASCII 字母（大写或小写）。
pub fn is_ascii_alpha(ch: u16) -> bool {
    (UPPER_A..=UPPER_Z).contains(&ch) || (LOWER_A..=LOWER_Z).contains(&ch)
}

/// 按「Shift 决定大小写、忽略 CapsLock」归一化一个字符。
///
/// - `ch`：Windows 已按当前键盘状态转换过的字符。
/// - `shift_down`：当前 Shift 是否按下。
///
/// 非 ASCII 字母原样返回（含中文、数字、标点、控制字符）。
pub fn normalize_search_char(ch: u16, shift_down: bool) -> u16 {
    if !is_ascii_alpha(ch) {
        return ch;
    }
    if shift_down {
        // 要大写：小写字母 - 32；已经是大写的保持不变。
        if (LOWER_A..=LOWER_Z).contains(&ch) {
            ch - 32
        } else {
            ch
        }
    } else {
        // 要小写：大写字母 + 32；已经是小写的保持不变。
        if (UPPER_A..=UPPER_Z).contains(&ch) {
            ch + 32
        } else {
            ch
        }
    }
}

/// 查询区文字在**显示层**是否强制大写。
///
/// 原版命令框把输入文本整体大写后逐字排布（`abc` → `A B C`），这是常态的观感，
/// 由绘制层 `CharUpperW` 实现。
///
/// 搜索模式必须关掉这条大写化：否则 `normalize_search_char` 的成果在屏幕上看不见 ——
/// 默认小写与「按住 Shift」的大写都会显示成同样的 `A B C`，用户既无从确认 CapsLock
/// 已被忽略，也无从确认 Shift 切换生效。
pub fn display_force_upper(search_mode: bool) -> bool {
    !search_mode
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 四种 CapsLock/Shift 组合：输出只看 Shift。
    ///
    /// 注意：函数拿到的是**Windows 已转换过**的字符，所以「CapsLock 开 + 没按 Shift」
    /// 传进来的是 `A`（大写），要变成 `a`；「CapsLock 开 + 按住 Shift」传进来的是
    /// `a`（XOR 结果），要变成 `A`。
    #[test]
    fn caps_lock_is_ignored_only_shift_matters() {
        // CapsLock 开 + 没按 Shift → Windows 给 A → 要 a
        assert_eq!(normalize_search_char(b'A' as u16, false), b'a' as u16);
        // CapsLock 开 + 按住 Shift → Windows 给 a → 要 A
        assert_eq!(normalize_search_char(b'a' as u16, true), b'A' as u16);
        // CapsLock 关 + 没按 Shift → Windows 给 a → 仍是 a
        assert_eq!(normalize_search_char(b'a' as u16, false), b'a' as u16);
        // CapsLock 关 + 按住 Shift → Windows 给 A → 仍是 A
        assert_eq!(normalize_search_char(b'A' as u16, true), b'A' as u16);
    }

    /// 全部 26 个字母在两个方向上都对。
    #[test]
    fn all_letters_roundtrip() {
        for i in 0..26u16 {
            let up = b'A' as u16 + i;
            let low = b'a' as u16 + i;
            assert_eq!(
                normalize_search_char(up, false),
                low,
                "A-Z → a-z（偏移 {i}）"
            );
            assert_eq!(
                normalize_search_char(low, true),
                up,
                "a-z → A-Z（偏移 {i}）"
            );
            assert_eq!(
                normalize_search_char(low, false),
                low,
                "小写保持不变（偏移 {i}）"
            );
            assert_eq!(
                normalize_search_char(up, true),
                up,
                "大写保持不变（偏移 {i}）"
            );
        }
    }

    /// 非字母一律原样返回 —— 这是「不影响中文输入」的关键。
    #[test]
    fn non_letters_are_untouched() {
        let cases: [(u16, &str); 8] = [
            (0x4E2D, "中"), // 中文「中」
            (0x3042, "あ"), // 日文「あ」
            (b'1' as u16, "1"),
            (b' ' as u16, "空格"),
            (b'-' as u16, "-"),
            (8, "退格"),
            (13, "回车"),
            (9, "Tab"),
        ];
        for (ch, name) in cases {
            assert_eq!(
                normalize_search_char(ch, false),
                ch,
                "{name} 不应被改（无 Shift）"
            );
            assert_eq!(
                normalize_search_char(ch, true),
                ch,
                "{name} 不应被改（按 Shift）"
            );
        }
    }

    /// 边界：`A`/`Z`/`a`/`z` 四个端点，以及紧邻的非字母码点。
    #[test]
    fn boundaries() {
        assert!(is_ascii_alpha(b'A' as u16));
        assert!(is_ascii_alpha(b'Z' as u16));
        assert!(is_ascii_alpha(b'a' as u16));
        assert!(is_ascii_alpha(b'z' as u16));
        // 紧邻的非字母
        assert!(!is_ascii_alpha(0x40), "`@` 不是字母");
        assert!(!is_ascii_alpha(0x5B), "`[` 不是字母");
        assert!(!is_ascii_alpha(0x60), "` 不是字母");
        assert!(!is_ascii_alpha(0x7B), "左花括号 0x7B 不是字母");
        // 归一化不动它们
        assert_eq!(normalize_search_char(0x40, true), 0x40);
        assert_eq!(normalize_search_char(0x5B, false), 0x5B);
    }

    /// 显示层大写化只在常态开启；搜索模式必须保留真实大小写。
    ///
    /// 守护的是本模块与绘制层的契约：一旦有人在 `draw_query_text` 里无条件
    /// `CharUpperW`，搜索模式就又会把 `kefy` 显示成 `K E F Y`，
    /// 「默认小写、Shift 大写」在界面上彻底不可见。
    #[test]
    fn display_upper_is_disabled_in_search_mode() {
        assert!(display_force_upper(false), "常态保持原版全大写观感");
        assert!(!display_force_upper(true), "搜索模式不得大写化");
    }
}
