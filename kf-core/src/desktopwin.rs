//! 桌面窗口判定（HK-13）。
//!
//! # 对应 AHK `WindowUtils.ahk:196-198, 261-262`
//!
//! ```ahk
//! IsDesktop() {
//!   return WinActive("Program Manager ahk_class Progman") || WinActive("ahk_class WorkerW")
//! }
//!
//! NotActiveWin() {
//!   return IsDesktop() || not WinExist("A")
//! }
//! ```
//!
//! # 为什么窗口动作要跳过桌面
//!
//! 焦点在桌面时按「最小化窗口」没有意义 —— 桌面不是可最小化的窗口，
//! 而 `ShowWindow(SW_MINIMIZE)` 对 `Progman` 会产生不可预期的结果
//! （实测把桌面图标搞乱）。AHK 的做法是**直接静默返回**，
//! 这里保持一致。
//!
//! # 两个类名都要认
//!
//! | 类名 | 何时出现 |
//! |---|---|
//! | `Progman` | 传统桌面（壁纸由 explorer 直接绘制） |
//! | `WorkerW` | 启用「幻灯片壁纸」或第三方壁纸软件（Wallpaper Engine 等）时，
//!   壁纸被移到独立的 `WorkerW` 窗口 |
//!
//! 只认 `Progman` 的话，装了 Wallpaper Engine 的用户点桌面时
//! `IsDesktop` 会返回 false —— 而那是最常见的桌面状态之一。

/// 桌面窗口的类名（全等匹配）。
///
/// 顺序无关，只用于 `contains` 判断。
pub const DESKTOP_CLASSES: [&str; 2] = ["Progman", "WorkerW"];

/// `Progman` 的标题（AHK `WinActive("Program Manager ahk_class Progman")`）。
///
/// 🔴 注意 AHK 那句是「标题 **+** 类名」的组合匹配，不是只匹配类名。
/// 但实践中 `Progman` 窗口的标题总是 `Program Manager`，
/// 所以标题条件基本恒真 —— 真正起作用的是类名。
/// 这里保留标题常量是为了在判定里体现原语义。
pub const PROGMAN_TITLE: &str = "Program Manager";

/// 给定窗口的类名与标题，是否属于桌面。
///
/// 语义照抄 `IsDesktop()`：
/// - `Progman`：要求标题含 `Program Manager`（AHK 标题是**子串**匹配）
/// - `WorkerW`：只要求类名（AHK `ahk_class WorkerW` 无标题条件）
///
/// # 为什么 `Progman` 也做标题检查
///
/// 严格说可以只比类名，但那样与原实现有偏差。保留标题条件的好处是：
/// 如果将来出现非桌面的 `Progman` 类窗口（理论上不该有），
/// 我们不会误判。代价是判定多一次子串比较，可忽略。
pub fn is_desktop(class: &str, title: &str) -> bool {
    if class.eq_ignore_ascii_case("Progman") {
        return title.contains(PROGMAN_TITLE);
    }
    if class.eq_ignore_ascii_case("WorkerW") {
        return true;
    }
    false
}

/// `NotActiveWin()`：桌面窗口，或**没有**活动窗口。
///
/// `has_active` 对应 AHK 的 `WinExist("A")`。
///
/// # 🔴 两个条件任一成立就返回 true
///
/// 第二个条件（没有活动窗口）不是冗余：切换虚拟桌面、锁屏解锁的瞬间
/// 可能出现 `GetForegroundWindow()` 返回 NULL 的短暂窗口期。
/// 此时窗口动作同样没有意义，应当跳过。
pub fn not_active_win(class: &str, title: &str, has_active: bool) -> bool {
    is_desktop(class, title) || !has_active
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 传统桌面：`Progman` + 标题 `Program Manager`。
    #[test]
    fn progman_is_desktop() {
        assert!(is_desktop("Progman", "Program Manager"));
    }

    /// 🔴 `Progman` 但标题不符 —— 不算桌面。
    ///
    /// AHK 是「标题 + 类名」组合匹配。如果只比类名，
    /// 这里会误判成桌面，导致该窗口上的所有窗口动作静默失效。
    #[test]
    fn progman_with_wrong_title_is_not_desktop() {
        assert!(!is_desktop("Progman", "某个普通窗口"));
    }

    /// 壁纸被移到 `WorkerW` 时仍是桌面（Wallpaper Engine 场景）。
    #[test]
    fn workerw_is_desktop_regardless_of_title() {
        assert!(is_desktop("WorkerW", ""));
        assert!(is_desktop("WorkerW", "任意标题"));
    }

    /// 普通窗口不是桌面。
    #[test]
    fn ordinary_window_is_not_desktop() {
        assert!(!is_desktop("CabinetWClass", "文件资源管理器"));
        assert!(!is_desktop("Chrome_WidgetWin_1", "Chrome"));
        assert!(!is_desktop("Notepad", "记事本"));
    }

    /// 类名比较不区分大小写（Win32 类名本质大小写敏感，
    /// 但 AHK 的 `ahk_class` 默认不区分，照抄）。
    #[test]
    fn class_comparison_is_case_insensitive() {
        assert!(is_desktop("progman", "Program Manager"));
        assert!(is_desktop("WORKERW", ""));
    }

    /// 没有活动窗口时 `not_active_win` 为真 —— 即使不是桌面。
    #[test]
    fn missing_active_window_counts_as_not_active() {
        assert!(not_active_win("Chrome_WidgetWin_1", "Chrome", false));
    }

    /// 普通窗口 + 有活动窗口 ⇒ 可以执行窗口动作。
    #[test]
    fn normal_window_with_active_allows_action() {
        assert!(!not_active_win("Chrome_WidgetWin_1", "Chrome", true));
    }

    /// 桌面窗口即使有活动窗口也不算「可操作窗口」。
    #[test]
    fn desktop_is_never_operable() {
        assert!(not_active_win("Progman", "Program Manager", true));
        assert!(not_active_win("WorkerW", "", true));
    }
}
