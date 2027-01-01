//! 0x40C 查询桥的引擎侧：把搜索交给命令框进程执行，读回共享内存镜像。
//!
//! # 为什么是这条通道，而不是 spawn `es.exe`
//!
//! AHK 版最初是「spawn es.exe → 导出文件 → 逐行解析 → 0x406 回推」，
//! `EverythingHost.ahk:146-147` 记录了它被取代的原因。实测（`EverythingPrewarm.ahk:5-9`）：
//!
//!   `es.exe -version`（纯启动，无查询） = 121~135ms
//!   `es -n 1000 -export-txt` 全量查询   = 126~136ms
//!
//! **查询本身只有 5~15ms，90% 是进程启动的固定成本。** 每次按键都启一个进程，
//! 手感是「明显卡一下」。
//!
//! 0x40C 把查询交给**已经在跑**的命令框进程（它内嵌 Everything 1.5 管道客户端），
//! 正常查询约 12ms。
//!
//! # 协议（与 `command-input/src/search/bridge.rs` 严格对应）
//!
//! ```text
//! 引擎 → 命令框: 命名管道 \\.\pipe\KeyFlux-CommandInput-Query-v1
//!   请求帧 = [len u32 LE][载荷]
//!   载荷 = [magic u32 'KFC1'][max u32][sort_prop u32][sort_desc u32][qlen u32][q UTF-8][match_path u8]
//!
//! 命令框 → 引擎: 响应 [status u32 LE]（1 = 成功且镜像已写好；0 = 失败）
//!   成功时镜像段已写好：共享内存 `Local\KeyFlux-CommandInput-Search-v1`
//!   镜像 = [magic 'KFM1'][count u32] + count × [flags u8][nlen u32][name][NUL][plen u32][path][NUL]
//! ```
//!
//! 共享内存镜像字节布局保持不变（与旧引擎/旧命令框可互通）；命令框后台查询服务
//! （`command-input/src/search/bridge.rs` 的 `spawn_query_server`）在写镜像之后
//! 才回 `status = 1`，管道响应充当同步点（单写单读，无需锁）。
//!
//! # 混布降级
//!
//! - 新引擎 + 旧命令框：旧命令框没有上述命名管道，连接立即失败 → 返回 `Err`，
//!   调用方回落 `es.exe`（行为与升级前一致）。
//! - 旧引擎 + 新命令框：旧引擎仍走 `WM_COPYDATA('KFC1')`，新命令框窗口过程保留
//!   该旧路径，行为不变。
//!
//! 任何失败（命令框未运行 / 旧版无查询管道 / Everything 未运行 / 超时）返回 `Err`，
//! 调用方回落到 `es.exe` 子进程通道。

#![cfg(windows)]

use std::time::{Duration, Instant};

use kf_win::api::{MemoryMapping, PipeClient, PipeError};
use windows::Win32::Foundation::HWND;

/// `'K','F','C','1'` 的小端 u32（与 `bridge.rs:29` 同值）。
pub const QUERY_MAGIC: u32 = 0x3143_464B;
/// `'K','F','M','1'` 的小端 u32（与 `bridge.rs:32` 同值）。
pub const MIRROR_MAGIC: u32 = 0x314D_464B;
/// 共享内存段名（与 `bridge.rs:35` 同值）。
pub const MIRROR_NAME: &str = "Local\\KeyFlux-CommandInput-Search-v1";
/// 查询服务命名管道名（与 `command-input/src/search/bridge.rs` 同值）。
pub const QUERY_PIPE_NAME: &str = r"\\.\pipe\KeyFlux-CommandInput-Query-v1";

/// 发送超时：必须大于命令框内部 IO 超时（3s），正常查询约 12ms。
pub const SEND_TIMEOUT_MS: u32 = 3500;

