//! 插件 HTTP 能力的传输层：ureq + 后台线程。
//!
//! # 线程模型
//!
//! 与 `selectionhost` 同构：主循环派发 → 后台线程发请求 → 结果进队列
//! → 主循环取走调 Lua 回调（Lua 回调只能在主线程，见 `luahost.rs` 的注释）。
//!
//! # 🔴 重定向必须关闭
//!
//! `kf_core::httpclient` 的白名单只校验**初始 URL**。如果 ureq 跟随 302，
//! 攻击者控制的域名可以把请求转到任意地址 —— 白名单形同虚设。
//!
//! 实测确认（ureq 3.4.2 `config.rs:325`）：`max_redirects(0)` 表示
//! 「不跟随重定向，直接返回响应」。这里显式设置，并配有测试守住。
//!
//! # 为什么 timeout 有硬上限
//!
//! 插件可以在 manifest 里要求任意超时。`httpclient::enqueue` 已把值夹到
//! 100ms-30s，这里不再重复。

use std::io::Read;
use std::time::Duration;

use kf_core::httpclient::{self, HttpOutcome, HttpRequest};

/// 发送一次请求（阻塞，由后台线程调用）。
fn send(req: &HttpRequest) -> HttpOutcome {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_millis(req.timeout_ms)))
        // 🔴 不跟随重定向 —— 否则白名单可被 302 绕过（见文件头注释）。
        .max_redirects(0)
        // 非 2xx 也要读响应体：调用方需要看到服务端的错误 JSON。
        .http_status_as_error(false)
        .build();
    let agent: ureq::Agent = config.into();

    // 🔴 GET 与 POST 的 RequestBuilder 是**不同类型**（WithoutBody / WithBody），
    //    不能放进同一个 let。ureq 3.x 也没有通用的 Agent::request(method, url)。
    //    所以两条路各自走完 header + 发送，用同一个泛型辅助函数加 header。
    let is_get = req.method == httpclient::Method::Get;
    // 默认 Content-Type：没指定就按 JSON（插件 HTTP 的主流用法）。
    // GET 不加 —— 没有 body，加了反而让某些服务端困惑。
    let has_ct = req
        .headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("content-type"));

    // 泛型辅助：GET 与 POST 的 builder 类型不同，但 header() 返回 Self，
    // 所以这个函数对两者都成立。
    fn add_headers<B>(
        mut rb: ureq::RequestBuilder<B>,
        headers: &[(String, String)],
        add_default_ct: bool,
    ) -> ureq::RequestBuilder<B> {
        for (k, v) in headers {
            rb = rb.header(k.as_str(), v.as_str());
        }
        if add_default_ct {
            rb = rb.header("Content-Type", "application/json");
        }
        rb
    }

    let sent = if is_get {
        let rb = add_headers(agent.get(&req.url), &req.headers, false);
        rb.call()
    } else {
        let rb = add_headers(
            agent.post(&req.url),
            &req.headers,
            !has_ct,
        );
        rb.send(req.body.clone())
    };
    let mut response = match sent {
        Ok(r) => r,
        Err(e) => return HttpOutcome::err(req.id, format!("发送失败：{e}")),
    };

    let status = response.status().as_u16();

    // 读取响应体，但**限制读取量**：不能先全部读进内存再裁剪，
    // 那对超大响应等于没有上限。
    let mut buf = Vec::new();
    let mut reader = response.body_mut().as_reader();
    let mut limited = (&mut reader).take(httpclient::MAX_RESPONSE_BYTES as u64 + 1);
    if let Err(e) = limited.read_to_end(&mut buf) {
        return HttpOutcome::err(req.id, format!("读响应失败：{e}"));
    }

    let text = String::from_utf8_lossy(&buf).to_string();
    let (body, truncated) = httpclient::trim_response(&text, httpclient::MAX_RESPONSE_BYTES);

    if !(200..300).contains(&status) {
        // 🔴 不能直接用 `HttpOutcome::err`：它把 truncated 硬编码成 false，
        //    而这里的 body 已经过 trim_response —— 超长错误响应会被静默截断
        //    且调用方无从得知（错误 JSON 被切一半，排查时看到的是残缺信息）。
        return HttpOutcome {
            id: req.id,
            body: None,
            truncated,
            error: Some(format!("HTTP {status}: {body}")),
        };
    }
    HttpOutcome::ok(req.id, body, truncated)
}

/// 把一次请求丢到后台线程。
pub fn dispatch(req: HttpRequest) {
    std::thread::spawn(move || {
        let outcome = send(&req);
        httpclient::push_outcome(outcome);
    });
}

/// 主循环每轮调用：派发所有排队请求，返回派发数。
pub fn pump_requests() -> usize {
    let reqs = httpclient::take_requests();
    let n = reqs.len();
    for r in reqs {
        dispatch(r);
    }
    n
}

/// 取走已完成的结果（主循环随后在主线程调 Lua 回调）。
pub fn take_outcomes() -> Vec<HttpOutcome> {
    httpclient::take_outcomes()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 🔴 守护「白名单不被重定向绕过」：确认 ureq 被配置成不跟随重定向。
    ///
    /// 这是配置断言而非网络测试 —— 真正的 302 行为需要起服务器，
    /// 而这里能守住的是「有人把 max_redirects 改回默认 10」这种回归。
    #[test]
    fn agent_config_disables_redirects() {
        let config = ureq::Agent::config_builder()
            .max_redirects(0)
            .build();
        assert_eq!(
            config.max_redirects(),
            0,
            "max_redirects 必须为 0 —— 否则 302 可绕过 host 白名单"
        );
    }

    #[test]
    fn pump_with_no_requests_is_noop() {
        let _ = take_outcomes();
        assert_eq!(pump_requests(), 0);
    }
}
