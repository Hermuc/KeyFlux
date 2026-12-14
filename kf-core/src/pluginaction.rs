//! 插件动作 id 的命名空间。
//!
//! # 格式
//!
//! ```text
//! plugin:<plugin_id>:<action_id>
//! ```
//!
//! 例：`plugin:quick_switch:goto`
//!
//! # 为什么需要命名空间
//!
//! 热键动作 id 的现有格式是 `<模式名>:<键名>`（如 `CapsLock:*t`），
//! 缩写命令是 `Command:<命令>`。插件动作若直接叫 `goto`，
//! 会和 `CapsLock:goto` 这类键名混淆 —— 而且插件之间也会撞。
//!
//! 加 `plugin:` 前缀 + 插件 id 两级，冲突面降到零。
//!
//! # 为什么 `plugin_id` 与 `action_id` 不能含冒号
//!
//! 解析按第一个和第二个冒号切分。含冒号的 id 会被切错。
//! `plugin.json` 里的 id 与 `provides.actions[].id` 都是简单标识符
//! （实测：`quick_switch` / `goto` / `clear_history`），不受影响。

/// 插件动作 id 的前缀。
pub const PREFIX: &str = "plugin:";

/// 解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginActionId<'a> {
    /// 插件 id（`plugin.json` 的 `id` 字段）。
    pub plugin_id: &'a str,
    /// 动作 id（`provides.actions[].id`）。
    pub action_id: &'a str,
}

/// 是否是一个插件动作 id。
///
/// 调用方先用它分流，再调 [`parse`] —— 分开是为了让「不是插件动作」
/// 与「是插件动作但格式错」能区别对待。
pub fn is_plugin_action(action_id: &str) -> bool {
    action_id.starts_with(PREFIX)
}

/// 解析 `plugin:<plugin_id>:<action_id>`。
///
/// # 返回 `None` 的三种情况
///
/// | 输入 | 理由 |
/// |---|---|
/// | 没有 `plugin:` 前缀 | 不是插件动作，交给别的分支 |
/// | 缺第二段或第三段 | 格式不完整 |
/// | 任一段为空 | `plugin::goto` / `plugin:quick_switch:` 都是笔误 |
///
/// 🔴 不做「尽量猜」的容错：`plugin:goto` 到底指哪个插件？
///    猜错会调用到别的插件的同名动作 —— 比报错糟得多。
pub fn parse(action_id: &str) -> Option<PluginActionId<'_>> {
    let rest = action_id.strip_prefix(PREFIX)?;
    let (plugin_id, action) = rest.split_once(':')?;
    if plugin_id.is_empty() || action.is_empty() {
        return None;
    }
    // 动作 id 里不该再有冒号 —— 有就是格式错，不是合法的三段。
    if action.contains(':') {
        return None;
    }
    Some(PluginActionId {
        plugin_id,
        action_id: action,
    })
}

/// 拼出一个插件动作 id。
///
/// 与 [`parse`] 互逆；供日志与测试构造 id 用。
pub fn compose(plugin_id: &str, action_id: &str) -> String {
    format!("{PREFIX}{plugin_id}:{action_id}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_documented_form() {
        let p = parse("plugin:quick_switch:goto").expect("应能解析");
        assert_eq!(p.plugin_id, "quick_switch");
        assert_eq!(p.action_id, "goto");
    }

    #[test]
    fn compose_and_parse_round_trip() {
        let id = compose("quick_switch", "clear_history");
        assert_eq!(id, "plugin:quick_switch:clear_history");
        let p = parse(&id).unwrap();
        assert_eq!(p.plugin_id, "quick_switch");
        assert_eq!(p.action_id, "clear_history");
    }

    #[test]
    fn non_plugin_ids_are_rejected() {
        // 热键动作与缩写命令都不该被当成插件动作
        assert!(parse("CapsLock:*t").is_none());
        assert!(parse("Command:cw").is_none());
        assert!(parse("selected").is_none());
        assert!(!is_plugin_action("CapsLock:*t"));
    }

    /// 🔴 缺段必须拒绝，不能猜。
    ///
    /// `plugin:goto` 到底指哪个插件？猜错会调到别的插件的同名动作。
    #[test]
    fn incomplete_forms_are_rejected() {
        assert!(parse("plugin:goto").is_none(), "缺 action 段");
        assert!(parse("plugin:").is_none(), "两段都空");
        assert!(parse("plugin").is_none(), "只有前缀");
        assert!(parse("plugin::goto").is_none(), "plugin_id 为空");
        assert!(parse("plugin:quick_switch:").is_none(), "action_id 为空");
    }

    /// 四段（动作 id 含冒号）也拒绝 —— 解析规则是固定的两段。
    #[test]
    fn extra_segments_are_rejected() {
        assert!(parse("plugin:a:b:c").is_none());
    }

    #[test]
    fn is_plugin_action_matches_the_prefix() {
        assert!(is_plugin_action("plugin:a:b"));
        assert!(!is_plugin_action("plugin"));
        assert!(!is_plugin_action(""));
    }
}
