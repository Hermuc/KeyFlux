//! 划词翻译的内置 Rust 动作（替代 translate Lua 插件）。
//!
//! 保留原插件设置键（baseUrl/apiKey/model/targetLang），复用 engine 的
//! translatewin 翻译结果窗与 translatehost 的 HTTP 传输；不在主循环同步请求。

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

static SETTINGS_PATH: OnceLock<PathBuf> = OnceLock::new();

pub fn init(settings_path: PathBuf) {
    let _ = SETTINGS_PATH.set(settings_path);
}

#[derive(Debug, Clone)]
struct PluginConfig {
    base_url: String,
    api_key: String,
    model: String,
    target: String,
}

fn setting(key: &str) -> Option<String> {
    let path = SETTINGS_PATH.get()?;
    let text = std::fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    value
        .get(format!("translate:{key}"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

fn config() -> PluginConfig {
    PluginConfig {
        base_url: setting("baseUrl")
            .unwrap_or_else(|| "https://api.deepseek.com/chat/completions".to_string()),
        api_key: setting("apiKey").unwrap_or_default(),
        model: setting("model").unwrap_or_else(|| "deepseek-chat".to_string()),
        target: setting("targetLang").unwrap_or_else(|| "简体中文".to_string()),
    }
}

fn request(cfg: &PluginConfig, text: &str) -> Result<String, String> {
    let system = format!(
        "你是翻译引擎。把用户给的内容翻译成{}。只输出译文，不要解释、不要引号、不要原文。",
        cfg.target
    );
    let body = serde_json::json!({
        "model": cfg.model,
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": text},
        ],
        "temperature": 0.2,
    })
    .to_string();
    let headers = if cfg.api_key.is_empty() {
        Vec::new()
    } else {
        vec![(
            "Authorization".to_string(),
            format!("Bearer {}", cfg.api_key),
        )]
    };
    let response = crate::translatehost::post_json(&cfg.base_url, &headers, &body, 15_000)
        .map_err(|e| e.to_string())?;
    let value: serde_json::Value =
        serde_json::from_str(&response).map_err(|e| format!("响应解析失败：{e}"))?;
    value
        .pointer("/choices/0/message/content")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .ok_or_else(|| "响应里没有 content 字段".to_string())
}

fn translate_async(text: String) {
    std::thread::spawn(move || {
        let cfg = config();
        match request(&cfg, &text) {
            Ok(translated) => {
                let retry_cfg = cfg.clone();
                let retranslate: Option<crate::translatewin::Retranslate> =
                    Some(Arc::new(move |source: &str| {
                        request(&retry_cfg, source).map_err(|e| e.to_string())
                    }));
                let label = if cfg.model.is_empty() {
                    "插件".to_string()
                } else {
                    cfg.model.clone()
                };
                crate::translatewin::show_result(text, translated, &label, retranslate);
            }
            Err(error) => {
                crate::hooklog::push(format!("    · [tr] 翻译失败：{error}"));
                crate::tiptqueue::push(format!("翻译失败：{error}"));
            }
        }
    });
}

/// 插件动作 translate 的内置实现。
pub fn run_action() -> Result<(), String> {
    let Some(text) = kf_core::selection_capture::take_action_text() else {
        return Err("没有选中文本（请从划词动作触发翻译）".to_string());
    };
    let text = text.trim().to_string();
    if text.is_empty() {
        return Err("没有选中文本".to_string());
    }
    if !kf_core::langdetect::needs_translation_to_zh(&text) {
        crate::hooklog::push("    · [tr] 跳过：已是中文或无可译内容".to_string());
        return Ok(());
    }
    translate_async(text);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_falls_back_to_deepseek_defaults() {
        // 不初始化 SETTINGS_PATH：setting() 返回 None，应走默认值。
        let cfg = config();
        assert_eq!(cfg.base_url, "https://api.deepseek.com/chat/completions");
        assert_eq!(cfg.model, "deepseek-chat");
        assert_eq!(cfg.target, "简体中文");
        assert!(cfg.api_key.is_empty());
    }
}
