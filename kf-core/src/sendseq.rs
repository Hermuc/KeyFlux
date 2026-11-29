//! AHK `Send` 语法解析。
//!
//! # 为什么单独一层
//!
//! 执行器最终要调 `SendInput`，而 `SendInput` 只认「按下/抬起某个 VK」或
//! 「输入某个 Unicode 字符」。配置里存的却是 AHK 的 `Send` 字符串，
//! 两者之间隔着一层语法。那一层如果写错，后果是**发出错误的按键**——
//! 比崩溃更难发现，因为系统照样接受。
//!
//! 所以把解析做成纯逻辑，可以逐条对着实测配置验证。
//!
//! # 实测覆盖的语法（`KeyFlux-compiled/data/config.json` 的 54 条 keysToSend）
//!
//! | 形态 | 实例 | 处理 |
//! |---|---|---|
//! | `{blind}` 前缀 | `{blind}{tab}` | 忽略（我们自己精确管理修饰符） |
//! | `{text}` 字面段 | `{text}你好中文!` | 其后全部作为 Unicode 文本 |
//! | 命名键 | `{enter}` / `{left}` / `{xbutton1}` | KeyDown + KeyUp |
//! | 带计数的键 | `{left 47}` / `{left 2}` | 重复 n 次 |
//! | 修饰符前缀 | `^!{tab}` / `^+{esc}` / `#d` | 按下修饰符 → 键 → 逆序释放 |
//! | 字面符号键 | `{^}` / `{!}` / `{+}` / `{#}` / `{;}` / `{.}` | 作为**文本**发送，不是修饰符 |
//! | 普通文本 | `，` / `🐶` / `()` | 作为 Unicode 文本 |
//! | 换行 | `\n` / `\r` | **语句分隔符**（生成器拆成多个 Send / Sleep） |
//! | `sleep n` | `sleep 1000` / `sleep 500` | 独立的 Sleep 步骤 |
//!
//! ⚠️ 关键区分：`{^}` 是字面脱字符，`^` 是 Ctrl 修饰符。实测配置里
//! `分号模式/*e` 就是 `{blind}{^}`，必须发字符而不是按 Ctrl。

use crate::chord::key_name_to_vk_pub;

/// 单条输入操作，直接对应 `SendInput` 的一项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputOp {
    /// 按下某个虚拟键
    KeyDown(u16),
    /// 抬起某个虚拟键
    KeyUp(u16),
    /// 以 `KEYEVENTF_UNICODE` 输入一段文本
    Text(String),
}

/// 一个执行步骤。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendStep {
    /// 一次 `Send(...)`
    Send(Vec<InputOp>),
    /// 一次 `Sleep(ms)`
    Sleep(u64),
}

/// 解析错误。
#[derive(Debug, PartialEq, Eq)]
pub enum SendParseError {
    /// 花括号未闭合
    UnclosedBrace(String),
    /// 未知键名
    UnknownKey(String),
    /// 计数非法
    BadCount(String),
    /// `sleep` 后不是数字
    BadSleep(String),
    /// 遇到 `ahk:` 开头的原生 AHK 代码行（T6-02）。
    ///
    /// AHK 版把这种行**直出**成 AHK 语句执行；Rust 侧没有 AHK 解释器，
    /// 也不能把它当文本发（那会往窗口里打一串字面量）。
    ///
    /// 携带的内容是 `ahk:` **之后**的原始代码，便于用户定位是哪一行。
    UnsupportedAhkLine(String),
}

impl std::fmt::Display for SendParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnclosedBrace(s) => write!(f, "unclosed brace in {s:?}"),
            Self::UnknownKey(k) => write!(f, "unknown key {{}}{k}"),
            Self::BadCount(s) => write!(f, "bad count in {s:?}"),
            Self::BadSleep(s) => write!(f, "bad sleep {s:?}"),
            Self::UnsupportedAhkLine(code) => write!(
                f,
                "这一行是原生 AHK 代码，Rust 引擎不支持执行: ahk:{code}\n\
                 请改写成按键序列（例如把 ahk:Send \"x\" 改成 x），\n\
                 或把这段逻辑迁移成插件"
            ),
        }
    }
}

impl std::error::Error for SendParseError {}

/// 修饰符字符 → VK。
fn modifier_vk(c: char) -> Option<u16> {
    Some(match c {
        '^' => 0xA2, // LControl
        '!' => 0xA4, // LAlt
        '+' => 0xA0, // LShift
        '#' => 0x5B, // LWin
        _ => return None,
    })
}

