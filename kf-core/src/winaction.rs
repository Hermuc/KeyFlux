//! 窗口动作的类型化表示与窗口匹配。
//!
//! # 权威映射来源
//!
//! `config-ui-reactor/src/generator/actions.rs:160-176`（`window_actions3`）：
//!
//! | valueID | AHK 调用 |
//! |---|---|
//! | 1 | `SmartCloseWindow()` |
//! | 2 | `GoToLastWindow()` |
//! | 3 | `LoopRelatedWindows()` |
//! | 4 | `Send("^!{tab}")` + taskSwitch（特殊完整行） |
//! | 5 | `GoToPreviousVirtualDesktop()` |
//! | 6 | `GoToNextVirtualDesktop()` |
//! | 7 | `MoveWindowToNextMonitor()` |
//! | 8 | `MinimizeWindow()` |
//! | 9 | `MaximizeWindow()` |
//! | 10 | `CenterAndResizeWindow(1200, 800)` |
//! | 11 | `CenterAndResizeWindow(1370, 930)` |
//! | 12 | `ToggleWindowTopMost()` |
//! | 13 | `MakeWindowDraggable()` |
//! | 14 | `BindWindow()`（特殊完整行） |
//! | 15 | `CloseWindowProcesses()` |
//! | 16 | `CloseSameClassWindows()` |
//!
//! ⚠️ 10/11 的宽高是**生成器里硬编码**的，配置里没有这两个字段。
//! 早期版本试图从 `ahkCode` 解析宽高，那是错的 —— 那 3 处 ahkCode 属于 TypeID 8。

use crate::config::migrate::WinMatch;

/// 窗口动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowActionId {
    /// valueID 1
    SmartClose,
    /// valueID 2
    GoToLastWindow,
    /// valueID 3
    LoopRelatedWindows,
    /// valueID 4（特殊：生成器直接发 `^!{tab}`）
    TaskSwitch,
    /// valueID 5
    PrevDesktop,
    /// valueID 6
    NextDesktop,
    /// valueID 7
    MoveToNextMonitor,
    /// valueID 8
    Minimize,
    /// valueID 9
    Maximize,
    /// valueID 10 —— `CenterAndResizeWindow(1200, 800)`
    Center1200x800,
    /// valueID 11 —— `CenterAndResizeWindow(1370, 930)`
    Center1370x930,
    /// valueID 12
    ToggleTopMost,
    /// valueID 13
    MakeDraggable,
    /// valueID 14（特殊完整行）
    BindWindow,
    /// valueID 15
    CloseProcesses,
    /// valueID 16
    CloseSameClass,
}

impl WindowActionId {
    /// valueID → 动作。未知返回 None（生成器 `_ => return String::new()` 同样静默跳过）。
    pub fn from_value_id(v: i64) -> Option<Self> {
        Some(match v {
            1 => Self::SmartClose,
            2 => Self::GoToLastWindow,
            3 => Self::LoopRelatedWindows,
            4 => Self::TaskSwitch,
            5 => Self::PrevDesktop,
            6 => Self::NextDesktop,
            7 => Self::MoveToNextMonitor,
            8 => Self::Minimize,
            9 => Self::Maximize,
            10 => Self::Center1200x800,
            11 => Self::Center1370x930,
            12 => Self::ToggleTopMost,
            13 => Self::MakeDraggable,
            14 => Self::BindWindow,
            15 => Self::CloseProcesses,
            16 => Self::CloseSameClass,
            _ => return None,
        })
    }

    /// 居中类动作的目标宽高。
    pub fn center_size(&self) -> Option<(i32, i32)> {
        match self {
            Self::Center1200x800 => Some((1200, 800)),
            Self::Center1370x930 => Some((1370, 930)),
            _ => None,
        }
    }

    /// 当前 Rust 侧是否已实现。
    ///
    /// 未实现的会返回 `ExecError::NotImplemented`，而不是静默什么都不做。
    pub fn is_implemented(&self) -> bool {
        matches!(
            self,
            Self::Minimize
                | Self::Maximize
                | Self::Center1200x800
                | Self::Center1370x930
                | Self::ToggleTopMost
        )
    }
}

/// 一个窗口的可匹配信息（由平台层采集）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WindowInfo {
    /// 窗口标题（`GetWindowTextW`）
    pub title: String,
    /// 窗口类名（`GetClassNameW`）
    pub class: String,
    /// 进程可执行文件名（如 `chrome.exe`，小写比较）
    pub exe: String,
}

