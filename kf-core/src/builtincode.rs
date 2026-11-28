//! TypeID 8 内联 AHK 代码的识别与强类型化。
//!
//! # 为什么必须强类型化
//!
//! TypeID 8 的 `ahkCode` 是一段**裸 AHK 表达式**（无 `ahk-expression:` 前缀）。
//! 全 Rust 后不能解释执行，只能逐个人工迁移。但配置里实际只出现了 **3 种形态**：
//!
//! | 实测配置 | 次数 |
//! |---|---|
//! | `CenterAndResizeWindow(1740, 1000)` | 1 |
//! | `ProcessExistSendKeyOrRun("TIM.exe", "^!z", "shortcuts\\TIM.lnk")` | 1 |
//! | `ProcessExistSendKeyOrRun("Weixin.exe", "^!w", "shortcuts\\微信.lnk")` | 1 |
//!
//! 把它们识别成强类型之后，执行器不需要任何 AHK 知识；识别不了的**显式报错**
//! （`BuiltinCode::Unrecognized`），而不是静默失败。
//!
//! # 权威语义
//!
//! `bin/lib/actions/builtins/type1_activate_or_run.ahk:139-145`：
//!
//! ```ahk
//! ProcessExistSendKeyOrRun(pname, key, target) {
//!   if ProcessExist(pname) {
//!     Send(key)
//!   } else {
//!     RunPrograms(target)
//!   }
//! }
//! ```
//!
//! ⚠️ 注意：它**只**按进程名判断，不做窗口匹配，也不做托盘导航。
//! 这与 `ActivateOrRun`（TypeID 1）是两套不同的逻辑，不能混用。

/// 已识别的内联 AHK 代码。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuiltinCode {
    /// `CenterAndResizeWindow(w, h)`
    CenterAndResize {
        /// 目标宽度
        width: i32,
        /// 目标高度
        height: i32,
    },
    /// `ProcessExistSendKeyOrRun(pname, key, target)`
    ProcessExistSendKeyOrRun {
        /// 进程名（如 `Weixin.exe`）
        process: String,
        /// 进程存在时发送的按键（AHK `Send` 语法）
        keys: String,
        /// 进程不存在时启动的目标
        target: String,
    },
    /// `AlignComment()` —— 对齐代码注释（原 `bin/AlignComment.ahk`）。
    ///
    /// # 为什么变成内建
    ///
    /// 原实现是配置里一条 `actionTypeID: 1` 的动作，
    /// `target = bin\\AutoHotkey64.exe`、`args = bin\\AlignComment.ahk`
    /// （`data/config.json:2075-2076`）。
    ///
    /// 只要还有动作这样写，删掉 `AutoHotkey64.exe` 就会让功能失效 ——
    /// 这是 C6「AHK 完全退场」的实质阻塞。做成内建之后那条配置不再需要 AHK。
    AlignComment,
    /// `CollectText()` —— 连续复制收集器（原 `bin/CollectText.ahk`）。
    ///
    /// # 为什么是内建而不是普通动作
    ///
    /// 配置里它长这样（`data/config.json:2185-2186`）：
    ///
    /// ```json
    /// { "actionTypeID": 1, "target": "bin\\AutoHotkey64.exe",
    ///   "args": "bin\\CollectText.ahk" }
    /// ```
    ///
    /// 表面是「启动一个程序」，实质是「执行收集器这个能力」。
    /// 只要还这样写，删掉 `AutoHotkey64.exe` 就会让它失效。
    ///
    /// 做成内建后，引擎启动**自己**（`--collect-text`）跑收集器窗口，
    /// 不再需要 AHK。
    CollectText,
    /// 无法识别的形态（保留原文，执行时显式报错）
    Unrecognized(String),
}

/// 从 `ahkCode` 原文识别。
///
/// 从不返回 `Err`：识别不了就是 `Unrecognized`，把判断推迟到执行期，
/// 这样**配置解析**不会因为一条未知代码而整体失败。
pub fn parse_builtin_code(src: &str) -> BuiltinCode {
    let s = src.trim();

    if let Some(rest) = s.strip_prefix("CenterAndResizeWindow(") {
        if let Some(args) = rest.strip_suffix(')') {
            let parts: Vec<&str> = args.split(',').map(|p| p.trim()).collect();
            if parts.len() == 2 {
                if let (Ok(w), Ok(h)) = (parts[0].parse::<i32>(), parts[1].parse::<i32>()) {
                    return BuiltinCode::CenterAndResize {
                        width: w,
                        height: h,
                    };
                }
            }
        }
        return BuiltinCode::Unrecognized(s.to_string());
    }

    if let Some(rest) = s.strip_prefix("ProcessExistSendKeyOrRun(") {
        if let Some(args) = rest.strip_suffix(')') {
            if let Some(t) = parse_three_string_args(args) {
                return BuiltinCode::ProcessExistSendKeyOrRun {
                    process: t.0,
                    keys: t.1,
                    target: t.2,
                };
            }
        }
        return BuiltinCode::Unrecognized(s.to_string());
    }

    // `AlignComment()` / `CollectText()` —— 无参数。
    if s == "AlignComment()" {
        return BuiltinCode::AlignComment;
    }
    if s == "CollectText()" {
        return BuiltinCode::CollectText;
    }

    BuiltinCode::Unrecognized(s.to_string())
}

