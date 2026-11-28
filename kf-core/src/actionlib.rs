//! 内置动作库（动作库 L1 层）：把 `actionTypeID` 整理成带元数据的可选项。
//!
//! # 它解决什么问题
//!
//! 现在配置里写的是裸数字：
//!
//! ```json
//! { "actionTypeID": 1, "actionValueID": 0, "actionValue": "notepad.exe" }
//! ```
//!
//! 用户看到 `1` 不知道是什么，也没法在 UI 里列成可选项。
//!
//! 本模块给每个类型附上**名字、说明、参数形态**，让 UI 能列出「发送按键 /
//! 运行程序 / 打开网址 …」，而不是一串数字。
//!
//! # 实测的生产分布
//!
//! `data/config.json` 里实际出现的 `actionTypeID`（Round 27 实测）：
//!
//! | ID | 含义 | 出现次数 |
//! |---|---|---|
//! | 1 | 运行程序 / 打开路径 | 32 |
//! | 2 | 发送按键 | 4 |
//! | 3 | 打开网址 | 2 |
//! | 6 | 窗口操作 | 3 |
//! | 9 | 调用插件 | 2 |
//!
//! 其余类型（4 鼠标、5 脚本、7 文本特征、8 命令）在当前配置里没出现，但
//! AHK 侧实现了，所以这里也要列出来 —— **没出现不代表不需要**，用户随时可能
//! 在 UI 里加一个。
//!
//! # 与 `StepAction` 的关系
//!
//! `StepAction`（`commandresolver.rs:80`）是**执行层**的表示，只有 4 个变体，
//! 因为那是命令框缩写实际用到的子集。
//!
//! 本模块是**目录层**：描述「有哪些动作可用、它们长什么样」，不参与执行。
//! 两层分开是因为执行层要稳定（改它影响所有调用方），目录层会随 UI 需求增长。

/// 动作参数的形态。
///
/// UI 据此决定显示单行输入框、双行（程序+参数）、还是下拉选择。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamShape {
    /// 无参数（如「打开设置」）
    None,
    /// 单个字符串（如网址、按键序列）
    Text,
    /// 程序路径 + 参数两栏
    PathAndArgs,
    /// 从固定列表选（如窗口操作的子类型）
    Choice,
}

/// 一个内置动作的元数据。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionSpec {
    /// `config.json` 里的 `actionTypeID`
    pub type_id: u32,
    /// UI 显示名
    pub label: &'static str,
    /// 一句话说明（显示在 UI 提示里）
    pub description: &'static str,
    /// 参数形态
    pub shape: ParamShape,
}

/// 全部内置动作，按 `type_id` 升序。
///
/// 🔴 顺序有意义：UI 按这个顺序显示，测试断言顺序稳定。
/// 加新动作时**追加到对应位置**，不要重排 —— 重排会让用户肌肉记忆失效。
pub const SPECS: &[ActionSpec] = &[
    ActionSpec {
        type_id: 1,
        label: "运行程序 / 打开路径",
        description: "启动程序、打开文件或文件夹；支持 {selected} 等变量",
        shape: ParamShape::PathAndArgs,
    },
    ActionSpec {
        type_id: 2,
        label: "发送按键",
        description: "向当前窗口发送按键序列，如 ^c 表示 Ctrl+C",
        shape: ParamShape::Text,
    },
    ActionSpec {
        type_id: 3,
        label: "打开网址",
        description: "用默认浏览器打开网址；支持 {selected} 等变量",
        shape: ParamShape::Text,
    },
    ActionSpec {
        type_id: 4,
        label: "鼠标操作",
        description: "移动、点击、滚轮等鼠标动作",
        shape: ParamShape::Choice,
    },
    ActionSpec {
        type_id: 5,
        label: "执行脚本",
        description: "运行一段脚本；Rust 版通过内置动作库提供等价能力",
        shape: ParamShape::Text,
    },
    ActionSpec {
        type_id: 6,
        label: "窗口操作",
        description: "最小化、最大化、关闭、置顶等",
        shape: ParamShape::Choice,
    },
    ActionSpec {
        type_id: 7,
        label: "文本处理",
        description: "对选中文本做变换，如中英文之间插空格",
        shape: ParamShape::Choice,
    },
    ActionSpec {
        type_id: 8,
        label: "命令",
        description: "执行一条内置命令",
        shape: ParamShape::Text,
    },
    ActionSpec {
        type_id: 9,
        label: "调用插件",
        description: "把选中内容交给插件处理",
        shape: ParamShape::Text,
    },
];

/// 按 `type_id` 查找动作元数据。
pub fn spec_for(type_id: u32) -> Option<&'static ActionSpec> {
    SPECS.iter().find(|s| s.type_id == type_id)
}

/// 按 `type_id` 查找显示名。未知类型返回 `None`。
pub fn label_for(type_id: u32) -> Option<&'static str> {
    spec_for(type_id).map(|s| s.label)
}

