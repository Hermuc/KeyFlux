//! 剪贴板收录策略的内置 Rust 实现（替代 clip_policy Lua 插件）。
//!
//! 只做纯决策：接受 / 拒绝 / 分组。监听、存储、UI 仍在引擎其他模块。

use std::path::PathBuf;
use std::sync::OnceLock;

use crate::suggest::ClipPolicy;

static SETTINGS_PATH: OnceLock<PathBuf> = OnceLock::new();

pub fn init(settings_path: PathBuf) {
    let _ = SETTINGS_PATH.set(settings_path);
}

/// 供真实插件测试判定 clip_policy 是内置贡献。
#[cfg_attr(not(test), allow(dead_code))]
pub fn has_provider(plugin_id: &str) -> bool {
    plugin_id == "clip_policy"
}

fn setting(plugin_id: &str, key: &str) -> Option<String> {
    let path = SETTINGS_PATH.get()?;
    let text = std::fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    value
        .get(format!("{plugin_id}:{key}"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

fn split_list(raw: Option<String>) -> Vec<String> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn policy_from_values(
    exclude_apps: &[String],
    exclude_patterns: &[String],
    group_by_app: bool,
    text: &str,
    source: Option<&str>,
) -> ClipPolicy {
    if let Some(source) = source {
        let source_lower = source.to_lowercase();
        if exclude_apps
            .iter()
            .any(|app| app.to_lowercase() == source_lower)
        {
            return ClipPolicy::Reject(format!("来源应用在排除列表：{source}"));
        }
    }
    if exclude_patterns
        .iter()
        .any(|prefix| !prefix.is_empty() && text.starts_with(prefix.as_str()))
    {
        return ClipPolicy::Reject("内容匹配排除前缀".to_string());
    }
    if group_by_app {
        if let Some(source) = source {
            if !source.is_empty() {
                return ClipPolicy::AcceptWithGroup(source.to_string());
            }
        }
    }
    ClipPolicy::Accept
}

pub fn evaluate(text: &str, source: Option<&str>) -> ClipPolicy {
    let exclude_apps = split_list(setting("clip_policy", "excludeApps"));
    let exclude_patterns = split_list(setting("clip_policy", "excludePatterns"));
    let group_by_app = setting("clip_policy", "groupByApp").as_deref() == Some("true");
    policy_from_values(&exclude_apps, &exclude_patterns, group_by_app, text, source)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_excluded_app_case_insensitive() {
        let apps = vec!["KeePass.exe".to_string()];
        assert!(matches!(
            policy_from_values(&apps, &[], false, "secret", Some("keepass.exe")),
            ClipPolicy::Reject(_)
        ));
    }

    #[test]
    fn rejects_excluded_prefix() {
        let patterns = vec!["sk-".to_string()];
        assert!(matches!(
            policy_from_values(&[], &patterns, false, "sk-123", None),
            ClipPolicy::Reject(_)
        ));
    }

    #[test]
    fn groups_by_source_only_when_enabled() {
        let grouped = policy_from_values(&[], &[], true, "text", Some("Code.exe"));
        assert_eq!(grouped, ClipPolicy::AcceptWithGroup("Code.exe".to_string()));
        assert_eq!(
            policy_from_values(&[], &[], false, "text", Some("Code.exe")),
            ClipPolicy::Accept
        );
    }
}
