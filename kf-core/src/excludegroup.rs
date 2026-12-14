//! 「按窗口组禁用整个 KeyFlux」（HK-06）。
//!
//! # 对应 AHK
//!
//! `KeyFlux.ahk:145`：
//! ```ahk
//! KeymapManager.GlobalKeymap.DisabledAt := "ahk_group MY_WINDOW_GROUP__1"
//! ```
//!
//! `KeymapManager.ahk:27-32` 把它变成 `conditionType := 3`，
//! 而 `conditionType 3` 的语义是（`KeymapManager.ahk:188`）：
//! ```ahk
//! 3, winTitle => !WinActive(winTitle)
//! ```
//! 注意那个**取反**：条件为「当前窗口**不**属于该组」时才启用热键。
//! 于是整句读作「焦点在 Exclude 组里时，引导键全部失效」——
//! 这正是「KeyFlux 在这些程序里被禁用」。
//!
//! # 生产配置实测
//!
//! `options.windowGroups` 有 4 个组，其中 `id == -1` 名为 `🚫 Exclude`：
//! ```text
//! Stardew Valley ahk_class SDL_app
//! ahk_exe Rune Factory 3 Special.exe
//! ```
//! 两个都是游戏 —— 游戏里全局热键会干扰操作，所以要禁用。
//!
//! 另有一个 `id == 1` 的 `🌐 Web Browser` 组（chrome/msedge/firefox），
//! 它**没有**被 `DisabledAt` 引用（AHK 生成的是 `MY_WINDOW_GROUP__1` 双下划线，
//! 对应 `id=-1`；`MY_WINDOW_GROUP_1` 单下划线才是浏览器组）。
//! 这个区别很容易看错，所以只取 `id == -1`，不按名字或顺序猜。
//!
//! # 为什么判定要缓存
//!
//! 判定发生在**钩子回调**里。`GetForegroundWindow` + `GetWindowTextW` +
//! `GetClassNameW` + 取进程名是 4 次系统调用，在每次按键的钩子回调里做
//! 有 `LowLevelHooksTimeout`（约 300ms）风险 —— 超时会被系统卸载钩子。
//!
//! 所以本模块只提供**纯逻辑**（给定 `WindowInfo` 判断是否排除），
//! 由 `kf-engine` 在钩子线程外定时采集窗口信息、缓存结果。

use crate::config::legacy::WindowGroup;
use crate::config::migrate::WinMatch;
use crate::winaction::WindowInfo;

/// 排除组的 `id`（`options.windowGroups` 里 `id == -1` 的那一个）。
///
/// 不按名字匹配（名字是可改的显示文本），也不按顺序（顺序会变）。
pub const EXCLUDE_GROUP_ID: i32 = -1;

/// 一组「命中就禁用 KeyFlux」的窗口规则。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExcludeGroup {
    /// 规则列表（多行 `value` 逐行解析而来）。
    rules: Vec<WinMatch>,
}

impl ExcludeGroup {
    /// 从配置的窗口组列表里取出排除组。
    ///
    /// 找不到 `id == -1` 的组、或该组 `value` 为空 ⇒ 返回空组
    /// （`is_excluded` 恒为 false，等于「不禁用」）。
    pub fn from_window_groups(groups: &[WindowGroup]) -> Self {
        let Some(g) = groups.iter().find(|g| g.id == EXCLUDE_GROUP_ID) else {
            return Self::default();
        };
        let Some(value) = &g.value else {
            return Self::default();
        };
        Self::from_multiline(value)
    }

    /// 从多行文本构造（每行一条规则）。
    ///
    /// 空行跳过；`WinMatch::parse` 本身容错（生产配置里有
    /// `酷安 ahk_exe` 这类前缀无值的脏数据），所以这里不再做额外校验。
    pub fn from_multiline(value: &str) -> Self {
        let rules: Vec<WinMatch> = value
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .map(WinMatch::parse)
            .collect();
        Self { rules }
    }

    /// 规则条数（供日志与测试）。
    pub fn len(&self) -> usize {
        self.rules.len()
    }

