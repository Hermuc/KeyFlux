//! 后端会话：连接 `settings.exe`（现行 Rust 后端），并读取端口通告。
//!
//! 严格对齐 `config-ui-avalonia/Services/BackendSession.cs`：
//!
//! | 项 | 契约 |
//! |---|---|
//! | 子进程模式（默认） | 拉起 `settings.exe --headless`，从 **stdout 首行** `KEYFLUX_PORT=<端口>` 读实际端口（12333 被占用时 Go 侧退到随机端口，**必须按通告端口连接**）|
//! | 直连模式 | `--port <N>`，连接已运行的后端（开发调试/冒烟）；token 取 `--token <token>` 或环境变量 `KEYFLUX_HTTP_TOKEN` |
//! | 鉴权 token | stdout 第二行 `KEYFLUX_TOKEN=<64 位小写十六进制>`；除 `GET /health` 外所有 HTTP 端点要求 `Authorization: Bearer <token>` |
//! | 端口通告超时 | 20s（`BackendSession.cs:42`）|
//! | 健康轮询超时 | 15s（`:45`），间隔 25ms（`:477`），探测 `GET /health` |
//! | 后端定位 | `--settings-exe` / `--backend-dir` 优先；缺省尝试 `<exe目录>\settings.exe` → `<exe目录>\..\settings.exe`（`:340-341`）|
//! | 工作目录 | 缺省 = settings.exe 所在目录（Go 依赖相对 `../data`、`./site`、`./templates`）|
//! | 协议串 | `KEYFLUX_GUI_READY port=<p> elapsed_ms=<n>`（`:MainViewModel.cs:134`）、`KEYFLUX_BACKEND_EXITED code=<n>`（`:444`）|
//!
//! 子进程回收：除 `Drop` 终止子进程外，已用 **Job Object**（`crate::platform::job`，
//! `KILL_ON_JOB_CLOSE` + `BREAKAWAY_OK`）保证 GUI 被强杀时由 OS 连带回收后端进程树；
//! `BREAKAWAY_OK` 允许保存时以 `CREATE_BREAKAWAY_FROM_JOB` 重启的 KeyFlux **脱离**本 Job
//! （关面板不杀托盘程序）。
//!
//! **有意忽略的返回值**（审查报告 #3 的复核结论）：`let _ = child.kill()` / `let _ = child.wait()`
//! （含 `Drop`，共 4 处）是**刻意**的，不是漏处理 —— 子进程可能已自行退出（`kill` 报错属正常
//! 竞态）、`wait` 仅用于回收僵尸；进程树的兜底回收由 Job Object 负责，此处没有可做的补救动作。
//! 真正的失败经 `KEYFLUX_BACKEND_EXITED`（见上表）上报。**勿改成 `unwrap`/`expect`**：
//! 「关窗时后端已死」是常态，panic 会把正常退出变成崩溃。（`job.assign` 的忽略已在其调用点
//! 注明「失败降级为无 Job 运行」。）

use std::io::{BufRead, BufReader};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use super::api::{HttpSettingsApi, SettingsApi};
use super::transport;
use crate::platform::job::JobObject;

/// 端口通告前缀（**契约串，禁改**）。
pub const PORT_PREFIX: &str = "KEYFLUX_PORT=";
/// 鉴权 token 通告前缀（**契约串，禁改**）。
pub const TOKEN_PREFIX: &str = "KEYFLUX_TOKEN=";
/// GUI 就绪标记（**契约串，禁改**）。
pub const GUI_READY_PREFIX: &str = "KEYFLUX_GUI_READY";
/// 后端意外退出标记（**契约串，禁改**）。
pub const BACKEND_EXITED_PREFIX: &str = "KEYFLUX_BACKEND_EXITED";
/// headless 启动开关。
pub const HEADLESS_FLAG: &str = "--headless";

/// settings.exe 文件名（部署契约：与 Go 产物同名，不改）。
pub const SETTINGS_EXE: &str = "settings.exe";

/// 从一行 stdout 解析端口通告（`KEYFLUX_PORT=12333`）。
pub fn parse_port_line(line: &str) -> Option<u16> {
    let rest = line.trim().strip_prefix(PORT_PREFIX)?;
    rest.trim().parse::<u16>().ok()
}

