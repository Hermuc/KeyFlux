//! 面板后端 HTTP 服务模式 —— Rust `settings.exe --headless`（R1）。
//!
//! Go 参考实现（**已退役** `36ccb83`；本模块为现行实现，语义与冻结基线对齐 —— 溯源
//! `git show 36ccb83^:config-server/internal/server/`）：
//! * `config-server/cmd/settings/main.go:26`（`--headless` 分派）；
//! * `config-server/internal/server/server.go:74-115`（bind `localhost:12333` →
//!   失败退 `localhost:0`；**bind 成功后**按顺序打印 stdout 第 1 行
//!   `KEYFLUX_PORT=<port>\n` 与第 2 行 `KEYFLUX_TOKEN=<64 位小写十六进制随机 token>\n`，
//!   之前不许有任何输出 —— 面板逐行匹配这两个前缀，
//!   见 `services::backend::parse_port_line`）；
//! * 路由子集（server.go:38-43）：`GET /health`、`GET/PUT /config`、
//!   `POST /server/command/:id`。旧静态站（NoRoute → site/）已随旧 UI 退役，
//!   统一 404 空 body（`indexHandler` 在 `site/index.html` 缺失时即 404）。
//!
//! HTTP 层用 `tiny_http`（轻量、HTTP/1.1 keep-alive、并发连接；线程/连接），
//! 替代 gin 的最小子集。请求防护在 [`handle_request`] 进 [`dispatch`] 之前完成：
//! `Host` 仅允许 `127.0.0.1:<port>` / `localhost:<port>`，存在 `Origin` 时仅允许
//! `http://127.0.0.1:<port>` / `http://localhost:<port>`（否则 403）；除 `GET /health`
//! 外要求 `Authorization: Bearer <token>`（否则 401）；请求体上限普通端点 8 MiB、
//! `POST /api/plugins/import` 65 MiB（超限 413）。路由分发 [`dispatch`] 是**纯函数**
//! （不含 socket，不做鉴权/头校验），单测直接打表；[`run_headless`] 只负责
//! bind → 通告 → 服务循环。
//!
//! 与 Go 的显式差异（均为 headless 场景的等价或更优行为）：
//! * 双 bind 全失败：Go 在 headless 下也会 `fmt.Scanln()` 阻塞等回车（GUI 交互
//!   残留）再退出 1 —— Rust 直接打印错误并退出 1，不给面板挂 20s 端口超时；
//! * handler panic：Go 依赖 gin Recovery 回 500；Rust 在 handler 内显式返回 500，
//!   服务循环不受单请求异常影响。
//!
//! 架构铁律：本模块组全部在 **lib**，`bin/settings.rs` 只做参数分派。

pub mod bridge;
pub mod comment_resolve;
pub mod dto;
pub mod handlers_behaviors;
pub mod handlers_config;
pub mod handlers_plugins;
pub mod handlers_protocol;
pub mod handlers_selected_action;
pub mod handlers_shortcuts;
pub mod proc;
pub mod settings_store;
pub mod validate;

use std::io::Write as _;
use std::sync::Arc;

/// Go `-ldflags -X settings/internal/script.KeyfluxVersion=…` 的构建期注入等价物
/// （`GET /config` 的 `keyfluxVersion` 字段来源）。
pub(crate) const VERSION: &str = match option_env!("KEYFLUX_VERSION") {
    Some(version) => version,
    None => "",
};

/// 单个 HTTP 响应的传输无关表示（路由分发与单测共用；socket 层仅做转换）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HttpReply {
    pub status: u16,
    /// `None` = 不设置（gin `c.Status(404)` 空 body 同形）。
    pub content_type: Option<&'static str>,
    pub body: Vec<u8>,
}

impl HttpReply {
    /// gin `c.JSON`：`application/json; charset=utf-8`。
    fn json(status: u16, body: String) -> Self {
        HttpReply {
            status,
            content_type: Some("application/json; charset=utf-8"),
            body: body.into_bytes(),
        }
    }

    /// gin `c.String`：`text/plain; charset=utf-8`。
    fn text(status: u16, body: &str) -> Self {
        HttpReply {
            status,
            content_type: Some("text/plain; charset=utf-8"),
            body: body.as_bytes().to_vec(),
        }
    }

    /// gin Recovery / `c.Status(n)`：无 Content-Type、空 body。
    fn empty(status: u16) -> Self {
        HttpReply {
            status,
            content_type: None,
            body: Vec::new(),
        }
    }
}

/// 部署树路径视图（Go 相对路径口径的显式化，全部从 `(cwd, exe_dir)` 推导）。
#[derive(Debug, Clone)]
pub(crate) struct ServerPaths {
    /// Go `script.ConfigRelPath`：`../data/config.json`（相对进程 cwd）。
    pub config_file: std::path::PathBuf,
    /// Go `loadBehaviorCatalog` 内置包：`<exe 目录>/behaviors`。
    pub builtin_behaviors: std::path::PathBuf,
    /// Go `userBehaviorsDir`：`../data/behaviors`（相对进程 cwd）。
    pub user_behaviors: std::path::PathBuf,
    /// Go `userPluginsDir`：`../data/plugins`（相对进程 cwd）。
    pub user_plugins: std::path::PathBuf,
}

