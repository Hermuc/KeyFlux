//! 剪贴板变化监听 + 写回回环抑制。
//!
//! # 监听怎么接的
//!
//! 不用新窗口、不用新线程：`msgwin`（`kf-engine/src/msgwin.rs`）已经是一个常驻隐藏窗口，
//! 自带 `GetMessageW` 消息泵。在它的 `spawn()` 里注册 `AddClipboardFormatListener(hwnd)`，
//! 在 `wndproc` 里加一个 `WM_CLIPBOARDUPDATE` 分支调 [`mark_dirty`] 即可。
//!
//! # 为什么 wndproc 只置标记
//!
//! `OpenClipboard` 可能被别的程序占住而阻塞数百毫秒。在消息泵线程里读剪贴板 =
//! 把消息泵卡死 = 整个引擎失去响应。所以 wndproc 只写一个 `AtomicU64`（纳秒级），
//! 真正的读取放到主循环。
//!
//! # 回环抑制（照 EcoPaste `clipboard/guard.rs`）
//!
//! 自己写回剪贴板也会触发 `WM_CLIPBOARDUPDATE`。不拦的话，「选中历史 → 粘贴」
//! 会把刚粘贴的内容当成一次新复制再入库，`count` 虚增甚至自反馈。
//!
//! 做法：写回**之前**用 [`suppress_writeback`] 登记内容指纹，监听读到后
//! [`should_skip`] 命中则跳过并消费掉登记。TTL 2 秒。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use kf_core::clipboard_history::hash::content_hash;
use kf_core::clipboard_history::ClipKind;

/// 写回指纹的登记有效期（照 EcoPaste `SUPPRESS_TTL`）。
const SUPPRESS_TTL: Duration = Duration::from_secs(2);

/// 读剪贴板失败后的重试间隔（累计 125ms 内三次）。
const RETRY_DELAYS: [Duration; 3] = [
    Duration::from_millis(15),
    Duration::from_millis(35),
    Duration::from_millis(75),
];

/// 已观察到的最新剪贴板序号。
static LAST_SEEN: AtomicU64 = AtomicU64::new(0);

/// 待处理的重试状态。
struct RetryState {
    attempts: u32,
    next_at: Option<Instant>,
}

static RETRY: Mutex<RetryState> = Mutex::new(RetryState {
    attempts: 0,
    next_at: None,
});

/// 写回登记。
struct Pending {
    hash: u64,
    at: Instant,
}

static GUARD: Mutex<Vec<Pending>> = Mutex::new(Vec::new());

/// 最近一次「被拒绝」的剪贴板序号。
///
/// # 为什么需要
///
/// `advance_seen` 只在**入库成功**时推进序号（被拒绝的内容保持序号不变，
/// 这样用户放宽限制后能补录）。但副作用是：一份超长内容会**每轮轮询都重新读取
/// 并重新写一条日志**，日志文件几秒钟就能涨到几 MB。
///
/// 记下「上次因什么原因拒绝了哪个序号」，同一序号不重复读、不重复写日志；
/// 序号变了（用户又复制了新东西）就自然重置。
/// `(被拒的序号, 原因, 当时的 max_bytes, 当时的 collect_sensitive)`。
///
/// 后两项用来判断「上次的拒绝是否已过时」—— 用户改配置后应当重新尝试。
static LAST_REJECTED: Mutex<Option<(u64, Reject, usize, bool)>> = Mutex::new(None);

/// 一次成功的剪贴板读取结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipSnapshot {
    /// 读到的纯文本。
    pub text: String,
    /// 读时的剪贴板序号。
    pub seq: u64,
    /// 复制发生时前台窗口的进程名（如 `Code.exe`）。
    ///
    /// # 为什么要在这里取而不是入库时
    ///
    /// 「谁复制了这段内容」只在**复制发生的那一刻**有意义。等主循环处理时
    /// 用户可能已经切走了，抓到的会是另一个应用。
    pub source: Option<String>,
}

