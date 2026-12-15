//! 划词翻译的内置 Rust 动作（替代 translate Lua 插件）。
//!
//! # 设置来源（2026-12-14 迁移）
//!
//! 全部设置来自**插件设置**（`<config 目录>/plugin-settings.json`，键前缀
//! `translate:`），不再读 `config.selectedAction.translate`。这样划词翻译的配置
//! 与其它插件一致：面板插件页展开即可编辑，后端按 manifest 声明校验。
//!
//! 键名与 `plugins/examples/translate/plugin.json` 的声明一一对应：
//! `provider` / `openaiBaseUrl` / `openaiApiKey` / `openaiModel` /
//! `baiduAppid` / `baiduKey` / `caiyunToken` / `youdaoAppKey` /
//! `youdaoAppSecret` / `targetLang` / `maxChars` / `timeoutMs`。
//!
//! 🔴 设置键**不能用点号**：manifest 校验要求 `^[A-Za-z][A-Za-z0-9_]{0,31}$`
//!    （见 `generator::plugins::validate_manifest_body`），所以用驼峰而非
//!    `openai.baseUrl` 那种分组写法。
//!
//! # 四家服务复用 kf-core 的纯逻辑
//!
//! 请求构造与响应解析都在 `kf_core::translate`（不碰网络，可单测），
//! 真正发请求走 `crate::translatehost::translate_blocking`。本模块只负责
//! 「把扁平的插件设置拼成 `TranslateConfig`」这一件事。

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use kf_core::translate::{Provider, TranslateConfig};

static SETTINGS_PATH: OnceLock<PathBuf> = OnceLock::new();

pub fn init(settings_path: PathBuf) {
    let _ = SETTINGS_PATH.set(settings_path);
}

/// 读一条插件设置（键格式 `translate:<key>`）。
fn setting(key: &str) -> Option<String> {
    let path = SETTINGS_PATH.get()?;
    let text = std::fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    value
        .get(format!("translate:{key}"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

/// 读一条数值设置；空串/非法值回落到默认。
fn setting_num<T: std::str::FromStr>(key: &str, fallback: T) -> T {
    setting(key)
        .and_then(|raw| raw.trim().parse::<T>().ok())
        .unwrap_or(fallback)
}

/// 由插件设置拼出完整的 [`TranslateConfig`]。
///
/// 缺失的键一律取 `TranslateConfig::default()` 的同项，所以「只填了一家服务」
/// 也能正常工作 —— 未选中的 provider 凭据留空不影响。
fn config() -> TranslateConfig {
    let mut cfg = TranslateConfig::default();
    if let Some(provider) = setting("provider").and_then(|raw| Provider::parse(&raw)) {
        cfg.provider = provider;
    }
    cfg.max_chars = setting_num("maxChars", cfg.max_chars).max(1);
    cfg.timeout_ms = setting_num("timeoutMs", cfg.timeout_ms).max(1);
    cfg.baidu.appid = setting("baiduAppid").unwrap_or_default();
    cfg.baidu.key = setting("baiduKey").unwrap_or_default();
    cfg.caiyun.token = setting("caiyunToken").unwrap_or_default();
    cfg.youdao.app_key = setting("youdaoAppKey").unwrap_or_default();
    cfg.youdao.app_secret = setting("youdaoAppSecret").unwrap_or_default();
    cfg.openai.base_url = setting("openaiBaseUrl")
        .filter(|v| !v.trim().is_empty())
        .unwrap_or(cfg.openai.base_url);
    cfg.openai.api_key = setting("openaiApiKey").unwrap_or_default();
    cfg.openai.model = setting("openaiModel")
        .filter(|v| !v.trim().is_empty())
        .unwrap_or(cfg.openai.model);
    cfg
}

/// 目标语言（`targetLang`）：AI 服务用它改写 system prompt。
///
/// 非 AI 服务由各家接口自己决定译文语言，此项对它们无意义。
fn target_lang() -> String {
    setting("targetLang")
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "简体中文".to_string())
}

/// 结果窗上的服务标签。
fn provider_label(provider: Provider, model: &str) -> String {
    match provider {
        Provider::OpenAi => {
            if model.trim().is_empty() {
                "AI 翻译".to_string()
            } else {
                model.to_string()
            }
        }
        Provider::Baidu => "百度翻译".to_string(),
        Provider::Caiyun => "彩云小译".to_string(),
        Provider::Youdao => "有道智云".to_string(),
    }
}

fn translate_async(text: String) {
    std::thread::spawn(move || {
        let mut cfg = config();
        // 目标语言只对 AI 服务生效：其它三家由接口决定输出语言。
        if cfg.provider == Provider::OpenAi {
            cfg.openai.model = cfg.openai.model.trim().to_string();
        }
        let target = target_lang();
        match crate::translatehost::translate_blocking(&cfg, &text) {
            Ok(translated) => {
                let retry_cfg = cfg.clone();
                let retry_target = target.clone();
                let retranslate: Option<crate::translatewin::Retranslate> =
                    Some(Arc::new(move |source: &str| {
                        let _ = &retry_target;
                        crate::translatehost::translate_blocking(&retry_cfg, source)
                            .map_err(|e| e.to_string())
                    }));
                let label = provider_label(cfg.provider, &cfg.openai.model);
                crate::translatewin::show_result(text, translated, &label, retranslate);
            }
            Err(error) => {
                let message = error.to_string();
                kf_log::try_log_owned(
                    kf_log::Level::Warn,
                    module_path!(),
                    format!("    · [tr] 翻译失败：{message}"),
                );
                crate::tiptqueue::push(format!("翻译失败：{message}"));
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
        kf_log::try_log_owned(
            kf_log::Level::Info,
            module_path!(),
            "    · [tr] 跳过：已是中文或无可译内容".to_string(),
        );
        return Ok(());
    }
    let cfg = config();
    if !kf_core::translate::is_configured(&cfg) {
        let message = format!(
            "翻译未配置：请在 插件 → 划词翻译 里填写「{}」的凭据",
            provider_label(cfg.provider, &cfg.openai.model)
        );
        crate::tiptqueue::push(message.clone());
        return Err(message);
    }
    let max_chars = cfg.max_chars;
    if text.chars().count() > max_chars {
        let message = format!(
            "选中内容过长（{} 字符，上限 {max_chars}）",
            text.chars().count()
        );
        crate::tiptqueue::push(message.clone());
        return Err(message);
    }
    translate_async(text);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_falls_back_to_defaults_without_settings() {
        // 不初始化 SETTINGS_PATH：setting() 返回 None，应走默认值。
        let cfg = config();
        assert_eq!(cfg.provider, Provider::Baidu);
        assert_eq!(cfg.max_chars, 5000);
        assert_eq!(cfg.timeout_ms, 8000);
        assert!(cfg.openai.api_key.is_empty());
    }

    #[test]
    fn provider_label_uses_model_for_ai() {
        assert_eq!(
            provider_label(Provider::OpenAi, "deepseek-chat"),
            "deepseek-chat"
        );
        assert_eq!(provider_label(Provider::OpenAi, ""), "AI 翻译");
        assert_eq!(provider_label(Provider::Baidu, "x"), "百度翻译");
        assert_eq!(provider_label(Provider::Caiyun, "x"), "彩云小译");
        assert_eq!(provider_label(Provider::Youdao, "x"), "有道智云");
    }
}