/// 校验 token 本体：去空白后必须是 64 位十六进制，返回去空白后的原串。
fn parse_token_value(raw: &str) -> Option<String> {
    let token = raw.trim();
    (token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| token.to_string())
}

/// 从一行 stdout 解析鉴权 token 通告（`KEYFLUX_TOKEN=<64 位十六进制>`）。
pub fn parse_token_line(line: &str) -> Option<String> {
    let rest = line.trim().strip_prefix(TOKEN_PREFIX)?;
    parse_token_value(rest)
}

/// 会话启动参数（对齐 C# `BackendSessionOptions`）。
#[derive(Debug, Clone)]
pub struct BackendSessionOptions {
    /// 非空时直连该端口（不拉起子进程）。
    pub direct_port: Option<u16>,
    /// 直连模式鉴权 token（`--token <64 位十六进制>`；缺省可回退环境变量 `KEYFLUX_HTTP_TOKEN`）。
    pub token: Option<String>,
    /// settings.exe 路径（子进程模式）。
    pub settings_exe_path: Option<PathBuf>,
    /// settings.exe 工作目录。
    pub working_directory: Option<PathBuf>,
    /// 等待 `KEYFLUX_PORT=` 通告行的超时。
    pub port_announce_timeout: Duration,
    /// 健康轮询超时。
    pub ready_timeout: Duration,
}

impl Default for BackendSessionOptions {
    fn default() -> Self {
        Self {
            direct_port: None,
            token: None,
            settings_exe_path: None,
            working_directory: None,
            port_announce_timeout: Duration::from_secs(20),
            ready_timeout: Duration::from_secs(15),
        }
    }
}

impl BackendSessionOptions {
    /// 解析启动参数（对齐 C# `Parse`，含"每项消费后一个参数"的语义）：
    /// `--port <N>` / `--token <token>` / `--settings-exe <路径>` / `--backend-dir <目录>`。
    /// `--token` 只接受合法 64 位十六进制；无效或缺值忽略（保持无鉴权直连行为）。
    pub fn parse(args: &[String]) -> Self {
        let mut options = Self::default();
        let mut index = 0;
        // 与 C# 一致：只在还有下一个参数时才判定（避免越界）
        while index + 1 < args.len() {
            match args[index].as_str() {
                "--port" => {
                    if let Ok(port) = args[index + 1].parse::<u16>() {
                        options.direct_port = Some(port);
                        index += 1;
                    }
                }
                "--token" => {
                    if let Some(token) = parse_token_value(&args[index + 1]) {
                        options.token = Some(token);
                        index += 1;
                    }
                }
                "--settings-exe" => {
                    options.settings_exe_path = Some(PathBuf::from(&args[index + 1]));
                    index += 1;
                }
                "--backend-dir" => {
                    options.working_directory = Some(PathBuf::from(&args[index + 1]));
                    index += 1;
                }
                _ => {}
            }
            index += 1;
        }
        options
    }
}

/// 缺省候选路径：`<exe目录>\settings.exe` → `<exe目录>\..\settings.exe`（对齐 `:340-341`）。
pub fn settings_exe_candidates(exe_dir: &Path) -> Vec<PathBuf> {
    vec![
        exe_dir.join(SETTINGS_EXE),
        exe_dir.join("..").join(SETTINGS_EXE),
    ]
}

/// 词法归一（Go `filepath.Clean` 口径）：消解 `.` 与 `..` 组件。
///
/// 必须在「对解析结果做 `parent()` 链推导」之前调用 —— `Path::parent` 是纯词法
/// 操作，`bin\ui\..\settings.exe` 连续两次 `parent()` 会落在 `bin\ui` 而非部署根
/// （2026-09-29 实测：使用指南直读因此落空，回退后端后 404 ⇒ 空态 banner）。
/// 刻意不用 `fs::canonicalize`：它会引入 `\\?\` 前缀，可能泄漏进展示与派生路径。
fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// 解析 settings.exe 路径：显式优先，否则按候选顺序取第一个存在的。
/// 返回值**已归一**（消费方普遍对其做 `parent()` 链推导，见 `resolve_deployment_root`）。
pub fn resolve_settings_exe(options: &BackendSessionOptions, exe_dir: &Path) -> Option<PathBuf> {
    if let Some(explicit) = &options.settings_exe_path {
        return Some(normalize_lexical(explicit));
    }
    settings_exe_candidates(exe_dir)
        .into_iter()
        .find(|candidate| candidate.is_file())
        .as_deref()
        .map(normalize_lexical)
}

