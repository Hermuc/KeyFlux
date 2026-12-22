//! settings.exe HTTP 客户端 —— 契约对齐旧 `config-ui-avalonia/Services/SettingsApiClient.cs`（Avalonia 客户端已退役 `1f3dc9f`；settings.exe 现为 Rust 实现，本文件即现行客户端）。
//!
//! **契约铁律**：
//! * 只作 `http://127.0.0.1:{KEYFLUX_PORT}` 的客户端；**永不因网络异常 panic**，
//!   传输层错误（连接失败/超时）统一折叠为 `status = 0` 的失败响应（对齐 C# 语义）。
//! * 端点清单（现行权威 = `server/` 路由 + `tools/api-parity/reference`；旧 Go
//!   `config-server/cmd/settings/main.go` + `selectedaction.go` 已退役 `36ccb83`）：
//!   | 方法 | 路径 | 说明 |
//!   |---|---|---|
//!   | GET | `/health` | 后端零 IO 立即 200（连接基础设施专用，不在 12 端点契约内）|
//!   | GET | `/config` | 完整 Config JSON |
//!   | PUT | `/config` | 完整 Config → `200 {"message":"ok"}`；校验失败 `400 {"message":"保存失败: …"}` |
//!   | GET | `/shortcuts` | `[{"path":"shortcuts\\xx.lnk"}]` |
//!   | POST | `/server/command/:id` | id=2/3/4，恒 `200 {}` |
//!   | POST | `/api/selected-action/test` | 模拟测试 |
//!   | POST | `/api/selected-action/play` | 真实执行（写请求文件，kf-engine 轮询消费）|
//!   | GET/POST/PUT/DELETE | `/api/behaviors[/:id]`、`/api/behaviors/apply` | 行为包 |
//!   | GET/DELETE | `/api/plugins[/:id]`、POST `/api/plugins/import` | 插件管理 |
//!   | GET/PUT | `/api/plugins/:id/settings` | 插件声明式设置 |
//!   | GET | `/api/protocol/bilibili` | B 站 `bilibili://` 协议关联状态 |
//!   | POST | `/api/protocol/bilibili/register` | 关联本机 PiliPlus 为 `bilibili://` 处理器 |
//!   | POST | `/api/protocol/bilibili/unregister` | 取消 `bilibili://` 关联 |

use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::models::{
    BehaviorCatalogResponse, Config, PluginListResponse, PluginManifest, PluginSettingsRequest,
    PluginSettingsResponse, ProtocolStatus,
};

/// 统一响应包装（对齐 C# `ApiResponse<T>`）。
#[derive(Debug, Clone)]
pub struct ApiResponse<T> {
    /// HTTP 2xx 为 true。
    pub success: bool,
    /// HTTP 状态码；传输层异常（连接失败/超时）为 0。
    pub status: u16,
    /// 2xx 且响应体可反序列化时的强类型结果。
    pub value: Option<T>,
    /// 非 2xx 时来自响应体 `message` 字段（解析失败则为原始体）；传输层异常时为异常文本。
    pub error_message: Option<String>,
    /// 原始响应体文本（便于诊断）。
    pub raw_body: String,
}

impl<T> ApiResponse<T> {
    /// 传输层失败（status = 0）。对应 C# 的 `catch` 分支。
    pub fn transport_error(message: impl Into<String>) -> Self {
        Self {
            success: false,
            status: 0,
            value: None,
            error_message: Some(message.into()),
            raw_body: String::new(),
        }
    }

    /// HTTP 层失败（非 2xx）。
    pub fn http_error(status: u16, message: impl Into<String>, raw: impl Into<String>) -> Self {
        Self {
            success: false,
            status,
            value: None,
            error_message: Some(message.into()),
            raw_body: raw.into(),
        }
    }

    /// 成功。
    pub fn ok(status: u16, value: T, raw: impl Into<String>) -> Self {
        Self {
            success: true,
            status,
            value: Some(value),
            error_message: None,
            raw_body: raw.into(),
        }
    }
}

