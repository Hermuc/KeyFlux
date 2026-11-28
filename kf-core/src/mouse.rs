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
