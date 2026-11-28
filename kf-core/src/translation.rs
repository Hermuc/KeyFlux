//! 界面文案多语言（中文/英文）。
//!
//! 对应 `bin/lib/core/translation.ahk`（103 行）。
//!
//! # 结构
//!
//! AHK 侧是「英文基类 + 中文子类覆写」的继承结构。Rust 侧改成一张表：
//!
//! ```text
//! 键 ──> (英文, 中文)
//! ```
//!
//! 理由：继承让「哪个键有中文翻译」变成隐式知识 —— 看基类不知道子类漏了哪个。
//! 一张表则让缺失在编译期就是错误（元组必须两个都填）。
//!
//! # 语言判定
//!
//! AHK 用 `A_Language`（区域标识十六进制串）查表，**8 个中文系区域**都算中文：
//!
//! | 标识 | 地区 |
//! |---|---|
//! | `7804` | zh（未指定） |
//! | `0004` | 简体 |
//! | `0804` | 简体（中国） |
//! | `1004` | 简体（新加坡） |
//! | `7C04` | 繁体 |
//! | `0C04` | 繁体（香港） |
//! | `1404` | 繁体（澳门） |
//! | `0404` | 繁体（台湾） |
//!
//! 🔴 **漏掉任何一个，对应地区的用户就会看到英文界面**，而且不会报错。
//! 所以 [`is_chinese_lang_id`] 有 8 个独立断言。
//!
//! # 单例语义
//!
//! AHK 的 `Translation()` 用 `static` 缓存，**首次调用后固定，不随运行中变化**。
//! 用户中途切换系统语言不会让界面语言跟着变（要重启）。这是有意的 —— 见
//! [`Translation::for_language`]。

/// 系统区域标识（`A_Language` 的十六进制串）。
///
/// 用 `&'static str` 而不是整数：AHK 侧的标识是字符串，保持可比对性，
/// 避免「`0x0804` 还是 `0x804`」这类大小写/补零歧义。
pub type LangId = &'static str;

/// 8 个中文系区域标识（顺序与 `translation.ahk:92-101` 一致）。
pub const CHINESE_LANG_IDS: [LangId; 8] = [
    "7804", // zh
    "0004", // zh-Hans
    "0804", // zh-CN
    "1004", // zh-SG
    "7C04", // zh-Hant
    "0C04", // zh-HK
    "1404", // zh-MO
    "0404", // zh-TW
];

/// 该区域标识是否属于中文系。
///
/// 大小写不敏感：Windows 返回的 `A_Language` 是大写十六进制，但配置/测试里
/// 常写成小写。AHK 的 `Map` 查找是**大小写不敏感**的，所以这里也要一致 ——
/// 否则 `"0804"` 能匹配而 `"0804"` 的小写形式不能，两端行为分歧。
pub fn is_chinese_lang_id(id: &str) -> bool {
    CHINESE_LANG_IDS.iter().any(|c| c.eq_ignore_ascii_case(id))
}

/// 界面语言。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    /// 英文（基类，也是所有非中文区域的默认）。
    English,
    /// 中文。
    Chinese,
}

/// 一条文案：(英文, 中文)。
type Entry = (&'static str, &'static str);

/// 全部文案。
///
/// 🔴 **顺序无关**，但键必须唯一 —— 有测试断言。
/// 加新文案时只需在这里加一行，两语同时补齐（元组强制）。
const STRINGS: &[(&str, Entry)] = &[
    ("keyflux_on", ("🚀  KeyFlux: On  ", "🚀  恢复 KeyFlux  ")),
    ("keyflux_off", ("⏸️  KeyFlux: Off  ", "⏸️  暂停 KeyFlux  ")),
    ("menu_pause", ("Pause", "暂停")),
    ("menu_exit", ("Exit", "退出")),
    ("menu_reload", ("Reload", "重启程序")),
    ("menu_settings", ("Settings", "打开设置")),
    ("menu_window_spy", ("Window Spy", "查看窗口标识符")),
    (
        "no_items_selected",
        ("no items selected", "没有选中的文本或文件"),
    ),
    (
        "no_matching_type",
        ("no matching type for the selection", "未识别的类型"),
    ),
    ("always_on_top_on", ("Always-on-top: On", "置顶当前窗口")),
    ("always_on_top_off", ("Always-on-top: Off", "取消置顶")),
    ("copy_failed", (" Copy: fail ", "复制失败")),
    ("copy_ok", (" Copy: ok ", "复制成功")),
    ("mute_on", ("Mute: On", "静音当前应用")),
    ("mute_off", ("Mute: Off", "取消静音")),
    ("mute_falied", ("Cannot mute this app", "无法静音此应用")),
    (
        "app_running_in_background",
        (
            "App is running in background, click the tray icon to show it",
            "程序在后台运行，请点击托盘图标唤出",
        ),
    ),
    (
        "magnet_no_handler",
        (
            "No handler registered for magnet: links. Install a BT client first",
            "未检测到磁力链接的默认下载程序 (magnet: 协议未关联), 请先安装 BT 下载工具",
        ),
    ),
    (
        "registry_open_failed",
        (
            "Cannot locate the registry key",
            "无法定位注册表路径, 请检查选中内容是否为注册表键路径",
        ),
    ),
    // ── QuickSwitch 相对时间（FolderRanker 消费）
    ("qs_time_just_now", ("just now", "刚刚")),
    ("qs_time_min_ago", ("{1} min ago", "{1} 分钟前")),
    ("qs_time_hour_ago", ("{1} h ago", "{1} 小时前")),
    ("qs_time_yesterday", ("yesterday", "昨天")),
    // ── QuickSwitch 浮层 / Tip（QuickSwitchUI / QuickSwitch 消费）
    (
        "qs_overlay_recent_title",
        ("📂 Recent folders", "📂 最近文件夹"),
    ),
    ("qs_overlay_history_title", ("🕘 History", "🕘 历史文件夹")),
    ("qs_empty", ("No recent folders", "暂无最近文件夹")),
    (
        "qs_empty_hint",
        (
            "Browse some folders in File Explorer, then they will show up here",
            "在资源管理器中浏览一些文件夹后, 这里会出现推荐",
        ),
    ),
    (
        "qs_cancel_jump",
        (
            "Folder no longer exists, jump cancelled",
            "文件夹不存在, 已取消跳转",
        ),
    ),
];

