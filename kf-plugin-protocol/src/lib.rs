//! KeyFlux 插件协议 v1。
//!
//! 本 crate 只定义协议类型、frame 读写和 Panel 中立模型；
//! 不碰 IO 实现细节之外的任何东西，也不依赖 Windows 或 kf-core。
//! 宿主与插件 SDK 共用同一份协议，避免两套 JSON 结构漂移。

use std::io::{self, BufRead, Write};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 当前协议主版本。新增可选字段不升版本；删除/改语义才升 major。
pub const PROTOCOL_VERSION: u32 = 1;

/// 单帧上限（含换行）。超过走分页/句柄，不塞进一行 JSON。
pub const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;

pub mod error_codes {
    pub const PERMISSION_DENIED: i64 = -32001;
    pub const TIMEOUT: i64 = -32002;
    pub const CANCELLED: i64 = -32003;
    pub const UNAVAILABLE: i64 = -32004;
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RpcRequest {
    pub jsonrpc: String,
    pub id: String,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

impl RpcRequest {
    pub fn new(id: impl Into<String>, method: impl Into<String>, params: Value) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id: id.into(),
            method: method.into(),
            params,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RpcResponse {
    pub jsonrpc: String,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

impl RpcResponse {
    pub fn result(id: impl Into<String>, result: Value) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id: id.into(),
            result: Some(result),
            error: None,
        }
    }

    pub fn error(id: impl Into<String>, code: i64, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id: id.into(),
            result: None,
            error: Some(RpcError {
                code,
                message: message.into(),
                data: None,
            }),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HelloParams {
    pub protocol: u32,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub locale: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HelloResult {
    pub protocol: u32,
    pub sdk: String,
    pub plugin: String,
    #[serde(default)]
    pub actions: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct QueryParams {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub mode: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ActionParams {
    pub action_id: String,
    #[serde(default)]
    pub item_id: String,
}

/// 通用面板节点。只放中立控件，不出现插件业务字段。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Panel {
    pub title: String,
    #[serde(default)]
    pub nodes: Vec<PanelNode>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PanelNode {
    Text { text: String },
    Markdown { text: String },
    Separator,
    Buttons { items: Vec<PanelButton> },
    List { items: Vec<String> },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PanelButton {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub style: String,
}

/// 读一行 JSON frame；EOF 返回 Ok(None)。
///
/// 这里用换行分隔而不是 Content-Length：插件作者可以直接用 echo
/// 手工调试；JSON 字符串里的换行会被 serde 转义，不会破坏分帧。
pub fn read_frame<R: BufRead>(reader: &mut R) -> io::Result<Option<String>> {
    let mut line = String::new();
    let n = reader.read_line(&mut line)?;
    if n == 0 {
        return Ok(None);
    }
    if line.len() > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "frame too large: {} bytes (max {MAX_FRAME_BYTES})",
                line.len()
            ),
        ));
    }
    Ok(Some(line.trim_end_matches(['\r', '\n']).to_string()))
}

/// 写一行 JSON frame 并 flush。
pub fn write_frame<W: Write, T: Serialize>(writer: &mut W, value: &T) -> io::Result<()> {
    let text =
        serde_json::to_string(value).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    if text.len() > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "frame too large: {} bytes (max {MAX_FRAME_BYTES})",
                text.len()
            ),
        ));
    }
    writer.write_all(text.as_bytes())?;
    writer.write_all(b"\n")?;
    writer.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn frame_roundtrip() {
        let req = RpcRequest::new("1", "plugin.hello", serde_json::json!({"protocol": 1}));
        let mut buf = Vec::new();
        write_frame(&mut buf, &req).unwrap();
        let mut reader = Cursor::new(buf);
        let line = read_frame(&mut reader).unwrap().unwrap();
        let parsed: RpcRequest = serde_json::from_str(&line).unwrap();
        assert_eq!(parsed, req);
    }

    #[test]
    fn rejects_oversized_frame() {
        let mut reader = Cursor::new("x".repeat(MAX_FRAME_BYTES + 1));
        let err = read_frame(&mut reader).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let parsed: RpcRequest = serde_json::from_str(
            r#"{"jsonrpc":"2.0","id":"1","method":"plugin.query","params":{},"future":true}"#,
        )
        .unwrap();
        assert_eq!(parsed.method, "plugin.query");
    }
}
