//! 自定义匹配类型（`type:<id>`）的解析与匹配（SA-12）。
//!
//! # 对应 AHK
//!
//! | 环节 | AHK 位置 |
//! |---|---|
//! | 是否为引用 | `Matching.ahk:33-35`（`IsCustomMatchRef`） |
//! | 解析引用 | `Matching.ahk:42-55`（`ResolveMatchValue`） |
//! | ASCII 折叠 | `Matching.ahk:61-72`（`AsciiLower`） |
//! | 四算子匹配 | `Matching.ahk:85-122`（`MatchCustomRules`） |
//! | 分发接入 | `Dispatch.ahk:90-102` |
//!
//! # 🔴 为什么需要它
//!
//! 用户在设置面板建一个「自定义文本类型」（比如「网盘链接」），再把映射条件写成
//! `type:netdisk`。AHK 能匹配；Rust 把 `type:netdisk` 当成未知特征值，
//! `match_text_type` 返回 false ⇒ **该映射永远不命中**。
//!
//! 这是「配了却不生效」—— 用户无从判断是自己写错了还是程序不支持。
//!
//! # 🔴 `AsciiLower` 不能用 `to_lowercase`
//!
//! AHK 与 Go 两端都用「只折 A-Z，其余原样」。`str::to_lowercase` 会做
//! Unicode 大小写映射（例如 `İ` → `i̇`、`Σ` → `σ`/`ς` 依上下文），
//! 这会让同一段文本在两端折出不同结果，匹配结论分歧。
//!
//! 所以这里逐字符只处理 `A..=Z`。

use std::collections::BTreeMap;

/// 自定义匹配类型定义。
///
/// 两种 `kind`：
/// - `text`：用 `rules` 做文本匹配
/// - `file`：用 `exts` 做后缀匹配
///
/// 对应 AHK 表项里的 `kind` / `rules` / `exts` 三个字段。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CustomMatchType {
    /// `"text"` 或 `"file"`。
    pub kind: String,
    /// 文本规则（`kind == "text"` 时使用）。
    pub rules: Vec<CustomRule>,
    /// 后缀列表（`kind == "file"` 时使用），不含前导点。
    pub exts: Vec<String>,
}

/// 一条文本匹配规则。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CustomRule {
    /// 算子：`equals` / `prefix` / `suffix` / `contains`。
    pub op: String,
    /// 比较值。
    pub value: String,
}

/// 自定义类型表：`id` → 定义。
///
/// 用 `BTreeMap` 而不是 `HashMap`：
/// ① 顺序稳定，日志与测试输出可复现；② 表很小（用户手建几个），
/// 有序容器没有性能劣势。
pub type CustomMatchTable = BTreeMap<String, CustomMatchType>;

/// 引用前缀。
///
/// `:` 是 Windows 文件名非法字符，所以这个前缀不可能与任何真实文件后缀
/// 或内置特征值碰撞（AHK `Matching.ahk:31` 的注释）。
pub const REF_PREFIX: &str = "type:";

/// 是否为自定义匹配类型引用。
///
/// 对应 `Matching.ahk:33-35`。
pub fn is_custom_match_ref(match_value: &str) -> bool {
    match_value.starts_with(REF_PREFIX)
}

/// 从配置的 `options.customMatchTypes` 建表。
///
/// # 为什么要转换而不是直接用配置类型
///
/// 配置类型（`legacy::CustomMatchTypeDef`）带着 serde 派生，属于**配置层**；
/// 本模块的类型属于**匹配层**。两层分开的好处是匹配层不依赖 serde，
/// 测试里能直接构造，不需要写 JSON。
///
/// 转换是纯拷贝，没有语义变化。
pub fn table_from_config(
    cfg: &std::collections::BTreeMap<String, crate::config::legacy::CustomMatchTypeDef>,
) -> CustomMatchTable {
    cfg.iter()
        .map(|(id, def)| {
            let rules = def
                .rules
                .iter()
                .map(|r| CustomRule {
                    op: r.op.clone(),
                    value: r.value.clone(),
                })
                .collect();
            (
                id.clone(),
                CustomMatchType {
                    kind: def.kind.clone(),
                    rules,
                    exts: def.exts.clone(),
                },
            )
        })
        .collect()
}