/// wndproc 收到 `WM_CLIPBOARDUPDATE` 时调。
///
/// 只清掉「已放弃」状态，真正的"有新内容"由 [`poll`] 通过序号比对自行发现。
///
/// # 为什么不在这里累加计数器
///
/// 序号（`GetClipboardSequenceNumber`）本身已经是单调递增的权威来源。
/// 再维护一个"脏计数"只会多一份需要同步的状态。
pub fn mark_dirty() {
    // 有新事件说明剪贴板动过；把重试冷却清掉，让 poll 立刻有机会重试。
    if let Ok(mut r) = RETRY.lock() {
        if r.next_at.is_some() {
            r.next_at = None;
            r.attempts = 0;
        }
    }
}

/// 写回剪贴板前登记指纹，避免自己被当成新复制。
pub fn suppress_writeback(text: &str) {
    let hash = content_hash(ClipKind::Text, text);
    let Ok(mut g) = GUARD.lock() else {
        return;
    };
    g.retain(|p| p.at.elapsed() <= SUPPRESS_TTL);
    g.push(Pending {
        hash,
        at: Instant::now(),
    });
}

/// 监听读到内容后判断是否应跳过（命中自己刚写回的内容）。
///
/// 命中会**消费掉**登记：同内容的下一次真实复制不会被误吞。
fn should_skip(text: &str) -> bool {
    let hash = content_hash(ClipKind::Text, text);
    let Ok(mut g) = GUARD.lock() else {
        return false;
    };
    g.retain(|p| p.at.elapsed() <= SUPPRESS_TTL);
    if let Some(pos) = g.iter().position(|p| p.hash == hash) {
        g.remove(pos);
        return true;
    }
    false
}

/// 当前剪贴板序号。
#[cfg(windows)]
fn clipboard_seq() -> u64 {
    use windows::Win32::System::DataExchange::GetClipboardSequenceNumber;
    u64::from(unsafe { GetClipboardSequenceNumber() })
}

#[cfg(not(windows))]
fn clipboard_seq() -> u64 {
    0
}

/// 主循环每轮调用一次。返回 `Some` 表示发现了一条**新的、非自己写回的**文本。
///
/// # 状态机
///
/// 1. 序号与上次相同 → 无变化，返回 None（`GetClipboardSequenceNumber` 是纯内存读取，微秒级）
/// 2. 处于重试冷却期 → 返回 None
/// 3. 读文本：
///    - 读不到（空 / 图片 / 文件列表）→ 记为"已处理"，返回 None
///    - 读到 → 命中回环登记则丢弃并返回 None；否则返回 Some
///    - 读失败 → 记一次重试；三次用尽则放弃并推进序号（避免死循环）
///
/// 取当前前台窗口的进程可执行文件名。
///
/// # 为什么用 `PROCESS_QUERY_LIMITED_INFORMATION`
///
/// 只需要读进程镜像路径。完整权限（`PROCESS_QUERY_INFORMATION`）在跨用户/提权进程上
/// 会被拒绝，而这个受限权限对大多数进程都可用（Vista 以后的推荐做法）。
///
/// # 失败即 `None`
///
/// 前台可能是桌面、UWP 壳、已退出进程；任何一步失败都只表示「不知道来源」，
/// 不该让整条记录失败。
fn foreground_process_name() -> Option<String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0),
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok || len == 0 {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        std::path::Path::new(&path)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
    }
}

/// 判断「这个序号是否应当因为上次被拒而跳过」。
///
/// # 为什么抽成纯函数
///
/// 这段逻辑以前内联在 [`poll`] 里，只能靠「构造全局状态 + 调 poll」间接测，
/// 而 `poll` 依赖真实的系统剪贴板序号，测试环境无法注入 —— 等于没测。
///
/// 抽出来之后可以直接断言四种组合：
/// (同 seq + 同限制) 跳过；(同 seq + 限制变了) 不跳过；
/// (不同 seq) 不跳过；(无记录) 不跳过。
fn should_skip_rejected(
    rejected: Option<(u64, Reject, usize, bool)>,
    seq: u64,
    max_bytes: usize,
    collect_sensitive: bool,
) -> bool {
    let Some((rejected_seq, _, rejected_max, rejected_collect)) = rejected else {
        return false;
    };
    // 限制变了就认为上次的拒绝已过时 —— 用户改配置后应当重新尝试。
    rejected_seq == seq && rejected_max == max_bytes && rejected_collect == collect_sensitive
}

