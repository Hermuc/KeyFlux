//! 引擎侧的命令框回推接收器（ESE-12）。
//!
//! # 为什么需要它
//!
//! 命令框在**鼠标点选/悬停**时向引擎回推：
//!
//! ```text
//! row = 1 基行号，kind = 1 点选 / 2 高亮变化
//! ```
//!
//! 命令框侧早先通过 `0x409` 窗口消息回推，但引擎没有常驻消息窗口；
//! 现在改为**命名管道**接收（不依赖窗口句柄/消息循环，也避开跨线程
//! `PostMessage`）：命令框连接 `\\.\pipe\KeyFlux-CommandInput-Notify-v1`，
//! 每次写入 8 字节小端 `[row:u32][kind:i32]`。
//!
//! # 为什么用独立线程
//!
//! 管道服务端 `accept`/`read_exact` 是同步阻塞的；专用线程循环接收，
//! 主循环只通过 [`take_notify`] 取「最新值」，不阻塞 5ms 轮询节奏。

use std::time::{Duration, Instant};

/// 命令框 → 引擎的回推消息号（保留常量以兼容旧调用方/文档；管道协议不再走窗口消息）。
#[allow(dead_code)]
pub const APP_RESULTS_NOTIFY: u32 = 0x0409;

/// 命令框 → 引擎的回推命名管道。
const PIPE_NAME: &str = r"\\.\pipe\KeyFlux-CommandInput-Notify-v1";

/// 单条回推的字节数：`[row:u32][kind:i32]`（小端）。
const NOTIFY_BYTES: usize = 8;

/// 单次读取的截止时间。
const READ_TIMEOUT: Duration = Duration::from_secs(1);

/// 出错/断开后的重试退避。
const RETRY_BACKOFF: Duration = Duration::from_millis(50);

/// 最近一次回推 `(行号, 类型)`。
///
/// # 为什么用「最新值」而不是队列
///
/// 高亮变化（kind=2）在用户滚动时会连续触发几十次，排队没有意义 ——
/// 主循环每轮只关心「现在高亮在哪」。点选（kind=1）虽然只发生一次，
/// 但与高亮共用同一条通道，一起覆盖也能接受：
/// 点选后紧接着的 `hide` 会消费掉它，不会丢。
static LAST_NOTIFY: std::sync::Mutex<Option<(usize, i32)>> = std::sync::Mutex::new(None);

/// 历史窗口句柄入口；改为命名管道后没有窗口，恒返回 `None`。
#[allow(dead_code)]
pub fn hwnd() -> Option<isize> {
    None
}

/// 取走最近一次回推。
///
/// 返回 `(行号, 类型)`：`kind` 1 = 点选（打开），2 = 高亮变化。
pub fn take_notify() -> Option<(usize, i32)> {
    LAST_NOTIFY.lock().ok().and_then(|mut g| g.take())
}

/// 记录一次回推（供接收线程调用）。
fn record(row: usize, kind: i32) {
    if let Ok(mut g) = LAST_NOTIFY.lock() {
        *g = Some((row, kind));
    }
}

/// 启动命名管道接收线程。
///
/// 返回后管道**不一定**已就绪；接收线程绑定失败的退避重试。
/// 不阻塞等待是刻意的：调用点在主循环启动前，卡住会让引擎晚启动，
/// 而管道晚几毫秒就绪对命令框回推没有影响。
pub fn spawn() {
    std::thread::spawn(run_pipe_thread);
}

/// 绑定管道并循环接收回推；永不返回（线程随进程结束）。
fn run_pipe_thread() {
    use kf_win::api::PipeServer;

    loop {
        let mut server = match PipeServer::bind(PIPE_NAME) {
            Ok(server) => server,
            Err(_) => {
                std::thread::sleep(RETRY_BACKOFF);
                continue;
            }
        };
        loop {
            let conn = match server.accept() {
                Ok(conn) => conn,
                Err(_) => {
                    std::thread::sleep(RETRY_BACKOFF);
                    break;
                }
            };
            // 同一连接可连续写多条 8 字节回推。
            loop {
                let mut buf = [0u8; NOTIFY_BYTES];
                let deadline = Instant::now() + READ_TIMEOUT;
                match conn.read_exact(&mut buf, deadline) {
                    Ok(()) => {
                        let row = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
                        let kind = i32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
                        // 行号 0 是非法值（协议是 1 基）—— 拒掉，避免下游按下标 0 误操作。
                        if row >= 1 {
                            record(row as usize, kind);
                        }
                    }
                    Err(_) => {
                        std::thread::sleep(RETRY_BACKOFF);
                        break;
                    }
                }
            }
        }
    }
}