/// 形如 `{"message":"…"}` 的响应体（PUT /config 校验失败等）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MessageBody {
    #[serde(default)]
    pub message: String,

    /// 保存后 KeyFlux 进程重启失败时为 `true`（保存已落盘，需经托盘「重载」手动生效）。
    /// 旧后端无此字段 ⇒ 反序列化为 `None`，视同成功（向后兼容）。
    #[serde(default, rename = "restartFailed")]
    pub restart_failed: Option<bool>,
}

/// 形如 `{}` 的空对象响应体（`POST /server/command/:id`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EmptyJson {}

/// `POST /api/selected-action/test` 的菜单项（`gin.H{"key","behavior","name"}`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SelectedActionMenuEntry {
    #[serde(default)]
    pub key: i32,
    #[serde(default)]
    pub behavior: String,
    #[serde(default)]
    pub name: String,
}

/// `POST /api/selected-action/test` 响应（未命中 = `{"matched":false}`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SelectedActionTestResponse {
    #[serde(default)]
    pub matched: bool,
    #[serde(default)]
    pub match_type: Option<String>,
    #[serde(default)]
    pub match_value: Option<String>,
    #[serde(default)]
    pub menu: Vec<SelectedActionMenuEntry>,
    #[serde(default)]
    pub preview: Option<String>,
}

/// settings.exe API 抽象 —— ViewModel/组件只依赖本 trait，便于注入假实现。
pub trait SettingsApi: Send + Sync {
    /// 健康探测：语义 = 「HTTP 活着」，读配置能力由主加载兜底。
    fn health_check(&self) -> bool;
    fn get_config(&self) -> ApiResponse<Config>;
    fn save_config(&self, config: &Config) -> ApiResponse<MessageBody>;
    fn send_server_command(&self, id: i32) -> ApiResponse<EmptyJson>;
    /// `GET /api/behaviors`：行为目录快照（内置 + 用户两组）。
    fn get_behaviors(&self) -> ApiResponse<BehaviorCatalogResponse>;
    /// `GET api/plugins`：用户插件目录 + 逐包加载告警。
    fn get_plugins(&self) -> ApiResponse<PluginListResponse>;
    /// `POST api/plugins/import`：multipart 上传插件包 zip，返回其 manifest。
    fn import_plugin(&self, zip: &[u8], file_name: &str) -> ApiResponse<PluginManifest>;
    /// `DELETE api/plugins/{id}`：删除用户插件目录。
    fn delete_plugin(&self, id: &str) -> ApiResponse<MessageBody>;
    /// `GET api/plugins/{id}/settings`：声明 + 默认值合并后的完整值表。
    fn get_plugin_settings(&self, id: &str) -> ApiResponse<PluginSettingsResponse>;
    /// `PUT api/plugins/{id}/settings`：整表写回（后端按声明校验并落盘）。
    fn save_plugin_settings(
        &self,
        id: &str,
        values: &BTreeMap<String, String>,
    ) -> ApiResponse<MessageBody>;
    /// 非契约端点的原始文本 GET（如首页 `/config_doc.html` 静态资源）。
    fn get_raw_text(&self, path: &str) -> ApiResponse<String>;
    /// 当前 BaseAddress（诊断用）。
    fn base_url(&self) -> String;
    /// `POST /api/selected-action/test`：模拟测试（携带编辑中快照，未保存也能测）。
    fn test_selected_action(
        &self,
        content: &str,
        is_file: bool,
        selected_action: Option<&crate::models::SelectedAction>,
        match_types: Option<&[crate::models::MatchType]>,
    ) -> ApiResponse<SelectedActionTestResponse>;
    /// `POST /api/selected-action/play`：▶ 真实执行（typeId 白名单校验后写请求文件）。
    fn play_selected_action(&self, type_id: &str) -> ApiResponse<EmptyJson>;
    /// `POST /api/behaviors`：新建用户行为包（返回回写后的 manifest）。
    fn create_behavior(
        &self,
        pack: &crate::models::BehaviorPack,
    ) -> ApiResponse<crate::models::BehaviorPack>;
    /// `PUT /api/behaviors/{id}`：编辑用户行为包（内置包后端 404 拒绝）。
    fn update_behavior(
        &self,
        id: &str,
        pack: &crate::models::BehaviorPack,
    ) -> ApiResponse<crate::models::BehaviorPack>;
    /// `DELETE /api/behaviors/{id}`：删除用户行为包。
    fn delete_behavior(&self, id: &str) -> ApiResponse<MessageBody>;
    /// `POST /api/behaviors/apply`：重启引擎使行为变更生效。
    ///
    /// 响应 `{"restartFailed":bool}` 与 `PUT /config` 的 `MessageBody` 同形；
    /// 调用方必须经 [`crate::services::save_pipeline::restart_failed_notice`] 消费，
    /// 不能忽略重启失败。
    fn apply_behaviors(&self) -> ApiResponse<MessageBody>;
    /// `GET /api/protocol/bilibili`：B 站 `bilibili://` 协议关联状态。
    fn get_bilibili_protocol(&self) -> ApiResponse<ProtocolStatus>;
    /// `POST /api/protocol/bilibili/register`：把本机 PiliPlus 关联为协议处理器。
    fn register_bilibili_protocol(&self) -> ApiResponse<ProtocolStatus>;
    /// `POST /api/protocol/bilibili/unregister`：取消 `bilibili://` 关联。
    fn unregister_bilibili_protocol(&self) -> ApiResponse<ProtocolStatus>;
}

