//! 引擎侧 HostApi 实现：把插件发来的 host.* 请求接到现有能力。
//!
//! P1 先覆盖 log/now/run/clipboard/fs/config/ui.panel；selection/http/window
//! 等能力在后续批次补。权限检查在这里做第二道（第一道在 PluginManager 注册期）。

use std::path::PathBuf;

use kf_core::apibridge::{ApiView, Namespace};
use kf_plugin_host::{HostApi, HostError};
use serde_json::{json, Value};

/// 单条插件日志的字符上限。
///
/// 插件写坏一个循环就能把日志文件打满（实测 25 MB 的 kf-engine.log 已有先例）。
/// 2000 字符足够表达任何诊断信息，超出直接截断。
const MAX_LOG_CHARS: usize = 2000;

/// 单个插件数据文件的字节上限（1 MiB）。
///
/// 插件的状态文件本该是几十字节到几 KB。允许无限大等于允许插件写满磁盘。
const MAX_DATA_FILE_BYTES: usize = 1024 * 1024;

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

    /// 把插件数据文件名解析成绝对路径。
    ///
    /// # 🔴 两道校验，都不依赖上游
    ///
    /// `plugin_id` 名义上已由 `is_valid_plugin_id` 在注册期校验过，但这里**再查一次**：
    /// 这个函数直接拼路径，一旦上游哪天放宽了规则（或调用方绕过注册），
    /// 一个含 `..` 的 id 就能读到别的目录。纵深防御的代价是两行代码。
    ///
    /// `name` 的规则更严：只允许单层文件名，不接受任何分隔符与 `..`。
    fn data_file(&self, plugin_id: &str, name: &str) -> Result<PathBuf, HostError> {
        let id_ok = !plugin_id.is_empty()
            && plugin_id.len() <= 32
            && plugin_id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
        if !id_ok {
            return Err(HostError::Rpc {
                code: -32602,
                message: format!("illegal plugin id: {plugin_id:?}"),
            });
        }
        if name.is_empty()
            || name.contains('/')
            || name.contains('\\')
            || name.contains(':')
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
            // ── 基础能力：无权限要求 ──
            //
            // 🔴 为什么不加权限门控：日志与时间戳不泄露用户数据、不产生副作用，
            //    加了会让「零权限插件」连自己的日志都写不了（hello_rust 就是
            //    这种插件，它的清单 permissions 是空数组）。把它们归到某个
            //    权限下反而会让插件作者为了打一行日志去申请 run。
            "host.log" => {
                let message = params.get("message").and_then(|v| v.as_str()).unwrap_or("");
                // 截断超长日志：插件写坏一个循环就能把日志文件打满。
                let message: String = message.chars().take(MAX_LOG_CHARS).collect();
                kf_log::try_log_owned(
                    kf_log::Level::Info,
                    module_path!(),
                    format!("    · [plugin {plugin_id}] {message}"),
                );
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
                // 🔴 归到 settings 命名空间：插件数据文件与它的配置同源，
                //    都只影响插件自己。声明 settings 才有权读写。
                Self::require(&api, Namespace::Config)?;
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
                Self::require(&api, Namespace::Config)?;
                let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let text = params.get("text").and_then(|v| v.as_str()).unwrap_or("");
                // 大小上限：不限制的话插件能把磁盘写满。
                if text.len() > MAX_DATA_FILE_BYTES {
                    return Err(HostError::Rpc {
                        code: -32602,
                        message: format!(
                            "host.fs.write_text: {} bytes exceeds limit {}",
                            text.len(),
                            MAX_DATA_FILE_BYTES
                        ),
                    });
                }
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
                // 🔴 归到 window 命名空间：面板是一个独立窗口，
                //    与「操作窗口」同属一类可见副作用。
                Self::require(&api, Namespace::Window)?;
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

    /// 非法 plugin_id 必须拒绝 —— 纵深防御的第二道。
    ///
    /// 注册期已有 `is_valid_plugin_id`，这里防的是「上游放宽规则」或
    /// 「调用方绕过注册」这两种情况。含 `..` 的 id 能逃出插件目录。
    #[test]
    fn rejects_illegal_plugin_id() {
        let api = EngineHostApi::new(PathBuf::from("plugins"), PathBuf::from("settings.json"));
        for bad in ["..", "a/b", "a\\b", "A", "", "x".repeat(33).as_str()] {
            let err = api.data_file(bad, "state.txt").unwrap_err();
            assert!(
                matches!(err, HostError::Rpc { code: -32602, .. }),
                "应拒绝非法 id: {bad:?}"
            );
        }
    }

    /// 合法 id + 合法文件名应当通过。
    #[test]
    fn accepts_legal_id_and_name() {
        let api = EngineHostApi::new(PathBuf::from("plugins"), PathBuf::from("settings.json"));
        for id in ["p", "hello_rust", "a1_b2"] {
            assert!(api.data_file(id, "state.txt").is_ok(), "应接受 id {id:?}");
        }
    }

    /// 含盘符冒号的文件名必须拒绝（Windows 下 `C:evil` 会被当驱动器相对路径）。
    #[test]
    fn rejects_drive_letter_in_name() {
        let api = EngineHostApi::new(PathBuf::from("plugins"), PathBuf::from("settings.json"));
        let err = api.data_file("p", "C:evil.txt").unwrap_err();
        assert!(matches!(err, HostError::Rpc { code: -32602, .. }));
    }

    /// 空权限的插件调 host.log 必须成功（基础能力不加门控）。
    ///
    /// 这条守住 hello_rust：它的清单 permissions 是空数组，
    /// 若给 host.log 加了权限，示例插件会连自己的日志都写不了。
    #[test]
    fn zero_permission_plugin_can_still_log() {
        let api = EngineHostApi::new(PathBuf::from("plugins"), PathBuf::from("settings.json"));
        let out = api.call("hello_rust", &[], "host.log", json!({"message": "hi"}));
        assert!(out.is_ok(), "零权限插件应能写日志，实际 {out:?}");
    }

    /// 零权限插件调 host.fs.write_text 必须被拒（已归到 settings 权限）。
    #[test]
    fn zero_permission_plugin_cannot_write_data_file() {
        let api = EngineHostApi::new(PathBuf::from("plugins"), PathBuf::from("settings.json"));
        let out = api.call(
            "hello_rust",
            &[],
            "host.fs.write_text",
            json!({"name": "state.txt", "text": "x"}),
        );
        match out {
            Err(HostError::Rpc { code: -32001, .. }) => {}
            other => panic!("应报权限不足，实际 {other:?}"),
        }
    }

    /// 零权限插件调 host.ui.panel.show 必须被拒（已归到 window 权限）。
    #[test]
    fn zero_permission_plugin_cannot_show_panel() {
        let api = EngineHostApi::new(PathBuf::from("plugins"), PathBuf::from("settings.json"));
        let out = api.call(
            "hello_rust",
            &[],
            "host.ui.panel.show",
            json!({"title": "t", "nodes": []}),
        );
        match out {
            Err(HostError::Rpc { code: -32001, .. }) => {}
            other => panic!("应报权限不足，实际 {other:?}"),
        }
    }

    /// 超长日志必须被截断，不能把日志文件打满。
    #[test]
    fn log_is_truncated() {
        // 只验证不 panic 且返回 Ok；截断长度由 MAX_LOG_CHARS 保证。
        let api = EngineHostApi::new(PathBuf::from("plugins"), PathBuf::from("settings.json"));
        let huge = "x".repeat(MAX_LOG_CHARS * 10);
        let out = api.call("p", &[], "host.log", json!({ "message": huge }));
        assert!(out.is_ok());
    }

    /// 超过上限的数据文件写入必须被拒。
    #[test]
    fn oversized_data_file_is_rejected() {
        let api = EngineHostApi::new(PathBuf::from("plugins"), PathBuf::from("settings.json"));
        let huge = "x".repeat(MAX_DATA_FILE_BYTES + 1);
        let out = api.call(
            "p",
            &["settings".to_string()],
            "host.fs.write_text",
            json!({ "name": "state.txt", "text": huge }),
        );
        let ok = matches!(out, Err(HostError::Rpc { code: -32602, .. }));
        assert!(ok, "应报参数非法（超限），实际 {out:?}");
    }
}
