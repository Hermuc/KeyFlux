//! 文件 / 命名管道 / 共享内存 I/O 安全封装。
//!
//! - 共享内存走 winsafe 的 file mapping 安全 API（`HFILE::CreateFileMapping` +
//!   `MapViewOfFile` + 安全切片），不再经裸 FFI 封装。
//! - 命名管道走 tokio 的 Windows named pipe 安全 API（内部 overlapped IO），
//!   对外是同步阻塞接口 + 共享截止时间；不再手写 OVERLAPPED / CancelIoEx。

use std::cell::RefCell;
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};
use tokio::runtime::{Builder, Runtime};
use windows::Win32::Foundation::ERROR_PIPE_BUSY;
use winsafe::{self as w, co, prelude::*};

/// 管道分块读写的块大小（与旧实现一致：64 KiB）。
const PIPE_CHUNK_SIZE: usize = 64 * 1024;

/// 页文件支撑的命名共享内存段（RAII）。
///
/// 语义与旧裸 FFI 版保持一致：
/// - `create(name, len)` 创建或打开已有命名段，映射 `len` 字节，可写；
/// - `open(name, len)` 只打开已存在的命名段（不存在返回 `None`），只读映射；
/// - `write` 仅对可写映射有效，写入长度超限或只读映射返回 `false`；
/// - `as_slice` 返回全部 `len` 字节（生命周期受 `&self` 约束）。
pub struct MemoryMapping {
    // 字段顺序 = Drop 顺序：先解映射，再关映射句柄。
    view: w::guard::UnmapViewOfFileGuard,
    _map: w::guard::CloseHandleGuard<w::HFILEMAP>,
    len: usize,
    writable: bool,
}

impl std::fmt::Debug for MemoryMapping {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryMapping")
            .field("len", &self.len)
            .field("writable", &self.writable)
            .finish()
    }
}

impl MemoryMapping {
    /// 创建（或打开已有）命名共享内存段并映射 `len` 字节（读写）。
    pub fn create(name: &str, len: usize) -> Option<Self> {
        if len == 0 {
            return None;
        }
        let size = u64::try_from(len).ok()?;
        let map = w::HFILE::INVALID
            .CreateFileMapping(None, co::PAGE::READWRITE, None, Some(size), Some(name))
            .ok()?;
        let view = map
            .MapViewOfFile(co::FILE_MAP::READ | co::FILE_MAP::WRITE, 0, Some(len))
            .ok()?;
        Some(Self {
            view,
            _map: map,
            len,
            writable: true,
        })
    }

    /// 以只读权限打开已存在的命名共享内存段并映射 `len` 字节。
    ///
    /// winsafe 0.0.29 未封装 `OpenFileMappingW`，这里用
    /// `CreateFileMapping(INVALID_HANDLE_VALUE, name, size)` 打开已有对象：
    /// 对象存在时系统返回既有句柄并置 `ERROR_ALREADY_EXISTS`；若不存在则会
    /// 新建一个空段 —— 那种情况必须拒绝并立即关闭（恢复只读「只打开」语义）。
    pub fn open(name: &str, len: usize) -> Option<Self> {
        if len == 0 {
            return None;
        }
        let size = u64::try_from(len).ok()?;
        w::SetLastError(co::ERROR::SUCCESS);
        let map = w::HFILE::INVALID
            .CreateFileMapping(None, co::PAGE::READWRITE, None, Some(size), Some(name))
            .ok()?;
        if w::GetLastError() != co::ERROR::ALREADY_EXISTS {
            return None;
        }
        let view = map.MapViewOfFile(co::FILE_MAP::READ, 0, Some(len)).ok()?;
        Some(Self {
            view,
            _map: map,
            len,
            writable: false,
        })
    }

    /// 写入前置区域（只读映射或长度超限返回 `false`）。
    pub fn write(&mut self, data: &[u8]) -> bool {
        if !self.writable || data.len() > self.len {
            return false;
        }
        self.view.as_mut_slice(self.len)[..data.len()].copy_from_slice(data);
        true
    }

