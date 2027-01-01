//! 0x40C 查询桥 (T0'): 引擎把查询交给本进程执行，取代"spawn es.exe → 落盘 →
//! AHK 逐行解析 → 0x406 回推"的旧搬运链。
//!
//! 主通道（安全 IPC）: 引擎连命名管道 [`QUERY_PIPE_NAME`]，发
//! `[len u32 LE][KFC1 载荷]` → 本进程后台服务线程（[`spawn_query_server`]）用
//! [`super::ipc`] 查询 Everything → 排序 → 写共享内存镜像 → 回
//! `[status u32 LE]`（1=成功, 0=失败）。引擎收到 1 后读镜像取 items。
//! 任何一步失败都回 0 —— 引擎侧据此**自动回落** es.exe 旧通道。
//!
//! 旧引擎兼容（混合部署）: 旧引擎仍发 `WM_COPYDATA(dwData='KFC1')`，本进程
//! 窗口过程保留原处理（`wndproc::on_ipc_query`），行为不变；
//! 新引擎 + 旧命令框时管道不存在，引擎立即回落 es.exe（降级语义与升级前一致）。
//!
//! 为什么用共享内存回传结果: 镜像段布局与旧 AHK/旧引擎完全一致
//! (`Local\KeyFlux-CommandInput-Search-v1`, `KFM1`)，新引擎与旧命令框无需
//! 改布局；写入完成与响应状态的先后顺序保证引擎读到的是本次结果。

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use kf_win::api::{MemoryMapping, PipeConn, PipeError, PipeServer};

use super::ipc::{Client, Hit, SearchRequest};
use crate::results::Item;

/// 0x40C 载荷/消息魔数 `'K','F','C','1'` (小端 u32; dwData 同值)。
/// 魔数即版本号 —— 未来格式变更换 '2', 旧发送方自然被拒。
pub const QUERY_MAGIC: u32 = 0x3143_464B;

/// 镜像段魔数 `'K','F','M','1'`。
pub const MIRROR_MAGIC: u32 = 0x314D_464B;

/// 镜像段名 (`Local\` = 当前会话命名空间; 引擎与命令框同用户同会话)。
pub const MIRROR_NAME: &str = "Local\\KeyFlux-CommandInput-Search-v1";

/// 镜像段容量: 1000 条上限 × ~150B/条 的余量 (超限截断, 见 [`encode_mirror`])。
pub const MIRROR_CAP: usize = 256 * 1024;

/// 镜像条目标志位: 目录。
pub const MIRROR_FLAG_DIR: u8 = 0x01;

/// 0x40C 查询服务命名管道名（引擎 `kf-engine/src/searchbridge.rs` 同值）。
pub const QUERY_PIPE_NAME: &str = r"\\.\pipe\KeyFlux-CommandInput-Query-v1";

/// 单次查询请求载荷上限（与旧 WM_COPYDATA 校验一致）。
const QUERY_PAYLOAD_MAX: usize = 64 * 1024;
/// 接收请求帧的读超时（引擎连接后立即写；避免坏连接长期占住服务）。
const QUERY_REQUEST_TIMEOUT_MS: u64 = 3000;
/// 回写响应状态超时。
const QUERY_RESPONSE_TIMEOUT_MS: u64 = 1000;

/// 0x40C 请求 (载荷解码产物)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryReq {
    pub max_results: u32,
    /// IPC3 排序属性 ID (0=名称; 引擎侧镜像 Everything GUI 的当前排序)。
    pub sort_property: u32,
    pub sort_descending: bool,
    /// 是否连路径一起匹配。缺省 `false` —— 旧引擎不带该字段。
    pub match_path: bool,
    pub text: String,
}