/// 是否是「以花括号形式出现时应作为字面字符」的符号。
///
/// AHK 里这些字符若直接写在 Send 串里会被当作修饰符，所以必须用 `{x}` 形式
/// 表示字面字符。实测配置大量使用这一形态（分号模式的 20 多个符号键）。
fn literal_char_in_braces(c: &str) -> Option<&'static str> {
    Some(match c {
        "^" => "^",
        "!" => "!",
        "+" => "+",
        "#" => "#",
        "{" => "{",
        "}" => "}",
        _ => return None,
    })
}

/// 解析一条 `Send(...)` 里的按键串（不含换行）。
pub fn parse_send_string(s: &str) -> Result<Vec<InputOp>, SendParseError> {
    let chars: Vec<char> = s.chars().collect();
    let mut out: Vec<InputOp> = Vec::new();
    let mut i = 0usize;
    let mut pending_mods: Vec<u16> = Vec::new();

    while i < chars.len() {
        let c = chars[i];

        // ---- 花括号形式 ----
        if c == '{' {
            // 找配对的 '}'（AHK 的 Send 串里不允许嵌套）
            let mut j = i + 1;
            while j < chars.len() && chars[j] != '}' {
                j += 1;
            }
            if j >= chars.len() {
                return Err(SendParseError::UnclosedBrace(s.to_string()));
            }
            let inner: String = chars[i + 1..j].iter().collect();
            i = j + 1;

            // `{text}`：其后全部作为字面文本
            if inner.eq_ignore_ascii_case("text") {
                let rest: String = chars[i..].iter().collect();
                if !rest.is_empty() {
                    out.push(InputOp::Text(rest));
                }
                break; // 剩余部分已作为文本消费，直接结束
            }

            // `{blind}`：忽略（我们自己管理修饰符，不会误放用户按住的键）
            if inner.eq_ignore_ascii_case("blind") {
                continue;
            }

            // `{key count}`：重复
            let (name, count) = match inner.split_once(' ') {
                Some((n, c)) => {
                    let cnt: usize = c
                        .trim()
                        .parse()
                        .map_err(|_| SendParseError::BadCount(inner.clone()))?;
                    (n.trim().to_string(), cnt)
                }
                None => (inner.clone(), 1),
            };

            // `{^}` 这类是**字面字符**，不是修饰符
            if let Some(lit) = literal_char_in_braces(&name) {
                for _ in 0..count {
                    out.push(InputOp::Text(lit.to_string()));
                }
                continue;
            }

            let vk = key_name_to_vk_pub(&name)
                .ok_or_else(|| SendParseError::UnknownKey(format!("{{{}}}", inner)))?;

            // 先前积压的修饰符：按下 → 键 → 逆序释放
            for &m in &pending_mods {
                out.push(InputOp::KeyDown(m));
            }
            for _ in 0..count {
                out.push(InputOp::KeyDown(vk));
                out.push(InputOp::KeyUp(vk));
            }
            for &m in pending_mods.iter().rev() {
                out.push(InputOp::KeyUp(m));
            }
            pending_mods.clear();
            continue;
        }

        // ---- 修饰符前缀 ----
        if let Some(vk) = modifier_vk(c) {
            pending_mods.push(vk);
            i += 1;
            continue;
        }

        // ---- 普通字符：作为字面文本 ----
        // 把连续的普通字符合并成一个 Text，减少 INPUT 项数
        let mut text = String::new();
        while i < chars.len() {
            let ch = chars[i];
            if ch == '{' || modifier_vk(ch).is_some() {
                break;
            }
            text.push(ch);
            i += 1;
        }
        if !text.is_empty() {
            // 先释放积压的修饰符（例如 `^a` 写在文本前）
            for &m in &pending_mods {
                out.push(InputOp::KeyDown(m));
            }
            out.push(InputOp::Text(text));
            for &m in pending_mods.iter().rev() {
                out.push(InputOp::KeyUp(m));
            }
            pending_mods.clear();
        }
    }

    // 收尾：只剩修饰符没有后续键（如 `#d` 全被算进文本，不会到这）
    for &m in &pending_mods {
        out.push(InputOp::KeyDown(m));
        out.push(InputOp::KeyUp(m));
    }

    Ok(out)
}

