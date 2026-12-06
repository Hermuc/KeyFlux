//! 插件 HTTP 能力的纯逻辑层：白名单校验、请求构造、响应裁剪。
//!
//! # 为什么单独一层
//!
//! 与 `translate.rs` 同样的切法：本模块**不碰网络**，只产出「该不该发、发什么」；
//! 真正的传输在 `kf-engine/src/httphost.rs`。这样白名单规则可以在任意平台单测，
//! 不需要真实网络。
//!
//! # 安全模型（这是本模块存在的理由）
//!
//! HTTP 是**数据外泄通道** —— 插件一旦能往任意地址 POST，就能把用户的
//! 剪贴板、选中内容、文件路径发出去。`kf.paths` 的白名单曾因用 `contains`
//! 被伪造 AppData 片段绕过（T42 实测），所以这里：
//!
//! 1. **host 精确匹配**，不做子串包含
//! 2. **只允许 https**（`localhost` / `127.0.0.1` 例外，供本地调试与 mock）
//! 3. **拒绝 URL 里的用户信息**（`https://evil@api.example.com/` 会让
//!    naive 解析把 host 认成 `api.example.com` 而实际连的是 evil）
//! 4. **请求体与响应体都有上限**
//! 5. **不跟随重定向** —— 由传输层负责（见 `kf-engine/httphost.rs`），
//!    否则白名单可被 `302 → 任意地址` 绕过
//!
//! # 未验证项
//!
//! `ureq` 默认是否跟随重定向**未实测**。传输层必须显式关闭并配测试，
//! 否则第 5 条只是纸面约束。

/// HTTP 能力的错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HttpError {
    /// URL 格式不合法。
    InvalidUrl(String),
    /// 协议不是 https（且不是本地地址）。
    InsecureScheme,
    /// host 不在插件的白名单里。
    HostNotAllowed { host: String },
    /// URL 里带了 user:pass@ —— 有伪造 host 的风险，直接拒绝。
    CredentialsInUrl,
    /// 请求体超过上限。
    BodyTooLarge { len: usize, max: usize },
    /// 队列忙/已满 —— **不是 URL 问题**，别让插件以为是自己的地址写错了。
    Busy,
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidUrl(e) => write!(f, "URL 不合法：{e}"),
            Self::InsecureScheme => write!(f, "只允许 https（本地地址除外）"),
            Self::HostNotAllowed { host } => {
                write!(f, "host 不在插件白名单里：{host}")
            }
            Self::CredentialsInUrl => write!(f, "URL 不允许包含用户名/密码"),
            Self::BodyTooLarge { len, max } => {
                write!(f, "请求体过大（{len} 字节，上限 {max}）")
            }
            Self::Busy => write!(f, "请求队列忙，稍后再试"),
        }
    }
}

impl std::error::Error for HttpError {}

/// 请求体上限。1 MB 足够发 JSON，又不至于让插件把整个文件塞进来。
pub const MAX_REQUEST_BYTES: usize = 1024 * 1024;

/// 响应体上限。超过就截断 —— 防插件一次读回几百 MB 撑爆内存。
pub const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

/// 解析出的目标（校验通过后）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// 规范化后的完整 URL（原样保留，供传输层使用）。
    pub url: String,
    /// 小写 host（已去掉端口）。
    pub host: String,
    /// 端口。https 缺省 443。
    pub port: u16,
}

