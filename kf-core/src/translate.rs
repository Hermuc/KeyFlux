//! 划词翻译的纯逻辑层：配置解析、请求构造、响应解析。
//!
//! # 分层
//!
//! - 本模块（kf-core）：**不碰网络**。只产出 HttpRequest、解析响应文本，
//!   所以能在任何平台单测，符合 kf-core 的纯逻辑红线。
//! - kf-engine/translatehost.rs：真正发请求（ureq），在后台线程执行。
//!
//! # 支持的 provider（国内、有免费额度）
//!
//! | provider | 签名 | 单次上限 |
//! |---|---|---|
//! | 百度翻译开放平台 | MD5(appid + q + salt + key) | 6000 字符（本模块默认 5000） |
//! | 彩云小译 | token 放 x-authorization 头 | 5000 字符 |
//! | 有道智云 | SHA256(appKey + truncate(q) + salt + curtime + appSecret) | 5000 字符 |
//!
//! # 为什么签名放这里而不是引擎
//!
//! 签名是**纯字符串运算**，放 kf-core 就能用固定向量测试；
//! 放进引擎会变成「只有联网才能验证」的逻辑，违背项目的测试策略。

use serde_json::Value;

/// 支持的一家翻译服务。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    /// 百度翻译开放平台。
    Baidu,
    /// 彩云小译。
    Caiyun,
    /// 有道智云。
    Youdao,
    /// OpenAI 兼容的 AI 接口（OpenAI / DeepSeek / 通义 / 月之暗面 / 任何兼容端点）。
    OpenAi,
}

impl Provider {
    /// 从配置字符串解析。未知值返回 None（调用方回落到默认）。
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "baidu" => Some(Self::Baidu),
            "caiyun" => Some(Self::Caiyun),
            "youdao" => Some(Self::Youdao),
            "openai" => Some(Self::OpenAi),
            _ => None,
        }
    }

    /// 配置里使用的名字。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Baidu => "baidu",
            Self::Caiyun => "caiyun",
            Self::Youdao => "youdao",
            Self::OpenAi => "openai",
        }
    }
}

/// 百度凭据。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BaiduConfig {
    /// 应用 ID。
    pub appid: String,
    /// 密钥。
    pub key: String,
}

/// 彩云凭据。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CaiyunConfig {
    /// API token。
    pub token: String,
}

/// 有道凭据。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct YoudaoConfig {
    /// 应用 ID。
    pub app_key: String,
    /// 应用密钥。
    pub app_secret: String,
}

/// OpenAI 兼容 AI 接口的配置。
///
/// base_url 填到版本根（如 https://api.openai.com/v1 或 https://api.deepseek.com/v1），
/// 请求路径固定追加 /chat/completions —— 这是所有兼容实现的共同约定。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpenAiConfig {
    /// API 根地址（含 /v1）。
    pub base_url: String,
    /// API Key（Bearer）。
    pub api_key: String,
    /// 模型名（如 gpt-4o-mini / deepseek-chat / qwen-plus）。
    pub model: String,
}

/// 一次翻译所需的全部配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranslateConfig {
    /// 当前使用的 provider。
    pub provider: Provider,
    /// 单次最大字符数（超出直接拒绝，不发请求）。
    pub max_chars: usize,
    /// 网络超时（毫秒）。
    pub timeout_ms: u64,
    /// 百度凭据。
    pub baidu: BaiduConfig,
    /// 彩云凭据。
    pub caiyun: CaiyunConfig,
    /// 有道凭据。
    pub youdao: YoudaoConfig,
    /// OpenAI 兼容 AI 配置。
    pub openai: OpenAiConfig,
}

impl Default for TranslateConfig {
    fn default() -> Self {
        Self {
            provider: Provider::Baidu,
            max_chars: 5000,
            timeout_ms: 8000,
            baidu: BaiduConfig::default(),
            caiyun: CaiyunConfig::default(),
            youdao: YoudaoConfig::default(),
            openai: OpenAiConfig::default(),
        }
    }
}

