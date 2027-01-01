//! 命令框文件搜索的会话驱动（原 `main.rs` 内联）。
//!
//! # 职责
//!
//! 命令框里的搜索是**跨多次按键**的会话：用户打字 → 引擎读回输入缓冲 →
//! 后台线程查本地文件索引（`kf-index`）→ 结果回到主循环 → 经控制管道推给命令框。
//! 这套状态机原先和引擎主循环的装配写在一起，但它和热键、钩子、动作执行
//! 没有关系，只是"另一个功能"。
//!
//! # 为什么用全局 static 而不是 struct
//!
//! 钩子回调（字符通道的生产者）与主循环（消费者）必须共享会话状态，
//! 而钩子回调里**不能加锁**（会阻塞键盘，见 `GATE` 的同类约束）。
//! 所以活跃标志用原子量，会话本体用 Mutex（只在主循环线程访问）。

use crate::resultrow::{ResultRow, RowAction, RowOrigin};
use windows::Win32::Foundation::HWND;

// 文件搜索：会话驱动
// ═══════════════════════════════════════════════════════════════

/// 一次搜索会话的唯一状态：会话机、当前结果行、轮次与待推送标志。
///
/// 文件命中与内置 provider 候选都写进同一个 `rows`，渲染、高亮、回车动作
/// 共用这一份数据。钩子回调只读 `ESEARCH_ACTIVE` 原子量，不加锁。
pub(crate) struct SearchState {
    pub(crate) session: kf_core::esession::Session,
    rows: Vec<ResultRow>,
    /// 当前查询轮次；后台文件查询结果必须带同轮次才可安装。
    round: u64,
    /// 结果行有更新但尚未成功推送给命令框。
    dirty: bool,
}

impl SearchState {
    fn new(trigger: char) -> Self {
        let mut session = kf_core::esession::Session::with_trigger(trigger);
        session.begin();
        Self {
            session,
            rows: Vec::new(),
            round: next_round(),
            dirty: false,
        }
    }

    fn replace_rows(&mut self, rows: Vec<ResultRow>) {
        self.session.set_results(rows.len());
        self.rows = rows;
        self.dirty = true;
    }

    /// 只接受当前轮次的后台文件结果；过期轮次直接丢弃。
    fn accept_file_result(&mut self, result: EsQueryResult) -> bool {
        if !self.session.is_active() || result.round != self.round {
            return false;
        }
        let rows = rows_from_query_result(result);
        self.replace_rows(rows);
        true
    }
}

/// 当前搜索会话状态（仅主循环线程与结果排空路径访问，锁内完成）。
pub(crate) static ESEARCH_STATE: std::sync::Mutex<Option<SearchState>> =
    std::sync::Mutex::new(None);

/// 单调递增的查询轮次。跨会话也不复用，旧会话的结果晚到必然失配。
fn next_round() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// 「待解锁 IME」标志：`EnterSearch` 置位，主循环消费后调 `ime_guard.unlock_for_search`。
///
/// 🔴 HK-11（2026-11-29 审计）：没有这条时，命令框永远不能输入中文 ——
///    搜索模式虽然放行了物理键（`ESEARCH_ACTIVE`），但引擎侧仍认为自己在
///    「锁英文」形态（`echo_mode = Deliver`），于是 IME 组合上屏的字符会与
///    引擎投递的字符重复，或干脆被守卫状态挡住。
///
/// 为什么用标志而不是直接调：`EnterSearch` 在字符路径上（钩子/主循环的
/// `handle_esearch_char`），拿不到 `&mut ime_guard`；而 `ime_guard` 由主循环
/// 独占持有。与 `abbrbox::ABBR.take_open()` 同款做法。
pub(crate) static ESEARCH_NEEDS_IME_UNLOCK: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 取走「待解锁 IME」请求（主循环调用）。`swap(false)` 保证只消费一次。
pub(crate) fn take_ime_unlock() -> bool {
    ESEARCH_NEEDS_IME_UNLOCK.swap(false, std::sync::atomic::Ordering::SeqCst)
}

/// 搜索模式是否活跃 —— 给钩子回调用的原子镜像。
///
/// 🔴 钩子回调不能加锁（`WH_KEYBOARD_LL` 回调里拿锁会阻塞键盘，见 GATE 的约束）。
///    所以会话状态变了之后必须把 `is_active()` 同步到这个原子量。
///    漏同步的后果：搜索模式不放行物理键 → 命令框收不到字符 → 检索词永远为空。
pub(crate) static ESEARCH_ACTIVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 「下一次按键时要抢前台」—— 给钩子回调用的**一次性**标志。
///
/// 🔴 `SetForegroundWindow` 有前台锁：只有当前前台进程调用才生效。
///    主循环经控制管道发激活时锁已失效（实测：命令框可见但没焦点，字符落到别处）。
///    必须趁钩子回调那一刻（刚收到用户按键）发。
pub(crate) static ESEARCH_NEEDS_FOCUS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 会话开始时调用：建/复位会话。
pub(crate) fn esearch_begin() {
    let Some(ch) = crate::pluginhost::esearch_channel() else {
        return;
    };
    QUERIED_THIS_TEXT.store(false, std::sync::atomic::Ordering::Relaxed);
    if let Ok(mut t) = LAST_TEXT_CHANGE.lock() {
        *t = None;
    }
    if let Ok(mut g) = ESEARCH_STATE.lock() {
        *g = Some(SearchState::new(ch.trigger));
    }

    // 进入搜索模式不再需要预热外部预览器（2026-12-06 自建窗改版）。
    //
    // 预览窗不需要预热：窗口类已在引擎进程里注册，首次 `CreateWindowExW`
    // 是毫秒级。预热反而会让用户进搜索就看到一个空窗。
}