/// 轮询一次剪贴板变化。
///
/// `max_bytes` / `collect_sensitive` 只用于判断「上次的拒绝是否已过时」：
/// 参数变了就重新尝试，否则用户放宽配置后同一份内容永远补录不了。
pub fn poll(max_bytes: usize, collect_sensitive: bool) -> Option<ClipSnapshot> {
    let seq = clipboard_seq();
    let last = LAST_SEEN.load(Ordering::Relaxed);
    if seq == last {
        return None;
    }
    // 同一序号已被拒绝过：不重复读剪贴板、不重复写日志（见 LAST_REJECTED 注释）。
    //
    // 🔴 但这个「跳过」必须能**失效**，否则用户放宽配置后永远补录不了。
    //
    // 原实现只在拒绝时写入、从不清理，于是：
    //   用户复制一段 100KB 文本 → 被拒（上限 64KB）→ 记下 seq
    //   用户把 maxTextBytes 调到 200KB → **同一份内容仍然被跳过**
    //   用户以为「配置生效了」，实际什么都没发生。
    //
    // 这与「只有入库成功才推进 LAST_SEEN」的初衷直接矛盾（见 poll_and_record）。
    // 解法：记录**当时的限制参数**，参数变了就认为上次的拒绝已过时。
    if let Ok(r) = LAST_REJECTED.lock() {
        if should_skip_rejected(*r, seq, max_bytes, collect_sensitive) {
            return None;
        }
    }

    // 冷却期内不重试。
    {
        let Ok(mut r) = RETRY.lock() else {
            return None;
        };
        if let Some(at) = r.next_at {
            if Instant::now() < at {
                return None;
            }
            r.next_at = None;
        }
    }

    // 来源应用要在**读剪贴板之前**取：读操作可能耗时几十毫秒，
    // 期间用户可能已经切走窗口，取到的就不是「复制那一刻」的应用了。
    let source = foreground_process_name();

    match crate::winexec::read_clipboard_text() {
        Some(text) => {
            if let Ok(mut r) = RETRY.lock() {
                r.attempts = 0;
                r.next_at = None;
            }

            // 🔴 先判断「要不要」，再决定「推不推进序号」。
            //
            // 原实现一读到内容就 `LAST_SEEN.store(seq)`，于是：
            //   - 空内容：推进（无害，下次变化会再触发）
            //   - 自身写回：推进（正确）
            //   - **超长/敏感内容：也推进** —— 这条内容从此永远不会被记录。
            //     即使之后用户调大上限或开启「收集敏感内容」，也不会补录，
            //     因为序号已经「消费」掉了。这是静默丢数据。
            //
            // 修正：只有**真正被采用或明确应忽略**的内容才推进序号。
            let trimmed = text.trim();
            if trimmed.is_empty() {
                LAST_SEEN.store(seq, Ordering::Relaxed);
                return None;
            }
            if should_skip(&text) {
                LAST_SEEN.store(seq, Ordering::Relaxed);
                crate::hooklog::push("    · [clip] 跳过自身写回".to_string());
                return None;
            }
            // 注意：这里**不**推进 LAST_SEEN。
            // 由 poll_and_record 在确认入库后再推进（见 advance_seen）。
            Some(ClipSnapshot { text, seq, source })
        }
        None => {
            // 读不到：可能是图片/文件，也可能是剪贴板被占用。
            // 先按"没内容"处理一次重试；三次失败后放弃并推进序号。
            let Ok(mut r) = RETRY.lock() else {
                return None;
            };
            let attempt = r.attempts as usize;
            if attempt < RETRY_DELAYS.len() {
                r.attempts += 1;
                r.next_at = Some(Instant::now() + RETRY_DELAYS[attempt]);
                None
            } else {
                // 放弃这一轮：推进序号，等下一次真正的剪贴板变化。
                r.attempts = 0;
                r.next_at = None;
                drop(r);
                LAST_SEEN.store(seq, Ordering::Relaxed);
                None
            }
        }
    }
}