/// 从 selectedAction JSON 的 translate 节点解析配置。
///
/// 节点形态：
///
/// {
///   "provider": "baidu",
///   "maxChars": 5000,
///   "timeoutMs": 8000,
///   "baidu": {"appid": "...", "key": "..."},
///   "caiyun": {"token": "..."},
///   "youdao": {"appKey": "...", "appSecret": "..."}
/// }
///
/// 节点不存在返回 None（= 功能未配置，选中动作不启用翻译）。
pub fn parse_config(selected_action: &Value) -> Option<TranslateConfig> {
    let node = selected_action.get("translate")?;
    let mut cfg = TranslateConfig::default();
    if let Some(p) = node.get("provider").and_then(Value::as_str) {
        if let Some(parsed) = Provider::parse(p) {
            cfg.provider = parsed;
        }
    }
    if let Some(v) = node.get("maxChars").and_then(Value::as_u64) {
        cfg.max_chars = v as usize;
    }
    if let Some(v) = node.get("timeoutMs").and_then(Value::as_u64) {
        cfg.timeout_ms = v;
    }
    if let Some(b) = node.get("baidu") {
        cfg.baidu.appid = str_of(b, "appid");
        cfg.baidu.key = str_of(b, "key");
    }
    if let Some(c) = node.get("caiyun") {
        cfg.caiyun.token = str_of(c, "token");
    }
    if let Some(y) = node.get("youdao") {
        cfg.youdao.app_key = str_of(y, "appKey");
        cfg.youdao.app_secret = str_of(y, "appSecret");
    }
    if let Some(o) = node.get("openai") {
        cfg.openai.base_url = str_of(o, "baseUrl");
        cfg.openai.api_key = str_of(o, "apiKey");
        cfg.openai.model = str_of(o, "model");
    }
    Some(cfg)
}

fn str_of(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

/// 当前 provider 的凭据是否齐全。
pub fn is_configured(cfg: &TranslateConfig) -> bool {
    match cfg.provider {
        Provider::Baidu => !cfg.baidu.appid.is_empty() && !cfg.baidu.key.is_empty(),
        Provider::Caiyun => !cfg.caiyun.token.is_empty(),
        Provider::Youdao => !cfg.youdao.app_key.is_empty() && !cfg.youdao.app_secret.is_empty(),
        Provider::OpenAi => {
            !cfg.openai.base_url.is_empty()
                && !cfg.openai.api_key.is_empty()
                && !cfg.openai.model.is_empty()
        }
    }
}

/// 构造好的 HTTP 请求（与传输层解耦）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    /// 完整 URL。
    pub url: String,
    /// 请求头。
    pub headers: Vec<(String, String)>,
    /// 请求体（已编码）。
    pub body: String,
    /// Content-Type。
    pub content_type: String,
}

/// 翻译失败的原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranslateError {
    /// 当前 provider 没填凭据。
    NotConfigured,
    /// 文本为空。
    Empty,
    /// 文本超过单次上限。
    TextTooLong { len: usize, max: usize },
    /// 网络/传输层错误。
    Http(String),
    /// 服务端返回业务错误。
    Api { code: String, message: String },
    /// 响应不是预期的 JSON 结构。
    Parse(String),
}

impl std::fmt::Display for TranslateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotConfigured => write!(f, "翻译未配置（缺少密钥）"),
            Self::Empty => write!(f, "没有可翻译的文本"),
            Self::TextTooLong { len, max } => {
                write!(f, "文本过长（{len} 字符，上限 {max}）")
            }
            Self::Http(e) => write!(f, "网络错误：{e}"),
            Self::Api { code, message } => write!(f, "翻译服务错误 {code}：{message}"),
            Self::Parse(e) => write!(f, "响应解析失败：{e}"),
        }
    }
}

impl std::error::Error for TranslateError {}

/// 构造一次翻译请求。
///
/// salt / curtime 由调用方传入（生产用当前时间），这样本函数是纯函数、可重复测试。
pub fn build_request(
    cfg: &TranslateConfig,
    text: &str,
    salt: &str,
    curtime: u64,
) -> Result<HttpRequest, TranslateError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(TranslateError::Empty);
    }
    let len = text.chars().count();
    if len > cfg.max_chars {
        return Err(TranslateError::TextTooLong {
            len,
            max: cfg.max_chars,
        });
    }
    if !is_configured(cfg) {
        return Err(TranslateError::NotConfigured);
    }
    match cfg.provider {
        Provider::Baidu => Ok(build_baidu(&cfg.baidu, text, salt)),
        Provider::Caiyun => Ok(build_caiyun(&cfg.caiyun, text)),
        Provider::Youdao => Ok(build_youdao(&cfg.youdao, text, salt, curtime)),
        Provider::OpenAi => Ok(build_openai(&cfg.openai, text)),
    }
}

