//! `{selected}` 的 URL 编码（HK-08）。
//!
//! # 对应 AHK
//!
//! `Functions.ahk:207-229` 的 `ReplaceSelectedText`：
//! ```ahk
//! text := GetSelectedText()
//!
//! ; ① 划词搜索且选中的是 http 链接 ⇒ 直接跳转该链接，**不编码**
//! if InStr(args, "https://") == 1 || InStr(target, "https://") == 1 {
//!   if InStr(text, "https://") || InStr(text, "http://") {
//!     args := InStr(args, "{selected}") ? Trim(text) : args
//!     target := InStr(target, "{selected}") ? Trim(text) : target
//!     return 1
//!   }
//! }
//!
//! ; ② 模板含 `://` ⇒ 对选中内容做 URL 编码
//! if InStr(args, "://") || InStr(target, "://") {
//!   text := URIEncode(text)
//! }
//! ```
//!
//! 两级判断的顺序**不可调换**：`https://` 短路优先于 `://` 编码。
//! 若先编码，选中的链接会变成 `https%3A%2F%2F...`，跳转必然失败。
//!
//! # 🔴 保留集只有 `[0-9A-Za-z]`，不含 `-_.~`
//!
//! RFC 3986 允许 `-_.~` 不编码，但 AHK 的 `URIEncode`（`Functions.ahk:250`）
//! **没有放行**它们。这里跟 AHK 保持一致，理由不是「懒得改」，而是：
//! 同一段选中文本在 AHK 版与 Rust 版必须产生**同一个 URL**，
//! 否则同一个搜索动作在两边得到不同结果，用户会以为「新版搜得不对」。

/// URL 编码用的保留集：只有 ASCII 字母与数字。
///
/// 见模块文档「保留集」一节 —— 刻意**不含** `-_.~`。
fn is_url_safe(b: u8) -> bool {
    b.is_ascii_alphanumeric()
}

/// 把文本编码成 `%XX` 形式的 UTF-8 百分号序列。
///
/// # 必须逐字节
///
/// 中文是 3 个 UTF-8 字节，按**字符**编码会得到 `%4E2D` 这种非法序列
/// （百分号后必须恰好两位十六进制）。所以遍历的是 `as_bytes()` 而非 `chars()`。
///
/// # 例子
///
/// ```text
/// "中文 关键词" → "%E4%B8%AD%E6%96%87%20%E5%85%B3%E9%94%AE%E8%AF%8D"
/// "a-b" → "a%2Db"      ← 注意 `-` 也被编码（与 RFC 3986 不同，见模块文档）
/// ```
pub fn uri_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for &b in s.as_bytes() {
        if is_url_safe(b) {
            out.push(b as char);
        } else {
            // 大写十六进制：AHK 的 `Format("{:02X}", ...)` 也是大写。
            out.push('%');
            out.push(
                char::from_digit((b >> 4) as u32, 16)
                    .unwrap()
                    .to_ascii_uppercase(),
            );
            out.push(
                char::from_digit((b & 0xF) as u32, 16)
                    .unwrap()
                    .to_ascii_uppercase(),
            );
        }
    }
    out
}

/// 模板是否会让选中内容落进 URL（AHK 的 `InStr(..., "://")`）。
///
/// 检查 target 与 args **两者**：AHK 是 `InStr(args, "://") || InStr(target, "://")`。
pub fn template_wants_url_encoding(target: &str, args: &str) -> bool {
    target.contains("://") || args.contains("://")
}

/// 选中的内容本身是不是 http(s) 链接。
///
/// AHK 是 `InStr(text, "https://") || InStr(text, "http://")` ——
/// **子串**匹配，不是前缀。所以「看这个 https://x.com」也算。
///
/// 🔴 照抄子串语义：改成前缀匹配会让「选中的文字里含链接」的常见场景
/// （比如选中一句带链接的话）走不到短路分支。
pub fn looks_like_url(text: &str) -> bool {
    text.contains("https://") || text.contains("http://")
}

/// 模板是否以 `https://` 开头（AHK 的 `InStr(x, "https://") == 1`）。
pub fn starts_with_https(target: &str, args: &str) -> bool {
    target.starts_with("https://") || args.starts_with("https://")
}

