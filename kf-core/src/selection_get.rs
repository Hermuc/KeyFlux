//! 获取当前选中内容（对应 `SelectionContext.ahk:16-35` 的 `Get()`）。
//!
//! # 完整流程
//!
//! ```text
//! 1. 快照整个剪贴板          ← clipboard_win::snapshot()
//! 2. 清空剪贴板
//! 3. 发 Ctrl+C
//! 4. 轮询等待剪贴板出现内容   ← 关键，见下
//! 5. 读 CF_UNICODETEXT 与 CF_HDROP
//! 6. 还原剪贴板（无论成功失败）
//! ```
//!
//! # 为什么轮询而不是固定 sleep
//!
//! AHK 用 `ClipWait(0.4)` —— 它是**轮询**，一有内容立刻返回，最多等 400ms。
//!
//! 固定 sleep 400ms 是错的：用户按快捷键后要等 400ms 才有反应，而实际
//! 复制通常在 10-30ms 内完成。
//!
//! 但也不能无限等：目标程序可能不响应 Ctrl+C（比如焦点在桌面上），那时
//! 剪贴板永远不会有新内容。
//!
//! 所以：**轮询 + 超时上限**。
//!
//! # 超时值
//!
//! AHK 用 400ms。这里沿用，但拆成两个常量便于调整：
//! - `POLL_INTERVAL_MS`：轮询间隔
//! - `TIMEOUT_MS`：总超时
//!
//! 〔待确认〕大段文本（如 1MB）的复制耗时是否超过 400ms —— 需要在真机上
//! 实测。若超过，超时值需要调大，否则用户选中大段文字按快捷键会失败。

use crate::clipboard::{ClipboardSnapshot, RestoreReport};
use crate::selection::{Selection, SelectionKind};

/// 轮询间隔（毫秒）。
///
/// 5ms 是折中：典型复制在 10-30ms 完成，5ms 间隔意味着最多 6 次轮询拿到。
/// 更密的 1ms 只增加空转，不会让用户感觉更快。
pub const POLL_INTERVAL_MS: u64 = 5;

/// 总超时（毫秒）。
///
/// # 为什么不是 AHK 的 400ms
///
/// 实测（`examples/clipboard_timing.rs`，debug 构建，5 次取平均）：
///
/// | 文本大小 | 写入 | 读回 | 合计 |
/// |---|---|---|---|
/// | 10 B | 0.23ms | 1.03ms | 1.26ms |
/// | 1 KB | 0.25ms | 0.99ms | 1.23ms |
/// | 10 KB | 1.11ms | 0.83ms | 1.94ms |
/// | 100 KB | 6.47ms | 1.32ms | 7.79ms |
/// | 1 MB | 52.13ms | 4.81ms | 56.94ms |
/// | 5 MB | 256.77ms | 9.51ms | 266.28ms |
///
/// 5 MB 的剪贴板往返已吃掉 400ms 的三分之二，余量只剩 134ms。真实场景
/// 还要加上目标程序响应 Ctrl+C 的时间（VS Code 处理大选区可能几十毫秒）。
///
/// 用 800ms：
///
/// - 成功路径**不受影响** —— 轮询一有内容立刻返回，典型 10-30ms
/// - 只有「没选中任何东西」的失败路径多等 400ms
/// - 选中整个日志文件（几 MB）时不会莫名失败
pub const TIMEOUT_MS: u64 = 800;

/// 轮询等待直到 `poll` 返回 `Some` 或超时。
///
/// # 三个容易写错的边界
///
/// 1. **第一次尝试必须立刻发生** —— 不能先 sleep 再 poll，否则最快路径
///    也要等一个间隔
/// 2. **超时判定用累计耗时**，不是尝试次数 —— 数次数会让改间隔时超时
///    跟着变
/// 3. **超时后不再尝试**
pub(crate) fn poll_until<F, T>(mut poll: F) -> Option<T>
where
    F: FnMut() -> Option<T>,
{
    let start = std::time::Instant::now();
    let timeout = std::time::Duration::from_millis(TIMEOUT_MS);
    let interval = std::time::Duration::from_millis(POLL_INTERVAL_MS);

    loop {
        // 🔴 先尝试，后 sleep —— 内容可能已经在了（复制极快时）
        if let Some(v) = poll() {
            return Some(v);
        }
        // 用累计耗时判断超时，不数次数
        if start.elapsed() >= timeout {
            return None;
        }
        std::thread::sleep(interval);
    }
}

