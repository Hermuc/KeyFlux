//! 选中文本的特征匹配（对应 `bin/lib/rules/SelectedAction/Matching.ahk:200-246`）。
//!
//! # 它解决什么问题
//!
//! 用户选中一段文字，按下热键（生产配置是 `RShift`），KeyFlux 判断这段文字
//! 是什么类型，再决定做什么：
//!
//! | 类型 | 行为 |
//! |---|---|
//! | `url` | 打开浏览器 |
//! | `path` | 打开文件/文件夹 |
//! | `magnet` | 调下载工具 |
//! | `bilibili` | 打开 B 站 |
//! | `plain` | 兜底：其余全部 |
//!
//! # 为什么手写而不是用正则
//!
//! 四个特征的正则都只用到「前缀」和「全串」两种匹配，没有分组回溯。手写：
//!
//! 1. **零依赖** —— `kf-core` 的设计约束是纯逻辑层，不引入 regex 引擎
//! 2. **快** —— 这段可能跑在热路径上（选中文字后立刻判定）
//! 3. **边界明确** —— 每个字符逐字判断，不需要理解正则方言差异
//!
//! 🔴 代价是必须保证与 AHK 的正则**语义等价**。逐条对照见每个函数的注释，
//! 并且每条都有对应测试。
//!
//! # 兜底特征是从具名集派生的，不是硬编码
//!
//! `Matching.ahk:192-193` 记录了一个真实的失败模式：
//!
//! > 映射按数组行序取**首个**命中，而「添加映射」恒追加到末尾
//! > ⇒ 若 `plain` 也命中某具名特征的样例，先建的「纯文本」映射会恒遮蔽后建的
//! > 具名映射（配了却不生效）。
//!
//! 所以 `plain` 的定义是「**其余全部具名特征都不命中**」。2026-09-17 之前这里是
//! 硬编码的 `not (isURL or isPath or isMagnet or isBilibili)`，加第 5 个特征时
//! 靠人肉改 —— 那正是这次重构要消灭的模式。这里同样派生。

/// 一个文本特征的规格。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeatureSpec {
    /// 特征名，写进配置的 `matchValue`
    pub value: &'static str,
    /// 是否具名特征。`false` 表示兜底（由其余具名特征派生）。
    pub named: bool,
}

/// 内置特征表。
///
/// 🔴 顺序 = 界面顺序 = `config-ui-reactor/src/services/selected_action.rs::TEXT_TYPES`
/// 的顺序，由 `devtools texttype-conformance` 对账。**兜底特征恒居末位。**
pub const SPECS: &[FeatureSpec] = &[
    FeatureSpec {
        value: "url",
        named: true,
    },
    FeatureSpec {
        value: "path",
        named: true,
    },
    FeatureSpec {
        value: "magnet",
        named: true,
    },
    FeatureSpec {
        value: "bilibili",
        named: true,
    },
    FeatureSpec {
        value: "plain",
        named: false,
    },
];

/// ASCII 小写化：只折 A-Z，其余原样。
///
/// 🔴 `Matching.ahk:58-72` 明确要求**不能用** `StrLower` / `to_lowercase`：
/// 那会对非 ASCII（CJK、全角）做区域相关变换，造成两端语义分歧。
fn ascii_lower(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_uppercase() {
                c.to_ascii_lowercase()
            } else {
                c
            }
        })
        .collect()
}

/// `url`：正则 `^(https?|ftp)://`，忽略大小写。
///
/// 展开 = 以 `http://` / `https://` / `ftp://` 开头（忽略大小写）。
/// `^` 锚定，所以前面有任何字符都不算。
fn is_url(s: &str) -> bool {
    let l = ascii_lower(s);
    l.starts_with("http://") || l.starts_with("https://") || l.starts_with("ftp://")
}

