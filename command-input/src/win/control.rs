//! 命令框安全控制通道（命名管道）。
//!
//! 引擎（`kf-engine/src/commandbox.rs`）不再向命令框窗口 `PostMessage`/`SendMessage`，
//! 而是连接 [`CONTROL_PIPE_NAME`] 发送请求帧：
//!
//! ```text
//! 请求: [len u32 LE][op u8][payload...]      len = 1 + payload.len()
//! 应答: [len u32 LE][status u8][payload...]  status: 0=ok, 1=错误, 2=超时
//! ```
//!
//! 管道服务线程只做协议编解码和状态快照查询；需要改 UI 状态的命令（show/hide/
//! char/results/...）进入队列，由 UI 线程通过 `WM_TIMER` 唤醒后执行（`SetTimer`
//! 是 winsafe 安全 API；服务线程入队时挂一次性 1ms 定时器，UI 线程排空后停掉）。
//! 文本读回（`read_box_text`）与 IME 组合态走共享快照，不唤醒 UI 线程；窗口矩形
//! 直接经 winsafe `GetWindowRect` 查询。
//!
//! 结果交互回推（0x409）走独立命名管道 [`NOTIFY_PIPE_NAME`]：每次 8 字节小端帧
//! `[row: u32][kind: i32]`，尽力而为、不阻塞 UI（原 `PostMessage` 到引擎消息窗
//! 的路径已由安全管道替代）。
//!
//! 窗口消息路径（0x401..0x40C / WM_COPYDATA）仍完整保留在 `wndproc`，供旧 AHK
//! 脚本与混合部署兼容。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use kf_win::api::PipeServer;
use kf_win::winsafe as w;

/// 命令框控制管道名（引擎 `commandbox.rs` 同值）。
pub const CONTROL_PIPE_NAME: &str = r"\\.\pipe\KeyFlux-CommandInput-Control-v1";

/// 结果交互回推管道名（引擎 `msgwin.rs` 同值）。
pub const NOTIFY_PIPE_NAME: &str = r"\\.\pipe\KeyFlux-CommandInput-Notify-v1";

/// 唤醒 UI 线程的 `WM_TIMER` id。
const WAKE_TIMER_ID: usize = 0x4B46_0001;

/// 单个请求读超时（客户端连接后立即写；坏连接不长期占用服务）。
const REQUEST_TIMEOUT_MS: u64 = 500;
/// 应答写超时。
const RESPONSE_TIMEOUT_MS: u64 = 1000;
/// 同步激活等 UI 线程确认的上限（引擎侧 100ms 超时内）。
const UI_ACK_TIMEOUT_MS: u64 = 80;
/// 控制请求载荷上限（结果载荷上限 `results::MAX_PAYLOAD_BYTES` = 4 MiB，留余量）。
const MAX_REQUEST_BYTES: usize = 5 * 1024 * 1024;

// ---- 控制操作码（引擎 commandbox.rs 镜像；改动需两端同步）----
pub(crate) const OP_SHOW: u8 = 0x01;
pub(crate) const OP_HIDE: u8 = 0x02;
pub(crate) const OP_CANCEL: u8 = 0x03;
pub(crate) const OP_ACTIVATE: u8 = 0x04;
pub(crate) const OP_ACTIVATE_SYNC: u8 = 0x05;
pub(crate) const OP_SEARCH_STATE: u8 = 0x06;
pub(crate) const OP_CHAR: u8 = 0x07;
pub(crate) const OP_RESULTS: u8 = 0x08;
pub(crate) const OP_SELECT: u8 = 0x09;
pub(crate) const OP_CLEAR_RESULTS: u8 = 0x0A;
pub(crate) const OP_BADGE_SHOW: u8 = 0x0B;
pub(crate) const OP_BADGE_HIDE: u8 = 0x0C;
pub(crate) const OP_READ_TEXT: u8 = 0x0D;
pub(crate) const OP_RECT: u8 = 0x0E;
pub(crate) const OP_CLOSE: u8 = 0x0F;
pub(crate) const OP_PING: u8 = 0x10;

/// 需在 UI 线程执行的命令（控制服务线程入队，`wndproc::drain_control` 消费）。
pub(crate) enum UiCommand {
    Show,
    Hide,
    Cancel,
    Activate,
    ActivateSync(SyncSender<()>),
    Char(u16),
    Results { magic: u32, payload: Vec<u8> },
    Select(i32),
    ClearResults,
    BadgeShow(u32),
    BadgeHide,
    Close,
}

struct Inner {
    hwnd: Option<w::HWND>,
    pending: VecDeque<UiCommand>,
    armed: bool,
    text: String,
}