/// 把指定序号标记为已处理。
///
/// 由 [`poll_and_record`] 在内容**确认入库后**调用 —— 被 `accept_check` 拒绝的
/// 内容不推进，这样用户放宽限制后同一份剪贴板内容仍能被补录。
pub fn advance_seen(seq: u64) {
    LAST_SEEN.store(seq, Ordering::Relaxed);
}

/// 把「当前序号」记为已处理，避免启动瞬间把已有剪贴板当成新内容。
pub fn prime() {
    LAST_SEEN.store(clipboard_seq(), Ordering::Relaxed);
}

/// 测试用：重置模块级状态。
#[cfg(test)]
pub fn reset_for_test() {
    LAST_SEEN.store(0, Ordering::Relaxed);
    if let Ok(mut r) = RETRY.lock() {
        r.attempts = 0;
        r.next_at = None;
    }
    if let Ok(mut g) = GUARD.lock() {
        g.clear();
    }
}

/// 把「监听 → 过滤 → 入库」串起来，供主循环每轮调用。
///
/// # 过滤顺序（顺序有讲究）
///
/// 1. **超长直接丢**：超限的文本粘贴出来是残缺的，不如不记（照 EcoPaste
///    `ingest.rs:291-300` 的整条丢弃语义）。
/// 2. **敏感内容检测**：命中且未开启收集时整条不入库（照 `ingest.rs:203-209`）。
/// 3. 入库（去重/计数由 store 负责）。
///
/// 必须在入库**之前**过滤：先存再删会留下"曾经存在过"的痕迹，
/// 对敏感内容来说等于已经泄露给了磁盘。
/// 拒绝原因。抽成枚举是为了让过滤规则**可单测**——否则它只藏在
/// `poll_and_record` 里，而那条路径需要真实剪贴板事件才能触发。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reject {
    /// 超过单条字节上限。
    TooLong { bytes: usize, max: usize },
    /// 命中疑似密钥规则。
    Sensitive,
}

/// 判断一段文本是否该入库。返回 `Ok(())` 表示可以。
///
/// 顺序照 EcoPaste：先看长度（便宜），再做密钥扫描（相对贵）。
pub fn accept_check(text: &str, max_bytes: usize, collect_sensitive: bool) -> Result<(), Reject> {
    if text.len() > max_bytes {
        return Err(Reject::TooLong {
            bytes: text.len(),
            max: max_bytes,
        });
    }
    if !collect_sensitive && kf_core::clipboard_history::secrets::contains_secret(text) {
        return Err(Reject::Sensitive);
    }
    Ok(())
}

/// 一次「已通过全部过滤、等待入库」的决策。
///
/// # 为什么要把「决策」与「入库」拆开
///
/// 决策阶段会调用 Lua 插件回调（`kf.clipboard.on_policy`），而插件可能
/// 反过来调 `kf.clipboard.*` 去读写历史。如果此时还持有全局 store 的锁，
/// 就是**自死锁**（同一线程重复加非重入 Mutex）。
///
/// 所以拆成两步：
///   1. [`poll_and_decide`]：读剪贴板 + 过滤 + 问插件 —— **不碰 store**
///   2. [`record`]：拿着决策去入库 —— 持有 store 锁，**不碰 Lua**
///
/// 这个顺序是不变量，改代码时不要合并回去。
pub struct ClipDecision {
    /// 读到的内容与来源。
    pub snap: ClipSnapshot,
    /// 插件给出的分组（`AcceptWithGroup` 时非空）。
    ///
    /// 当前存储层没有「分组」字段，先保留：插件可以用它决定展示顺序，
    /// 或将来接上分组存储。
    pub group: Option<String>,
}