/// `path`：正则 `^(\\[^\]+\[^\]+|[a-zA-Z]:\\)`，**不**忽略大小写。
///
/// 展开为两个分支：
///   - `\\[^\]+\[^\]+` → UNC 路径 `\\server\share`（两个反斜杠开头，
///     后跟至少一个非反斜杠，再一个反斜杠，再至少一个非反斜杠）
///   - `[a-zA-Z]:\\` → 盘符路径 `C:\`
///
/// 🔴 盘符分支用 `[a-zA-Z]` 显式列出大小写，所以 `ignore_case: false` 也认
///    小写盘符 —— 这里手写时不要误加额外的大小写限制。
fn is_path(s: &str) -> bool {
    let b: Vec<char> = s.chars().collect();

    // 分支 1：UNC `\\server\share`
    if b.len() >= 2 && b[0] == '\\' && b[1] == '\\' {
        let mut i = 2;
        // 至少一个非反斜杠
        let start = i;
        while i < b.len() && b[i] != '\\' {
            i += 1;
        }
        if i == start {
            return false; // 空主机名
        }
        // 一个反斜杠
        if i >= b.len() || b[i] != '\\' {
            return false;
        }
        i += 1;
        // 至少一个非反斜杠
        let start2 = i;
        while i < b.len() && b[i] != '\\' {
            i += 1;
        }
        return i > start2;
    }

    // 分支 2：`C:\`
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == ':' && b[2] == '\\' {
        return true;
    }

    false
}

/// `magnet`：正则 `^magnet:`，忽略大小写。
fn is_magnet(s: &str) -> bool {
    ascii_lower(s).starts_with("magnet:")
}

/// 选中文本是否是 BV 号：`bv` + 恰好 10 位 ASCII 字母数字，忽略大小写，全串匹配。
///
/// 与 [`is_bilibili`] 的 BV 分支同一判据；`selectedaction` 默认用它决定是否优先走
/// 本机 PiliPlus（`appliesTo=all` 时也认 [`is_av_number`]）。
pub fn is_bv_number(s: &str) -> bool {
    let l = ascii_lower(s);
    let b: Vec<char> = l.chars().collect();
    b.len() == 12 && b[0] == 'b' && b[1] == 'v' && b[2..].iter().all(|c| c.is_ascii_alphanumeric())
}

/// 选中文本是否是 AV 号：`av` + 非空且全为 ASCII 数字，忽略大小写，全串匹配。
///
/// 与 [`is_bilibili`] 的 AV 分支同一判据；`selectedaction` 在
/// `appliesTo=all` 时用它与 [`is_bv_number`] 一起决定是否优先走本机 PiliPlus。
pub fn is_av_number(s: &str) -> bool {
    let l = ascii_lower(s);
    let b: Vec<char> = l.chars().collect();
    b.len() >= 3 && b[0] == 'a' && b[1] == 'v' && b[2..].iter().all(|c| c.is_ascii_digit())
}

/// `bilibili`：正则 `^(av[0-9]+|bv[0-9a-z]{10})\z`，忽略大小写。
///
/// 展开 = **整个字符串**是 `av` + 数字，或 `bv` + 恰好 10 位字母数字。
///
/// 🔴 `\z` 是「文本绝对末尾」，不是 `$`。`Matching.ahk:195-196` 说明了原因：
///    PCRE2 的 `$` 会认末尾换行前的位置，Go 的 `$` 只认文本末尾，多行选中时
///    两端分歧。所以这里必须是「全串匹配」，多一个字符都不算。
fn is_bilibili(s: &str) -> bool {
    is_av_number(s) || is_bv_number(s)
}

/// 具名特征的正则判定。
fn named_hit(value: &str, content: &str) -> bool {
    match value {
        "url" => is_url(content),
        "path" => is_path(content),
        "magnet" => is_magnet(content),
        "bilibili" => is_bilibili(content),
        // 新增具名特征时这里必须加分支，否则下面的 plain 派生会漏掉它
        _ => false,
    }
}