/// 会话结束时调用。
pub(crate) fn esearch_end() {
    ESEARCH_ACTIVE.store(false, std::sync::atomic::Ordering::SeqCst);
    // 一并清掉「待解锁 IME」—— 否则下次会话一开始就白解一次锁（此刻已不在会话内，
    // `unlock_for_search` 会返回 NotInSession，但标志留着会误导日志）。
    ESEARCH_NEEDS_IME_UNLOCK.store(false, std::sync::atomic::Ordering::SeqCst);
    // 一并清掉「待抢前台」—— 否则会话结束时它还是 true，
    // 下次进搜索会白抢一次前台（抢到的是上一次的残留意图）。
    ESEARCH_NEEDS_FOCUS.store(false, std::sync::atomic::Ordering::SeqCst);
    if let Ok(mut g) = ESEARCH_STATE.lock() {
        if let Some(st) = g.as_mut() {
            st.session.end();
            st.rows.clear();
            st.dirty = false;
        }
        *g = None;
    }
    QUERIED_THIS_TEXT.store(false, std::sync::atomic::Ordering::Relaxed);
    if let Ok(mut t) = LAST_TEXT_CHANGE.lock() {
        *t = None;
    }
    let _ = crate::commandbox::post(crate::commandbox::OP_CLEAR_RESULTS as u32, 0, 0);
    let _ = crate::commandbox::post(crate::commandbox::OP_BADGE_HIDE as u32, 0, 0);
    // 关闭预览窗。命令框没了，预览窗孤零零留着毫无意义，还会挡住底下的应用。
    //
    // 🔴 换成自建窗时这里必须跟着改 —— 忘了改的后果是预览窗永远不关
    //    （命令框隐藏后它仍浮在最上层），只能重启引擎才清掉。
    crate::previewwin::close();
}

/// 处理一个输入字符。返回 `Some(())` 表示搜索层消费了它（调用方应跳过缩写逻辑）。
pub(crate) fn handle_esearch_char(ch: char) -> Option<()> {
    let (intent, consumed) = {
        let mut g = ESEARCH_STATE.lock().ok()?;
        let st = g.as_mut()?;
        st.session.on_char(ch)
    };

    match intent {
        kf_core::esession::Intent::EnterSearch => {
            // 进搜索模式：置徽标；前台激活由引擎在钩子回调里直接抢（见 main.rs）。
            // 🔴 wParam 必须是字形 ID（`GLYPH_MAGNIFIER`），不能传 0。
            //    命令框把 0 当作「未注册字形」静默忽略 ⇒ 徽标不显示。
            let _ = crate::commandbox::post(
                crate::commandbox::OP_BADGE_SHOW as u32,
                crate::commandbox::GLYPH_MAGNIFIER as usize,
                0,
            );
            // 🔴 不在这里调 `activate_search()` —— 前台锁已失效，调用静默失败。
            //    置标志，让**钩子回调**在下一次按键时发（那时本进程是前台）。
            ESEARCH_NEEDS_FOCUS.store(true, std::sync::atomic::Ordering::SeqCst);
            // 同步给钩子：从这一刻起放行物理键，让命令框自己收字符。
            ESEARCH_ACTIVE.store(true, std::sync::atomic::Ordering::SeqCst);
            // 🔴 HK-11（2026-11-29 审计）：进入搜索模式要**放开中文输入**。
            //
            // AHK 的链路是搜索会话 → `CommandImeGuard.UnlockForSearch`：把文本键置 V
            // （物理键透传）并停投递，防二次显示。
            //
            // Rust 侧没有 InputHook 对象（用低级钩子），「物理键透传」由
            // `ESEARCH_ACTIVE` 在钩子里 `return CallNextHookEx` 已完成；
            // 剩下的是**引擎侧状态**：让 `ime_guard.search_mode` 置位、
            // 并把 `echo_mode` 切成 PassThrough（停投递）。
            //
            // 这里拿不到 `&mut ime_guard`（本函数在钩子/主循环的字符路径上），
            // 所以只置标志，由主循环统一消费 —— 与 `ABBR.take_open()` 同款做法。
            ESEARCH_NEEDS_IME_UNLOCK.store(true, std::sync::atomic::Ordering::SeqCst);
            // 🔴 2026-12-12：**不再采集选中内容当种子**（用户决定，方案 B）。
            //
            // 原实现进搜索模式就发一次 Ctrl+C 取词，副作用是每次按空格都会
            // 往剪贴板写一次内容 —— 任何剪贴板监听器都会被打扰
            // （实测：Ghost Downloader 检测到链接并弹下载提示）。
            //
            // 命令框里本来就没有「选中内容」可复制，这一击在语义上是空操作，
            // 唯一效果就是骚扰剪贴板监听器 + 白白等 0.4s ClipWait。
            println!("  · 文件搜索模式");
            Some(())
        }
        _ => {
            if consumed {
                Some(())
            } else {
                None
            }
        }
    }
}