/// 基于 `ureq` 的阻塞式实现（在 `spawn_background` 中调用）。
pub struct HttpSettingsApi {
    base: String,
    agent: ureq::Agent,
    /// 后端 `KEYFLUX_TOKEN=` 通告的鉴权 token；`None` = 旧无鉴权行为。
    token: Option<String>,
}

impl HttpSettingsApi {
    /// 对齐 C# 默认超时（10s），无鉴权（兼容旧后端/直连调试）。
    pub fn new(port: u16) -> Self {
        Self::with_timeout(port, Duration::from_secs(10))
    }

    /// 无鉴权 token 的自定义超时构造（保持既有签名）。
    pub fn with_timeout(port: u16, timeout: Duration) -> Self {
        Self::build(port, timeout, None)
    }

    /// 带鉴权 token 的构造：此后所有请求附带 `Authorization: Bearer <token>`。
    pub fn with_token(port: u16, token: &str, timeout: Duration) -> Self {
        Self::build(port, timeout, Some(token.to_string()))
    }

    fn build(port: u16, timeout: Duration, token: Option<String>) -> Self {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(timeout))
            // 非 2xx 也要拿到状态码与响应体（用于解析 {"message":"…"}）
            .http_status_as_error(false)
            .build();
        Self {
            base: format!("http://127.0.0.1:{port}"),
            agent: config.into(),
            token,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}/{}", self.base, path.trim_start_matches('/'))
    }

    /// 有 token 时为请求加 `Authorization: Bearer <token>`；无 token 原样返回。
    fn authorize<B>(&self, request: ureq::RequestBuilder<B>) -> ureq::RequestBuilder<B> {
        match &self.token {
            Some(token) => request.header("Authorization", format!("Bearer {token}")),
            None => request,
        }
    }

    /// 非 2xx 时优先取响应体的 `message` 字段，取不到则回退原始体（对齐 C# `ExtractErrorMessage`）。
    ///
    /// 公开的理由：**HTTP 与 CLI（进程内桥）两个适配器共用**同一份错误提取语义。
    pub fn extract_error(raw: &str) -> String {
        if let Ok(body) = serde_json::from_str::<MessageBody>(raw)
            && !body.message.is_empty()
        {
            return body.message;
        }
        raw.to_string()
    }

    /// 无请求体的 GET。
    fn get<T: for<'de> Deserialize<'de>>(&self, path: &str) -> ApiResponse<T> {
        let url = self.url(path);
        self.finish::<T>(self.authorize(self.agent.get(&url)).call())
    }

    /// 无请求体的 DELETE。
    fn delete<T: for<'de> Deserialize<'de>>(&self, path: &str) -> ApiResponse<T> {
        let url = self.url(path);
        self.finish::<T>(self.authorize(self.agent.delete(&url)).call())
    }

    /// 带 JSON 请求体的 PUT。
    fn put_json<T: for<'de> Deserialize<'de>, B: Serialize>(
        &self,
        path: &str,
        body: &B,
    ) -> ApiResponse<T> {
        let url = self.url(path);
        let payload = match serde_json::to_string(body) {
            Ok(payload) => payload,
            Err(error) => return ApiResponse::transport_error(error.to_string()),
        };
        self.finish::<T>(
            self.authorize(
                self.agent
                    .put(&url)
                    .header("Content-Type", "application/json"),
            )
            .send(payload),
        )
    }

    /// 带 JSON 请求体的 POST。
    fn post_json<T: for<'de> Deserialize<'de>, B: Serialize>(
        &self,
        path: &str,
        body: &B,
    ) -> ApiResponse<T> {
        let url = self.url(path);
        let payload = match serde_json::to_string(body) {
            Ok(payload) => payload,
            Err(error) => return ApiResponse::transport_error(error.to_string()),
        };
        self.finish::<T>(
            self.authorize(
                self.agent
                    .post(&url)
                    .header("Content-Type", "application/json"),
            )
            .send(payload),
        )
    }

    /// 空 JSON 体（`{}`）的 POST。
    fn post_empty<T: for<'de> Deserialize<'de>>(&self, path: &str) -> ApiResponse<T> {
        self.post_json(path, &EmptyJson {})
    }

    /// 统一收口：状态码 + 响应体 → `ApiResponse<T>`；传输层失败折叠为 `status = 0`。
    fn finish<T: for<'de> Deserialize<'de>>(
        &self,
        result: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
    ) -> ApiResponse<T> {
        let mut response = match result {
            Ok(response) => response,
            // 传输层失败（连接被拒/超时）：折叠为 status = 0
            Err(error) => return ApiResponse::transport_error(error.to_string()),
        };

        let status = response.status().as_u16();
        let raw = match response.body_mut().read_to_string() {
            Ok(text) => text,
            Err(error) => return ApiResponse::transport_error(error.to_string()),
        };

        finish_response(status, &raw)
    }
}

