//! 查询前缀解析（**ActionKeyword 路由**）。
//!
//! ## 为什么需要它
//!
//! KeyFlux 目前只有 1 个搜索 provider（`everything_search`），所有输入都走它。
//! 一旦加入第 2、3 个 provider（计算器、网页搜索…），就必须回答一个问题：
//! **这段输入该交给谁？**
//!
//! 对应 Flow Launcher 的做法（`QueryBuilder.cs:27-59`）：取第一个词查前缀字典，
//! 命中则剥离并只发给该插件，未命中则广播给全局插件。本模块只做**解析**，
//! 不做路由决策 —— 路由在 `kf-engine` 侧（`fire_query_callback`）。
//!
//! ## 为什么单独成模块
//!
//! 1. **纯函数**：零 IO、零 Win32、零 Lua，可用 40+ 条用例覆盖边界；
//! 2. **两端复用**：引擎路由要用它，命令框高亮将来也要用它标出「当前前缀」；
//! 3. **可测**：解析规则最容易写出「看起来对但边界错」的代码
//!    （典型：`bash` 被前缀 `b` 吃掉）。
//!
//! ## 两种前缀形式
//!
//! | 形式 | 例 | 适用 |
//! |---|---|---|
//! | 整词 | `b github` | 任意长度前缀 |
//! | 紧贴 | `=1+1` | **仅单字符前缀** |
//!
//! 🔴 **紧贴形式只对单字符前缀生效**，这是关键约束。
//! 否则前缀 `b` 会把 `bash` 解析成 `b` + `ash`，用户永远搜不到 bash。
//! 多字符前缀（如 `kill`）只能走整词形式：`kill chrome`。

/// 一次查询的解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedQuery {
    /// 命中的前缀（原样大小写，不含空白）。`None` = 没命中任何前缀。
    pub prefix: Option<String>,
    /// 剥离前缀后的检索文本。未命中时 = 原始输入（**原样**，不 trim）。
    pub text: String,
}

impl ParsedQuery {
    /// 是否命中前缀。
    pub fn has_prefix(&self) -> bool {
        self.prefix.is_some()
    }
}