/// 0x40C 载荷解码。布局 (全小端):
/// ```text
///   [0..4)  魔数 'KFC1'
///   [4..8)  max_results u32
///   [8..12) sort_property u32
///   [12..16) sort_descending u32 (0/1)
///   [16..20) query_len u32
///   [20..)   query UTF-8
///   [20+qlen] match_path u8      ← 可选 (旧引擎不带)
/// ```
/// 任何结构问题返回 `None` (调用方忽略该消息, 绝不让对端数据带崩命令框)。
///
/// # `match_path` 的兼容策略
///
/// 新引擎在 query 之后多带 1 字节。这里**同时接受两种长度**:
/// - `20 + qlen`          → 旧引擎, `match_path = false`
/// - `20 + qlen + 1`      → 新引擎, 读该字节 (`!= 0`)
///
/// 其余长度一律拒收。这样**新命令框可以配旧引擎**（降级为不匹配路径），
/// 而旧命令框配新引擎会整条拒收 → 引擎回落 es.exe（见 searchbridge.rs 注释）。
pub fn decode_query(bytes: &[u8]) -> Option<QueryReq> {
    if bytes.len() < 20 || bytes.len() > 64 * 1024 {
        return None;
    }
    let magic = u32::from_le_bytes(bytes[0..4].try_into().ok()?);
    if magic != QUERY_MAGIC {
        return None;
    }
    let max_results = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
    let sort_property = u32::from_le_bytes(bytes[8..12].try_into().ok()?);
    let sort_descending = u32::from_le_bytes(bytes[12..16].try_into().ok()?) != 0;
    let qlen = u32::from_le_bytes(bytes[16..20].try_into().ok()?) as usize;
    let end = 20usize.checked_add(qlen)?;
    // 只接受「不带 match_path」或「带 1 字节 match_path」两种长度。
    let match_path = match bytes.len().checked_sub(end)? {
        0 => false,
        1 => bytes[end] != 0,
        _ => return None,
    };
    let text = String::from_utf8(bytes[20..end].to_vec()).ok()?;
    Some(QueryReq {
        max_results,
        sort_property,
        sort_descending,
        match_path,
        text,
    })
}

/// 镜像编码 (纯函数, 单测锁定格式; 旧 AHK 侧镜像解析在 EverythingHost，已随 AHK 退役)。
/// 布局 (全小端):
/// ```text
///   [0..4) 魔数 'KFM1'
///   [4..8) count u32
///   重复 count 次: [flags u8 (bit0=目录)][nlen u32][name UTF-8][NUL][plen u32][path UTF-8][NUL]
/// ```
/// 字符串各带一个不计入长度的 NUL —— 旧 AHK 侧用 `StrGet(指针, "UTF-8")` 按 NUL 停,
/// 无长度参数可用 (这是既有格式的一部分, 不是可选项)。
/// 超出 [`MIRROR_CAP`] 时截断条目 (count 相应缩小) —— 条数策略本就由引擎的
/// max_results 控制, 截断只是防御异常参数。
pub fn encode_mirror(hits: &[Hit]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + 98 * hits.len());
    out.extend_from_slice(&MIRROR_MAGIC.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // count 占位, 收尾回填
    let mut count: u32 = 0;
    for hit in hits {
        let name = hit.name.as_bytes();
        let full = hit.full_path();
        let path = full.as_bytes();
        let need = 1 + 4 + name.len() + 1 + 4 + path.len() + 1;
        if out.len() + need > MIRROR_CAP {
            break;
        }
        let flags = if hit.is_dir { MIRROR_FLAG_DIR } else { 0 };
        out.push(flags);
        out.extend_from_slice(&(name.len() as u32).to_le_bytes());
        out.extend_from_slice(name);
        out.push(0);
        out.extend_from_slice(&(path.len() as u32).to_le_bytes());
        out.extend_from_slice(path);
        out.push(0);
        count += 1;
    }
    out[4..8].copy_from_slice(&count.to_le_bytes());
    out
}

/// 通道状态日志（**仅在状态变化时**写一行）。
///
/// 为什么需要：0x40C 失败在引擎侧只表现为"回落 es-cli"——UI 看不出、引擎错误日志里
/// 也没有，排查时无法区分"连不上 Everything"与"查询被服务器拒绝/超时"。
/// 本函数把原因落到 `%TEMP%\kf-commandinput-ipc.log`，与旧 AHK 侧
/// `kf-everything-channel.log` 对称（该侧已退役；一边记谁在查，一边记查的时候出了什么错）。
///
/// 为什么只在变化时写：命中失败时每一键都会重试一次，逐次写会刷爆文件。
static LAST_STATE_DOWN: AtomicBool = AtomicBool::new(false);

pub(crate) fn note_channel(state: &str, msg: &str) {
    let down = state == "down";
    if LAST_STATE_DOWN.swap(down, Ordering::Relaxed) == down {
        return; // 状态未变化，不重复写
    }
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let line = format!("[{state}] unix={ts} {msg}\n");
    append_log(&line);
}