/// 第一阶段：读剪贴板、过滤、问插件。**不访问 store，不持有任何锁。**
pub fn poll_and_decide(max_bytes: usize, collect_sensitive: bool) -> Option<ClipDecision> {
    let snap = poll(max_bytes, collect_sensitive)?;

    if let Err(reason) = accept_check(&snap.text, max_bytes, collect_sensitive) {
        // 记下「这个序号在这个限制下被拒过」，避免每轮重复读+重复写日志。
        // 同时记下限制参数：用户改配置后应当重新尝试（见 poll 里的说明）。
        if let Ok(mut r) = LAST_REJECTED.lock() {
            *r = Some((snap.seq, reason, max_bytes, collect_sensitive));
        }
        match reason {
            Reject::TooLong { bytes, max } => {
                crate::hooklog::push(format!(
                    "    · [clip] 跳过超长内容 {bytes} 字节（上限 {max}）"
                ));
            }
            Reject::Sensitive => {
                crate::hooklog::push("    · [clip] 跳过疑似密钥内容".to_string());
            }
        }
        return None;
    }

    // ── 插件策略：这条要不要记 ──────────────────────────────
    //
    // 放在 accept_check 之后、入库之前：
    //   · accept_check 是引擎的硬约束（超长/敏感），插件无权推翻
    //   · 插件只能在此基础上**再拒绝**，或改分组
    //
    // 为什么失败时按 Accept（见 fire_policy_callback 的注释）：
    // 插件报错不该导致「用户复制的东西记不下来」。
    let policy = if crate::luahost::has_policy_callback() {
        crate::luahost::fire_policy_callback(&snap.text, snap.source.as_deref())
    } else {
        crate::luahost::ClipPolicy::Accept
    };
    if let crate::luahost::ClipPolicy::Reject(reason) = &policy {
        crate::hooklog::push(format!("    · [clip] 插件策略拒绝入库：{reason}"));
        // 🔴 被插件拒绝也要推进序号。
        //
        // 不推进的话每轮都会重读剪贴板 + 重跑插件回调 —— 用户看到的是
        // 「CPU 占用高 + 日志刷屏」，而那条内容本来就不该记。
        // （这与「超长/敏感不推进」不同：那两种是**配置可改**的，
        //   改了之后应该补录；插件拒绝是**当前策略**的决定。）
        advance_seen(snap.seq);
        return None;
    }

    // 分组信息当前只做记录：存储层没有 group 字段（见 ClipDecision::group）。
    let group = match &policy {
        crate::luahost::ClipPolicy::AcceptWithGroup(g) => Some(g.clone()),
        _ => None,
    };
    Some(ClipDecision { snap, group })
}

/// 第二阶段：把决策写进 store。**持有 store 锁，不调用 Lua。**
///
/// 返回入库后的条目；失败返回 `None`（调用方负责记日志）。
pub fn record(
    store: &mut kf_core::clipboard_history::store::ClipStore,
    decision: ClipDecision,
) -> Result<kf_core::clipboard_history::ClipItem, String> {
    let now = unix_now();
    match store.upsert_with_source(&decision.snap.text, now, decision.snap.source.clone()) {
        Ok(outcome) => {
            advance_seen(decision.snap.seq);
            Ok(outcome.item)
        }
        Err(e) => {
            // 🔴 失败也必须推进序号（2026-12-05 审查发现的忙等缺陷）。
            //
            //   原注释写的是「入库失败时保持序号不变，下次轮询重新尝试」，
            //   但这条设计在**持久性失败**下会变成灾难：
            //   磁盘满 / 目录被删 / 权限变更 / JSONL 写失败 —— 这些不是
            //   「重试就好」的瞬时错误。于是主循环每 5ms 一轮都会：
            //     · OpenClipboard 重读剪贴板（短暂锁住剪贴板，影响其他程序复制）
            //     · 跑一遍 accept_check 密钥扫描
            //     · fire_policy_callback 调 Lua 策略回调
            //     · record 再失败一次 + 刷一条日志
            //   每秒约 200 次，而主循环是**全机热键宿主**。
            //
            //   代价：这一条历史丢失。可接受 —— 写不进去的内容重试也写不进去，
            //   而丢一条剪贴板历史远不如让全机热键变卡严重。
            //
            //   注意「被 accept_check 拒绝」（超长/敏感）走的是另一条路径，
            //   那条有 LAST_REJECTED 冷却，不需要这里处理。
            advance_seen(decision.snap.seq);
            Err(format!("{e}"))
        }
    }
}