/// 已确定的界面语言。
///
/// 对应 AHK 的 `Translation()` 单例：**构造时确定，之后不变**。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Translation {
    lang: Lang,
}

impl Translation {
    /// 按区域标识构造。
    ///
    /// 🔴 一旦构造，语言**不再变化** —— 对应 AHK 的 `static` 缓存语义。
    /// 用户中途切换系统语言不会让界面跟着变（要重启），这是有意的：
    /// 文案在运行中被换掉会让已经显示的文字和新文字混在一起。
    pub fn for_language(lang_id: &str) -> Self {
        Self {
            lang: if is_chinese_lang_id(lang_id) {
                Lang::Chinese
            } else {
                Lang::English
            },
        }
    }

    /// 显式指定语言（测试与「用户强制选语言」用）。
    pub fn with_lang(lang: Lang) -> Self {
        Self { lang }
    }

    pub fn lang(&self) -> Lang {
        self.lang
    }

    /// 取文案。
    ///
    /// # 未知键
    ///
    /// 返回 `None`，**不返回空串** —— 空串会让界面出现一处空白，
    /// 而 `None` 让调用方能在开发期就发现（测试里 unwrap 会炸）。
    pub fn get(&self, key: &str) -> Option<&'static str> {
        STRINGS
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, e)| match self.lang {
                Lang::English => e.0,
                Lang::Chinese => e.1,
            })
    }

    /// 取文案并替换 `{1}` 占位符。
    ///
    /// QuickSwitch 的相对时间文案用 `{1}`（`qs_time_min_ago` = `"{1} 分钟前"`）。
    /// 未知键返回 `None`。
    pub fn get_with(&self, key: &str, arg: &str) -> Option<String> {
        self.get(key).map(|s| s.replace("{1}", arg))
    }

    /// 全部键名（供完整性测试与 UI 生成）。
    pub fn keys() -> impl Iterator<Item = &'static str> {
        STRINGS.iter().map(|(k, _)| *k)
    }

    /// 文案条目数。
    pub fn len() -> usize {
        STRINGS.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn all_eight_chinese_lang_ids_are_recognised() {
        // 🔴 漏一个，对应地区用户就看到英文界面，且不会报错
        for id in CHINESE_LANG_IDS {
            assert!(is_chinese_lang_id(id), "{id} 应判为中文");
        }
        assert_eq!(CHINESE_LANG_IDS.len(), 8);
    }

    #[test]
    fn non_chinese_ids_are_english() {
        for id in ["0409", "0411", "0407", "0000", ""] {
            assert!(!is_chinese_lang_id(id), "{id} 不该判为中文");
        }
    }

    #[test]
    fn lang_id_matching_is_case_insensitive() {
        // AHK 的 Map 查找大小写不敏感，Rust 侧必须一致，否则两端行为分歧
        assert!(is_chinese_lang_id("0804"));
        assert!(is_chinese_lang_id("7c04"), "小写必须也能匹配");
        assert!(is_chinese_lang_id("0c04"));
    }

    #[test]
    fn every_key_is_unique() {
        // 重复键会让后加的静默遮蔽先加的
        let mut seen = BTreeSet::new();
        for (k, _) in STRINGS {
            assert!(seen.insert(*k), "重复的键: {k}");
        }
    }

    #[test]
    fn every_entry_has_both_languages_non_empty() {
        // 元组强制两个都填，但仍可能填空串
        for (k, (en, zh)) in STRINGS {
            assert!(!en.is_empty(), "{k} 的英文为空");
            assert!(!zh.is_empty(), "{k} 的中文为空");
        }
    }

    /// AHK `DefaultTranslation` 的字段名（`translation.ahk:8-41` 逐行核对）。
    ///
    /// 🔴 这份清单是**从 AHK 文件数出来的**，不是从 Rust 侧反推的。
    ///    第一版我把数量记成 25（数错了），测试立刻失败：实际 28。
    ///    所以这里同时断言数量**和**每个名字，避免「数量对了但漏一个、多一个」。
    const AHK_KEYS: [&str; 28] = [
        "keyflux_on",
        "keyflux_off",
        "menu_pause",
        "menu_exit",
        "menu_reload",
        "menu_settings",
        "menu_window_spy",
        "no_items_selected",
        "no_matching_type",
        "always_on_top_on",
        "always_on_top_off",
        "copy_failed",
        "copy_ok",
        "mute_on",
        "mute_off",
        "mute_falied",
        "app_running_in_background",
        "magnet_no_handler",
        "registry_open_failed",
        "qs_time_just_now",
        "qs_time_min_ago",
        "qs_time_hour_ago",
        "qs_time_yesterday",
        "qs_overlay_recent_title",
        "qs_overlay_history_title",
        "qs_empty",
        "qs_empty_hint",
        "qs_cancel_jump",
    ];

    #[test]
    fn translation_count_matches_ahk() {
        assert_eq!(Translation::len(), AHK_KEYS.len());
    }

    #[test]
    fn every_ahk_key_exists_in_rust() {
        // 🔴 数量相同不代表集合相同：漏一个多一个也会相等
        let rust: BTreeSet<&str> = Translation::keys().collect();
        for k in AHK_KEYS {
            assert!(rust.contains(k), "AHK 有 {k}，Rust 缺");
        }
    }

    #[test]
    fn rust_has_no_extra_keys() {
        let ahk: BTreeSet<&str> = AHK_KEYS.into_iter().collect();
        for k in Translation::keys() {
            assert!(ahk.contains(k), "Rust 有 {k}，AHK 没有");
        }
    }

    #[test]
    fn english_lookup_works() {
        let t = Translation::for_language("0409");
        assert_eq!(t.lang(), Lang::English);
        assert_eq!(t.get("menu_pause"), Some("Pause"));
    }

    #[test]
    fn chinese_lookup_works() {
        let t = Translation::for_language("0804");
        assert_eq!(t.lang(), Lang::Chinese);
        assert_eq!(t.get("menu_pause"), Some("暂停"));
    }

    #[test]
    fn every_key_resolves_in_both_languages() {
        // 遍历全部键，两种语言都必须取到值
        for lang in [Lang::English, Lang::Chinese] {
            let t = Translation::with_lang(lang);
            for k in Translation::keys() {
                assert!(t.get(k).is_some(), "{lang:?} 下取不到 {k}");
            }
        }
    }

    #[test]
    fn unknown_key_returns_none_not_empty_string() {
        let t = Translation::with_lang(Lang::Chinese);
        assert_eq!(t.get("no_such_key"), None);
    }

    #[test]
    fn placeholder_substitution_works() {
        let t = Translation::with_lang(Lang::Chinese);
        assert_eq!(
            t.get_with("qs_time_min_ago", "5").as_deref(),
            Some("5 分钟前")
        );
        let e = Translation::with_lang(Lang::English);
        assert_eq!(
            e.get_with("qs_time_hour_ago", "3").as_deref(),
            Some("3 h ago")
        );
    }

    #[test]
    fn placeholder_key_without_placeholder_is_unchanged() {
        // get_with 对没有 {1} 的键应原样返回
        let t = Translation::with_lang(Lang::Chinese);
        assert_eq!(t.get_with("menu_exit", "x").as_deref(), Some("退出"));
    }

    #[test]
    fn traditional_chinese_also_gets_chinese_ui() {
        // 繁体地区用中文文案（AHK 也是这么做的 —— 没有单独繁体表）
        for id in ["7C04", "0C04", "1404", "0404"] {
            let t = Translation::for_language(id);
            assert_eq!(t.lang(), Lang::Chinese, "{id} 应得到中文");
        }
    }

    #[test]
    fn language_is_fixed_after_construction() {
        // 单例语义：构造后不变（结构体没有 setter，编译期保证）
        let t = Translation::for_language("0804");
        assert_eq!(t.lang(), Lang::Chinese);
        assert_eq!(t.lang(), Lang::Chinese, "反复读必须一致");
    }

    #[test]
    fn emoji_prefixes_are_preserved() {
        // 托盘图标文案带 emoji 与尾部空格，逐字节保留
        let t = Translation::with_lang(Lang::English);
        assert_eq!(t.get("keyflux_on"), Some("🚀  KeyFlux: On  "));
        let c = Translation::with_lang(Lang::Chinese);
        assert_eq!(c.get("keyflux_on"), Some("🚀  恢复 KeyFlux  "));
    }
}