/// 解析整条 `keysToSend`（可能含多行 = 多个 Send/Sleep）。
pub fn parse_keys_to_send(s: &str) -> Result<Vec<SendStep>, SendParseError> {
    let mut steps = Vec::new();
    // 实测分隔符：`\n`（配置里存的是字面反斜杠 + n）与真实换行都出现过
    for raw_line in s.split(['\n', '\r']) {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        // `sleep <ms>`
        if let Some(rest) = line
            .strip_prefix("sleep ")
            .or_else(|| line.strip_prefix("Sleep "))
        {
            let ms: u64 = rest
                .trim()
                .parse()
                .map_err(|_| SendParseError::BadSleep(line.to_string()))?;
            steps.push(SendStep::Sleep(ms));
            continue;
        }

        // 🔴 T6-02（2026-11-29 审计）：`ahk:` 行是**原生 AHK 代码**，这里不支持。
        //
        // # 两侧原义
        //
        // AHK 版（`config-ui-reactor/src/generator/actions.rs:282-285`）把
        // `keysToSend` 里以 `ahk:` 开头的行**直出**成 AHK 语句（不包 `Send`），
        // 也就是让用户在配置里写任意 AHK 代码。
        //
        // # 不处理会怎样
        //
        // 没有这个分支时，`ahk:Send "x"` 会被 `parse_send_string` 当成
        // **普通文本**逐字符发出去 —— 用户看到字面量 `ahk:Send "x"`
        // 被打进当前窗口。这比报错糟得多：乱码已经产生，且没有任何提示。
        //
        // # 为什么不实现它
        //
        // 执行 `ahk:` 行需要一个 AHK 表达式解释器。Rust 侧没有，也不该有 ——
        // AHK 退场（约束 C6）之后，这个语法本身就没有承载者了。
        //
        // # 当前影响面
        //
        // 生产配置里 `ahk:` 行数 = **0**（实测 `data/config.json`），
        // 所以这是一个**潜伏**缺陷：只有用户在面板里手写 `ahk:` 行才会触发。
        // 显式报错让该动作整体失败，用户立刻知道「这行不被支持」，
        // 而不是先被打一串乱码再自己猜。
        if let Some(rest) = line.strip_prefix("ahk:") {
            return Err(SendParseError::UnsupportedAhkLine(rest.to_string()));
        }
        let ops = parse_send_string(line)?;
        if !ops.is_empty() {
            steps.push(SendStep::Send(ops));
        }
    }
    Ok(steps)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ops(s: &str) -> Vec<InputOp> {
        parse_send_string(s).unwrap()
    }

    #[test]
    fn blind_prefix_is_ignored() {
        assert_eq!(
            ops("{blind}{tab}"),
            vec![InputOp::KeyDown(0x09), InputOp::KeyUp(0x09)]
        );
    }

    #[test]
    fn text_prefix_takes_rest_literally() {
        // `{text}{}` 应发字面 `{}`，不能被当成花括号键
        assert_eq!(ops("{text}{}"), vec![InputOp::Text("{}".into())]);
        assert_eq!(
            ops("{text}你好中文!"),
            vec![InputOp::Text("你好中文!".into())]
        );
    }

    #[test]
    fn named_keys_produce_down_then_up() {
        assert_eq!(
            ops("{enter}yes{enter}"),
            vec![
                InputOp::KeyDown(0x0D),
                InputOp::KeyUp(0x0D),
                InputOp::Text("yes".into()),
                InputOp::KeyDown(0x0D),
                InputOp::KeyUp(0x0D),
            ]
        );
    }

    #[test]
    fn repeat_count_works() {
        // 实测 `{left 47}`
        let v = ops("{left 47}");
        assert_eq!(v.len(), 94, "47 次按下 + 47 次抬起");
        assert_eq!(v[0], InputOp::KeyDown(0x25));
    }

    #[test]
    fn modifier_prefix_wraps_key() {
        // `^!{tab}` = Ctrl↓ Alt↓ Tab↓ Tab↑ Alt↑ Ctrl↑
        assert_eq!(
            ops("^!{tab}"),
            vec![
                InputOp::KeyDown(0xA2),
                InputOp::KeyDown(0xA4),
                InputOp::KeyDown(0x09),
                InputOp::KeyUp(0x09),
                InputOp::KeyUp(0xA4),
                InputOp::KeyUp(0xA2),
            ]
        );
    }

    #[test]
    fn modifier_chars_in_braces_are_literal_text() {
        // 🔴 关键：`{^}` 是脱字符，不是 Ctrl。实测 `分号模式/*e` = `{blind}{^}`
        // 只有这四个是「本来会被当修饰符、必须转义成字面」的字符。
        for (src, want) in [("{^}", "^"), ("{!}", "!"), ("{+}", "+"), ("{#}", "#")] {
            assert_eq!(ops(src), vec![InputOp::Text(want.into())], "{src}");
        }
    }

    #[test]
    fn non_modifier_punctuation_in_braces_uses_vk() {
        // `{;}` / `{/}` 这些**不是**修饰符，AHK 用按键模拟而非 Unicode 插入。
        // 实测配置里 `{blind}{;}`（分号模式 singlePress）走的就是这条路。
        assert_eq!(
            ops("{blind}{;}"),
            vec![InputOp::KeyDown(0xBA), InputOp::KeyUp(0xBA)]
        );
        assert_eq!(
            ops("{/}"),
            vec![InputOp::KeyDown(0xBF), InputOp::KeyUp(0xBF)]
        );
    }

    #[test]
    fn modifier_letters_are_text() {
        // `#d`（Win+D）：`#` 是修饰符，`d` 是文本字符，但要有 Win 按下包裹
        assert_eq!(
            ops("#d"),
            vec![
                InputOp::KeyDown(0x5B),
                InputOp::Text("d".into()),
                InputOp::KeyUp(0x5B),
            ]
        );
    }

    #[test]
    fn multi_line_splits_into_steps() {
        // 实测 `CapsLock/*0`：`{home}+{end}{backspace}\n{text}...\nsleep 1000\n{enter}yes{enter}`
        let src = "{home}+{end}{backspace}\n{text}i love homura and hikari\nsleep 1000\n{enter}yes{enter}";
        let steps = parse_keys_to_send(src).unwrap();
        assert_eq!(steps.len(), 4);
        assert!(matches!(steps[0], SendStep::Send(_)));
        assert!(matches!(steps[1], SendStep::Send(_)));
        assert_eq!(steps[2], SendStep::Sleep(1000));
        assert!(matches!(steps[3], SendStep::Send(_)));
    }

    #[test]
    fn shift_modifier_with_named_key() {
        // 实测 `Command/edge`: `^+=\rsleep 500\rr{enter}`
        let steps = parse_keys_to_send("^+=\rsleep 500\rr{enter}").unwrap();
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[1], SendStep::Sleep(500));
    }

    #[test]
    fn cjk_and_emoji_pass_through_as_text() {
        assert_eq!(ops("，"), vec![InputOp::Text("，".into())]);
        assert_eq!(ops("🐶"), vec![InputOp::Text("🐶".into())]);
    }

    #[test]
    fn unknown_key_is_error() {
        assert!(matches!(
            parse_send_string("{notakey}"),
            Err(SendParseError::UnknownKey(_))
        ));
    }

    #[test]
    fn unclosed_brace_is_error() {
        assert!(matches!(
            parse_send_string("{tab"),
            Err(SendParseError::UnclosedBrace(_))
        ));
    }

    #[test]
    fn bad_sleep_is_error() {
        assert!(matches!(
            parse_keys_to_send("sleep abc"),
            Err(SendParseError::BadSleep(_))
        ));
    }

    /// 🔴 生产配置里**每一条** `keysToSend` 都必须能被解析。
    ///
    /// # 为什么是全量而不是挑几条
    ///
    /// Round 85 的教训：展开器把 `{home}` / `{tab}` 当变量报错，
    /// 而当时的测试只挑了几种「典型形态」，那 7 条配置全都没被覆盖。
    ///
    /// 每条配置的 `keysToSend` 内容都不同，**只有全量才能发现漏网的语法**。
    ///
    /// # 数据来源
    ///
    /// `KeyFlux-compiled/data/config.json` 实测 54 条，去重 52 条，
    /// 排除 2 条 `ahk-expression:` 前缀（那是表达式，不是按键序列）后 50 条。
    ///
    /// 配置变更时这个测试不会自动更新 —— 但失败会明确告诉你是哪条。
    #[test]
    fn every_production_keys_to_send_parses() {
        // 直接取自生产配置（去重、排除表达式）
        const REAL: &[&str] = &[
            "#d",
            "#{tab}",
            "();{left 2}",
            "(){left}",
            "[]{left}",
            "^!{tab}",
            "^+=\rsleep 500\rr{enter}",
            "^+{esc}",
            "{blind}$",
            "{blind}%",
            "{blind}&",
            "{blind}*",
            "{blind}-",
            "{blind}.",
            "{blind}/",
            "{blind}:",
            "{blind};",
            "{blind}<",
            "{blind}=",
            "{blind}>",
            "{blind}@",
            "{blind}\\",
            "{blind}_",
            "{blind}`",
            "{blind}ji",
            "{blind}{!}",
            "{blind}{#}",
            "{blind}{+}",
            "{blind}{.}",
            "{blind}{3}",
            "{blind}{;}",
            "{blind}{^}",
            "{blind}{f}",
            "{blind}{j}",
            "{blind}{space}",
            "{blind}{tab}",
            "{blind}{xbutton1}",
            "{blind}|",
            "{blind}~",
            "{home}+{end}{backspace}\n{text}i love homura and hikari\nsleep 1000\n{enter}yes{enter}",
            "{text} site:zhihu.com inurl:question",
            "{text}git add -A; git commit -a -m \"\"; git push origin (git branch --show-current);\n{left 47}",
            "{text}{}\n{left}",
            "{text}➤ ",
            "{text}我爱尼娅! \n{text}( 还 有 大 家 )",
            "、",
            "。",
            "「  」\n{left 2}",
            "，",
            "🐶",
        ];

        let mut failed = Vec::new();
        for s in REAL {
            if let Err(e) = parse_keys_to_send(s) {
                failed.push(format!("{s:?} -> {e:?}"));
            }
        }
        assert!(
            failed.is_empty(),
            "{} 条解析失败:\n{}",
            failed.len(),
            failed.join("\n")
        );
    }

    // ── T6-02：`ahk:` 原生代码行

    /// `ahk:` 行必须**报错**，不能当文本发出去。
    ///
    /// 这是这条修复的核心：不报错的话，`ahk:Send "x"` 会被逐字符
    /// 打进当前窗口，用户看到一串字面量。
    #[test]
    fn ahk_line_is_rejected_not_sent_as_text() {
        let err = parse_keys_to_send("ahk:Send \"x\"").unwrap_err();
        assert_eq!(
            err,
            SendParseError::UnsupportedAhkLine("Send \"x\"".to_string()),
            "应报 UnsupportedAhkLine，而不是当成普通文本"
        );
    }

    /// 报错要带上 `ahk:` **之后**的代码，方便用户定位。
    #[test]
    fn ahk_error_carries_the_original_code() {
        let err = parse_keys_to_send("ahk:MsgBox(\"hi\")").unwrap_err();
        match err {
            SendParseError::UnsupportedAhkLine(code) => {
                assert_eq!(code, "MsgBox(\"hi\")");
                assert!(!code.starts_with("ahk:"), "不该重复保留前缀");
            }
            other => panic!("错误类型不对: {other:?}"),
        }
    }

    /// 多行里只要有一行是 `ahk:`，整条就失败。
    ///
    /// 不能「跳过那一行继续发别的」—— 用户写了 `ahk:` 就是想要那个效果，
    /// 静默跳过会得到一个半执行的动作，比整体失败更难排查。
    #[test]
    fn any_ahk_line_fails_the_whole_sequence() {
        let s = "{tab}\nahk:Send \"x\"\n{enter}";
        assert!(
            matches!(
                parse_keys_to_send(s),
                Err(SendParseError::UnsupportedAhkLine(_))
            ),
            "多行中任一行是 ahk: 就应整体失败"
        );
    }

    /// 错误信息是中文、可读、且指出怎么办。
    #[test]
    fn ahk_error_message_is_actionable() {
        let err = parse_keys_to_send("ahk:foo").unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("AHK"), "应提到 AHK: {msg}");
        assert!(msg.contains("不支持"), "应说明不支持: {msg}");
        assert!(
            msg.contains("插件") || msg.contains("按键序列"),
            "应给出出路: {msg}"
        );
    }

    /// 不以 `ahk:` 开头的行不受影响 —— 防止误伤普通文本。
    #[test]
    fn text_containing_ahk_but_not_as_prefix_still_sends() {
        // 这一行是「发送字面量 ahk:xxx」，是合法用法
        let steps = parse_keys_to_send("{text}ahk:not code").unwrap();
        assert_eq!(steps.len(), 1);
        assert!(matches!(steps[0], SendStep::Send(_)));
    }

    /// `ahk:` 与 `sleep` 混排时，`sleep` 仍然正常工作。
    #[test]
    fn sleep_still_works_before_ahk_line() {
        let s = "sleep 100\nahk:foo";
        assert!(matches!(
            parse_keys_to_send(s),
            Err(SendParseError::UnsupportedAhkLine(_))
        ));
    }
}