/// 状态码 + 原始响应体 → `ApiResponse<T>`。
///
/// **HTTP 与 CLI（进程内桥）两个适配器共用**：传输层只负责拿到 (status, 原始体)，
/// 语义映射只此一份，避免「第二真源」。
pub fn finish_response<T: for<'de> Deserialize<'de>>(status: u16, raw: &str) -> ApiResponse<T> {
    if (200..300).contains(&status) {
        if raw.trim().is_empty() {
            // 空体：尝试以默认值构造（如 EmptyJson）
            match serde_json::from_str::<T>("{}") {
                Ok(value) => ApiResponse::ok(status, value, raw),
                Err(_) => ApiResponse {
                    success: true,
                    status,
                    value: None,
                    error_message: None,
                    raw_body: raw.to_string(),
                },
            }
        } else {
            match serde_json::from_str::<T>(raw) {
                Ok(value) => ApiResponse::ok(status, value, raw),
                Err(error) => ApiResponse::http_error(status, error.to_string(), raw),
            }
        }
    } else {
        ApiResponse::http_error(status, HttpSettingsApi::extract_error(raw), raw)
    }
}

impl SettingsApi for HttpSettingsApi {
    fn health_check(&self) -> bool {
        self.authorize(self.agent.get(self.url("health")))
            .call()
            .map(|response| response.status().is_success())
            .unwrap_or(false)
    }