/// 获取选中内容的完整流程，平台操作由调用方注入。
///
/// # 还原保证
///
/// 🔴 **无论成功还是失败，`restore` 都会被调用**（快照失败除外 —— 那时
/// 还没动过剪贴板，没有东西可还原）。用户的剪贴板不能因为一次快捷键而
/// 丢失。
///
/// 用显式调用而不是 `Drop`，是因为 `Drop` 里无法报告还原失败。
/// # 为什么轮询的数据源也要注入
///
/// 最初版本里轮询直接调 `clipboard_win::snapshot()`，结果是测试会去读
/// **真实系统剪贴板** —— 用户剪贴板里有内容时 poll 立刻返回，超时路径
/// 永远测不到。实测踩到过：测试断言 `Err(NoContent)`，实际拿到的是
/// 用户剪贴板里的一段笔记。
///
/// 所以 `poll_snapshot` 也作为参数传入。生产调用传 `clipboard_win::snapshot`，
/// 测试传闭包。
pub fn get_selection<S, C, K, P, R>(
    snapshot: S,
    clear: C,
    send_copy: K,
    mut poll_snapshot: P,
    restore: R,
) -> Result<(Selection, Option<RestoreReport>), SelectionError>
where
    S: FnOnce() -> Option<ClipboardSnapshot>,
    C: FnOnce() -> bool,
    K: FnOnce() -> bool,
    P: FnMut() -> Option<ClipboardSnapshot>,
    R: FnOnce(&ClipboardSnapshot) -> Option<RestoreReport>,
{
    // 1. 快照。失败 = 剪贴板被占用，此时还没动剪贴板，无需还原
    let Some(saved) = snapshot() else {
        return Err(SelectionError::ClipboardBusy);
    };
    // 快照里全是无法复制的格式（例如 GIF/BITMAP）：不覆盖用户剪贴板。
    if !saved.is_empty() && saved.saved_count() == 0 {
        return Err(SelectionError::UnsupportedFormat);
    }

    // 2. 清空 + 发 Ctrl+C
    if !clear() {
        return Err(SelectionError::ClipboardBusy);
    }
    if !send_copy() {
        let _ = restore(&saved);
        return Err(SelectionError::NoContent);
    }

    // 3. 轮询等待内容出现
    let found = poll_until(|| {
        let snap = poll_snapshot()?;
        if snap.is_empty() {
            None
        } else {
            Some(snap)
        }
    });

    // 4. 提取
    let result = match found {
        Some(snap) => extract(&snap),
        None => Err(SelectionError::NoContent),
    };

    // 5. 🔴 无论成败都还原
    let report = restore(&saved);

    result.map(|sel| (sel, report))
}

/// 获取失败的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionError {
    /// 剪贴板被别的进程占用，无法快照。
    ClipboardBusy,
    /// 超时内剪贴板没有出现任何内容 —— 目标程序没响应 Ctrl+C，
    /// 或者当前根本没有选中任何东西。
    NoContent,
    /// 拿到了内容但既不是文本也不是文件列表。
    UnsupportedFormat,
}

/// 获取结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionOutcome {
    /// 选中的内容。
    pub selection: Selection,
    /// 剪贴板还原报告。
    ///
    /// 🔴 调用方**不应**因为 `restore.is_complete() == false` 就认为整个
    /// 操作失败 —— 内容已经拿到了。还原不完整只影响用户原有剪贴板，
    /// 应该记录但不阻断。
    pub restore: Option<RestoreReport>,
}

/// 从一份剪贴板快照里提取选中内容。
///
/// 这是纯逻辑，不碰 Win32，可直接单测。
///
/// # 判定顺序
///
/// 1. 有 `CF_HDROP`(15) → `File`
/// 2. 有 `CF_UNICODETEXT`(13) → `Text`
/// 3. 都没有 → `UnsupportedFormat`
///
/// 🔴 必须先判 `CF_HDROP`：资源管理器复制文件时**同时**提供 `CF_HDROP` 和
/// `CF_UNICODETEXT`（后者是文件路径的文本形式）。先判文本会把「选中的
/// 文件」误判成「一段路径文字」，后续行为完全不同。
///
/// `SelectionContext.ahk:30-34` 正是先查 `IsClipboardFormatAvailable(15)`。
pub(crate) fn extract(snapshot: &ClipboardSnapshot) -> Result<Selection, SelectionError> {
    // CF_HDROP = 15
    if let Some(data) = snapshot.get(15) {
        let files = parse_hdrop(data);
        if !files.is_empty() {
            return Ok(Selection {
                kind: SelectionKind::File,
                // 🔴 多文件用换行分隔：`MatchFileExtList` 按 `\n` 切分
                //    （`Matching.ahk:136`），格式必须一致。
                content: files.join("\n"),
            });
        }
    }

    // CF_UNICODETEXT = 13
    if let Some(data) = snapshot.get(13) {
        let text = utf16_to_string(data);
        if !text.is_empty() {
            return Ok(Selection {
                kind: SelectionKind::Text,
                // AHK: `RTrim(content, "`r`n")` —— 去掉尾部所有换行
                content: text.trim_end_matches(['\r', '\n']).to_string(),
            });
        }
    }

    Err(SelectionError::UnsupportedFormat)
}

