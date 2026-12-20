//! KeyFlux 插件宿主的进程监督骨架。
//!
//! P0 只实现 stdio 进程、握手、请求/响应和基本日志；
//! Windows Job Object、受限令牌、AppContainer、超时 kill 在 P1/P2 补齐。
//! 这里刻意不依赖 kf-engine：宿主通过 HostApi trait 与引擎能力解耦。

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::io::AsRawHandle;
#[cfg(windows)]
use windows::Win32::Foundation::HANDLE;
#[cfg(windows)]
use windows::Win32::System::JobObjects::{
    JobObjectExtendedLimitInformation, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};

use kf_plugin_protocol::{
    write_frame, HelloParams, HelloResult, RpcRequest, RpcResponse, PROTOCOL_VERSION,
};
use serde_json::Value;

#[derive(Debug)]
pub enum HostError {
    Spawn(String),
    Io(String),
    Timeout(String),
    Protocol(String),
    Rpc { code: i64, message: String },
}

impl std::fmt::Display for HostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Spawn(e) => write!(f, "spawn failed: {e}"),
            Self::Io(e) => write!(f, "io: {e}"),
            Self::Timeout(e) => write!(f, "timeout: {e}"),
            Self::Protocol(e) => write!(f, "protocol: {e}"),
            Self::Rpc { code, message } => write!(f, "rpc {code}: {message}"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct PluginSpec {
    pub id: String,
    pub exe: std::path::PathBuf,
    pub args: Vec<String>,
    pub timeout: Duration,
    /// 已解析的权限字符串；HostApi 实现据此做二次校验。
    pub permissions: Vec<String>,
}

/// 插件 -> 宿主的反向能力通道。
///
/// 实现方负责权限校验并把结果返给插件；未实现的宿主用 NoopHostApi。
pub trait HostApi: Send + Sync {
    fn call(
        &self,
        plugin_id: &str,
        permissions: &[String],
        method: &str,
        params: Value,
    ) -> Result<Value, HostError>;
}

pub struct NoopHostApi;

impl HostApi for NoopHostApi {
    fn call(
        &self,
        _plugin_id: &str,
        _permissions: &[String],
        _method: &str,
        _params: Value,
    ) -> Result<Value, HostError> {
        Err(HostError::Rpc {
            code: -32004,
            message: "host api unavailable".to_string(),
        })
    }
}

fn send_buf(tx: &Sender<Vec<u8>>, buf: Vec<u8>) -> Result<(), HostError> {
    tx.send(buf)
        .map_err(|_| HostError::Io("plugin stdin closed".to_string()))
}

impl PluginSpec {
    pub fn new(id: impl Into<String>, exe: impl Into<std::path::PathBuf>) -> Self {
        Self {
            id: id.into(),
            exe: exe.into(),
            args: Vec::new(),
            timeout: Duration::from_secs(5),
            permissions: Vec::new(),
        }
    }
}

struct PluginProcess {
    child: Child,
    stdin_tx: Sender<Vec<u8>>,
    stdout_rx: Receiver<String>,
    next_id: u64,
    timeout: Duration,
    plugin_id: String,
    permissions: Vec<String>,
    host_api: Arc<dyn HostApi>,
    #[cfg(windows)]
    job: Option<HANDLE>,
}

impl Drop for PluginProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        #[cfg(windows)]
        if let Some(job) = self.job.take() {
            let _ = kf_win::api::CloseHandle(job);
        }
    }
}

#[cfg(windows)]
fn create_job() -> Result<HANDLE, HostError> {
    let job = kf_win::api::CreateJobObjectW(None, None)
        .map_err(|e| HostError::Spawn(format!("CreateJobObjectW: {e}")))?;
    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let size = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
    if let Err(e) = kf_win::api::SetInformationJobObject(
        job,
        JobObjectExtendedLimitInformation,
        &info as *const _ as *const _,
        size,
    ) {
        let _ = kf_win::api::CloseHandle(job);
        return Err(HostError::Spawn(format!("SetInformationJobObject: {e}")));
    }
    Ok(job)
}

/// 插件 stderr 行处理器（宿主引擎可注入以接入统一日志）；未设置时退回 eprintln!。
static STDERR_HANDLER: std::sync::OnceLock<Box<dyn Fn(String) + Send + Sync>> =
    std::sync::OnceLock::new();

