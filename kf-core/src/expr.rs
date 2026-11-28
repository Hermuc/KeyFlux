//! 验证骨架 5：Rust 表达式引擎（替代 AHK 的 ahkCode / ahk-expression）。
//!
//! 依据实测：D:\PortableApps\KeyFlux-compiled\data\config.json 中
//!   3 处 ahkCode + 4 处 ahk-expression，全部是「函数调用 + 常量/变量」，
//!   无循环、无条件、无赋值、无自定义函数。
//!
//! 因此引擎只需支持 4 个构造：
//!   1. 字面量（整数 / 字符串）
//!   2. 变量引用（A_WorkingDir / A_Desktop / A_YYYY ...）
//!   3. 函数调用（CenterAndResizeWindow / ProcessExistSendKeyOrRun / Format）
//!   4. 字符串拼接（AHK 用空格，即 A_Desktop "\\Game"）
//!
//! 设计：词法 → 语法 → 求值 三段式，纯逻辑零 Win32，可完整单测。

// ───────────────────────── 词法 ─────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Token {
    Ident(String), // A_WorkingDir / CenterAndResizeWindow
    Str(String),   // "TIM.exe"
    Int(i64),      // 1740
    LParen,
    RParen,
    Comma,
    Eof,
}

#[derive(Debug, PartialEq, Eq)]
pub struct LexError {
    pub pos: usize,
    pub msg: String,
}

pub fn lex(src: &str) -> Result<Vec<Token>, LexError> {
    let b: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i];
        match c {
            ' ' | '\t' | '\r' | '\n' => i += 1,
            '(' => {
                out.push(Token::LParen);
                i += 1;
            }
            ')' => {
                out.push(Token::RParen);
                i += 1;
            }
            ',' => {
                out.push(Token::Comma);
                i += 1;
            }
            '"' => {
                i += 1;
                let mut s = String::new();
                let mut closed = false;
                while i < b.len() {
                    let ch = b[i];
                    if ch == '"' {
                        i += 1;
                        closed = true;
                        break;
                    }
                    // AHK 转义用反引号；但配置里的 \\ 是字面反斜杠（路径）
                    if ch == '`' && i + 1 < b.len() {
                        i += 1;
                        s.push(match b[i] {
                            'n' => '\n',
                            't' => '\t',
                            o => o,
                        });
                        i += 1;
                        continue;
                    }
                    s.push(ch);
                    i += 1;
                }
                if !closed {
                    return Err(LexError {
                        pos: i,
                        msg: "unterminated string".into(),
                    });
                }
                out.push(Token::Str(s));
            }
            c if c.is_ascii_digit() => {
                let st = i;
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
                let s: String = b[st..i].iter().collect();
                out.push(Token::Int(s.parse().map_err(|_| LexError {
                    pos: st,
                    msg: "bad int".into(),
                })?));
            }
            c if c.is_alphabetic() || c == '_' => {
                let st = i;
                while i < b.len() && (b[i].is_alphanumeric() || b[i] == '_') {
                    i += 1;
                }
                out.push(Token::Ident(b[st..i].iter().collect()));
            }
            other => {
                return Err(LexError {
                    pos: i,
                    msg: format!("unexpected char: {other}"),
                })
            }
        }
    }
    out.push(Token::Eof);
    Ok(out)
}

// ───────────────────────── 语法 ─────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expr {
    Int(i64),
    Str(String),
    Var(String),
    Call {
        name: String,
        args: Vec<Expr>,
    },
    /// AHK 的隐式字符串拼接：`A_Desktop "\\Game"`（空格分隔，无运算符）
    Concat(Vec<Expr>),
}

#[derive(Debug, PartialEq, Eq)]
pub struct ParseError {
    pub msg: String,
}

pub fn parse(tokens: &[Token]) -> Result<Expr, ParseError> {
    let mut p = Parser { t: tokens, i: 0 };
    // 顶层允许若干表达式并列 → 拼接
    let mut parts = Vec::new();
    while !matches!(p.peek(), Token::Eof) {
        parts.push(p.primary()?);
    }
    match parts.len() {
        0 => Err(ParseError {
            msg: "empty expression".into(),
        }),
        1 => Ok(parts.pop().unwrap()),
        _ => Ok(Expr::Concat(parts)),
    }
}

