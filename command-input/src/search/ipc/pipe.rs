//! 同步 overlapped 管道传输层。
//!
//! 消息帧 = 8 字节头 `{ code: u32, size: u32 }` + `size` 字节数据（均为小端）。
//! 响应码：100 = OK_MORE_DATA（还有后续消息），200 = OK（最后一条），
//! 400/401/404/500/501 = 错误（见 ES `ipc3.h` IPC3_RESPONSE_*）。

use std::mem::size_of;
use std::thread::sleep;
use std::time::{Duration, Instant};

use kf_win::api::{
    CancelIoEx, CloseHandle, CreateEventW, CreateFileW, GetLastError, GetOverlappedResult,
    ReadFile, WaitForSingleObject, WriteFile,
};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    ERROR_IO_PENDING, ERROR_PIPE_BUSY, GENERIC_READ, GENERIC_WRITE, HANDLE, WAIT_OBJECT_0,
    WAIT_TIMEOUT,
};
use windows::Win32::Storage::FileSystem::{FILE_FLAG_OVERLAPPED, OPEN_EXISTING};
use windows::Win32::System::IO::OVERLAPPED;

use super::query::{StreamRead, COMMAND_SEARCH};
use super::Error;

/// 管道基础名（无实例后缀；实例形如 `Everything IPC (1.5a)`，见 ES ipc3_get_pipe_name）。
const PIPE_BASE: &str = r"\\.\pipe\Everything IPC";
/// 依次尝试的实例后缀：默认（无名实例）→ 1.5a → 1.5。
const INSTANCE_SUFFIXES: [&str; 3] = ["", " (1.5a)", " (1.5)"];
/// 整次查询（写请求 + 读响应）的截止预算：引擎侧 `SEND_TIMEOUT_MS = 3500`，
/// 再给连接重试最多 500ms 留余量（活体往返实测 ~12ms）。
const IO_TIMEOUT_MS: u32 = 2500;
/// 管道忙时的重试节奏。
///
/// 2026-10-27 由 2×50ms（总 100ms）放宽到 5×100ms（总 500ms）：Everything 同一时刻
/// 只服务一个查询，当它正被 GUI 或其他程序占用时管道会返回 ERROR_PIPE_BUSY，原预算
/// 太短，会把"对方暂时忙"误判成 `NotRunning` 而直接回落到 es.exe。
/// 参考 `ib-everything` 的默认 10s/100ms；我们保守取 500ms —— 本查询走同步路径
/// （旧 AHK 时代同样如此），等太久会直接表现成输入卡顿，宁可早回落也不要把命令框冻住。
const BUSY_RETRIES: u32 = 5;
const BUSY_RETRY_DELAY: Duration = Duration::from_millis(100);
/// 单条消息数据段的内存上限（防异常响应撑爆内存）。
const MAX_MESSAGE: usize = 64 * 1024 * 1024;
/// 一次查询所有消息的总数据预算。
const MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;
/// 一次查询最多接受的消息帧数（防对端刷空帧）。
const MAX_RESPONSE_MESSAGES: u32 = 65_536;
/// 分块读写的块大小。
const CHUNK_SIZE: usize = 64 * 1024;

const RESPONSE_OK: u32 = 200;
const RESPONSE_OK_MORE_DATA: u32 = 100;

/// Everything 1.5 管道客户端（同步；按连接线程使用）。
#[derive(Debug)]
pub struct Client {
    conn: Conn,
}

/// 持有句柄的连接（Drop 关闭管道与事件）。
#[derive(Debug)]
struct Conn {
    pipe: HANDLE,
    event: HANDLE,
}

impl Drop for Conn {
    fn drop(&mut self) {
        let _ = CloseHandle(self.pipe);
        let _ = CloseHandle(self.event);
    }
}

impl Client {
    /// 连接到运行中的 Everything。
    ///
    /// 依次尝试无名实例与 `1.5a` / `1.5` 实例；管道忙时短暂重试。
    pub fn connect() -> Result<Client, Error> {
        for round in 0..=BUSY_RETRIES {
            // 🔴 必须区分「忙」与「不存在」（2026-12-05 实测定位）：
            //   原实现对两者一视同仁地重试，于是 **Everything 根本没跑**时
            //   （管道不存在）也要白等 6 轮 × 100ms = **500ms**。
            //   实测证据：命令框窗口过程处理 WM_COPYDATA(KFC1) 稳定耗时
            //   501-502ms，正是这 5 次 sleep；期间引擎主循环的跨进程调用
            //   全部被堵住 —— 这就是「搜索模式打字卡顿」的真凶。
            //
            //   只有 `Busy`（管道存在、Everything 正在服务别的查询）才值得等；
            //   全部后缀都 `NotRunning` 说明 Everything 没跑，等再久也没用。
            let mut saw_busy = false;
            for suffix in INSTANCE_SUFFIXES {
                match Conn::open(suffix) {
                    Ok(conn) => return Ok(Client { conn }),
                    Err(Error::Busy) => {
                        saw_busy = true;
                        break; // 实例忙 → 等下一轮
                    }
                    Err(Error::NotRunning) => continue,
                    Err(e) => return Err(e),
                }
            }
            if !saw_busy {
                // 三个实例名全部不存在：Everything 没在跑，立即失败，
                // 让引擎马上回落到 es.exe 通道（它同样会报未运行，但至少
                // 不再白等 500ms）。
                return Err(Error::NotRunning);
            }
            if round < BUSY_RETRIES {
                sleep(BUSY_RETRY_DELAY);
            }
        }
        Err(Error::NotRunning)
    }