/// 单个特征的命中判定（对应 `Matching.ahk:217-227`）。
///
/// 具名特征：各自的正则命中即命中。
/// 兜底特征：**其余全部具名特征都不命中**时命中（派生，非硬编码）。
///
/// 🔴 `content` **不 Trim**：具名特征都是 `^` 锚定，Trim 会改变语义；
/// 而且这个值可能被原样拼进 URL（`Matching.ahk:214` 的注释）。
pub fn hit(spec: &FeatureSpec, content: &str) -> bool {
    if spec.named {
        return named_hit(spec.value, content);
    }

    // 兜底：任一具名特征命中则不命中
    for other in SPECS.iter().filter(|s| s.named) {
        if named_hit(other.value, content) {
            return false;
        }
    }
    true
}

/// 文本特征匹配入口（对应 `Matching.ahk:238-246`）。
///
/// 特征名**去首尾空白后大小写敏感**比较 —— `Matching.ahk:231-232` 记录了这个选择：
/// AHK 的 `=` 对字符串大小写不敏感而 `==` 敏感，这里刻意用 `==` 保持
/// 「配置值必须小写」的既有严格性。
///
/// 未知特征名返回 `false`（与 AHK/Go 同口径），不 panic。
pub fn match_text_type(feature: &str, content: &str) -> bool {
    let want = feature.trim();
    for spec in SPECS {
        if spec.value == want {
            return hit(spec, content);
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_is_detected() {
        assert!(match_text_type("url", "https://example.com"));
        assert!(match_text_type("url", "http://a"));
        assert!(match_text_type("url", "ftp://files"));
    }

    #[test]
    fn url_is_anchored_at_start() {
        assert!(!match_text_type("url", "see https://example.com"));
    }

    #[test]
    fn url_ignores_case() {
        assert!(match_text_type("url", "HTTPS://EXAMPLE.COM"));
        assert!(match_text_type("url", "FTP://X"));
    }

    #[test]
    fn url_rejects_lookalikes() {
        // `httpsx://` 不是 url
        assert!(!match_text_type("url", "httpsx://a"));
        // 协议后必须有 `://`
        assert!(!match_text_type("url", "https:example"));
    }

    #[test]
    fn drive_path_is_detected() {
        assert!(match_text_type("path", r"C:\Users\x"));
        assert!(match_text_type("path", r"D:\a"));
        // 小写盘符也要认（正则里是 [a-zA-Z]）
        assert!(match_text_type("path", r"c:\x"));
    }

    #[test]
    fn unc_path_is_detected() {
        assert!(match_text_type("path", r"\\server\share"));
        assert!(match_text_type("path", r"\\server\share\deep\path"));
    }

    #[test]
    fn malformed_paths_are_rejected() {
        // 单反斜杠不是 UNC
        assert!(!match_text_type("path", r"\server"));
        // UNC 缺 share
        assert!(!match_text_type("path", r"\\server"));
        assert!(!match_text_type("path", r"\\server\"));
        // 盘符后没有反斜杠
        assert!(!match_text_type("path", "C:"));
        assert!(!match_text_type("path", "C:x"));
    }

    #[test]
    fn magnet_is_detected() {
        assert!(match_text_type("magnet", "magnet:?xt=urn:btih:abc"));
        assert!(match_text_type("magnet", "MAGNET:?x"));
        assert!(!match_text_type("magnet", "https://x"));
    }

    #[test]
    fn bilibili_av_is_detected() {
        assert!(match_text_type("bilibili", "av12345"));
        assert!(match_text_type("bilibili", "AV12345"));
        assert!(!match_text_type("bilibili", "av"));
        assert!(!match_text_type("bilibili", "av12x"));
    }

    #[test]
    fn av_number_requires_nonempty_ascii_digits_after_av() {
        assert!(is_av_number("av170001"));
        assert!(is_av_number("AV170001"));
        assert!(is_av_number("Av1"));
        assert!(!is_av_number("av"), "无数字不算");
        assert!(!is_av_number("av12x"), "混入非数字不算");
        assert!(!is_av_number(" av1"), "前导空白不算");
        assert!(!is_av_number("av1 "), "尾随空白不算");
        assert!(!is_av_number("bv170001"), "前缀不对不算");
        assert!(!is_av_number("xav170001"), "带错误前缀不算");
        assert!(!is_av_number("av170001x"), "带后缀不算");
    }

    #[test]
    fn bv_number_is_strictly_ten_ascii_alnum_after_bv() {
        assert!(is_bv_number("BV1xx411c7mD"));
        assert!(is_bv_number("bv1xx411c7mD"));
        assert!(!is_bv_number("BV1xx411c7m"), "9 位不算");
        assert!(!is_bv_number("BV1xx411c7mDD"), "11 位不算");
        assert!(!is_bv_number("av170001"), "av 不是 BV");
        assert!(!is_bv_number(" BV1xx411c7mD"), "前导空白不算");
        assert!(!is_bv_number("BV1xx411c7m_"), "下划线不是字母数字");
    }

    #[test]
    fn bilibili_bv_needs_exactly_ten_chars() {
        assert!(match_text_type("bilibili", "BV1xx411c7mD"), "10 位应命中");
        assert!(!match_text_type("bilibili", "BV1xx411c7m"), "9 位不应命中");
        assert!(
            !match_text_type("bilibili", "BV1xx411c7mDD"),
            "11 位不应命中"
        );
    }

    #[test]
    fn bilibili_is_anchored_at_both_ends() {
        // \z 语义：全串匹配，前后多字符都不算
        assert!(!match_text_type("bilibili", "av123 extra"));
        assert!(!match_text_type("bilibili", "见 av123"));
        assert!(
            !match_text_type("bilibili", "av123\n"),
            "末尾换行也不行（\\z 不是 $）"
        );
    }

    #[test]
    fn plain_matches_when_nothing_named_matches() {
        assert!(match_text_type("plain", "随便一段中文"));
        assert!(match_text_type("plain", ""));
    }

    #[test]
    fn plain_excludes_every_named_feature() {
        // 🔴 派生关系的关键测试：任一具名特征命中，plain 都不命中。
        //    逐个断言而不是反推，加第 5 个特征时此测试会直接失败提醒补样例。
        for spec in SPECS.iter().filter(|s| s.named) {
            let sample = match spec.value {
                "url" => "https://x",
                "path" => r"C:\x",
                "magnet" => "magnet:?x",
                "bilibili" => "av1",
                other => panic!("新增具名特征 {other} 后，请在此加样例并补 named_hit 分支"),
            };
            assert!(
                !match_text_type("plain", sample),
                "plain 不应命中具名特征 {} 的样例",
                spec.value
            );
        }
    }

    #[test]
    fn unknown_feature_returns_false() {
        assert!(!match_text_type("nope", "anything"));
        assert!(!match_text_type("", "anything"));
    }

    #[test]
    fn feature_name_is_trimmed_but_case_sensitive() {
        assert!(match_text_type("  url  ", "https://x"), "应去首尾空白");
        assert!(!match_text_type("URL", "https://x"), "大小写敏感");
    }

    #[test]
    fn content_is_not_trimmed() {
        assert!(!match_text_type("url", " https://x"));
        assert!(!match_text_type("magnet", " magnet:?x"));
    }

    #[test]
    fn fallback_is_last_in_table() {
        let last = SPECS.last().unwrap();
        assert!(!last.named, "兜底特征必须在末位");
    }

    #[test]
    fn ascii_lower_only_folds_ascii() {
        // 非 ASCII 必须原样（不能用 to_lowercase）
        assert_eq!(ascii_lower("ABC"), "abc");
        assert_eq!(ascii_lower("ＡＢＣ"), "ＡＢＣ", "全角不应被折");
        assert_eq!(ascii_lower("中文"), "中文");
    }
}