struct Parser<'a> {
    t: &'a [Token],
    i: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> &Token {
        self.t.get(self.i).unwrap_or(&Token::Eof)
    }
    fn next(&mut self) -> Token {
        let v = self.peek().clone();
        self.i += 1;
        v
    }

    fn primary(&mut self) -> Result<Expr, ParseError> {
        match self.next() {
            Token::Int(n) => Ok(Expr::Int(n)),
            Token::Str(s) => Ok(Expr::Str(s)),
            Token::Ident(name) => {
                if matches!(self.peek(), Token::LParen) {
                    self.next(); // consume (
                    let mut args = Vec::new();
                    if matches!(self.peek(), Token::RParen) {
                        self.next();
                    } else {
                        loop {
                            args.push(self.primary()?);
                            match self.next() {
                                Token::Comma => continue,
                                Token::RParen => break,
                                other => {
                                    return Err(ParseError {
                                        msg: format!("expected , or ) got {other:?}"),
                                    })
                                }
                            }
                        }
                    }
                    Ok(Expr::Call { name, args })
                } else {
                    Ok(Expr::Var(name))
                }
            }
            other => Err(ParseError {
                msg: format!("unexpected token: {other:?}"),
            }),
        }
    }
}

// ───────────────────────── 求值 ─────────────────────────

/// 求值环境：内置变量 + 宿主函数。
pub trait Host {
    fn builtin_var(&self, name: &str) -> Option<String>;
    /// 执行一个有副作用的宿主函数（如 CenterAndResizeWindow）。返回 Ok 表示已执行。
    fn call(&self, name: &str, args: &[Value]) -> Result<Value, EvalError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Str(String),
    Int(i64),
}

impl Value {
    fn as_str(&self) -> String {
        match self {
            Value::Str(s) => s.clone(),
            Value::Int(n) => n.to_string(),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum EvalError {
    UnknownVar(String),
    UnknownFunc(String),
    BadArg(String),
}

pub fn eval(e: &Expr, host: &dyn Host) -> Result<Value, EvalError> {
    match e {
        Expr::Int(n) => Ok(Value::Int(*n)),
        Expr::Str(s) => Ok(Value::Str(s.clone())),
        Expr::Var(n) => host
            .builtin_var(n)
            .map(Value::Str)
            .ok_or_else(|| EvalError::UnknownVar(n.clone())),
        Expr::Concat(parts) => {
            let mut s = String::new();
            for p in parts {
                s.push_str(&eval(p, host)?.as_str());
            }
            Ok(Value::Str(s))
        }
        Expr::Call { name, args } => {
            // Format 是纯函数，在此内建（对应 AHK 的 Format()）
            if name == "Format" {
                return eval_format(args, host);
            }
            let mut vals = Vec::with_capacity(args.len());
            for a in args {
                vals.push(eval(a, host)?);
            }
            host.call(name, &vals)
        }
    }
}

/// AHK Format("{}-{}", a, b)：{} 顺序替换。
fn eval_format(args: &[Expr], host: &dyn Host) -> Result<Value, EvalError> {
    if args.is_empty() {
        return Err(EvalError::BadArg("Format needs a template".into()));
    }
    let tmpl = eval(&args[0], host)?.as_str();
    let mut vals = Vec::new();
    for a in &args[1..] {
        vals.push(eval(a, host)?.as_str());
    }
    let mut out = String::new();
    let mut vi = 0usize;
    let mut it = tmpl.chars().peekable();
    while let Some(c) = it.next() {
        if c == '{' && it.peek() == Some(&'}') {
            it.next();
            if vi < vals.len() {
                out.push_str(&vals[vi]);
                vi += 1;
            } else {
                return Err(EvalError::BadArg("too few args for Format".into()));
            }
        } else {
            out.push(c);
        }
    }
    Ok(Value::Str(out))
}

// ───────────────────────── 测试 ─────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Mock 宿主：固定内置变量值 + 记录被调用的函数。
    struct MockHost {
        calls: Mutex<Vec<(String, Vec<Value>)>>,
    }

    impl MockHost {
        fn new() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
            }
        }
    }

    impl Host for MockHost {
        fn builtin_var(&self, name: &str) -> Option<String> {
            match name {
                "A_WorkingDir" => Some("D:\\PortableApps\\KeyFlux".into()),
                "A_Desktop" => Some("C:\\Users\\An1\\Desktop".into()),
                "A_YYYY" => Some("2026".into()),
                "A_MM" => Some("11".into()),
                "A_DD" => Some("28".into()),
                "A_Hour" => Some("09".into()),
                "A_Min" => Some("05".into()),
                _ => None,
            }
        }
        fn call(&self, name: &str, args: &[Value]) -> Result<Value, EvalError> {
            self.calls
                .lock()
                .unwrap()
                .push((name.to_string(), args.to_vec()));
            Ok(Value::Str(String::new()))
        }
    }

    fn run(src: &str) -> Result<Value, String> {
        let toks = lex(src).map_err(|e| format!("lex: {}", e.msg))?;
        let ast = parse(&toks).map_err(|e| format!("parse: {}", e.msg))?;
        let host = MockHost::new();
        eval(&ast, &host).map_err(|e| format!("eval: {e:?}"))
    }