/// 设置插件 stderr 行处理器（只能设置一次；重复设置静默忽略）。
pub fn set_stderr_handler(handler: impl Fn(String) + Send + Sync + 'static) {
    let _ = STDERR_HANDLER.set(Box::new(handler));
}

impl PluginProcess {
    fn spawn(spec: &PluginSpec, host_api: Arc<dyn HostApi>) -> Result<Self, HostError> {
        #[cfg(windows)]
        let job = create_job()?;

        let mut command = Command::new(&spec.exe);
        command
            .args(&spec.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW | CREATE_SUSPENDED：先挂起创建，入 Job 后再恢复，
            // 防止插件在 AssignProcessToJobObject 之前创建逃逸的子进程。
            command.creation_flags(0x0800_0000 | 0x0000_0004);
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(e) => {
                #[cfg(windows)]
                let _ = kf_win::api::CloseHandle(job);
                return Err(HostError::Spawn(format!("{}: {e}", spec.exe.display())));
            }
        };

        #[cfg(windows)]
        {
            let process = HANDLE(child.as_raw_handle() as _);
            if let Err(e) = kf_win::api::AssignProcessToJobObject(job, process) {
                let _ = child.kill();
                let _ = child.wait();
                let _ = kf_win::api::CloseHandle(job);
                return Err(HostError::Spawn(format!("AssignProcessToJobObject: {e}")));
            }
            if let Err(e) = kf_win::api::resume_process_threads(child.id()) {
                let _ = child.kill();
                let _ = child.wait();
                let _ = kf_win::api::CloseHandle(job);
                return Err(HostError::Spawn(format!("ResumeThread: {e}")));
            }
        }

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| HostError::Spawn("stdin unavailable".to_string()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| HostError::Spawn("stdout unavailable".to_string()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| HostError::Spawn("stderr unavailable".to_string()))?;

        let (tx, rx): (Sender<String>, Receiver<String>) = mpsc::channel();
        // 独立写线程：插件不读 stdin 时写管道会阻塞；请求线程必须仍能按 deadline 超时返回。
        let (stdin_tx, stdin_rx) = mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            let mut stdin = stdin;
            while let Ok(bytes) = stdin_rx.recv() {
                if stdin.write_all(&bytes).is_err() || stdin.flush().is_err() {
                    break;
                }
            }
        });
        let stderr_plugin_id = spec.id.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                let text = format!("[plugin {stderr_plugin_id}] {line}");
                match STDERR_HANDLER.get() {
                    Some(handler) => handler(text),
                    None => eprintln!("{text}"),
                }
            }
        });

        Ok(Self {
            child,
            stdin_tx,
            stdout_rx: rx,
            next_id: 1,
            timeout: spec.timeout,
            plugin_id: spec.id.clone(),
            permissions: spec.permissions.clone(),
            host_api,
            #[cfg(windows)]
            job: Some(job),
        })
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value, HostError> {
        let id = format!("{}", self.next_id);
        self.next_id += 1;
        let req = RpcRequest::new(id.clone(), method, params);
        let deadline = Instant::now() + self.timeout;
        let mut payload = Vec::new();
        write_frame(&mut payload, &req).map_err(|e| HostError::Io(e.to_string()))?;
        send_buf(&self.stdin_tx, payload)?;

        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(HostError::Timeout(format!("timeout waiting {method}")));
            }
            let line = self
                .stdout_rx
                .recv_timeout(remaining)
                .map_err(|_| HostError::Timeout(format!("timeout waiting {method}")))?;
            let value: Value = serde_json::from_str(&line)
                .map_err(|e| HostError::Protocol(format!("invalid json: {e}")))?;
            // 插件主动发来的 host.* 请求：先应答，再继续等自己的响应。
            let host_method = value
                .get("method")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            if let Some(host_method) = host_method {
                let req: RpcRequest = serde_json::from_value(value)
                    .map_err(|e| HostError::Protocol(format!("bad host request: {e}")))?;
                let response = match self.host_api.call(
                    &self.plugin_id,
                    &self.permissions,
                    &host_method,
                    req.params,
                ) {
                    Ok(result) => RpcResponse::result(req.id, result),
                    Err(HostError::Rpc { code, message }) => {
                        RpcResponse::error(req.id, code, message)
                    }
                    Err(error) => RpcResponse::error(req.id, -32004, error.to_string()),
                };
                let mut payload = Vec::new();
                write_frame(&mut payload, &response).map_err(|e| HostError::Io(e.to_string()))?;
                send_buf(&self.stdin_tx, payload)?;
                continue;
            }
            let resp: RpcResponse = serde_json::from_value(value)
                .map_err(|e| HostError::Protocol(format!("invalid response: {e}")))?;
            if resp.id != id {
                continue;
            }
            if let Some(err) = resp.error {
                return Err(HostError::Rpc {
                    code: err.code,
                    message: err.message,
                });
            }
            return Ok(resp.result.unwrap_or(Value::Null));
        }
    }

    fn handshake(&mut self, spec: &PluginSpec) -> Result<(), HostError> {
        let params = HelloParams {
            protocol: PROTOCOL_VERSION,
            host: "KeyFlux/0.1.0".to_string(),
            locale: "zh-CN".to_string(),
        };
        let result = self.request("plugin.hello", serde_json::to_value(params).unwrap())?;
        let hello: HelloResult = serde_json::from_value(result)
            .map_err(|e| HostError::Protocol(format!("bad hello result: {e}")))?;
        if hello.protocol != PROTOCOL_VERSION {
            return Err(HostError::Protocol(format!(
                "protocol mismatch: plugin={} host={}",
                hello.protocol, PROTOCOL_VERSION
            )));
        }
        let _ = self.request("plugin.init", serde_json::json!({ "pluginId": spec.id }))?;
        Ok(())
    }
}

