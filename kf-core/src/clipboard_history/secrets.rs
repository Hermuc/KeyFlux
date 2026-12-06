//! 高置信密钥 / token 检测。
//!
//! # 为什么不用 regex
//!
//! KeyFlux 的依赖里没有 `regex`。为这个功能引入约 1.5MB 的编译产物不划算，
//! 所以照 EcoPaste `secrets.rs` 的 5 类规则改用 `str` 方法重写。
//!
//! # 与 EcoPaste 的差异（诚实标注）
//!
//! EcoPaste 的正则允许词边界 `\b`、内联标志 `(?i)`、可选引号等；
//! 这里用「前缀 + 连续合法字符长度」近似，**边界精度略低**：
//!
//! - 可能把 `xghp_...` 里的 `ghp_...` 误判为 token（前缀前未校验词边界）；
//! - 可能漏掉被标点紧密包裹的 token。
//!
//! 因此本模块的单测直接采用 EcoPaste `secrets.rs` tests 段的正例，
//! 保证「它拒的我们也拒」；误报率靠实际使用观察，出问题再加规则。

/// 判断文本是否包含高置信 secret/token。
///
/// 命中即**整条不入库**（除非用户显式开启「收集敏感内容」）。
pub fn contains_secret(text: &str) -> bool {
    let v = text.trim();
    if v.is_empty() {
        return false;
    }
    has_private_key_block(v)
        || has_prefixed_token(v)
        || has_aws_access_key(v)
        || has_jwt(v)
        || has_labeled_secret(v)
}

/// PEM / OpenSSH 私钥块。
fn has_private_key_block(text: &str) -> bool {
    text.contains("-----BEGIN ") && text.contains("PRIVATE KEY-----")
}

/// 常见服务商自带前缀的 token。
fn has_prefixed_token(text: &str) -> bool {
    // (前缀, 前缀后至少多少个合法字符)
    const RULES: [(&str, usize); 9] = [
        ("ghp_", 36),
        ("gho_", 36),
        ("ghu_", 36),
        ("ghs_", 36),
        ("ghr_", 36),
        ("github_pat_", 40),
        ("sk-proj-", 32),
        ("sk-", 32),
        ("xox", 20),
    ];
    for (prefix, min) in RULES {
        if prefix == "xox" {
            // xoxb-/xoxp-/xoxa-/xoxr-/xoxs-
            for kind in ["xoxb-", "xoxp-", "xoxa-", "xoxr-", "xoxs-"] {
                if has_prefix_with_run(text, kind, min) {
                    return true;
                }
            }
            continue;
        }
        if has_prefix_with_run(text, prefix, min) {
            return true;
        }
    }
    // *_token_<>=24>：api_token_ / access_token_ / refresh_token_ / secret_token_
    for label in [
        "api_token_",
        "access_token_",
        "refresh_token_",
        "secret_token_",
    ] {
        if has_prefix_with_run(text, label, 24) {
            return true;
        }
    }
    false
}

/// 文本中是否出现 `prefix` 且其后紧跟至少 `min` 个 [A-Za-z0-9_-]。
fn has_prefix_with_run(text: &str, prefix: &str, min: usize) -> bool {
    let mut from = 0usize;
    while let Some(rel) = text[from..].find(prefix) {
        let abs = from + rel;
        let after = &text[abs + prefix.len()..];
        let run = after
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .count();
        if run >= min {
            return true;
        }
        from = abs + prefix.len();
    }
    false
}

/// AWS access key id：AKIA / ASIA + 16 位大写字母数字。
fn has_aws_access_key(text: &str) -> bool {
    for prefix in ["AKIA", "ASIA"] {
        let mut from = 0usize;
        while let Some(rel) = text[from..].find(prefix) {
            let abs = from + rel;
            let after = &text[abs + 4..];
            let run: String = after.chars().take(16).collect();
            let ok = run.chars().count() == 16
                && run
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
            if ok {
                // 第 17 位必须是边界（非字母数字），避免命中更长的标识符
                let next = after.chars().nth(16);
                if next.is_none_or(|c| !c.is_ascii_alphanumeric()) {
                    return true;
                }
            }
            from = abs + 4;
        }
    }
    false
}

