//! 字段迁移：把旧 AHK 语法转成 Rust 结构化类型。
//!
//! 覆盖两类需要转换的字段（实测 39 / 613 = 6.4%）：
//! - **窗口匹配** 33 处：`ahk_exe` / `ahk_class` / 标题 → [`WinMatch`]
//! - **表达式** 6 处：`ahk-expression:` 前缀 / `ahkCode` → 由 [`crate::expr`] 求值

use crate::expr::{eval, lex, parse, Host};

/// 窗口匹配条件。对应 AHK 的 `winTitle` 语法。
///
/// # AHK 语法实测（31 种形态）
///
/// | 形态 | 实例 |
/// |---|---|
/// | 只有 exe | `ahk_exe chrome.exe` |
/// | 只有 class | `ahk_class PotPlayer64` |
/// | 标题 + exe | `外星仔加速器 ahk_exe etalien.exe` |
/// | class + exe | `ahk_class CabinetWClass ahk_exe Explorer.EXE` |
/// | 🔴 只有前缀无值 | `酷安 ahk_exe` |
/// | 🔴 前导空格 | ` ahk_exe steamwebhelper.exe` |
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WinMatch {
    /// 标题子串（`ahk_` 前缀之外的文本）
    pub title: Option<String>,
    /// 进程名
    pub exe: Option<String>,
    /// 窗口类名
    pub class: Option<String>,
}

impl WinMatch {
    /// 解析 AHK `winTitle`。
    ///
    /// **必须容错**：生产配置里存在 `酷安 ahk_exe`（前缀无值）与
    /// ` ahk_exe steamwebhelper.exe`（前导空格）两类脏数据，不能 panic。
    pub fn parse(s: &str) -> Self {
        let mut m = WinMatch::default();
        let mut rest = s.trim();

        while let Some(idx) = rest.find("ahk_") {
            // ahk_ 之前的部分作为标题
            let head = rest[..idx].trim();
            if !head.is_empty() && m.title.is_none() {
                m.title = Some(head.to_string());
            }

            let tail = &rest[idx..];
            // 取出 "ahk_xxx" 这个 key（到下一个空格）
            let (key, after) = match tail.find(' ') {
                Some(sp) => (&tail[..sp], &tail[sp + 1..]),
                None => (tail, ""),
            };
            // 值是「下一个 ahk_ 之前」的全部文本
            let next = after.find("ahk_").unwrap_or(after.len());
            let val = after[..next].trim();

            if !val.is_empty() {
                match key {
                    "ahk_exe" => m.exe = Some(val.to_string()),
                    "ahk_class" => m.class = Some(val.to_string()),
                    _ => {}
                }
            }
            // 即使 val 为空也要前进，否则死循环（`酷安 ahk_exe` 的情形）
            rest = &after[next..];
        }

        let left = rest.trim();
        if !left.is_empty() && m.title.is_none() {
            m.title = Some(left.to_string());
        }
        m
    }

    /// 是否为空匹配（无任何条件 = 匹配所有窗口）。
    pub fn is_empty(&self) -> bool {
        self.title.is_none() && self.exe.is_none() && self.class.is_none()
    }
}

/// `ahk-expression:` 前缀。
pub const EXPR_PREFIX: &str = "ahk-expression:";

/// 解析一个可能含表达式的字段。
///
/// - 以 `ahk-expression:` 开头 → 用表达式引擎求值
/// - 否则原样返回
///
/// 对应实测 6 处：`A_WorkingDir` / `Format(...)` × 2 / `A_Desktop "\\Game"`。
pub fn resolve_field(raw: &str, host: &dyn Host) -> Result<String, String> {
    match raw.strip_prefix(EXPR_PREFIX) {
        Some(expr_src) => {
            let toks = lex(expr_src.trim()).map_err(|e| format!("lex: {}", e.msg))?;
            let ast = parse(&toks).map_err(|e| format!("parse: {}", e.msg))?;
            let v = eval(&ast, host).map_err(|e| format!("{:?}", e))?;
            Ok(match v {
                crate::expr::Value::Str(s) => s,
                crate::expr::Value::Int(n) => n.to_string(),
            })
        }
        None => Ok(raw.to_string()),
    }
}

