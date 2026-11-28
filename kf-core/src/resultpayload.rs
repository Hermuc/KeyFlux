//! 结果列表载荷编码（KFR3），对应 `command-input/src/results.rs:258` 的
//! `encode_payload`。
//!
//! # 为什么引擎侧也要实现一份
//!
//! 命令框（`command-input` crate）是**接收方**，它已经有解码器。引擎是
//! **发送方**，需要编码器。两端必须逐字节一致，否则命令框会静默忽略
//! 载荷（`decode_payload` 对任何结构问题返回 `None`）。
//!
//! 这不是「重复实现」，而是协议的两端。真正的风险是**两端对布局的理解
//! 不一致**，所以验证方式是：用本模块编码、用 `command-input` 的解码器
//! 解码，结果必须与原数据完全一致。见 `kf-core/tests/kfr3_cross.rs`。
//!
//! # 布局（全小端，来自 `results.rs:250-257`）
//!
//! ```text
//!   [0..4)   魔数 'KFR3'
//!   [4..8)   selected  i32  (-1 = 无高亮; 0 基)
//!   [8..12)  count     u32
//!   [12..16) style     u32  (0 = 双行+图标 / 1 = 单行+右注)
//!   重复 count 次: [title_len u32][title UTF-8][sub_len u32][sub UTF-8]
//! ```
//!
//! # 版式选择（`AbbrSuggest.ahk:17-19`）
//!
//! 缩写候选用**单行 + 右侧备注**（`style 1`），不用双行：候选词只有 2~3
//! 字符，双行会把行高的一半留给空白；且备注不是路径，交给图标提取只会
//! 白留一块图标位。

/// KFR3 魔数（`results.rs:45`）：`0x3352464B` = 小端下的 `"KFR3"`。
pub const PAYLOAD_MAGIC: u32 = 0x3352_464B;

/// KFR2 魔数（`results.rs:52`）：旧格式，无 style 字段，按双行解释。
/// 本模块只编码 KFR3，保留常量是为了交叉测试能识别它。
pub const PAYLOAD_MAGIC_V2: u32 = 0x3252_464B;

/// KFR3 头部字节数。
pub const HEADER_BYTES: usize = 16;

/// 载荷大小上限。
///
/// 🔴 必须与 `command-input/src/results.rs` 的 `MAX_PAYLOAD_BYTES` **完全一致**：
/// 超限的载荷会被 `decode_payload` 直接返回 `None`，命令框静默忽略。
/// 实测值 4 * 1024 * 1024（不是 1MB —— 我第一版凭印象写了 1MB，是错的）。
pub const MAX_PAYLOAD_BYTES: usize = 4 * 1024 * 1024;

/// 行版式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowStyle {
    /// 0 = 双行（标题 + 副标题/路径）+ 左侧图标。用于文件搜索结果。
    Stacked,
    /// 1 = 单行 + 右侧备注。用于缩写候选。
    Inline,
}

impl RowStyle {
    pub fn as_u32(self) -> u32 {
        match self {
            Self::Stacked => 0,
            Self::Inline => 1,
        }
    }

    pub fn from_u32(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::Stacked),
            1 => Some(Self::Inline),
            _ => None,
        }
    }
}

/// 一行结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// 主文本（文件名 / 缩写命令）
    pub title: String,
    /// 副文本（路径 / 备注）。空串表示无。
    pub subtitle: String,
}

/// 编码 KFR3 载荷。
///
/// `selected` 是 0 基高亮下标，`-1` 表示无高亮。
pub fn encode_payload(items: &[Item], selected: i32, style: RowStyle) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_BYTES + 48 * items.len());
    out.extend_from_slice(&PAYLOAD_MAGIC.to_le_bytes());
    out.extend_from_slice(&selected.to_le_bytes());
    out.extend_from_slice(&(items.len() as u32).to_le_bytes());
    out.extend_from_slice(&style.as_u32().to_le_bytes());
    for it in items {
        let t = it.title.as_bytes();
        let s = it.subtitle.as_bytes();
        out.extend_from_slice(&(t.len() as u32).to_le_bytes());
        out.extend_from_slice(t);
        out.extend_from_slice(&(s.len() as u32).to_le_bytes());
        out.extend_from_slice(s);
    }
    out
}

