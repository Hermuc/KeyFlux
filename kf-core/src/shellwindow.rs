//! 桌面壳窗口排除（HK-14）。
//!
//! # 对应 AHK `WindowUtils.ahk:9-32`
//!
//! ```ahk
//! ShellWindowClasses() {
//!   static list := ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd",
//!                   "TopLevelWindowForOverflowXamlIsland", "SystemTray_Main",
//!                   "XamlExplorerHostIslandWindow_WASDK", "ForegroundStaging"]
//!   return list
//! }
//!
//! IsShellWindow(hwnd) {
//!   cls := WinGetClass(hwnd)
//!   for c in ShellWindowClasses() {
//!     if (cls = c) { return true }
//!   }
//!   return false
//! }
//! ```
//!
//! # 🔴 这是 2026-11-14 的一次真实故障修复
//!
//! 原实现的注释记录了根因（逐字引用）：
//!
//! > 此前 `ActivateWindow` 谓词只排了 `Progman`，漏掉任务栏/托盘；
//! > 当 `DetectHiddenWindows` 全局泄漏成 true 时，`ahk_exe explorer.exe`
//! > 这类宽泛匹配会把「系统托盘溢出窗口」当成已打开窗口 →
//! > 走 `LoopRelatedWindows` 轮换 → 用户看到「弹系统托盘什么也没做」
//! > （fe 命令偶发失效的最深层根因）。
//!
//! 也就是说：**漏排 shell 窗口的后果不是「多开一个窗口」，
//! 而是用户的动作被静默吞掉**，且极难定位。
//!
//! # 8 个类名各自的角色
//!
//! | 类名 | 是什么 |
//! |---|---|
//! | `Progman` | 桌面本体 |
//! | `WorkerW` | 壁纸层（Wallpaper Engine 等） |
//! | `Shell_TrayWnd` | 主任务栏 |
//! | `Shell_SecondaryTrayWnd` | 副屏任务栏 |
//! | `TopLevelWindowForOverflowXamlIsland` | 托盘溢出面板（Win11 XAML） |
//! | `SystemTray_Main` | 旧式系统托盘 |
//! | `XamlExplorerHostIslandWindow_WASDK` | Win11 shell 的 XAML 宿主 |
//! | `ForegroundStaging` | 前台切换的过渡窗口（见 HK-15 `ActivateDesktop`） |

/// 桌面壳窗口类名（全等匹配，大小写不敏感）。
///
/// 顺序与 AHK 的 `ShellWindowClasses()` 一致，便于逐项对账。
pub const SHELL_WINDOW_CLASSES: [&str; 8] = [
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "TopLevelWindowForOverflowXamlIsland",
    "SystemTray_Main",
    "XamlExplorerHostIslandWindow_WASDK",
    "ForegroundStaging",
];

/// 该类名是否属于桌面壳窗口。
///
/// # 为什么大小写不敏感
///
/// AHK 的 `cls = c` 在默认 `StringCaseSense Off` 下不区分大小写。
/// Win32 类名本身是大小写敏感的，但这些类名都是固定字面量，
/// 不区分大小写不会造成误判，而能容忍 AHK 那边的写法差异。
pub fn is_shell_window_class(class: &str) -> bool {
    SHELL_WINDOW_CLASSES
        .iter()
        .any(|c| c.eq_ignore_ascii_case(class))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 8 个类名全部要认出来。
    ///
    /// 逐个列出而不是循环 —— 循环时如果常量表本身写错了，
    /// 测试会跟着一起错（自证）。逐个硬编码才能发现常量表的错。
    #[test]
    fn all_eight_shell_classes_are_recognised() {
        assert!(is_shell_window_class("Progman"));
        assert!(is_shell_window_class("WorkerW"));
        assert!(is_shell_window_class("Shell_TrayWnd"));
        assert!(is_shell_window_class("Shell_SecondaryTrayWnd"));
        assert!(is_shell_window_class("TopLevelWindowForOverflowXamlIsland"));
        assert!(is_shell_window_class("SystemTray_Main"));
        assert!(is_shell_window_class("XamlExplorerHostIslandWindow_WASDK"));
        assert!(is_shell_window_class("ForegroundStaging"));
    }

    /// 常量表恰好 8 项 —— 防止增删时忘了同步文档。
    #[test]
    fn class_list_has_exactly_eight_entries() {
        assert_eq!(
            SHELL_WINDOW_CLASSES.len(),
            8,
            "AHK ShellWindowClasses 是 8 项"
        );
    }

    /// 普通应用窗口不是 shell 窗口。
    #[test]
    fn ordinary_windows_are_not_shell() {
        assert!(!is_shell_window_class("CabinetWClass")); // 文件资源管理器
        assert!(!is_shell_window_class("Chrome_WidgetWin_1"));
        assert!(!is_shell_window_class("Notepad"));
        assert!(!is_shell_window_class("FLUTTER_RUNNER_WIN32_WINDOW"));
    }

    /// 🔴 空类名不是 shell 窗口。
    ///
    /// 取不到类名时 `GetClassNameW` 返回 0，字符串为空。
    /// 如果把空串判成 shell 窗口，所有取不到类名的窗口都会被误排除 ——
    /// 那是「全都不能操作」，比漏排更糟。
    #[test]
    fn empty_class_is_not_shell() {
        assert!(!is_shell_window_class(""));
    }

    /// 大小写不敏感。
    #[test]
    fn comparison_is_case_insensitive() {
        assert!(is_shell_window_class("shell_traywnd"));
        assert!(is_shell_window_class("PROGMAN"));
        assert!(is_shell_window_class("foregroundstaging"));
    }

    /// 前缀相似但不是全等的类名**不能**被误判。
    ///
    /// `Shell_TrayWnd` 与 `Shell_SecondaryTrayWnd` 互为前缀/后缀关系，
    /// 用 `starts_with`/`contains` 实现会串味。这条锁死「全等匹配」。
    #[test]
    fn prefix_similarity_does_not_cause_false_positive() {
        assert!(!is_shell_window_class("Shell_TrayWnd_Extra"));
        assert!(!is_shell_window_class("MyShell_TrayWnd"));
        assert!(!is_shell_window_class("WorkerW_Child"));
    }
}
