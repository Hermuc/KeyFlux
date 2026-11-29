//! 鼠标动作类型（`actionTypeID == 4`）。
//!
//! 映射依据：`config-ui-reactor/src/generator/actions.rs:189-244`（`mouse_actions4`）。
//! 实测生产配置共 **13 处**使用，覆盖 **12 种**动作类型。
//!
//! ## 键位设计（实测配置）
//!
//! ```text
//! i / j / k / l   → 鼠标上 / 左 / 下 / 右（移动类，用 fast+slow 双速参数）
//! u / o           → 滚轮上 / 下
//! h / ;           → 滚轮左 / 右
//! n / m           → 左键单击 / 右键单击
//! ,               → 按住左键（拖拽）
//! /               → 移到文本光标
//! ```

/// 鼠标动作类型。
///
/// `from_value_id` 的入参对应配置里的 `actionValueID`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseAction {
    /// valueID 1 — AHK `MoveMouseUp`
    MoveUp,
    /// valueID 2 — AHK `MoveMouseDown`
    MoveDown,
    /// valueID 3 — AHK `MoveMouseLeft`
    MoveLeft,
    /// valueID 4 — AHK `MoveMouseRight`
    MoveRight,
    /// valueID 5 — AHK `ScrollWheelUp`
    ScrollUp,
    /// valueID 6 — AHK `ScrollWheelDown`
    ScrollDown,
    /// valueID 7 — AHK `ScrollWheelLeft`
    ScrollLeft,
    /// valueID 8 — AHK `ScrollWheelRight`
    ScrollRight,
    /// valueID 9 — AHK `LButton`（单击左键）
    LeftClick,
    /// valueID 10 — AHK `RButton`（单击右键）
    RightClick,
    /// valueID 11 — AHK `MButton`（单击中键）
    MiddleClick,
    /// valueID 12 — AHK `LButtonDown`（按住左键）
    LeftButtonDown,
    /// valueID 13 — AHK `MoveMouseToCaret`（移到文本光标）
    MoveToCaret,
}

impl MouseAction {
    /// `actionValueID` → `MouseAction`。
    ///
    /// 返回 `None` 表示非法值（对应生成器 `_ => String::new()` 的静默跳过）。
    pub fn from_value_id(v: i64) -> Option<Self> {
        Some(match v {
            1 => Self::MoveUp,
            2 => Self::MoveDown,
            3 => Self::MoveLeft,
            4 => Self::MoveRight,
            5 => Self::ScrollUp,
            6 => Self::ScrollDown,
            7 => Self::ScrollLeft,
            8 => Self::ScrollRight,
            9 => Self::LeftClick,
            10 => Self::RightClick,
            11 => Self::MiddleClick,
            12 => Self::LeftButtonDown,
            13 => Self::MoveToCaret,
            _ => return None,
        })
    }

    /// 是否属于「移动」类（valueID 1-4：使用 fast/slow 双速参数）。
    pub fn is_move(&self) -> bool {
        matches!(
            self,
            Self::MoveUp | Self::MoveDown | Self::MoveLeft | Self::MoveRight
        )
    }

    /// 是否属于「滚轮」类（valueID 5-8）。
    ///
    /// ⚠️ 迁移时必须保留的差异（`KeymapManager.ahk:516-519`）：
    /// **fast 模式**的滚轮动作会先 `clearOrUnlock(false)` 退出鼠标模式，slow 模式不会。
    pub fn is_scroll(&self) -> bool {
        matches!(
            self,
            Self::ScrollUp | Self::ScrollDown | Self::ScrollLeft | Self::ScrollRight
        )
    }
}

/// 鼠标速度参数。来源 `options.mouse` 实测。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MouseSpeed {
    /// 首次移动像素
    pub single_px: i32,
    /// 按住后重复移动像素
    pub repeat_px: i32,
    /// 首次重复前的等待（秒）
    pub delay1_s: f64,
    /// 后续重复间隔（秒）
    pub delay2_s: f64,
}

impl MouseSpeed {
    /// 快速档（实测 `options.mouse`：fastSingle=110, fastRepeat=70, delay1=0.13, delay2=0.01）
    pub const FAST: Self = Self {
        single_px: 110,
        repeat_px: 70,
        delay1_s: 0.13,
        delay2_s: 0.01,
    };
    /// 慢速档（实测 `options.mouse`：slowSingle=10, slowRepeat=13, delay1=0.13, delay2=0.01）
    pub const SLOW: Self = Self {
        single_px: 10,
        repeat_px: 13,
        delay1_s: 0.13,
        delay2_s: 0.01,
    };