/// 落盘（两级候选）：先 `%TEMP%`，失败退到 exe 所在目录。
///
/// 为什么要 fallback：本机实测计划任务（Highest/Interactive）拉起的进程里
/// `std::env::temp_dir()` 不可写，日志**静默消失**——诊断代码写着却不产出任何东西，
/// 比没有更糟（排查时会误以为"这条分支没走到"）。exe 目录（部署树 bin/）是同用户可写的。
fn append_log(line: &str) {
    use std::io::Write;
    const NAME: &str = "kf-commandinput-ipc.log";

    let mut candidates: Vec<std::path::PathBuf> = vec![std::env::temp_dir().join(NAME)];
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(std::path::Path::to_path_buf))
    {
        candidates.push(dir.join(NAME));
    }
    for path in candidates {
        let ok = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .and_then(|mut f| f.write_all(line.as_bytes()))
            .is_ok();
        if ok {
            return;
        }
    }
}

/// 桥: 缓存 IPC 客户端 + 惰性创建镜像段 (单线程 UI 线程持有, 无锁)。
#[derive(Debug)]
pub struct Bridge {
    client: Option<Client>,
    mapping: Option<MemoryMapping>,
}

impl Bridge {
    pub fn new() -> Self {
        Self {
            client: None,
            mapping: None,
        }
    }

    /// 执行一次查询。失败 (Everything 未运行/超时/断连) 返回 `None`,
    /// 调用方据此让引擎回落旧通道; 出错的连接按约定丢弃, 下次重连。
    pub fn query(&mut self, req: &QueryReq) -> Option<Vec<Hit>> {
        if self.client.is_none() {
            match Client::connect() {
                Ok(c) => {
                    note_channel("ok", "connected");
                    self.client = Some(c);
                }
                Err(e) => {
                    note_channel("down", &format!("connect: {e:?}"));
                    return None;
                }
            }
        }
        let search = SearchRequest {
            text: req.text.clone(),
            offset: 0,
            max_results: req.max_results,
            // 由引擎决定（新引擎置 true）；旧引擎不带该字段 → false，行为不变。
            match_path: req.match_path,
            sort_property: req.sort_property,
            sort_descending: req.sort_descending,
        };
        match self.client.as_ref()?.search(&search) {
            Ok(reply) => Some(reply.items),
            Err(e) => {
                // 记下失败原因：connect 失败 / 服务器拒绝 / 超时 / 断连 在引擎侧
                // 只表现为"回落 es"，不写日志则无从区分（2026-10-27 实测卡在这里）。
                note_channel("down", &format!("search: {e:?}"));
                self.client = None; // Err 后连接不可复用 (见 ipc/mod.rs 约定)
                None
            }
        }
    }

    /// 写镜像段 (惰性创建)。失败返回 `false` (段创建失败/写入超限)。
    pub fn write_mirror(&mut self, hits: &[Hit]) -> bool {
        if !self.ensure_mapping() {
            return false;
        }
        let bytes = encode_mirror(hits);
        if bytes.len() > MIRROR_CAP || bytes.is_empty() {
            return false;
        }
        self.mapping
            .as_mut()
            .map(|m| m.write(&bytes))
            .unwrap_or(false)
    }

    /// 惰性创建命名镜像段 (页文件支撑, 读写全开)。
    fn ensure_mapping(&mut self) -> bool {
        if self.mapping.is_some() {
            return true;
        }
        match MemoryMapping::create(MIRROR_NAME, MIRROR_CAP) {
            Some(m) => {
                self.mapping = Some(m);
                true
            }
            None => false,
        }
    }
}

impl Default for Bridge {
    fn default() -> Self {
        Self::new()
    }
}

/// 启动 0x40C 查询服务后台线程（命名管道 [`QUERY_PIPE_NAME`]）。
///
/// 线程独占一个 [`Bridge`]（Everything IPC 客户端 + 共享内存镜像），依次
/// 接收引擎请求：读 `[len u32 LE][KFC1 载荷]` → 查询 + 排序 → 写镜像 →
/// 回 `[status u32 LE]`（1=成功, 0=失败）。任何失败都回 0，引擎据此回落 es.exe。
/// 旧引擎的 `WM_COPYDATA(KFC1)` 路径仍由窗口过程处理（混合部署兼容）。
pub fn spawn_query_server() {
    let spawned = std::thread::Builder::new()
        .name("kfc-query-server".into())
        .spawn(run_query_server);
    if let Err(e) = spawned {
        note_channel("down", &format!("query server spawn 失败: {e}"));
    }
}

