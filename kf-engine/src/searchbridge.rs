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
//! 引擎 → 命令框: WM_COPYDATA, dwData = 'KFC1'
//!   载荷 = [magic u32][max u32][sort_prop u32][sort_desc u32][qlen u32][q UTF-8][match_path u8]
//!   ⚠️ `match_path` 是**末尾追加**字段；旧命令框会因长度校验失败而拒收整条载荷，
//!      引擎随即回落 es.exe —— 这是有意的降级路径，不是错误。
//!   wParam = 引擎主窗口句柄（回推目标）
//!
//! 命令框 → 引擎: SendMessageTimeout 的**返回值**（非 0 = 成功）
//!   成功时镜像段已写好：共享内存 `Local\KeyFlux-CommandInput-Search-v1`
//!   镜像 = [magic 'KFM1'][count u32] + count × [flags u8][nlen u32][name][NUL][plen u32][path][NUL]
//! ```
//!
//! 🔴 **为什么镜像走共享内存而不是回发消息**（`EverythingHost.ahk:151-153`）：
//! AHK 线程在 `DllCall(SendMessage)` 期间不泵消息，命令框若同步 `SendMessage` 回推会死锁；
//! `PostMessage` 又不能携带跨进程内存。命令框在返回非 0 前已写好镜像段，
//! 时序天然同步（单写单读，无需锁）。
//!
//! # 降级
//!
//! 任何失败（框未运行 / 旧版 exe 不认识 KFC1 / Everything 未运行 / 超时）返回 `Err`，
//! 调用方回落到 `es.exe` 子进程通道。行为与升级前一致。

#![cfg(windows)]

use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Memory::{MapViewOfFile, OpenFileMappingW, FILE_MAP_READ};
use windows::Win32::UI::WindowsAndMessaging::{SendMessageTimeoutW, SMTO_ABORTIFHUNG, WM_COPYDATA};

/// `'K','F','C','1'` 的小端 u32（与 `bridge.rs:29` 同值）。
pub const QUERY_MAGIC: u32 = 0x3143_464B;
/// `'K','F','M','1'` 的小端 u32（与 `bridge.rs:32` 同值）。
pub const MIRROR_MAGIC: u32 = 0x314D_464B;
/// 共享内存段名（与 `bridge.rs:35` 同值）。
pub const MIRROR_NAME: &str = "Local\\KeyFlux-CommandInput-Search-v1";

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
/// `box_hwnd` 是命令框窗口句柄（`commandbox::find_command_box()`）。
/// `caller` 是回推目标（引擎主窗口句柄；命令框用它决定回推给谁）。
pub fn query(box_hwnd: HWND, caller: isize, req: &[u8]) -> Result<Vec<Hit>, String> {
    if req.is_empty() {
        return Err("载荷为空".into());
    }

    // WM_COPYDATA 的 dwData 放魔数，lpData 指向载荷，cbData 是长度。
    let mut cds = COPYDATASTRUCT {
        dwData: QUERY_MAGIC as usize,
        cbData: req.len() as u32,
        lpData: req.as_ptr() as *mut core::ffi::c_void,
    };

    let mut result: usize = 0;
    let ok = unsafe {
        SendMessageTimeoutW(
            box_hwnd,
            WM_COPYDATA,
            windows::Win32::Foundation::WPARAM(caller as usize),
            windows::Win32::Foundation::LPARAM(&mut cds as *mut _ as isize),
            SMTO_ABORTIFHUNG,
            SEND_TIMEOUT_MS,
            Some(&mut result),
        )
    };

    if ok.0 == 0 {
        return Err("0x40C 发送失败或超时（命令框未响应）".into());
    }
    if result == 0 {
        // 命令框明确回了 0：不认识 KFC1 / Everything 未运行 / 查询失败。
        return Err("命令框返回失败（Everything 不可用或版本不支持 KFC1）".into());
    }

    read_mirror()
}

/// 打开并读取共享内存镜像段。
fn read_mirror() -> Result<Vec<Hit>, String> {
    let name: Vec<u16> = MIRROR_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    let handle: HANDLE =
        unsafe { OpenFileMappingW(FILE_MAP_READ.0, false, windows::core::PCWSTR(name.as_ptr())) }
            .map_err(|e| format!("打开镜像段失败: {e}"))?;

    let view = unsafe { MapViewOfFile(handle, FILE_MAP_READ, 0, 0, 0) };
    if view.Value.is_null() {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(handle);
        }
        return Err("映射镜像段失败".into());
    }

    // 镜像段的实际长度无法直接查（MapViewOfFile 不返回大小），
    // 但协议规定上限 256 KiB（`bridge.rs:38` 的 MIRROR_CAP）。
    // 读满上限再解析 —— 解析器按 count 与长度前缀自会停下，多余字节不影响。
    const MIRROR_CAP: usize = 256 * 1024;
    let bytes = unsafe { std::slice::from_raw_parts(view.Value as *const u8, MIRROR_CAP) };
    let hits = decode_mirror(bytes);

    unsafe {
        let _ = windows::Win32::System::Memory::UnmapViewOfFile(view);
        let _ = windows::Win32::Foundation::CloseHandle(handle);
    }
    Ok(hits)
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
}