impl WinMatch {
    /// 是否匹配给定窗口。
    ///
    /// 语义对齐 AHK：
    /// - 三个条件之间是 **AND**
    /// - `title` 是**子串**匹配（AHK 默认行为），不区分大小写
    /// - `class` / `exe` 是**全等**匹配，不区分大小写
    /// - 全空匹配 = 匹配所有窗口
    pub fn matches(&self, w: &WindowInfo) -> bool {
        if let Some(t) = &self.title {
            if !w.title.to_lowercase().contains(&t.to_lowercase()) {
                return false;
            }
        }
        if let Some(c) = &self.class {
            if !w.class.eq_ignore_ascii_case(c) {
                return false;
            }
        }
        if let Some(e) = &self.exe {
            if !w.exe.eq_ignore_ascii_case(e) {
                return false;
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_16_value_ids_map_to_the_right_variant() {
        // 🔴 精确到变体，不只是 `is_some()`。
        // 早期版本只断言「能映射」，把 9(Maximize) 改成 9(Minimize) 测试仍绿 ——
        // 是变异测试发现的。窗口最大化和最小化搞反，用户一眼就看得出来。
        let expected = [
            (1, WindowActionId::SmartClose),
            (2, WindowActionId::GoToLastWindow),
            (3, WindowActionId::LoopRelatedWindows),
            (4, WindowActionId::TaskSwitch),
            (5, WindowActionId::PrevDesktop),
            (6, WindowActionId::NextDesktop),
            (7, WindowActionId::MoveToNextMonitor),
            (8, WindowActionId::Minimize),
            (9, WindowActionId::Maximize),
            (10, WindowActionId::Center1200x800),
            (11, WindowActionId::Center1370x930),
            (12, WindowActionId::ToggleTopMost),
            (13, WindowActionId::MakeDraggable),
            (14, WindowActionId::BindWindow),
            (15, WindowActionId::CloseProcesses),
            (16, WindowActionId::CloseSameClass),
        ];
        for (v, want) in expected {
            assert_eq!(
                WindowActionId::from_value_id(v),
                Some(want),
                "valueID {v} 映射错误"
            );
        }
        assert_eq!(WindowActionId::from_value_id(0), None);
        assert_eq!(WindowActionId::from_value_id(17), None);
    }

    #[test]
    fn center_sizes_match_generator_hardcoding() {
        // 生成器里 10 -> (1200,800)、11 -> (1370,930)
        assert_eq!(
            WindowActionId::Center1200x800.center_size(),
            Some((1200, 800))
        );
        assert_eq!(
            WindowActionId::Center1370x930.center_size(),
            Some((1370, 930))
        );
        assert_eq!(WindowActionId::Minimize.center_size(), None);
    }

    #[test]
    fn implemented_set_is_explicit() {
        assert!(WindowActionId::Minimize.is_implemented());
        assert!(WindowActionId::Maximize.is_implemented());
        assert!(WindowActionId::ToggleTopMost.is_implemented());
        assert!(!WindowActionId::SmartClose.is_implemented());
        assert!(!WindowActionId::PrevDesktop.is_implemented());
    }

    // ── 窗口匹配语义 ──

    fn win(title: &str, class: &str, exe: &str) -> WindowInfo {
        WindowInfo {
            title: title.into(),
            class: class.into(),
            exe: exe.into(),
        }
    }

    #[test]
    fn empty_match_matches_everything() {
        assert!(WinMatch::default().matches(&win("任何", "Any", "any.exe")));
    }

    #[test]
    fn exe_is_case_insensitive_exact() {
        let m = WinMatch::parse("ahk_exe Code.exe");
        assert!(m.matches(&win("VS Code", "Chrome_WidgetWin_1", "code.exe")));
        // 大小写不敏感
        assert!(m.matches(&win("VS Code", "X", "CODE.EXE")));
        // 🔴 前缀陷阱：这三个都**以** code.exe 开头，若实现写成 starts_with 会误匹配。
        // 早期测试只用了 code-insiders.exe（不以 code.exe 开头），测不出这个 bug ——
        // 是变异测试（把 eq 改成 starts_with）发现测试仍绿才暴露的。
        for wrong in ["code.exe.bak", "code.exex", "code.exe.old"] {
            assert!(
                !m.matches(&win("x", "y", wrong)),
                "必须全等，{wrong} 是前缀陷阱"
            );
        }
        assert!(!m.matches(&win("x", "y", "code-insiders.exe")));
    }

    #[test]
    fn class_is_exact() {
        let m = WinMatch::parse("ahk_class CabinetWClass");
        assert!(m.matches(&win("文件资源管理器", "CabinetWClass", "explorer.exe")));
        assert!(!m.matches(&win("x", "CabinetWClassExtra", "explorer.exe")));
    }

    #[test]
    fn title_is_substring_case_insensitive() {
        let m = WinMatch::parse("Game ahk_exe explorer.exe");
        assert!(m.matches(&win("我的 Game 文件夹", "CabinetWClass", "explorer.exe")));
        assert!(!m.matches(&win("另一个文件夹", "CabinetWClass", "explorer.exe")));
    }

    #[test]
    fn all_conditions_are_anded() {
        let m = WinMatch::parse("Steam ahk_class SDL_app ahk_exe game.exe");
        assert!(m.matches(&win("Steam 游戏", "SDL_app", "game.exe")));
        // 标题对但 exe 不符
        assert!(!m.matches(&win("Steam 游戏", "SDL_app", "other.exe")));
        // exe 对但 class 不符
        assert!(!m.matches(&win("Steam 游戏", "Other", "game.exe")));
    }

    #[test]
    fn cjk_title_matches() {
        let m = WinMatch::parse("外星仔加速器 ahk_exe etalien.exe");
        assert!(m.matches(&win("外星仔加速器 v2", "TForm", "etalien.exe")));
    }

    #[test]
    fn dirty_empty_prefix_matches_only_by_title() {
        // 实测脏数据 `酷安 ahk_exe`：只有标题，exe 为空
        let m = WinMatch::parse("酷安 ahk_exe");
        assert!(m.matches(&win("酷安 - 应用市场", "Any", "coolapk.exe")));
        assert!(!m.matches(&win("别的窗口", "Any", "other.exe")));
    }
}