    /// 转成长按会话参数（`mouserepeat::RepeatSpec`）。
    ///
    /// # 为什么需要这个转换（HK-03）
    ///
    /// AHK 的 `MouseKeymap._moveMouse` 用**实例自己的** `this.single`/`this.repeat`
    /// 做首次与重复移动（`KeymapManager.ahk:501-514`）。`fast` 与 `slow` 是两个
    /// 独立实例，所以档位切换对「首次」和「长按重复」同时生效。
    ///
    /// Rust 侧原先两处各写各的：`mouse_action` 硬编码 `FAST.single_px`，
    /// `mouse_move_hold` 用固定的 `FAST_REPEAT` —— 即使改了档位，长按仍是快速档。
    /// 这个转换把两者收口到同一来源，避免再漂移。
    pub fn to_repeat_spec(self) -> crate::mouserepeat::RepeatSpec {
        crate::mouserepeat::RepeatSpec {
            first_px: self.single_px,
            repeat_px: self.repeat_px,
            // 秒 → 毫秒。`delay1_s`/`delay2_s` 是配置里的字符串转来的小数。
            delay1_ms: (self.delay1_s * 1000.0).round() as u64,
            delay2_ms: (self.delay2_s * 1000.0).round() as u64,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_13_value_ids_map() {
        let expected = [
            (1, MouseAction::MoveUp),
            (2, MouseAction::MoveDown),
            (3, MouseAction::MoveLeft),
            (4, MouseAction::MoveRight),
            (5, MouseAction::ScrollUp),
            (6, MouseAction::ScrollDown),
            (7, MouseAction::ScrollLeft),
            (8, MouseAction::ScrollRight),
            (9, MouseAction::LeftClick),
            (10, MouseAction::RightClick),
            (11, MouseAction::MiddleClick),
            (12, MouseAction::LeftButtonDown),
            (13, MouseAction::MoveToCaret),
        ];
        for (v, want) in expected {
            assert_eq!(
                MouseAction::from_value_id(v),
                Some(want),
                "valueID {v} 映射错误"
            );
        }
        assert_eq!(MouseAction::from_value_id(0), None);
        assert_eq!(MouseAction::from_value_id(99), None);
    }

    /// 🔴 HK-03：两档数值必须与生产配置一致，且相差一个数量级。
    ///
    /// 生产配置 `options.mouse` 实测：fast=110/70、slow=10/13。
    /// 旧实现把 `FAST` 硬编码在 `mouse_action` 里，`SLOW` 全仓零生产调用 ——
    /// 用户按 CapsLock+i 每次跳 110px，无法微调。
    ///
    /// 这条测试把两组数字钉死：改配置值时必须同步这里，
    /// 否则「慢速档」会悄悄变成别的数值而没人发现。
    #[test]
    fn fast_and_slow_match_production_config() {
        assert_eq!(MouseSpeed::FAST.single_px, 110, "fastSingle");
        assert_eq!(MouseSpeed::FAST.repeat_px, 70, "fastRepeat");
        assert_eq!(MouseSpeed::SLOW.single_px, 10, "slowSingle");
        assert_eq!(MouseSpeed::SLOW.repeat_px, 13, "slowRepeat");
    }

    /// 慢速档必须**明显**慢于快速档，否则「精细移动」没有意义。
    ///
    /// # 为什么绕一圈用 `to_repeat_spec`
    ///
    /// 直接比较两个 `const` 的字段会被 clippy 判为「assertion has a constant value」
    /// （`-D warnings` 下直接编译失败）—— 而且它说得对：常量比较在编译期就有答案，
    /// 作为运行时断言没有意义。
    ///
    /// 这里比较**转换后的产物**，既能守住「两档差距」这条语义，
    /// 又顺带验证了 `to_repeat_spec` 的搬运是正确的。
    #[test]
    fn slow_is_an_order_of_magnitude_slower_than_fast() {
        let fast = MouseSpeed::FAST.to_repeat_spec();
        let slow = MouseSpeed::SLOW.to_repeat_spec();
        assert!(
            slow.first_px * 5 <= fast.first_px,
            "slow 首步应至少比 fast 小 5 倍（实测差 11 倍）"
        );
        assert!(
            slow.repeat_px < fast.repeat_px,
            "slow 重复步长必须小于 fast"
        );
    }

    /// `to_repeat_spec` 必须把四个字段逐一搬过去，不能漏。
    ///
    /// 漏 `repeat_px` 的后果很隐蔽：单击是精细档（10px），
    /// 一按住就变成快速档（70px）—— 用户会觉得「按久了突然飞出去」。
    #[test]
    fn to_repeat_spec_carries_every_field() {
        let spec = MouseSpeed::SLOW.to_repeat_spec();
        assert_eq!(spec.first_px, 10, "first_px 应来自 single_px");
        assert_eq!(spec.repeat_px, 13, "repeat_px 应来自 repeat_px");
        // 0.13s → 130ms，0.01s → 10ms
        assert_eq!(spec.delay1_ms, 130);
        assert_eq!(spec.delay2_ms, 10);
    }

    /// 快速档转出来的 spec 与旧常量 `FAST_REPEAT` 等价。
    ///
    /// `winexec.rs` 里有个 `FAST_REPEAT` 常量（110/70/130/10）。
    /// 两者必须一致，否则「默认档」在两条路径上行为不同。
    #[test]
    fn fast_spec_matches_the_legacy_constant() {
        let spec = MouseSpeed::FAST.to_repeat_spec();
        assert_eq!(spec.first_px, 110);
        assert_eq!(spec.repeat_px, 70);
        assert_eq!(spec.delay1_ms, 130);
        assert_eq!(spec.delay2_ms, 10);
    }
    #[test]
    fn move_actions_use_dual_speed() {
        for v in 1..=4 {
            assert!(MouseAction::from_value_id(v).unwrap().is_move());
        }
        for v in 5..=13 {
            assert!(!MouseAction::from_value_id(v).unwrap().is_move());
        }
    }

    #[test]
    fn scroll_actions_are_5_to_8() {
        for v in 5..=8 {
            assert!(MouseAction::from_value_id(v).unwrap().is_scroll());
        }
        for v in [1, 2, 3, 4, 9, 10, 11, 12, 13] {
            assert!(!MouseAction::from_value_id(v).unwrap().is_scroll());
        }
    }

    #[test]
    fn speed_presets_match_measured_config() {
        assert_eq!(MouseSpeed::FAST.single_px, 110);
        assert_eq!(MouseSpeed::FAST.repeat_px, 70);
        assert_eq!(MouseSpeed::SLOW.single_px, 10);
        assert_eq!(MouseSpeed::SLOW.repeat_px, 13);
    }
}