    fn get_config(&self) -> ApiResponse<Config> {
        self.get("config")
    }

    fn save_config(&self, config: &Config) -> ApiResponse<MessageBody> {
        self.put_json("config", config)
    }

    fn send_server_command(&self, id: i32) -> ApiResponse<EmptyJson> {
        self.post_empty(&format!("server/command/{id}"))
    }

    fn get_behaviors(&self) -> ApiResponse<BehaviorCatalogResponse> {
        self.get("api/behaviors")
    }

    fn get_plugins(&self) -> ApiResponse<PluginListResponse> {
        self.get("api/plugins")
    }

    /// multipart 上传（`file` 字段携带 zip 字节）。手工拼装 body：
    /// ureq 无内建 multipart 构造器，而该端点只接受 `file` 一个字段 ⇒ 直接构造最稳。
    fn import_plugin(&self, zip: &[u8], file_name: &str) -> ApiResponse<PluginManifest> {
        const BOUNDARY: &str = "----KeyFluxPluginBoundary7f3a1c";

        let url = self.url("api/plugins/import");
        let head = format!(
            "--{BOUNDARY}\r\n\
             Content-Disposition: form-data; name=\"file\"; filename=\"{file_name}\"\r\n\
             Content-Type: application/octet-stream\r\n\r\n"
        );
        let mut body: Vec<u8> = Vec::with_capacity(zip.len() + head.len() + 64);
        body.extend_from_slice(head.as_bytes());
        body.extend_from_slice(zip);
        body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());