    /// 是否没有任何规则（= 不禁用任何窗口）。
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// 给定前台窗口，是否应当禁用 KeyFlux。
    ///
    /// 任一规则命中即禁用（组内是 OR）。
    ///
    /// 🔴 空组恒返回 `false`：没配置排除组时不能把整个 KeyFlux 关掉。
    /// 这是最容易写反的地方 —— AHK 的 `!WinActive(...)` 取反是针对
    /// 「条件成立才启用」的框架语义，而本函数直接表达「是否禁用」，
    /// 不需要再取反。
    pub fn is_excluded(&self, w: &WindowInfo) -> bool {
        self.rules.iter().any(|r| r.matches(w))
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

    /// 生产配置的实际内容：两个游戏。
    fn production_group() -> ExcludeGroup {
        ExcludeGroup::from_multiline(
            "Stardew Valley ahk_class SDL_app\nahk_exe Rune Factory 3 Special.exe",
        )
    }

    /// 生产配置里的两个游戏都应被排除。
    #[test]
    fn production_exclude_group_matches_both_games() {
        let g = production_group();
        assert_eq!(g.len(), 2, "生产配置里 Exclude 组有两条规则");

        // 星露谷：标题子串 + 类名
        assert!(g.is_excluded(&win("Stardew Valley", "SDL_app", "Stardew Valley.exe")));
        // 符文工房：进程名
        assert!(g.is_excluded(&win(
            "Rune Factory 3 Special",
            "UnityWndClass",
            "Rune Factory 3 Special.exe"
        )));
    }

    /// 不在排除组里的窗口不应被禁用 —— 这是最要紧的一条。
    ///
    /// 如果这里写反（把「不匹配」当成「排除」），用户在所有程序里都会失去热键，
    /// 那是灾难性的。
    #[test]
    fn ordinary_windows_are_not_excluded() {
        let g = production_group();
        assert!(!g.is_excluded(&win("记事本", "Notepad", "notepad.exe")));
        assert!(!g.is_excluded(&win("Chrome", "Chrome_WidgetWin_1", "chrome.exe")));
        // 标题含关键词但类名/进程不符 —— 星露谷规则要求**两者都**匹配
        assert!(
            !g.is_excluded(&win("Stardew Valley", "NotSDL", "other.exe")),
            "title 与 class 是 AND 关系"
        );
    }

    /// 空组不禁用任何窗口。
    ///
    /// 没配置排除组时把 KeyFlux 整体关掉是灾难性 bug。
    #[test]
    fn empty_group_excludes_nothing() {
        let g = ExcludeGroup::default();
        assert!(g.is_empty());
        assert_eq!(g.len(), 0);
        assert!(!g.is_excluded(&win("任意", "任意", "任意.exe")));
    }

    /// 只取 `id == -1` 的组，不按名字或顺序猜。
    ///
    /// 生产配置有 4 个组（Exclude / Global / Web Browser / File Explorer），
    /// 其中 Web Browser 组**没有**被 AHK 的 DisabledAt 引用。
    /// 如果这里误取了浏览器组，用户在浏览器里就失去热键了。
    #[test]
    fn picks_the_exclude_group_by_id_not_by_name_or_position() {
        use crate::config::legacy::WindowGroup;
        let groups = vec![
            WindowGroup {
                id: 0,
                name: "🌎 Global".into(),
                value: None,
            },
            WindowGroup {
                id: 1,
                name: "🌐 Web Browser".into(),
                value: Some("ahk_exe chrome.exe\nahk_exe msedge.exe".into()),
            },
            WindowGroup {
                id: -1,
                name: "🚫 Exclude".into(),
                value: Some("ahk_exe game.exe".into()),
            },
        ];
        let g = ExcludeGroup::from_window_groups(&groups);
        assert_eq!(g.len(), 1, "只应取到 Exclude 组的一条规则");
        assert!(g.is_excluded(&win("游戏", "X", "game.exe")));
        assert!(
            !g.is_excluded(&win("浏览器", "X", "chrome.exe")),
            "浏览器组没有被 DisabledAt 引用，不该排除"
        );
    }

    /// 配置里没有 `id == -1` 的组时返回空组（不禁用）。
    #[test]
    fn missing_exclude_group_yields_empty() {
        use crate::config::legacy::WindowGroup;
        let groups = vec![WindowGroup {
            id: 1,
            name: "🌐 Web Browser".into(),
            value: Some("ahk_exe chrome.exe".into()),
        }];
        let g = ExcludeGroup::from_window_groups(&groups);
        assert!(g.is_empty());
        assert!(!g.is_excluded(&win("Chrome", "X", "chrome.exe")));
    }

    /// `value` 为 None 时返回空组。
    #[test]
    fn exclude_group_without_value_yields_empty() {
        use crate::config::legacy::WindowGroup;
        let groups = vec![WindowGroup {
            id: -1,
            name: "🚫 Exclude".into(),
            value: None,
        }];
        let g = ExcludeGroup::from_window_groups(&groups);
        assert!(g.is_empty());
    }

    /// 多行里的空行与前后空格要被忽略，不能产生「空匹配」规则。
    ///
    /// 空匹配的 `WinMatch` 会匹配**所有**窗口 —— 若被当成规则，
    /// 整个 KeyFlux 就永远禁用了。
    #[test]
    fn blank_lines_do_not_become_match_all_rules() {
        let g = ExcludeGroup::from_multiline("\n  ahk_exe a.exe  \n\n\n");
        assert_eq!(g.len(), 1, "空行应被跳过");
        assert!(!g.is_excluded(&win("b", "B", "b.exe")));
        assert!(g.is_excluded(&win("a", "A", "a.exe")));
    }
}