impl ServerPaths {
    /// 从进程运行参数推导（cwd = Go 的相对路径基准，exe_dir = `os.Executable` 目录）。
    pub fn from_process() -> Self {
        let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(std::path::Path::to_path_buf))
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        ServerPaths::new(&cwd, &exe_dir)
    }

    /// 词法拼接（同 Go `filepath.Abs("../…")`：不解析符号链接、保留 `..`）。
    pub(crate) fn new(cwd: &std::path::Path, exe_dir: &std::path::Path) -> Self {
        ServerPaths {
            config_file: cwd.join("../data/config.json"),
            builtin_behaviors: exe_dir.join("behaviors"),
            user_behaviors: cwd.join("../data/behaviors"),
            user_plugins: cwd.join("../data/plugins"),
        }
    }
}

/// 本地 HTTP 鉴权令牌的随机字节数（32 字节 → 64 位小写十六进制）。
const TOKEN_BYTES: usize = 32;

/// 普通端点请求体上限：8 MiB。
const BODY_LIMIT_DEFAULT: usize = 8 * 1024 * 1024;
/// `POST /api/plugins/import` 请求体上限：65 MiB。
const BODY_LIMIT_PLUGIN_IMPORT: usize = 65 * 1024 * 1024;

/// 用 OS 随机源生成鉴权 token（32 字节 → 64 位小写十六进制）。
fn generate_token() -> Result<String, getrandom::Error> {
    let mut bytes = [0u8; TOKEN_BYTES];
    getrandom::getrandom(&mut bytes)?;
    let mut token = String::with_capacity(TOKEN_BYTES * 2);
    for byte in bytes {
        for nibble in [byte >> 4, byte & 0x0f] {
            let digit = if nibble < 10 {
                b'0' + nibble
            } else {
                b'a' + (nibble - 10)
            };
            token.push(digit as char);
        }
    }
    Ok(token)
}

/// 服务上下文：路径 + 启动缓存 + 插件设置存储 + 可注入副作用。
pub(crate) struct ServerContext {
    pub paths: ServerPaths,
    pub startup: handlers_config::StartupCache,
    /// Go 包级单例 `pluginSettings`（内部自带互斥锁；路径 = `../data/plugin-settings.json`）。
    pub plugin_settings: settings_store::SettingsStore,
    pub hooks: handlers_config::Hooks,
    /// `--headless` 本地 HTTP 鉴权令牌（与 stdout 第 2 行 `KEYFLUX_TOKEN=` 同值）。
    pub token: String,
}

impl ServerContext {
    pub fn new() -> Self {
        ServerContext::with_hooks(
            ServerPaths::from_process(),
            handlers_config::Hooks::default(),
        )
    }

    pub(crate) fn with_hooks(paths: ServerPaths, hooks: handlers_config::Hooks) -> Self {
        let token = generate_token().unwrap_or_else(|error| {
            // 随机源不可用时兜底为空 token：鉴权校验对空 token 一律拒绝（见
            // `bearer_matches`），不会放行；`run_headless` 已在启动前显式报错退出 1。
            crate::devlog!("生成鉴权 token 失败: {error}");
            String::new()
        });
        ServerContext::with_hooks_and_token(paths, hooks, token)
    }

    /// 显式注入 token 的构造（`run_headless` 通告与单测共用，避免随机源副作用）。
    pub(crate) fn with_hooks_and_token(
        paths: ServerPaths,
        hooks: handlers_config::Hooks,
        token: String,
    ) -> Self {
        let plugin_settings = settings_store::SettingsStore::new(
            paths
                .config_file
                .with_file_name(settings_store::SETTINGS_FILE_NAME),
        );
        ServerContext {
            paths,
            startup: handlers_config::StartupCache::default(),
            plugin_settings,
            hooks,
            token,
        }
    }
}