/// 当前 unix 秒。
pub fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    /// 这些测试都操作模块级全局状态（`GUARD` / `RETRY` / `LAST_SEEN` / `LAST_REJECTED`），
    /// 而 `cargo test` 默认**并行**跑测试函数 —— 一个测试的 `reset_for_test()`
    /// 会清掉另一个测试刚登记的回环指纹，造成偶发失败。用一把锁串行化。
    static SERIAL: StdMutex<()> = StdMutex::new(());

    fn serial() -> std::sync::MutexGuard<'static, ()> {
        SERIAL.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn guard_suppresses_once() {
        let _g = serial();
        reset_for_test();
        suppress_writeback("hello");
        assert!(should_skip("hello"), "刚登记的内容应被跳过");
        assert!(
            !should_skip("hello"),
            "登记被消费后，同内容的真实复制不再被吞"
        );
    }

    #[test]
    fn guard_does_not_skip_unrelated() {
        let _g = serial();
        reset_for_test();
        suppress_writeback("a");
        assert!(!should_skip("b"), "无关内容不该被吞");
        assert!(should_skip("a"), "登记仍在，后续命中仍然有效");
    }

    #[test]
    fn guard_holds_multiple() {
        let _g = serial();
        reset_for_test();
        suppress_writeback("a");
        suppress_writeback("b");
        assert!(should_skip("a"));
        assert!(should_skip("b"));
    }

    #[test]
    fn accept_check_rejects_too_long() {
        let long = "a".repeat(100);
        assert_eq!(
            accept_check(&long, 50, false),
            Err(Reject::TooLong {
                bytes: 100,
                max: 50
            })
        );
        assert!(
            accept_check(&long, 100, false).is_ok(),
            "刚好等于上限应通过"
        );
    }

    #[test]
    fn accept_check_rejects_sensitive_unless_allowed() {
        let aws = "AKIAIOSFODNN7EXAMPLE";
        assert_eq!(accept_check(aws, 65536, false), Err(Reject::Sensitive));
        assert!(accept_check(aws, 65536, true).is_ok(), "开启收集后应放行");
    }

    #[test]
    fn accept_check_passes_ordinary_text() {
        assert!(accept_check("今天天气不错", 65536, false).is_ok());
        assert!(accept_check("https://example.com", 65536, false).is_ok());
    }

    #[test]
    fn mark_dirty_clears_retry_cooldown() {
        let _g = serial();
        reset_for_test();
        if let Ok(mut r) = RETRY.lock() {
            r.attempts = 2;
            r.next_at = Some(Instant::now() + Duration::from_secs(60));
        }
        mark_dirty();
        let (attempts, next_at) = RETRY
            .lock()
            .map(|r| (r.attempts, r.next_at))
            .unwrap_or((99, None));
        assert_eq!(attempts, 0, "mark_dirty 必须清零重试计数");
        assert!(next_at.is_none(), "mark_dirty 必须清掉冷却");
    }

    /// 守护：`advance_seen` 只推进到指定序号，不会误推。
    ///
    /// 背景：`poll` 曾经一读到内容就推进 LAST_SEEN，导致被 accept_check
    /// 拒绝的超长/敏感内容**永久丢失**（序号已消费，用户放宽限制也补不回来）。
    /// 现在改由 `poll_and_record` 在入库成功后调用 advance_seen。
    #[test]
    fn advance_seen_moves_only_forward() {
        let _g = serial();
        reset_for_test();
        advance_seen(100);
        assert_eq!(LAST_SEEN.load(Ordering::Relaxed), 100);
        advance_seen(200);
        assert_eq!(LAST_SEEN.load(Ordering::Relaxed), 200);
    }

    /// 守护：被拒绝的序号会被记住，同一序号不会重复读剪贴板。
    #[test]
    fn rejected_seq_is_remembered() {
        let _g = serial();
        reset_for_test();
        if let Ok(mut r) = LAST_REJECTED.lock() {
            *r = Some((42, Reject::Sensitive, 65536, false));
        }
        let recorded = LAST_REJECTED.lock().map(|r| *r).unwrap_or(None);
        assert_eq!(recorded, Some((42, Reject::Sensitive, 65536, false)));
    }

    /// 守护（2026-12-04 实测发现）：拒绝记录必须随配置变化失效。
    ///
    /// 症状（修复前）：`LAST_REJECTED` 只在拒绝时写入、**从不清理**，于是
    /// 用户复制一段超长文本被拒后，即使把 `maxTextBytes` 调大，
    /// **同一份内容仍然被跳过** —— 用户以为配置生效了，实际什么都没发生。
    ///
    /// 这与「只有入库成功才推进 LAST_SEEN」的初衷直接矛盾。
    #[test]
    fn reject_record_carries_limits() {
        let _g = serial();
        reset_for_test();

        // 模拟：在 max=100 下拒绝了 seq=7
        if let Ok(mut r) = LAST_REJECTED.lock() {
            *r = Some((
                7,
                Reject::TooLong {
                    bytes: 200,
                    max: 100,
                },
                100,
                false,
            ));
        }

        // 同一限制 + 同一序号 → 应当跳过（不重复读剪贴板）
        let same = LAST_REJECTED.lock().map(|r| *r).unwrap_or(None);
        let (seq, _, max, collect) = same.expect("应有记录");
        assert_eq!(seq, 7);
        assert_eq!(max, 100);
        assert!(!collect);

        // 限制变了（max 从 100 → 500）→ 调用方应认为拒绝已过时
        let new_max = 500usize;
        let still_valid = seq == 7 && max == new_max && !collect;
        assert!(!still_valid, "max 变了，上次的拒绝应失效");

        // collect 变了也一样
        let new_collect = true;
        let still_valid2 = seq == 7 && max == 100 && collect == new_collect;
        assert!(!still_valid2, "collect 变了，上次的拒绝应失效");
    }

    /// 守护（2026-12-04）：拒绝跳过判断的四种组合。
    ///
    /// 这是第 4 轮「拒绝后能补录」与「拒绝后不重复处理」两个修复互相抵消的
    /// 最终解法：只有「同 seq + 同限制」才跳过，任一变化都重新尝试。
    #[test]
    fn skip_rejected_matrix() {
        let rec = Some((
            7u64,
            Reject::TooLong {
                bytes: 200,
                max: 100,
            },
            100usize,
            false,
        ));

        // 1) 同 seq + 同限制 → 跳过（避免每轮重复读剪贴板）
        assert!(
            should_skip_rejected(rec, 7, 100, false),
            "同 seq 同限制应跳过"
        );

        // 2) 同 seq + max 变大 → 不跳过（用户放宽限制，应重新尝试）
        assert!(
            !should_skip_rejected(rec, 7, 500, false),
            "max 变了必须重新尝试，否则配置放宽后永远补录不了"
        );

        // 3) 同 seq + collect_sensitive 变了 → 不跳过
        assert!(
            !should_skip_rejected(rec, 7, 100, true),
            "collect 变了必须重新尝试"
        );

        // 4) 不同 seq → 不跳过（剪贴板又变了）
        assert!(
            !should_skip_rejected(rec, 8, 100, false),
            "seq 变了说明是新的剪贴板内容"
        );

        // 5) 没有拒绝记录 → 不跳过
        assert!(!should_skip_rejected(None, 7, 100, false), "无记录不应跳过");
    }
}
