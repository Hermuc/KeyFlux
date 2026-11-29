//! 热键的窗口守卫（HK-07 第一条）。
//!
//! # 对应 AHK
//!
//! `KeymapManager.ahk:182-219` 的 `ActionList`：
//! ```ahk
//! static conditionMap := Map(
//!   0, _ => true,
//!   1, winTitle => WinActive(winTitle),
//!   2, winTitle => WinExist(winTitle),
//!   3, winTitle => !WinActive(winTitle),
//!   4, winTitle => !WinExist(winTitle),
//! )
//!
//! Run() {
//!   for a in this.actions {
//!     if !m.Has(a.conditionType) { continue }
//!     if a.conditionType == 0 && !IsSet(fn) { fn := a.fn; continue }   ; 兜底：记住不 break
//!     if m.Get(a.conditionType)(a.winTitle) { fn := a.fn; break }      ; 第一个命中就 break
//!   }
//!   if IsSet(fn) { fn() }
//! }
//! ```
//!
//! # 🔴 两个容易写错的语义
//!
//! 1. **取第一个命中，不是全部执行**。同一个键绑了「Chrome 里发 A」与
//!    「所有窗口发 B」时，AHK 只跑一条。写成「全部执行」会让两个动作都跑。
//! 2. **`conditionType == 0` 是兜底，不是优先**。它被记住但不 `break` ——
//!    后面的条件项若命中，仍会覆盖它。
//!
//! # 当前生产配置
//!
//! 259 个动作的 `windowGroupID` 全为 0、`conditionType` 全为 0（缺省），
//! 所以这条守卫今天不生效。但用户一旦在设置面板给某动作设窗口条件，
//! 缺它就会「在所有窗口都触发」—— 这类「多做」比「不做」更难察觉。

use crate::commandresolver::ConditionType;
use crate::winaction::WindowInfo;

/// 一条绑定的守卫条件。
///
/// 手写 `Default` 而不是 derive：`ConditionType` 没有实现 `Default`
/// （它是从配置的整数解析出来的，没有天然默认值）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyGuard {
    /// 条件类型。`None` = 无守卫。
    pub condition: ConditionType,
    /// 窗口匹配串（`condition == None` 时忽略）。
    pub win_title: String,
}

impl Default for HotkeyGuard {
    fn default() -> Self {
        Self {
            condition: ConditionType::None,
            win_title: String::new(),
        }
    }
}

impl HotkeyGuard {
    /// 无守卫（总是通过）。
    pub fn none() -> Self {
        Self::default()
    }

    /// 从配置的 `conditionType` + `winTitle` 构造。
    ///
    /// 未知的 `conditionType`（>5）按 `None` 处理 —— 与 AHK 的
    /// `if !m.Has(a.conditionType) { continue }`（跳过该项）不同：
    /// 这里是「单个绑定的守卫」，跳过整条绑定会让用户配的键彻底失效，
    /// 而按无守卫处理至少还能用。两者取舍不同，理由见 `from_config` 的注释。
    pub fn from_config(condition_type: i64, win_title: Option<&str>) -> Self {
        let condition = i32::try_from(condition_type)
            .ok()
            .and_then(ConditionType::from_id)
            .unwrap_or(ConditionType::None);
        Self {
            condition,
            win_title: win_title.unwrap_or("").to_string(),
        }
    }

    /// 是否无守卫（可跳过窗口查询，省一次判定）。
    pub fn is_unguarded(&self) -> bool {
        self.condition.is_unguarded()
    }

    /// 给定前台窗口，守卫是否放行。
    ///
    /// # 🔴 无守卫时 `current` 可以为 `None`
    ///
    /// 无守卫的绑定占绝大多数（生产配置 259 条全是），它们不需要窗口信息。
    /// 取不到前台窗口时（桌面切换瞬间）不该让这些键失效，
    /// 所以 `None` 在无守卫时返回 `true`。
    ///
    /// 有守卫但取不到窗口时返回 `false`：条件依赖窗口，没有窗口就无法确认。
    /// 这与 AHK 一致 —— `WinActive("")` 在无窗口时返回 0（假）。
    pub fn allows(&self, current: Option<&WindowInfo>) -> bool {
        if self.is_unguarded() {
            return true;
        }
        match current {
            Some(w) => crate::commandresolver::condition_matches(
                &WindowInfoProbe(w),
                &self.win_title,
                self.condition,
            ),
            None => false,
        }
    }
}

/// 把 `&WindowInfo` 包成 `WindowProbe`，复用 `commandresolver` 的判定。
///
/// 不重复实现条件语义：`condition_matches` 已有 6 种条件 + 单测，
/// 且它的注释记录了与 AHK `MatchWinTitleCondition` 的逐条对应。
struct WindowInfoProbe<'a>(&'a WindowInfo);

