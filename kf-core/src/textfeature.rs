//! TypeID 7「文本编辑特征」的类型化。
//!
//! # 重要纠偏
//!
//! 早期我按名字以为这 85 处都依赖「选中文本」，所以整类都标成未实现。
//! 读 `config-ui-reactor/src/generator/actions.rs:310-382` 才发现：
//!
//! | 类别 | 数量（生产配置） | 真实行为 |
//! |---|---|---|
//! | `remap` | 45 | **按键重映射**（`Send("{blind}{target}")`），与 TypeID 5 相同 |
//! | `send` | 35 | **发送按键序列**，与 TypeID 6 相同 |
//! | `func` | 5 | 其中 4 个是按住修饰键，1 个才需要选中文本 |
//!
//! 也就是说 **84/85 不需要任何选中文本上下文**，可以直接执行。
//! 只有 `valueID` 29（中英文间加空格）才真正需要 `GetSelectedText()`。
//!
//! # 权威映射
//!
//! `actions.rs:341-358`（`remap_value`）与 `actions.rs:361-382`（`send_value`）。
//! 生成器是「改写字段后转交 TypeID 5/6 的渲染函数」，这里照搬同一策略：
//! 解析阶段直接变成对应的计划变体，执行期不再区分来源。

/// `valueID` → remap 目标键（`actions.rs:341-358`）。
pub fn remap_value(value_id: i64) -> Option<&'static str> {
    Some(match value_id {
        1 => "up",
        2 => "down",
        3 => "left",
        4 => "right",
        5 => "home",
        6 => "end",
        17 => "appskey",
        20 => "esc",
        21 => "backspace",
        23 => "delete",
        24 => "insert",
        25 => "tab",
        _ => return None,
    })
}

/// `valueID` → 要发送的按键串（`actions.rs:361-382`）。
pub fn send_value(value_id: i64) -> Option<&'static str> {
    Some(match value_id {
        7 => "{blind}^{left}",
        8 => "{blind}^{right}",
        9 => "{blind}+{up}",
        10 => "{blind}+{down}",
        11 => "{blind}+{left}",
        12 => "{blind}+{right}",
        13 => "{blind}+{home}",
        14 => "{blind}+{end}",
        15 => "^+{left}",
        16 => "^+{right}",
        18 => "^{backspace}",
        33 => "{home}+{end}{backspace}",
        22 => "{blind}{enter}",
        26 => "^{tab}",
        27 => "{blind}+{tab}",
        28 => "^+{tab}",
        _ => return None,
    })
}

/// 真正落到函数的那几个特征。
///
/// 语义见 `bin/lib/actions/builtins/type7_text_features.ahk:6-47` 与
/// `type6_send_keys.ahk:6-11`（`HoldDownModifierKey`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextFeatureFunc {
    /// valueID 19 —— 按住 LShift 直到当前热键释放
    HoldShift,
    /// valueID 29 —— 中英文之间加空格（**唯一需要选中文本的**）
    InsertSpaceZhEn,
    /// valueID 30 —— 按住 LCtrl
    HoldCtrl,
    /// valueID 31 —— 按住 LAlt
    HoldAlt,
    /// valueID 32 —— 按住 LWin
    HoldWin,
}

impl TextFeatureFunc {
    /// `valueID` → 函数。
    pub fn from_value_id(v: i64) -> Option<Self> {
        Some(match v {
            19 => Self::HoldShift,
            29 => Self::InsertSpaceZhEn,
            30 => Self::HoldCtrl,
            31 => Self::HoldAlt,
            32 => Self::HoldWin,
            _ => return None,
        })
    }

    /// 是否需要「选中文本」上下文。
    pub fn needs_selection(&self) -> bool {
        matches!(self, Self::InsertSpaceZhEn)
    }

    /// 需要按住的修饰键（VK）。`None` 表示不是按住类。
    pub fn modifier_vk(&self) -> Option<u16> {
        Some(match self {
            Self::HoldShift => 0xA0,
            Self::HoldCtrl => 0xA2,
            Self::HoldAlt => 0xA4,
            Self::HoldWin => 0x5B,
            Self::InsertSpaceZhEn => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remap_table_matches_generator() {
        let want = [
            (1, "up"),
            (2, "down"),
            (3, "left"),
            (4, "right"),
            (5, "home"),
            (6, "end"),
            (17, "appskey"),
            (20, "esc"),
            (21, "backspace"),
            (23, "delete"),
            (24, "insert"),
            (25, "tab"),
        ];
        for (v, k) in want {
            assert_eq!(remap_value(v), Some(k), "valueID {v}");
        }
        assert_eq!(remap_value(7), None);
        assert_eq!(remap_value(0), None);
    }

    #[test]
    fn send_table_matches_generator() {
        let want = [
            (7, "{blind}^{left}"),
            (8, "{blind}^{right}"),
            (9, "{blind}+{up}"),
            (10, "{blind}+{down}"),
            (11, "{blind}+{left}"),
            (12, "{blind}+{right}"),
            (13, "{blind}+{home}"),
            (14, "{blind}+{end}"),
            (15, "^+{left}"),
            (16, "^+{right}"),
            (18, "^{backspace}"),
            (33, "{home}+{end}{backspace}"),
            (22, "{blind}{enter}"),
            (26, "^{tab}"),
            (27, "{blind}+{tab}"),
            (28, "^+{tab}"),
        ];
        for (v, k) in want {
            assert_eq!(send_value(v), Some(k), "valueID {v}");
        }
        assert_eq!(send_value(1), None);
    }

    #[test]
    fn tables_do_not_overlap() {
        for v in 1..=40 {
            assert!(
                !(remap_value(v).is_some() && send_value(v).is_some()),
                "valueID {v} 同时在 remap 与 send 表里"
            );
        }
    }

    #[test]
    fn only_one_func_needs_selection() {
        let needing: Vec<i64> = (1..=40)
            .filter(|v| {
                TextFeatureFunc::from_value_id(*v)
                    .map(|f| f.needs_selection())
                    .unwrap_or(false)
            })
            .collect();
        assert_eq!(needing, vec![29]);
    }

    #[test]
    fn hold_modifier_vks_are_left_side() {
        assert_eq!(TextFeatureFunc::HoldShift.modifier_vk(), Some(0xA0));
        assert_eq!(TextFeatureFunc::HoldCtrl.modifier_vk(), Some(0xA2));
        assert_eq!(TextFeatureFunc::HoldAlt.modifier_vk(), Some(0xA4));
        assert_eq!(TextFeatureFunc::HoldWin.modifier_vk(), Some(0x5B));
        assert_eq!(TextFeatureFunc::InsertSpaceZhEn.modifier_vk(), None);
    }
}
