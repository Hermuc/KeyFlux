//! 剪贴板历史的数据模型。
//!
//! # 为什么 `seq` 而不是 UUID
//!
//! 条目只需要「稳定且单调」的标识，用来在重启后继续递增、以及同秒内排序。
//! UUID 会引入依赖（KeyFlux 目前没有 uuid crate），而自增序号在单机单进程下
//! 完全够用，且比 128 位随机串省一半 JSON 体积。
//!
//! # 为什么 `created` / `updated` 是 unix 秒而不是毫秒
//!
//! 历史排序的精度需求是秒级（人不会在同一毫秒复制两次）；秒级还能让
//! JSON 更短、更容易人工阅读。需要毫秒时用 `seq` 做同秒内的稳定排序。

use serde::{Deserialize, Serialize};

/// 条目类型。v1 只捕获文本；图片/文件列表预留给后续版本。
///
/// # 🔴 前向兼容：`Unknown` 变体
///
/// 早先的注释说「宁可让旧版本跳过该行」，但实测后果更糟：
/// `store::load` 把解析失败的行当**坏行**计数，坏行够多时会触发
/// **整文件隔离**（`CORRUPT_MIN_BAD` 逻辑）—— 用户升级又回滚后，
/// 整个历史被改名成 `.corrupt-*`，看起来像「数据全丢了」。
///
/// 所以加 `#[serde(other)]`：读到不认识的类型时落到 `Unknown`，
/// 行仍能解析、仍能展示文本，只是类型标签退化成普通文本。
/// 这样「旧版本读新文件」是降级而不是损坏。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ClipKind {
    /// 纯文本。
    #[default]
    Text,
    /// 本版本不认识的类型（来自更新的版本）。读取时保留文本内容。
    #[serde(other)]
    Unknown,
}

/// 文本子类型。仅对 `ClipKind::Text` 有意义。
///
/// 判定顺序见 [`crate::clipboard_history::classify`]：url > email > color > path。
/// # 🔴 前向兼容：`Unknown` 变体
///
/// 与 [`ClipKind`] 同理：`#[serde(default)]` 只处理「字段缺失」，
/// **不处理「字段存在但值不认识」**。实测（2026-12-04）：
///
/// ```text
/// {"seq":4,...,"sub":"qrcode",...}
/// err: unknown variant `qrcode`, expected one of `url`, `email`, ...
/// ```
///
/// 整行解析失败 ⇒ `load` 当坏行跳过 ⇒ 用户的记录消失。
/// 但 `sub` 只是**展示用的图标标签**，丢标签远比丢内容可接受。
/// 加 `#[serde(other)]` 后落到 `Unknown`，行仍能读。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SubKind {
    /// http(s):// 或 www. 开头的单行串。
    Url,
    /// 邮箱地址。
    Email,
    /// CSS 颜色（#RGB / #RRGGBB / rgb() / hsl() 等）。
    Color,
    /// 本机存在的绝对路径。
    Path,
    /// 看起来像代码片段（含换行且缩进明显）。
    Code,
    /// 本版本不认识的子类型（来自更新的版本）。展示时按普通文本处理。
    #[serde(other)]
    Unknown,
}

/// 一条剪贴板历史。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipItem {
    /// 单调递增序号，重启后从文件里最大的 seq + 1 继续。
    pub seq: u64,
    /// 原文。超限条目在入库前就被丢弃（见 `store`），所以这里不会有截断标记。
    pub text: String,
    /// 条目类型。
    ///
    /// 🔴 `Unknown` **不写回文件**。
    ///
    /// 不加 `skip_serializing_if` 的话：旧版本读到 `kind:"image"` → 解析成
    /// `Unknown` → 压缩时写回 `kind:"unknown"` → **新版本再也认不出它是图片**。
    /// 一次「打开旧版本又关掉」就永久丢类型信息。
    ///
    /// 跳过写入后：旧版本压缩时把这个字段省掉，新版本读到缺失字段会
    /// 走 `default`（`Text`）—— 虽然仍是降级，但**文件里不再产生错误的值**，
    /// 且新版本若仍能读到原始行（未被压缩）则类型完好。
    #[serde(default, skip_serializing_if = "kind_is_unknown")]
    pub kind: ClipKind,
    /// 文本子类型；`None` 表示普通文本。
    ///
    /// `Some(Unknown)` 同样不写回（理由见 `kind`）。
    #[serde(default, skip_serializing_if = "sub_is_unknown_or_none")]
    pub sub: Option<SubKind>,
    /// UTF-8 字节数。冗余存一份，列表渲染不必每次重算。
    ///
    /// 🔴 必须有 `#[serde(default)]`：早期版本的历史文件可能没有这个字段，
    /// 缺了它整行解析失败 ⇒ `load` 把它当坏行跳过 ⇒ **用户的旧记录凭空消失**。
    ///
    /// 实测确认（2026-12-04）：`{"seq":2,"text":"x","created":2000}` 缺 bytes 时
    /// 解析返回 Err。虽然当前版本一直写 bytes，但「向后兼容」是 C7 约束，
    /// 而 `created` 是必填、`bytes` 只是派生值，完全可以重算。
    #[serde(default)]
    pub bytes: u32,
    /// 首次入库时间（unix 秒）。
    pub created: i64,
    /// 最近一次被复制/使用的时间（unix 秒）。默认排序按它。
    #[serde(default)]
    pub updated: i64,
    /// 命中次数。同一内容每复制一次 +1，不新增行。
    #[serde(default = "one")]
    pub count: u32,
    /// 置顶。置顶项永不被清理。
    #[serde(default)]
    pub pinned: bool,
    /// 来源应用的可执行文件名（如 `Code.exe`）。
    ///
    /// # 为什么存文件名而不是完整路径
    ///
    /// 1. 路径可能很长且含用户名，写进历史文件是隐私泄漏；
    /// 2. 展示只需要「哪个应用」，图标可以按文件名去系统里查。
    ///
    /// # 为什么是 `Option`
    ///
    /// 旧数据没有这个字段（向后兼容）；取前台窗口失败时也没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

