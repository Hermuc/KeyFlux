//! 设置面板「▶ 示例播放」的请求解析与样例构造（SA-08）。
//!
//! # 对应 AHK
//!
//! | 环节 | AHK 位置 |
//! |---|---|
//! | 轮询请求文件 | `Sample.ahk:94-123`（`WatchPlayRequest`） |
//! | 决定样例形态 | `Sample.ahk:17-42`（`PlaySample`） |
//! | 样例文本内容 | `Sample.ahk:48-56`（`_SampleText`） |
//! | 按条件值找组 | `Sample.ahk:64-85`（`_FindGroup`） |
//!
//! # 这个功能是什么
//!
//! 设置面板的每条选中动作旁有个 ▶ 按钮。点了之后后端把 `{typeId, seq}` 写进
//! `%TEMP%\kf_play_request.json`，引擎轮询到就**用该类型的真实配置**跑一遍预设样例。
//! 目的是让用户不必去找一份「合适的选中内容」就能验证自己的配置对不对。
//!
//! # 安全面
//!
//! 请求文件只含 `typeId`（一个条件值字符串）与 `seq`（序号），**不含任何命令或路径**。
//! 引擎据此在**已有配置**里查组，不存在注入面。

/// 一次示例播放请求。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayRequest {
    /// 条件值：内置特征值（`url`/`path`/`magnet`/`bilibili`/`plain`）、
    /// `type:<id>`（自定义类型），或规范化后缀串（如 `jpg,png`）。
    pub type_id: String,
    /// 序号，用于去重。
    ///
    /// 后端每次点击自增。引擎记下上次执行的 seq，重复的跳过 ——
    /// 防御「删除文件与重新读取」之间的竞态。
    pub seq: u64,
}

/// 从请求文件的 JSON 文本解析。
///
/// 对应 `Sample.ahk:107-116`。
///
/// # 为什么手写解析而不引 serde
///
/// AHK 版用正则（引擎没有 JSON 库）。Rust 侧虽有 serde，但这里只有两个字段，
/// 且**格式异常必须返回 `None` 而不是 panic** —— 请求文件是后端写的，
/// 写一半被读到是真实竞态。手写解析能把「字段缺失」与「格式错」都归到 `None`。
///
/// 返回 `None` 表示格式异常，调用方应**删除文件**避免 250ms 一次的 tick 无限重试
/// （AHK `:109` 的注释说明了这一点）。
pub fn parse_request(json: &str) -> Option<PlayRequest> {
    let type_id = extract_string(json, "typeId")?;
    // seq 缺失时按 0 处理（AHK `:113-116` 的 `seq := 0` 默认）
    let seq = extract_number(json, "seq").unwrap_or(0);
    Some(PlayRequest { type_id, seq })
}