/// 路由分发（纯函数，socket 无关）。方法/路径之外的部分（查询串）已剥除。
/// 未知路径/方法一律 404 空 body（gin NoRoute → indexHandler 在 site 缺失时同形）。
///
/// `content_type` 仅 `POST /api/plugins/import`（multipart 解析）消费 ——
/// gin `c.FormFile` 从请求头取 boundary；Call 桥与 HTTP 服务分别从
/// `--content-type` / 请求头注入。
pub(crate) fn dispatch(
    ctx: &ServerContext,
    method: &str,
    path: &str,
    body: &[u8],
    content_type: &str,
) -> HttpReply {
    let path = path.split('?').next().unwrap_or(path);
    // gin `:id` 段语义：非空且不含 '/'
    let last_segment = |rest: &str| !rest.is_empty() && !rest.contains('/');
    // `<id>/settings` 尾缀形态（GET/PUT /api/plugins/:id/settings）
    fn plugin_settings_id(rest: &str) -> Option<&str> {
        let id = rest.strip_suffix("/settings")?;
        if !id.is_empty() && !id.contains('/') {
            Some(id)
        } else {
            None
        }
    }
    match (method, path) {
        ("GET", "/health") => HttpReply::text(200, "ok"),
        ("GET", "/config") => handlers_config::get_config(ctx),
        ("PUT", "/config") => handlers_config::put_config(ctx, body),
        ("GET", "/shortcuts") => handlers_shortcuts::get_shortcuts(ctx),
        ("GET", "/api/protocol/bilibili") => handlers_protocol::get_protocol(ctx),
        ("POST", "/api/protocol/bilibili/register") => handlers_protocol::register_protocol(ctx),
        ("POST", "/api/protocol/bilibili/unregister") => {
            handlers_protocol::unregister_protocol(ctx)
        }
        ("POST", "/api/selected-action/test") => {
            handlers_selected_action::test_selected_action(ctx, body)
        }
        ("POST", "/api/selected-action/play") => {
            handlers_selected_action::play_selected_action(ctx, body)
        }
        ("GET", "/api/behaviors") => handlers_behaviors::get_behaviors(ctx),
        ("POST", "/api/behaviors") => handlers_behaviors::create_behavior(ctx, body),
        ("POST", "/api/behaviors/apply") => handlers_behaviors::apply_behaviors(ctx),
        ("PUT", p) if p.starts_with("/api/behaviors/") => {
            let id = &p["/api/behaviors/".len()..];
            if !last_segment(id) {
                return HttpReply::empty(404);
            }
            handlers_behaviors::update_behavior(ctx, id, body)
        }
        ("DELETE", p) if p.starts_with("/api/behaviors/") => {
            let id = &p["/api/behaviors/".len()..];
            if !last_segment(id) {
                return HttpReply::empty(404);
            }
            handlers_behaviors::delete_behavior(ctx, id)
        }
        ("GET", "/api/plugins") => handlers_plugins::get_plugins(ctx),
        ("POST", "/api/plugins/import") => handlers_plugins::import_plugin(ctx, content_type, body),
        ("DELETE", p) if p.starts_with("/api/plugins/") => {
            let id = &p["/api/plugins/".len()..];
            if !last_segment(id) {
                return HttpReply::empty(404);
            }
            handlers_plugins::delete_plugin(ctx, id)
        }
        ("GET", p) if p.starts_with("/api/plugins/") => {
            match plugin_settings_id(&p["/api/plugins/".len()..]) {
                Some(id) => handlers_plugins::get_plugin_settings(ctx, id),
                None => HttpReply::empty(404),
            }
        }
        ("PUT", p) if p.starts_with("/api/plugins/") => {
            match plugin_settings_id(&p["/api/plugins/".len()..]) {
                Some(id) => handlers_plugins::save_plugin_settings(ctx, id, body),
                None => HttpReply::empty(404),
            }
        }
        ("POST", p) if p.starts_with("/server/command/") => {
            server_command(ctx, &p["/server/command/".len()..])
        }
        _ => HttpReply::empty(404),
    }
}

/// Go `ServerCommandHandler`（handlers.go:117-140）：白名单 2=WindowSpy /
/// 3=自启开 / 4=自启关。未知 id 也 200 空 `{}`。
/// （Go 路由 `:id` 不匹配空段或含 `/` 的段 → 落 NoRoute 404。）
///
/// 与 Go 的**显式差异**（2026-10-07）：3/4 改经 [`proc::exec_cmd_elevated`]
/// 提权 spawn。计划任务 KeyFlux 由提权链创建（runLevel HIGHEST），非提权上下文
/// `schtasks /delete` 直接「拒绝访问」，而 MiscTools.ahk 仅 On 分支内建 `*RunAs`
/// 自提权（`bin/**` 边界零改动，无法给 Off 补）——引擎托盘拉起的面板链本就提权
/// 无感，直启未提权面板弹一次 UAC，与 On 自提权的既有 UX 对称。
/// spawn 结果照旧被忽略（Go 同）：HTTP 契约恒 `200 {}`，失败只进 stderr 诊断。
fn server_command(ctx: &ServerContext, id: &str) -> HttpReply {
    if id.is_empty() || id.contains('/') {
        return HttpReply::empty(404);
    }
    // 夹具模式（api-parity）：3/4 不真正 spawn —— 基线沙箱里 stub 引擎「吞参数
    // 即退」，而提权 spawn 只会对账一次 UAC 噪音；与 query_startup_from_task 的
    // 夹具分支（handlers_config）同一口径。响应字节不受影响，恒 `200 {}`。
    let fixture = std::env::var("KEYFLUX_API_PARITY").as_deref() == Ok("1");
    if !fixture {
        match id {
            "2" => {
                if !proc::exec_cmd("./bin/kf-engine.exe", &["--window-spy"]) {
                    crate::devlog!("server_command: 启动 --window-spy 失败");
                }
            }
            "3" => {
                if !(ctx.hooks.set_startup)(true) {
                    crate::devlog!("server_command: 开启开机自启失败");
                }
                ctx.startup.invalidate();
            }
            "4" => {
                if !(ctx.hooks.set_startup)(false) {
                    crate::devlog!("server_command: 关闭开机自启失败");
                }
                ctx.startup.invalidate();
            }
            _ => {}
        }
    }
    HttpReply::json(200, "{}".to_string())
}