/// 处理命令框的 Notify 管道回推（ESE-12）。
///
/// # 协议
///
/// ```text
/// 8 字节小端 [row u32][kind i32]，row 1 基，kind 1 = 点选 / 2 = 高亮变化
/// ```
///
/// # 语义
///
/// - `kind == 1`（点选）→ `OpenSelected` 并 `Close`
/// - `kind == 2`（悬停/滚轮）→ **只对齐 index**，不打开
///
/// # 为什么高亮也要同步
///
/// 用户用鼠标滚轮滚列表时，命令框自己重绘高亮，但引擎的 `selected`
/// 还停在旧值 —— 此时按回车会打开**另一行**。同步 index 让回车与视觉一致。
pub(crate) fn esearch_handle_notify(row: usize, kind: i32) {
    // 行号是 1 基，引擎内部 0 基。
    let Some(idx) = row.checked_sub(1) else {
        return;
    };
    // 会话不活跃时丢弃：回推可能晚于会话结束（命令框异步发）。
    if !ESEARCH_ACTIVE.load(std::sync::atomic::Ordering::SeqCst) {
        kf_log::try_log_owned(
            kf_log::Level::Debug,
            module_path!(),
            format!("  · [preview] 悬浮回推被丢弃（ESEARCH_ACTIVE=false）row={row} kind={kind}"),
        );
        return;
    }

    let Ok(mut g) = ESEARCH_STATE.lock() else {
        return;
    };
    let Some(st) = g.as_mut() else {
        return;
    };
    if !st.session.is_active() {
        return;
    }

    // 越界保护：命令框可能持有旧列表，用户已在引擎侧改过检索词。
    if idx >= st.session.result_count() {
        return;
    }

    // 🔴 `EsSession` 只提供 `move_selection(delta)`，没有 `select(idx)`。
    //
    // 那是刻意的设计：绝对定位要求调用方知道当前值，容易与命令框的高亮
    // 各算各的。用相对位移，两侧只要起点一致就永远一致。
    let cur = st.session.selected();
    let delta = idx as i32 - cur as i32;
    if delta != 0 {
        st.session.move_selection(delta);
    }
    let moved = delta != 0;
    let now_sel = st.session.selected();
    let row_count = st.rows.len();
    let result_count = st.session.result_count();

    match kind {
        // 点选 → 打开。
        //
        // 🔴 与回车**共用同一条守卫链**（`esearch_open_selected_as`），
        //    但执行策略不同：单击是「我要这一行」⇒ 直接打开该文件；
        //    回车是「进目录看上下文」⇒ 跳到父目录并选中。
        //    策略本身住在 `esearchopen`，这里只声明用哪个。
        1 => {
            drop(g);
            esearch_open_selected_as(crate::esearchopen::OpenMode::CLICK);
        }
        // 高亮变化 → 只对齐 index，不打开。
        2 => {
            drop(g);
            kf_log::try_log_owned(
                kf_log::Level::Debug,
                module_path!(),
                format!(
                    "  · [preview] 悬浮回推到达 row={row} idx={idx} moved={moved} sel={now_sel} rows={row_count} rc={result_count}"
                ),
            );
        }
        // 未知类型：忽略（协议未来可能扩展）。
        _ => {}
    }
}
/// 查询去抖间隔（毫秒）—— 文本停止变化这么久才发起一次查询。
///
/// 打字过程中只重置计时器、不发查询；停止打字 250ms 后出结果。
/// 该值沿自早期外置查询时代（当时跨进程查询约 77ms），对本地索引查询仍是
/// 合理的手感折中：低于感知阈值，同时避免每个字符都全表扫描。
const QUERY_DEBOUNCE_MS: u64 = 250;

/// 轮询节流 + 指数退避。
///
/// 主循环每 5ms 一轮，而读命令框文本是跨进程同步调用（控制管道 `OP_READ_TEXT`）。
/// 命令框忙时每次读都可能吃满超时，因此：
///
/// 1. **最小间隔 40ms**（与 AHK 对齐）：把每秒 200 次跨进程往返降到 25 次；
/// 2. **指数退避**：命令框连续超时就把间隔翻倍（40 → 80 → 160 → 320ms 上限），
///    成功一次立刻回到 40ms。
mod poll_backoff {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    /// 基础间隔（AHK 原版的 40ms）。
    const BASE_MS: u64 = 40;
    /// 退避上限倍数（2^3 = 8 倍 ⇒ 320ms）。
    const MAX_SHIFT: u32 = 3;

    static STATE: Mutex<(Option<Instant>, u32)> = Mutex::new((None, 0));

    /// 本轮是否该轮询。
    pub(super) fn allow() -> bool {
        let Ok(mut st) = STATE.lock() else {
            return true; // 拿不到锁就放行，不能因节流把搜索彻底卡死
        };
        let gap = Duration::from_millis(BASE_MS << st.1);
        match st.0 {
            Some(t) if t.elapsed() < gap => false,
            _ => {
                st.0 = Some(Instant::now());
                true
            }
        }
    }

    /// 读文本超时：命令框忙 → 退避一档。
    pub(super) fn on_timeout() {
        if let Ok(mut st) = STATE.lock() {
            st.1 = (st.1 + 1).min(MAX_SHIFT);
        }
    }

    /// 读文本成功：立刻恢复基础间隔。
    pub(super) fn on_success() {
        if let Ok(mut st) = STATE.lock() {
            st.1 = 0;
        }
    }
}

/// 推送节流 + 指数退避。
///
/// 与 `poll_backoff` 同机制，但作用在**推送**路径：
/// `esearch_drain_results` 每轮主循环都调，而 `post_results` 是控制管道
/// `OP_RESULTS` 请求（10ms 超时）。命令框忙时每次推送都可能吃满超时 ——
/// 主循环是全机键盘钩子的宿主，连续阻塞就是「打字卡顿」。
///
/// 基础间隔比轮询更短（结果列表要跟手），退避上限相同。
mod push_backoff {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    /// 基础间隔：结果推送要跟手，20ms 足够（低于 60ms 的查询去抖）。
    const BASE_MS: u64 = 20;
    const MAX_SHIFT: u32 = 4; // 20 → 40 → 80 → 160 → 320ms

    static STATE: Mutex<(Option<Instant>, u32)> = Mutex::new((None, 0));

    /// 本轮是否该推送。
    pub(super) fn allow() -> bool {
        let Ok(mut st) = STATE.lock() else {
            return true; // 拿不到锁就放行，不能因节流把结果列表彻底卡死
        };
        let gap = Duration::from_millis(BASE_MS << st.1);
        match st.0 {
            Some(t) if t.elapsed() < gap => false,
            _ => {
                st.0 = Some(Instant::now());
                true
            }
        }
    }

    /// 推送超时：命令框忙 → 退避一档。
    pub(super) fn on_timeout() {
        if let Ok(mut st) = STATE.lock() {
            st.1 = (st.1 + 1).min(MAX_SHIFT);
        }
    }