/// 是否是需要表达式求值的字段（带 `ahk-expression:` 前缀的）。
pub fn needs_eval(raw: &str) -> bool {
    raw.starts_with(EXPR_PREFIX)
}

/// 求值 `ahkCode` 字段。
///
/// 🔴 **与 [`resolve_field`] 的区别**：`ahkCode` 是**裸表达式**（没有 `ahk-expression:`
/// 前缀）。实测 3 处：
/// - `CenterAndResizeWindow(1740, 1000)`
/// - `ProcessExistSendKeyOrRun("TIM.exe", "^!z", "shortcuts\\TIM.lnk")`
/// - `ProcessExistSendKeyOrRun("Weixin.exe", "^!w", "shortcuts\\微信.lnk")`
///
/// 这些是**命令式**调用，返回值无意义（Host 返回空串），副作用才是目的。
/// 若误用 `resolve_field`，会因为没有前缀而**原样返回字符串**——静默不执行。
pub fn resolve_ahk_code(raw: &str, host: &dyn Host) -> Result<String, String> {
    let toks = lex(raw.trim()).map_err(|e| format!("lex: {}", e.msg))?;
    let ast = parse(&toks).map_err(|e| format!("parse: {}", e.msg))?;
    let v = eval(&ast, host).map_err(|e| format!("{:?}", e))?;
    Ok(match v {
        crate::expr::Value::Str(s) => s,
        crate::expr::Value::Int(n) => n.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::expr::Value;
    use std::collections::HashMap;

    struct TestHost(HashMap<&'static str, &'static str>);
    impl TestHost {
        fn new() -> Self {
            let mut m = HashMap::new();
            m.insert("A_WorkingDir", r"D:\PortableApps\KeyFlux");
            m.insert("A_Desktop", r"D:\UserData\Desktop");
            m.insert("A_YYYY", "2026");
            m.insert("A_MM", "11");
            m.insert("A_DD", "28");
            m.insert("A_Hour", "09");
            m.insert("A_Min", "05");
            Self(m)
        }
    }
    impl Host for TestHost {
        fn builtin_var(&self, name: &str) -> Option<String> {
            self.0.get(name).map(|s| s.to_string())
        }
        fn call(&self, _n: &str, _a: &[Value]) -> Result<Value, crate::expr::EvalError> {
            Ok(Value::Str(String::new()))
        }
    }

    // ── 窗口匹配：覆盖全部实测形态 ──

    #[test]
    fn exe_only() {
        let m = WinMatch::parse("ahk_exe chrome.exe");
        assert_eq!(m.exe.as_deref(), Some("chrome.exe"));
        assert!(m.title.is_none() && m.class.is_none());
    }

    #[test]
    fn class_only() {
        let m = WinMatch::parse("ahk_class PotPlayer64");
        assert_eq!(m.class.as_deref(), Some("PotPlayer64"));
    }

    #[test]
    fn title_and_exe_cjk() {
        let m = WinMatch::parse("外星仔加速器 ahk_exe etalien.exe");
        assert_eq!(m.title.as_deref(), Some("外星仔加速器"));
        assert_eq!(m.exe.as_deref(), Some("etalien.exe"));
    }

    #[test]
    fn class_and_exe() {
        let m = WinMatch::parse("ahk_class CabinetWClass ahk_exe Explorer.EXE");
        assert_eq!(m.class.as_deref(), Some("CabinetWClass"));
        assert_eq!(m.exe.as_deref(), Some("Explorer.EXE"));
    }

    #[test]
    fn dirty_missing_value_does_not_hang_or_panic() {
        // 真实脏数据：`酷安 ahk_exe`（前缀无值）
        let m = WinMatch::parse("酷安 ahk_exe");
        assert_eq!(m.title.as_deref(), Some("酷安"));
        assert!(m.exe.is_none());
    }

    #[test]
    fn dirty_leading_space_is_trimmed() {
        // 真实脏数据：` ahk_exe steamwebhelper.exe`
        let m = WinMatch::parse(" ahk_exe steamwebhelper.exe");
        assert_eq!(m.exe.as_deref(), Some("steamwebhelper.exe"));
        assert!(m.title.is_none());
    }

    #[test]
    fn empty_string_matches_everything() {
        assert!(WinMatch::parse("").is_empty());
        assert!(WinMatch::parse("   ").is_empty());
    }

    // ── 表达式字段：覆盖全部实测形态 ──

    #[test]
    fn plain_string_passes_through() {
        let h = TestHost::new();
        assert_eq!(
            resolve_field(r"D:\install\foo.exe", &h).unwrap(),
            r"D:\install\foo.exe"
        );
    }

    #[test]
    fn working_dir_expression() {
        let h = TestHost::new();
        assert_eq!(
            resolve_field("ahk-expression: A_WorkingDir", &h).unwrap(),
            r"D:\PortableApps\KeyFlux"
        );
    }

    #[test]
    fn desktop_concat_expression() {
        let h = TestHost::new();
        assert_eq!(
            resolve_field(r#"ahk-expression: A_Desktop "\Game""#, &h).unwrap(),
            r"D:\UserData\Desktop\Game"
        );
    }

    #[test]
    fn format_date_expression() {
        let h = TestHost::new();
        assert_eq!(
            resolve_field(
                r#"ahk-expression: Format("{}-{}-{}", A_YYYY, A_MM, A_DD)"#,
                &h
            )
            .unwrap(),
            "2026-11-28"
        );
    }

    #[test]
    fn format_datetime_cjk_expression() {
        let h = TestHost::new();
        assert_eq!(
            resolve_field(
                r#"ahk-expression: Format("{}年{}月{}日 {}:{}", A_YYYY, A_MM, A_DD, A_Hour, A_Min)"#,
                &h
            )
            .unwrap(),
            "2026年11月28日 09:05"
        );
    }

    #[test]
    fn bad_expression_returns_err_not_panic() {
        let h = TestHost::new();
        assert!(resolve_field("ahk-expression: UnknownVar", &h).is_err());
        assert!(resolve_field("ahk-expression: (", &h).is_err());
    }

    #[test]
    fn needs_eval_detects_prefix() {
        assert!(needs_eval("ahk-expression: A_WorkingDir"));
        assert!(!needs_eval("D:\\foo"));
    }

    // ── ahkCode：必须真的求值，不能原样返回 ──

    #[test]
    fn ahk_code_is_evaluated_not_passed_through() {
        use std::sync::Mutex;
        struct RecordingHost(Mutex<Vec<(String, Vec<Value>)>>);
        impl Host for RecordingHost {
            fn builtin_var(&self, _n: &str) -> Option<String> {
                None
            }
            fn call(&self, n: &str, a: &[Value]) -> Result<Value, crate::expr::EvalError> {
                self.0.lock().unwrap().push((n.to_string(), a.to_vec()));
                Ok(Value::Str(String::new()))
            }
        }
        let h = RecordingHost(Mutex::new(Vec::new()));

        // 真实配置里的 ahkCode
        let out = resolve_ahk_code("CenterAndResizeWindow(1740, 1000)", &h).unwrap();
        assert_eq!(out, "", "命令式调用应返回空串（副作用才是目的）");

        let calls = h.0.lock().unwrap();
        assert_eq!(calls.len(), 1, "必须真的调用了 Host::call");
        assert_eq!(calls[0].0, "CenterAndResizeWindow");
        assert_eq!(calls[0].1, vec![Value::Int(1740), Value::Int(1000)]);
    }

    #[test]
    fn ahk_code_passthrough_bug_would_be_caught() {
        // 反向对照：若用 resolve_field 处理 ahkCode，会原样返回（静默不执行）
        let h = TestHost::new();
        let wrong = resolve_field("CenterAndResizeWindow(1740, 1000)", &h).unwrap();
        assert_eq!(
            wrong, "CenterAndResizeWindow(1740, 1000)",
            "这正是 bug：resolve_field 对无前缀字符串原样返回"
        );
        // 正确做法：resolve_ahk_code 会求值并返回空串
        let right = resolve_ahk_code("CenterAndResizeWindow(1740, 1000)", &h).unwrap();
        assert_eq!(right, "");
    }
}