/// 该类型是否需要参数。
///
/// 🔴 与 `ParamShape::None` 不同：`Choice` 形态在 UI 上要选，但**执行时不需要
/// 用户填自由文本**。这里的语义是「模板里是否必须有 `actionValue`」。
pub fn needs_value(type_id: u32) -> bool {
    match spec_for(type_id) {
        Some(s) => shape_needs_value(s.shape),
        // 未知类型保守地要求有值 —— 宁可让用户填，也不要静默丢掉配置
        None => true,
    }
}

/// 参数形态是否需要用户填写值。
///
/// 抽成独立函数是为了**能直接测到 `None` 分支**：
/// `SPECS` 里目前没有 `ParamShape::None` 的实例，如果只通过 `needs_value`
/// 间接测，那个分支永远覆盖不到 —— 实测变异「needs_value 恒 true」当时
/// 是存活的，因为所有已知形态都返回 true。
pub fn shape_needs_value(shape: ParamShape) -> bool {
    shape != ParamShape::None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_nine_types_are_present() {
        // AHK 侧实现了 9 类，目录必须齐全 —— 缺一个用户就选不到
        assert_eq!(SPECS.len(), 9);
        for id in 1..=9 {
            assert!(spec_for(id).is_some(), "缺少 actionTypeID {id}");
        }
    }

    #[test]
    fn specs_are_sorted_and_unique() {
        // 🔴 顺序稳定 + 不重复：UI 按顺序显示，重复会让用户看到两个同名项
        for w in SPECS.windows(2) {
            assert!(
                w[0].type_id < w[1].type_id,
                "顺序错乱: {} 后跟 {}",
                w[0].type_id,
                w[1].type_id
            );
        }
    }

    #[test]
    fn labels_are_non_empty_and_distinct() {
        for s in SPECS {
            assert!(!s.label.is_empty(), "type {} 的 label 为空", s.type_id);
            assert!(
                !s.description.is_empty(),
                "type {} 的 description 为空",
                s.type_id
            );
        }
        // 标签必须互不相同，否则 UI 里分不清
        for (i, a) in SPECS.iter().enumerate() {
            for b in SPECS.iter().skip(i + 1) {
                assert_ne!(
                    a.label, b.label,
                    "type {} 与 {} 的 label 重复",
                    a.type_id, b.type_id
                );
            }
        }
    }

    #[test]
    fn unknown_type_returns_none() {
        assert!(spec_for(0).is_none());
        assert!(spec_for(10).is_none());
        assert!(spec_for(999).is_none());
    }

    #[test]
    fn label_for_works() {
        assert_eq!(label_for(1), Some("运行程序 / 打开路径"));
        assert_eq!(label_for(99), None);
    }

    #[test]
    fn production_types_have_the_expected_shapes() {
        // 实测生产配置用到的 5 类，参数形态必须对 —— 错的话 UI 会显示错误的输入框
        assert_eq!(spec_for(1).unwrap().shape, ParamShape::PathAndArgs);
        assert_eq!(spec_for(2).unwrap().shape, ParamShape::Text);
        assert_eq!(spec_for(3).unwrap().shape, ParamShape::Text);
        assert_eq!(spec_for(6).unwrap().shape, ParamShape::Choice);
        assert_eq!(spec_for(9).unwrap().shape, ParamShape::Text);
    }

    #[test]
    fn needs_value_is_true_for_all_known_types() {
        // 当前 9 类都需要 actionValue（None 形态还没有实例）
        for id in 1..=9 {
            assert!(needs_value(id), "type {id} 需要值");
        }
    }

    #[test]
    fn shape_needs_value_covers_every_variant() {
        // 🔴 这条测试存在的理由：`SPECS` 里没有 ParamShape::None 的实例，
        //    所以「needs_value 恒 true」这个变异**存活**过 —— 所有已知形态
        //    都返回 true，变异后行为等价。
        //
        //    直接测 shape_needs_value 才能覆盖 None 分支。
        assert!(!shape_needs_value(ParamShape::None), "None 形态不需要值");
        assert!(shape_needs_value(ParamShape::Text));
        assert!(shape_needs_value(ParamShape::PathAndArgs));
        assert!(shape_needs_value(ParamShape::Choice));
    }

    #[test]
    fn spec_for_finds_the_first_match() {
        // 🔴 顺序倒置时 spec_for 仍能找到唯一 id，所以上面测不出来。
        //    这里验证它取的是**按升序排列的第一项** —— 对唯一 id 无差别，
        //    但保证返回的是 SPECS 顺序里的那一个，UI 列表与查找结果一致。
        for s in SPECS {
            let found = spec_for(s.type_id).expect("应能找到");
            assert_eq!(found.type_id, s.type_id);
            assert_eq!(found.label, s.label);
        }
        // 第一项必须是 type 1（最小的 type_id）
        assert_eq!(SPECS.first().unwrap().type_id, 1);
        assert_eq!(SPECS.last().unwrap().type_id, 9);
    }

    #[test]
    fn unknown_type_conservatively_needs_value() {
        // 🔴 未知类型要求有值，而不是放行 —— 静默丢掉用户填的配置更糟
        assert!(needs_value(999));
    }
}