/// 是否该走「选中的就是链接 ⇒ 直接跳转」的短路分支。
///
/// 三个条件同时成立（对应 `Functions.ahk:214-215`）：
/// 1. 模板（target 或 args）以 `https://` 开头
/// 2. 选中的内容含 `http://` 或 `https://`
pub fn should_jump_to_selected_url(target: &str, args: &str, selected: &str) -> bool {
    starts_with_https(target, args) && looks_like_url(selected)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 生产配置的实际模板：中文 + 空格必须被编码。
    ///
    /// 🔴 这是 HK-08 的核心：修复前 `execctx` 的测试断言
    /// `https://bing.com/search?q=中文 关键词`（原样不编码），
    /// 空格会截断 URL、`&`/`#` 会破坏查询参数。
    #[test]
    fn encodes_chinese_and_space() {
        assert_eq!(
            uri_encode("中文 关键词"),
            "%E4%B8%AD%E6%96%87%20%E5%85%B3%E9%94%AE%E8%AF%8D"
        );
    }

    /// 字母数字原样保留。
    #[test]
    fn keeps_ascii_alphanumeric() {
        assert_eq!(uri_encode("abcXYZ0189"), "abcXYZ0189");
    }

    /// 🔴 `-_.~` 被编码 —— 与 RFC 3986 不同，但必须跟 AHK 一致。
    ///
    /// 如果这里「修正」成 RFC 合规（不编码这四个），同一个搜索动作
    /// 在 AHK 版与 Rust 版会得到不同 URL，用户会以为新版搜得不对。
    #[test]
    fn encodes_the_rfc3986_unreserved_punctuation() {
        assert_eq!(uri_encode("a-b"), "a%2Db", "`-` 要编码");
        assert_eq!(uri_encode("a_b"), "a%5Fb", "`_` 要编码");
        assert_eq!(uri_encode("a.b"), "a%2Eb", "`.` 要编码");
        assert_eq!(uri_encode("a~b"), "a%7Eb", "`~` 要编码");
    }

    /// 会破坏 URL 的字符必须编码。
    #[test]
    fn encodes_url_breaking_characters() {
        assert_eq!(uri_encode("a&b"), "a%26b", "`&` 会切断查询参数");
        assert_eq!(uri_encode("a#b"), "a%23b", "`#` 会变成锚点");
        assert_eq!(uri_encode("a?b"), "a%3Fb");
        assert_eq!(uri_encode("a%b"), "a%25b", "裸 `%` 会产生非法序列");
        assert_eq!(uri_encode("a b"), "a%20b");
    }

    /// 十六进制必须大写且补零。
    #[test]
    fn hex_is_uppercase_and_zero_padded() {
        // 0x0A = 换行，低位是 A；0x09 = Tab，高位是 0
        assert_eq!(uri_encode("\n"), "%0A");
        assert_eq!(uri_encode("\t"), "%09");
        // 0x01 两个位置都要补零
        assert_eq!(uri_encode("\u{1}"), "%01");
    }

    /// 空串编码后仍是空串。
    #[test]
    fn empty_stays_empty() {
        assert_eq!(uri_encode(""), "");
    }

    /// `://` 检测看 target 与 args **两者**。
    #[test]
    fn template_url_detection_checks_both_fields() {
        assert!(template_wants_url_encoding("https://x.com", ""));
        assert!(template_wants_url_encoding("", "https://x.com"));
        assert!(template_wants_url_encoding("", "--url=ftp://x"));
        assert!(!template_wants_url_encoding("code.exe", "{selected}"));
    }

    /// 「选中内容是链接」用**子串**匹配，不是前缀。
    ///
    /// AHK 是 `InStr(text, "https://")`，所以「看这个 https://x.com」也算。
    /// 改成前缀匹配会让「选中一句带链接的话」走不到短路分支。
    #[test]
    fn looks_like_url_uses_substring_match() {
        assert!(looks_like_url("https://x.com"));
        assert!(looks_like_url("http://x.com"));
        assert!(looks_like_url("看这个 https://x.com"));
        assert!(!looks_like_url("just text"));
        // ftp 不算 —— AHK 只认 http/https
        assert!(!looks_like_url("ftp://x.com"));
    }

    /// 短路分支要求三个条件同时成立。
    #[test]
    fn jump_branch_requires_both_conditions() {
        // 模板以 https:// 开头 + 选中是链接 ⇒ 短路
        assert!(should_jump_to_selected_url(
            "https://x.com",
            "",
            "https://y.com"
        ));
        // 模板不以 https:// 开头 ⇒ 不短路
        assert!(!should_jump_to_selected_url(
            "code.exe",
            "{selected}",
            "https://y.com"
        ));
        // 选中的不是链接 ⇒ 不短路
        assert!(!should_jump_to_selected_url(
            "https://x.com",
            "",
            "普通文字"
        ));
        // 模板是 http:// （不是 https://）开头 ⇒ 不短路（AHK 只认 https://）
        assert!(!should_jump_to_selected_url(
            "http://x.com",
            "",
            "https://y.com"
        ));
    }

    /// 完整链路：普通搜索模板要对选中内容编码。
    #[test]
    fn search_template_end_to_end() {
        let template = "https://bing.com/search?q={selected}";
        let selected = "中文 关键词";
        assert!(template_wants_url_encoding(template, ""));
        let encoded = uri_encode(selected);
        assert_eq!(
            template.replace("{selected}", &encoded),
            "https://bing.com/search?q=%E4%B8%AD%E6%96%87%20%E5%85%B3%E9%94%AE%E8%AF%8D"
        );
    }
}
