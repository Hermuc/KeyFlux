//! 划词翻译的传输层：ureq + 后台线程。
//!
//! # 为什么必须后台线程
//!
//! run_selected_action_with 在**主循环**里同步执行（kf-engine/src/main.rs:2475）。
//! 一次 HTTP 请求 300ms–8s，如果直接跑，主循环被占住，键盘事件会积压。
//! 所以 translate_selection 只做「启动线程」并立即返回；译文通过
//! tiptqueue 投递，主循环下一轮用 TipState 贴鼠标显示。
//!
//! # 为什么用 ureq 而不是 WinHTTP
//!
//! config-ui-reactor 已经在用 ureq 3.4.2（platform-verifier 走系统证书库），
//! 同一个依赖比再引一套 WinHTTP 封装更省维护成本。

use kf_core::translate::{self, HttpRequest, TranslateConfig, TranslateError};
use std::time::Duration;

/// 构造一次真实的翻译请求并返回译文（阻塞）。
///
/// 生产由后台线程调用；测试可以注入假 URL 做连通性验证。
pub fn translate_blocking(cfg: &TranslateConfig, text: &str) -> Result<String, TranslateError> {
    let salt = salt();
    let curtime = unix_secs();
    let req = translate::build_request(cfg, text, &salt, curtime)?;
    let body = http_post(cfg.timeout_ms, &req)?;
    translate::parse_response(cfg.provider, &body)
}

/// 发送任意 JSON POST（内置翻译动作复用同一传输层）。
///
/// ⚠️ 2026-12-14 起划词翻译改走 [`translate_blocking`]（四家服务的请求构造与
/// 响应解析统一在 `kf_core::translate`），本函数暂时没有调用者。保留是因为它是
/// 传输层唯一的「任意 JSON POST」入口，新增需要自定义请求体的动作（如带工具调用的
/// AI 动作）会直接用上；删掉再写一遍不划算。
#[allow(dead_code)]
pub(crate) fn post_json(
    url: &str,
    headers: &[(String, String)],
    body: &str,
    timeout_ms: u64,
) -> Result<String, TranslateError> {
    let req = HttpRequest {
        url: url.to_string(),
        headers: headers.to_vec(),
        body: body.to_string(),
        content_type: "application/json".to_string(),
    };
    http_post(timeout_ms, &req)
}

/// 发送 POST 请求并返回响应体文本。
///
/// 非 2xx 也先读响应体：翻译服务把错误码放在 JSON 里（百度 52001 等），
/// 直接丢掉响应体会让用户只看到「HTTP 500」而不知道是密钥错还是余额不足。
fn http_post(timeout_ms: u64, req: &HttpRequest) -> Result<String, TranslateError> {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_millis(timeout_ms)))
        .http_status_as_error(false)
        .build();
    let agent: ureq::Agent = config.into();

    let mut request = agent
        .post(&req.url)
        .header("Content-Type", &req.content_type);
    for (k, v) in &req.headers {
        request = request.header(k, v);
    }
    let mut response = request
        .send(req.body.clone())
        .map_err(|e| TranslateError::Http(e.to_string()))?;
    let status = response.status().as_u16();
    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|e| TranslateError::Http(e.to_string()))?;
    if !(200..300).contains(&status) {
        return Err(TranslateError::Http(format!("HTTP {status}: {body}")));
    }
    Ok(body)
}

/// 毫秒时间戳字符串（百度/有道的 salt）。
fn salt() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis().to_string())
        .unwrap_or_else(|_| "0".to_string())
}

/// Unix 秒（有道 curtime）。
fn unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kf_core::translate::{BaiduConfig, Provider};

    fn cfg() -> TranslateConfig {
        TranslateConfig {
            provider: Provider::Baidu,
            baidu: BaiduConfig {
                appid: "a".to_string(),
                key: "k".to_string(),
            },
            ..Default::default()
        }
    }

    #[test]
    fn salt_is_numeric() {
        let s = salt();
        assert!(!s.is_empty());
        assert!(s.chars().all(|c| c.is_ascii_digit()));
    }

    #[test]
    fn empty_text_fails_before_network() {
        // 空文本必须在发请求前被拒：这条不碰网络，可在任何环境跑
        let err = translate_blocking(&cfg(), "   ").unwrap_err();
        assert!(matches!(err, TranslateError::Empty));
    }

    #[test]
    fn unconfigured_fails_before_network() {
        let err = translate_blocking(&TranslateConfig::default(), "hello").unwrap_err();
        assert!(matches!(err, TranslateError::NotConfigured));
    }
}