/// 一条搜索结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// 文件名（不含路径）。
    pub name: String,
    /// 命中项的路径。
    ///
    /// 🔴 2026-12-05 修正（审查发现）：本字段的文档两度写错 ——
    /// 先写「完整路径」（与 command-input 侧不符），
    /// 后改成「父目录」（与引擎侧自己也不符）。
    ///
    /// **实测事实**：
    /// · es.exe 通道（`kf-core/src/esearch.rs`）用的是 `-full-path-and-name`，
    ///   拿到的是**完整路径**；
    /// · 0x40C 桥通道由 command-input 的 `encode_mirror` 写入，
    ///   那侧写的是 `hit.full_path()`（`bridge.rs`），同样是**完整路径**。
    ///
    /// 所以消费者**不要**再拼 name —— 拼接会得到 `C:\dir\file.txt\file.txt`。
    /// 引擎侧唯一消费者（`esearchcmd.rs` 的 `esearch_open_selected`）
    /// 只取本字段不拼 name，行为是对的；按错误文档去「修正」反而会引入 bug。
    pub path: String,
    /// 是否是目录。
    pub is_folder: bool,
}

/// 编码 0x40C 请求载荷。
///
/// 布局见模块文档。`query` 为空也允许（Everything 会返回全部）。
///
/// # `match_path` 的版本兼容
///
/// 该字段**追加在载荷末尾**（`[q UTF-8]` 之后），旧命令框按
/// 「`20 + qlen == len`」校验会**拒绝**带此字段的载荷 → 引擎自动回落 es.exe，
/// 行为与升级前一致（不崩、不静默错位）。因此**不必更换魔数**。
///
/// 代价：新引擎 + 旧命令框 = 桥一直失败、永远走回落通道（130ms）。
/// 混布场景请同批更新两端 —— 与既有「旧命令框不认识 KFC1」的处理口径一致。
pub fn encode_query(
    query: &str,
    max_results: u32,
    sort_property: u32,
    sort_descending: bool,
    match_path: bool,
) -> Vec<u8> {
    let q = query.as_bytes();
    let mut out = Vec::with_capacity(21 + q.len());
    out.extend_from_slice(&QUERY_MAGIC.to_le_bytes());
    out.extend_from_slice(&max_results.to_le_bytes());
    out.extend_from_slice(&sort_property.to_le_bytes());
    out.extend_from_slice(&(sort_descending as u32).to_le_bytes());
    out.extend_from_slice(&(q.len() as u32).to_le_bytes());
    out.extend_from_slice(q);
    out.push(match_path as u8);
    out
}

/// 解析镜像段。
///
/// 任何结构问题返回空 `Vec` —— 镜像是对端写的，绝不让它带崩引擎。
pub fn decode_mirror(bytes: &[u8]) -> Vec<Hit> {
    if bytes.len() < 8 {
        return Vec::new();
    }
    let magic = u32::from_le_bytes(match bytes[0..4].try_into() {
        Ok(b) => b,
        Err(_) => return Vec::new(),
    });
    if magic != MIRROR_MAGIC {
        return Vec::new();
    }
    let count = u32::from_le_bytes(match bytes[4..8].try_into() {
        Ok(b) => b,
        Err(_) => return Vec::new(),
    }) as usize;

    let mut hits = Vec::new();
    let mut i = 8usize;
    for _ in 0..count {
        // flags u8
        if i >= bytes.len() {
            break;
        }
        let flags = bytes[i];
        i += 1;

        // name: [len u32][bytes][NUL]
        let Some((name, ni)) = read_str(bytes, i) else {
            break;
        };
        i = ni;

        // path: [len u32][bytes][NUL]
        let Some((path, pi)) = read_str(bytes, i) else {
            break;
        };
        i = pi;

        hits.push(Hit {
            name,
            path,
            is_folder: flags & 0x01 != 0,
        });
    }
    hits
}

/// 读一个「长度前缀 + UTF-8 + 尾部 NUL」的字符串。返回 (字符串, 新下标)。
fn read_str(bytes: &[u8], start: usize) -> Option<(String, usize)> {
    if start + 4 > bytes.len() {
        return None;
    }
    let len = u32::from_le_bytes(bytes[start..start + 4].try_into().ok()?) as usize;
    let s = start + 4;
    let e = s.checked_add(len)?;
    if e + 1 > bytes.len() {
        return None;
    }
    let text = String::from_utf8(bytes[s..e].to_vec()).ok()?;
    // 尾部有一个不计入长度的 NUL —— 这是两端格式的一部分（AHK 的 StrGet 靠它停）。
    Some((text, e + 1))
}

