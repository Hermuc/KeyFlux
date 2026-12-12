//! 计算器表达式求值（纯函数，可单测）。
//!
//! 文法与插件旧 Lua 版一致：
//!   expr := term (("+"|"-") term)*
//!   term := unary (("*"|"/"|"%") unary)*
//!   unary := "-" unary | power
//!   power := primary ("^" unary)?   // 右结合
//!   primary := number | "(" expr ")"

#[derive(Debug, Clone, PartialEq)]
pub enum CalcError {
    Empty,
    ExpectedNumber,
    MissingParen,
    DivideByZero,
    ModuloByZero,
    Trailing(String),
    InvalidNumber,
}

impl std::fmt::Display for CalcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => write!(f, "请输入算式"),
            Self::ExpectedNumber => write!(f, "这里应该是一个数字"),
            Self::MissingParen => write!(f, "缺少右括号"),
            Self::DivideByZero => write!(f, "除数为 0"),
            Self::ModuloByZero => write!(f, "取模的除数为 0"),
            Self::Trailing(s) => write!(f, "无法解析：{s}"),
            Self::InvalidNumber => write!(f, "不是一个数字"),
        }
    }
}

struct Parser {
    chars: Vec<char>,
    i: usize,
}

impl Parser {
    fn new(src: &str) -> Self {
        Self {
            chars: src.chars().collect(),
            i: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.i < self.chars.len() && self.chars[self.i].is_whitespace() {
            self.i += 1;
        }
    }

    fn peek(&mut self) -> Option<char> {
        self.skip_ws();
        self.chars.get(self.i).copied()
    }

    fn eat(&mut self, expected: char) -> bool {
        if self.peek() == Some(expected) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn number(&mut self) -> Result<f64, CalcError> {
        self.skip_ws();
        let start = self.i;
        let mut seen_dot = false;
        while self.i < self.chars.len() {
            let c = self.chars[self.i];
            if c.is_ascii_digit() {
                self.i += 1;
            } else if c == '.' && !seen_dot {
                seen_dot = true;
                self.i += 1;
            } else {
                break;
            }
        }
        if self.i == start {
            return Err(CalcError::ExpectedNumber);
        }
        let text: String = self.chars[start..self.i].iter().collect();
        text.parse::<f64>().map_err(|_| CalcError::InvalidNumber)
    }

    fn primary(&mut self) -> Result<f64, CalcError> {
        self.skip_ws();
        if self.eat('(') {
            let value = self.expr()?;
            if !self.eat(')') {
                return Err(CalcError::MissingParen);
            }
            return Ok(value);
        }
        self.number()
    }

    fn power(&mut self) -> Result<f64, CalcError> {
        let base = self.primary()?;
        if self.eat('^') {
            let exp = self.unary()?;
            return Ok(base.powf(exp));
        }
        Ok(base)
    }

    fn unary(&mut self) -> Result<f64, CalcError> {
        if self.eat('-') {
            return Ok(-self.unary()?);
        }
        self.power()
    }

    fn term(&mut self) -> Result<f64, CalcError> {
        let mut value = self.unary()?;
        loop {
            match self.peek() {
                Some('*') => {
                    self.i += 1;
                    value *= self.unary()?;
                }
                Some('/') => {
                    self.i += 1;
                    let rhs = self.unary()?;
                    if rhs == 0.0 {
                        return Err(CalcError::DivideByZero);
                    }
                    value /= rhs;
                }
                Some('%') => {
                    self.i += 1;
                    let rhs = self.unary()?;
                    if rhs == 0.0 {
                        return Err(CalcError::ModuloByZero);
                    }
                    value %= rhs;
                }
                _ => return Ok(value),
            }
        }
    }

    fn expr(&mut self) -> Result<f64, CalcError> {
        let mut value = self.term()?;
        loop {
            match self.peek() {
                Some('+') => {
                    self.i += 1;
                    value += self.term()?;
                }
                Some('-') => {
                    self.i += 1;
                    value -= self.term()?;
                }
                _ => return Ok(value),
            }
        }
    }
}

pub fn evaluate(src: &str) -> Result<f64, CalcError> {
    if src.trim().is_empty() {
        return Err(CalcError::Empty);
    }
    let mut parser = Parser::new(src);
    let value = parser.expr()?;
    parser.skip_ws();
    if parser.i < parser.chars.len() {
        return Err(CalcError::Trailing(
            parser.chars[parser.i..].iter().collect(),
        ));
    }
    Ok(value)
}

/// 输出尽量短：整数不带小数点，其余最多 10 位小数并去尾零。
pub fn fmt_number(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "∞" } else { "-∞" }.to_string();
    }
    if value.fract() == 0.0 && value.abs() < 1e15 {
        return format!("{value:.0}");
    }
    let mut text = format!("{value:.10}");
    while text.contains('.') && text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arithmetic_precedence() {
        assert_eq!(evaluate("1+2*3"), Ok(7.0));
        assert_eq!(evaluate("(1+2)*3"), Ok(9.0));
        assert_eq!(evaluate("2^3^2"), Ok(512.0));
        assert_eq!(evaluate("-2^2"), Ok(-4.0));
        assert_eq!(evaluate("10%3"), Ok(1.0));
    }

    #[test]
    fn rejects_bad_input() {
        assert_eq!(evaluate(""), Err(CalcError::Empty));
        assert_eq!(evaluate("1+"), Err(CalcError::ExpectedNumber));
        assert_eq!(evaluate("(1+2"), Err(CalcError::MissingParen));
        assert_eq!(evaluate("1/0"), Err(CalcError::DivideByZero));
        assert_eq!(evaluate("1 2"), Err(CalcError::Trailing("2".to_string())));
    }

    #[test]
    fn formats_numbers() {
        assert_eq!(fmt_number(7.0), "7");
        assert_eq!(fmt_number(0.30000000000000004), "0.3");
    }
}