fn run_query_server() {
    let mut bridge = Bridge::new();
    loop {
        let mut server = match PipeServer::bind(QUERY_PIPE_NAME) {
            Ok(server) => server,
            Err(e) => {
                note_channel("down", &format!("query server bind 失败: {e:?}"));
                std::thread::sleep(Duration::from_millis(200));
                continue;
            }
        };
        loop {
            let conn = match server.accept() {
                Ok(conn) => conn,
                Err(e) => {
                    note_channel("down", &format!("query server accept 失败: {e:?}"));
                    std::thread::sleep(Duration::from_millis(50));
                    break;
                }
            };
            if let Err(e) = handle_query_conn(&conn, &mut bridge) {
                // 读/写超时或对端中途断开：只记状态，服务继续。
                note_channel("down", &format!("query server io 失败: {e:?}"));
            }
        }
    }
}

fn handle_query_conn(conn: &PipeConn<'_>, bridge: &mut Bridge) -> Result<(), PipeError> {
    let read_deadline = Instant::now() + Duration::from_millis(QUERY_REQUEST_TIMEOUT_MS);
    let mut len_buf = [0u8; 4];
    conn.read_exact(&mut len_buf, read_deadline)?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > QUERY_PAYLOAD_MAX {
        note_channel("down", &format!("query server: 非法载荷长度 {len}"));
        return write_status(conn, 0);
    }
    let mut payload = vec![0u8; len];
    conn.read_exact(&mut payload, read_deadline)?;
    let Some(req) = decode_query(&payload) else {
        note_channel(
            "down",
            &format!("query server: decode_query 失败 len={len}"),
        );
        return write_status(conn, 0);
    };
    let Some(mut hits) = bridge.query(&req) else {
        return write_status(conn, 0);
    };
    // 排序（唯一真源在 search::ranking）：Everything 只按列排、结果平权，启动器要的是
    // "最可能的那条在第 1 行"。排完再写镜像 —— 引擎侧收到的行号与框内显示一致。
    super::ranking::rank(&mut hits, &req.text);
    if !bridge.write_mirror(&hits) {
        note_channel("down", "write_mirror 失败（共享内存段）");
        return write_status(conn, 0);
    }
    note_channel(
        "ok",
        &format!("query server+mirror ok: hits={}", hits.len()),
    );
    write_status(conn, 1)
}

fn write_status(conn: &PipeConn<'_>, status: u32) -> Result<(), PipeError> {
    let deadline = Instant::now() + Duration::from_millis(QUERY_RESPONSE_TIMEOUT_MS);
    conn.write_all(&status.to_le_bytes(), deadline)
}