/// 从 JSON 文本里取一个字符串字段。
///
/// 只处理 `"key"\s*:\s*"value"` 这种受控格式，与 AHK 的正则同口径：
///
/// ```ahk
/// RegExMatch(content, '"typeId"\s*:\s*"([^"]*)"', &m)
/// ```
///
/// 不处理转义 —— 请求文件里的 `typeId` 是条件值（`url` / `type:netdisk` / `jpg,png`），
/// 不会有引号或反斜杠。真要出现，解析失败并删文件比猜测更安全。
fn extract_string(json: &str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\"");
    let start = json.find(&pat)? + pat.len();
    let rest = json[start..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

/// 从 JSON 文本里取一个非负整数字段。
fn extract_number(json: &str, key: &str) -> Option<u64> {
    let pat = format!("\"{key}\"");
    let start = json.find(&pat)? + pat.len();
    let rest = json[start..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse().ok()
}

/// 内置文本特征值（`Sample.ahk:24`）。
///
/// 这五个是**文本**样例；其余（后缀串、`type:<id>` 且 kind=file）走文件样例。
pub const TEXT_FEATURES: [&str; 5] = ["url", "path", "magnet", "bilibili", "plain"];

/// 样例是文本还是文件。
///
/// 对应 `Sample.ahk:22-30`：
///
/// - 五个内置文本特征 ⇒ 文本
/// - `type:<id>` ⇒ 看自定义类型的 `kind` 是不是 `file`（是则文件，否则文本）
/// - 其余（后缀串）⇒ 文件
///
/// `custom` 是自定义类型表，用来判断 `type:<id>` 的 kind。
pub fn sample_is_text(type_id: &str, custom: &crate::custommatch::CustomMatchTable) -> bool {
    if TEXT_FEATURES.contains(&type_id) {
        return true;
    }
    if let Some(def) = crate::custommatch::resolve(custom, type_id) {
        // AHK `:28`：`isText := !(IsObject(mt) && mt.kind == "fileExt")`
        // 注意 AHK 写的是 `"fileExt"`，而配置里 kind 的值是 `"file"`。
        // 两个字符串都不匹配时 `!(false)` = true ⇒ 文本。
        // 这里照抄：只有明确 `kind == "file"` 才走文件样例。
        return def.kind != "file";
    }
    // 后缀串（如 `jpg,png`）或未定义引用 ⇒ 文件样例
    false
}

/// 文本样例内容（`Sample.ahk:48-56`，硬编码不进配置）。
///
/// `desktop` 参数对应 AHK 的 `A_Desktop` —— `path` 类型要一个**真实存在**的目录，
/// 否则 `open_path` 会失败。
pub fn sample_text(type_id: &str, desktop: &str) -> String {
    match type_id {
        "url" => "https://github.com/Hermuc/KeyFlux".to_string(),
        "path" => desktop.to_string(),
        "magnet" => "magnet:?xt=urn:btih:0000000000000000000000000000000000000000".to_string(),
        "bilibili" => "BV1xx411c7mD".to_string(),
        _ => "示例文本 sample text".to_string(),
    }
}

/// 按条件值精确查找匹配组（`Sample.ahk:64-85`）。
///
/// # 与 [`crate::sadispatch::first_match`] 的区别
///
/// `first_match` 按**选中内容**匹配；这里按**条件值**匹配 ——
/// 找的是「第一个 `matchValue` 等于 `type_id` 的连续同值组」。
///
/// 这样文件后缀组即使拿目录当样例也能稳定定位（不依赖内容判定）。
///
/// 返回组的**下标范围**（含首尾），空组返回 `None`。
pub fn find_group_by_value(
    entries: &[crate::sadispatch::Entry],
    type_id: &str,
) -> Option<(usize, usize)> {
    let n = entries.len();
    let mut i = 0usize;
    while i < n {
        let mt = entries[i].match_type;
        let mv = &entries[i].match_value;
        // 向后扩张：连续同 (matchType, matchValue) 属于同一组
        let mut j = i;
        while j + 1 < n && entries[j + 1].match_type == mt && &entries[j + 1].match_value == mv {
            j += 1;
        }
        if mv == type_id {
            return Some((i, j));
        }
        i = j + 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 解析正常的请求文件（后端写出的格式）。
    #[test]
    fn parses_well_formed_request() {
        let json = r#"{"typeId": "url", "seq": 7}"#;
        let r = parse_request(json).unwrap();
        assert_eq!(r.type_id, "url");
        assert_eq!(r.seq, 7);
    }

    /// `type:<id>` 与后缀串都能解析（它们是合法 typeId）。
    #[test]
    fn parses_custom_ref_and_suffix_list() {
        let a = parse_request(r#"{"typeId":"type:netdisk","seq":1}"#).unwrap();
        assert_eq!(a.type_id, "type:netdisk");

        let b = parse_request(r#"{"typeId":"jpg,png","seq":2}"#).unwrap();
        assert_eq!(b.type_id, "jpg,png");
    }

    /// 🔴 缺 `typeId` ⇒ `None`（调用方据此删文件）。
    #[test]
    fn missing_type_id_is_none() {
        assert_eq!(parse_request(r#"{"seq": 1}"#), None);
        assert_eq!(parse_request(""), None);
        assert_eq!(parse_request("not json at all"), None);
    }

    /// `seq` 缺失时按 0（AHK `:113-116`）。
    #[test]
    fn missing_seq_defaults_to_zero() {
        let r = parse_request(r#"{"typeId": "url"}"#).unwrap();
        assert_eq!(r.seq, 0);
    }

    /// 字段顺序无关（正则与手写解析都不依赖顺序）。
    #[test]
    fn field_order_does_not_matter() {
        let a = parse_request(r#"{"seq": 3, "typeId": "path"}"#).unwrap();
        assert_eq!(a.type_id, "path");
        assert_eq!(a.seq, 3);
    }

    /// 空白容忍（后端可能格式化输出）。
    #[test]
    fn tolerates_whitespace() {
        let r = parse_request("{\n  \"typeId\" : \"magnet\" ,\n  \"seq\" : 42\n}").unwrap();
        assert_eq!(r.type_id, "magnet");
        assert_eq!(r.seq, 42);
    }

    /// 五个内置文本特征都判为文本。
    #[test]
    fn builtin_text_features_are_text() {
        let empty = crate::custommatch::CustomMatchTable::new();
        for f in TEXT_FEATURES {
            assert!(sample_is_text(f, &empty), "{f} 应是文本样例");
        }
    }

    /// 后缀串判为文件。
    #[test]
    fn suffix_list_is_file() {
        let empty = crate::custommatch::CustomMatchTable::new();
        assert!(!sample_is_text("jpg,png", &empty));
        assert!(!sample_is_text("zip", &empty));
    }

    /// 🔴 `type:<id>` 的形态取决于自定义类型的 `kind`。
    #[test]
    fn custom_ref_form_follows_kind() {
        use crate::custommatch::CustomMatchType;
        let mut t = crate::custommatch::CustomMatchTable::new();
        t.insert(
            "netdisk".into(),
            CustomMatchType {
                kind: "text".into(),
                rules: vec![],
                exts: vec![],
            },
        );
        t.insert(
            "archive".into(),
            CustomMatchType {
                kind: "file".into(),
                rules: vec![],
                exts: vec![],
            },
        );
        assert!(sample_is_text("type:netdisk", &t), "kind=text ⇒ 文本样例");
        assert!(!sample_is_text("type:archive", &t), "kind=file ⇒ 文件样例");
    }

    /// 未定义的自定义引用 ⇒ 文件样例（AHK `:28` 的 `!(...)` 语义）。
    #[test]
    fn undefined_custom_ref_falls_back_to_file() {
        let empty = crate::custommatch::CustomMatchTable::new();
        assert!(!sample_is_text("type:nosuch", &empty));
    }

    /// 样例文本逐字对照 AHK `:50-54`。
    #[test]
    fn sample_texts_match_ahk_verbatim() {
        assert_eq!(
            sample_text("url", "C:\\d"),
            "https://github.com/Hermuc/KeyFlux"
        );
        assert_eq!(
            sample_text("path", "C:\\Users\\x\\Desktop"),
            "C:\\Users\\x\\Desktop"
        );
        assert_eq!(
            sample_text("magnet", ""),
            "magnet:?xt=urn:btih:0000000000000000000000000000000000000000"
        );
        assert_eq!(sample_text("bilibili", ""), "BV1xx411c7mD");
        assert_eq!(sample_text("plain", ""), "示例文本 sample text");
    }

    /// 未知 typeId 也回落通用样例文本（`default` 分支）。
    #[test]
    fn unknown_type_gets_generic_sample() {
        assert_eq!(sample_text("whatever", ""), "示例文本 sample text");
    }

    /// 按条件值找组：命中第一个同值组。
    #[test]
    fn finds_group_by_value() {
        use crate::sadispatch::{Entry, MatchType};
        let entries = vec![
            Entry {
                match_type: MatchType::TextType,
                match_value: "url".into(),
                key: 1,
            },
            Entry {
                match_type: MatchType::TextType,
                match_value: "url".into(),
                key: 2,
            },
            Entry {
                match_type: MatchType::FileExt,
                match_value: "jpg".into(),
                key: 1,
            },
        ];
        assert_eq!(
            find_group_by_value(&entries, "url"),
            Some((0, 1)),
            "两条同值"
        );
        assert_eq!(find_group_by_value(&entries, "jpg"), Some((2, 2)), "单条");
        assert_eq!(find_group_by_value(&entries, "nosuch"), None);
    }

    /// 空表返回 `None`，不 panic。
    #[test]
    fn empty_entries_give_none() {
        assert_eq!(find_group_by_value(&[], "url"), None);
    }

    /// 端到端：从 JSON 到样例形态。
    #[test]
    fn end_to_end_from_json_to_sample_form() {
        let empty = crate::custommatch::CustomMatchTable::new();
        let r = parse_request(r#"{"typeId":"url","seq":1}"#).unwrap();
        assert!(sample_is_text(&r.type_id, &empty));
        assert_eq!(
            sample_text(&r.type_id, "D:\\Desktop"),
            "https://github.com/Hermuc/KeyFlux"
        );
    }
}