/// 发一次 0x40C 查询并读回结果。
///
/// 通过命名管道 [`QUERY_PIPE_NAME`] 把请求交给命令框后台查询服务：写
/// `[len u32 LE][req]`，读 `[status u32 LE]`（1 = 成功且镜像已写好）。
/// `box_hwnd`（原命令框窗口句柄）与 `caller`（原回推目标）为兼容旧接口
/// 保留：新传输不再需要窗口句柄，结果由引擎经 0x406 回推。
pub fn query(_box_hwnd: HWND, _caller: isize, req: &[u8]) -> Result<Vec<Hit>, String> {
    query_named(QUERY_PIPE_NAME, MIRROR_NAME, req)
}

/// [`query`] 的实现：管道名与镜像段名可注入（单测用唯一名字，避免与真实
/// 命令框进程共享的管道/镜像互相干扰）。
fn query_named(pipe_name: &str, mirror_name: &str, req: &[u8]) -> Result<Vec<Hit>, String> {
    if req.is_empty() {
        return Err("载荷为空".into());
    }
    if req.len() > 64 * 1024 {
        return Err("载荷过长".into());
    }
    let len = u32::try_from(req.len()).map_err(|_| "载荷过长".to_string())?;
    let deadline = Instant::now() + Duration::from_millis(u64::from(SEND_TIMEOUT_MS));
    let client = connect_pipe(pipe_name, deadline)?;

    // 请求帧 = [len u32 LE][KFC1 载荷]；载荷布局与旧 WM_COPYDATA 完全一致。
    let mut frame = Vec::with_capacity(4 + req.len());
    frame.extend_from_slice(&len.to_le_bytes());
    frame.extend_from_slice(req);
    client
        .write_all(&frame, deadline)
        .map_err(|e| pipe_io_error("写请求", e))?;

    let mut status = [0u8; 4];
    client
        .read_exact(&mut status, deadline)
        .map_err(|e| pipe_io_error("读响应", e))?;
    if u32::from_le_bytes(status) != 1 {
        // 命令框明确回了 0：Everything 未运行 / 查询失败 / 版本不支持 KFC1。
        return Err("命令框返回失败（Everything 不可用或版本不支持 KFC1）".into());
    }

    read_mirror(mirror_name)
}