/// 子进程是否已退出（`try_wait` 非阻塞：活着 `Ok(None)`，退出 `Ok(Some(_))`，
/// 查询失败按已死处理）。
fn child_is_stale(child: &mut Child) -> bool {
    match child.try_wait() {
        Ok(None) => false,
        Ok(Some(_)) => true,
        Err(_) => true,
    }
}

/// 一个极简的宿主监督器：按 id 管理插件进程。
pub struct PluginSupervisor {
    specs: HashMap<String, PluginSpec>,
    processes: HashMap<String, PluginProcess>,
    host_api: Arc<dyn HostApi>,
}

impl Default for PluginSupervisor {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginSupervisor {
    pub fn new() -> Self {
        Self {
            specs: HashMap::new(),
            processes: HashMap::new(),
            host_api: Arc::new(NoopHostApi),
        }
    }

    /// 注入宿主能力实现（kf-engine 在启动时调用）。
    pub fn with_host_api(host_api: Arc<dyn HostApi>) -> Self {
        Self {
            specs: HashMap::new(),
            processes: HashMap::new(),
            host_api,
        }
    }

    pub fn register(&mut self, spec: PluginSpec) {
        self.specs.insert(spec.id.clone(), spec);
    }

    pub fn is_running(&self, id: &str) -> bool {
        self.processes.contains_key(id)
    }

    pub fn ensure_started(&mut self, id: &str) -> Result<(), HostError> {
        // 🔴 必须检查进程**是否还活着**，不能只看表里有没有记录。
        //
        // 插件自己退出（panic、exit(0)、被任务管理器结束）后，表里仍留着它的
        // 记录，但管道已经断了。原来的写法只判 contains_key ⇒ 引擎会一直向
        // 死进程发请求，每次等满 5 秒超时才失败，用户看到的是「插件卡死」。
        //
        // try_wait 是非阻塞的：活着返回 Ok(None)，已退出返回 Ok(Some(_))。
        // 已退出就丢掉旧记录、重新拉起。
        let stale = match self.processes.get_mut(id) {
            Some(process) => child_is_stale(&mut process.child),
            None => true, // 压根没启动过
        };
        if !stale {
            return Ok(());
        }
        // 清掉陈旧记录（stop 会 kill + wait，对已死进程是空操作）。
        self.stop(id);
        let spec = self
            .specs
            .get(id)
            .cloned()
            .ok_or_else(|| HostError::Spawn(format!("unknown plugin: {id}")))?;
        let mut process = PluginProcess::spawn(&spec, Arc::clone(&self.host_api))?;
        process.handshake(&spec)?;
        self.processes.insert(id.to_string(), process);
        Ok(())
    }

    pub fn call(&mut self, id: &str, method: &str, params: Value) -> Result<Value, HostError> {
        self.ensure_started(id)?;
        let result = {
            let process = self
                .processes
                .get_mut(id)
                .ok_or_else(|| HostError::Spawn(format!("unknown plugin: {id}")))?;
            process.request(method, params)
        };
        if let Err(HostError::Timeout(_)) = &result {
            self.stop(id);
        }
        result
    }