/// 百度：POST form，sign = MD5(appid + q + salt + key)。
fn build_baidu(c: &BaiduConfig, text: &str, salt: &str) -> HttpRequest {
    let sign = md5_hex(&format!("{}{}{}{}", c.appid, text, salt, c.key));
    let body = format!(
        "q={}&from=auto&to=zh&appid={}&salt={}&sign={}",
        crate::uriencode::uri_encode(text),
        crate::uriencode::uri_encode(&c.appid),
        crate::uriencode::uri_encode(salt),
        sign,
    );
    HttpRequest {
        url: "https://fanyi-api.baidu.com/api/trans/vip/translate".to_string(),
        headers: Vec::new(),
        body,
        content_type: "application/x-www-form-urlencoded".to_string(),
    }
}

/// 彩云：POST JSON，token 放 x-authorization 头。
fn build_caiyun(c: &CaiyunConfig, text: &str) -> HttpRequest {
    let body = serde_json::json!({
        "source": [text],
        "trans_type": "auto2zh",
        "request_id": "keyflux",
        "detect": true,
    })
    .to_string();
    HttpRequest {
        url: "https://api.interpreter.caiyunai.com/v1/translator".to_string(),
        headers: vec![("x-authorization".to_string(), format!("token {}", c.token))],
        body,
        content_type: "application/json".to_string(),
    }
}

/// 有道：POST form，sign = SHA256(appKey + truncate(q) + salt + curtime + appSecret)。
fn build_youdao(c: &YoudaoConfig, text: &str, salt: &str, curtime: u64) -> HttpRequest {
    let input = truncate_youdao(text);
    let sign = sha256_hex(&format!(
        "{}{}{}{}{}",
        c.app_key, input, salt, curtime, c.app_secret
    ));
    let body = format!(
        "q={}&from=auto&to=zh-CHS&appKey={}&salt={}&sign={}&signType=v3&curtime={}",
        crate::uriencode::uri_encode(text),
        crate::uriencode::uri_encode(&c.app_key),
        crate::uriencode::uri_encode(salt),
        sign,
        curtime,
    );
    HttpRequest {
        url: "https://openapi.youdao.com/api".to_string(),
        headers: Vec::new(),
        body,
        content_type: "application/x-www-form-urlencoded".to_string(),
    }
}

/// OpenAI 兼容：POST /chat/completions，Bearer 鉴权。
///
/// 提示词刻意保守：只要求「翻译成简体中文、只输出译文」。
/// 不要求解释、不要求 JSON —— 任何兼容模型（包括小模型）都能稳定执行。
fn build_openai(c: &OpenAiConfig, text: &str) -> HttpRequest {
    let base = c.base_url.trim_end_matches('/');
    let url = format!("{base}/chat/completions");
    let body = serde_json::json!({
        "model": c.model,
        "messages": [
            {
                "role": "system",
                "content": "你是专业翻译。把用户提供的文本翻译成简体中文。只输出译文本身，不要解释、不要加引号。"
            },
            { "role": "user", "content": text }
        ],
        "temperature": 0.2,
        "stream": false
    })
    .to_string();
    HttpRequest {
        url,
        headers: vec![("Authorization".to_string(), format!("Bearer {}", c.api_key))],
        body,
        content_type: "application/json".to_string(),
    }
}

/// 有道的 q 截断规则：超过 20 字符时取「前 10 + 长度 + 后 10」。
pub fn truncate_youdao(q: &str) -> String {
    let chars: Vec<char> = q.chars().collect();
    if chars.len() <= 20 {
        return q.to_string();
    }
    let head: String = chars[..10].iter().collect();
    let tail: String = chars[chars.len() - 10..].iter().collect();
    format!("{}{}{}", head, chars.len(), tail)
}

