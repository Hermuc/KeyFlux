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

/// 按 KFR3 布局计算 `items` 编码后的字节数（**不实际编码**）。
///
/// # 为什么需要它
///
/// `encode_payload` 不做上限检查 —— 它只是拼字节。而命令框侧
/// （`command-input/src/results.rs:278`、`win/wndproc.rs:425`）会**拒绝**
/// 超过 `MAX_PAYLOAD_BYTES` 的载荷并静默忽略。
///
/// 调用方若想「投递前就知道会不会被拒」，就需要一个不产生 4 MiB 临时分配的估算。
///
/// # 历史事故（2026-10-04）
///
/// `everything_search` 曾对英文短词 `ge` 返回 72,870 条，载荷 9-11 MB，
/// 超过 4 MiB ⇒ 命令框静默拒绝 ⇒ **命令框不出列表**，且没有任何报错。
/// 当时的修法是在插件层限到 1000 条，但引擎层始终没有检查 ——
/// 任何插件投递超限载荷仍会静默失败。
pub fn estimate_payload_bytes(items: &[Item]) -> usize {
    HEADER_BYTES
        + items
            .iter()
            .map(|it| 4 + it.title.len() + 4 + it.subtitle.len())
            .sum::<usize>()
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
/// 只对 ASCII 字母转大写，其余字符原样保留。
///
/// # 为什么不用 `str::to_uppercase`
///
/// 它对部分字符会**改变长度**（`ß` → `SS`、`ﬁ` → `FI`）。候选名要用于
/// 显示副本，长度一变就与真实命令对不上（用户看到的和实际执行的不是一个东西）。
///
/// AHK 的 `StrUpper` 对 ASCII 是逐字符映射，不改变长度；这里保持同一语义。
fn uppercase_ascii_only(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii() {
                c.to_ascii_uppercase()
            } else {
                c
            }
        })
        .collect()
}

pub fn candidates_to_payload(
    candidates: &[crate::abbrsuggest::Candidate],
    selected: i32,
) -> Vec<u8> {
    let items: Vec<Item> = candidates
        .iter()
        .map(|c| Item {
            // 🔴 HK-02（2026-11-29 审计，编号重复的第二条）：候选名要**大写显示**。
            //
            // AHK `AbbrSuggest.ahk:150-155` 的 `_ViewOf`：
            // ```ahk
            // view.Push([StrUpper(it[1]), it[2]])   ; 显示副本转大写
            // ```
            // 注释说明了为什么只做副本而不改数据：
            //   「命令框的既有惯例就是大写（查询区那行由 `CharUpperW` 渲染，
            //     见 backend_gdi 的 query 文本绘制），列表跟着它才对得上；
            //     但执行必须拿**原始小写命令**去查 `CommandResolver.Table`（表键是小写）」
            //
            // 所以这里**只转 title**，`c.command` 本身不动 —— 执行路径仍用小写查表。
            //
            // 🔴 只对 ASCII 转大写：`str::to_uppercase` 对 `ß` 会变成 `SS`（长度变化），
            //    将来若允许非 ASCII 缩写，显示副本会与真实命令错位。
            //    这条与审计建议一致，也与 AHK `StrUpper` 对 ASCII 的行为等价。
            title: uppercase_ascii_only(&c.command),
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

    /// 🔴 HK-02（第二条）：候选名以**大写**显示，但原命令保持小写。
    ///
    /// AHK `AbbrSuggest.ahk:150-155` 的 `_ViewOf` 只转显示副本；
    /// `this.Items` 保持原样供执行查表（表键是小写）。
    /// 如果哪天有人「顺手」把 `Candidate.command` 也改成大写，
    /// 执行时查不到表 ⇒ 用户按回车什么都不发生。
    #[test]
    fn candidate_titles_are_uppercased_but_commands_stay_lowercase() {
        let cands = vec![
            crate::abbrsuggest::Candidate {
                command: "cw".into(),
                note: "copy word".into(),
            },
            crate::abbrsuggest::Candidate {
                command: "se".into(),
                note: String::new(),
            },
        ];
        let p = candidates_to_payload(&cands, 0);
        let text = String::from_utf8_lossy(&p);
        assert!(text.contains("CW"), "标题应为大写 CW");
        assert!(text.contains("SE"), "标题应为大写 SE");
        // 原命令未被修改 —— 这是执行路径的前提。
        assert_eq!(cands[0].command, "cw", "Candidate.command 必须保持小写");
    }

    /// `uppercase_ascii_only` 不改变长度（`ß` 不能被扩成 `SS`）。
    ///
    /// 这条守的是审计里点名的风险：非 ASCII 缩写若将来被允许，
    /// 显示副本与真实命令必须仍是「同一个东西的大小写变体」，不能变长。
    #[test]
    fn uppercase_ascii_only_preserves_non_ascii_length() {
        assert_eq!(uppercase_ascii_only("cw"), "CW");
        assert_eq!(uppercase_ascii_only("a1b2"), "A1B2");
        // 非 ASCII 原样保留，长度不变。
        let s = "ß";
        assert_eq!(uppercase_ascii_only(s), "ß", "ß 不能变成 SS");
        assert_eq!(uppercase_ascii_only("ß").chars().count(), 1);
        // 混合：ASCII 转，非 ASCII 留。
        assert_eq!(uppercase_ascii_only("aßb"), "AßB");
    }
    /// `estimate_payload_bytes` 必须与 `encode_payload` 的实际长度**完全一致**。
    ///
    /// 这条是防止两者漂移：估算值用于「投递前判断会不会超限」，
    /// 若它比实际小，就会放行一个注定被命令框拒绝的载荷。
    #[test]
    fn estimate_matches_actual_encoded_length() {
        let cases: Vec<Vec<Item>> = vec![
            vec![],
            vec![Item {
                title: "a".into(),
                subtitle: "".into(),
            }],
            vec![
                Item {
                    title: "短".into(),
                    subtitle: "副标题".into(),
                },
                Item {
                    title: "another".into(),
                    subtitle: "D:\\path\\to\\file.txt".into(),
                },
            ],
            // 多字节：字节数 ≠ 字符数
            vec![Item {
                title: "中文标题🎉".into(),
                subtitle: "路径".into(),
            }],
        ];
        for items in cases {
            let est = estimate_payload_bytes(&items);
            let real = encode_payload(&items, -1, RowStyle::Stacked).len();
            assert_eq!(est, real, "估算与实际编码长度必须一致: {items:?}");
        }
    }

    /// 超限载荷应能被**投递前**判定出来（不必真的分配 4 MiB）。
    ///
    /// 历史事故（2026-10-04）：72,870 条候选 → 载荷 9-11 MB，
    /// 命令框静默拒绝 ⇒ 不出列表且无报错。
    #[test]
    fn oversized_payload_is_detectable_before_encoding() {
        // 每条 60 字节（4+11+4+41），10 万条 ≈ 5.7 MiB，超过 4 MiB 上限。
        //
        // 🔴 第一版写 5 万条，实际只有 2.86 MiB —— 没超限，测试红了。
        //    算清楚再写：4194304 / 60 ≈ 69906 条才越线。
        let items: Vec<Item> = (0..100_000)
            .map(|i| Item {
                title: format!("file-{i:06}"),
                subtitle: "D:\\some\\fairly\\long\\path\\segment\\here.txt".into(),
            })
            .collect();
        let est = estimate_payload_bytes(&items);
        assert!(
            est > MAX_PAYLOAD_BYTES,
            "10 万条候选的估算载荷应超过上限（4 MiB），实际 {est} 字节"
        );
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