/// 把缩写候选转成载荷。
///
/// 这是 `abbrchain` 与命令框之间的接缝：候选命令名作 title，备注作 subtitle，
/// 版式固定单行。
pub fn candidates_to_payload(
    candidates: &[crate::abbrsuggest::Candidate],
    selected: i32,
) -> Vec<u8> {
    let items: Vec<Item> = candidates
        .iter()
        .map(|c| Item {
            title: c.command.clone(),
            subtitle: c.note.clone(),
        })
        .collect();
    encode_payload(&items, selected, RowStyle::Inline)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magic_is_kfr3_little_endian() {
        // 0x3352464B 在内存里必须是 b"KFR3"
        assert_eq!(&PAYLOAD_MAGIC.to_le_bytes(), b"KFR3");
        assert_eq!(&PAYLOAD_MAGIC_V2.to_le_bytes(), b"KFR2");
    }

    #[test]
    fn empty_payload_is_exactly_header() {
        let p = encode_payload(&[], -1, RowStyle::Stacked);
        assert_eq!(p.len(), HEADER_BYTES, "空表也必须有完整头");
    }

    #[test]
    fn header_fields_are_little_endian() {
        let p = encode_payload(&[], -1, RowStyle::Inline);
        assert_eq!(&p[0..4], b"KFR3");
        assert_eq!(i32::from_le_bytes(p[4..8].try_into().unwrap()), -1);
        assert_eq!(u32::from_le_bytes(p[8..12].try_into().unwrap()), 0);
        assert_eq!(u32::from_le_bytes(p[12..16].try_into().unwrap()), 1);
    }

    #[test]
    fn item_encoding_matches_layout() {
        let items = vec![Item {
            title: "cw".into(),
            subtitle: "关闭窗口".into(),
        }];
        let p = encode_payload(&items, 0, RowStyle::Inline);
        let mut off = HEADER_BYTES;
        let tlen = u32::from_le_bytes(p[off..off + 4].try_into().unwrap()) as usize;
        off += 4;
        assert_eq!(&p[off..off + tlen], b"cw");
        off += tlen;
        let slen = u32::from_le_bytes(p[off..off + 4].try_into().unwrap()) as usize;
        off += 4;
        assert_eq!(
            std::str::from_utf8(&p[off..off + slen]).unwrap(),
            "关闭窗口"
        );
    }

    #[test]
    fn utf8_multibyte_length_is_byte_count_not_char_count() {
        // "关闭窗口" 是 4 个字符但 12 字节 —— 长度字段必须是字节数
        let items = vec![Item {
            title: "x".into(),
            subtitle: "关闭窗口".into(),
        }];
        let p = encode_payload(&items, -1, RowStyle::Inline);
        let off = HEADER_BYTES + 4 + 1;
        let slen = u32::from_le_bytes(p[off..off + 4].try_into().unwrap());
        assert_eq!(slen, 12, "必须是 UTF-8 字节数，不是字符数");
    }

    #[test]
    fn candidates_map_to_inline_style() {
        let cands = vec![crate::abbrsuggest::Candidate {
            command: "cw".into(),
            note: "关闭".into(),
        }];
        let p = candidates_to_payload(&cands, -1);
        assert_eq!(
            u32::from_le_bytes(p[12..16].try_into().unwrap()),
            1,
            "缩写候选必须是单行版式"
        );
    }

    #[test]
    fn row_style_round_trips() {
        // as_u32 / from_u32 必须互为逆运算 —— 编码器写出的值，
        // 任何按协议解析的一方都要能读回来。
        for st in [RowStyle::Stacked, RowStyle::Inline] {
            assert_eq!(RowStyle::from_u32(st.as_u32()), Some(st));
        }
    }

    #[test]
    fn unknown_row_style_is_rejected() {
        // 协议只定义 0 和 1。其它值是对方版本更新或数据损坏，
        // 返回 None 而不是猜一个默认值。
        assert_eq!(RowStyle::from_u32(2), None);
        assert_eq!(RowStyle::from_u32(u32::MAX), None);
    }
}
