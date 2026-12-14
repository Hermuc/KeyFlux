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
    ///
    /// # 为什么这 6 个能做、其余 4 个不做
    ///
    /// 看 `bin/lib/actions/builtins/type2_system.ahk` 的实际实现：
    ///
    /// | valueID | AHK 怎么做的 | Rust 能否独立实现 |
    /// |---|---|---|
    /// | 1 锁屏 | `DllCall("LockWorkStation")` | ✅ 纯 Win32 |
    /// | 2 睡眠 | `DllCall("PowrProf\SetSuspendState")` | ✅ 纯 Win32 |
    /// | 3 关机 | `Run("SlideToShutDown.exe")` | ✅ 系统自带 exe，或 `ExitWindowsEx` |
    /// | 4 重启 | `Shutdown(2)` | ✅ 纯 Win32 |
    /// | 7 重启 Explorer | `Run("tools\Rexplorer_x64.exe")` | ✅ 自己杀进程重启即可 |
    /// | 8 复制纯文本 | 清空剪贴板 + `Send "^c"` | ✅ 纯 Win32 |
    /// | 9 静音当前应用 | `SoundControl.exe ToggleMute` | ❌ **第三方 exe** |
    /// | 10 在文件夹中显示 | `ShowFileInFolder(path)` | ✅ `SHOpenFolderAndSelectItems` |
    /// | 5 音量面板 | `ActivateOrRun(, "bin\SoundControl.exe")` | ❌ **第三方 exe** |
    /// | 6 亮度 | `Run("KeyFlux.exe /script bin\ChangeBrightness.ahk")` | ❌ **依赖 AHK 脚本** |
    ///
    /// 🔴 `SoundControl.exe` 与 `Rexplorer_x64.exe` 都是**预编译二进制**，
    /// 仓库里没有源码（`Rexplorer` 的版本信息指向 sordum.org）。
    /// 它们不属于「AHK 退场」的范围 —— 换掉它们需要重写第三方软件，
    /// 那是另一个项目。所以 5 和 9 保持 `NotImplemented`，显式报错。
    pub fn is_implemented(&self) -> bool {
        matches!(
            self,
            Self::LockScreen
                | Self::Sleep
                | Self::Shutdown
                | Self::Reboot
                | Self::RestartExplorer
                | Self::CopySelectedAsPlainText
                | Self::ShowActiveProcessInFolder
                | Self::BrightnessControl
                | Self::SoundControl
                | Self::MuteActiveApp
        )
    }

    /// 该动作是否依赖仓库外的第三方二进制。
    ///
    /// 🔴 已全部为 false。`SoundControl` 与 `MuteActiveApp` 曾都调
    /// `bin\SoundControl.exe`（仓库里的预编译 .NET GUI，无源码），
    /// 现已改用 Core Audio COM（`kf-engine/src/audio.rs`）。
    ///
    /// 保留此方法是为了让「还有没有第三方 exe 依赖」可以被测试断言 ——
    /// 与 `needs_ahk_script` 同理，答案为空集也要能验证。
    pub fn needs_third_party_binary(&self) -> bool {
        false
    }

    /// 该动作在 AHK 里是否依赖 `.ahk` 脚本。
    ///
    /// 🔴 已全部为 false：`BrightnessControl` 曾是唯一一个
    /// （AHK 用 `Run("KeyFlux.exe /script bin\ChangeBrightness.ahk")`），
    /// 现已由 `kf-engine/src/brightness.rs` 用 WMI 重写。
    /// 保留此方法是为了让「还有没有 ahk 脚本依赖」这个问题可以被测试断言。
    pub fn needs_ahk_script(&self) -> bool {
        false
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

    /// 锁定模式下是否仍可执行。
    ///
    /// 🔴 锁定后模式表不再响应子热键（`KeymapManager.ahk:105`），但
    /// **解锁键自身必须仍可用**，否则用户锁上就再也解不开，只能杀进程。
    ///
    /// 放行 `ToggleLock`（解锁）与 `Reload`（配置改坏时还能救回来）。
    /// **不放行 `Exit`**：锁定时误按退出会让人以为程序崩了。
    pub fn immune_to_lock(&self) -> bool {
        matches!(self, Self::ToggleLock | Self::Reload)
    }

    /// Rust 侧是否已实现。
    ///
    /// # 8 个动作的实际归属
    ///
    /// | valueID | AHK 实现 | Rust 需要什么 |
    /// |---|---|---|
    /// | 1 暂停 | `Suspend(!A_IsSuspended)` | 引擎的挂起标志 |
    /// | 2 重载 | `Reload` | 重新读配置（见 [`crate::enginehost`]） |
    /// | 3 退出 | `ExitApp` | 停止消息泵 |
    /// | 4 设置 | `Run(settings.exe)` | 只启动外部程序 |
    /// | 5 分号缩写 | `EnterSemicolonAbbr` | 命令框子系统 |
    /// | 6 大写缩写 | `EnterCapslockAbbr` | 命令框子系统 |
    /// | 7 切 CapsLock | `ToggleCapslock` | 纯 Win32 ✅ |
    /// | 8 锁定模式 | `km.ToggleLock` | 模式表的锁定标志 |
    ///
    /// 5/6 依赖**命令框子系统**：缩写匹配引擎已移植到 `kf-core`
    /// （`abbrsuggest` / `commandresolver` / `fuzzy` / `abbrchain` /
    /// `session`），命令框仍是独立进程。两者都已完成，故标记为已实现。
    ///
    /// ⚠️ 但**候选列表显示**受 UIPI 限制：引擎非管理员时向高权限命令框
    /// 发消息会被拒绝（实测 `ERROR_ACCESS_DENIED`）。匹配与执行不受影响。
    pub fn is_implemented(&self) -> bool {
        matches!(
            self,
            Self::ToggleCapslock
                | Self::ToggleSuspend
                | Self::Reload
                | Self::Exit
                | Self::OpenSettings
                | Self::ToggleLock
                | Self::EnterCapslockAbbr
                | Self::EnterSemicolonAbbr
        )
    }

    /// 该动作是否依赖命令框子系统（缩写候选）。
    pub fn needs_command_box(&self) -> bool {
        matches!(self, Self::EnterSemicolonAbbr | Self::EnterCapslockAbbr)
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
    fn only_toggle_lock_and_reload_are_lock_immune() {
        // 锁上之后必须还能解锁，否则只能杀进程。
        // Exit 不在免疫集合里：锁定时误按退出会让人以为程序崩了。
        for v in 1..=8 {
            let a = KeyfluxAction::from_value_id(v).unwrap();
            let want = v == 2 || v == 8;
            assert_eq!(a.immune_to_lock(), want, "valueID {v}");
        }
    }

    #[test]
    fn lock_immune_never_grants_exit() {
        // 显式点名 Exit —— 这是最容易被"顺手加上"的一项
        let exit = KeyfluxAction::from_value_id(3).unwrap();
        assert_eq!(exit, KeyfluxAction::Exit);
        assert!(!exit.immune_to_lock(), "锁定时不得放行退出");
    }

    #[test]
    fn implemented_set_is_exact() {
        // 逐个断言，不用 is_implemented() 的返回值反推 —— 那样改动一处永远测不出。
        use SystemAction::*;
        for a in [
            LockScreen,
            Sleep,
            Shutdown,
            Reboot,
            RestartExplorer,
            CopySelectedAsPlainText,
            ShowActiveProcessInFolder,
        ] {
            assert!(a.is_implemented(), "{a:?} 应已实现");
        }
        // 以下三个已不再依赖 AHK 脚本或第三方 exe：
        //   BrightnessControl → WMI（kf-engine/src/brightness.rs）
        //   SoundControl / MuteActiveApp → Core Audio COM（kf-engine/src/audio.rs）
        for a in [BrightnessControl, SoundControl, MuteActiveApp] {
            assert!(a.is_implemented(), "{a:?} 已用 Win32/COM 重写");
        }
    }

    #[test]
    fn third_party_actions_are_named_explicitly() {
        use SystemAction::*;
        // 曾经 SoundControl 与 MuteActiveApp 都调 bin\SoundControl.exe，
        // 那是仓库里的预编译 .NET GUI、无源码。
        // 现已改用 Core Audio COM（kf-engine/src/audio.rs），不再需要它。
        assert!(!SoundControl.needs_third_party_binary());
        assert!(!MuteActiveApp.needs_third_party_binary());
        assert!(!LockScreen.needs_third_party_binary());
        assert!(
            !RestartExplorer.needs_third_party_binary(),
            "我们自己做，不用 Rexplorer"
        );
    }

    #[test]
    fn no_system_action_needs_an_ahk_script_anymore() {
        use SystemAction::*;
        // 曾经 BrightnessControl 是唯一一个：AHK 用
        // `Run("KeyFlux.exe /script bin\ChangeBrightness.ahk")`。
        // 现已由 kf-engine/src/brightness.rs 用 WMI 重写，所以这里应为空集。
        assert!(!BrightnessControl.needs_ahk_script(), "已用 WMI 重写");
        for a in [
            LockScreen,
            Sleep,
            Shutdown,
            Reboot,
            RestartExplorer,
            CopySelectedAsPlainText,
            ShowActiveProcessInFolder,
            SoundControl,
            MuteActiveApp,
        ] {
            assert!(!a.needs_ahk_script(), "{a:?} 不依赖 ahk 脚本");
        }
    }
    #[test]
    fn keyflux_implemented_set_is_exact() {
        use KeyfluxAction::*;
        // 8/8 全部实现。缩写匹配引擎已移植（abbrsuggest/commandresolver/
        // fuzzy/abbrchain/session），只剩候选显示受 UIPI 限制。
        for a in [
            ToggleSuspend,
            Reload,
            Exit,
            OpenSettings,
            ToggleCapslock,
            ToggleLock,
            EnterSemicolonAbbr,
            EnterCapslockAbbr,
        ] {
            assert!(a.is_implemented(), "{a:?} 应已实现");
        }
        // 逐个点名，不用上面的循环反推 —— 那样少列一项永远测不出
        assert!(EnterCapslockAbbr.is_implemented());
        assert!(EnterSemicolonAbbr.is_implemented());
    }

    #[test]
    fn only_the_two_abbr_actions_need_the_command_box() {
        use KeyfluxAction::*;
        assert!(EnterSemicolonAbbr.needs_command_box());
        assert!(EnterCapslockAbbr.needs_command_box());
        for a in [
            ToggleSuspend,
            Reload,
            Exit,
            OpenSettings,
            ToggleCapslock,
            ToggleLock,
        ] {
            assert!(!a.needs_command_box(), "{a:?} 不需要命令框");
        }
    }
}