    /// 读取全部映射字节（生命周期受 `&self` 约束）。
    pub fn as_slice(&self) -> &[u8] {
        self.view.as_slice(self.len)
    }
}

/// 命名管道操作错误（安全 API 的语义化分类）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipeError {
    /// 管道忙（全部实例被占用）。
    Busy,
    /// 管道不存在 / 无法打开。
    NotRunning,
    /// 读写等待超时。
    Timeout,
    /// 连接断开或 IO 错误。
    Disconnected,
    /// 系统资源不足（创建运行时等失败）。
    OutOfMemory,
    /// 服务端创建管道实例失败。
    Bind,
}

fn new_runtime() -> Result<Runtime, PipeError> {
    Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .map_err(|_| PipeError::OutOfMemory)
}

fn remaining(deadline: Instant) -> Result<Duration, PipeError> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        Err(PipeError::Timeout)
    } else {
        Ok(left)
    }
}

fn write_all_pipe<P>(
    rt: &Runtime,
    pipe: &RefCell<P>,
    data: &[u8],
    deadline: Instant,
) -> Result<(), PipeError>
where
    P: AsyncWrite + Unpin,
{
    let mut offset = 0;
    while offset < data.len() {
        let chunk = (data.len() - offset).min(PIPE_CHUNK_SIZE);
        let wait = remaining(deadline)?;
        let mut guard = pipe.borrow_mut();
        let slice = &data[offset..offset + chunk];
        let outcome = rt.block_on(async {
            tokio::time::timeout(wait, AsyncWriteExt::write_all(&mut *guard, slice)).await
        });
        match outcome {
            Ok(Ok(())) => {}
            Ok(Err(_)) => return Err(PipeError::Disconnected),
            Err(_) => return Err(PipeError::Timeout),
        }
        offset += chunk;
    }
    Ok(())
}

fn read_exact_pipe<P>(
    rt: &Runtime,
    pipe: &RefCell<P>,
    buf: &mut [u8],
    deadline: Instant,
) -> Result<(), PipeError>
where
    P: AsyncRead + Unpin,
{
    let mut filled = 0;
    while filled < buf.len() {
        let chunk = (buf.len() - filled).min(PIPE_CHUNK_SIZE);
        let wait = remaining(deadline)?;
        let mut guard = pipe.borrow_mut();
        let target = &mut buf[filled..filled + chunk];
        let outcome = rt.block_on(async {
            tokio::time::timeout(wait, AsyncReadExt::read_exact(&mut *guard, target)).await
        });
        match outcome {
            Ok(Ok(_)) => {}
            Ok(Err(_)) => return Err(PipeError::Disconnected),
            Err(_) => return Err(PipeError::Timeout),
        }
        filled += chunk;
    }
    Ok(())
}

/// 命名管道客户端（同步阻塞封装；每次读写带共享截止时间）。
pub struct PipeClient {
    // 字段顺序 = Drop 顺序：先关连接，再释放运行时。
    pipe: RefCell<NamedPipeClient>,
    rt: Runtime,
}

impl std::fmt::Debug for PipeClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PipeClient").finish_non_exhaustive()
    }
}

impl PipeClient {
    /// 连接到命名管道 `name`（形如 `\\.\pipe\...`）。
    ///
    /// 能区分 `Busy`（`ERROR_PIPE_BUSY`）与 `NotRunning`（不存在/其它打开失败）。
    pub fn connect(name: &str) -> Result<Self, PipeError> {
        let rt = new_runtime()?;
        let opened = {
            let _enter = rt.enter();
            ClientOptions::new().open(name)
        };
        match opened {
            Ok(pipe) => Ok(Self {
                pipe: RefCell::new(pipe),
                rt,
            }),
            Err(e) => {
                let busy = i32::try_from(ERROR_PIPE_BUSY.0).ok();
                if e.raw_os_error() == busy {
                    Err(PipeError::Busy)
                } else {
                    Err(PipeError::NotRunning)
                }
            }
        }
    }