/// 结构完整的 JWT：`eyJ` 开头的三段 base64url，每段至少 8 位。
fn has_jwt(text: &str) -> bool {
    for (i, _) in text.match_indices("eyJ") {
        let s = &text[i..];
        let end = s.find(|c: char| c.is_whitespace()).unwrap_or(s.len());
        let token = &s[..end];
        let parts: Vec<&str> = token.split('.').collect();
        if parts.len() == 3
            && parts[0].starts_with("eyJ")
            && parts.iter().all(|p| p.len() >= 8)
            && parts.iter().all(|p| {
                p.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            })
        {
            return true;
        }
    }
    false
}

/// 带明确字段名的 secret 赋值，如 `"api_key": "..."` / `secret_key=...`。
fn has_labeled_secret(text: &str) -> bool {
    const LABELS: [&str; 8] = [
        "api_key",
        "api-key",
        "secret_key",
        "secret-key",
        "client_secret",
        "access_token",
        "refresh_token",
        "auth_token",
    ];
    let lower = text.to_ascii_lowercase();
    for label in LABELS {
        let mut from = 0usize;
        while let Some(rel) = lower[from..].find(label) {
            let abs = from + rel;
            if value_after_label(&text[abs + label.len()..]) {
                return true;
            }
            from = abs + label.len();
        }
    }
    false
}

/// 从 label 之后开始找 `:` 或 `=`，再判断其后的值是否够长（≥24）。
fn value_after_label(rest: &str) -> bool {
    // 允许 label 与分隔符之间出现引号/空白（如 "api_key" : "..."）
    let mut chars = rest.char_indices();
    let mut sep_at = None;
    for (idx, c) in chars.by_ref().take(8) {
        if c == ':' || c == '=' {
            sep_at = Some(idx + c.len_utf8());
            break;
        }
        if c.is_whitespace() || c == '"' || c == '\'' {
            continue;
        }
        // 遇到其他字符说明这个 label 是更长单词的一部分，放弃
        return false;
    }
    let Some(after_sep) = sep_at else {
        return false;
    };
    let tail = rest[after_sep..].trim_start();
    let tail = tail.trim_start_matches(['"', '\'']);
    let run = tail
        .chars()
        .take_while(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '~' | '+' | '/' | '=' | '-')
        })
        .count();
    run >= 24
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_key_detected() {
        assert!(contains_secret("-----BEGIN RSA PRIVATE KEY-----\nMIIE..."));
        assert!(contains_secret("-----BEGIN OPENSSH PRIVATE KEY-----"));
        assert!(!contains_secret("-----BEGIN CERTIFICATE-----"));
    }

    #[test]
    fn prefixed_tokens_detected() {
        // 正例取自 EcoPaste secrets.rs 的规则形态
        assert!(contains_secret(&format!("ghp_{}", "a".repeat(36))));
        assert!(contains_secret(&format!("github_pat_{}", "A".repeat(40))));
        assert!(contains_secret(&format!("sk-{}", "b".repeat(32))));
        assert!(contains_secret(&format!("xoxb-{}", "1".repeat(20))));
        assert!(
            !contains_secret(&format!("ghp_{}", "a".repeat(10))),
            "长度不足不报"
        );
    }

    #[test]
    fn aws_key_detected() {
        assert!(contains_secret("AKIAIOSFODNN7EXAMPLE"));
        assert!(contains_secret("ASIA1234567890ABCDEF"));
        assert!(!contains_secret("AKIA123"), "长度不足");
        // 后面还接字母数字 → 是更长标识符，不算
        assert!(!contains_secret("AKIAIOSFODNN7EXAMPLEXYZ"));
    }

    #[test]
    fn jwt_detected() {
        assert!(contains_secret(
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abcdefghijklmnop"
        ));
        assert!(!contains_secret("eyJhbGci.only.two"), "段数不足");
    }

    #[test]
    fn labeled_secret_detected() {
        assert!(contains_secret(
            "{\"api_key\": \"abcdefghijklmnopqrstuvwx\"}"
        ));
        assert!(contains_secret("secret_key=abcdefghijklmnopqrstuvwx"));
        assert!(!contains_secret("api_key: short"));
    }

    #[test]
    fn ordinary_text_not_flagged() {
        assert!(!contains_secret("今天天气不错，复制一段普通文字。"));
        assert!(!contains_secret("https://example.com/path?q=1"));
        assert!(!contains_secret("#ffffff"));
    }
}
