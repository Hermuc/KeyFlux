//! 中文文案表（沿用旧版 `Resources/i18n.json` 的键与格式，**仅支持中文**）。
//!
//! 契约：
//! * 表结构：`{ "<key>": { "zh": "...", "en": "..." } }`，键为字符串（数字键 + 5 个非数字键
//!   `301err` / `301hint` / `1102_deleted` / `1103_only` / `1104_any`）；
//! * `t(key)`：空 key → `""`；剥掉 `label:` 前缀；取 `zh`，缺失时回退 `en`（如 62-70 按键名），
//!   仍为空则**原样返回 key**；
//! * `t_fmt(key, args)`：占位符 `{0}` `{1}`…；**占位符不匹配不抛异常**，回退未填充模板；
//! * 面板与后端固定中文，不提供切换语言入口。
//!
//! 与旧版差异：旧版因 Avalonia `AssetLoader` 的限制必须做成**松散资源**（运行期探测路径）；
//! Rust 侧改用 `include_str!` **编译期内嵌**，既免路径探测，也让守卫测试可直接对账。
//!
//! ⚠️ 键数单一真源 = 下方 `key_count_matches_contract` 断言（改表必须同步它）。

use serde::Deserialize;
use std::collections::HashMap;
use std::sync::OnceLock;

/// 编译期内嵌的中文文案表（唯一真源：`resources/i18n.json`）。
const I18N_JSON: &str = include_str!("../../resources/i18n.json");

/// 一条文案（任一侧可为 `null`，旧版模型即 `(string? Zh, string? En)`）。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct I18nEntry {
    #[serde(default)]
    pub zh: Option<String>,
    #[serde(default)]
    pub en: Option<String>,
}

fn table() -> &'static HashMap<String, I18nEntry> {
    static TABLE: OnceLock<HashMap<String, I18nEntry>> = OnceLock::new();
    TABLE.get_or_init(|| {
        serde_json::from_str(I18N_JSON).expect("resources/i18n.json must be valid UTF-8 JSON")
    })
}

/// 已加载的文案键数量（供守卫测试对账，不参与 UI 逻辑）。
pub fn key_count() -> usize {
    table().len()
}

/// 翻译（仅中文）。`zh` 缺失时回退 `en`（如 62-70 按键名），仍查不到则原样返回 key。
pub fn t(key: &str) -> String {
    if key.is_empty() {
        return String::new();
    }
    let k = key.strip_prefix("label:").unwrap_or(key);
    if let Some(entry) = table().get(k) {
        if let Some(text) = entry.zh.as_deref().filter(|s| !s.is_empty()) {
            return text.to_string();
        }
        if let Some(text) = entry.en.as_deref().filter(|s| !s.is_empty()) {
            return text.to_string();
        }
    }
    k.to_string()
}