    /// 写出全部字节（分块；超过 `deadline` 返回 `Timeout`）。
    pub fn write_all(&self, data: &[u8], deadline: Instant) -> Result<(), PipeError> {
        write_all_pipe(&self.rt, &self.pipe, data, deadline)
    }

    /// 读满 `buf`（分块；超过 `deadline` 返回 `Timeout`）。
    pub fn read_exact(&self, buf: &mut [u8], deadline: Instant) -> Result<(), PipeError> {
        read_exact_pipe(&self.rt, &self.pipe, buf, deadline)
    }
}

/// 命名管道服务端（同步阻塞封装）。
pub struct PipeServer {
    // 字段顺序 = Drop 顺序：先关管道实例，再释放运行时。
    next: Option<NamedPipeServer>,
    name: String,
    rt: Runtime,
}

impl std::fmt::Debug for PipeServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PipeServer")
            .field("name", &self.name)
            .finish()
    }
}

impl PipeServer {
    /// 在 `name` 上创建首个监听实例。
    pub fn bind(name: &str) -> Result<Self, PipeError> {
        let rt = new_runtime()?;
        let mut server = Self {
            next: None,
            name: name.to_owned(),
            rt,
        };
        server.next = Some(server.create_instance()?);
        Ok(server)
    }

    fn create_instance(&self) -> Result<NamedPipeServer, PipeError> {
        let _enter = self.rt.enter();
        ServerOptions::new()
            .create(&self.name)
            .map_err(|_| PipeError::Bind)
    }

    /// 阻塞等待下一个客户端连接。
    ///
    /// 连接建立后立即创建下一个监听实例，缩短两次查询之间的空窗（客户端
    /// 不会因为上一连接仍在处理而拿到 `ERROR_PIPE_BUSY`）。
    pub fn accept(&mut self) -> Result<PipeConn<'_>, PipeError> {
        let current = match self.next.take() {
            Some(server) => server,
            None => self.create_instance()?,
        };
        self.rt
            .block_on(async { current.connect().await })
            .map_err(|_| PipeError::Disconnected)?;
        self.next = Some(self.create_instance()?);
        Ok(PipeConn {
            pipe: RefCell::new(current),
            rt: &self.rt,
        })
    }
}

/// 已连接的命名管道服务端连接（读写带共享截止时间）。
pub struct PipeConn<'a> {
    // 字段顺序 = Drop 顺序：先关连接，再离开运行时借用。
    pipe: RefCell<NamedPipeServer>,
    rt: &'a Runtime,
}

impl std::fmt::Debug for PipeConn<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PipeConn").finish_non_exhaustive()
    }
}

