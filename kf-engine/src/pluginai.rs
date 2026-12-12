//! 引擎侧 HostApi 实现：把插件发来的 host.* 请求接到现有能力。
//!
//! P1 先覆盖 log/now/run/clipboard/fs/config/ui.panel；selection/http/window
//! 等能力在后续批次补。权限检查在这里做第二道（第一道在 PluginManager 注册期）。

use std::path::PathBuf;

use kf_core::apibridge::{ApiView, Namespace};
use kf_plugin_host::{HostApi, HostError};
use serde_json::{json, Value};

pub struct EngineHostApi {
    plugins_dir: PathBuf,
    settings_path: PathBuf,
}

impl EngineHostApi {
    pub fn new(plugins_dir: PathBuf, settings_path: PathBuf) -> Self {
        Self {
            plugins_dir,
            settings_path,
        }
    }

    fn require(api: &ApiView, namespace: Namespace) -> Result<(), HostError> {
        if api.has(namespace) {
            Ok(())
        } else {
            Err(HostError::Rpc {
                code: -32001,
                message: format!("permission denied: {namespace:?}"),
            })
        }
    }

    fn data_file(&self, plugin_id: &str, name: &str) -> Result<PathBuf, HostError> {
        if name.is_empty()
            || name.contains('/')
            || name.contains('\\')
            || name == "."
            || name == ".."
        {
            return Err(HostError::Rpc {
                code: -32602,
                message: format!("illegal plugin data file: {name:?}"),
            });
        }
        Ok(self
            .plugins_dir
            .join(format!("{plugin_id}_data"))
            .join(name))
    }
}

impl HostApi for EngineHostApi {
    fn call(
        &self,
        plugin_id: &str,
        permissions: &[String],
        method: &str,
        params: Value,
    ) -> Result<Value, HostError> {
        let names: Vec<&str> = permissions.iter().map(String::as_str).collect();
        let api = ApiView::from_names(&names, plugin_id);
        match method {
            "host.log" => {
                let message = params.get("message").and_then(|v| v.as_str()).unwrap_or("");
                crate::hooklog::push(format!("    · [plugin {plugin_id}] {message}"));
                Ok(Value::Null)
            }
            "host.now" => Ok(json!(crate::pluginhost::now_unix())),
            "host.run.program" => {
                Self::require(&api, Namespace::Run)?;
                let target = params
                    .get("target")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| HostError::Rpc {
                        code: -32602,
                        message: "host.run.program: missing target".to_string(),
                    })?;
                let args = params.get("args").and_then(|v| v.as_str());
                crate::winexec::shell_execute(target, args).map_err(|message| HostError::Rpc {
                    code: -32603,
                    message,
                })?;
                Ok(Value::Null)
            }
            "host.clipboard.write" => {
                Self::require(&api, Namespace::Clipboard)?;
                let text = params.get("text").and_then(|v| v.as_str()).unwrap_or("");
                Ok(json!(crate::winexec::write_clipboard_text(text)))
            }
            "host.fs.read_text" => {
                let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let path = self.data_file(plugin_id, name)?;
                match std::fs::read_to_string(&path) {
                    Ok(text) => Ok(json!(text)),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Value::Null),
                    Err(e) => Err(HostError::Rpc {
                        code: -32603,
                        message: e.to_string(),
                    }),
                }
            }
            "host.fs.write_text" => {
                let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let text = params.get("text").and_then(|v| v.as_str()).unwrap_or("");
                let path = self.data_file(plugin_id, name)?;
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                std::fs::write(&path, text).map_err(|e| HostError::Rpc {
                    code: -32603,
                    message: e.to_string(),
                })?;
                Ok(json!(true))
            }
            "host.config.get" => {
                Self::require(&api, Namespace::Config)?;
                let key = params.get("key").and_then(|v| v.as_str()).unwrap_or("");
                let text = std::fs::read_to_string(&self.settings_path).unwrap_or_default();
                let value = serde_json::from_str::<Value>(&text)
                    .ok()
                    .and_then(|v| v.get(format!("{plugin_id}:{key}")).cloned());
                Ok(value.unwrap_or(Value::Null))
            }
            "host.ui.panel.show" => {
                let panel: kf_plugin_protocol::Panel =
                    serde_json::from_value(params).map_err(|e| HostError::Rpc {
                        code: -32602,
                        message: format!("invalid panel: {e}"),
                    })?;
                let body = panel
                    .nodes
                    .iter()
                    .filter_map(|node| match node {
                        kf_plugin_protocol::PanelNode::Text { text } => Some(text.clone()),
                        kf_plugin_protocol::PanelNode::Markdown { text } => Some(text.clone()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                crate::pluginpanel::push(crate::pluginpanel::Panel {
                    plugin_id: plugin_id.to_string(),
                    title: panel.title,
                    body,
                    nodes: panel.nodes,
                });
                Ok(json!({ "panelId": "default" }))
            }
            other => Err(HostError::Rpc {
                code: -32004,
                message: format!("unsupported host method: {other}"),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn rejects_path_traversal() {
        let api = EngineHostApi::new(PathBuf::from("plugins"), PathBuf::from("settings.json"));
        let err = api.data_file("p", "../secret").unwrap_err();
        assert!(matches!(err, HostError::Rpc { code: -32602, .. }));
    }

    #[test]
    fn data_file_is_under_plugin_dir() {
        let api = EngineHostApi::new(PathBuf::from("plugins"), PathBuf::from("settings.json"));
        let path = api.data_file("p", "state.txt").unwrap();
        assert!(path.ends_with(Path::new("p_data").join("state.txt")));
    }
}