    /// 发送一条无数据命令并读取 4 字节 u32 响应（GET_* 查询类命令）。
    pub(crate) fn simple_u32(&self, code: u32) -> Result<u32, Error> {
        let mut reader = self.conn.request(code, &[])?;
        reader.read_u32()
    }

    /// 发送 SEARCH 命令并返回结果流读取器（格式解析见 query.rs）。
    pub(crate) fn search_stream(&self, packet: &[u8]) -> Result<ReplyReader<'_>, Error> {
        self.conn.request(COMMAND_SEARCH, packet)
    }
}

impl Conn {
    /// 打开指定实例后缀的管道。
    fn open(suffix: &str) -> Result<Conn, Error> {
        let mut name: Vec<u16> = PIPE_BASE.encode_utf16().collect();
        name.extend(suffix.encode_utf16());
        name.push(0);

        let pipe = CreateFileW(
            PCWSTR::from_raw(name.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            Default::default(),
            None,
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            None,
        );
        let pipe = match pipe {
            Ok(h) => h,
            Err(_) => {
                let err = GetLastError();
                return if err == ERROR_PIPE_BUSY {
                    Err(Error::Busy)
                } else {
                    Err(Error::NotRunning)
                };
            }
        };

        // 自动复位事件：一次只有一个未决 IO，触发后自动复位，无需手工 ResetEvent。
        let event = match CreateEventW(None, false, false, None) {
            Ok(e) => e,
            Err(_) => {
                let _ = CloseHandle(pipe);
                return Err(Error::OutOfMemory);
            }
        };

        Ok(Conn { pipe, event })
    }

    fn deadline() -> Instant {
        Instant::now() + Duration::from_millis(IO_TIMEOUT_MS as u64)
    }

    fn remaining_ms(deadline: Instant) -> Option<u32> {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            None
        } else {
            Some(left.as_millis().min(u128::from(u32::MAX)).max(1) as u32)
        }
    }