/// 从引用里取出 id（`type:netdisk` → `netdisk`）。
///
/// 非引用返回 `None`。注意 `type:` 后面为空时也返回 `Some("")` ——
/// 由 [`resolve`] 决定「空 id 查不到表项」，与 AHK 的 `SubStr(matchValue, 6)` 一致。
pub fn ref_id(match_value: &str) -> Option<&str> {
    match_value.strip_prefix(REF_PREFIX)
}

/// 解析引用为类型定义。
///
/// 对应 `Matching.ahk:42-55` 的 `ResolveMatchValue`：非引用、无表、未命中
/// 一律返回 `None`。调用方据此区分「内置分支」与「引用不命中」——
/// 后者**一律不匹配**（AHK 注释：与 Go 端 `c==nil / ok=false` 同口径）。
pub fn resolve<'a>(table: &'a CustomMatchTable, match_value: &str) -> Option<&'a CustomMatchType> {
    let id = ref_id(match_value)?;
    table.get(id)
}

/// 只折叠 ASCII 大写字母 A-Z，其余字符原样。
///
/// 对应 `Matching.ahk:61-72`。**刻意不用** `str::to_lowercase`：
/// 见模块文档里的说明。
pub fn ascii_lower(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_uppercase() {
                // `to_ascii_lowercase` 只处理 A-Z，正是需要的语义。
                c.to_ascii_lowercase()
            } else {
                c
            }
        })
        .collect()
}

/// 取出 `content` 去掉首尾空白后的**第一个非空行**。
///
/// 对应 `Matching.ahk:89-97`：
///
/// ```ahk
/// m := Trim(content, " `t`r`n`v`f")
/// first := ""
/// for line in StrSplit(m, "`n") {
///   line := Trim(line, " `t`r`v`f")
///   if (line != "") { first := line; break }
/// }
/// ```
///
/// 没有非空行时返回空串。
fn first_non_empty_line(content: &str) -> &str {
    let m = content.trim_matches(|c: char| c.is_whitespace());
    for line in m.split('\n') {
        // AHK 这里 trim 的集合不含 `\n`（已经 split 掉了），含 `\r` 与垂直制表等。
        let t = line.trim_matches(|c: char| {
            c == ' ' || c == '\t' || c == '\r' || c == '\u{0b}' || c == '\u{0c}'
        });
        if !t.is_empty() {
            return t;
        }
    }
    ""
}