/// 把 IPC 命中转为本体结果行 (Flow Launcher 双行版式: 标题=文件名, 副标题=完整路径)。
pub fn hits_to_items(hits: &[Hit]) -> Vec<Item> {
    hits.iter()
        .map(|h| Item::new(h.name.clone(), h.full_path()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(name: &str, path: &str, is_dir: bool) -> Hit {
        Hit {
            name: name.into(),
            path: path.into(),
            is_dir,
            run_count: 0,
        }
    }

    #[test]
    fn decode_query_golden() {
        let mut b = Vec::new();
        b.extend_from_slice(&QUERY_MAGIC.to_le_bytes());
        b.extend_from_slice(&300u32.to_le_bytes());
        b.extend_from_slice(&5u32.to_le_bytes()); // date modified
        b.extend_from_slice(&1u32.to_le_bytes()); // descending
        b.extend_from_slice(&2u32.to_le_bytes());
        b.extend_from_slice(b"ab");
        let req = decode_query(&b).expect("decode");
        assert_eq!(
            req,
            QueryReq {
                max_results: 300,
                sort_property: 5,
                sort_descending: true,
                // 旧引擎不带 match_path 字节 → 缺省 false
                match_path: false,
                text: "ab".into(),
            }
        );
    }

    /// 新引擎在 query 之后多带 1 字节 match_path —— 必须被正确读出。
    #[test]
    fn decode_query_accepts_trailing_match_path() {
        let mut b = Vec::new();
        b.extend_from_slice(&QUERY_MAGIC.to_le_bytes());
        b.extend_from_slice(&300u32.to_le_bytes());
        b.extend_from_slice(&5u32.to_le_bytes());
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&2u32.to_le_bytes());
        b.extend_from_slice(b"ab");
        b.push(1); // match_path = true
        let req = decode_query(&b).expect("decode");
        assert!(req.match_path);
        assert_eq!(req.text, "ab");

        // 同一载荷把末字节改成 0 → false，其余字段不变
        let mut b2 = b.clone();
        *b2.last_mut().unwrap() = 0;
        let req2 = decode_query(&b2).expect("decode");
        assert!(!req2.match_path);
        assert_eq!(req2.text, "ab");
    }

    #[test]
    fn decode_query_rejects_malformed() {
        assert!(decode_query(&[]).is_none());
        assert!(decode_query(&[0u8; 8]).is_none());
        let mut b = Vec::new();
        b.extend_from_slice(&QUERY_MAGIC.to_le_bytes());
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes()); // len=0 但总长 > 20
        b.extend_from_slice(&[0u8; 5]);
        assert!(decode_query(&b).is_none());

        // 尾部多余字节 > 1 必须拒收（只有 0 或 1 字节的尾部是合法的）
        let mut c = Vec::new();
        c.extend_from_slice(&QUERY_MAGIC.to_le_bytes());
        c.extend_from_slice(&1u32.to_le_bytes());
        c.extend_from_slice(&0u32.to_le_bytes());
        c.extend_from_slice(&0u32.to_le_bytes());
        c.extend_from_slice(&0u32.to_le_bytes());
        c.extend_from_slice(&[1u8, 0u8]); // 2 字节尾部
        assert!(decode_query(&c).is_none(), "尾部 2 字节应拒收");
    }

    #[test]
    fn mirror_roundtrip() {
        let hits = vec![
            hit("src", r"D:\Code\src", true),
            hit("a.txt", "C:\\", false),
        ];
        let m = encode_mirror(&hits);
        assert_eq!(&m[0..4], &MIRROR_MAGIC.to_le_bytes());
        assert_eq!(u32::from_le_bytes(m[4..8].try_into().unwrap()), 2);
        // 逐条回读 (模拟引擎侧解析: 字符串按 len 读 + 跳过 NUL 终止符)
        let mut off = 8usize;
        for (i, h) in hits.iter().enumerate() {
            let flags = m[off];
            off += 1;
            let nlen = u32::from_le_bytes(m[off..off + 4].try_into().unwrap()) as usize;
            off += 4;
            let name = &m[off..off + nlen];
            assert_eq!(m[off + nlen], 0, "item {i} name NUL 终止");
            off += nlen + 1;
            let plen = u32::from_le_bytes(m[off..off + 4].try_into().unwrap()) as usize;
            off += 4;
            let path = &m[off..off + plen];
            assert_eq!(m[off + plen], 0, "item {i} path NUL 终止");
            off += plen + 1;
            assert_eq!(name, h.name.as_bytes(), "item {i}");
            assert_eq!(path, h.full_path().as_bytes(), "item {i}");
            assert_eq!(flags & MIRROR_FLAG_DIR != 0, h.is_dir, "item {i}");
        }
        assert_eq!(off, m.len(), "无残留字节");
    }

    #[test]
    fn mirror_empty() {
        let m = encode_mirror(&[]);
        assert_eq!(m.len(), 8);
        assert_eq!(u32::from_le_bytes(m[4..8].try_into().unwrap()), 0);
    }

    #[test]
    fn mirror_truncates_at_cap() {
        // 单条超大 (名字 ~240KB) 的命中会触发容量截断: 至少保留头与 count 自洽。
        let big = "x".repeat(MIRROR_CAP);
        let m = encode_mirror(&[hit(&big, "C:\\", false), hit("ok", "C:\\", false)]);
        let count = u32::from_le_bytes(m[4..8].try_into().unwrap());
        assert_eq!(count, 0, "首条即超限 ⇒ 全部截断");
        assert!(m.len() <= MIRROR_CAP);
    }
}
