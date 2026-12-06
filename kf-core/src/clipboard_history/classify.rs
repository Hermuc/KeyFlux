//! 文本子类型判定：url / email / color / path / code。
//!
//! # 与 EcoPaste `detect.rs` 的差异（必须知道）
//!
//! EcoPaste 用 Rust `regex`，这里**没有 regex 依赖**，全部改成 `str` 方法。
//! 两处语义差异：
//!
//! 1. **path 不再检查文件是否存在**。EcoPaste 的 `is_existing_absolute_path` 会
//!    碰文件系统；但本模块在 `kf-core`（纯逻辑层，允许单测但不应有副作用），
//!    且快照可能来自已删除的文件。这里只做**形态判断**：`X:\` / `X:/` / `\\server\`。
//! 2. **code 是本方案新增的子类型**，EcoPaste 没有。用于让列表里代码片段有视觉区分。
//!
//! 判定顺序照 `detect.rs:55-75`：url > email > color > path。

use super::model::SubKind;

/// 单行文本的最大长度上限（超过不参与单行类型判定，避免长文本误判）。
const MAX_SINGLE_LINE: usize = 2048;

/// 判定一段文本的子类型。返回 `None` 表示普通文本。
///
/// 只对**单行**文本做 url/email/color/path 判定；多行文本交给 [`looks_like_code`]。
pub fn classify(text: &str) -> Option<SubKind> {
    let v = text.trim();
    if v.is_empty() || v.len() > MAX_SINGLE_LINE {
        return None;
    }
    if v.contains('\n') || v.contains('\r') {
        return None;
    }
    if looks_like_url(v) {
        return Some(SubKind::Url);
    }
    if looks_like_email(v) {
        return Some(SubKind::Email);
    }
    if looks_like_color(v) {
        return Some(SubKind::Color);
    }
    if looks_like_path(v) {
        return Some(SubKind::Path);
    }
    None
}

/// 是否像 URL：带协议头（http/https/ftp/file）或 `www.` 开头，且不含空白。
pub fn looks_like_url(v: &str) -> bool {
    if v.chars().any(|c| c.is_whitespace()) {
        return false;
    }
    let lower = v.to_ascii_lowercase();
    // 🔴 协议后至少要有一个**字符**的内容，不能按字节判断。
    //
    // 实测发现的错误（2026-12-04）：`len() > 8` 对 `https://`(8 字节) 恰好拒绝，
    // 但 `https://a`(9 字节) 也通过了 —— 语义上是「协议 + 1 字符」= 合法，
    // 而 `http://中`(10 字节 / 8 字符) 同样通过，因为中文占 3 字节。
    // 字节判断让「协议后有几个字符」变得不可预测，改成显式比较字符数。
    const SCHEMES: [&str; 4] = ["http://", "https://", "ftp://", "file://"];
    for s in SCHEMES {
        if let Some(rest) = lower.strip_prefix(s) {
            return !rest.is_empty();
        }
    }
    if lower.starts_with("www.") {
        // www.x.y 至少要有两个点
        return lower.matches('.').count() >= 2;
    }
    false
}

/// 是否像邮箱：单个 `@`，两侧非空，域名含点，无空白。
pub fn looks_like_email(v: &str) -> bool {
    if v.chars().any(|c| c.is_whitespace()) {
        return false;
    }
    let Some((local, domain)) = v.split_once('@') else {
        return false;
    };
    if local.is_empty() || domain.is_empty() || domain.contains('@') {
        return false;
    }
    if !domain.contains('.') || domain.starts_with('.') || domain.ends_with('.') {
        return false;
    }
    // 本地部分允许字母数字与常见符号（含中文，照 EcoPaste 的 [\u4e00-\u9fa5]）
    local
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '.' | '+' | '_' | '-' | '%'))
}