/// 从 URL 里取出 host 与 port。
///
/// # 为什么不用现成的 url crate
///
/// `kf-core` 目前没有 url 依赖，为这一个函数引入不划算。手写解析的
/// 风险点在这几处，都已在测试里覆盖：
/// - `https://user@host/` —— 用户信息段必须被识别出来并拒绝
/// - `https://host:8443/` —— 端口
/// - `https://host` —— 无路径
fn parse_target(url: &str) -> Result<(String, u16, bool), HttpError> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err(HttpError::InvalidUrl("空 URL".to_string()));
    }

    // 必须显式带 scheme —— 不允许 "api.example.com/x" 这种省略写法，
    // 否则传输层会自己补一个（可能补成 http）。
    let (scheme, rest) = trimmed
        .split_once("://")
        .ok_or_else(|| HttpError::InvalidUrl("缺少 scheme（应形如 https://…）".to_string()))?;
    let scheme = scheme.to_ascii_lowercase();
    let is_https = scheme == "https";
    let is_http = scheme == "http";
    if !is_https && !is_http {
        return Err(HttpError::InvalidUrl(format!("不支持的 scheme：{scheme}")));
    }

    // authority 段 = 到第一个 '/' 或 '?' 或 '#' 为止。
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    if authority.is_empty() {
        return Err(HttpError::InvalidUrl("缺 host".to_string()));
    }

    // 🔴 用户信息段必须先切掉并拒绝。
    // https://api.example.com@evil.com/ 的真实 host 是 evil.com，
    // 若先按 '@' 后的部分当 host 就会放行。
    if let Some((userinfo, _)) = authority.split_once('@') {
        if !userinfo.is_empty() {
            return Err(HttpError::CredentialsInUrl);
        }
    }
    let hostport = match authority.rsplit_once('@') {
        Some((_, h)) => h,
        None => authority,
    };

    // IPv6 字面量形如 [::1]:8080 —— 括号内的 ':' 不算端口分隔。
    let (host, port) = if let Some(close) = hostport.find(']') {
        let host = &hostport[..=close];
        match hostport[close + 1..].strip_prefix(':') {
            Some(p) => (host, p.parse::<u16>().ok()),
            None => (host, Some(if is_https { 443 } else { 80 })),
        }
    } else if let Some((h, p)) = hostport.rsplit_once(':') {
        (h, p.parse::<u16>().ok())
    } else {
        (hostport, Some(if is_https { 443 } else { 80 }))
    };

    let host = host
        .trim()
        .trim_matches(|c| c == '[' || c == ']')
        .to_ascii_lowercase();
    if host.is_empty() {
        return Err(HttpError::InvalidUrl("host 为空".to_string()));
    }
    let port = port.ok_or_else(|| HttpError::InvalidUrl("端口不是合法数字".to_string()))?;

    // scheme 只用于上面的 https 判定，不进返回值
    let _ = scheme;
    Ok((host, port, is_https))
}

/// 判断是否本地地址（允许 http）。
fn is_local(host: &str) -> bool {
    host == "localhost" || host == "127.0.0.1" || host == "::1"
}

/// 校验一次请求是否被允许，返回规范化目标。
///
/// `allowed_hosts` 来自插件 manifest 的 `httpHosts`，**精确匹配**。
pub fn validate(url: &str, allowed_hosts: &[String], body: &str) -> Result<Target, HttpError> {
    if body.len() > MAX_REQUEST_BYTES {
        return Err(HttpError::BodyTooLarge {
            len: body.len(),
            max: MAX_REQUEST_BYTES,
        });
    }

    let (host, port, is_https) = parse_target(url)?;

    // 非 https 只允许本地。
    if !is_https && !is_local(&host) {
        return Err(HttpError::InsecureScheme);
    }

    // 🔴 精确匹配，不做 contains / ends_with。
    //
    // 反例（必须拒绝）：
    //   allowed = "api.example.com"
    //   host    = "api.example.com.evil.com"   ← ends_with 会放行
    //   host    = "evil-api.example.com"        ← contains 会放行
    let ok = allowed_hosts
        .iter()
        .any(|h| h.trim().eq_ignore_ascii_case(&host));
    if !ok {
        return Err(HttpError::HostNotAllowed { host });
    }

    Ok(Target {
        url: url.trim().to_string(),
        host,
        port,
    })
}