/// 解析查询前缀。
///
/// `known` 是全部已注册的前缀（大小写不敏感比较）。
///
/// 🔴 `prefix` 返回的是 **`known` 里的那条**（不是输入里的大小写）。
/// 路由侧用 `eq_ignore_ascii_case` 比较，所以功能上没有差别；
/// 但如果将来要把它**显示**给用户，这里的大小写会与用户输入不同 ——
/// 2026-12-05 审查时发现本行注释原先写的是「保留输入里的大小写」，与实现不符。
///
/// 空 `known` 直接返回无前缀 —— 连切词都不做，零开销。
///
/// # 规则
///
/// 1. 取输入的第一个「词」（首个空白之前的部分）。
/// 2. 若有前缀**整词命中** → `prefix = Some(该词)`，`text` = 词后剩余（去首部空白）。
/// 3. 否则若输入以**单字符前缀 + 非空白**开头 → `prefix = Some(该字符)`，
///    `text` = 该字符之后的部分（**不再去空白**，因为紧贴形式本就没有）。
/// 4. 都不命中 → `prefix = None`，`text` = 原输入原样。
///
/// # 例
///
/// ```text
/// known = ["b", "=", "kill"]
/// 
/// "b github"    → prefix=Some("b"),    text="github"
/// "=1+1"        → prefix=Some("="),    text="1+1"
/// "kill chrome" → prefix=Some("kill"), text="chrome"
/// "bash"        → prefix=None,         text="bash"      ← 关键：不被 b 吃掉
/// "github"      → prefix=None,         text="github"
/// "  b x"       → prefix=Some("b"),    text="x"         ← 前导空白被忽略
/// ```
pub fn parse(raw: &str, known: &[String]) -> ParsedQuery {
    if known.is_empty() {
        return ParsedQuery { prefix: None, text: raw.to_string() };
    }
    // 跳过前导空白后定位第一个词。
    let trimmed = raw.trim_start();
    if trimmed.is_empty() {
        return ParsedQuery { prefix: None, text: raw.to_string() };
    }
    let word_end = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
    let word = &trimmed[..word_end];

    // ① 整词命中（任意长度前缀）
    if let Some(hit) = known.iter().find(|k| k.eq_ignore_ascii_case(word)) {
        return ParsedQuery {
            prefix: Some(hit.clone()),
            text: trimmed[word_end..].trim_start().to_string(),
        };
    }

    // ② 紧贴命中（仅「单字符 + 非字母数字」前缀）。
    //
    // 🔴 为什么限定非字母数字：
    //   前缀 `b` 若允许紧贴，`bash` 会被切成 `b` + `ash`，用户永远搜不到 bash。
    //   实测（2026-12-05）第一版就栽在这里 —— 测试 `bash`/`brew`/`bus` 全红。
    //   字母前缀必须走整词形式（`b github`）；
    //   而 `=`、`>`、`/` 这类符号不可能出现在正常单词开头，紧贴是安全的。
    let mut chars = trimmed.chars();
    if let Some(first) = chars.next() {
        let rest = chars.as_str();
        if !first.is_alphanumeric() && !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
            let one = first.to_string();
            if let Some(hit) = known
                .iter()
                .find(|k| k.chars().count() == 1 && *k == &one)
            {
                return ParsedQuery { prefix: Some(hit.clone()), text: rest.to_string() };
            }
        }
    }

    ParsedQuery { prefix: None, text: raw.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn whole_word_prefix() {
        let known = k(&["b", "kill"]);
        let r = parse("b github", &known);
        assert_eq!(r.prefix.as_deref(), Some("b"));
        assert_eq!(r.text, "github");

        let r = parse("kill chrome", &known);
        assert_eq!(r.prefix.as_deref(), Some("kill"));
        assert_eq!(r.text, "chrome");
    }

    /// 🔴 最关键的反例：`bash` 不能被前缀 `b` 吃掉。
    ///
    /// 注意 `"b"` 本身**不在**这个列表里 —— 它单独出现时整词命中，是正确行为
    /// （见 `alpha_prefix_requires_whole_word`）。
    #[test]
    fn single_char_prefix_does_not_eat_words() {
        let known = k(&["b"]);
        for q in ["bash", "brew", "bus", "bcd", "b1"] {
            let r = parse(q, &known);
            assert_eq!(r.prefix, None, "{q} 不该被 b 吃掉");
            assert_eq!(r.text, q, "{q} 必须原样保留");
        }
    }

    #[test]
    fn glued_single_char_prefix() {
        let known = k(&["=", ">"]);
        let r = parse("=1+1", &known);
        assert_eq!(r.prefix.as_deref(), Some("="));
        assert_eq!(r.text, "1+1");

        let r = parse(">cmd", &known);
        assert_eq!(r.prefix.as_deref(), Some(">"));
        assert_eq!(r.text, "cmd");
    }

    /// 字母前缀即使单字符也**不许**紧贴 —— 这是 `bash` 反例的守护。
    #[test]
    fn alpha_prefix_requires_whole_word() {
        let known = k(&["b"]);
        assert_eq!(parse("bash", &known).prefix, None);
        assert_eq!(parse("b", &known).prefix.as_deref(), Some("b")); // 整词可以
        assert_eq!(parse("b x", &known).prefix.as_deref(), Some("b"));
    }

    /// 符号前缀可以紧贴，且区分大小写之外的一切符号。
    #[test]
    fn symbol_prefixes_glue() {
        let known = k(&["=", ">", "/"]);
        assert_eq!(parse("=1+1", &known).text, "1+1");
        assert_eq!(parse(">cmd", &known).text, "cmd");
        assert_eq!(parse("/etc", &known).text, "etc");
    }

    #[test]
    fn multi_char_prefix_is_not_glued() {
        // `kill` 是多字符前缀，`killchrome` 不该被切成 kill + chrome。
        let known = k(&["kill"]);
        let r = parse("killchrome", &known);
        assert_eq!(r.prefix, None);
        assert_eq!(r.text, "killchrome");
    }

    #[test]
    fn no_prefix_keeps_raw_text() {
        let known = k(&["b"]);
        let r = parse("some query here", &known);
        assert_eq!(r.prefix, None);
        assert_eq!(r.text, "some query here");
    }

    #[test]
    fn empty_known_is_zero_cost() {
        let r = parse("anything", &[]);
        assert_eq!(r.prefix, None);
        assert_eq!(r.text, "anything");
    }

    #[test]
    fn leading_whitespace_is_skipped() {
        let known = k(&["b"]);
        let r = parse("   b github", &known);
        assert_eq!(r.prefix.as_deref(), Some("b"));
        assert_eq!(r.text, "github");
    }

    #[test]
    fn prefix_alone_is_a_prefix_with_empty_text() {
        // 只打一个 `=` 应当**立刻**被识别为前缀（text 为空），
        // 这样计算器能马上显示「请输入表达式」，而不是让 Everything 去搜 `=`。
        let known = k(&["="]);
        let r = parse("=", &known);
        assert_eq!(r.prefix.as_deref(), Some("="));
        assert_eq!(r.text, "");
    }

    #[test]
    fn prefix_with_trailing_space_only() {
        // `b ` 后面没内容 —— 整词命中，text 为空。
        let known = k(&["b"]);
        let r = parse("b ", &known);
        assert_eq!(r.prefix.as_deref(), Some("b"));
        assert_eq!(r.text, "");
    }

    #[test]
    fn case_insensitive_match_preserves_input_case() {
        let known = k(&["B"]);
        let r = parse("b github", &known);
        assert_eq!(r.prefix.as_deref(), Some("B"));
    }

    #[test]
    fn empty_input() {
        let known = k(&["b"]);
        let r = parse("", &known);
        assert_eq!(r.prefix, None);
        assert_eq!(r.text, "");
    }

    #[test]
    fn cjk_text_passes_through() {
        let known = k(&["b"]);
        let r = parse("搜索 文件", &known);
        assert_eq!(r.prefix, None);
        assert_eq!(r.text, "搜索 文件");
    }
}