    pub fn call_action(&mut self, id: &str, action_id: &str) -> Result<(), HostError> {
        self.call(
            id,
            "plugin.action",
            serde_json::json!({ "action_id": action_id }),
        )
        .map(|_| ())
    }

    pub fn send_event(&mut self, id: &str, event: Value) -> Result<(), HostError> {
        self.call(id, "plugin.event", event).map(|_| ())
    }

    pub fn stop(&mut self, id: &str) {
        if let Some(mut process) = self.processes.remove(id) {
            // 直接 kill：stop 通常发生在超时/崩溃路径，不能再等一个可能挂死的 RPC。
            let _ = process.child.kill();
            let _ = process.child.wait();
        }
    }

    pub fn shutdown_all(&mut self) {
        let ids: Vec<String> = self.processes.keys().cloned().collect();
        for id in ids {
            self.stop(&id);
        }
    }
}

impl Drop for PluginSupervisor {
    fn drop(&mut self) {
        self.shutdown_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_defaults() {
        let spec = PluginSpec::new("hello", "hello.exe");
        assert_eq!(spec.timeout, Duration::from_secs(5));
    }

    /// 子进程存活/退出判定：`ensure_started` 的 stale 分支。
    ///
    /// 2026-12-12 修的缺陷：原实现只判 `processes.contains_key(id)`，
    /// 插件自己退出后记录仍在，引擎会一直向死进程发请求。`ensure_started`
    /// 现在用 `try_wait` 判 stale —— 这里直接验证该判定的两种结果。
    #[cfg(windows)]
    #[test]
    fn child_is_stale_distinguishes_alive_and_exited_processes() {
        // 已退出：cmd /c exit 立刻结束，轮询等它退出
        let mut dead = Command::new("cmd")
            .args(["/c", "exit"])
            .spawn()
            .expect("spawn cmd");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !child_is_stale(&mut dead) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(child_is_stale(&mut dead), "已退出的子进程必须判 stale");
        let _ = dead.wait();

        // 存活：ping 自己 10 秒（不依赖 timeout.exe 的交互/权限行为）
        let mut alive = Command::new("cmd")
            .args(["/c", "ping", "-n", "10", "127.0.0.1"])
            .stdout(Stdio::null())
            .spawn()
            .expect("spawn ping");
        assert!(!child_is_stale(&mut alive), "存活子进程不应判 stale");
        let _ = alive.kill();
        let _ = alive.wait();
    }

    /// 握手失败（无法完成协议的进程）必须返回错误而不挂住，且可重复调用。
    ///
    /// 注意：`handshake` 失败时进程不会写入 `processes`（见 `ensure_started`），
    /// 所以这条只覆盖「握手失败不挂住」；已握手进程退出后的 stale 判定由
    /// `child_is_stale_distinguishes_alive_and_exited_processes` 覆盖。
    #[cfg(windows)]
    #[test]
    fn handshake_failure_returns_error_without_hanging() {
        // 用 cmd /c exit 做一个「起来就退」的插件。
        let mut spec = PluginSpec::new("flaky", "cmd.exe");
        spec.args = vec!["/c".to_string(), "exit".to_string()];
        spec.timeout = Duration::from_millis(300);

        let mut sup = PluginSupervisor::new();
        sup.register(spec.clone());

        // 第一次调用：握手必然失败（进程立刻退出），返回错误但不 panic。
        let _ = sup.call("flaky", "plugin.hello", serde_json::json!({}));

        // 第二次调用必须重新尝试启动，而不是向死进程发请求。
        let r = sup.call("flaky", "plugin.hello", serde_json::json!({}));
        assert!(
            r.is_err(),
            "对已退出且无法握手的插件，调用应返回错误而不是挂住"
        );
    }

    /// 未知插件必须报「unknown plugin」，不能 panic。
    #[test]
    fn unknown_plugin_reports_error() {
        let mut sup = PluginSupervisor::new();
        let r = sup.call("nope", "plugin.hello", serde_json::json!({}));
        match r {
            Err(HostError::Spawn(msg)) => assert!(msg.contains("unknown plugin"), "{msg}"),
            other => panic!("应报 unknown plugin，实际 {other:?}"),
        }
    }

    /// stop 对未启动过的插件是空操作（不能 panic）。
    #[test]
    fn stop_unknown_plugin_is_noop() {
        let mut sup = PluginSupervisor::new();
        sup.stop("never_started");
    }
}