/// 裁剪响应体到上限（按字符边界，不切碎 UTF-8）。
///
/// 返回 `(裁剪后的文本, 是否发生了截断)`。
pub fn trim_response(body: &str, max: usize) -> (String, bool) {
    if body.len() <= max {
        return (body.to_string(), false);
    }
    // 从 max 往回找最近的字符边界，避免切出半个 UTF-8 序列。
    let mut cut = max;
    while cut > 0 && !body.is_char_boundary(cut) {
        cut -= 1;
    }
    (body[..cut].to_string(), true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hosts(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn accepts_https_with_allowed_host() {
        let t = validate(
            "https://api.example.com/v1/chat",
            &hosts(&["api.example.com"]),
            "{}",
        )
        .expect("应通过");
        assert_eq!(t.host, "api.example.com");
        assert_eq!(t.port, 443);
    }

    #[test]
    fn rejects_host_not_in_allowlist() {
        let e = validate("https://evil.com/x", &hosts(&["api.example.com"]), "{}").unwrap_err();
        assert_eq!(
            e,
            HttpError::HostNotAllowed {
                host: "evil.com".to_string()
            }
        );
    }

    /// 🔴 守护 T42 那类绕过：后缀相同的域名必须被拒绝。
    #[test]
    fn rejects_suffix_confusion() {
        let allowed = hosts(&["api.example.com"]);
        for bad in [
            "https://api.example.com.evil.com/x",
            "https://evil-api.example.com/x",
            "https://xapi.example.com/x",
        ] {
            let e = validate(bad, &allowed, "{}").unwrap_err();
            assert!(
                matches!(e, HttpError::HostNotAllowed { .. }),
                "必须拒绝 {bad}，实际 {e:?}"
            );
        }
    }

    /// 🔴 用户信息段绕过：https://api.example.com@evil.com 的真实 host 是 evil.com。
    #[test]
    fn rejects_credentials_in_url() {
        let e = validate(
            "https://api.example.com@evil.com/x",
            &hosts(&["api.example.com", "evil.com"]),
            "{}",
        )
        .unwrap_err();
        assert_eq!(e, HttpError::CredentialsInUrl);
    }

    #[test]
    fn rejects_plain_http_for_remote() {
        let e = validate(
            "http://api.example.com/x",
            &hosts(&["api.example.com"]),
            "{}",
        )
        .unwrap_err();
        assert_eq!(e, HttpError::InsecureScheme);
    }

    #[test]
    fn allows_http_for_localhost_only() {
        assert!(validate("http://127.0.0.1:18080/v1", &hosts(&["127.0.0.1"]), "{}").is_ok());
        assert!(validate("http://localhost:8080/x", &hosts(&["localhost"]), "{}").is_ok());
        assert!(validate("http://192.168.1.5/x", &hosts(&["192.168.1.5"]), "{}").is_err());
    }

    #[test]
    fn parses_explicit_port() {
        let t = validate(
            "https://api.example.com:8443/x",
            &hosts(&["api.example.com"]),
            "{}",
        )
        .unwrap();
        assert_eq!(t.port, 8443);
    }

    #[test]
    fn rejects_missing_scheme() {
        let e = validate("api.example.com/x", &hosts(&["api.example.com"]), "{}").unwrap_err();
        assert!(matches!(e, HttpError::InvalidUrl(_)));
    }

    #[test]
    fn rejects_oversized_body() {
        let big = "x".repeat(MAX_REQUEST_BYTES + 1);
        let e = validate(
            "https://api.example.com/x",
            &hosts(&["api.example.com"]),
            &big,
        )
        .unwrap_err();
        assert!(matches!(e, HttpError::BodyTooLarge { .. }));
    }

    #[test]
    fn host_match_is_case_insensitive() {
        assert!(validate(
            "https://API.Example.COM/x",
            &hosts(&["api.example.com"]),
            "{}"
        )
        .is_ok());
    }

    #[test]
    fn method_parses_case_insensitively() {
        assert_eq!(Method::parse("GET"), Some(Method::Get));
        assert_eq!(Method::parse("post"), Some(Method::Post));
        assert_eq!(Method::parse("  Post  "), Some(Method::Post));
    }

    /// 不支持的方法必须**返回 None**，不能猜一个默认值。
    /// 猜的后果：插件写了 PUT，实际发成 POST，服务端返回 405，
    /// 用户看到的是「服务器拒绝」而不是「你写错了」。
    #[test]
    fn method_rejects_unknown_verb() {
        for bad in ["PUT", "DELETE", "PATCH", "HEAD", "", "GETT"] {
            assert_eq!(Method::parse(bad), None, "{bad:?} 不该被接受");
        }
    }

    #[test]
    fn method_round_trips_through_str() {
        for m in [Method::Get, Method::Post] {
            assert_eq!(Method::parse(m.as_str()), Some(m));
        }
    }

    #[test]
    fn trim_response_keeps_short_body() {
        let (s, cut) = trim_response("hello", 100);
        assert_eq!(s, "hello");
        assert!(!cut);
    }

    #[test]
    fn trim_response_cuts_at_char_boundary() {
        // 每个汉字 3 字节；上限 4 落在第二个汉字中间，应回退到 3。
        let (s, cut) = trim_response("你好世界", 4);
        assert!(cut, "应报告截断");
        assert_eq!(s, "你");
        assert!(s.len() <= 4);
        // 关键：结果必须是合法 UTF-8（String 类型本身保证，但这里确认没切碎）
        assert_eq!(s.chars().count(), 1);
    }
}

// ── 请求/结果队列（与 selection_capture 同构）────────────────────────
//
// 主循环 5ms 预算（main.rs:3864），HTTP 请求要几百毫秒到几秒。
// 所以必须：主循环派发 → 后台线程发 → 结果回队列 → 主循环取走调 Lua 回调。
//
// 🔴 与 selection_capture 的区别：这里还要带上白名单，因为校验必须
//    在**入队时**做（主线程），而不是后台线程 —— 校验失败要能同步返回 false。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

/// 排队中的 HTTP 请求上限。
///
/// 比取词更小：HTTP 请求更重，堆积会让内存与连接数都失控。
const MAX_PENDING: usize = 2;

/// 待取走的结果上限。
const MAX_DONE: usize = 4;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static PENDING: Mutex<Vec<HttpRequest>> = Mutex::new(Vec::new());
static DONE: Mutex<Vec<HttpOutcome>> = Mutex::new(Vec::new());

/// 一次已通过校验、等待发送的 HTTP 请求。
/// HTTP 方法。只有这两种 —— 翻译类 API 够用，且刻意不放开 PUT/DELETE
/// （插件不该有能力改远端数据）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
}

impl Method {
    /// 从字符串解析。大小写不敏感；其余一律当非法（不猜、不兜底）。
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_uppercase().as_str() {
            "GET" => Some(Self::Get),
            "POST" => Some(Self::Post),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub id: u64,
    pub plugin_id: String,
    pub method: Method,
    pub url: String,
    pub body: String,
    pub headers: Vec<(String, String)>,
    pub timeout_ms: u64,
}

/// 一次 HTTP 结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpOutcome {
    pub id: u64,
    /// 成功时的响应体（已按上限裁剪）。
    pub body: Option<String>,
    /// 响应体是否被截断。
    pub truncated: bool,
    /// 失败原因。
    pub error: Option<String>,
}

impl HttpOutcome {
    pub fn ok(id: u64, body: String, truncated: bool) -> Self {
        Self {
            id,
            body: Some(body),
            truncated,
            error: None,
        }
    }
    pub fn err(id: u64, error: String) -> Self {
        Self {
            id,
            body: None,
            truncated: false,
            error: Some(error),
        }
    }
}

/// 校验并入队。返回请求编号；队列满或校验失败返回 `Err`。
///
/// 🔴 校验在这里做（主线程），这样插件能同步知道「地址不被允许」，
///    而不是等半天收到一个异步错误。
pub fn enqueue(
    plugin_id: &str,
    method: Method,
    url: &str,
    body: &str,
    headers: Vec<(String, String)>,
    timeout_ms: u64,
    allowed_hosts: &[String],
) -> Result<u64, HttpError> {
    // GET 不带请求体（带了也没有意义，而且会被某些服务端当攻击特征）。
    let body = if method == Method::Get { "" } else { body };
    validate(url, allowed_hosts, body)?;
    let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
    let mut g = PENDING.try_lock().map_err(|_| HttpError::Busy)?;
    if g.len() >= MAX_PENDING {
        return Err(HttpError::Busy);
    }
    g.push(HttpRequest {
        id,
        plugin_id: plugin_id.to_string(),
        method,
        url: url.trim().to_string(),
        body: body.to_string(),
        headers,
        // 强制上限：插件不能要求无限等待。
        timeout_ms: timeout_ms.clamp(100, 30_000),
    });
    Ok(id)
}

pub fn take_requests() -> Vec<HttpRequest> {
    match PENDING.try_lock() {
        Ok(mut g) => std::mem::take(&mut *g),
        Err(_) => Vec::new(),
    }
}

pub fn push_outcome(o: HttpOutcome) {
    let Ok(mut g) = DONE.lock() else { return };
    if g.len() >= MAX_DONE {
        g.remove(0);
    }
    g.push(o);
}

pub fn take_outcomes() -> Vec<HttpOutcome> {
    match DONE.try_lock() {
        Ok(mut g) => std::mem::take(&mut *g),
        Err(_) => Vec::new(),
    }
}

#[cfg(test)]
mod queue_tests {
    use super::*;

    static LOCK: Mutex<()> = Mutex::new(());

    fn reset() {
        let _ = take_requests();
        let _ = take_outcomes();
    }

    #[test]
    fn enqueue_rejects_disallowed_host_before_queueing() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        let e = enqueue(
            "p",
            Method::Post,
            "https://evil.com/x",
            "{}",
            vec![],
            5000,
            &["api.example.com".to_string()],
        )
        .unwrap_err();
        assert!(matches!(e, HttpError::HostNotAllowed { .. }));
        assert!(take_requests().is_empty(), "校验失败不得入队");
    }

    #[test]
    fn enqueue_accepts_allowed_and_round_trips() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        let id = enqueue(
            "p",
            Method::Post,
            "https://api.example.com/x",
            "{}",
            vec![],
            5000,
            &["api.example.com".to_string()],
        )
        .unwrap();
        let reqs = take_requests();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].id, id);
        assert_eq!(reqs[0].url, "https://api.example.com/x");
    }

    #[test]
    fn timeout_is_clamped() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        enqueue(
            "p",
            Method::Post,
            "https://api.example.com/x",
            "{}",
            vec![],
            999_999,
            &["api.example.com".to_string()],
        )
        .unwrap();
        let reqs = take_requests();
        assert_eq!(reqs[0].timeout_ms, 30_000, "超长超时必须被夹到上限");
        enqueue(
            "p",
            Method::Post,
            "https://api.example.com/x",
            "{}",
            vec![],
            1,
            &["api.example.com".to_string()],
        )
        .unwrap();
        assert_eq!(take_requests()[0].timeout_ms, 100, "过短超时必须被夹到下限");
    }

    #[test]
    fn outcome_carries_truncated_flag() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        push_outcome(HttpOutcome::ok(1, "abc".to_string(), true));
        let got = take_outcomes();
        assert!(got[0].truncated);
        assert_eq!(got[0].body.as_deref(), Some("abc"));
    }
}