    /// 推送成功：立刻恢复基础间隔。
    pub(super) fn on_success() {
        if let Ok(mut st) = STATE.lock() {
            st.1 = 0;
        }
    }
}

/// 文本最后一次变化的时刻（去抖用）。
static LAST_TEXT_CHANGE: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

/// 当前文本是否已经查过一次（去抖的「只查一次」闸门）。
///
/// 🔴 必需（2026-12-05 自查）：没有它，停止打字后 ready 永远为 true，
/// 每 40ms 轮询都会重查 —— 查询背靠背、命令框持续忙。文本变化时复位。
static QUERIED_THIS_TEXT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 一轮查询的归属：内置 provider 直接给行，否则查本地文件索引。
enum QueryPlan {
    Provider(Vec<ResultRow>),
    LocalIndex,
}

fn classify_query(text: &str) -> QueryPlan {
    match crate::builtinquery::try_query(text) {
        Some(rows) => QueryPlan::Provider(rows),
        None => QueryPlan::LocalIndex,
    }
}

/// 轮询命令框文本，检索词变了就重查。
///
/// 对应 AHK 的 `_SyncQuery`（40ms 一次）。不轮询的话用户打字后列表不更新。
pub(crate) fn esearch_poll(box_hwnd: HWND) {
    // 轮询最小间隔 40ms（与 AHK 原版对齐）：读命令框文本是跨进程调用，
    // 主循环每 5ms 跑一次，不加节流会白耗跨进程往返。
    // 叠加指数退避（见 poll_backoff）：命令框持续忙时自动拉长间隔。
    if !poll_backoff::allow() {
        return;
    }

    // 🔴 先判会话是否活跃，**再**考虑读文本：非搜索模式下
    //   主循环不再每 5ms 白白跨进程往返一次。
    {
        let Ok(g) = ESEARCH_STATE.lock() else {
            return;
        };
        match g.as_ref() {
            Some(st) if st.session.is_active() => {}
            _ => return,
        }
    }

    // 🔴 读文本用带超时版本，且不持锁。
    //
    //   命令框忙时（绘制合成/处理控制请求）跨进程读会被堵住 —— 而主循环是
    //   全机键盘钩子的宿主，用户表现为「搜索模式打字卡顿」。
    //   超时返回 None ⇒ 跳过本轮并退避；绝不能当成「文本空了」。
    let Some(text) = crate::commandbox::read_box_text_timeout(box_hwnd, 5) else {
        poll_backoff::on_timeout();
        return;
    };
    poll_backoff::on_success();

    let Ok(mut g) = ESEARCH_STATE.lock() else {
        return;
    };
    let Some(st) = g.as_mut() else {
        return;
    };
    if !st.session.is_active() {
        return;
    }
    // 真正的去抖（debounce），不是节流（throttle）：
    //
    //   文本**变了** ⇒ 只重置计时器并返回（本轮不查）。
    //   文本**没变** ⇒ 才走到去抖检查：距上次变化 ≥250ms 才查。
    //
    // 文本变化时立刻换轮次：在飞后台查询即使晚到，轮次也对不上。
    let changed = matches!(
        st.session.on_query_synced(&text),
        Some(kf_core::esession::Intent::Refresh)
    );
    if changed {
        st.round = next_round();
        if let Ok(mut t) = LAST_TEXT_CHANGE.lock() {
            *t = Some(std::time::Instant::now());
        }
        QUERIED_THIS_TEXT.store(false, std::sync::atomic::Ordering::Relaxed);
        return;
    }
    // 索引状态变化（首扫完成 / 降级）时，同一检索词需要立即重查一次：
    // 否则用户停在「正在建立文件索引…」提示上不会再得到结果。
    {
        use std::sync::atomic::{AtomicU8, Ordering};
        static LAST_STATUS: AtomicU8 = AtomicU8::new(255);
        let tag = match crate::fileindex::get().map(|i| i.status()) {
            Some(kf_index::IndexStatus::Starting) => 1u8,
            Some(kf_index::IndexStatus::Degraded { .. }) => 2,
            Some(kf_index::IndexStatus::Ready { .. }) => 3,
            None => 255,
        };
        if tag != 255 && LAST_STATUS.swap(tag, Ordering::SeqCst) != tag {
            st.round = next_round();
            QUERIED_THIS_TEXT.store(false, Ordering::Relaxed);
            if let Ok(mut t) = LAST_TEXT_CHANGE.lock() {
                *t = None; // 立即重查
            }
        }
    }
    // 文本没变：距上次变化够久才查。
    let ready = match LAST_TEXT_CHANGE.lock() {
        Ok(t) => match *t {
            // None = 从未变化过（刚进搜索模式）⇒ 立即查一次。
            Some(when) => when.elapsed() >= std::time::Duration::from_millis(QUERY_DEBOUNCE_MS),
            None => true,
        },
        Err(_) => true, // 拿不到锁就放行，不能把搜索彻底卡死
    };
    if !ready {
        return;
    }
    // 同一个文本只查一次：停止打字后文本不变，ready 恒为 true；
    // 没有这道闸门，每 40ms 轮询都会重起一次查询。
    // `swap(true)` 原子地「检查并置位」：首个通过 ready 的轮询放行，
    // 后续跳过，直到文本再变或索引状态变化时复位。
    if QUERIED_THIS_TEXT.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }

    match classify_query(&text) {
        QueryPlan::Provider(rows) => {
            st.replace_rows(rows);
            drop(g);
            // 结果已就绪：立即尝试推送；失败时 `dirty` 保留，下一轮重试。
            let _ = esearch_flush_results();
        }
        QueryPlan::LocalIndex => {
            let query = st.session.query().to_string();
            let round = st.round;
            drop(g);
            // 查询必须放后台线程 —— 这条主循环就是装钩子的那个线程。
            //
            //    Windows 的 WH_KEYBOARD_LL 回调跑在安装钩子的线程上，而本循环靠
            //    `pump_once()` 泵消息才能收到回调。全表扫描即使为纯内存，百万级条目
            //    仍会占用主循环；放后台线程，结果回投通道。
            if !esearch_spawn_query(query, round) {
                // 上一个查询仍在飞或线程创建失败：放开闸门，下一轮轮询再试。
                QUERIED_THIS_TEXT.store(false, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }
}

/// `ESEARCH_BUSY` 的 RAII 守卫。
///
/// # 为什么必须用守卫而不是在闭包末尾手动 store(false)
///
/// 若查询线程 panic（将来有人加了 `unwrap`/索引越界），线程展开时闭包末尾
/// 那行不会执行 —— `ESEARCH_BUSY` 永远是 `true`，此后 `esearch_spawn_query`
/// 每次都提前 return，**搜索永久失效且无任何报错**。
/// `Drop` 保证展开时也复位。
pub(crate) struct BusyGuard;

impl Drop for BusyGuard {
    fn drop(&mut self) {
        ESEARCH_BUSY.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// 后台查询一次，结果投回 `ESEARCH_RESULT_TX`。
///
/// 同一时刻只允许一个在飞；忙时返回 `false`，由调用方放开闸门下一轮重试。
pub(crate) fn esearch_spawn_query(query: String, round: u64) -> bool {
    use std::sync::atomic::Ordering;

    if ESEARCH_BUSY.swap(true, Ordering::SeqCst) {
        return false;
    }
    let tx = ESEARCH_RESULT_TX.get().cloned();
    // 🔴 用 `Builder::spawn`（返回 Result）而不是 `thread::spawn`（失败直接 panic）：
    //   `ESEARCH_BUSY` 在上面已 `swap(true)`，而 `BusyGuard` 在**闭包内部** ——
    //   若 spawn 本身失败（线程数达上限 / 内存不足），守卫永不创建，
    //   `ESEARCH_BUSY` 永久为 `true` ⇒ 搜索永久失效且无任何日志。
    //   失败时手动复位 + 留痕，让下一轮轮询能重试。
    let spawned = std::thread::Builder::new().spawn(move || {
        // RAII：panic 时也复位 BUSY，否则搜索永久失效（见 BusyGuard 的注释）。
        let _guard = BusyGuard;
        let result = esearch_run_query(&query, round);
        if let Some(tx) = tx {
            let _ = tx.send(result);
        }
    });
    if let Err(e) = spawned {
        ESEARCH_BUSY.store(false, Ordering::SeqCst);
        kf_log::try_log_owned(
            kf_log::Level::Error,
            module_path!(),
            format!("  ✗ 起查询线程失败（BUSY 已复位）: {e}"),
        );
        return false;
    }
    true
}

/// 收后台查询的结果，并在每轮主循环末尾统一尝试推送待发结果。
pub(crate) fn esearch_drain_results() {
    if let Some(rx) = ESEARCH_RESULT_RX.get() {
        let mut batches = Vec::new();
        if let Ok(rx) = rx.lock() {
            while let Ok(result) = rx.try_recv() {
                batches.push(result);
            }
        }
        if !batches.is_empty() {
            if let Ok(mut g) = ESEARCH_STATE.lock() {
                if let Some(st) = g.as_mut() {
                    let current_round = st.round;
                    if let Some(result) = batches
                        .into_iter()
                        .rev()
                        .find(|result| result.round == current_round)
                    {
                        st.accept_file_result(result);
                    }
                }
            }
        }
    }
    let _ = esearch_flush_results();
}

/// 后台查询结果（轮次 + 命中 + 可选状态提示）。
pub(crate) struct EsQueryResult {
    pub round: u64,
    pub hits: Vec<kf_index::Hit>,
    pub hint: Option<String>,
}

/// 查询本地文件索引（`kf-index`：名称+路径、忽略标点空白、ranking 打分）。
pub(crate) fn esearch_run_query(query: &str, round: u64) -> EsQueryResult {
    if query.trim().is_empty() {
        return EsQueryResult {
            round,
            hits: Vec::new(),
            hint: None,
        };
    }
    let Some(idx) = crate::fileindex::get() else {
        return EsQueryResult {
            round,
            hits: Vec::new(),
            hint: Some("文件索引尚未初始化".to_string()),
        };
    };
    let reply = idx.search(&kf_index::SearchRequest {
        text: query.to_string(),
        max_results: kf_core::esession::MAX_RESULTS,
    });
    esearch_debug(&format!(
        "本地索引 {} 条（共 {} 条命中）",
        reply.hits.len(),
        reply.total_matches
    ));
    let hint = if reply.hits.is_empty() {
        match &reply.status {
            kf_index::IndexStatus::Starting => Some("正在建立文件索引，请稍候…".to_string()),
            kf_index::IndexStatus::Degraded { reason } => Some(format!("文件索引降级：{reason}")),
            kf_index::IndexStatus::Ready { .. } => None,
        }
    } else {
        None
    };
    EsQueryResult {
        round,
        hits: reply.hits,
        hint,
    }
}

fn rows_from_query_result(result: EsQueryResult) -> Vec<ResultRow> {
    if result.hits.is_empty() {
        if let Some(hint) = result.hint {
            return vec![ResultRow::hint(hint, "")];
        }
        return Vec::new();
    }
    result
        .hits
        .into_iter()
        .map(|hit| ResultRow::file(hit.name, hit.path, hit.is_dir))
        .collect()
}

fn rows_to_kfr3(rows: &[ResultRow], selected: usize) -> Vec<u8> {
    use kf_core::resultpayload::{encode_payload, Item, RowStyle};
    let items: Vec<Item> = rows
        .iter()
        .map(|row| Item {
            title: row.title.clone(),
            subtitle: row.subtitle.clone(),
        })
        .collect();
    let sel = if rows.is_empty() {
        -1
    } else {
        selected.min(rows.len() - 1) as i32
    };
    encode_payload(&items, sel, RowStyle::Stacked)
}

/// 把当前结果推给命令框（KFR3 载荷，走控制管道 `OP_RESULTS`）。
///
/// 返回 `false` 表示本轮未推送（无待发内容/退避未到）或推送失败；
/// `dirty` 保留，主循环下一轮自动重试。
pub(crate) fn esearch_flush_results() -> bool {
    {
        let Ok(g) = ESEARCH_STATE.lock() else {
            return false;
        };
        let Some(st) = g.as_ref() else {
            return true;
        };
        if !st.session.is_active() || !st.dirty {
            return true;
        }
    }
    if !push_backoff::allow() {
        return false;
    }
    let (round, payload) = {
        let Ok(g) = ESEARCH_STATE.lock() else {
            return false;
        };
        let Some(st) = g.as_ref() else {
            return true;
        };
        if !st.session.is_active() || !st.dirty {
            return true;
        }
        (st.round, rows_to_kfr3(&st.rows, st.session.selected()))
    };
    if let Err(e) = crate::commandbox::post_results(&payload) {
        push_backoff::on_timeout();
        kf_log::try_log_owned(
            kf_log::Level::Error,
            module_path!(),
            format!("  ✗ 推送搜索结果失败: {e}"),
        );
        return false;
    }
    push_backoff::on_success();
    if let Ok(mut g) = ESEARCH_STATE.lock() {
        if let Some(st) = g.as_mut() {
            if st.round == round {
                st.dirty = false;
            }
        }
    }
    true
}

/// 处理搜索模式下的按键（↑↓ / 回车）。返回 `true` 表示消费。
pub(crate) fn handle_esearch_key(vk: u16) -> bool {
    let intent = {
        let Ok(mut g) = ESEARCH_STATE.lock() else {
            return false;
        };
        let Some(st) = g.as_mut() else {
            return false;
        };
        st.session.on_key(vk)
    };
    let Some(intent) = intent else {
        return false;
    };

    match intent {
        kf_core::esession::Intent::Move(delta) => {
            let sel = {
                let Ok(mut g) = ESEARCH_STATE.lock() else {
                    return true;
                };
                let Some(st) = g.as_mut() else {
                    return true;
                };
                st.session.move_selection(delta);
                st.session.selected()
            };
            // 行集合未变，只需同步高亮。
            let _ = crate::commandbox::post(crate::commandbox::OP_SELECT as u32, sel, 0);
            true
        }
        kf_core::esession::Intent::OpenSelected => {
            // 🔴 ESE-14（2026-11-29 审计）：IME 组合中时回车是「上屏」，不是「打开」。
            //
            // 用户在中文输入法里打拼音，此时按回车是把拼音上屏成汉字。
            // 如果引擎把这一击当成「打开选中项」，用户每次上屏都会误开一个文件。
            //
            // 命令框侧为此专门提供了 0x405 查询（`is_ime_composing`），
            // 这也是 `CONTRACTS.md` 里 0x405 存在的**唯一理由**。
            //
            // 查询失败（命令框没响应等）按「未组合」处理 —— 宁可让回车去打开，
            // 也不能因为一次查询失败就让回车彻底失效。
            match crate::commandbox::is_ime_composing() {
                Ok(true) => {
                    kf_log::try_log_owned(
                        kf_log::Level::Info,
                        module_path!(),
                        "  · ESE-14: IME 组合中，回车交给输入法上屏".to_string(),
                    );
                    // 吞掉：不打开、也不结束会话 —— 用户还在打字。
                    true
                }
                _ => {
                    esearch_open_selected();
                    true
                }
            }
        }
        kf_core::esession::Intent::Cancel => {
            // Esc：结束搜索会话 + 关命令框（带 cancel 音效）。
            //
            // 🔴 必须在这里做，不能「交给引擎」—— 引擎没有 EndKey 机制，
            //    生产配置的 CapsLock 模式也没有 Escape 子热键（实测 31 条里没有），
            //    交出去就是死键。详见 `kf_core::esession::Intent::Cancel`。
            println!("  · 文件搜索取消（Esc）");
            esearch_end();
            let _ = crate::commandbox::cancel();
            crate::abbrbox::ABBR.request_close();
            crate::abbrbox::ABBR.mark_hidden();
            true
        }
        _ => true,
    }
}

/// 打开当前高亮项（键盘回车入口）。
///
/// 保持历史行为：文件 ⇒ 跳到父目录并选中。策略常量在 `esearchopen`。
pub(crate) fn esearch_open_selected() {
    esearch_open_selected_as(crate::esearchopen::OpenMode::ENTER);
}

/// 打开当前高亮项，按 `mode` 指定的策略执行。
///
/// # 单一真相
///
/// 「何时可以打开」（会话状态 / 去抖 / 路径存在性 / 插件自定义动作）全部
/// 在这里，两种入口共用；「怎么打开」在 [`crate::esearchopen::OpenMode`]，
/// 由调用方用具名常量声明 —— 守卫链与执行动作分离，不会各写一份而漂移。
pub(crate) fn esearch_open_selected_as(mode: crate::esearchopen::OpenMode) {
    // 当前高亮行是渲染、动作与路径打开的唯一来源。
    let row = {
        let Ok(g) = ESEARCH_STATE.lock() else {
            return;
        };
        let Some(st) = g.as_ref() else {
            return;
        };
        st.rows.get(st.session.selected()).cloned()
    };
    let Some(row) = row else {
        return;
    };

    // 🔴 候选自带的动作优先（计算器复制、设置/应用/系统命令打开）。
    if let Some(action) = row.action.clone() {
        let ok = match action {
            RowAction::Copy(text) => {
                let r = crate::winexec::write_clipboard_text(&text);
                kf_log::try_log_owned(
                    kf_log::Level::Info,
                    module_path!(),
                    if r {
                        format!("  · 候选动作：已复制 [{text}]")
                    } else {
                        format!("  ! 候选动作：复制失败（剪贴板被占用？）[{text}]")
                    },
                );
                r
            }
            RowAction::Open { target, args } => {
                // 🔴 2026-12-13 修：不能无条件 ShellExecute。
                //    旧实现直接 `shell_execute`，程序已经开着时会**再开一个实例**
                //    （用户报障「窗口存在却重新打开」）。
                //
                //    现在走 `openpolicy::open_or_activate`：
                //      · 能推导出进程名且进程在跑 ⇒ 激活它的窗口，**不启动**；
                //      · 否则（或激活失败）⇒ 才 ShellExecute。
                //    决策在 kf-core（可单测），平台查询在 `openenv`。
                //
                // `args` 仍走 lpParameters —— 进程结束插件靠它传 `/IM xxx /F`。
                let mut env = crate::openenv::RealOpenEnv;
                let decision =
                    // 命令框的「打开」不需要工作目录：target 是完整路径或 URL。
                    kf_core::openpolicy::open_or_activate(&mut env, &target, args.as_deref(), None);
                match &decision {
                    Ok(d) if !d.launched() => {
                        kf_log::try_log_owned(
                            kf_log::Level::Info,
                            module_path!(),
                            format!("  · 候选动作：已激活已有窗口 [{target}]（{d:?}）"),
                        );
                    }
                    Ok(d) => {
                        kf_log::try_log_owned(
                            kf_log::Level::Info,
                            module_path!(),
                            format!("  · 候选动作：已打开 [{target}]（{d:?}）"),
                        );
                    }
                    Err(e) => {
                        kf_log::try_log_owned(
                            kf_log::Level::Warn,
                            module_path!(),
                            format!("    · 打开失败: {e}"),
                        );
                    }
                }
                decision.is_ok()
            }
        };
        // 与「打开文件」一致：执行成功就结束会话（命令框收起）。
        if ok {
            if let Ok(mut g) = ESEARCH_STATE.lock() {
                if let Some(st) = g.as_mut() {
                    st.session.end();
                    st.rows.clear();
                    st.dirty = false;
                }
            }
            let _ = crate::commandbox::hide();
        }
        return;
    }

    // provider 提示行没有动作，保持空操作；文件命中的行才走路径回落。
    let (path, is_folder) = match row.origin {
        RowOrigin::File { is_dir } => (row.path, is_dir),
        RowOrigin::Provider => return,
    };

    // 守卫链：会话状态 + 去抖 + 路径校验（防「连点 Enter 成批弹资源管理器」）。
    let allowed = {
        let Ok(mut g) = ESEARCH_STATE.lock() else {
            return;
        };
        let Some(st) = g.as_mut() else {
            return;
        };
        st.session
            .try_open(&path, std::time::Instant::now())
            .is_some()
    };
    if !allowed {
        return;
    }

    // 🔴 ESE-10 第四道闸：路径校验（空路径或不存在即拒绝）。
    //
    // 这是四道闸里最要紧的一道：**空路径绝不能传给 explorer**。
    // `explorer.exe ""` 会打开默认「文档」目录 —— 那正是「成批弹出同标题窗口」
    // 的直接来源（每次连击都开一个）。
    //
    // 失败时**不结束会话**：让用户看到提示后还能改检索词或选别的项。
    let p = std::path::Path::new(&path);
    if path.trim().is_empty() || !p.exists() {
        kf_log::try_log_owned(
            kf_log::Level::Warn,
            module_path!(),
            format!("  ! 打开被拒：路径不存在 [{path}]"),
        );
        return;
    }

    // 🔴 ESE-11：文件夹与文件的打开方式不同（AHK `:406-409`）。
    //
    // ```ahk
    // if (it.isFolder)
    //   cmd := 'explorer.exe "' path '"'
    // else
    //   cmd := 'explorer.exe /select,"' path '"'
    // ```
    //
    // 历史口径：文件夹 ⇒ 直接打开它（进入该目录）；文件 ⇒ `/select,` 让资源
    // 管理器打开**父目录并选中该文件**。
    //
    // 🔴 2026-12-07 起「文件」这一支按入口分叉（见 `esearchopen`）：
    //    鼠标单击 ⇒ `OpenMode::Open`（直接打开该文件）；
    //    键盘回车 ⇒ `OpenMode::Reveal`（保持上面的历史行为）。
    //    `/select,` 与路径必须在**同一个参数**里（逗号后无空格）—— 那是
    //    explorer 的解析规则，拆成两个参数会把路径当成要打开的目录；
    //    该约束现由 `esearchopen::OpenMode::shell_call` 统一保证并有单测守护。
    println!("  · 打开 {path}（文件夹={is_folder}，方式={mode:?}）");
    let r = mode.exec(&path, is_folder);
    if let Err(e) = r {
        println!("  ✗ 打开失败: {e}");
        kf_log::try_log_owned(
            kf_log::Level::Error,
            module_path!(),
            format!("  ✗ 打开失败 [{path}]: {e}"),
        );
        return;
    }
    esearch_end();
    let _ = crate::commandbox::cancel();
}

/// 搜索模式是否活跃（轮询门控用）。
///
/// 主循环每 5ms 一轮，`find_command_box()` 走系统调用 —— 不能无脑每轮查。
/// 这个判定本身只是一次原子读 + 一次 `is_active()`，代价可忽略。
pub(crate) fn esearch_is_active() -> bool {
    ESEARCH_ACTIVE.load(std::sync::atomic::Ordering::SeqCst)
}

/// 后台查询的结果通道。
pub(crate) static ESEARCH_RESULT_TX: std::sync::OnceLock<std::sync::mpsc::Sender<EsQueryResult>> =
    std::sync::OnceLock::new();
/// `Receiver` 不是 `Sync`，不能直接放 static —— 包一层 `Mutex`。
///
/// 主循环是唯一消费者，锁竞争为零。
pub(crate) static ESEARCH_RESULT_RX: std::sync::OnceLock<
    std::sync::Mutex<std::sync::mpsc::Receiver<EsQueryResult>>,
> = std::sync::OnceLock::new();

/// 是否有查询在飞。防止快速打字时排一队查询线程。
pub(crate) static ESEARCH_BUSY: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 初始化结果通道（进程启动一次）。
pub(crate) fn esearch_init_channel() {
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = ESEARCH_RESULT_TX.set(tx);
    let _ = ESEARCH_RESULT_RX.set(std::sync::Mutex::new(rx));
}

/// 搜索路径的诊断输出（`KF_DEBUG_ESEARCH=1` 时可见）。
///
/// 为什么不用裸 `println!`：搜索查询跑在**后台线程**，它的 stdout 与主循环
/// 交错，日志会乱序；而且平时不该刷屏。统一走这个函数，排查时开开关即可。
pub(crate) fn esearch_debug(msg: &str) {
    if std::env::var("KF_DEBUG_ESEARCH").as_deref() == Ok("1") {
        println!("    [esearch] {msg}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn active_state() -> SearchState {
        let mut session = kf_core::esession::Session::with_trigger(' ');
        session.begin();
        let (intent, consumed) = session.on_char(' ');
        assert!(matches!(intent, kf_core::esession::Intent::EnterSearch));
        assert!(consumed);
        SearchState {
            session,
            rows: Vec::new(),
            round: 7,
            dirty: false,
        }
    }

    fn hit(name: &str, path: &str) -> kf_index::Hit {
        kf_index::Hit {
            name: name.to_string(),
            path: path.to_string(),
            is_dir: false,
            run_count: 0,
        }
    }

    #[test]
    fn classify_routes_provider_prefix_and_plain_query() {
        match classify_query("s") {
            QueryPlan::Provider(rows) => {
                assert_eq!(rows.len(), 12, "s 空查询列出 12 条设置候选");
                assert!(rows.iter().all(|r| r.origin == RowOrigin::Provider));
                assert!(matches!(
                    rows.first().and_then(|r| r.action.as_ref()),
                    Some(RowAction::Open { .. })
                ));
            }
            QueryPlan::LocalIndex => panic!("s 应命中 winsettings provider"),
        }
        assert!(
            matches!(classify_query("=1+2"), QueryPlan::Provider(rows) if rows[0].title == "1+2 = 3")
        );
        assert!(matches!(classify_query("steam"), QueryPlan::LocalIndex));
        assert!(matches!(classify_query("d"), QueryPlan::LocalIndex));
    }

    #[test]
    fn file_result_installs_rows_and_marks_dirty() {
        let mut st = active_state();
        st.replace_rows(vec![ResultRow::file("a.txt", r"C:\a.txt", false)]);
        assert_eq!(st.session.result_count(), 1);
        assert!(st.dirty);
        assert_eq!(st.rows[0].origin, RowOrigin::File { is_dir: false });
    }

    #[test]
    fn provider_rows_install_and_mark_dirty_for_push() {
        let rows = match classify_query("s") {
            QueryPlan::Provider(rows) => rows,
            QueryPlan::LocalIndex => panic!("s 应命中 winsettings provider"),
        };
        let mut st = active_state();
        st.replace_rows(rows);
        assert_eq!(st.session.result_count(), 12);
        assert!(st.dirty, "provider 新行必须标记待推送");
        assert!(st.rows.iter().all(|row| row.origin == RowOrigin::Provider));
    }

    #[test]
    fn stale_round_result_is_dropped_and_current_round_installs() {
        let mut st = active_state();
        st.round = 2;
        st.replace_rows(vec![ResultRow::file("old.txt", r"C:\old.txt", false)]);
        st.dirty = false;

        let stale = EsQueryResult {
            round: 1,
            hits: vec![hit("new.txt", r"C:\new.txt")],
            hint: None,
        };
        assert!(!st.accept_file_result(stale), "过期轮次必须被丢弃");
        assert_eq!(st.rows.len(), 1);
        assert_eq!(st.rows[0].title, "old.txt");
        assert!(!st.dirty);

        let fresh = EsQueryResult {
            round: 2,
            hits: vec![hit("new.txt", r"C:\new.txt")],
            hint: None,
        };
        assert!(st.accept_file_result(fresh), "当前轮次应当安装");
        assert_eq!(st.rows.len(), 1);
        assert_eq!(st.rows[0].title, "new.txt");
        assert!(st.dirty);
    }

    #[test]
    fn empty_hits_with_hint_becomes_non_openable_hint_row() {
        let rows = rows_from_query_result(EsQueryResult {
            round: 1,
            hits: Vec::new(),
            hint: Some("正在建立文件索引，请稍候…".into()),
        });
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "正在建立文件索引，请稍候…");
        assert_eq!(rows[0].origin, RowOrigin::Provider);
        assert_eq!(rows[0].action, None);
        assert!(rows[0].path.is_empty());
    }

    #[test]
    fn payload_contains_rows_and_selected() {
        let rows = vec![
            ResultRow::hint("第一行", "副标题"),
            ResultRow::file("b.txt", r"C:\b.txt", false),
        ];
        let payload = rows_to_kfr3(&rows, 1);
        let magic = u32::from_le_bytes(payload[0..4].try_into().unwrap());
        let selected = i32::from_le_bytes(payload[4..8].try_into().unwrap());
        let count = u32::from_le_bytes(payload[8..12].try_into().unwrap());
        let style = u32::from_le_bytes(payload[12..16].try_into().unwrap());
        assert_eq!(magic, kf_core::resultpayload::PAYLOAD_MAGIC);
        assert_eq!(selected, 1);
        assert_eq!(count, 2);
        assert_eq!(style, kf_core::resultpayload::RowStyle::Stacked.as_u32());
        assert!(payload
            .windows("第一行".len())
            .any(|w| w == "第一行".as_bytes()));
    }
}