/// 解析 `"a", "b", "c"` 形式的三个字符串字面量参数。
///
/// AHK 字符串用双引号，内部 `\"` 转义，反斜杠本身不转义（Windows 路径）。
fn parse_three_string_args(args: &str) -> Option<(String, String, String)> {
    let mut out = Vec::new();
    let chars: Vec<char> = args.chars().collect();
    let mut i = 0usize;
    while i < chars.len() && out.len() < 3 {
        // 跳过空白与逗号
        while i < chars.len() && (chars[i].is_whitespace() || chars[i] == ',') {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        if chars[i] != '"' {
            return None;
        }
        i += 1;
        let mut buf = String::new();
        while i < chars.len() {
            if chars[i] == '\\' && i + 1 < chars.len() && chars[i + 1] == '"' {
                buf.push('"');
                i += 2;
                continue;
            }
            if chars[i] == '"' {
                i += 1;
                break;
            }
            buf.push(chars[i]);
            i += 1;
        }
        out.push(buf);
    }
    if out.len() == 3 {
        Some((out[0].clone(), out[1].clone(), out[2].clone()))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn center_and_resize_is_recognized() {
        // 实测配置里就这一条
        assert_eq!(
            parse_builtin_code("CenterAndResizeWindow(1740, 1000)"),
            BuiltinCode::CenterAndResize {
                width: 1740,
                height: 1000
            }
        );
    }

    #[test]
    fn center_and_resize_tolerates_spacing() {
        assert_eq!(
            parse_builtin_code("CenterAndResizeWindow( 1200 , 800 )"),
            BuiltinCode::CenterAndResize {
                width: 1200,
                height: 800
            }
        );
    }

    #[test]
    fn process_exist_send_key_or_run_with_ascii_path() {
        let got = parse_builtin_code(
            r#"ProcessExistSendKeyOrRun("TIM.exe", "^!z", "shortcuts\TIM.lnk")"#,
        );
        assert_eq!(
            got,
            BuiltinCode::ProcessExistSendKeyOrRun {
                process: "TIM.exe".into(),
                keys: "^!z".into(),
                target: r"shortcuts\TIM.lnk".into(),
            }
        );
    }

    #[test]
    fn process_exist_send_key_or_run_with_cjk_path() {
        // 实测配置：shortcuts\微信.lnk
        let got = parse_builtin_code(
            r#"ProcessExistSendKeyOrRun("Weixin.exe", "^!w", "shortcuts\微信.lnk")"#,
        );
        assert_eq!(
            got,
            BuiltinCode::ProcessExistSendKeyOrRun {
                process: "Weixin.exe".into(),
                keys: "^!w".into(),
                target: r"shortcuts\微信.lnk".into(),
            }
        );
    }

    #[test]
    fn backslash_is_not_an_escape() {
        // 🔴 Windows 路径里的反斜杠必须原样保留。若把它当转义符，
        //    `shortcuts\TIM.lnk` 会变成 `shortcutsTIM.lnk`，路径直接失效。
        let got =
            parse_builtin_code(r#"ProcessExistSendKeyOrRun("a.exe", "^a", "C:\Users\x\a.lnk")"#);
        match got {
            BuiltinCode::ProcessExistSendKeyOrRun { target, .. } => {
                assert_eq!(target, r"C:\Users\x\a.lnk");
            }
            other => panic!("应识别为 ProcessExistSendKeyOrRun，得到 {other:?}"),
        }
    }

    #[test]
    fn quoted_quote_inside_string_is_unescaped() {
        let got = parse_builtin_code(r#"ProcessExistSendKeyOrRun("a.exe", "^a", "x\"y")"#);
        match got {
            BuiltinCode::ProcessExistSendKeyOrRun { target, .. } => assert_eq!(target, r#"x"y"#),
            other => panic!("得到 {other:?}"),
        }
    }

    #[test]
    fn unknown_code_is_kept_not_dropped() {
        let got = parse_builtin_code("SomeOtherFunc(1)");
        assert_eq!(got, BuiltinCode::Unrecognized("SomeOtherFunc(1)".into()));
    }

    #[test]
    fn malformed_center_is_unrecognized() {
        for bad in [
            "CenterAndResizeWindow()",
            "CenterAndResizeWindow(a, b)",
            "CenterAndResizeWindow(1)",
        ] {
            assert!(
                matches!(parse_builtin_code(bad), BuiltinCode::Unrecognized(_)),
                "{bad} 应无法识别"
            );
        }
    }

    #[test]
    fn wrong_arg_count_is_unrecognized() {
        assert!(matches!(
            parse_builtin_code(r#"ProcessExistSendKeyOrRun("a", "b")"#),
            BuiltinCode::Unrecognized(_)
        ));
    }
}