/// 是否像 CSS 颜色：`#RGB[A]` / `#RRGGBB[AA]` / `rgb()` / `hsl()` / `oklch()` 等。
pub fn looks_like_color(v: &str) -> bool {
    let lower = v.to_ascii_lowercase();

    // #RGB / #RGBA / #RRGGBB / #RRGGBBAA
    if let Some(hex) = lower.strip_prefix('#') {
        if matches!(hex.len(), 3 | 4 | 6 | 8) && hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return true;
        }
        return false;
    }

    // 函数式：rgb(...) / rgba(...) / hsl(...) / hwb(...) / lab(...) / lch(...) / oklab(...) / oklch(...) / color(...)
    const FNS: [&str; 9] = [
        "rgb(", "rgba(", "hsl(", "hsla(", "hwb(", "lab(", "lch(", "oklab(", "oklch(",
    ];
    if FNS.iter().any(|f| lower.starts_with(f)) && lower.ends_with(')') {
        // 括号必须平衡（防止 "rgb()))" 这类）
        let mut depth = 0i32;
        for c in lower.chars() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth < 0 {
                        return false;
                    }
                }
                _ => {}
            }
        }
        return depth == 0;
    }
    false
}

/// 是否像绝对路径：`X:\` / `X:/` / `\\server\share`。
///
/// **不检查文件是否存在**（见模块文档）。
pub fn looks_like_path(v: &str) -> bool {
    if v.chars().any(|c| c == '\n' || c == '\r' || c == '\0') {
        return false;
    }
    // 🔴 以下必须按**字符**判断，不能按字节（`v.len()` 是字节数）。
    //
    // 实测发现的错误（2026-12-04）：
    //   - `C:\` 只有 3 个字符，用 `len() > 3` 要求 4 字节 ⇒ **盘根识别不了路径**
    //   - `\\srv` 是 5 字节但只有 4 个字符，`len() > 4` 通过 ⇒ 误判为路径
    let chars: Vec<char> = v.chars().collect();
    // UNC: `\\server`（两个反斜杠 + 至少 1 个非反斜杠字符）
    if chars.len() >= 3 && chars[0] == '\\' && chars[1] == '\\' && chars[2] != '\\' {
        return true;
    }
    // 盘符: `X:\` 或 `X:/`（正好 3 个字符也算 —— `C:\` 就是盘根）
    if chars.len() >= 3 {
        let c0 = chars[0];
        if c0.is_ascii_alphabetic() && chars[1] == ':' && (chars[2] == '\\' || chars[2] == '/') {
            return true;
        }
    }
    false
}