fn one() -> u32 {
    1
}

/// `kind` 是否为未知（用于 `skip_serializing_if`）。
fn kind_is_unknown(k: &ClipKind) -> bool {
    *k == ClipKind::Unknown
}

/// `sub` 是否为 `None` 或未知（用于 `skip_serializing_if`）。
fn sub_is_unknown_or_none(s: &Option<SubKind>) -> bool {
    match s {
        None => true,
        Some(SubKind::Unknown) => true,
        Some(_) => false,
    }
}

impl ClipItem {
    /// 构造一条新条目。`seq` 与时间由调用方给，便于测试注入。
    pub fn new(seq: u64, text: impl Into<String>, created: i64) -> Self {
        let text = text.into();
        let bytes = text.len() as u32;
        Self {
            seq,
            text,
            kind: ClipKind::Text,
            sub: None,
            bytes,
            created,
            updated: created,
            count: 1,
            pinned: false,
            source: None,
        }
    }

    /// 设置来源应用名（链式，便于在构造时用）。
    pub fn with_source(mut self, source: Option<String>) -> Self {
        self.source = source;
        self
    }

    /// 命中去重：累加计数并刷新 `updated`。
    ///
    /// # 为什么不动 `seq`
    ///
    /// `seq` 是「首次入库」的身份，改了会让「同一条内容」变成另一条。
    /// 显示顺序由 `updated` 决定（默认排序），所以命中后它自然会浮到最前。
    pub fn touch(&mut self, now: i64) {
        self.count = self.count.saturating_add(1);
        self.updated = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_fills_byte_len_and_count() {
        let it = ClipItem::new(1, "你好", 100);
        assert_eq!(it.bytes, 6, "UTF-8 字节数，不是字符数");
        assert_eq!(it.count, 1);
        assert_eq!(it.updated, 100);
        assert_eq!(it.kind, ClipKind::Text);
    }

    #[test]
    fn touch_bumps_count_and_updated_only() {
        let mut it = ClipItem::new(7, "x", 100);
        it.touch(200);
        assert_eq!(it.count, 2);
        assert_eq!(it.updated, 200);
        assert_eq!(it.seq, 7, "seq 是身份，不该变");
        assert_eq!(it.created, 100, "created 是首次入库时间，不该变");
    }

    #[test]
    fn json_roundtrip_keeps_all_fields() {
        let mut it = ClipItem::new(3, "a\nb", 42);
        it.sub = Some(SubKind::Code);
        it.pinned = true;
        let s = serde_json::to_string(&it).unwrap();
        let back: ClipItem = serde_json::from_str(&s).unwrap();
        assert_eq!(it, back);
    }

    #[test]
    fn old_json_without_optional_fields_still_parses() {
        // 模拟「旧版本写的行」：没有 kind/sub/updated/count/pinned。
        let s = r#"{"seq":1,"text":"hi","bytes":2,"created":10}"#;
        let it: ClipItem = serde_json::from_str(s).unwrap();
        assert_eq!(it.kind, ClipKind::Text);
        assert_eq!(it.sub, None);
        assert_eq!(it.updated, 0);
        assert_eq!(it.count, 1);
        assert!(!it.pinned);
    }

    #[test]
    fn old_json_without_source_still_parses() {
        // 向后兼容：本字段加入之前写的行没有 "source"。
        let s = r#"{"seq":1,"text":"hi","bytes":2,"created":10}"#;
        let it: ClipItem = serde_json::from_str(s).unwrap();
        assert_eq!(it.source, None);
    }

    #[test]
    fn source_roundtrips_and_is_omitted_when_none() {
        let it = ClipItem::new(1, "x", 10).with_source(Some("Code.exe".to_string()));
        let s = serde_json::to_string(&it).unwrap();
        assert!(s.contains("\"source\":\"Code.exe\""));
        let back: ClipItem = serde_json::from_str(&s).unwrap();
        assert_eq!(back.source.as_deref(), Some("Code.exe"));

        // None 不写进 JSON（省体积）
        let plain = ClipItem::new(2, "y", 10);
        let s2 = serde_json::to_string(&plain).unwrap();
        assert!(!s2.contains("source"), "None 时不应写字段: {s2}");
    }

    #[test]
    fn unknown_fields_are_ignored_for_forward_compat() {
        let s = r#"{"seq":1,"text":"hi","bytes":2,"created":10,"futureField":123}"#;
        assert!(serde_json::from_str::<ClipItem>(s).is_ok());
    }
}

#[cfg(test)]
mod compat_tests {
    use super::*;