    // ── 以下 7 个测试对应 config.json 中的全部真实表达式 ──

    #[test]
    fn expr1_center_and_resize() {
        // ahkCode: CenterAndResizeWindow(1740, 1000)
        let toks = lex("CenterAndResizeWindow(1740, 1000)").unwrap();
        let ast = parse(&toks).unwrap();
        let host = MockHost::new();
        eval(&ast, &host).unwrap();
        let calls = host.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "CenterAndResizeWindow");
        assert_eq!(calls[0].1, vec![Value::Int(1740), Value::Int(1000)]);
    }

    #[test]
    fn expr2_process_exist_send_key_or_run() {
        // ahkCode: ProcessExistSendKeyOrRun("TIM.exe", "^!z", "shortcuts\\TIM.lnk")
        let src = r#"ProcessExistSendKeyOrRun("TIM.exe", "^!z", "shortcuts\TIM.lnk")"#;
        let toks = lex(src).unwrap();
        let ast = parse(&toks).unwrap();
        let host = MockHost::new();
        eval(&ast, &host).unwrap();
        let calls = host.calls.lock().unwrap();
        assert_eq!(calls[0].0, "ProcessExistSendKeyOrRun");
        assert_eq!(calls[0].1.len(), 3);
        assert_eq!(calls[0].1[0], Value::Str("TIM.exe".into()));
        assert_eq!(calls[0].1[1], Value::Str("^!z".into()));
        assert_eq!(calls[0].1[2], Value::Str("shortcuts\\TIM.lnk".into()));
    }

    #[test]
    fn expr3_process_exist_weixin_unicode_path() {
        // ahkCode: ProcessExistSendKeyOrRun("Weixin.exe", "^!w", "shortcuts\\微信.lnk")
        let src = r#"ProcessExistSendKeyOrRun("Weixin.exe", "^!w", "shortcuts\微信.lnk")"#;
        let toks = lex(src).unwrap();
        let ast = parse(&toks).unwrap();
        let host = MockHost::new();
        eval(&ast, &host).unwrap();
        let calls = host.calls.lock().unwrap();
        assert_eq!(
            calls[0].1[2],
            Value::Str("shortcuts\\微信.lnk".into()),
            "中文路径必须原样保留"
        );
    }

    #[test]
    fn expr4_working_dir_variable() {
        // target: ahk-expression: A_WorkingDir
        let v = run("A_WorkingDir").unwrap();
        assert_eq!(v, Value::Str("D:\\PortableApps\\KeyFlux".into()));
    }

    #[test]
    fn expr5_desktop_concat() {
        // target: ahk-expression: A_Desktop "\\Game"  （隐式拼接）
        let v = run(r#"A_Desktop "\Game""#).unwrap();
        assert_eq!(v, Value::Str("C:\\Users\\An1\\Desktop\\Game".into()));
    }

    #[test]
    fn expr6_format_date() {
        // keysToSend: ahk-expression: Format("{}-{}-{}", A_YYYY, A_MM, A_DD)
        let v = run(r#"Format("{}-{}-{}", A_YYYY, A_MM, A_DD)"#).unwrap();
        assert_eq!(v, Value::Str("2026-11-28".into()));
    }

    #[test]
    fn expr7_format_datetime_with_cjk() {
        // keysToSend: ahk-expression: Format("{}年{}月{}日 {}:{}", A_YYYY, A_MM, A_DD, A_Hour, A_Min)
        let v = run(r#"Format("{}年{}月{}日 {}:{}", A_YYYY, A_MM, A_DD, A_Hour, A_Min)"#).unwrap();
        assert_eq!(v, Value::Str("2026年11月28日 09:05".into()));
    }

    // ── 健壮性 ──

    #[test]
    fn unknown_variable_is_error_not_panic() {
        let toks = lex("A_NotExist").unwrap();
        let ast = parse(&toks).unwrap();
        let host = MockHost::new();
        assert_eq!(
            eval(&ast, &host),
            Err(EvalError::UnknownVar("A_NotExist".into()))
        );
    }

    #[test]
    fn unterminated_string_is_error_not_panic() {
        assert!(lex(r#"Format("{}"#).is_err());
    }

    #[test]
    fn format_arg_count_mismatch_is_error() {
        let toks = lex(r#"Format("{}-{}", A_YYYY)"#).unwrap();
        let ast = parse(&toks).unwrap();
        let host = MockHost::new();
        assert!(matches!(eval(&ast, &host), Err(EvalError::BadArg(_))));
    }
}
