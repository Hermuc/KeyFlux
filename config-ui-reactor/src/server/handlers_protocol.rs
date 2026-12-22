//! `bilibili://` 协议关联端点 —— `GET /api/protocol/bilibili`、
//! `POST /api/protocol/bilibili/register`、`POST /api/protocol/bilibili/unregister`。
//!
//! 语义：读取 / 注册 / 取消 `HKCU\Software\Classes\bilibili` 的 `shell\open\command`
//! 关联；夹具模式（`KEYFLUX_API_PARITY=1`）下不写真实注册表。

use super::dto::marshal_go_json;
use super::{HttpReply, ServerContext};

/// `kf_win::piliplus::ProtocolStatus` → 响应体 JSON（wire 键为
/// `registered` / `command` / `exe` / `isPiliPlus` / `piliplusExe`）。
pub(crate) fn protocol_body(status: &kf_win::piliplus::ProtocolStatus) -> String {
    marshal_go_json(&serde_json::json!({
        "registered": status.registered,
        "command": status.command,
        "exe": status.exe,
        "isPiliPlus": status.is_piliplus,
        "piliplusExe": status.piliplus_exe,
    }))
}

fn json_message(status: u16, message: &str) -> HttpReply {
    HttpReply::json(
        status,
        marshal_go_json(&serde_json::json!({ "message": message })),
    )
}

/// 夹具模式（`KEYFLUX_API_PARITY=1`）：跳过真实注册表写入（与 `server_command`
/// 及 `handlers_config` 的夹具分支同一口径）。
fn fixture_mode() -> bool {
    std::env::var("KEYFLUX_API_PARITY").as_deref() == Ok("1")
}

/// `GET /api/protocol/bilibili`：读取当前协议关联状态（只读）。
pub(crate) fn get_protocol(_ctx: &ServerContext) -> HttpReply {
    HttpReply::json(200, protocol_body(&kf_win::piliplus::protocol_status()))
}

/// `POST /api/protocol/bilibili/register`：把本机 PiliPlus 注册为协议处理器。
pub(crate) fn register_protocol(_ctx: &ServerContext) -> HttpReply {
    if fixture_mode() {
        // 夹具模式：不写真实注册表，直接回显当前只读状态。
        return HttpReply::json(200, protocol_body(&kf_win::piliplus::protocol_status()));
    }
    match kf_win::piliplus::register_protocol() {
        Ok(status) => HttpReply::json(200, protocol_body(&status)),
        Err(message) => json_message(400, &message),
    }
}

/// `POST /api/protocol/bilibili/unregister`：取消 `bilibili://` 协议关联。
pub(crate) fn unregister_protocol(_ctx: &ServerContext) -> HttpReply {
    if fixture_mode() {
        // 夹具模式：不写真实注册表，直接回显当前只读状态。
        return HttpReply::json(200, protocol_body(&kf_win::piliplus::protocol_status()));
    }
    match kf_win::piliplus::unregister_protocol() {
        Ok(status) => HttpReply::json(200, protocol_body(&status)),
        Err(message) => json_message(400, &message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 响应体 wire 键与值：`isPiliPlus` 等 camelCase 键必须与模型契约一致。
    #[test]
    fn protocol_body_uses_camel_case_wire_keys() {
        let status = kf_win::piliplus::ProtocolStatus {
            registered: true,
            command: "\"C:\\PiliPlus\\piliplus.exe\" \"%1\"".to_string(),
            exe: "C:\\PiliPlus\\piliplus.exe".to_string(),
            is_piliplus: true,
            piliplus_exe: "C:\\PiliPlus\\piliplus.exe".to_string(),
        };
        let value: serde_json::Value = serde_json::from_str(&protocol_body(&status)).unwrap();
        assert_eq!(value["registered"], serde_json::json!(true));
        assert_eq!(
            value["command"],
            serde_json::json!("\"C:\\PiliPlus\\piliplus.exe\" \"%1\"")
        );
        assert_eq!(
            value["exe"],
            serde_json::json!("C:\\PiliPlus\\piliplus.exe")
        );
        assert_eq!(value["isPiliPlus"], serde_json::json!(true));
        assert_eq!(
            value["piliplusExe"],
            serde_json::json!("C:\\PiliPlus\\piliplus.exe")
        );
    }

    /// 错误响应：400 + `{"message":"…"}` + JSON Content-Type。
    #[test]
    fn json_message_returns_error_payload() {
        let reply = json_message(400, "x");
        assert_eq!(reply.status, 400);
        assert_eq!(reply.body, br#"{"message":"x"}"#);
        assert_eq!(reply.content_type, Some("application/json; charset=utf-8"));
    }
}
