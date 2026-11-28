//! TypeID 2（系统动作）与 TypeID 9（KeyFlux 自身动作）的类型化。
//!
//! # 权威映射
//!
//! - TypeID 2：`config-ui-reactor/src/generator/actions.rs:122-142`
//! - TypeID 9：`actions.rs:401-431`

/// TypeID 2 系统动作（`actions.rs:123-135`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemAction {
    /// valueID 1 —— `SystemLockScreen()`
    LockScreen,
    /// valueID 2 —— `SystemSleep()`
    Sleep,
    /// valueID 3 —— `SystemShutdown()`
    Shutdown,
    /// valueID 4 —— `SystemReboot()`
    Reboot,
    /// valueID 5 —— `SoundControl()`
    SoundControl,
    /// valueID 6 —— `BrightnessControl()`
    BrightnessControl,
    /// valueID 7 —— `SystemRestartExplorer()`
    RestartExplorer,
    /// valueID 8 —— `CopySelectedAsPlainText()`
    CopySelectedAsPlainText,
    /// valueID 9 —— `MuteActiveApp()`
    MuteActiveApp,
    /// valueID 10 —— `ShowActiveProcessInFolder()`
    ShowActiveProcessInFolder,
}

impl SystemAction {
    /// `valueID` → 动作。未知返回 `None`（生成器同样静默跳过）。
    pub fn from_value_id(v: i64) -> Option<Self> {
        Some(match v {
            1 => Self::LockScreen,
            2 => Self::Sleep,
            3 => Self::Shutdown,
            4 => Self::Reboot,
            5 => Self::SoundControl,
            6 => Self::BrightnessControl,
            7 => Self::RestartExplorer,
            8 => Self::CopySelectedAsPlainText,
            9 => Self::MuteActiveApp,
            10 => Self::ShowActiveProcessInFolder,
            _ => return None,
        })
    }

    /// Rust 侧是否已实现。
    ///
    /// ⚠️ 未实现的返回 `false`，执行器据此报 `NotImplemented`，
    /// 而不是静默什么都不做。
    pub fn is_implemented(&self) -> bool {
        matches!(self, Self::LockScreen)
    }
}

/// TypeID 9 KeyFlux 自身动作（`actions.rs:419-431`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyfluxAction {
    /// valueID 1 —— `KeyFluxToggleSuspend()`（免疫 suspend）
    ToggleSuspend,
    /// valueID 2 —— `KeyFluxReload()`（免疫 suspend）
    Reload,
    /// valueID 3 —— `KeyFluxExit()`
    Exit,
    /// valueID 4 —— `KeyFluxOpenSettings()`
    OpenSettings,
    /// valueID 5 —— `EnterSemicolonAbbr(...)`
    EnterSemicolonAbbr,
    /// valueID 6 —— `EnterCapslockAbbr()`
    EnterCapslockAbbr,
    /// valueID 7 —— `ToggleCapslock()`
    ToggleCapslock,
    /// valueID 8 —— `km.ToggleLock`
    ToggleLock,
}

impl KeyfluxAction {
    /// `valueID` → 动作。
    pub fn from_value_id(v: i64) -> Option<Self> {
        Some(match v {
            1 => Self::ToggleSuspend,
            2 => Self::Reload,
            3 => Self::Exit,
            4 => Self::OpenSettings,
            5 => Self::EnterSemicolonAbbr,
            6 => Self::EnterCapslockAbbr,
            7 => Self::ToggleCapslock,
            8 => Self::ToggleLock,
            _ => return None,
        })
    }

    /// 是否免疫 `Suspend`（`actions.rs:438` 给 valueID 1/2 补 `S` 选项）。
    pub fn immune_to_suspend(&self) -> bool {
        matches!(self, Self::ToggleSuspend | Self::Reload)
    }

    /// Rust 侧是否已实现。
    pub fn is_implemented(&self) -> bool {
        matches!(self, Self::ToggleCapslock)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_action_table_matches_generator() {
        let want = [
            (1, SystemAction::LockScreen),
            (2, SystemAction::Sleep),
            (3, SystemAction::Shutdown),
            (4, SystemAction::Reboot),
            (5, SystemAction::SoundControl),
            (6, SystemAction::BrightnessControl),
            (7, SystemAction::RestartExplorer),
            (8, SystemAction::CopySelectedAsPlainText),
            (9, SystemAction::MuteActiveApp),
            (10, SystemAction::ShowActiveProcessInFolder),
        ];
        for (v, a) in want {
            assert_eq!(SystemAction::from_value_id(v), Some(a), "valueID {v}");
        }
        assert_eq!(SystemAction::from_value_id(0), None);
        assert_eq!(SystemAction::from_value_id(11), None);
    }

    #[test]
    fn keyflux_action_table_matches_generator() {
        let want = [
            (1, KeyfluxAction::ToggleSuspend),
            (2, KeyfluxAction::Reload),
            (3, KeyfluxAction::Exit),
            (4, KeyfluxAction::OpenSettings),
            (5, KeyfluxAction::EnterSemicolonAbbr),
            (6, KeyfluxAction::EnterCapslockAbbr),
            (7, KeyfluxAction::ToggleCapslock),
            (8, KeyfluxAction::ToggleLock),
        ];
        for (v, a) in want {
            assert_eq!(KeyfluxAction::from_value_id(v), Some(a), "valueID {v}");
        }
        // valueID 9 在生成器里是「插件动作子类型标记」，无 actionId 时跳过
        assert_eq!(KeyfluxAction::from_value_id(9), None);
    }

    #[test]
    fn only_toggle_suspend_and_reload_are_suspend_immune() {
        // actions.rs:438 —— valueID 1/2 注册时补 "S" 选项
        for v in 1..=8 {
            let a = KeyfluxAction::from_value_id(v).unwrap();
            let want = v == 1 || v == 2;
            assert_eq!(a.immune_to_suspend(), want, "valueID {v}");
        }
    }

    #[test]
    fn implemented_sets_are_explicit() {
        assert!(SystemAction::LockScreen.is_implemented());
        assert!(
            !SystemAction::Shutdown.is_implemented(),
            "关机不该被默认放行"
        );
        assert!(KeyfluxAction::ToggleCapslock.is_implemented());
        assert!(!KeyfluxAction::Exit.is_implemented());
    }
}