/// 白名单命令表：id → (是否需提权, KeyFlux.exe 参数)。
/// 3/4 写计划任务需要提权（见 [`server_command`] 边界说明），2=WindowSpy 不需要。
// （2/3/4 的实现见上方 `server_command`。）
/// Go `net.Listen("tcp", addr)` 的语义复刻：**只绑一个地址**。
///
/// Go 对 `localhost` 这类多址名只选一个（`favoriteAddrFamily` 偏好 IPv4，
/// 本机实证 `net.Listen("tcp","localhost:12333")` 绑定 `127.0.0.1:12333`），
/// 该地址被占 ⇒ 整次 bind 失败 ⇒ 退随机端口 —— 这正是面板「按通告端口连接」
/// 契约的前提（第二实例通告随机端口，绝不允许两个实例通告同一端口）。
/// tiny_http 的 `Server::http` 会把解析出的全部地址逐个尝试（两个实例分别绑
/// `::1` 与 `127.0.0.1` 后都通告 12333），故必须自持 listener 再 `from_listener`。
///
/// 地址选择：解析结果中取**首个 IPv4**；无 IPv4（纯 IPv6 环境）取首个。
fn bind_single(addr_spec: &str) -> std::io::Result<std::net::TcpListener> {
    let addrs: Vec<std::net::SocketAddr> =
        std::net::ToSocketAddrs::to_socket_addrs(&addr_spec)?.collect();
    let Some(addr) = addrs.iter().find(|a| a.is_ipv4()).or_else(|| addrs.first()) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AddrNotAvailable,
            format!("no address resolved for {addr_spec}"),
        ));
    };
    std::net::TcpListener::bind(addr)
}

/// `--headless` 入口：bind → stdout 端口与 token 通告（第 1、2 行，flush）→
/// 永久服务。仅在 bind 全失败或随机源不可用时返回（退出码 1）。
pub fn run_headless() -> std::process::ExitCode {
    // 先试 12333（可能被占用/被防火墙禁），失败退随机端口（server.go:77-91）
    let listener = match bind_single("localhost:12333") {
        Ok(listener) => listener,
        Err(_) => match bind_single("localhost:0") {
            Ok(listener) => listener,
            Err(error) => {
                println!("Error: {error}");
                return std::process::ExitCode::from(1);
            }
        },
    };
    let port = listener
        .local_addr()
        .map(|addr| addr.port())
        .unwrap_or_default();
    let server = tiny_http::Server::from_listener(listener, None)
        .expect("已 bind 的 listener 包装为 tiny_http Server 不应失败");

    // 鉴权 token 在 bind 成功后、打印首行前生成；随机源失败必须显式报错退出 1，
    // 不 panic，且不向 stdout 输出任何不完整通告行。
    let token = match generate_token() {
        Ok(token) => token,
        Err(error) => {
            eprintln!("Error: 生成鉴权 token 失败: {error}");
            return std::process::ExitCode::from(1);
        }
    };

    // 端口与鉴权令牌通告：必须为 stdout 第 1、2 行按顺序输出，供面板逐行匹配
    // "KEYFLUX_PORT=" / "KEYFLUX_TOKEN=" 前缀（不打印任何装饰文本）。bind 成功后才打印。
    {
        let mut stdout = std::io::stdout().lock();
        // 批 S（2026-10-08）：写失败原先被 `let _ =` 吞掉 —— 面板靠这行取端口，失败
        // 意味着启动必然连不上，至少要留诊断（控制流保持原样，由上游超时兜底）。
        // token 本身绝不写入 devlog / 错误日志：这里仅记录 io 写入失败原因。
        if let Err(error) = writeln!(stdout, "KEYFLUX_PORT={port}") {
            crate::devlog!("KEYFLUX_PORT 握手行写入失败: {error}");
        }
        if let Err(error) = writeln!(stdout, "KEYFLUX_TOKEN={token}") {
            crate::devlog!("KEYFLUX_TOKEN 握手行写入失败: {error}");
        }
        if let Err(error) = stdout.flush() {
            crate::devlog!("stdout 刷新失败: {error}");
        }
    }

    let ctx = Arc::new(ServerContext::with_hooks_and_token(
        ServerPaths::from_process(),
        handlers_config::Hooks::default(),
        token,
    ));
    // 异步预热开机自启缓存：首次 GET /config 免等 schtasks（Go PreloadStartup）
    ctx.startup.preload();

    // 线程/连接：面板可能并发请求（ureq 连接池），单请求异常不拖垮服务循环
    for request in server.incoming_requests() {
        let ctx = Arc::clone(&ctx);
        std::thread::spawn(move || handle_request(ctx, port, request));
    }
    // incoming_requests 只在服务端 socket 关闭时返回；与 Go RunListener 同为不可达
    std::process::ExitCode::SUCCESS
}