/// 后端会话失败原因（对齐 C# 的 `FailureReason` 文案语义）。
#[derive(Debug, Clone)]
pub enum BackendError {
    /// 未找到 settings.exe。
    NotFound { searched: Vec<PathBuf> },
    /// 启动子进程失败。
    SpawnFailed(String),
    /// 等待端口通告超时。
    PortAnnounceTimeout,
    /// 等待鉴权 token 通告超时（或子进程提前退出）。
    TokenMissing,
    /// 健康探测超时。
    NotReady { port: u16 },
}

impl std::fmt::Display for BackendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound { searched } => {
                let list = searched
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join("; ");
                write!(f, "未找到 settings.exe (查找位置: {list})")
            }
            Self::SpawnFailed(reason) => write!(f, "启动 settings.exe 失败: {reason}"),
            Self::PortAnnounceTimeout => {
                write!(f, "等待 settings.exe 通告端口超时 (未见 KEYFLUX_PORT= 行)")
            }
            Self::TokenMissing => {
                write!(
                    f,
                    "等待 settings.exe 通告鉴权 token 超时 (未见 KEYFLUX_TOKEN= 行)"
                )
            }
            Self::NotReady { port } => write!(
                f,
                "settings.exe 已通告端口 {port}, 但健康探测 (GET /health) 超时"
            ),
        }
    }
}

impl std::error::Error for BackendError {}

/// 后端会话：持有子进程归属与 API 句柄。
pub struct BackendSession {
    child: Option<Child>,
    port: u16,
    api: Arc<dyn SettingsApi>,
    diagnostics: Arc<Mutex<Vec<String>>>,
    /// Job Object：GUI 进程死亡（含被强杀）时由 OS 连带回收后端进程树。
    /// 字段在 `Drop::drop` 之后才析构 ⇒ 先 kill 子进程，再关 Job 句柄。
    ///
    /// ⚠️ 本字段**从不被读取**（语义全在析构里）⇒ `dead_code` 对 RAII 守卫是误报。
    /// 刻意用 `expect` 而非 `allow`：一旦将来真有人读它，本行会因
    /// `unfulfilled_lint_expectations` 报错，强制把这条豁免删掉。
    #[expect(dead_code, reason = "RAII 守卫：只在 Drop 中生效，没有读取点")]
    job: Option<JobObject>,
}

impl BackendSession {
    /// 直连模式：不拉起子进程。
    ///
    /// token 优先取 `options.token`（`--token`），否则回退环境变量 `KEYFLUX_HTTP_TOKEN`；
    /// 两者皆无则保持旧无鉴权行为（`--port` 调试路径：/health 可探活，受保护端点将 401）。
    pub fn connect_direct(
        port: u16,
        options: &BackendSessionOptions,
    ) -> Result<Self, BackendError> {
        let token = options
            .token
            .clone()
            .or_else(|| {
                std::env::var("KEYFLUX_HTTP_TOKEN")
                    .ok()
                    .map(|token| token.trim().to_string())
            })
            .filter(|token| !token.is_empty());
        let api: Arc<dyn SettingsApi> = match token.as_deref() {
            Some(token) => {
                transport::set_http_token(token);
                Arc::new(HttpSettingsApi::with_token(
                    port,
                    token,
                    Duration::from_secs(10),
                ))
            }
            None => Arc::new(HttpSettingsApi::with_timeout(port, Duration::from_secs(10))),
        };
        if !wait_ready(api.as_ref(), options.ready_timeout) {
            return Err(BackendError::NotReady { port });
        }
        Ok(Self {
            child: None,
            port,
            api,
            diagnostics: Arc::new(Mutex::new(Vec::new())),
            job: None,
        })
    }