/// 连接命令框查询服务；`Busy` 时在截止时间内短暂重试（服务端正处理上一连接），
/// 不存在等错误立即失败回落 es.exe。
fn connect_pipe(pipe_name: &str, deadline: Instant) -> Result<PipeClient, String> {
    loop {
        match PipeClient::connect(pipe_name) {
            Ok(client) => return Ok(client),
            Err(PipeError::Busy) => {
                if Instant::now() >= deadline {
                    return Err("0x40C 查询管道忙（超时）".into());
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(PipeError::NotRunning) => {
                return Err("命令框查询服务未就绪（命令框未运行或版本不支持查询桥）".into())
            }
            Err(e) => return Err(format!("连接命令框查询服务失败: {e:?}")),
        }
    }
}

fn pipe_io_error(stage: &str, e: PipeError) -> String {
    match e {
        PipeError::Timeout => format!("0x40C {stage}超时（命令框未响应）"),
        _ => format!("0x40C {stage}失败: {e:?}"),
    }
}

/// 打开并读取共享内存镜像段。
fn read_mirror(name: &str) -> Result<Vec<Hit>, String> {
    // 镜像段的实际长度无法直接查，但协议规定上限 256 KiB（`bridge.rs:38` 的
    // MIRROR_CAP）。按上限映射再解析 —— 解析器按 count 与长度前缀自会停下，
    // 多余字节不影响。
    const MIRROR_CAP: usize = 256 * 1024;
    let mm = MemoryMapping::open(name, MIRROR_CAP).ok_or_else(|| "打开镜像段失败".to_string())?;
    Ok(decode_mirror(mm.as_slice()))
}

/// 把搜索结果转成命令框的 KFR3 载荷。
///
/// # 版式
///
/// 用**双行 + 图标**（`RowStyle::Stacked`），不是缩写的单行：
/// 文件搜索结果的主文本是文件名、副文本是完整路径，两者都必要 ——
/// 用户要靠路径区分同名的 `index.js`。
///
/// # 为什么 title 用文件名而不是完整路径
///
/// 命令框按 title 提图标（`results.rs` 的图标提取读 title 的扩展名），
/// 完整路径会让「.js」这种后缀被目录名淹没。
pub fn hits_to_payload(hits: &[Hit], selected: usize) -> Vec<u8> {
    use kf_core::resultpayload::{encode_payload, Item, RowStyle};

    let items: Vec<Item> = hits
        .iter()
        .map(|h| Item {
            title: h.name.clone(),
            subtitle: h.path.clone(),
        })
        .collect();

    // selected 是 i32：-1 = 无高亮。
    let sel = if hits.is_empty() {
        -1
    } else {
        selected.min(hits.len() - 1) as i32
    };
    encode_payload(&items, sel, RowStyle::Stacked)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 载荷布局必须与 `command-input/src/search/bridge.rs` 的 `decode_query` 逐字节一致。
    #[test]
    fn encode_query_layout_matches_command_input() {
        let p = encode_query("abc", 1000, 0, false, false);
        // [0..4) 魔数
        assert_eq!(&p[0..4], b"KFC1");
        // [4..8) max_results
        assert_eq!(u32::from_le_bytes(p[4..8].try_into().unwrap()), 1000);
        // [8..12) sort_property
        assert_eq!(u32::from_le_bytes(p[8..12].try_into().unwrap()), 0);
        // [12..16) sort_descending
        assert_eq!(u32::from_le_bytes(p[12..16].try_into().unwrap()), 0);
        // [16..20) query_len
        assert_eq!(u32::from_le_bytes(p[16..20].try_into().unwrap()), 3);
        // [20..23) query
        assert_eq!(&p[20..23], b"abc");
        // [23] match_path
        assert_eq!(p[23], 0);
        assert_eq!(p.len(), 24);
    }

    /// `match_path` 是末尾追加的 1 字节，不改变前面任何字段的偏移。
    #[test]
    fn match_path_is_trailing_byte() {
        let on = encode_query("abc", 1000, 0, false, true);
        let off = encode_query("abc", 1000, 0, false, false);
        assert_eq!(on.len(), off.len());
        assert_eq!(on[..23], off[..23], "前缀必须完全一致");
        assert_eq!(on[23], 1);
        assert_eq!(off[23], 0);
    }

    /// **端到端链路**：引擎编码 → 命令框解码（此处按 bridge.rs 的口径复刻）。
    ///
    /// 守护的是「引擎置了 true，命令框必须读到 true」——
    /// 中间任何一端写错字节偏移，这个测试就会红。
    #[test]
    fn match_path_survives_full_roundtrip() {
        // 复刻 command-input/src/search/bridge.rs 的 decode_query（仅取所需字段）
        fn decode(bytes: &[u8]) -> Option<(String, bool)> {
            if bytes.len() < 20 {
                return None;
            }
            if u32::from_le_bytes(bytes[0..4].try_into().ok()?) != QUERY_MAGIC {
                return None;
            }
            let qlen = u32::from_le_bytes(bytes[16..20].try_into().ok()?) as usize;
            let end = 20usize.checked_add(qlen)?;
            let match_path = match bytes.len().checked_sub(end)? {
                0 => false,
                1 => bytes[end] != 0,
                _ => return None,
            };
            let text = String::from_utf8(bytes[20..end].to_vec()).ok()?;
            Some((text, match_path))
        }

        for (mp, q) in [(true, "hexora"), (false, "hexora"), (true, ""), (false, "")] {
            let payload = encode_query(q, 1000, 0, false, mp);
            let (got_text, got_mp) = decode(&payload).expect("命令框必须能解出这条载荷");
            assert_eq!(got_text, q, "检索词往返必须无损");
            assert_eq!(got_mp, mp, "match_path 往返必须无损 (q={q:?})");
        }
    }

    /// 旧引擎（不带 match_path）的载荷，新命令框必须能解出 `false`。
    #[test]
    fn legacy_payload_without_match_path_still_decodes() {
        // 手工构造旧格式：20 + qlen，没有尾部字节
        let mut legacy = Vec::new();
        legacy.extend_from_slice(&QUERY_MAGIC.to_le_bytes());
        legacy.extend_from_slice(&1000u32.to_le_bytes());
        legacy.extend_from_slice(&0u32.to_le_bytes());
        legacy.extend_from_slice(&0u32.to_le_bytes());
        legacy.extend_from_slice(&6u32.to_le_bytes());
        legacy.extend_from_slice(b"hexora");
        assert_eq!(legacy.len(), 26);

        // 新格式应在同一载荷后多 1 字节
        let modern = encode_query("hexora", 1000, 0, false, true);
        assert_eq!(modern.len(), 27);
        assert_eq!(modern[..26], legacy[..], "旧格式必须完全一致");
    }

    #[test]
    fn sort_descending_is_one_not_true() {
        let p = encode_query("x", 10, 5, true, false);
        assert_eq!(u32::from_le_bytes(p[12..16].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(p[8..12].try_into().unwrap()), 5);
    }

    #[test]
    fn empty_query_is_allowed() {
        // 空检索词是合法的（Everything 返回全部）。
        let p = encode_query("", 10, 0, false, false);
        assert_eq!(p.len(), 21);
        assert_eq!(u32::from_le_bytes(p[16..20].try_into().unwrap()), 0);
    }

    /// 手工构造一个镜像段，验证解析。
    fn build_mirror(hits: &[(&str, &str, bool)]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&MIRROR_MAGIC.to_le_bytes());
        out.extend_from_slice(&(hits.len() as u32).to_le_bytes());
        for (name, path, is_dir) in hits {
            out.push(if *is_dir { 1u8 } else { 0u8 });
            out.extend_from_slice(&(name.len() as u32).to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.push(0); // 尾部 NUL（不计入长度）
            out.extend_from_slice(&(path.len() as u32).to_le_bytes());
            out.extend_from_slice(path.as_bytes());
            out.push(0);
        }
        out
    }

    #[test]
    fn decode_mirror_reads_name_path_and_folder_flag() {
        let m = build_mirror(&[("a.txt", "C:\\a.txt", false), ("docs", "C:\\docs", true)]);
        let hits = decode_mirror(&m);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].name, "a.txt");
        assert_eq!(hits[0].path, "C:\\a.txt");
        assert!(!hits[0].is_folder);
        assert_eq!(hits[1].name, "docs");
        assert!(hits[1].is_folder);
    }

    #[test]
    fn decode_mirror_handles_cjk() {
        // UTF-8 多字节：长度前缀是**字节数**，不是字符数。
        let m = build_mirror(&[("文档.txt", "D:\\文档.txt", false)]);
        let hits = decode_mirror(&m);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "文档.txt");
    }

    #[test]
    fn decode_mirror_rejects_bad_magic() {
        let mut m = build_mirror(&[("a", "b", false)]);
        m[0] = 0xFF;
        assert!(decode_mirror(&m).is_empty());
    }

    #[test]
    fn decode_mirror_truncated_input_does_not_panic() {
        // 镜像是对端写的，绝不能让畸形数据带崩引擎。
        let m = build_mirror(&[("a.txt", "C:\\a.txt", false)]);
        for cut in 0..m.len() {
            let _ = decode_mirror(&m[..cut]); // 只要不 panic 就过
        }
    }

    #[test]
    fn decode_mirror_stops_at_count_without_reading_past_end() {
        // count 声称 100 条但只给了 1 条的数据 —— 必须停下而不是 panic。
        let mut m = build_mirror(&[("a", "b", false)]);
        m[4..8].copy_from_slice(&100u32.to_le_bytes());
        let hits = decode_mirror(&m);
        assert_eq!(hits.len(), 1, "只解析出实际存在的那条");
    }

    #[test]
    fn hits_to_payload_uses_stacked_style() {
        let hits = vec![Hit {
            name: "a.txt".into(),
            path: "C:\\a.txt".into(),
            is_folder: false,
        }];
        let p = hits_to_payload(&hits, 0);
        // [0..4) 'KFR3'
        assert_eq!(&p[0..4], b"KFR3");
        // [4..8) selected = 0
        assert_eq!(i32::from_le_bytes(p[4..8].try_into().unwrap()), 0);
        // [8..12) count = 1
        assert_eq!(u32::from_le_bytes(p[8..12].try_into().unwrap()), 1);
        // [12..16) style = 0（Stacked = 双行 + 图标）
        assert_eq!(u32::from_le_bytes(p[12..16].try_into().unwrap()), 0);
    }

    #[test]
    fn hits_to_payload_empty_means_no_highlight() {
        let p = hits_to_payload(&[], 0);
        assert_eq!(i32::from_le_bytes(p[4..8].try_into().unwrap()), -1);
        assert_eq!(u32::from_le_bytes(p[8..12].try_into().unwrap()), 0);
    }

    #[test]
    fn hits_to_payload_clamps_selected() {
        let hits = vec![Hit {
            name: "a".into(),
            path: "b".into(),
            is_folder: false,
        }];
        // selected 越界必须夹紧，不能发出让命令框越界读的下标。
        let p = hits_to_payload(&hits, 99);
        assert_eq!(i32::from_le_bytes(p[4..8].try_into().unwrap()), 0);
    }

    /// 新命名管道查询协议端到端（引擎侧）：请求帧 `[len][payload]` → 状态 1 +
    /// 共享内存镜像 → decode_mirror；状态 0 必须返回 Err（引擎据此回落 es.exe）。
    #[test]
    fn query_pipe_protocol_roundtrip_and_failure_status() {
        use std::sync::atomic::{AtomicU32, Ordering};
        use std::sync::mpsc;
        use std::thread;
        use std::time::{Duration, Instant};

        use kf_win::api::{MemoryMapping, PipeServer};

        static SEQ: AtomicU32 = AtomicU32::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let pipe_name = format!(r"\\.\pipe\KeyFlux-QueryTest-{}-{n}", std::process::id());
        let mirror_name = format!(r"Local\KeyFlux-MirrorTest-{}-{n}", std::process::id());
        let mirror_bytes = build_mirror(&[("a.txt", "C:\\a.txt", false)]);
        let expected_req = encode_query("hexora", 1000, 5, true, true);
        let req_check = expected_req.clone();

        let mut server = PipeServer::bind(&pipe_name).expect("bind query pipe");
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let mirror_name_server = mirror_name.clone();
        let server = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            let conn = server.accept().expect("accept #1");
            let mut len_buf = [0u8; 4];
            conn.read_exact(&mut len_buf, deadline)
                .expect("read len #1");
            let len = u32::from_le_bytes(len_buf) as usize;
            let mut body = vec![0u8; len];
            conn.read_exact(&mut body, deadline).expect("read body #1");
            assert_eq!(body, req_check, "请求帧载荷必须与 encode_query 一致");
            let mut map =
                MemoryMapping::create(&mirror_name_server, 256 * 1024).expect("mirror create");
            assert!(map.write(&mirror_bytes));
            conn.write_all(&1u32.to_le_bytes(), deadline)
                .expect("status #1");
            // 保持镜像段存活直到客户端读完（客户端返回后发信号）。
            let _ = done_rx.recv_timeout(Duration::from_secs(5));
            drop(conn);
            drop(map);

            let conn = server.accept().expect("accept #2");
            conn.read_exact(&mut len_buf, deadline)
                .expect("read len #2");
            let len = u32::from_le_bytes(len_buf) as usize;
            let mut body = vec![0u8; len];
            conn.read_exact(&mut body, deadline).expect("read body #2");
            conn.write_all(&0u32.to_le_bytes(), deadline)
                .expect("status #2");
        });

        let hits = query_named(&pipe_name, &mirror_name, &expected_req).expect("query ok");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "a.txt");
        assert_eq!(hits[0].path, "C:\\a.txt");
        let _ = done_tx.send(());

        let err = query_named(&pipe_name, &mirror_name, &expected_req).expect_err("status 0");
        assert!(err.contains("命令框返回失败"), "unexpected err: {err}");
        server.join().expect("server thread");
    }
}