/// 自定义文本类型匹配：`rules` 之间 **OR**，任一命中即命中。
///
/// 对应 `Matching.ahk:85-122` 的 `MatchCustomRules`。
///
/// # 🔴 作用域约定（两端逐字一致，方案 C7 核心风控）
///
/// | 算子 | 作用对象 |
/// |---|---|
/// | `equals` / `prefix` | `Trim(content)` 的**首个非空行** |
/// | `suffix` / `contains` | **整个** `Trim(content)` |
///
/// 为什么不同：`equals`/`prefix` 判断的是「这一行的开头」，多行文本里
/// 取首行才有意义（用户选了一段带标题的文字）；而 `suffix`/`contains`
/// 判断的是「整段里有没有」，只看首行会漏掉后面几行。
///
/// # 空 value 的兜底
///
/// `prefix`/`suffix`/`contains` 的空 value **恒真**（镜像 Go 的
/// `HasPrefix`/`HasSuffix`/`Contains` 对空串返回 true）。这种形态由保存校验拒绝，
/// 这里只是手改配置的一致性兜底 —— 与 AHK 注释一致。
///
/// 注意 `equals` 的空 value **不**恒真：空串只等于空串。
pub fn match_rules(rules: &[CustomRule], content: &str) -> bool {
    let m = content.trim_matches(|c: char| c.is_whitespace());
    let first = ascii_lower(first_non_empty_line(content));
    let whole = ascii_lower(m);

    for r in rules {
        let v = ascii_lower(&r.value);
        // 作用域：equals/prefix 看首行，其余看全文
        let hay = if r.op == "equals" || r.op == "prefix" {
            &first
        } else {
            &whole
        };
        let hit = match r.op.as_str() {
            "equals" => hay == &v,
            "prefix" => hay.starts_with(&v),
            // 空 value 恒真（AHK `:112` 的 `v == ""`）
            "suffix" => v.is_empty() || hay.ends_with(&v),
            "contains" => v.is_empty() || hay.contains(&v),
            // 未知算子不匹配（AHK 的 switch 没有 default，落空即不命中）
            _ => false,
        };
        if hit {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(op: &str, value: &str) -> CustomRule {
        CustomRule {
            op: op.into(),
            value: value.into(),
        }
    }

    fn table() -> CustomMatchTable {
        let mut t = CustomMatchTable::new();
        t.insert(
            "netdisk".into(),
            CustomMatchType {
                kind: "text".into(),
                rules: vec![rule("prefix", "https://pan.")],
                exts: Vec::new(),
            },
        );
        t
    }

    /// `type:` 前缀被识别为引用（AHK `:33-35`）。
    #[test]
    fn type_prefix_is_a_custom_ref() {
        assert!(is_custom_match_ref("type:netdisk"));
        assert!(is_custom_match_ref("type:"), "空 id 也算引用前缀");
        assert!(!is_custom_match_ref("txt"), "内置特征值不是引用");
        assert!(!is_custom_match_ref("Type:netdisk"), "大小写敏感");
        assert!(!is_custom_match_ref(""), "空串不是引用");
        assert!(!is_custom_match_ref("fileExt:txt"), "前缀必须完整");
    }

    /// 从引用里取 id。
    #[test]
    fn ref_id_strips_the_prefix() {
        assert_eq!(ref_id("type:netdisk"), Some("netdisk"));
        assert_eq!(ref_id("type:"), Some(""));
        assert_eq!(ref_id("txt"), None);
    }

    /// 解析命中与未命中（AHK `:42-55`）。
    #[test]
    fn resolve_finds_defined_types_only() {
        let t = table();
        assert!(resolve(&t, "type:netdisk").is_some());
        assert!(resolve(&t, "type:nosuch").is_none(), "未定义 ⇒ None");
        assert!(resolve(&t, "txt").is_none(), "非引用 ⇒ None");
        assert!(
            resolve(&CustomMatchTable::new(), "type:netdisk").is_none(),
            "空表 ⇒ None"
        );
    }

    /// 🔴 `ascii_lower` 只折 A-Z，不动非 ASCII。
    ///
    /// 这是与 Go 端 `asciiFold` 逐字对齐的关键：用 `to_lowercase` 会让
    /// CJK/全角/带音标字符折出不同结果。
    #[test]
    fn ascii_lower_only_folds_a_to_z() {
        assert_eq!(ascii_lower("ABC"), "abc");
        assert_eq!(ascii_lower("abc"), "abc");
        assert_eq!(ascii_lower("ABCxyz123"), "abcxyz123");
        // 非 ASCII 原样
        assert_eq!(ascii_lower("网盘链接"), "网盘链接");
        assert_eq!(ascii_lower("ＡＢＣ"), "ＡＢＣ", "全角大写不折");
        assert_eq!(ascii_lower("ÄÖÜ"), "ÄÖÜ", "带音标大写不折");
        assert_eq!(
            ascii_lower("İ"),
            "İ",
            "土耳其 İ 不折（to_lowercase 会折成 i̇）"
        );
        // 混合
        assert_eq!(ascii_lower("NetDisk网盘"), "netdisk网盘");
    }

    /// `equals` 作用于**首行**，且大小写不敏感。
    #[test]
    fn equals_uses_the_first_non_empty_line() {
        let r = [rule("equals", "hello")];
        assert!(match_rules(&r, "hello"));
        assert!(match_rules(&r, "HELLO"), "大小写不敏感");
        assert!(match_rules(&r, "  hello  "), "首尾空白被 trim");
        assert!(match_rules(&r, "hello\nworld"), "多行时只看首行");
        assert!(!match_rules(&r, "hello world"), "equals 不是 contains");
        assert!(!match_rules(&r, "world\nhello"), "首行是 world，不匹配");
    }

    /// 首行判定要跳过前导空行。
    #[test]
    fn first_line_skips_leading_blank_lines() {
        let r = [rule("equals", "hello")];
        assert!(match_rules(&r, "\n\n  \nhello\nworld"));
    }

    /// `prefix` 作用于**首行**。
    #[test]
    fn prefix_uses_the_first_non_empty_line() {
        let r = [rule("prefix", "https://pan.")];
        assert!(match_rules(&r, "https://pan.baidu.com/x"));
        assert!(match_rules(&r, "https://PAN.baidu.com/x"), "大小写不敏感");
        assert!(
            match_rules(&r, "https://pan.baidu.com/x\nmore"),
            "首行匹配即可"
        );
        assert!(
            !match_rules(&r, "see https://pan.baidu.com/x"),
            "prefix 不是 contains：前面有字就不算"
        );
        assert!(
            !match_rules(&r, "first\nhttps://pan.baidu.com/x"),
            "第二行才匹配 ⇒ 首行不匹配 ⇒ 不命中"
        );
    }

    /// 🔴 `suffix` 作用于**全文**，不是首行。
    ///
    /// 这是与 `equals`/`prefix` 的作用域差异，最容易写错。
    #[test]
    fn suffix_uses_the_whole_text() {
        let r = [rule("suffix", ".pdf")];
        assert!(match_rules(&r, "report.pdf"));
        assert!(
            match_rules(&r, "first line\nreport.pdf"),
            "suffix 看全文末尾，多行也能命中"
        );
        assert!(!match_rules(&r, "report.pdf\ntrailing"), "末尾不是 .pdf");
    }

    /// 🔴 `contains` 作用于**全文**。
    #[test]
    fn contains_uses_the_whole_text() {
        let r = [rule("contains", "netdisk")];
        assert!(match_rules(&r, "a netdisk b"));
        assert!(match_rules(&r, "line1\nnetdisk here\nline3"));
        assert!(!match_rules(&r, "nothing relevant"));
    }

    /// 空 value 的 prefix/suffix/contains 恒真（AHK `:112,116`）。
    #[test]
    fn empty_value_makes_prefix_suffix_contains_true() {
        for op in ["prefix", "suffix", "contains"] {
            assert!(
                match_rules(&[rule(op, "")], "anything"),
                "空 value 的 {op} 应恒真"
            );
        }
    }

    /// 但 `equals` 的空 value **不**恒真 —— 空串只等于空串。
    #[test]
    fn empty_value_does_not_make_equals_true() {
        assert!(!match_rules(&[rule("equals", "")], "anything"));
        assert!(match_rules(&[rule("equals", "")], ""), "空串等于空串");
    }

    /// 多条规则之间是 **OR**：任一命中即命中。
    #[test]
    fn rules_are_ored_together() {
        let r = [rule("prefix", "https://pan."), rule("contains", "netdisk")];
        assert!(match_rules(&r, "https://pan.baidu.com/x"), "第一条命中");
        assert!(match_rules(&r, "see netdisk here"), "第二条命中");
        assert!(!match_rules(&r, "neither"), "都不命中");
    }

    /// 未知算子不匹配（AHK 的 switch 无 default）。
    #[test]
    fn unknown_operator_never_matches() {
        assert!(!match_rules(&[rule("regex", ".*")], "anything"));
        assert!(!match_rules(&[rule("", "x")], "x"));
    }

    /// 空规则表不匹配。
    #[test]
    fn empty_rules_never_match() {
        assert!(!match_rules(&[], "anything"));
    }

    /// 端到端：从引用到匹配。
    #[test]
    fn resolve_then_match_end_to_end() {
        let t = table();
        let ty = resolve(&t, "type:netdisk").unwrap();
        assert!(match_rules(&ty.rules, "https://pan.baidu.com/s/abc"));
        assert!(!match_rules(&ty.rules, "just some text"));
    }

    /// 配置类型 → 匹配类型的转换不丢字段。
    #[test]
    fn table_from_config_preserves_all_fields() {
        use crate::config::legacy::{CustomMatchRuleDef, CustomMatchTypeDef};
        let mut cfg = std::collections::BTreeMap::new();
        cfg.insert(
            "netdisk".to_string(),
            CustomMatchTypeDef {
                kind: "text".into(),
                rules: vec![CustomMatchRuleDef {
                    op: "prefix".into(),
                    value: "https://pan.".into(),
                }],
                exts: vec![],
            },
        );
        cfg.insert(
            "archive".to_string(),
            CustomMatchTypeDef {
                kind: "file".into(),
                rules: vec![],
                exts: vec!["zip".into(), "7z".into()],
            },
        );

        let t = table_from_config(&cfg);
        assert_eq!(t.len(), 2);

        let nd = &t["netdisk"];
        assert_eq!(nd.kind, "text");
        assert_eq!(nd.rules.len(), 1);
        assert_eq!(nd.rules[0].op, "prefix");
        assert_eq!(nd.rules[0].value, "https://pan.");

        let ar = &t["archive"];
        assert_eq!(ar.kind, "file");
        assert_eq!(ar.exts, vec!["zip", "7z"]);
    }

    /// 空配置 → 空表（不是 panic）。
    #[test]
    fn empty_config_gives_empty_table() {
        let cfg = std::collections::BTreeMap::new();
        assert!(table_from_config(&cfg).is_empty());
    }
}
