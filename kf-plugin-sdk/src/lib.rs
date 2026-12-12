//! KeyFlux Rust 插件 SDK。
//!
//! 插件作者只依赖本 crate；它封装了 stdio JSON-RPC 循环、握手、
//! 动作列表和日志，不暴露宿主内部类型，也不依赖 kf-core。

use std::cell::RefCell;
use std::io::{self, BufReader, Stdout};
use std::rc::Rc;

use kf_plugin_protocol::{
    error_codes, read_frame, write_frame, HelloResult, RpcError, RpcRequest, RpcResponse,
    PROTOCOL_VERSION,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const SDK_VERSION: &str = "0.1.0";

/// 插件实现的唯一 trait。
pub trait Plugin: Send + 'static {
    /// 初始化并返回动作 id 列表。宿主会读取 manifest 的 provides.actions 交叉校验。
    fn init(&mut self, _ctx: &Context) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }

    /// 显式查询（低频；不要把它当每键 provider）。
    fn query(&mut self, _ctx: &Context, _query: &Query) -> Result<Vec<Item>, String> {
        Ok(Vec::new())
    }

    /// 执行一个动作。
    fn action(&mut self, _ctx: &Context, _action: &Action) -> Result<(), String> {
        Ok(())
    }

    /// 面板/选择事件。
    fn event(&mut self, _ctx: &Context, _event: &Value) -> Result<(), String> {
        Ok(())
    }
}

/// 插件 <-> 宿主的 stdio 通道。单线程使用，RefCell 足够。
struct HostIo {
    reader: BufReader<io::Stdin>,
    writer: Stdout,
    next_id: u64,
}

impl HostIo {
    fn new() -> Self {
        Self {
            reader: BufReader::new(io::stdin()),
            writer: io::stdout(),
            next_id: 1000,
        }
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = format!("p{}", self.next_id);
        self.next_id += 1;
        write_frame(
            &mut self.writer,
            &RpcRequest::new(id.clone(), method, params),
        )
        .map_err(|e| e.to_string())?;
        loop {
            let line = read_frame(&mut self.reader)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "host closed the pipe".to_string())?;
            let response: RpcResponse = serde_json::from_str(&line).map_err(|e| e.to_string())?;
            if response.id != id {
                continue;
            }
            if let Some(error) = response.error {
                return Err(format!("{}: {}", error.code, error.message));
            }
            return Ok(response.result.unwrap_or(Value::Null));
        }
    }
}

#[derive(Default)]
pub struct Context {
    pub plugin_id: String,
    io: Option<Rc<RefCell<HostIo>>>,
}

impl Context {
    fn with_io(plugin_id: String, io: Rc<RefCell<HostIo>>) -> Self {
        Self {
            plugin_id,
            io: Some(io),
        }
    }

    /// 调用宿主的 host.* 能力；插件没接通道时返回错误。
    pub fn call_host(&self, method: &str, params: Value) -> Result<Value, String> {
        let Some(io) = &self.io else {
            return Err("host channel unavailable".to_string());
        };
        io.borrow_mut().call(method, params)
    }

    pub fn log(&self, message: &str) {
        let _ = self.call_host("host.log", json!({ "message": message }));
    }

    pub fn now(&self) -> Result<i64, String> {
        self.call_host("host.now", Value::Null)?
            .as_i64()
            .ok_or_else(|| "host.now returned non-number".to_string())
    }

    pub fn run_program(&self, target: &str, args: Option<&str>) -> Result<(), String> {
        self.call_host(
            "host.run.program",
            json!({ "target": target, "args": args }),
        )
        .map(|_| ())
    }

    pub fn clipboard_write(&self, text: &str) -> Result<bool, String> {
        Ok(self
            .call_host("host.clipboard.write", json!({ "text": text }))?
            .as_bool()
            .unwrap_or(false))
    }

    pub fn fs_read_text(&self, name: &str) -> Result<Option<String>, String> {
        let value = self.call_host("host.fs.read_text", json!({ "name": name }))?;
        Ok(value.as_str().map(str::to_string))
    }

    pub fn fs_write_text(&self, name: &str, text: &str) -> Result<(), String> {
        self.call_host("host.fs.write_text", json!({ "name": name, "text": text }))
            .map(|_| ())
    }

    pub fn config_get(&self, key: &str) -> Result<Option<String>, String> {
        let value = self.call_host("host.config.get", json!({ "key": key }))?;
        Ok(value.as_str().map(str::to_string))
    }