/// 是否像代码片段：多行，且存在明显缩进或代码符号。
///
/// 只做启发式判断——误判的代价只是列表里多个图标，不影响功能。
pub fn looks_like_code(text: &str) -> bool {
    let v = text.trim();
    if !v.contains('\n') {
        return false;
    }
    let lines: Vec<&str> = v.lines().collect();
    if lines.len() < 2 {
        return false;
    }
    // 有缩进行，或含常见代码符号密度较高
    let indented = lines
        .iter()
        .skip(1)
        .any(|l| l.starts_with("  ") || l.starts_with('\t'));
    if indented {
        return true;
    }
    const SIGNS: [&str; 12] = [
        "{", "}", ";", "=>", "->", "fn ", "def ", "const ", "let ", "var ", "#include", "<?php",
    ];
    let hits = SIGNS.iter().filter(|s| v.contains(**s)).count();
    hits >= 2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_recognised() {
        assert!(looks_like_url("https://example.com/a?b=1"));
        assert!(looks_like_url("HTTP://EXAMPLE.COM"));
        assert!(looks_like_url("www.example.com"));
        assert!(!looks_like_url("example.com"), "无协议头与 www. 的不算");
        assert!(!looks_like_url("https://a b.com"), "含空格不算");
    }

    #[test]
    fn email_recognised() {
        assert!(looks_like_email("a@b.com"));
        assert!(looks_like_email("first.last+tag@sub.example.co.uk"));
        assert!(looks_like_email("中文@example.com"), "本地部分允许中文");
        assert!(!looks_like_email("a@@b.com"));
        assert!(!looks_like_email("a@b"), "域名无点不算");
    }

    #[test]
    fn color_recognised() {
        for s in [
            "#fff",
            "#ffff",
            "#ffffff",
            "#ffffffff",
            "rgb(1,2,3)",
            "rgba(1,2,3,0.5)",
            "hsl(120,50%,50%)",
            "oklch(0.7 0.1 200)",
        ] {
            assert!(looks_like_color(s), "{s} 应识别为颜色");
        }
        assert!(!looks_like_color("#ff"), "位数不对");
        assert!(!looks_like_color("#gggggg"), "非十六进制");
        assert!(!looks_like_color("rgb(1,2,3"), "括号不平衡");
    }

    #[test]
    fn path_recognised_without_touching_fs() {
        assert!(looks_like_path("C:\\Windows\\notepad.exe"));
        assert!(looks_like_path("D:/PortableApps"));
        assert!(looks_like_path("\\\\server\\share\\x"));
        assert!(!looks_like_path("相对路径\\x"));
        assert!(!looks_like_path("C:"));
    }

    #[test]
    fn classify_priority_url_over_email() {
        // 同时像 url 与 email 时，url 优先（照 detect.rs 的顺序）
        assert_eq!(classify("https://a@b.com"), Some(SubKind::Url));
    }

    #[test]
    fn multiline_is_not_single_line_type() {
        assert_eq!(classify("https://a.com\nhttps://b.com"), None);
    }

    #[test]
    fn code_detected_by_indent() {
        assert!(looks_like_code("fn main() {\n    println!();\n}"));
        assert!(!looks_like_code("普通两行\n没有缩进"));
    }

    /// 守护（2026-12-04 实测发现）：盘根 `C:\` 必须识别为路径。
    ///
    /// 症状（修复前）：`bytes.len() > 3` 要求至少 4 个字符，
    /// 而 `C:\` 只有 3 个 ⇒ **盘根识别不了路径**。
    #[test]
    fn path_recognises_drive_root() {
        assert!(looks_like_path("C:\\"), "盘根 C:\\ 应识别为路径");
        assert!(looks_like_path("C:/"), "盘根 C:/ 应识别为路径");
        assert!(looks_like_path("C:\\Windows"), "普通路径");
        assert!(looks_like_path("z:/data"), "小写盘符 + 正斜杠");
        assert!(!looks_like_path("C:"), "只有盘符不算");
        assert!(!looks_like_path("1:\\"), "盘符必须是字母");
    }

    /// 守护（2026-12-04 实测发现）：UNC 判定按**字符**不按字节。
    ///
    /// 症状（修复前）：`len() > 4` 是字节数，`\\\\srv`（5 字节 / 4 字符）被误判。
    #[test]
    fn path_unc_uses_char_count() {
        assert!(looks_like_path("\\\\srv"), "两反斜杠 + 名字 = UNC");
        assert!(looks_like_path("\\\\srv\\share"), "完整 UNC");
        assert!(!looks_like_path("\\\\"), "只有两个反斜杠不算");
        assert!(!looks_like_path("\\\\\\x"), "三反斜杠不算");
    }

    /// 守护（2026-12-04 实测发现）：URL 协议后按**字符**判断，不按字节。
    ///
    /// 症状（修复前）：`lower.len() > 8` 是字节数，
    /// `http://中`（10 字节 / 8 字符）被当成「足够长」，语义不可预测。
    #[test]
    fn url_scheme_tail_uses_chars() {
        assert!(!looks_like_url("http://"), "协议后为空不算");
        assert!(!looks_like_url("https://"), "协议后为空不算");
        assert!(looks_like_url("http://a"), "协议 + 1 字符算 URL");
        assert!(looks_like_url("http://中"), "协议 + 1 个中文字符也算");
        assert!(looks_like_url("file:///C:/x"), "file 协议");
    }
}