        self.finish::<PluginManifest>(
            self.authorize(self.agent.post(&url).header(
                "Content-Type",
                format!("multipart/form-data; boundary={BOUNDARY}"),
            ))
            .send(body),
        )
    }

    fn delete_plugin(&self, id: &str) -> ApiResponse<MessageBody> {
        self.delete(&format!("api/plugins/{id}"))
    }

    fn get_plugin_settings(&self, id: &str) -> ApiResponse<PluginSettingsResponse> {
        self.get(&format!("api/plugins/{id}/settings"))
    }

    fn save_plugin_settings(
        &self,
        id: &str,
        values: &BTreeMap<String, String>,
    ) -> ApiResponse<MessageBody> {
        self.put_json(
            &format!("api/plugins/{id}/settings"),
            &PluginSettingsRequest {
                values: values.clone(),
            },
        )
    }

    fn get_raw_text(&self, path: &str) -> ApiResponse<String> {
        let url = self.url(path);
        let mut response = match self.authorize(self.agent.get(&url)).call() {
            Ok(response) => response,
            Err(error) => return ApiResponse::transport_error(error.to_string()),
        };
        let status = response.status().as_u16();
        let raw = match response.body_mut().read_to_string() {
            Ok(text) => text,
            Err(error) => return ApiResponse::transport_error(error.to_string()),
        };
        if (200..300).contains(&status) {
            ApiResponse {
                success: true,
                status,
                value: Some(raw.clone()),
                error_message: None,
                raw_body: raw,
            }
        } else {
            let message = Self::extract_error(&raw);
            ApiResponse::http_error(status, message, raw)
        }
    }

    fn base_url(&self) -> String {
        self.base.clone()
    }

    fn test_selected_action(
        &self,
        content: &str,
        is_file: bool,
        selected_action: Option<&crate::models::SelectedAction>,
        match_types: Option<&[crate::models::MatchType]>,
    ) -> ApiResponse<SelectedActionTestResponse> {
        // 请求体对齐 Go `selectedActionTestRequest`（编辑中快照优先，缺省回退磁盘配置）
        let body = serde_json::json!({
            "content": content,
            "isFile": is_file,
            "selectedAction": selected_action,
            "matchTypes": match_types,
        });
        self.post_json("api/selected-action/test", &body)
    }

    fn play_selected_action(&self, type_id: &str) -> ApiResponse<EmptyJson> {
        self.post_json(
            "api/selected-action/play",
            &serde_json::json!({ "typeId": type_id }),
        )
    }

    fn create_behavior(
        &self,
        pack: &crate::models::BehaviorPack,
    ) -> ApiResponse<crate::models::BehaviorPack> {
        self.post_json("api/behaviors", pack)
    }

    fn update_behavior(
        &self,
        id: &str,
        pack: &crate::models::BehaviorPack,
    ) -> ApiResponse<crate::models::BehaviorPack> {
        self.put_json(&format!("api/behaviors/{id}"), pack)
    }

    fn delete_behavior(&self, id: &str) -> ApiResponse<MessageBody> {
        self.delete(&format!("api/behaviors/{id}"))
    }

    fn apply_behaviors(&self) -> ApiResponse<MessageBody> {
        self.post_empty("api/behaviors/apply")
    }

    fn get_bilibili_protocol(&self) -> ApiResponse<ProtocolStatus> {
        self.get("api/protocol/bilibili")
    }

    fn register_bilibili_protocol(&self) -> ApiResponse<ProtocolStatus> {
        self.post_empty("api/protocol/bilibili/register")
    }

    fn unregister_bilibili_protocol(&self) -> ApiResponse<ProtocolStatus> {
        self.post_empty("api/protocol/bilibili/unregister")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transport_error_has_zero_status() {
        let r: ApiResponse<Config> = ApiResponse::transport_error("connection refused");
        assert!(!r.success);
        assert_eq!(r.status, 0, "传输层失败必须折叠为 status=0");
        assert!(r.value.is_none());
        assert_eq!(r.error_message.as_deref(), Some("connection refused"));
    }

    #[test]
    fn message_body_restart_failed_is_optional() {
        // 旧后端无该字段 ⇒ None，视同成功
        let old: MessageBody = serde_json::from_str(r#"{"message":"ok"}"#).unwrap();
        assert_eq!(old.message, "ok");
        assert_eq!(old.restart_failed, None);

        let new: MessageBody =
            serde_json::from_str(r#"{"message":"ok","restartFailed":true}"#).unwrap();
        assert_eq!(new.restart_failed, Some(true));
    }

    #[test]
    fn extract_error_prefers_message_field() {
        assert_eq!(
            HttpSettingsApi::extract_error(r#"{"message":"保存失败: 校验不通过"}"#),
            "保存失败: 校验不通过"
        );
        // 非 JSON：回退原始体
        assert_eq!(HttpSettingsApi::extract_error("boom"), "boom");
        // JSON 但无 message：回退原始体
        assert_eq!(
            HttpSettingsApi::extract_error(r#"{"other":1}"#),
            r#"{"other":1}"#
        );
    }

    #[test]
    fn plugin_settings_request_serializes_values() {
        // ⚠️ 有序映射：同一份值表多次序列化逐字节可复现（诊断/测试都更稳）
        let values = BTreeMap::from([(
            "everything_search:es_path".to_string(),
            "C:\\es.exe".to_string(),
        )]);
        let body = serde_json::to_value(PluginSettingsRequest { values }).unwrap();
        assert_eq!(body["values"]["everything_search:es_path"], "C:\\es.exe");
    }

    /// 本地假 HTTP 服务：接受一个请求，读完整头与 Content-Length body，
    /// 回 200 + 传入响应体，并返回原始请求头供断言。
    fn serve_once(body: &'static str) -> (u16, std::thread::JoinHandle<String>) {
        use std::io::{BufRead as _, Read as _, Write as _};
        use std::net::TcpListener;
        use std::time::{Duration as StdDuration, Instant};

        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind mock server");
        listener
            .set_nonblocking(true)
            .expect("set mock listener nonblocking");
        let port = listener.local_addr().expect("mock server addr").port();
        let handle = std::thread::spawn(move || {
            let deadline = Instant::now() + StdDuration::from_secs(5);
            let (stream, _) = loop {
                match listener.accept() {
                    Ok(pair) => break pair,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(Instant::now() < deadline, "mock server 等待客户端连接超时");
                        std::thread::sleep(StdDuration::from_millis(5));
                    }
                    Err(error) => panic!("mock server accept 失败: {error}"),
                }
            };
            stream
                .set_nonblocking(false)
                .expect("set mock stream blocking");
            stream
                .set_read_timeout(Some(StdDuration::from_secs(5)))
                .expect("set mock stream read timeout");

            let mut writer = stream.try_clone().expect("clone mock stream");
            let mut reader = std::io::BufReader::new(stream);
            let mut head = String::new();
            loop {
                let mut line = String::new();
                let read = reader.read_line(&mut line).expect("read mock request head");
                assert!(read > 0, "客户端未发完请求头: {head}");
                head.push_str(&line);
                if line == "\r\n" {
                    break;
                }
            }
            let content_length = head
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    if !name.eq_ignore_ascii_case("Content-Length") {
                        return None;
                    }
                    value.trim().parse::<usize>().ok()
                })
                .unwrap_or(0);
            if content_length > 0 {
                let mut request_body = vec![0u8; content_length];
                reader
                    .read_exact(&mut request_body)
                    .expect("read mock request body");
            }

            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            writer
                .write_all(response.as_bytes())
                .expect("write mock response");
            let _ = writer.flush();
            head
        });
        (port, handle)
    }

    fn captured_request(call: impl FnOnce(&HttpSettingsApi)) -> String {
        let (port, handle) = serve_once("{}");
        let api = HttpSettingsApi::with_token(port, "unit-token", Duration::from_secs(2));
        call(&api);
        handle.join().expect("mock server 线程应正常结束")
    }

    fn has_bearer(request: &str, token: &str) -> bool {
        let expected = format!("Authorization: Bearer {token}");
        request
            .lines()
            .any(|line| line.eq_ignore_ascii_case(&expected))
    }

    #[test]
    fn with_token_attaches_bearer_to_every_http_call() {
        let request = captured_request(|api| {
            let _ = api.get_raw_text("probe");
        });
        assert!(
            has_bearer(&request, "unit-token"),
            "GET 未带鉴权头:\n{request}"
        );

        let request = captured_request(|api| {
            assert!(api.health_check());
        });
        assert!(
            has_bearer(&request, "unit-token"),
            "health_check 未带鉴权头:\n{request}"
        );

        let request = captured_request(|api| {
            let _ = api.delete_plugin("demo");
        });
        assert!(
            has_bearer(&request, "unit-token"),
            "DELETE 未带鉴权头:\n{request}"
        );

        let request = captured_request(|api| {
            let _ = api.save_plugin_settings("demo", &BTreeMap::new());
        });
        assert!(
            has_bearer(&request, "unit-token"),
            "PUT 未带鉴权头:\n{request}"
        );

        let request = captured_request(|api| {
            let _ = api.send_server_command(2);
        });
        assert!(
            has_bearer(&request, "unit-token"),
            "POST 未带鉴权头:\n{request}"
        );

        let request = captured_request(|api| {
            let _ = api.import_plugin(b"zip-bytes", "demo.zip");
        });
        assert!(
            has_bearer(&request, "unit-token"),
            "multipart POST 未带鉴权头:\n{request}"
        );
    }

    #[test]
    fn without_token_omits_authorization_header() {
        let (port, handle) = serve_once("{}");
        let api = HttpSettingsApi::new(port);
        let response = api.get_raw_text("probe");
        assert_eq!(response.status, 200);
        let request = handle.join().expect("mock server 线程应正常结束");
        assert!(
            !request
                .lines()
                .any(|line| line.to_ascii_lowercase().starts_with("authorization:")),
            "无 token 不应附加鉴权头:\n{request}"
        );
    }
}