    /// 显示通用面板；nodes 使用 kf-plugin-protocol 的 PanelNode JSON 结构。
    pub fn show_panel(&self, title: &str, nodes: Value) -> Result<Value, String> {
        self.call_host(
            "host.ui.panel.show",
            json!({ "title": title, "nodes": nodes }),
        )
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Query {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub mode: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Action {
    #[serde(default, rename = "action_id", alias = "id")]
    pub id: String,
    #[serde(default)]
    pub item_id: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Item {
    pub title: String,
    #[serde(default)]
    pub subtitle: String,
    #[serde(default)]
    pub path: String,
}

/// 启动插件主循环；由 main() 调用。
pub fn run<P: Plugin>(mut plugin: P) -> Result<(), String> {
    let io = Rc::new(RefCell::new(HostIo::new()));
    let ctx = Context::with_io(std::env::args().nth(1).unwrap_or_default(), Rc::clone(&io));

    loop {
        let line = match read_frame(&mut io.borrow_mut().reader).map_err(|e| e.to_string())? {
            Some(line) => line,
            None => return Ok(()),
        };
        let request: RpcRequest = match serde_json::from_str(&line) {
            Ok(r) => r,
            Err(e) => {
                write_frame(
                    &mut io.borrow_mut().writer,
                    &RpcResponse::error("", -32700, format!("parse error: {e}")),
                )
                .map_err(|e| e.to_string())?;
                continue;
            }
        };
        let response = handle(&mut plugin, &ctx, &request);
        write_frame(&mut io.borrow_mut().writer, &response).map_err(|e| e.to_string())?;
        if request.method == "plugin.shutdown" {
            return Ok(());
        }
    }
}

fn handle<P: Plugin>(plugin: &mut P, ctx: &Context, req: &RpcRequest) -> RpcResponse {
    match req.method.as_str() {
        "plugin.hello" => {
            let result = HelloResult {
                protocol: PROTOCOL_VERSION,
                sdk: SDK_VERSION.to_string(),
                plugin: env!("CARGO_PKG_VERSION").to_string(),
                actions: Vec::new(),
            };
            RpcResponse::result(req.id.clone(), serde_json::to_value(result).unwrap())
        }
        "plugin.init" => match plugin.init(ctx) {
            Ok(actions) => {
                RpcResponse::result(req.id.clone(), serde_json::json!({ "actions": actions }))
            }
            Err(message) => RpcResponse::error(req.id.clone(), -32603, message),
        },
        "plugin.query" => {
            let query: Query = serde_json::from_value(req.params.clone()).unwrap_or_default();
            match plugin.query(ctx, &query) {
                Ok(items) => {
                    RpcResponse::result(req.id.clone(), serde_json::to_value(items).unwrap())
                }
                Err(message) => RpcResponse::error(req.id.clone(), -32603, message),
            }
        }
        "plugin.action" => {
            let action: Action = serde_json::from_value(req.params.clone()).unwrap_or_default();
            match plugin.action(ctx, &action) {
                Ok(()) => RpcResponse::result(req.id.clone(), Value::Null),
                Err(message) => RpcResponse::error(req.id.clone(), -32603, message),
            }
        }
        "plugin.event" => match plugin.event(ctx, &req.params) {
            Ok(()) => RpcResponse::result(req.id.clone(), Value::Null),
            Err(message) => RpcResponse::error(req.id.clone(), -32603, message),
        },
        "plugin.shutdown" => RpcResponse::result(req.id.clone(), Value::Null),
        other => RpcResponse::error(req.id.clone(), -32601, format!("method not found: {other}")),
    }
}

/// 让插件返回权限拒绝的统一错误对象（宿主会原样转成 -32001）。
pub fn permission_denied(message: impl Into<String>) -> RpcError {
    RpcError {
        code: error_codes::PERMISSION_DENIED,
        message: message.into(),
        data: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Echo;
    impl Plugin for Echo {
        fn init(&mut self, _ctx: &Context) -> Result<Vec<String>, String> {
            Ok(vec!["echo".to_string()])
        }
    }

    #[test]
    fn hello_returns_protocol() {
        let mut p = Echo;
        let req = RpcRequest::new("1", "plugin.hello", serde_json::json!({}));
        let resp = handle(&mut p, &Context::default(), &req);
        let hello: HelloResult = serde_json::from_value(resp.result.unwrap()).unwrap();
        assert_eq!(hello.protocol, PROTOCOL_VERSION);
    }
}