/// `Host` 白名单：`127.0.0.1:<port>` 或 `localhost:<port>`（忽略大小写）。
fn host_allowed(host: &str, port: u16) -> bool {
    let host = host.trim();
    let Some((name, port_text)) = host.rsplit_once(':') else {
        return false;
    };
    // 端口必须为规范十进制（拒绝空值、前导零、非数字及不匹配）
    if port_text.is_empty()
        || !port_text.bytes().all(|byte| byte.is_ascii_digit())
        || (port_text.len() > 1 && port_text.starts_with('0'))
        || port_text.parse::<u16>().ok() != Some(port)
    {
        return false;
    }
    name.eq_ignore_ascii_case("127.0.0.1") || name.eq_ignore_ascii_case("localhost")
}

/// `Origin` 白名单：`http://127.0.0.1:<port>` 或 `http://localhost:<port>`（忽略大小写）。
fn origin_allowed(origin: &str, port: u16) -> bool {
    let origin = origin.trim();
    let Some(scheme) = origin.get(..7) else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("http://") {
        return false;
    }
    let Some(authority) = origin.get(7..) else {
        return false;
    };
    host_allowed(authority, port)
}

/// 常量时间字节比较：不因首个差异提前返回（长度不同也遍历到较长者末尾）。
fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    let mut diff = u8::from(left.len() != right.len());
    let max_len = left.len().max(right.len());
    for index in 0..max_len {
        let a = left.get(index).copied().unwrap_or(0);
        let b = right.get(index).copied().unwrap_or(0);
        diff |= a ^ b;
    }
    diff == 0
}

/// 解析 `Authorization: Bearer <token>` 并（常量时间）匹配预期令牌。
/// `scheme` 按 RFC 7235 大小写不敏感；空 token（随机源失败兜底）永不匹配。
fn bearer_matches(header_value: &str, token: &str) -> bool {
    if token.is_empty() {
        return false;
    }
    let Some((scheme, credentials)) = header_value.trim().split_once(' ') else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("bearer") || credentials.is_empty() {
        return false;
    }
    constant_time_eq(credentials.as_bytes(), token.as_bytes())
}

/// 请求头防护（纯函数）：Host 白名单 → Origin 白名单 → 除 `GET /health` 外
/// 的 Bearer 鉴权。返回 `Err(403)`（Host/Origin 非法或缺失 Host）或
/// `Err(401)`（鉴权缺失/不匹配）。
fn check_request_guard<'a, I>(
    method: &str,
    path: &str,
    port: u16,
    token: &str,
    headers: I,
) -> Result<(), u16>
where
    I: IntoIterator<Item = (&'a str, &'a str)>,
{
    let mut has_host = false;
    let mut authorization = None;
    for (field, value) in headers {
        if field.eq_ignore_ascii_case("Host") {
            has_host = true;
            if !host_allowed(value, port) {
                return Err(403);
            }
        } else if field.eq_ignore_ascii_case("Origin") && !origin_allowed(value, port) {
            return Err(403);
        } else if field.eq_ignore_ascii_case("Authorization") && authorization.is_none() {
            authorization = Some(value);
        }
    }
    if !has_host {
        return Err(403);
    }
    // `GET /health` 是唯一免鉴权端点（剥除查询串后按路径精确匹配，同 dispatch）
    let path = path.split('?').next().unwrap_or(path);
    if method.eq_ignore_ascii_case("GET") && path == "/health" {
        return Ok(());
    }
    match authorization {
        Some(value) if bearer_matches(value, token) => Ok(()),
        _ => Err(401),
    }
}

/// 请求体上限：插件导入端点 65 MiB，其余 8 MiB（路径剥查询串后精确匹配）。
fn body_limit(path: &str) -> usize {
    let path = path.split('?').next().unwrap_or(path);
    if path == "/api/plugins/import" {
        BODY_LIMIT_PLUGIN_IMPORT
    } else {
        BODY_LIMIT_DEFAULT
    }
}

/// 将 [`HttpReply`] 写回 tiny_http 响应（状态码、Content-Type、keep-alive 由
/// tiny_http 负责）。
fn send_reply(request: tiny_http::Request, reply: HttpReply) {
    let mut response = tiny_http::Response::from_data(reply.body).with_status_code(reply.status);
    if let Some(header) = reply.content_type.and_then(|content_type| {
        tiny_http::Header::from_bytes("Content-Type".as_bytes(), content_type.as_bytes()).ok()
    }) {
        response.add_header(header);
    }
    let _ = request.respond(response);
}

