//! KFR3 交叉验证：kf-core 编码 → command-input 自己的解码器解析。
//!
//! # 为什么这个测试不可替代
//!
//! `resultpayload.rs` 的单元测试自己编码、自己按布局解析 —— 它验证的是
//! 「我按我以为的布局写对了」，而不是「对面能读懂」。变异测试证实了这一点：
//! 把项数、高亮字段写死，单元测试仍然全绿。
//!
//! 这里用 `cmdinput::results::decode_payload`（命令框实际使用的那份代码）
//! 解析我们生成的字节。任何布局偏差都会让它返回 `None` 或解出错误数据。

use kf_core::resultpayload::{encode_payload, Item, RowStyle};

fn sample() -> Vec<Item> {
    vec![
        Item {
            title: "cw".into(),
            subtitle: "关闭窗口".into(),
        },
        Item {
            title: "kzm".into(),
            subtitle: String::new(),
        },
        Item {
            title: "中文".into(),
            subtitle: "note with spaces".into(),
        },
        Item {
            title: "x".into(),
            subtitle: String::new(),
        },
    ]
}

#[test]
fn command_input_decodes_what_we_encode() {
    let items = sample();
    for sel in [-1i32, 0, 3] {
        for style in [RowStyle::Stacked, RowStyle::Inline] {
            let bytes = encode_payload(&items, sel, style);
            let (got, gsel, gstyle) = cmdinput::results::decode_payload(&bytes)
                .unwrap_or_else(|| panic!("command-input 拒绝了载荷 (sel={sel}, style={style:?})"));

            assert_eq!(got.len(), items.len(), "项数不符");
            for (a, b) in got.iter().zip(items.iter()) {
                assert_eq!(a.title, b.title, "title 不符");
                assert_eq!(a.subtitle, b.subtitle, "subtitle 不符");
            }
            assert_eq!(gsel, sel, "高亮下标不符");
            assert_eq!(gstyle.as_u32(), style.as_u32(), "版式不符");
        }
    }
}

#[test]
fn empty_table_round_trips() {
    let bytes = encode_payload(&[], -1, RowStyle::Stacked);
    let (got, sel, style) = cmdinput::results::decode_payload(&bytes).expect("空表应可解码");
    assert!(got.is_empty());
    assert_eq!(sel, -1);
    assert_eq!(style.as_u32(), 0);
}

#[test]
fn payload_size_matches_byte_length_not_char_count() {
    // 中文备注 12 字节 / 4 字符 —— 若长度字段写成字符数，对面会解析错位
    let items = vec![Item {
        title: "a".into(),
        subtitle: "关闭窗口".into(),
    }];
    let bytes = encode_payload(&items, -1, RowStyle::Inline);
    let (got, _, _) = cmdinput::results::decode_payload(&bytes).expect("必须可解码");
    assert_eq!(got[0].subtitle, "关闭窗口");
}

#[test]
fn candidate_payload_uses_inline_style() {
    use kf_core::abbrsuggest::Candidate;
    let cands = vec![
        Candidate {
            command: "cw".into(),
            note: "关闭窗口".into(),
        },
        Candidate {
            command: "kzm".into(),
            note: String::new(),
        },
    ];
    let bytes = kf_core::resultpayload::candidates_to_payload(&cands, 0);
    let (got, sel, style) = cmdinput::results::decode_payload(&bytes).expect("必须可解码");
    assert_eq!(got.len(), 2);
    // HK-02：候选标题按显示契约转 ASCII 大写（`resultpayload.rs` 的
    // `candidates_to_payload`），原始小写命令留在 Candidate 里供执行查表。
    assert_eq!(got[0].title, "CW");
    assert_eq!(got[0].subtitle, "关闭窗口");
    assert_eq!(got[1].title, "KZM");
    assert_eq!(sel, 0);
    assert_eq!(style.as_u32(), 1, "缩写候选必须是单行版式");
}