    /// 发送一条命令消息并进入响应读取。
    fn request(&self, code: u32, packet: &[u8]) -> Result<ReplyReader<'_>, Error> {
        let deadline = Self::deadline();
        let mut header = [0u8; 8];
        header[0..4].copy_from_slice(&code.to_le_bytes());
        header[4..8].copy_from_slice(&(packet.len() as u32).to_le_bytes());
        self.write_all(&header, deadline)?;
        self.write_all(packet, deadline)?;
        Ok(ReplyReader {
            conn: self,
            avail: 0,
            eof: false,
            deadline,
            remaining_budget: MAX_RESPONSE_BYTES,
            messages_left: MAX_RESPONSE_MESSAGES,
        })
    }

    /// 原样写出全部字节（分块；overlapped + 共享截止时间）。
    fn write_all(&self, mut buf: &[u8], deadline: Instant) -> Result<(), Error> {
        while !buf.is_empty() {
            let chunk = buf.len().min(CHUNK_SIZE);
            let written = self.io_write(&buf[..chunk], deadline)?;
            if written == 0 {
                return Err(Error::Disconnected);
            }
            buf = &buf[written..];
        }
        Ok(())
    }

    /// 原样读满全部字节（overlapped + 共享截止时间）。
    fn read_exact(&self, buf: &mut [u8], deadline: Instant) -> Result<(), Error> {
        let mut filled = 0;
        while filled < buf.len() {
            let chunk = (buf.len() - filled).min(CHUNK_SIZE);
            let read = self.io_read(&mut buf[filled..filled + chunk], deadline)?;
            if read == 0 {
                return Err(Error::Disconnected);
            }
            filled += read;
        }
        Ok(())
    }

    /// 单次 overlapped 写；返回传输字节数。超时先取消并等 IRP 结束再报错。
    fn io_write(&self, buf: &[u8], deadline: Instant) -> Result<usize, Error> {
        let mut overlapped = OVERLAPPED {
            hEvent: self.event,
            ..Default::default()
        };
        let mut transferred: u32 = 0;
        let immediate = WriteFile(
            self.pipe,
            Some(buf),
            Some(&mut transferred),
            Some(&mut overlapped),
        );
        self.finish_io(immediate, &mut overlapped, transferred, deadline)
    }

    /// 单次 overlapped 读；返回传输字节数。超时先取消并等 IRP 结束再报错。
    fn io_read(&self, buf: &mut [u8], deadline: Instant) -> Result<usize, Error> {
        let mut overlapped = OVERLAPPED {
            hEvent: self.event,
            ..Default::default()
        };
        let mut transferred: u32 = 0;
        let immediate = ReadFile(
            self.pipe,
            Some(buf),
            Some(&mut transferred),
            Some(&mut overlapped),
        );
        self.finish_io(immediate, &mut overlapped, transferred, deadline)
    }

    /// 取消未决 IO 并阻塞等待内核确认完成，确保返回后栈上 OVERLAPPED 与
    /// 调用方缓冲可以安全释放。
    fn cancel_and_wait(&self, overlapped: &mut OVERLAPPED) {
        let _ = CancelIoEx(self.pipe, Some(overlapped as *const OVERLAPPED));
        // CancelIoEx 是异步的：必须等到完成事件（INFINITE），否则返回即 UAF。
        let _ = WaitForSingleObject(self.event, u32::MAX);
        let mut ignored = 0u32;
        let _ = GetOverlappedResult(self.pipe, overlapped, &mut ignored, false);
    }

    /// 等待一次未决 IO 完成（即时完成则直接返回）；超时先取消并等待完成再报错。
    fn finish_io(
        &self,
        immediate: windows::core::Result<()>,
        overlapped: &mut OVERLAPPED,
        mut transferred: u32,
        deadline: Instant,
    ) -> Result<usize, Error> {
        if immediate.is_err() {
            let err = GetLastError();
            if err != ERROR_IO_PENDING {
                return Err(Error::Disconnected);
            }
            let Some(wait_ms) = Self::remaining_ms(deadline) else {
                self.cancel_and_wait(overlapped);
                return Err(Error::Timeout);
            };
            let wait = WaitForSingleObject(self.event, wait_ms);
            if wait.0 == WAIT_TIMEOUT.0 {
                self.cancel_and_wait(overlapped);
                return Err(Error::Timeout);
            }
            if wait.0 != WAIT_OBJECT_0.0 {
                self.cancel_and_wait(overlapped);
                return Err(Error::Disconnected);
            }
            let ok = GetOverlappedResult(self.pipe, overlapped, &mut transferred, false);
            if ok.is_err() {
                return Err(Error::Disconnected);
            }
        }
        Ok(transferred as usize)
    }
}

/// 响应消息流读取器：把 100/200 消息的数据段拼接为连续字节流。
#[derive(Debug)]
pub(crate) struct ReplyReader<'a> {
    conn: &'a Conn,
    /// 当前消息数据段剩余字节数。
    avail: usize,
    /// 是否已消费完最后一条（200）消息。
    eof: bool,
    /// 整次请求的截止时间（与写请求共享）。
    deadline: Instant,
    /// 所有响应消息累计剩余预算。
    remaining_budget: usize,
    /// 剩余允许的消息帧数。
    messages_left: u32,
}

impl StreamRead for ReplyReader<'_> {
    fn read_exact(&mut self, out: &mut [u8]) -> Result<(), Error> {
        let mut filled = 0;
        while filled < out.len() {
            if self.avail == 0 {
                if self.eof {
                    return Err(Error::Disconnected);
                }
                self.pull_message()?;
            }
            let n = self.avail.min(out.len() - filled);
            self.conn
                .read_exact(&mut out[filled..filled + n], self.deadline)?;
            filled += n;
            self.avail -= n;
        }
        Ok(())
    }
}

impl ReplyReader<'_> {
    /// 读取下一消息头，登记数据段长度；错误码直接映射为 `Error::Server`。
    fn pull_message(&mut self) -> Result<(), Error> {
        if self.messages_left == 0 {
            return Err(Error::BadResponse);
        }
        self.messages_left -= 1;
        let mut header = [0u8; size_of::<u32>() * 2];
        self.conn.read_exact(&mut header, self.deadline)?;
        let code = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
        let size = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
        if size > MAX_MESSAGE || size > self.remaining_budget {
            return Err(Error::BadResponse);
        }
        self.remaining_budget -= size;
        match code {
            RESPONSE_OK => {
                self.avail = size;
                self.eof = true;
            }
            RESPONSE_OK_MORE_DATA => {
                self.avail = size;
            }
            400..=599 => {
                // 错误消息的数据段不再读取；本连接此后不可复用（见 mod.rs 约定）。
                return Err(Error::Server(code));
            }
            _ => return Err(Error::BadResponse),
        }
        Ok(())
    }
}