impl PipeConn<'_> {
    /// 写出全部字节（分块；超过 `deadline` 返回 `Timeout`）。
    pub fn write_all(&self, data: &[u8], deadline: Instant) -> Result<(), PipeError> {
        write_all_pipe(self.rt, &self.pipe, data, deadline)
    }

    /// 读满 `buf`（分块；超过 `deadline` 返回 `Timeout`）。
    pub fn read_exact(&self, buf: &mut [u8], deadline: Instant) -> Result<(), PipeError> {
        read_exact_pipe(self.rt, &self.pipe, buf, deadline)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::thread;

    use super::*;

    fn unique_name(prefix: &str) -> String {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        format!("{prefix}-{}-{n}", std::process::id())
    }

    #[test]
    fn memory_mapping_create_write_open_read() {
        let name = format!(r"Local\{}", unique_name("kf-win-mm-test"));
        let mut map = MemoryMapping::create(&name, 1024).expect("create");
        assert!(map.write(&[1, 2, 3, 4, 5]));

        let reader = MemoryMapping::open(&name, 1024).expect("open existing");
        assert_eq!(&reader.as_slice()[..5], &[1, 2, 3, 4, 5]);
        // 只读映射拒绝写入。
        let mut ro = reader;
        assert!(!ro.write(&[9]));
        assert_eq!(&ro.as_slice()[..5], &[1, 2, 3, 4, 5]);
        drop(ro);
        drop(map);
    }

    #[test]
    fn memory_mapping_open_missing_is_none_and_creates_nothing() {
        let name = format!(r"Local\{}", unique_name("kf-win-mm-missing"));
        assert!(MemoryMapping::open(&name, 256).is_none());
        // 失败的 open 不应留下新建段：紧接着 create 必须拿到新段（可写）
        let mut map = MemoryMapping::create(&name, 256).expect("create after failed open");
        assert!(map.write(&[7]));
        assert_eq!(map.as_slice()[0], 7);
    }

    #[test]
    fn named_pipe_client_server_roundtrip() {
        let name = format!(r"\\.\pipe\{}", unique_name("kf-win-pipe-test"));
        let server_name = name.clone();
        let server = thread::spawn(move || {
            let mut server = PipeServer::bind(&server_name).expect("bind");
            let conn = server.accept().expect("accept");
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut len_buf = [0u8; 4];
            conn.read_exact(&mut len_buf, deadline).expect("read len");
            let len = u32::from_le_bytes(len_buf) as usize;
            let mut body = vec![0u8; len];
            conn.read_exact(&mut body, deadline).expect("read body");
            assert_eq!(body, vec![0xAB; 70 * 1024]);
            conn.write_all(&[0xCD; 70 * 1024], deadline)
                .expect("write response");
        });

        let deadline = Instant::now() + Duration::from_secs(5);
        let client = loop {
            match PipeClient::connect(&name) {
                Ok(pipe) => break pipe,
                Err(PipeError::NotRunning) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(e) => panic!("connect: {e:?}"),
            }
        };
        let mut request = (70u32 * 1024).to_le_bytes().to_vec();
        request.extend_from_slice(&[0xAB; 70 * 1024]);
        client.write_all(&request, deadline).expect("write request");
        let mut response = vec![0u8; 70 * 1024];
        client
            .read_exact(&mut response, deadline)
            .expect("read response");
        assert_eq!(response, vec![0xCD; 70 * 1024]);
        server.join().expect("server thread");
    }

    #[test]
    fn named_pipe_server_accepts_successive_connections() {
        let name = format!(r"\\.\pipe\{}", unique_name("kf-win-pipe-seq"));
        let server_name = name.clone();
        let server = thread::spawn(move || {
            let mut server = PipeServer::bind(&server_name).expect("bind");
            for round in 0u32..2 {
                let conn = server.accept().expect("accept");
                let deadline = Instant::now() + Duration::from_secs(5);
                let mut byte = [0u8; 1];
                conn.read_exact(&mut byte, deadline).expect("read");
                assert_eq!(byte[0], round as u8);
                conn.write_all(&byte, deadline).expect("write");
            }
        });

        let deadline = Instant::now() + Duration::from_secs(5);
        for round in 0u32..2 {
            let client = loop {
                match PipeClient::connect(&name) {
                    Ok(pipe) => break pipe,
                    Err(PipeError::NotRunning) if Instant::now() < deadline => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(e) => panic!("connect round {round}: {e:?}"),
                }
            };
            client.write_all(&[round as u8], deadline).expect("write");
            let mut byte = [0u8; 1];
            client.read_exact(&mut byte, deadline).expect("read");
            assert_eq!(byte[0], round as u8);
        }
        server.join().expect("server thread");
    }

    #[test]
    fn named_pipe_read_honors_deadline() {
        let name = format!(r"\\.\pipe\{}", unique_name("kf-win-pipe-timeout"));
        let server_name = name.clone();
        let server = thread::spawn(move || {
            let mut server = PipeServer::bind(&server_name).expect("bind");
            let _conn = server.accept().expect("accept");
            thread::sleep(Duration::from_millis(200));
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        let client = loop {
            match PipeClient::connect(&name) {
                Ok(pipe) => break pipe,
                Err(PipeError::NotRunning) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(e) => panic!("connect: {e:?}"),
            }
        };
        let mut buf = [0u8; 4];
        // 服务端不发送数据：已过期截止时间必须立刻返回 Timeout，不阻塞。
        let res = client.read_exact(&mut buf, Instant::now());
        assert_eq!(res, Err(PipeError::Timeout));
        server.join().expect("server thread");
    }
}
