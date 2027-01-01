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

use windows::Win32::Foundation::HWND;

// 文件搜索：会话驱动
// ═══════════════════════════════════════════════════════════════

/// 当前文件搜索会话。
///
/// 全局可变是因为钩子回调与主循环共享它 —— 与 `GATE` 同样的约束：
/// **不能加锁**（钩子回调里加锁会阻塞键盘）。
///
/// 这里的访问只在主循环线程（`handle_esearch_char` 从字符通道消费，
/// 不在钩子回调里），所以用 `Mutex` 是安全的。
pub(crate) static ESEARCH_SESSION: std::sync::Mutex<Option<kf_core::esession::Session>> =
    std::sync::Mutex::new(None);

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

/// 当前搜索结果（供 ↑↓ 导航与回车打开）。
pub(crate) static ESEARCH_HITS: std::sync::Mutex<Vec<kf_index::Hit>> =
    std::sync::Mutex::new(Vec::new());

/// 本轮结果是否由插件「认领」（exclusive）。
///
/// # 为什么需要它（2026-12-05 审查发现）
///
/// 认领只让 `esearch_poll` 跳过内置查询，但**在飞的**后台查询结果仍会晚到，
/// 而 `esearch_drain_results` 原本无条件 `set_results` + `push` ——
/// 插件刚 show 出来的候选会被上一轮的内置结果整个覆盖掉。
///
/// 同理 `Intent::Move` 原本无条件 `esearch_push_results()`，
/// 认领状态下按 ↓ 会把内置结果推上去盖住插件候选。
///
/// 每轮 `esearch_poll` 开头由 `fire_query_callback` 重新判定，
/// 所以这个标志始终代表「当前这一轮归谁」。
static SUGGEST_CLAIMED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 会话开始时调用：建/复位会话。
pub(crate) fn esearch_begin() {
    let Some(ch) = crate::pluginhost::esearch_channel() else {
        return;
    };
    // 🔴 清掉上一会话残留的插件动作与认领标志（2026-12-05 自查发现的安全隐患）：
    //   `SUGGEST_ACTIONS` 只在查询前被 `clear_suggest_actions()` 清，
    //   会话结束时不清。触发链：
    //     会话 A 打 `kill chrome` → killproc 认领并 show 带
    //     `open = taskkill.exe, openArgs = /IM chrome.exe /F` 的候选
    //     → Esc 结束会话（动作表未清）
    //     → 会话 B 打 `config`，在「停止打字后一次成功轮询」之前按回车
    //     → `take_suggest_action(0)` 取到残留 → **以管理员权限杀掉 Chrome**，
    //     而屏幕上显示的是文件列表。
    //
    //   引擎由计划任务 `RunLevel=Highest` 启动，所以这是提权执行。
    //   「打完字立刻回车」是常见操作模式，窗口覆盖整个打字过程。
    crate::suggest::clear_actions();
    crate::suggest::clear_rows();
    crate::suggest::clear_claimed();
    SUGGEST_CLAIMED.store(false, std::sync::atomic::Ordering::SeqCst);
    QUERIED_THIS_TEXT.store(false, std::sync::atomic::Ordering::Relaxed);

    let mut s = kf_core::esession::Session::with_trigger(ch.trigger);
    s.begin();
    if let Ok(mut g) = ESEARCH_SESSION.lock() {
        *g = Some(s);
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
    if let Ok(mut g) = ESEARCH_SESSION.lock() {
        if let Some(s) = g.as_mut() {
            s.end();
        }
        *g = None;
    }
    if let Ok(mut h) = ESEARCH_HITS.lock() {
        h.clear();
    }
    // 🔴 会话结束就清动作表与认领标志（理由见 esearch_begin 的注释）：
    //   残留动作会在下一次会话的「打字中途回车」时以管理员权限执行。
    //   在**结束**时也清是双保险 —— 引擎重启路径不走 esearch_begin。
    crate::suggest::clear_actions();
    crate::suggest::clear_rows();
    crate::suggest::clear_claimed();
    SUGGEST_CLAIMED.store(false, std::sync::atomic::Ordering::SeqCst);
    QUERIED_THIS_TEXT.store(false, std::sync::atomic::Ordering::Relaxed);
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
        let mut g = ESEARCH_SESSION.lock().ok()?;
        let s = g.as_mut()?;
        s.on_char(ch)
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

/// 当前会话的 result_count（诊断用）。
pub(crate) fn debug_result_count() -> usize {
    ESEARCH_SESSION
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|s| s.result_count()))
        .unwrap_or(0)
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

    let Ok(mut g) = ESEARCH_SESSION.lock() else {
        return;
    };
    let Some(s) = g.as_mut() else {
        return;
    };
    if !s.is_active() {
        return;
    }

    // 越界保护：命令框可能持有旧列表，用户已在引擎侧改过检索词。
    if idx >= s.result_count() {
        return;
    }

    // 🔴 `EsSession` 只提供 `move_selection(delta)`，没有 `select(idx)`。
    //
    // 那是刻意的设计：绝对定位要求调用方知道当前值，容易与命令框的高亮
    // 各算各的。用相对位移，两侧只要起点一致就永远一致。
    let cur = s.selected();
    let delta = idx as i32 - cur as i32;
    if delta != 0 {
        s.move_selection(delta);
    }
    let moved = delta != 0;
    let now_sel = s.selected();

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
            // 🔴 必须先 drop(g) 再记日志：日志路径会拿 ESEARCH_HITS 锁。
            drop(g);
            kf_log::try_log_owned(kf_log::Level::Debug, module_path!(), format!(
                "  · [preview] 悬浮回推到达 row={row} idx={idx} moved={moved} sel={now_sel} hits={} rc={}",
                ESEARCH_HITS.lock().map(|h| h.len()).unwrap_or(0),
                debug_result_count(),
            ));
            let _ = (moved, now_sel);
        }
        // 未知类型：忽略（协议未来可能扩展）。
        _ => {}
    }
}
/// 查询去抖间隔（毫秒）—— 文本停止变化这么久才发起一次查询。
///
/// 打字过程中只重置计时器、不发查询；停止打字 250ms 后出结果。
/// 该值沿自 Everything 时代（当时跨进程查询约 77ms），对本地索引查询仍是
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
        let Ok(g) = ESEARCH_SESSION.lock() else {
            return;
        };
        match g.as_ref() {
            Some(s) if s.is_active() => {}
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

    let Ok(mut g) = ESEARCH_SESSION.lock() else {
        return;
    };
    let Some(s) = g.as_mut() else {
        return;
    };
    if !s.is_active() {
        return;
    }
    // 真正的去抖（debounce），不是节流（throttle）：
    //
    //   文本**变了** ⇒ 只重置计时器并返回（本轮不查）。
    //   文本**没变** ⇒ 才走到去抖检查：距上次变化 ≥250ms 才查。
    //
    // 与其它保护的关系：
    //   · `ESEARCH_BUSY`：防「上一个查询没回来就再起一个」（线程堆积）
    //   · `poll_backoff`：防轮询本身过频（跨进程读文本）
    //   · `push_backoff`：防推送过频（跨进程控制管道请求）
    //   · 本条：打字过程中根本不发查询
    let changed = matches!(
        s.on_query_synced(&text),
        Some(kf_core::esession::Intent::Refresh)
    );
    if changed {
        // 文本刚变：重置计时器与「已查询」标志，本轮不查（等它稳定）。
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

    // 内置查询。
    //
    // 查询型插件已改为内置 provider（builtinquery.rs），在主循环线程上
    // 直接产出候选（esearch_poll 由主循环调用）。
    //
    // 插件可以对本轮结果「认领」（exclusive）：典型是计算器，打 `=1+2` 时
    // show「3」，而内置文件搜索查字面串 `=1+2` 得到空列表 —— 两条链写同一
    // 个候选框，后写的赢，用户会看到计算器结果被空列表覆盖。认领后跳过内置查询。
    // 每轮先清空上一轮的插件候选动作 —— 否则插件这次没 show（例如
    // 前缀已切走）时，回车会误用上一次残留的 `copy` 文本。
    //
    // 候选行同理：不清的话，插件这轮没 show 时 `on_select` 会拿到
    // 上一轮的路径，预览窗显示**已经不在列表里**的文件。
    crate::suggest::clear_actions();
    crate::suggest::clear_rows();
    crate::suggest::clear_claimed();
    // 内置 Rust 查询 provider（当前 winsettings）优先；命中即认领本轮。
    if crate::builtinquery::try_query(&text) {
        let n = crate::suggest::action_count();
        if let Some(s) = g.as_mut() {
            s.set_results(n);
        }
        SUGGEST_CLAIMED.store(true, std::sync::atomic::Ordering::Relaxed);
        drop(g);
        return;
    }
    if crate::suggest::take_claimed() {
        // 插件已产出候选：本轮不走内置文件搜索。
        // 检索词仍已由 on_query_synced 记下，用户继续打字会重新判定。
        //
        // 🔴 必须把**插件候选数**写进会话（2026-12-05 审查发现的功能缺陷）：
        //   认领时内置查询根本没跑，result_count 还是上一轮的（全新会话是 0），
        //   于是按 ↓ 时 move_selection 不动、鼠标点选被越界保护丢弃 ——
        //   用户看到候选却既不能移动也不能点。
        let n = crate::suggest::action_count();
        if let Some(s) = g.as_mut() {
            s.set_results(n);
        }
        SUGGEST_CLAIMED.store(true, std::sync::atomic::Ordering::Relaxed);
        drop(g);
        return;
    }
    SUGGEST_CLAIMED.store(false, std::sync::atomic::Ordering::Relaxed);

    let query = s.query().to_string();
    drop(g);

    // 查询必须放后台线程 —— 这条主循环就是装钩子的那个线程。
    //
    //    Windows 的 WH_KEYBOARD_LL 回调跑在安装钩子的线程上，而本循环靠
    //    `pump_once()` 泵消息才能收到回调。全表扫描即使为纯内存，百万级条目
    //    仍会占用主循环；放后台线程，结果回投通道。
    esearch_spawn_query(query);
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
/// 同一时刻只允许一个在飞：用户快速打字时不该排一队查询线程。
pub(crate) fn esearch_spawn_query(query: String) {
    use std::sync::atomic::Ordering;

    // 已有查询在飞 → 跳过本次。下一次轮询（5ms 后）会再试，
    // 且那时检索词已经是最新的 —— 丢弃中间态是对的。
    if ESEARCH_BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    let tx = ESEARCH_RESULT_TX.get().cloned();
    // 🔴 用 `Builder::spawn`（返回 Result）而不是 `thread::spawn`（失败直接 panic）：
    //   `ESEARCH_BUSY` 在上面已 `swap(true)`，而 `BusyGuard` 在**闭包内部** ——
    //   若 spawn 本身失败（线程数达上限 / 内存不足），守卫永不创建，
    //   `ESEARCH_BUSY` 永久为 `true` ⇒ 搜索永久失效且无任何日志。
    //   （`BusyGuard` 对**闭包内** panic 是有效的，缺口只在 spawn 本身。）
    //
    //   失败时手动复位 + 留痕，让下一轮轮询能重试。
    let spawned = std::thread::Builder::new().spawn(move || {
        // RAII：panic 时也复位 BUSY，否则搜索永久失效（见 BusyGuard 的注释）。
        let _guard = BusyGuard;
        let result = esearch_run_query(&query);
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
    }
}

/// 收后台查询的结果。主循环每轮调一次（非阻塞）。
pub(crate) fn esearch_drain_results() {
    let Some(rx) = ESEARCH_RESULT_RX.get() else {
        return;
    };
    // 先把所有结果取出来，释放通道锁再处理：后续 `esearch_push_results`
    // 要拿 SESSION + HITS 两把锁并做跨进程 `post_results`。
    let mut batches = Vec::new();
    {
        let Ok(rx) = rx.lock() else {
            return;
        };
        while let Ok(hits) = rx.try_recv() {
            batches.push(hits);
        }
    }

    // 插件认领期间，在飞的内置查询结果一律丢弃：旧结果晚到后若照常
    // set_results + push，会把插件候选整个覆盖掉。
    if SUGGEST_CLAIMED.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }

    // 只推最后一批：快速打字时通道里可能积压多批（每批都要编码 KFR3 +
    // 跨进程推送）。中间态没有意义 —— 检索词早就变了。
    let Some(result) = batches.into_iter().next_back() else {
        return;
    };
    let n = result.hits.len();
    if let Ok(mut h) = ESEARCH_HITS.lock() {
        *h = result.hits;
    }
    if let Ok(mut g) = ESEARCH_SESSION.lock() {
        if let Some(s) = g.as_mut() {
            s.set_results(n);
        }
    }

    // 推送退避：命令框忙时 post_results 会吃满超时，而本函数每轮主循环都调。
    if !push_backoff::allow() {
        return;
    }
    // 无命中且索引给出状态提示：推一行提示，而不是空列表（空列表会覆盖掉提示）。
    if n == 0 {
        if let Some(hint) = result.hint {
            esearch_push_hint(&hint);
            push_backoff::on_success();
            return;
        }
    }
    if esearch_push_results() {
        push_backoff::on_success();
    } else {
        push_backoff::on_timeout();
    }
}

/// 后台查询结果（命中 + 可选状态提示）。
pub(crate) struct EsQueryResult {
    pub hits: Vec<kf_index::Hit>,
    pub hint: Option<String>,
}

/// 查询本地文件索引（`kf-index`：名称+路径、忽略标点空白、ranking 打分）。
pub(crate) fn esearch_run_query(query: &str) -> EsQueryResult {
    if query.trim().is_empty() {
        return EsQueryResult {
            hits: Vec::new(),
            hint: None,
        };
    }
    let Some(idx) = crate::fileindex::get() else {
        return EsQueryResult {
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
        hits: reply.hits,
        hint,
    }
}

/// 把当前结果推给命令框（KFR3 载荷，走控制管道 `OP_RESULTS`）。
/// 返回 `false` = 推送超时/失败（调用方据此退避）。
pub(crate) fn esearch_push_results() -> bool {
    // 🔴 锁顺序必须是 SESSION → HITS，全局统一。
    //
    //    `esearch_open_selected` 先锁 SESSION 再锁 HITS。若这里反过来，
    //    两个线程同时进入就是经典死锁（各持一把、等对方那把）。
    //    两次锁各自独立作用域，不嵌套持有。
    let sel = ESEARCH_SESSION
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|s| s.selected()))
        .unwrap_or(0);
    let hits = ESEARCH_HITS
        .lock()
        .ok()
        .map(|h| h.clone())
        .unwrap_or_default();
    let payload = hits_to_kfr3(&hits, sel);
    if let Err(e) = crate::commandbox::post_results(&payload) {
        kf_log::try_log_owned(
            kf_log::Level::Error,
            module_path!(),
            format!("  ✗ 推送搜索结果失败: {e}"),
        );
        return false;
    }
    true
}

/// 把命中编码为 KFR3（`OP_RESULTS` 载荷）。
fn hits_to_kfr3(hits: &[kf_index::Hit], selected: usize) -> Vec<u8> {
    use kf_core::resultpayload::{encode_payload, Item, RowStyle};
    let items: Vec<Item> = hits
        .iter()
        .map(|h| Item {
            title: h.name.clone(),
            subtitle: h.path.clone(),
        })
        .collect();
    let sel = if hits.is_empty() {
        -1
    } else {
        selected.min(hits.len() - 1) as i32
    };
    encode_payload(&items, sel, RowStyle::Stacked)
}

/// 把一条提示推给命令框（ESE-18）。
///
/// 一条普通结果行，标题是文案、副标题空。不是弹窗、不是状态栏 ——
/// 用户在结果列表里直接看到索引状态/出错说明。
pub(crate) fn esearch_push_hint(text: &str) {
    let hit = kf_index::Hit {
        name: text.to_string(),
        path: String::new(),
        is_dir: false,
        run_count: 0,
    };
    let payload = hits_to_kfr3(std::slice::from_ref(&hit), 0);
    if let Err(e) = crate::commandbox::post_results(&payload) {
        // 不能用 println!：引擎是 GUI 子系统，没有控制台，输出不落任何文件。
        kf_log::try_log_owned(
            kf_log::Level::Error,
            module_path!(),
            format!("  ✗ 推送提示失败: {e}"),
        );
    }
}

/// 处理搜索模式下的按键（↑↓ / 回车）。返回 `true` 表示消费。
pub(crate) fn handle_esearch_key(vk: u16) -> bool {
    let intent = {
        let Ok(mut g) = ESEARCH_SESSION.lock() else {
            return false;
        };
        let Some(s) = g.as_mut() else {
            return false;
        };
        s.on_key(vk)
    };
    let Some(intent) = intent else {
        return false;
    };

    match intent {
        kf_core::esession::Intent::Move(delta) => {
            if let Ok(mut g) = ESEARCH_SESSION.lock() {
                if let Some(s) = g.as_mut() {
                    s.move_selection(delta);
                }
            }
            // 🔴 认领状态下**不能**推内置结果（2026-12-05 审查发现）：
            //   ESEARCH_HITS 里是上一轮内置查询的命中，推上去会盖住
            //   插件本轮的候选 —— 用户按一下 ↓ 候选就整屏换成旧文件。
            //   move_selection 仍要执行：认领时 result_count 已被设成
            //   插件候选数（见 esearch_poll），移动边界是对的。
            if !SUGGEST_CLAIMED.load(std::sync::atomic::Ordering::Relaxed) {
                let _ = esearch_push_results();
            }
            // 高亮同步给命令框（0x407）。
            let sel = ESEARCH_SESSION
                .lock()
                .ok()
                .and_then(|g| g.as_ref().map(|s| s.selected()))
                .unwrap_or(0);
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
    // 先取当前高亮索引（插件动作与文件打开都要用）。
    let sel = ESEARCH_SESSION
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|s| s.selected()))
        .unwrap_or(0);

    // 🔴 插件候选的自定义动作优先。
    //
    // 计算器（`=1+2`）投递的候选不是文件路径，走下面「打开文件」会在
    // 路径校验处被拒（`1+2 = 3` 不是存在的路径）。插件在 `suggest.show`
    // 的 item 里带 `copy` 字段时，这里把该文本写进剪贴板并收尾。
    //
    // 取走即清空（`take_suggest_action` 内部清表）—— 否则下一次打开
    // 真实文件会误用上一次的残留动作。
    if let Some(action) = crate::suggest::take_action(sel) {
        use crate::suggest::SuggestAction;
        let ok = match action {
            SuggestAction::Copy(text) => {
                let r = crate::winexec::write_clipboard_text(&text);
                kf_log::try_log_owned(
                    kf_log::Level::Info,
                    module_path!(),
                    if r {
                        format!("  · 插件动作：已复制 [{text}]")
                    } else {
                        format!("  ! 插件动作：复制失败（剪贴板被占用？）[{text}]")
                    },
                );
                r
            }
            SuggestAction::Open { target, args } => {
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
                            format!("  · 插件动作：已激活已有窗口 [{target}]（{d:?}）"),
                        );
                    }
                    Ok(d) => {
                        kf_log::try_log_owned(
                            kf_log::Level::Info,
                            module_path!(),
                            format!("  · 插件动作：已打开 [{target}]（{d:?}）"),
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
            if let Ok(mut g) = ESEARCH_SESSION.lock() {
                if let Some(s) = g.as_mut() {
                    s.end();
                }
            }
            let _ = crate::commandbox::hide();
        }
        return;
    }

    // 🔴 认领状态下走到这里 = 该条候选**没有**自定义动作。
    //   此时绝不能回落到 ESEARCH_HITS（2026-12-05 审查发现）：
    //   那里面是**上一轮内置查询**的命中，与用户当前输入无关 ——
    //   回车会打开一个与输入毫无关系的旧文件。
    //
    //   典型触发：先搜过文件（ESEARCH_HITS 有 50 条）→ 再打 =1+2 →
    //   计算器认领并 show「3」，但该条没带 copy/open →
    //   旧实现会把第 1 条旧文件当成选中项打开。
    if SUGGEST_CLAIMED.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }

    // 取当前高亮项的 (路径, 是否文件夹)。
    let picked = {
        let h = ESEARCH_HITS.lock().ok();
        h.as_ref()
            .and_then(|h| h.get(sel))
            .map(|x| (x.path.clone(), x.is_dir))
    };
    let Some((path, is_folder)) = picked else {
        return;
    };

    // 守卫链：会话状态 + 去抖 + 路径校验（防「连点 Enter 成批弹资源管理器」）。
    let allowed = {
        let Ok(mut g) = ESEARCH_SESSION.lock() else {
            return;
        };
        let Some(s) = g.as_mut() else {
            return;
        };
        s.try_open(&path, std::time::Instant::now()).is_some()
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