/// 解析响应文本，返回译文；多段结果用换行拼接。
pub fn parse_response(provider: Provider, body: &str) -> Result<String, TranslateError> {
    let v: Value = serde_json::from_str(body).map_err(|e| TranslateError::Parse(e.to_string()))?;
    match provider {
        Provider::Baidu => {
            if let Some(code) = v.get("error_code").and_then(Value::as_str) {
                if code != "0" {
                    let msg = v.get("error_msg").and_then(Value::as_str).unwrap_or("");
                    return Err(TranslateError::Api {
                        code: code.to_string(),
                        message: msg.to_string(),
                    });
                }
            }
            let arr = v
                .get("trans_result")
                .and_then(Value::as_array)
                .ok_or_else(|| TranslateError::Parse("缺少 trans_result".to_string()))?;
            let parts: Vec<&str> = arr
                .iter()
                .filter_map(|x| x.get("dst").and_then(Value::as_str))
                .collect();
            ok_or_empty(parts.join("\n"))
        }
        Provider::Caiyun => {
            let arr = v
                .get("target")
                .and_then(Value::as_array)
                .ok_or_else(|| TranslateError::Parse("缺少 target".to_string()))?;
            let parts: Vec<&str> = arr.iter().filter_map(Value::as_str).collect();
            ok_or_empty(parts.join("\n"))
        }
        Provider::Youdao => {
            if let Some(code) = v.get("errorCode").and_then(Value::as_str) {
                if code != "0" {
                    return Err(TranslateError::Api {
                        code: code.to_string(),
                        message: String::new(),
                    });
                }
            }
            let arr = v
                .get("translation")
                .and_then(Value::as_array)
                .ok_or_else(|| TranslateError::Parse("缺少 translation".to_string()))?;
            let parts: Vec<&str> = arr.iter().filter_map(Value::as_str).collect();
            ok_or_empty(parts.join("\n"))
        }
        Provider::OpenAi => {
            if let Some(err) = v.get("error") {
                let message = err.get("message").and_then(Value::as_str).unwrap_or("");
                let code = err
                    .get("code")
                    .and_then(Value::as_str)
                    .unwrap_or("openai_error");
                return Err(TranslateError::Api {
                    code: code.to_string(),
                    message: message.to_string(),
                });
            }
            let content = v
                .get("choices")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(|c| c.get("message"))
                .and_then(|m| m.get("content"))
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    TranslateError::Parse("缺少 choices[0].message.content".to_string())
                })?;
            ok_or_empty(content.trim().to_string())
        }
    }
}

fn ok_or_empty(s: String) -> Result<String, TranslateError> {
    if s.trim().is_empty() {
        Err(TranslateError::Parse("译文为空".to_string()))
    } else {
        Ok(s)
    }
}

/// 小写十六进制 MD5。
fn md5_hex(s: &str) -> String {
    use md5::{Digest, Md5};
    let mut h = Md5::new();
    h.update(s.as_bytes());
    hex(&h.finalize())
}