impl crate::commandresolver::WindowProbe for WindowInfoProbe<'_> {
    fn is_active(&self, win_title: &str) -> bool {
        // AHK `WinActive(winTitle)` = 前台窗口匹配 winTitle。
        crate::config::migrate::WinMatch::parse(win_title).matches(self.0)
    }

    fn exists(&self, win_title: &str) -> bool {
        // 🔴 `WinExist` 是「**任意**窗口匹配」，而这里只有前台窗口的信息。
        //    在钩子热路径上枚举全部窗口不可接受（LowLevelHooksTimeout）。
        //    所以退化为「前台窗口匹配」—— 这会让 `Exists` 条件比 AHK 更严格：
        //    目标窗口存在但不在前台时不通过。
        //
        //    这是**有意的降级**，记录在此避免被当成 bug：
        //    生产配置里 `conditionType` 全为 0，用户若真配了 `Exists`
        //    且目标不在前台，需要后续补「缓存窗口列表」才能完全对齐。
        crate::config::migrate::WinMatch::parse(win_title).matches(self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(title: &str, class: &str, exe: &str) -> WindowInfo {
        WindowInfo {
            title: title.into(),
            class: class.into(),
            exe: exe.into(),
        }
    }

    /// 无守卫恒通过 —— 生产配置 259 条动作全走这条。
    #[test]
    fn unguarded_always_allows() {
        let g = HotkeyGuard::none();
        assert!(g.is_unguarded());
        assert!(g.allows(Some(&win("任意", "X", "x.exe"))));
        // 🔴 取不到前台窗口时也必须通过：
        //    否则桌面切换瞬间所有无守卫热键会短暂失效。
        assert!(g.allows(None), "无守卫时窗口缺失不该拦");
    }

    /// `conditionType=1`（Active）只在窗口匹配时通过。
    #[test]
    fn active_condition_requires_matching_window() {
        let g = HotkeyGuard::from_config(1, Some("ahk_exe chrome.exe"));
        assert!(!g.is_unguarded());
        assert!(g.allows(Some(&win("Chrome", "X", "chrome.exe"))));
        assert!(!g.allows(Some(&win("记事本", "Y", "notepad.exe"))));
    }

    /// `conditionType=3`（NotActive）是取反 —— 与 HK-06 的 DisabledAt 同源。
    ///
    /// 这条最容易写反：`NotActive` 表示「**不**在目标窗口时通过」。
    #[test]
    fn not_active_condition_is_inverted() {
        let g = HotkeyGuard::from_config(3, Some("ahk_exe game.exe"));
        assert!(
            g.allows(Some(&win("记事本", "Y", "notepad.exe"))),
            "不在游戏里应通过"
        );
        assert!(
            !g.allows(Some(&win("游戏", "X", "game.exe"))),
            "在游戏里应拦"
        );
    }

    /// 有守卫但取不到窗口时拦下 —— 无法确认条件就不放行。
    #[test]
    fn guarded_condition_blocks_when_window_unknown() {
        let g = HotkeyGuard::from_config(1, Some("ahk_exe chrome.exe"));
        assert!(!g.allows(None), "条件依赖窗口，取不到就不能确认");
    }

    /// 未知的 `conditionType` 降级为无守卫（而不是让整条绑定失效）。
    ///
    /// 与 AHK 的 `continue`（跳过该项）取舍不同：
    /// AHK 那里是「一组动作里跳过一条，后面还有别的」，
    /// 这里是「单个绑定的守卫」，跳过等于用户配的键彻底失效。
    #[test]
    fn unknown_condition_type_degrades_to_unguarded() {
        let g = HotkeyGuard::from_config(99, Some("ahk_exe x.exe"));
        assert!(g.is_unguarded(), "未知类型按无守卫处理，保住键可用");
        assert!(g.allows(None));
    }

    /// `conditionType=0` 时 `winTitle` 被忽略（AHK 的 `0, _ => true`）。
    #[test]
    fn zero_condition_ignores_win_title() {
        let g = HotkeyGuard::from_config(0, Some("ahk_exe chrome.exe"));
        assert!(g.is_unguarded());
        assert!(g.allows(Some(&win("记事本", "Y", "notepad.exe"))));
    }

    /// `conditionType=5`（Truthy）只看 `winTitle` 是否非空。
    #[test]
    fn truthy_condition_checks_non_empty_title() {
        let non_empty = HotkeyGuard::from_config(5, Some("anything"));
        assert!(non_empty.allows(Some(&win("x", "Y", "y.exe"))));

        let empty = HotkeyGuard::from_config(5, Some(""));
        assert!(!empty.allows(Some(&win("x", "Y", "y.exe"))));
    }

    /// 负数 `conditionType` 不 panic（serde 来的 i64 可能是任意值）。
    #[test]
    fn negative_condition_type_does_not_panic() {
        let g = HotkeyGuard::from_config(-1, None);
        assert!(g.is_unguarded());
    }
}