    /// 子进程模式：拉起 `settings.exe --headless` 并读取端口通告。
    ///
    /// ⚠️ 必须带 `CREATE_NO_WINDOW`：`settings.exe` 是控制台程序，缺该标志时
    /// spawn 会弹出一个黑色控制台窗口（2026-09-28 用户实测报告；旧 C#
    /// `BackendSession.cs` 的 `CreateNoWindow=true` / `UseShellExecute=false` 即为此）。
    pub fn spawn(
        exe: &Path,
        working_directory: Option<&Path>,
        options: &BackendSessionOptions,
    ) -> Result<Self, BackendError> {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let mut command = Command::new(exe);
        command
            .arg(HEADLESS_FLAG)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        if let Some(dir) = working_directory {
            command.current_dir(dir);
        } else if let Some(parent) = exe.parent() {
            command.current_dir(parent);
        }

        // Job Object 须在子进程启动后立即加入（与 C# 同策略）。
        // 创建失败时降级为「无 Job」运行：仅损失「强杀面板时回收后端」的保护，不影响功能。
        let job = JobObject::new_kill_on_close().ok();

        let mut child = command
            .spawn()
            .map_err(|error| BackendError::SpawnFailed(error.to_string()))?;

        if let Some(job) = job.as_ref() {
            let _ = job.assign(&child);
        }

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| BackendError::SpawnFailed("无法获取 stdout 管道".to_string()))?;
        let stderr = child.stderr.take();

        let diagnostics = Arc::new(Mutex::new(Vec::new()));
        let (sender, receiver) = mpsc::channel::<String>();

        // stdout 读取线程：首行给出端口通告，其后所有输出进入诊断环形缓冲。
        {
            let diagnostics = Arc::clone(&diagnostics);
            thread::spawn(move || {
                let reader = BufReader::new(stdout);
                for line in reader.lines().map_while(Result::ok) {
                    if sender.send(line.clone()).is_err() {
                        break;
                    }
                    push_diagnostic(&diagnostics, line);
                }
            });
        }
        // stderr 读取线程：仅收集诊断（对齐 C# 的 stderr drain）。
        if let Some(stderr) = stderr {
            let diagnostics = Arc::clone(&diagnostics);
            thread::spawn(move || {
                let reader = BufReader::new(stderr);
                for line in reader.lines().map_while(Result::ok) {
                    push_diagnostic(&diagnostics, line);
                }
            });
        }

        // 等待协议通告：端口 + 鉴权 token 两者都拿到才继续（超时或子进程退出则终止子进程）。
        let (port, token) = wait_for_port_and_token(&receiver, options.port_announce_timeout);