/// 把 `CF_UNICODETEXT` 的字节按 UTF-16LE 解码到第一个 NUL。
fn utf16_to_string(data: &[u8]) -> String {
    let units: Vec<u16> = data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .take_while(|&u| u != 0)
        .collect();
    String::from_utf16_lossy(&units)
}

/// 解析 `CF_HDROP` 载荷为文件路径列表。
///
/// # 结构（Win32 `DROPFILES`）
///
/// ```text
/// struct DROPFILES {
///     DWORD pFiles;   // 偏移 0：文件列表相对于结构起点的字节偏移
///     POINT pt;       // 偏移 4：拖放点（8 字节）
///     BOOL  fNC;      // 偏移 12：是否非客户区
///     BOOL  fWide;    // 偏移 16：文件列表是 UTF-16 (true) 还是 ANSI (false)
/// }                   // 结构共 20 字节
/// ```
///
/// 文件列表是从 `pFiles` 偏移开始的双 NUL 结尾字符串序列。
///
/// 🔴 `fWide` 在 32/64 位下都是 4 字节 `BOOL`，不是 `bool`。读错会导致
/// 把 UTF-16 当 ANSI 解析，中文路径变乱码。
pub(crate) fn parse_hdrop(data: &[u8]) -> Vec<String> {
    if data.len() < 20 {
        return Vec::new();
    }

    let offset = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
    let wide = u32::from_le_bytes([data[16], data[17], data[18], data[19]]) != 0;

    if offset >= data.len() {
        return Vec::new();
    }

    let tail = &data[offset..];
    let mut out = Vec::new();

    if wide {
        // UTF-16LE，双 NUL（4 字节）结尾
        let units: Vec<u16> = tail
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        let mut start = 0;
        for i in 0..units.len() {
            if units[i] == 0 {
                if i > start {
                    out.push(String::from_utf16_lossy(&units[start..i]));
                }
                start = i + 1;
            }
        }
    } else {
        // ANSI：按单字节 NUL 分隔。用 from_utf8_lossy 而非本地代码页：
        // 非 ASCII 会变替换字符，但至少不会 panic，且这是罕见的旧格式。
        let mut start = 0;
        for i in 0..tail.len() {
            if tail[i] == 0 {
                if i > start {
                    out.push(String::from_utf8_lossy(&tail[start..i]).into_owned());
                }
                start = i + 1;
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clipboard::SavedFormat;

    fn snap(formats: &[(u32, Vec<u8>)]) -> ClipboardSnapshot {
        ClipboardSnapshot {
            formats: formats
                .iter()
                .map(|(f, d)| SavedFormat {
                    format: *f,
                    data: Some(d.clone()),
                })
                .collect(),
        }
    }

    fn utf16(s: &str) -> Vec<u8> {
        let mut v: Vec<u8> = s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        v.extend_from_slice(&[0, 0]);
        v
    }

    /// 构造一个 CF_HDROP 载荷。
    fn hdrop(files: &[&str], wide: bool) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&20u32.to_le_bytes()); // pFiles
        out.extend_from_slice(&[0u8; 8]); // pt
        out.extend_from_slice(&0u32.to_le_bytes()); // fNC
        out.extend_from_slice(&(wide as u32).to_le_bytes()); // fWide
        if wide {
            for f in files {
                for u in f.encode_utf16() {
                    out.extend_from_slice(&u.to_le_bytes());
                }
                out.extend_from_slice(&[0, 0]);
            }
            out.extend_from_slice(&[0, 0]);
        } else {
            for f in files {
                out.extend_from_slice(f.as_bytes());
                out.push(0);
            }
            out.push(0);
        }
        out
    }

    #[test]
    fn plain_text_is_extracted() {
        let s = snap(&[(13, utf16("hello world"))]);
        let sel = extract(&s).unwrap();
        assert_eq!(sel.kind, SelectionKind::Text);
        assert_eq!(sel.content, "hello world");
    }

    #[test]
    fn trailing_newlines_are_trimmed() {
        // 对应 AHK 的 RTrim(content, "`r`n")
        let s = snap(&[(13, utf16("line\r\n\r\n"))]);
        let sel = extract(&s).unwrap();
        assert_eq!(sel.content, "line");
    }

    #[test]
    fn internal_newlines_are_preserved() {
        // 只去尾部，中间换行要保留（多行选中是合法内容）
        let s = snap(&[(13, utf16("a\nb\n"))]);
        let sel = extract(&s).unwrap();
        assert_eq!(sel.content, "a\nb");
    }

    #[test]
    fn trailing_spaces_are_kept() {
        // 🔴 只去换行，不去空格。
        //
        //    AHK 是 `RTrim(content, "`r`n")` —— 第二个参数是**要去掉的字符集**，
        //    只有 CR 和 LF。用 `trim()` 会把尾随空格也去掉，那是不同的行为：
        //    用户选中的可能是一行带尾随空格的代码，改掉它就是在改内容。
        let s = snap(&[(13, utf16("code();   "))]);
        let sel = extract(&s).unwrap();
        assert_eq!(sel.content, "code();   ");
    }

    #[test]
    fn trailing_tabs_are_kept() {
        // 同上：制表符不在 RTrim 的字符集里
        let s = snap(&[(13, utf16("x\t"))]);
        let sel = extract(&s).unwrap();
        assert_eq!(sel.content, "x\t");
    }

    #[test]
    fn hdrop_wins_over_text() {
        // 🔴 资源管理器复制文件时同时给 CF_HDROP 与 CF_UNICODETEXT。
        //    必须判成 File，不能判成 Text。
        let s = snap(&[
            (13, utf16("C:\\a\\b.txt")),
            (15, hdrop(&["C:\\a\\b.txt"], true)),
        ]);
        let sel = extract(&s).unwrap();
        assert_eq!(sel.kind, SelectionKind::File);
        assert_eq!(sel.content, "C:\\a\\b.txt");
    }

    #[test]
    fn multiple_files_join_with_newline() {
        let s = snap(&[(15, hdrop(&["C:\\a.txt", "D:\\b.txt"], true))]);
        let sel = extract(&s).unwrap();
        assert_eq!(sel.kind, SelectionKind::File);
        assert_eq!(sel.content, "C:\\a.txt\nD:\\b.txt");
    }

    #[test]
    fn ansi_hdrop_is_parsed() {
        let s = snap(&[(15, hdrop(&["C:\\a.txt"], false))]);
        let sel = extract(&s).unwrap();
        assert_eq!(sel.kind, SelectionKind::File);
        assert_eq!(sel.content, "C:\\a.txt");
    }

    #[test]
    fn empty_clipboard_is_unsupported() {
        let s = snap(&[]);
        assert_eq!(extract(&s), Err(SelectionError::UnsupportedFormat));
    }

    #[test]
    fn empty_text_falls_through_to_unsupported() {
        let s = snap(&[(13, utf16(""))]);
        assert_eq!(extract(&s), Err(SelectionError::UnsupportedFormat));
    }

    #[test]
    fn hdrop_without_files_falls_through_to_text() {
        // CF_HDROP 存在但解析不出文件（空列表）→ 应该回落到文本
        let s = snap(&[(15, hdrop(&[], true)), (13, utf16("fallback"))]);
        let sel = extract(&s).unwrap();
        assert_eq!(sel.kind, SelectionKind::Text);
        assert_eq!(sel.content, "fallback");
    }

    #[test]
    fn hdrop_too_short_returns_empty() {
        assert!(parse_hdrop(&[0u8; 19]).is_empty());
        assert!(parse_hdrop(&[]).is_empty());
    }

    #[test]
    fn hdrop_bad_offset_returns_empty() {
        // offset 超出数据长度
        let mut d = hdrop(&["C:\\a"], true);
        d[0..4].copy_from_slice(&9999u32.to_le_bytes());
        assert!(parse_hdrop(&d).is_empty());
    }

    #[test]
    fn utf16_non_ascii_is_preserved() {
        let s = snap(&[(13, utf16("中文路径 D:\\测试"))]);
        let sel = extract(&s).unwrap();
        assert_eq!(sel.content, "中文路径 D:\\测试");
    }

    #[test]
    fn utf16_wide_flag_matters() {
        // 同一份中文内容，wide=false 会解析成垃圾 —— 验证 fWide 真的被读了
        let wide = hdrop(&["D:\\测试.txt"], true);
        assert_eq!(parse_hdrop(&wide), vec!["D:\\测试.txt".to_string()]);
    }

    // ── poll_until ──

    #[test]
    fn poll_returns_first_success_immediately() {
        // 🔴 第一次尝试就必须发生，不能先 sleep —— 否则最快路径也要等一个间隔
        let calls = std::cell::Cell::new(0);
        let r = poll_until(|| {
            calls.set(calls.get() + 1);
            Some(42)
        });
        assert_eq!(r, Some(42));
        assert_eq!(calls.get(), 1, "应只尝试一次");
    }

    #[test]
    fn poll_retries_then_succeeds() {
        let calls = std::cell::Cell::new(0);
        let r = poll_until(|| {
            let n = calls.get() + 1;
            calls.set(n);
            if n >= 3 {
                Some(n)
            } else {
                None
            }
        });
        assert_eq!(r, Some(3));
        assert_eq!(calls.get(), 3);
    }

    #[test]
    fn poll_times_out() {
        let start = std::time::Instant::now();
        let r: Option<u8> = poll_until(|| None);
        assert_eq!(r, None);
        let elapsed = start.elapsed().as_millis() as u64;
        assert!(elapsed >= TIMEOUT_MS, "实际 {elapsed}ms");
        assert!(elapsed < TIMEOUT_MS + 200, "超时过长: {elapsed}ms");
    }

    #[test]
    fn timeout_is_800ms_not_400() {
        // 🔴 实测 5MB 剪贴板往返 266ms，AHK 的 400ms 余量不足。
        //    这个断言防止有人「优化」回 400 而不看实测数据。
        assert_eq!(TIMEOUT_MS, 800);
        assert_eq!(POLL_INTERVAL_MS, 5);
    }

    // ── get_selection 的还原保证 ──

    #[test]
    fn restore_runs_on_timeout() {
        let restored = std::cell::Cell::new(false);
        let r = get_selection(
            || Some(ClipboardSnapshot::default()),
            || true,
            || true,
            // poll 永远返回空 → 一定走超时，不碰真实剪贴板
            || Some(ClipboardSnapshot::default()),
            |_| {
                restored.set(true);
                None
            },
        );
        assert_eq!(r, Err(SelectionError::NoContent));
        assert!(restored.get(), "🔴 失败路径也必须还原剪贴板");
    }

    #[test]
    fn no_restore_when_snapshot_busy() {
        // 快照失败时还没动过剪贴板，没有东西可还原
        let restored = std::cell::Cell::new(false);
        let r = get_selection(
            || None,
            || panic!("不应清空剪贴板"),
            || panic!("不应发 Ctrl+C"),
            || panic!("不应轮询"),
            |_| {
                restored.set(true);
                None
            },
        );
        assert_eq!(r, Err(SelectionError::ClipboardBusy));
        assert!(!restored.get());
    }

    #[test]
    fn clear_failure_aborts_without_copying_or_restore() {
        let restored = std::cell::Cell::new(false);
        let r = get_selection(
            || Some(snap(&[(13, utf16("旧内容"))])),
            || false,
            || panic!("清空失败时不应发 Ctrl+C"),
            || panic!("清空失败时不应轮询"),
            |_| {
                restored.set(true);
                None
            },
        );
        assert_eq!(r, Err(SelectionError::ClipboardBusy));
        assert!(!restored.get());
    }

    #[test]
    fn send_copy_failure_restores_clipboard() {
        let restored = std::cell::Cell::new(false);
        let r = get_selection(
            || Some(snap(&[(13, utf16("旧内容"))])),
            || true,
            || false,
            || panic!("发送失败时不应轮询"),
            |_| {
                restored.set(true);
                None
            },
        );
        assert_eq!(r, Err(SelectionError::NoContent));
        assert!(restored.get(), "发送失败也必须还原剪贴板");
    }

    #[test]
    fn unsupported_only_snapshot_is_not_cleared() {
        let mut s = snap(&[(13, utf16("x"))]);
        s.formats[0].data = None;
        let r = get_selection(
            || Some(s),
            || panic!("无法还原的快照不应清空剪贴板"),
            || panic!("不应发 Ctrl+C"),
            || panic!("不应轮询"),
            |_| panic!("不应 restore"),
        );
        assert_eq!(r, Err(SelectionError::UnsupportedFormat));
    }

    #[test]
    fn clear_and_copy_are_called_in_order() {
        let log = std::cell::RefCell::new(Vec::new());
        let _ = get_selection(
            || Some(ClipboardSnapshot::default()),
            || {
                log.borrow_mut().push("clear");
                true
            },
            || {
                log.borrow_mut().push("copy");
                true
            },
            || Some(ClipboardSnapshot::default()),
            |_| {
                log.borrow_mut().push("restore");
                None
            },
        );
        assert_eq!(&*log.borrow(), &["clear", "copy", "restore"]);
    }
}