struct State {
    inner: Mutex<Inner>,
    composing: AtomicBool,
    closing: AtomicBool,
}

/// 窗口线程与控制服务线程共享的控制状态（`Arc` 内部可变）。
#[derive(Clone)]
pub struct ControlShared {
    state: Arc<State>,
}

impl Default for ControlShared {
    fn default() -> Self {
        Self::new()
    }
}

impl ControlShared {
    pub(crate) fn new() -> Self {
        Self {
            state: Arc::new(State {
                inner: Mutex::new(Inner {
                    hwnd: None,
                    pending: VecDeque::new(),
                    armed: false,
                    text: String::new(),
                }),
                composing: AtomicBool::new(false),
                closing: AtomicBool::new(false),
            }),
        }
    }

    fn is_closing(&self) -> bool {
        self.state.closing.load(Ordering::Relaxed)
    }

    fn mark_closing(&self) {
        self.state.closing.store(true, Ordering::Relaxed);
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.state
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 绑定窗口句柄；若绑定前已有待处理命令，立即挂定时器唤醒 UI。
    pub(crate) fn set_hwnd(&self, hwnd: w::HWND) {
        let mut inner = self.inner();
        inner.hwnd = Some(hwnd);
        arm(&mut inner);
    }

    /// 入队一条 UI 命令并（必要时）挂 1ms 定时器唤醒消息循环。
    ///
    /// 结果表整表替换语义：队列里更早的结果载荷会被本次取代（保留其它命令的
    /// 先后顺序），避免 UI 忙时积压多份大载荷。
    pub(crate) fn enqueue(&self, cmd: UiCommand) {
        let mut inner = self.inner();
        if matches!(cmd, UiCommand::Results { .. }) {
            inner
                .pending
                .retain(|pending| !matches!(pending, UiCommand::Results { .. }));
        }
        inner.pending.push_back(cmd);
        arm(&mut inner);
    }

    /// UI 线程取走全部待处理命令；若定时器已挂起则一并停掉。
    pub(crate) fn take_pending(&self) -> Vec<UiCommand> {
        let mut inner = self.inner();
        let cmds: Vec<UiCommand> = inner.pending.drain(..).collect();
        if inner.armed {
            if let Some(h) = &inner.hwnd {
                let _ = h.KillTimer(WAKE_TIMER_ID);
            }
            inner.armed = false;
        }
        cmds
    }

    /// 发布文本快照（读回服务线程直接读取，不唤醒 UI）。
    pub(crate) fn set_text(&self, text: String) {
        self.inner().text = text;
    }

    /// 取当前文本快照。
    pub(crate) fn text(&self) -> String {
        self.inner().text.clone()
    }

    /// 发布 IME 组合态快照。
    pub(crate) fn set_composing(&self, composing: bool) {
        self.state.composing.store(composing, Ordering::Relaxed);
    }

    /// 查询 IME 组合态快照。
    pub(crate) fn composing(&self) -> bool {
        self.state.composing.load(Ordering::Relaxed)
    }

    /// 经 winsafe 安全 API 查询当前窗口矩形（物理像素，左闭右开）。
    pub(crate) fn window_rect(&self) -> Option<(i32, i32, i32, i32)> {
        let inner = self.inner();
        let hwnd = inner.hwnd.as_ref()?;
        let rc = hwnd.GetWindowRect().ok()?;
        Some((rc.left, rc.top, rc.right, rc.bottom))
    }
}

fn arm(inner: &mut Inner) {
    if inner.armed || inner.pending.is_empty() {
        return;
    }
    if let Some(hwnd) = &inner.hwnd {
        if hwnd.SetTimer(WAKE_TIMER_ID, 1, None).is_ok() {
            inner.armed = true;
        }
    }
}

/// 启动控制管道服务线程（先在调用线程绑定管道，缩小启动空窗）。
pub fn spawn_server(shared: ControlShared) -> Result<(), String> {
    let server = PipeServer::bind(CONTROL_PIPE_NAME)
        .map_err(|e| format!("control pipe bind failed: {e:?}"))?;
    std::thread::Builder::new()
        .name("kfc-control-server".into())
        .spawn(move || run_server(server, shared))
        .map(|_| ())
        .map_err(|e| format!("control server spawn failed: {e}"))
}

fn run_server(mut server: PipeServer, shared: ControlShared) {
    loop {
        let conn = match server.accept() {
            Ok(conn) => conn,
            Err(e) => {
                kf_log::log_warn!(
                    target: "command-input/control",
                    "control pipe accept failed: {e:?}"
                );
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
        };
        if let Err(e) = handle_conn(&conn, &shared) {
            kf_log::log_debug!(
                target: "command-input/control",
                "control conn closed: {e:?}"
            );
        }
        if shared.is_closing() {
            return;
        }
    }
}

fn handle_conn(
    conn: &kf_win::api::PipeConn<'_>,
    shared: &ControlShared,
) -> Result<(), kf_win::api::PipeError> {
    let deadline = Instant::now() + Duration::from_millis(REQUEST_TIMEOUT_MS);
    let mut len_buf = [0u8; 4];
    conn.read_exact(&mut len_buf, deadline)?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > MAX_REQUEST_BYTES {
        return write_response(conn, &Response::error());
    }
    let mut request = vec![0u8; len];
    conn.read_exact(&mut request, deadline)?;
    let response = handle_request(shared, request[0], &request[1..]);
    write_response(conn, &response)
}

struct Response {
    status: u8,
    data: Vec<u8>,
}

impl Response {
    const fn ok(data: Vec<u8>) -> Self {
        Self { status: 0, data }
    }

    const fn error() -> Self {
        Self {
            status: 1,
            data: Vec::new(),
        }
    }

    const fn timeout() -> Self {
        Self {
            status: 2,
            data: Vec::new(),
        }
    }
}

fn write_response(
    conn: &kf_win::api::PipeConn<'_>,
    response: &Response,
) -> Result<(), kf_win::api::PipeError> {
    let mut frame = Vec::with_capacity(5 + response.data.len());
    let len = u32::try_from(1 + response.data.len()).unwrap_or(u32::MAX);
    frame.extend_from_slice(&len.to_le_bytes());
    frame.push(response.status);
    frame.extend_from_slice(&response.data);
    let deadline = Instant::now() + Duration::from_millis(RESPONSE_TIMEOUT_MS);
    conn.write_all(&frame, deadline)
}

fn handle_request(shared: &ControlShared, op: u8, payload: &[u8]) -> Response {
    match op {
        OP_SHOW => enqueue(shared, UiCommand::Show),
        OP_HIDE => enqueue(shared, UiCommand::Hide),
        OP_CANCEL => enqueue(shared, UiCommand::Cancel),
        OP_ACTIVATE => enqueue(shared, UiCommand::Activate),
        OP_ACTIVATE_SYNC => activate_sync(shared),
        OP_SEARCH_STATE => Response::ok(vec![u8::from(shared.composing())]),
        OP_CHAR => match payload.get(0..2) {
            Some(bytes) => {
                let unit = u16::from_le_bytes([bytes[0], bytes[1]]);
                enqueue(shared, UiCommand::Char(unit))
            }
            None => Response::error(),
        },
        OP_RESULTS => match results_request(payload) {
            Some((magic, results)) => enqueue(
                shared,
                UiCommand::Results {
                    magic,
                    payload: results,
                },
            ),
            None => Response::error(),
        },
        OP_SELECT => match payload.get(0..4) {
            Some(bytes) => {
                let index = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                enqueue(shared, UiCommand::Select(index))
            }
            None => Response::error(),
        },
        OP_CLEAR_RESULTS => enqueue(shared, UiCommand::ClearResults),
        OP_BADGE_SHOW => match payload.get(0..4) {
            Some(bytes) => {
                let glyph = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                enqueue(shared, UiCommand::BadgeShow(glyph))
            }
            None => Response::error(),
        },
        OP_BADGE_HIDE => enqueue(shared, UiCommand::BadgeHide),
        OP_READ_TEXT => Response::ok(shared.text().into_bytes()),
        OP_RECT => match shared.window_rect() {
            Some((left, top, right, bottom)) => {
                let mut data = Vec::with_capacity(16);
                data.extend_from_slice(&left.to_le_bytes());
                data.extend_from_slice(&top.to_le_bytes());
                data.extend_from_slice(&right.to_le_bytes());
                data.extend_from_slice(&bottom.to_le_bytes());
                Response::ok(data)
            }
            None => Response::error(),
        },
        OP_CLOSE => {
            shared.mark_closing();
            enqueue(shared, UiCommand::Close)
        }
        OP_PING => Response::ok(Vec::new()),
        _ => Response::error(),
    }
}

fn enqueue(shared: &ControlShared, cmd: UiCommand) -> Response {
    shared.enqueue(cmd);
    Response::ok(Vec::new())
}

fn activate_sync(shared: &ControlShared) -> Response {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    shared.enqueue(UiCommand::ActivateSync(tx));
    match rx.recv_timeout(Duration::from_millis(UI_ACK_TIMEOUT_MS)) {
        Ok(()) => Response::ok(Vec::new()),
        Err(_) => Response::timeout(),
    }
}

fn results_request(payload: &[u8]) -> Option<(u32, Vec<u8>)> {
    let magic_bytes = payload.get(0..4)?;
    let magic = u32::from_le_bytes([
        magic_bytes[0],
        magic_bytes[1],
        magic_bytes[2],
        magic_bytes[3],
    ]);
    Some((magic, payload[4..].to_vec()))
}

/// 把结果通知发给引擎（8 字节小端 `[row: u32][kind: i32]`，row>=1 才发）。
///
/// 尽力而为：连接/写入失败静默忽略，不阻塞 UI。每次新建连接后由服务端处理
/// 单帧并关闭（与引擎 `msgwin` 读取端约定一致）。
pub(crate) fn notify_engine(row_1based: usize, kind: i32) {
    let Ok(row) = u32::try_from(row_1based) else {
        return;
    };
    if row == 0 {
        return;
    }
    let frame = notify_frame(row, kind);
    let deadline = Instant::now() + Duration::from_millis(100);
    let Ok(client) = kf_win::api::PipeClient::connect(NOTIFY_PIPE_NAME) else {
        return;
    };
    let _ = client.write_all(&frame, deadline);
}

/// 通知帧编码（纯函数，单测锁定布局）。
pub(crate) fn notify_frame(row: u32, kind: i32) -> [u8; 8] {
    let mut frame = [0u8; 8];
    frame[0..4].copy_from_slice(&row.to_le_bytes());
    frame[4..8].copy_from_slice(&kind.to_le_bytes());
    frame
}

/// 请求旧实例退出（单实例接管用）；返回是否成功投出。
pub(crate) fn send_close_best_effort() -> bool {
    let request = encode_request(OP_CLOSE, &[]);
    let deadline = Instant::now() + Duration::from_millis(200);
    let Ok(client) = kf_win::api::PipeClient::connect(CONTROL_PIPE_NAME) else {
        return false;
    };
    if client.write_all(&request, deadline).is_err() {
        return false;
    }
    let mut len_buf = [0u8; 4];
    client.read_exact(&mut len_buf, deadline).is_ok()
}

/// 请求帧编码（纯函数）。
pub(crate) fn encode_request(op: u8, payload: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(5 + payload.len());
    let len = u32::try_from(1 + payload.len()).unwrap_or(u32::MAX);
    frame.extend_from_slice(&len.to_le_bytes());
    frame.push(op);
    frame.extend_from_slice(payload);
    frame
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notify_frame_is_eight_bytes_little_endian() {
        let f = notify_frame(3, 2);
        assert_eq!(&f[0..4], &3u32.to_le_bytes());
        assert_eq!(&f[4..8], &2i32.to_le_bytes());
        assert_eq!(notify_frame(1, 1), [1, 0, 0, 0, 1, 0, 0, 0]);
    }

    #[test]
    fn request_frame_layout() {
        let f = encode_request(OP_CHAR, &[0x41, 0x00]);
        assert_eq!(&f[0..4], &3u32.to_le_bytes());
        assert_eq!(f[4], OP_CHAR);
        assert_eq!(&f[5..], &[0x41, 0x00]);
    }

    #[test]
    fn queue_roundtrip_keeps_order() {
        let shared = ControlShared::new();
        shared.enqueue(UiCommand::Char(u16::from(b'a')));
        shared.enqueue(UiCommand::Char(u16::from(b'b')));
        let cmds = shared.take_pending();
        assert_eq!(cmds.len(), 2);
        assert!(matches!(cmds[0], UiCommand::Char(0x61)));
        assert!(matches!(cmds[1], UiCommand::Char(0x62)));
        assert!(shared.take_pending().is_empty());
    }

    #[test]
    fn newer_results_supersede_queued_older_results() {
        let shared = ControlShared::new();
        shared.enqueue(UiCommand::Results {
            magic: 1,
            payload: vec![1],
        });
        shared.enqueue(UiCommand::Char(0x61));
        shared.enqueue(UiCommand::Results {
            magic: 2,
            payload: vec![2],
        });
        let cmds = shared.take_pending();
        assert_eq!(cmds.len(), 2);
        assert!(matches!(cmds[0], UiCommand::Char(0x61)));
        match &cmds[1] {
            UiCommand::Results { magic, payload } => {
                assert_eq!(*magic, 2);
                assert_eq!(payload.as_slice(), &[2u8][..]);
            }
            _ => panic!("expected Results"),
        }
    }
}