    /// 守护（2026-12-04 实测发现）：缺 `bytes` 的旧数据必须能读。
    ///
    /// 症状（修复前）：`bytes` 无 `#[serde(default)]` ⇒ 解析失败
    /// ⇒ `load` 当坏行跳过 ⇒ **用户旧记录凭空消失**。
    #[test]
    fn old_json_without_bytes_parses() {
        let old = r#"{"seq":2,"text":"x","created":2000}"#;
        let it: ClipItem = serde_json::from_str(old).expect("旧格式必须能读");
        assert_eq!(it.seq, 2);
        assert_eq!(it.text, "x");
        assert_eq!(it.bytes, 0, "缺失时默认 0（仅用于展示，可接受）");
        assert_eq!(it.count, 1, "count 默认 1");
    }

    /// 守护：完全没有可选字段的最老格式。
    #[test]
    fn minimal_json_parses() {
        let min = r#"{"seq":1,"text":"hello","bytes":5,"created":1000}"#;
        let it: ClipItem = serde_json::from_str(min).unwrap();
        assert_eq!(it.kind, ClipKind::Text);
        assert_eq!(it.sub, None);
        assert_eq!(it.source, None);
    }

    /// 守护（2026-12-04 实测发现）：未知 `kind` 必须降级而不是整行失败。
    ///
    /// 症状（修复前）：`unknown variant` ⇒ 整行 Err ⇒ 坏行计数上升
    /// ⇒ 够多时触发**整文件隔离**（`.corrupt-*`），用户看起来像「数据全丢」。
    #[test]
    fn unknown_kind_degrades_not_fails() {
        let future = r#"{"seq":3,"text":"img","kind":"image","bytes":10,"created":3000}"#;
        let it: ClipItem = serde_json::from_str(future).expect("未知 kind 不应导致整行失败");
        assert_eq!(it.kind, ClipKind::Unknown);
        assert_eq!(it.text, "img", "文本必须保留");
    }

    /// 守护（2026-12-04 实测发现）：未知 `sub` 同理。
    ///
    /// `#[serde(default)]` 只处理「字段缺失」，**不处理「值不认识」**。
    #[test]
    fn unknown_sub_degrades_not_fails() {
        let future =
            r#"{"seq":4,"text":"x","kind":"text","sub":"qrcode","bytes":1,"created":4000}"#;
        let it: ClipItem = serde_json::from_str(future).expect("未知 sub 不应导致整行失败");
        assert_eq!(it.sub, Some(SubKind::Unknown));
        assert_eq!(it.text, "x");
    }

    /// 守护：未知类型**不写回文件**。
    ///
    /// 否则旧版本读到 `kind:"image"` → 解析成 Unknown → 压缩写回 `"unknown"`
    /// → 新版本再也认不出它是图片。一次「打开旧版本又关掉」就永久丢类型。
    #[test]
    fn unknown_kind_is_not_serialized() {
        let future =
            r#"{"seq":1,"text":"keep","kind":"image","sub":"qrcode","bytes":7,"created":100}"#;
        let it: ClipItem = serde_json::from_str(future).unwrap();
        let back = serde_json::to_string(&it).unwrap();
        assert!(back.contains("keep"), "文本必须保留");
        assert!(!back.contains("unknown"), "Unknown 不应写回文件：{back}");
        assert!(!back.contains("\"kind\""), "未知 kind 字段应被跳过：{back}");
    }

    /// 守护：正常类型的序列化不受影响（往返一致）。
    #[test]
    fn normal_kind_roundtrips() {
        let normal = r#"{"seq":6,"text":"z","kind":"text","sub":"url","bytes":1,"created":6000}"#;
        let it: ClipItem = serde_json::from_str(normal).unwrap();
        let back = serde_json::to_string(&it).unwrap();
        assert!(
            back.contains("\"sub\":\"url\""),
            "正常 sub 必须保留：{back}"
        );
    }
}