        let Some(port) = port else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(BackendError::PortAnnounceTimeout);
        };
        let Some(token) = token else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(BackendError::TokenMissing);
        };

        // 端口通告后仍有 stdout 输出，继续由读取线程排空（已被上面的循环持有 receiver），
        // 故这里再起一个排空线程以免管道写满阻塞后端。
        {
            let diagnostics = Arc::clone(&diagnostics);
            thread::spawn(move || {
                while let Ok(line) = receiver.recv() {
                    push_diagnostic(&diagnostics, line);
                }
            });
        }

        let api: Arc<dyn SettingsApi> = Arc::new(HttpSettingsApi::with_token(
            port,
            &token,
            Duration::from_secs(10),
        ));
        if !wait_ready(api.as_ref(), options.ready_timeout) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(BackendError::NotReady { port });
        }
        // 供面板后续经 transport::new_settings_api(port) 构造带鉴权头的客户端。
        transport::set_http_token(&token);

        Ok(Self {
            child: Some(child),
            port,
            api,
            diagnostics,
            job,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn api(&self) -> Arc<dyn SettingsApi> {
        Arc::clone(&self.api)
    }

    /// 诊断输出快照（后端异常退出时给用户看；对齐 C# `_diagnostics` 语义）。
    pub fn diagnostics(&self) -> Vec<String> {
        self.diagnostics
            .lock()
            .map(|buffer| buffer.clone())
            .unwrap_or_default()
    }
}

impl Drop for BackendSession {
    /// 终止本会话拉起的子进程本体（不整树，超时保底，幂等）——对齐 C# `Shutdown()`。
    fn drop(&mut self) {
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// 等待 stdout 通告：端口 + 鉴权 token 两者都拿到才返回；超时或收到退出标记提前返回。
fn wait_for_port_and_token(
    receiver: &mpsc::Receiver<String>,
    timeout: Duration,
) -> (Option<u16>, Option<String>) {
    let deadline = Instant::now() + timeout;
    let mut port = None;
    let mut token = None;
    while (port.is_none() || token.is_none()) && Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match receiver.recv_timeout(remaining) {
            Ok(line) => {
                if port.is_none()
                    && let Some(found) = parse_port_line(&line)
                {
                    port = Some(found);
                } else if token.is_none()
                    && let Some(found) = parse_token_line(&line)
                {
                    token = Some(found);
                } else if line.starts_with(BACKEND_EXITED_PREFIX) {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    (port, token)
}

fn push_diagnostic(buffer: &Arc<Mutex<Vec<String>>>, line: String) {
    // 鉴权 token 通告行绝不进诊断缓冲（避免凭据出现在问题报告/日志中）。
    if line.trim_start().starts_with(TOKEN_PREFIX) {
        return;
    }
    if let Ok(mut buffer) = buffer.lock() {
        buffer.push(line);
        // 有界保留尾部，避免长跑内存增长
        const MAX: usize = 200;
        if buffer.len() > MAX {
            let overflow = buffer.len() - MAX;
            buffer.drain(0..overflow);
        }
    }
}

/// 健康轮询：`GET /health`，间隔 25ms（对齐 C# `:476-477`）。
fn wait_ready(api: &dyn SettingsApi, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if api.health_check() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(25));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_port_announcement() {
        assert_eq!(parse_port_line("KEYFLUX_PORT=12333"), Some(12333));
        assert_eq!(parse_port_line("KEYFLUX_PORT=54321\r"), Some(54321));
        assert_eq!(parse_port_line("  KEYFLUX_PORT=8080  "), Some(8080));
    }

    #[test]
    fn rejects_non_port_lines() {
        assert_eq!(parse_port_line(""), None);
        assert_eq!(parse_port_line("KEYFLUX_GUI_READY port=1"), None);
        assert_eq!(parse_port_line("KEYFLUX_PORT=abc"), None);
        assert_eq!(parse_port_line("KEYFLUX_PORT="), None);
        // 端口越界（> 65535）不可解析为 u16
        assert_eq!(parse_port_line("KEYFLUX_PORT=70000"), None);
    }

    #[test]
    fn parses_token_announcement() {
        let token = "0123456789abcdef".repeat(4);
        assert_eq!(token.len(), 64);
        assert_eq!(
            parse_token_line(&format!("KEYFLUX_TOKEN={token}")),
            Some(token.clone())
        );
        assert_eq!(
            parse_token_line(&format!("  KEYFLUX_TOKEN={token}\r")),
            Some(token.clone())
        );
        assert_eq!(
            parse_token_line(&format!("KEYFLUX_TOKEN=  {token}  ")),
            Some(token.clone())
        );
        // 大小写十六进制均合法（服务端按契约生成小写；解析不改原串大小写）
        let upper = "ABCDEF0123456789".repeat(4);
        assert_eq!(
            parse_token_line(&format!("KEYFLUX_TOKEN={upper}")),
            Some(upper)
        );
    }

    #[test]
    fn rejects_invalid_token_lines() {
        assert_eq!(parse_token_line(""), None);
        assert_eq!(parse_token_line("KEYFLUX_PORT=12333"), None);
        assert_eq!(parse_token_line("KEYFLUX_TOKEN="), None);
        assert_eq!(
            parse_token_line(&format!("KEYFLUX_TOKEN={}", "a".repeat(63))),
            None
        );
        assert_eq!(
            parse_token_line(&format!("KEYFLUX_TOKEN={}", "a".repeat(65))),
            None
        );
        assert_eq!(
            parse_token_line(&format!("KEYFLUX_TOKEN={}g", "a".repeat(63))),
            None
        );
    }

    #[test]
    fn protocol_constants_are_frozen() {
        // 契约串：AI 以后若有人"顺手改名"，此测试会红。
        assert_eq!(PORT_PREFIX, "KEYFLUX_PORT=");
        assert_eq!(TOKEN_PREFIX, "KEYFLUX_TOKEN=");
        assert_eq!(GUI_READY_PREFIX, "KEYFLUX_GUI_READY");
        assert_eq!(BACKEND_EXITED_PREFIX, "KEYFLUX_BACKEND_EXITED");
        assert_eq!(HEADLESS_FLAG, "--headless");
        assert_eq!(SETTINGS_EXE, "settings.exe");
    }

    #[test]
    fn parse_args_mirrors_csharp_semantics() {
        let args: Vec<String> = ["--port", "54321"].iter().map(|s| s.to_string()).collect();
        let options = BackendSessionOptions::parse(&args);
        assert_eq!(options.direct_port, Some(54321));

        let args: Vec<String> = [
            "--settings-exe",
            "D:\\bin\\settings.exe",
            "--backend-dir",
            "D:\\bin",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let options = BackendSessionOptions::parse(&args);
        assert_eq!(
            options.settings_exe_path.as_deref(),
            Some(Path::new("D:\\bin\\settings.exe"))
        );
        assert_eq!(
            options.working_directory.as_deref(),
            Some(Path::new("D:\\bin"))
        );

        // 无效端口：不设置 direct_port
        let args: Vec<String> = ["--port", "not-a-number"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(BackendSessionOptions::parse(&args).direct_port, None);

        // 尾随的孤立开关不越界
        let args: Vec<String> = ["--port"].iter().map(|s| s.to_string()).collect();
        assert_eq!(BackendSessionOptions::parse(&args).direct_port, None);
    }

    #[test]
    fn parse_args_reads_token() {
        let token = "0123456789abcdef".repeat(4);
        let args: Vec<String> = ["--token", token.as_str()]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let options = BackendSessionOptions::parse(&args);
        assert_eq!(options.token.as_deref(), Some(token.as_str()));

        // 无效 token / 缺值忽略
        let args: Vec<String> = ["--token", "not-a-token"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(BackendSessionOptions::parse(&args).token, None);
        let args: Vec<String> = ["--token"].iter().map(|s| s.to_string()).collect();
        assert_eq!(BackendSessionOptions::parse(&args).token, None);
    }

    #[test]
    fn candidate_order_matches_csharp() {
        let candidates = settings_exe_candidates(Path::new("D:\\deploy\\bin\\ui"));
        assert_eq!(
            candidates[0],
            Path::new("D:\\deploy\\bin\\ui\\settings.exe")
        );
        assert_eq!(
            candidates[1],
            Path::new("D:\\deploy\\bin\\ui\\..\\settings.exe")
        );
    }

    #[test]
    fn explicit_path_wins_over_candidates() {
        let options = BackendSessionOptions {
            settings_exe_path: Some(PathBuf::from("X:\\custom\\settings.exe")),
            ..Default::default()
        };
        let resolved = resolve_settings_exe(&options, Path::new("D:\\deploy\\bin\\ui"));
        assert_eq!(
            resolved.as_deref(),
            Some(Path::new("X:\\custom\\settings.exe"))
        );
    }

    #[test]
    fn resolved_candidates_are_normalized_for_parent_chains() {
        // 部署树：deploy/bin/settings.exe + deploy/bin/ui/（面板所在）。
        // 候选 2 = bin/ui/../settings.exe 必须归一为 bin/settings.exe，
        // 否则 resolve_deployment_root 的两次 parent() 落在 bin/ui（2026-09-29 实测 bug）。
        let root = std::env::temp_dir().join(format!("kf-backend-norm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("bin").join("ui")).unwrap();
        std::fs::write(root.join("bin").join("settings.exe"), b"MZ").unwrap();
        let options = BackendSessionOptions::default();
        let resolved = resolve_settings_exe(&options, &root.join("bin").join("ui")).unwrap();
        assert_eq!(resolved, root.join("bin").join("settings.exe"));
        assert_eq!(
            resolved.parent().and_then(|p| p.file_name()),
            Some(std::ffi::OsStr::new("bin"))
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn default_timeouts_match_csharp() {
        let options = BackendSessionOptions::default();
        assert_eq!(options.port_announce_timeout, Duration::from_secs(20));
        assert_eq!(options.ready_timeout, Duration::from_secs(15));
    }

    #[test]
    fn backend_error_messages_are_actionable() {
        let error = BackendError::NotFound {
            searched: vec![PathBuf::from("D:\\bin\\ui\\settings.exe")],
        };
        let text = error.to_string();
        assert!(text.contains("未找到 settings.exe"));
        assert!(text.contains("D:\\bin\\ui\\settings.exe"));

        assert!(
            BackendError::PortAnnounceTimeout
                .to_string()
                .contains("KEYFLUX_PORT=")
        );
        assert!(
            BackendError::TokenMissing
                .to_string()
                .contains("KEYFLUX_TOKEN=")
        );
        assert!(
            BackendError::NotReady { port: 12333 }
                .to_string()
                .contains("12333")
        );
    }
}