/// 小写十六进制 SHA-256。
fn sha256_hex(s: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(s.as_bytes());
    hex(&h.finalize())
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{:02x}", b));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn baidu_cfg() -> TranslateConfig {
        TranslateConfig {
            provider: Provider::Baidu,
            baidu: BaiduConfig {
                appid: "2015063000000001".to_string(),
                key: "12345678".to_string(),
            },
            ..Default::default()
        }
    }

    fn caiyun_cfg() -> TranslateConfig {
        TranslateConfig {
            provider: Provider::Caiyun,
            caiyun: CaiyunConfig {
                token: "tk".to_string(),
            },
            ..Default::default()
        }
    }

    fn youdao_cfg() -> TranslateConfig {
        TranslateConfig {
            provider: Provider::Youdao,
            youdao: YoudaoConfig {
                app_key: "appKey".to_string(),
                app_secret: "secret".to_string(),
            },
            ..Default::default()
        }
    }

    #[test]
    fn baidu_signature_matches_official_vector() {
        // 百度官方文档示例：appid=2015063000000001, q=apple, salt=1435660288, key=12345678
        let req = build_request(&baidu_cfg(), "apple", "1435660288", 0).unwrap();
        assert!(
            req.body.contains("sign=f89f9594663708c1605f3d736d01d2d4"),
            "实际 body: {}",
            req.body
        );
    }

    #[test]
    fn baidu_request_shape() {
        let req = build_request(&baidu_cfg(), "hello world", "1", 0).unwrap();
        assert_eq!(
            req.url,
            "https://fanyi-api.baidu.com/api/trans/vip/translate"
        );
        assert_eq!(req.content_type, "application/x-www-form-urlencoded");
        assert!(req.body.contains("q=hello%20world"), "{}", req.body);
        assert!(req.body.contains("from=auto"));
        assert!(req.body.contains("to=zh"));
    }

    #[test]
    fn caiyun_request_shape() {
        let req = build_request(&caiyun_cfg(), "hello", "1", 0).unwrap();
        assert_eq!(
            req.url,
            "https://api.interpreter.caiyunai.com/v1/translator"
        );
        assert_eq!(req.content_type, "application/json");
        assert_eq!(req.headers[0].0, "x-authorization");
        assert_eq!(req.headers[0].1, "token tk");
        let v: Value = serde_json::from_str(&req.body).unwrap();
        assert_eq!(v["trans_type"], "auto2zh");
        assert_eq!(v["source"][0], "hello");
    }

    #[test]
    fn youdao_truncate_rule() {
        assert_eq!(truncate_youdao("short"), "short");
        // 恰好 20 字符：不截断
        assert_eq!(
            truncate_youdao("0123456789abcdefghij"),
            "0123456789abcdefghij"
        );
        // 25 字符：前 10 + 长度 + 后 10
        let q = "0123456789abcdefghijKLMNO"; // 10 + 10 + 5 = 25
        assert_eq!(truncate_youdao(q), "012345678925fghijKLMNO");
    }

    #[test]
    fn youdao_request_shape() {
        let req = build_request(&youdao_cfg(), "apple", "1", 1700000000).unwrap();
        assert_eq!(req.url, "https://openapi.youdao.com/api");
        assert!(req.body.contains("signType=v3"));
        assert!(req.body.contains("curtime=1700000000"));
        assert!(req.body.contains("to=zh-CHS"));
        // 签名是 64 位十六进制
        let sign = req
            .body
            .split("sign=")
            .nth(1)
            .unwrap()
            .split('&')
            .next()
            .unwrap();
        assert_eq!(sign.len(), 64, "sign={sign}");
    }

    #[test]
    fn baidu_response_parses_multiple_lines() {
        let body = r#"{"from":"en","to":"zh","trans_result":[{"src":"a","dst":"甲"},{"src":"b","dst":"乙"}]}"#;
        assert_eq!(parse_response(Provider::Baidu, body).unwrap(), "甲\n乙");
    }

    #[test]
    fn baidu_error_response_is_api_error() {
        let body = r#"{"error_code":"54001","error_msg":"Invalid Sign"}"#;
        let err = parse_response(Provider::Baidu, body).unwrap_err();
        assert!(matches!(err, TranslateError::Api { .. }));
    }

    #[test]
    fn caiyun_response_parses_target() {
        let body = r#"{"target":["你好"]}"#;
        assert_eq!(parse_response(Provider::Caiyun, body).unwrap(), "你好");
    }

    #[test]
    fn youdao_response_parses_translation() {
        let body = r#"{"errorCode":"0","translation":["你好"]}"#;
        assert_eq!(parse_response(Provider::Youdao, body).unwrap(), "你好");
    }

    #[test]
    fn youdao_error_code_is_api_error() {
        let body = r#"{"errorCode":"108"}"#;
        let err = parse_response(Provider::Youdao, body).unwrap_err();
        assert!(matches!(err, TranslateError::Api { .. }));
    }

    #[test]
    fn malformed_json_is_parse_error() {
        assert!(matches!(
            parse_response(Provider::Baidu, "not json"),
            Err(TranslateError::Parse(_))
        ));
    }

    #[test]
    fn empty_and_too_long_are_rejected() {
        assert_eq!(
            build_request(&baidu_cfg(), "   ", "1", 0),
            Err(TranslateError::Empty)
        );
        let long = "a".repeat(10);
        let mut cfg = baidu_cfg();
        cfg.max_chars = 5;
        assert!(matches!(
            build_request(&cfg, &long, "1", 0),
            Err(TranslateError::TextTooLong { .. })
        ));
    }

    #[test]
    fn missing_credentials_is_not_configured() {
        let cfg = TranslateConfig {
            provider: Provider::Baidu,
            ..Default::default()
        };
        assert_eq!(
            build_request(&cfg, "hello", "1", 0),
            Err(TranslateError::NotConfigured)
        );
    }

    #[test]
    fn openai_request_shape() {
        let mut cfg = TranslateConfig {
            provider: Provider::OpenAi,
            ..Default::default()
        };
        cfg.openai = OpenAiConfig {
            base_url: "https://api.deepseek.com/v1/".to_string(),
            api_key: "sk-test".to_string(),
            model: "deepseek-chat".to_string(),
        };
        let req = build_request(&cfg, "Hello", "1", 0).unwrap();
        assert_eq!(req.url, "https://api.deepseek.com/v1/chat/completions");
        assert_eq!(req.content_type, "application/json");
        assert_eq!(req.headers[0].0, "Authorization");
        assert_eq!(req.headers[0].1, "Bearer sk-test");
        let v: Value = serde_json::from_str(&req.body).unwrap();
        assert_eq!(v["model"], "deepseek-chat");
        assert_eq!(v["messages"][1]["content"], "Hello");
        assert_eq!(v["stream"], false);
    }

    #[test]
    fn openai_response_parses_content() {
        let body = r#"{"choices":[{"message":{"role":"assistant","content":"你好，世界"}}]}"#;
        assert_eq!(
            parse_response(Provider::OpenAi, body).unwrap(),
            "你好，世界"
        );
    }

    #[test]
    fn openai_error_is_api_error() {
        let body = r#"{"error":{"message":"Invalid API key","code":"invalid_api_key"}}"#;
        let err = parse_response(Provider::OpenAi, body).unwrap_err();
        match err {
            TranslateError::Api { code, message } => {
                assert_eq!(code, "invalid_api_key");
                assert_eq!(message, "Invalid API key");
            }
            other => panic!("应为 Api 错误: {other:?}"),
        }
    }

    #[test]
    fn openai_missing_content_is_parse_error() {
        assert!(matches!(
            parse_response(Provider::OpenAi, r#"{"choices":[]}"#),
            Err(TranslateError::Parse(_))
        ));
    }

    #[test]
    fn parse_config_reads_openai_fields() {
        let v: Value = serde_json::from_str(r#"{
            "translate": {
                "provider": "openai",
                "openai": {"baseUrl": "https://api.openai.com/v1", "apiKey": "sk", "model": "gpt-4o-mini"}
            }
        }"#).unwrap();
        let cfg = parse_config(&v).unwrap();
        assert_eq!(cfg.provider, Provider::OpenAi);
        assert_eq!(cfg.openai.base_url, "https://api.openai.com/v1");
        assert_eq!(cfg.openai.api_key, "sk");
        assert_eq!(cfg.openai.model, "gpt-4o-mini");
        assert!(is_configured(&cfg));
    }

    #[test]
    fn parse_config_reads_all_fields() {
        let v: Value = serde_json::from_str(
            r#"{
            "translate": {
                "provider": "caiyun",
                "maxChars": 3000,
                "timeoutMs": 5000,
                "baidu": {"appid": "a", "key": "k"},
                "caiyun": {"token": "t"},
                "youdao": {"appKey": "ak", "appSecret": "as"}
            }
        }"#,
        )
        .unwrap();
        let cfg = parse_config(&v).unwrap();
        assert_eq!(cfg.provider, Provider::Caiyun);
        assert_eq!(cfg.max_chars, 3000);
        assert_eq!(cfg.timeout_ms, 5000);
        assert_eq!(cfg.baidu.appid, "a");
        assert_eq!(cfg.caiyun.token, "t");
        assert_eq!(cfg.youdao.app_key, "ak");
    }

    #[test]
    fn missing_translate_node_returns_none() {
        let v: Value = serde_json::from_str(r#"{"hotkey":"RShift"}"#).unwrap();
        assert!(parse_config(&v).is_none());
    }
}