/// 翻译 + 占位符填充（`{0}` `{1}`…）。占位符缺失或数量不匹配时**不抛异常**，
/// 返回未填充的模板 —— 旧版用 `catch (FormatException) return template`，此处天然无异常。
pub fn t_fmt(key: &str, args: &[&str]) -> String {
    let template = t(key);
    if args.is_empty() {
        return template;
    }
    let mut out = template;
    for (index, arg) in args.iter().enumerate() {
        out = out.replace(&format!("{{{index}}}"), arg);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 守卫：文案键数与真源一致（变更文案表必须同步此断言，并在注释里写明缘由）。
    #[test]
    fn key_count_matches_contract() {
        // 2026-10-08 实测：389 + 报告 #14 新增 3 键（2600「引擎日志」/ 2601「查看」/
        // 2602「未找到引擎日志：{0}」）= 392。此前 2026-10-02 为 389（较 401 删
        // QuickSwitch 专用对话框文案 2408-2415（P6 退役零引用）+ 2596（30d46a4 定版后失去消费方）；
        // 选项页「亚克力毛玻璃效果」标签 + 其偏好保存失败提示）。
        // 2026-12-13：删 1 键（1063「快捷键」）⇒ 407；同日待办 4 加 2 键
        // （2626 删除分组确认 / 2627 预定义类型不可删除）⇒ 409；
        // 同日自查补 2628「确定」⇒ 410（610 是「保存」，曾被误用作删除确认框的主按钮）。
        // 同日补 2629「模式」/「Modes」（侧栏「模式」分组父项标题）⇒ 411；
        // 同日再补 2630「新增模式」/2631「新模式」/2632「有未保存的新增模式」⇒ 414。
        // 同日补 2633「删除模式」（模式子项右键菜单）⇒ 415。
        // 2026-12-14：补 2634「搜索插件（名称或描述）」（插件页搜索框，对齐
        // Flow Launcher 的插件过滤）⇒ 416。
        // 2026-12-15：选项页移除「命令框字体」卡片，删 14 键
        // （2503-2509/2511/2516/2526/2549/2582/2591/2592）⇒ 402。
        // 同日：侧栏「模式」分组改名「键盘模式」并新增「鼠标模式」分组，补 2635 ⇒ 403。
        // 2026-12-16：彻底移除「路径变量」功能，删 6 键
        // （907/909/910/911/912/933）⇒ 397。
        // 同日：清理选项页遗留孤键 24 个
        // （501/502/504、602-604、901、2588-2590、2610-2623）⇒ 373。
        // 2026-12-18：补 2636「命令」/「Command」（中文界面的 Command 方案显示名）⇒ 374。
        // 2026-12-19：补 2637「界面主题」/2638「浅色」/2639「深色」/2640「跟随系统」⇒ 378；
        // 同日 2594 泛化为「界面偏好设置无法保存」（ui-prefs 的 themeMode）。
        // 同日删 781「切换语言」（选项页语言行移除，面板仅中文）⇒ 377。
        // 2026-12-20：移除亚克力毛玻璃开关，删 2593 ⇒ 376。
        // 2026-12-21：补 2641「删除这个模式？」/ 2642 模式删除确认正文（侧栏右键删除确认框）⇒ 378。
        // 2026-12-22：补 2643-2645（B 站视频打开方式策略）⇒ 381。
        // 2027-01-02：移除 B 站链接协议关联，删 2646-2651 ⇒ 381。
        // 2027-01-02：模式名称行内编辑，补 2652-2653（名称重复弹窗）⇒ 383。
        // 2027-01-02：选中动作页删除副标题与顶部提示条，删 960 ⇒ 382。
        // 2027-01-02：彻底移除 hideMatrix 选项，删 902 ⇒ 381。
        // 2027-01-02：清理零消费控件，删 711/2401/21/2567 ⇒ 377。
        assert_eq!(key_count(), 377, "i18n 键数变化时必须同步本断言");
    }

    #[test]
    fn non_numeric_keys_exist() {
        for k in ["301err", "301hint", "1102_deleted", "1103_only", "1104_any"] {
            assert!(table().contains_key(k), "缺少非数字键 {k}");
        }
    }

    #[test]
    fn empty_key_returns_empty() {
        assert_eq!(t(""), "");
    }

    #[test]
    fn missing_key_returns_key_itself() {
        assert_eq!(t("no-such-key-xyz"), "no-such-key-xyz");
    }

    #[test]
    fn label_prefix_is_stripped() {
        assert_eq!(t("label:1"), t("1"));
    }

    #[test]
    fn texts_are_chinese_with_english_fallback() {
        assert_eq!(t("1"), "关闭窗口");
        assert_eq!(t("62"), "Esc", "zh 缺失的按键名回退 en");
    }

    #[test]
    fn fill_placeholders_and_keep_template_on_mismatch() {
        assert_eq!(t_fmt("1", &[]), t("1"), "无参数时返回模板");
        let out = t_fmt("1", &["x"]);
        assert!(!out.is_empty());
        assert_eq!(out, t("1"), "模板无占位符时保持原样，不抛异常");
    }
}