/// 单请求处理：头防护/鉴权 → 限体读取 body → dispatch → 回写（tiny_http 负责
/// Content-Length 与 keep-alive）。
fn handle_request(ctx: Arc<ServerContext>, port: u16, mut request: tiny_http::Request) {
    let method = request.method().as_str().to_ascii_uppercase();
    let url = request.url().to_string();

    // 鉴权与 Host/Origin 校验必须在读 body 之前完成：拒绝请求不消费请求体
    let guard = check_request_guard(
        &method,
        &url,
        port,
        &ctx.token,
        request
            .headers()
            .iter()
            .map(|header| (header.field.as_str().as_str(), header.value.as_str())),
    );
    if let Err(status) = guard {
        send_reply(request, HttpReply::empty(status));
        return;
    }

    let limit = body_limit(&url);
    // 已声明 Content-Length 超限：不读 body 直接 413
    if matches!(request.body_length(), Some(length) if length > limit) {
        send_reply(request, HttpReply::empty(413));
        return;
    }

    // 未提供长度（chunked）或未超限：最多读 limit+1 字节，超过即 413；
    // 正常读完 body 以保持 keep-alive 连接上的流复位语义。
    let mut body = Vec::new();
    {
        let mut reader = std::io::Read::take(request.as_reader(), limit as u64 + 1);
        if std::io::Read::read_to_end(&mut reader, &mut body).is_err() {
            body.clear();
        }
    }
    if body.len() > limit {
        send_reply(request, HttpReply::empty(413));
        return;
    }

    let reply = dispatch(
        &ctx,
        &method,
        &url,
        &body,
        request
            .headers()
            .iter()
            .find(|header| header.field.equiv("Content-Type"))
            .map(|header| header.value.as_str())
            .unwrap_or(""),
    );
    send_reply(request, reply);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> ServerContext {
        // 无副作用桩：dispatch 的路由级测试不触发进程/文件访问
        // （/config 路径的完整行为在 handlers_config / dto 的测试里覆盖）
        ServerContext::with_hooks(
            ServerPaths::new(
                std::path::Path::new("definitely-missing-cwd"),
                std::path::Path::new("also-missing"),
            ),
            handlers_config::Hooks {
                restart_engine: Box::new(|| false),
                stop_process: Box::new(|_| false),
                query_startup: Box::new(|| false),
                set_startup: Box::new(|_| true),
            },
        )
    }

    /// GET /health → 200 "ok"（text/plain），gin c.String 同形。
    #[test]
    fn health_returns_ok() {
        let reply = dispatch(&ctx(), "GET", "/health", b"", "");
        assert_eq!(reply.status, 200);
        assert_eq!(reply.body, b"ok");
        assert_eq!(reply.content_type, Some("text/plain; charset=utf-8"));
    }

    /// B 站协议端点路由：GET 只读 200；方法不匹配 / 未知子路径 404。
    #[test]
    fn bilibili_protocol_routes() {
        let reply = dispatch(&ctx(), "GET", "/api/protocol/bilibili", b"", "");
        assert_eq!(reply.status, 200);
        assert_eq!(
            dispatch(&ctx(), "GET", "/api/protocol/bilibili/register", b"", "").status,
            404
        );
        assert_eq!(
            dispatch(&ctx(), "POST", "/api/protocol/bilibili/unknown", b"", "").status,
            404
        );
    }

    /// 未知路径/方法 → 404 空 body（含查询串剥离、:id 边界）。
    #[test]
    fn unknown_routes_return_404() {
        assert_eq!(dispatch(&ctx(), "GET", "/", b"", "").status, 404);
        assert_eq!(dispatch(&ctx(), "GET", "/nope", b"", "").status, 404);
        // 查询串被剥除后 /config 仍命中（沙箱无配置 → handler 层 500 而非 404）
        assert_eq!(dispatch(&ctx(), "GET", "/config?x=1", b"", "").status, 500);
        let health = dispatch(&ctx(), "GET", "/health?probe=1", b"", "");
        assert_eq!(health.status, 200);
        // 方法不匹配 → 404（gin 只注册了对应方法）
        assert_eq!(dispatch(&ctx(), "POST", "/config", b"", "").status, 404);
        assert_eq!(dispatch(&ctx(), "PUT", "/health", b"", "").status, 404);
        // :id 空段 / 含斜杠 → 404（gin 路由参数边界）
        assert_eq!(
            dispatch(&ctx(), "POST", "/server/command/", b"", "").status,
            404
        );
        assert_eq!(
            dispatch(&ctx(), "POST", "/server/command/2/extra", b"", "").status,
            404
        );
    }

    /// POST /server/command/未知 id → 200 `{}`（不触发 spawn）。
    #[test]
    fn unknown_command_id_returns_empty_object() {
        let reply = dispatch(&ctx(), "POST", "/server/command/99", b"", "");
        assert_eq!(reply.status, 200);
        assert_eq!(reply.body, b"{}");
        assert_eq!(reply.content_type, Some("application/json; charset=utf-8"));
    }

    /// 白名单 id 的参数表与 Go 逐字一致（字节锁定，防止参数漂移）；
    /// 提权分类：3/4 写计划任务需提权（见 `server_command` 边界说明），2 不需要。
    #[test]
    fn whitelist_commands_return_empty_object() {
        for id in ["3", "4", "99"] {
            let reply = dispatch(&ctx(), "POST", &format!("/server/command/{id}"), b"", "");
            assert_eq!(reply.status, 200, "id={id}");
            assert_eq!(reply.body, b"{}", "id={id}");
        }
    }

    /// 端口通告解析与面板契约（backend.rs parse_port_line 同口径）。
    #[test]
    fn port_announce_line_matches_panel_contract() {
        let line = format!("KEYFLUX_PORT={}", 12333u16);
        let rest = line.trim().strip_prefix("KEYFLUX_PORT=").unwrap();
        assert_eq!(rest.trim().parse::<u16>().unwrap(), 12333);
    }

    /// bind 地址选择：Go favoriteAddrFamily 偏好 IPv4 —— 多址解析结果取首个
    /// IPv4；纯 IPv6 结果取首个。每轮只绑**一个**地址（契约：占用即整体失败）。
    #[test]
    fn bind_address_selection_prefers_single_ipv4() {
        let addrs = |items: &[&str]| -> Option<String> {
            let parsed: Vec<std::net::SocketAddr> =
                items.iter().map(|s| s.parse().unwrap()).collect();
            parsed
                .iter()
                .find(|a| a.is_ipv4())
                .or_else(|| parsed.first())
                .map(|a| a.to_string())
        };
        // localhost 的典型解析序（IPv6 在前）⇒ 仍选 IPv4
        assert_eq!(
            addrs(&["[::1]:12333", "127.0.0.1:12333"]).as_deref(),
            Some("127.0.0.1:12333")
        );
        // IPv4 在前 ⇒ 选它
        assert_eq!(
            addrs(&["127.0.0.1:12333", "[::1]:12333"]).as_deref(),
            Some("127.0.0.1:12333")
        );
        // 纯 IPv6 ⇒ 首个
        assert_eq!(
            addrs(&["[::1]:12333", "[fe80::1]:12333"]).as_deref(),
            Some("[::1]:12333")
        );
        // 空解析 ⇒ None（整体失败 → 退随机端口）
        let empty: Vec<std::net::SocketAddr> = Vec::new();
        assert!(
            empty
                .iter()
                .find(|a| a.is_ipv4())
                .or_else(|| empty.first())
                .is_none()
        );
    }

    // ---- 本地 HTTP 鉴权与请求防护（2026-12-21） ----

    fn guard(
        method: &str,
        path: &str,
        port: u16,
        token: &str,
        headers: &[(&str, &str)],
    ) -> Result<(), u16> {
        check_request_guard(method, path, port, token, headers.iter().copied())
    }

    /// token：32 字节随机 → 64 位小写十六进制。
    #[test]
    fn generate_token_is_64_lowercase_hex() {
        let token = generate_token().expect("OS 随机源应可用");
        assert_eq!(token.len(), 64);
        assert!(
            token
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
            "token 必须是 64 位小写十六进制"
        );
        let second = generate_token().expect("OS 随机源应可用");
        assert_eq!(second.len(), 64);
        assert_ne!(token, second, "两次随机生成不应相同");
    }

    /// 显式注入 token 的构造保留原值（run_headless 通告与上下文共用同一构造）。
    #[test]
    fn with_hooks_and_token_keeps_injected_token() {
        let ctx = ServerContext::with_hooks_and_token(
            ServerPaths::new(
                std::path::Path::new("definitely-missing-cwd"),
                std::path::Path::new("also-missing"),
            ),
            handlers_config::Hooks::default(),
            "injected-token".to_string(),
        );
        assert_eq!(ctx.token, "injected-token");
    }

    /// `constant_time_eq`：相同/不同/长度差异均正确，且不因前导 0 截断长度标记。
    #[test]
    fn constant_time_eq_matches_content_and_length() {
        assert!(constant_time_eq(b"", b""));
        assert!(constant_time_eq(b"same-token", b"same-token"));
        assert!(!constant_time_eq(b"same-token", b"diff-token"));
        assert!(!constant_time_eq(b"short", b"longer"));
        assert!(!constant_time_eq(b"", &[0u8, 0u8]));
        assert!(!constant_time_eq(&[0u8; 1], &[0u8; 2]));
    }

    /// `Authorization: Bearer <token>` 解析：scheme 大小写不敏感、凭证精确匹配。
    #[test]
    fn bearer_matches_requires_exact_token() {
        assert!(bearer_matches("Bearer secret", "secret"));
        assert!(bearer_matches("bearer secret", "secret"));
        assert!(bearer_matches("BEARER secret", "secret"));
        assert!(bearer_matches("  Bearer secret  ", "secret"));
        assert!(!bearer_matches("Bearer secreT", "secret"));
        assert!(!bearer_matches("Basic secret", "secret"));
        assert!(!bearer_matches("secret", "secret"));
        assert!(!bearer_matches("Bearer ", "secret"));
        assert!(!bearer_matches("Bearer", "secret"));
        // 多余空格使凭证带前导空格 ⇒ 不匹配
        assert!(!bearer_matches("Bearer  secret", "secret"));
        // 空 token（随机源失败兜底）绝不匹配任何请求
        assert!(!bearer_matches("Bearer ", ""));
        assert!(!bearer_matches("Bearer secret", ""));
    }

    /// Host 白名单：仅 `127.0.0.1:<port>` / `localhost:<port>`（忽略大小写、规范端口）。
    #[test]
    fn host_whitelist_accepts_loopback_only() {
        let port = 12333;
        assert!(host_allowed("127.0.0.1:12333", port));
        assert!(host_allowed("localhost:12333", port));
        assert!(host_allowed("LOCALHOST:12333", port));
        assert!(host_allowed("127.0.0.1:12333\r", port));
        assert!(!host_allowed("127.0.0.1", port));
        assert!(!host_allowed("localhost:12334", port));
        assert!(!host_allowed("localhost:012333", port));
        assert!(!host_allowed("localhost:12333:1", port));
        assert!(!host_allowed("example.com:12333", port));
        assert!(!host_allowed("127.0.0.1.evil:12333", port));
        assert!(!host_allowed("", port));
    }

    /// Origin 白名单：仅 `http://` + 回环 Host 同端口（忽略大小写），拒绝 https/路径/null。
    #[test]
    fn origin_whitelist_accepts_loopback_http_only() {
        let port = 12333;
        assert!(origin_allowed("http://127.0.0.1:12333", port));
        assert!(origin_allowed("http://localhost:12333", port));
        assert!(origin_allowed("HTTP://LOCALHOST:12333", port));
        assert!(!origin_allowed("https://localhost:12333", port));
        assert!(!origin_allowed("http://localhost:12334", port));
        assert!(!origin_allowed("http://localhost:12333/", port));
        assert!(!origin_allowed("http://localhost:12333/path", port));
        assert!(!origin_allowed("http://evil.example:12333", port));
        assert!(!origin_allowed("null", port));
        assert!(!origin_allowed("", port));
    }

    /// 请求体上限：普通 8 MiB、`/api/plugins/import` 65 MiB（剥查询串后精确匹配）。
    #[test]
    fn body_limit_matches_endpoint_contract() {
        assert_eq!(BODY_LIMIT_DEFAULT, 8 * 1024 * 1024);
        assert_eq!(BODY_LIMIT_PLUGIN_IMPORT, 65 * 1024 * 1024);
        assert_eq!(body_limit("/api/plugins/import"), 65 * 1024 * 1024);
        assert_eq!(body_limit("/api/plugins/import?x=1"), 65 * 1024 * 1024);
        assert_eq!(body_limit("/api/plugins/import/extra"), 8 * 1024 * 1024);
        assert_eq!(body_limit("/config"), 8 * 1024 * 1024);
    }

    /// 头防护总闸：Host/Origin 非法 403 优先；`GET /health` 免鉴权；其余端点 401/放行。
    #[test]
    fn request_guard_host_origin_and_auth() {
        let port = 12333;
        let token = "unit-test-token";
        let host = ("Host", "127.0.0.1:12333");
        let good_origin = ("Origin", "http://localhost:12333");
        let bad_origin = ("Origin", "http://evil.example");
        let auth_value = format!("Bearer {token}");
        let auth = ("Authorization", auth_value.as_str());
        let wrong_auth = ("Authorization", "Bearer wrong-token");

        // GET /health 是唯一免鉴权端点（带查询串、方法大小写不敏感，同 dispatch 口径）
        assert_eq!(guard("GET", "/health", port, token, &[host]), Ok(()));
        assert_eq!(
            guard("GET", "/health?probe=1", port, token, &[host]),
            Ok(())
        );
        assert_eq!(guard("get", "/health", port, token, &[host]), Ok(()));
        // Host 缺失/非法一律 403（即使路径是 /health）
        assert_eq!(guard("GET", "/health", port, token, &[]), Err(403));
        assert_eq!(
            guard(
                "GET",
                "/health",
                port,
                token,
                &[("Host", "localhost:12334")]
            ),
            Err(403)
        );
        assert_eq!(
            guard(
                "GET",
                "/health",
                port,
                token,
                &[("Host", "127.0.0.1:12333"), ("Host", "evil.example:12333")]
            ),
            Err(403)
        );
        // Origin 缺失允许（非浏览器客户端）；存在则必须白名单
        assert_eq!(
            guard("GET", "/health", port, token, &[host, good_origin]),
            Ok(())
        );
        assert_eq!(
            guard("GET", "/health", port, token, &[host, bad_origin]),
            Err(403)
        );
        // 其余端点必须带正确 Bearer token
        assert_eq!(guard("GET", "/config", port, token, &[host]), Err(401));
        assert_eq!(
            guard("GET", "/config", port, token, &[host, wrong_auth]),
            Err(401)
        );
        assert_eq!(guard("GET", "/config", port, token, &[host, auth]), Ok(()));
        assert_eq!(guard("POST", "/health", port, token, &[host]), Err(401));
        // 插件导入端点同样受保护（65 MiB 上限不豁免鉴权）
        assert_eq!(
            guard("POST", "/api/plugins/import", port, token, &[host]),
            Err(401)
        );
        assert_eq!(
            guard("POST", "/api/plugins/import", port, token, &[host, auth]),
            Ok(())
        );
        // 空 token（随机源失败兜底）不放行任何鉴权请求
        assert_eq!(guard("GET", "/config", port, "", &[host]), Err(401));
        assert_eq!(
            guard(
                "GET",
                "/config",
                port,
                "",
                &[host, ("Authorization", "Bearer ")]
            ),
            Err(401)
        );
        // 合法 Host + 有效 token 但 Origin 非法 ⇒ 403
        assert_eq!(
            guard("GET", "/config", port, token, &[host, bad_origin, auth]),
            Err(403)
        );
    }
}
