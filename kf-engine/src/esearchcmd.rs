//! Everything 搜索的会话驱动（原 `main.rs` 内联）。
//!
//! # 职责
//!
//! 命令框里的搜索是**跨多次按键**的会话：用户打字 → 引擎读回输入缓冲 →
//! 后台线程查 Everything → 结果经共享内存回到主循环 → 推给命令框。
//! 这套状态机原先和引擎主循环的装配写在一起，但它和热键、钩子、动作执行
//! 没有关系，只是"另一个功能"。
//!
//! # 为什么用全局 static 而不是 struct
//!
//! 钩子回调（字符通道的生产者）与主循环（消费者）必须共享会话状态，
//! 而钩子回调里**不能加锁**（会阻塞键盘，见 `GATE` 的同类约束）。
//! 所以活跃标志用原子量，会话本体用 Mutex（只在主循环线程访问）。

use windows::Win32::Foundation::HWND;

// Everything 搜索：会话驱动
// ═══════════════════════════════════════════════════════════════

/// 当前 Everything 搜索会话。
///
/// 全局可变是因为钩子回调与主循环共享它 —— 与 `GATE` 同样的约束：
/// **不能加锁**（钩子回调里加锁会阻塞键盘）。
///
/// 这里的访问只在主循环线程（`handle_esearch_char` 从字符通道消费，
/// 不在钩子回调里），所以用 `Mutex` 是安全的。
pub(crate) static ESEARCH_SESSION: std::sync::Mutex<Option<kf_core::esession::Session>> =
    std::sync::Mutex::new(None);

/// 搜索模式是否活跃 —— **给钩子回调用的原子镜像**。
///
/// 🔴 钩子回调不能加锁（`WH_KEYBOARD_LL` 回调里拿锁会阻塞键盘，见 GATE 的约束）。
///    所以会话状态变了之后必须把 `is_active()` 同步到这个原子量。
///    漏同步的后果：搜索模式不放行物理键 → 命令框收不到字符 → 检索词永远为空。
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

/// 「待采集搜索种子」标志（ESE-02，2026-11-29 审计）。
///
/// # 为什么需要
///
/// AHK `EverythingSession.ahk:275-309` 的 `_SeedFromSelectionAsync`：
/// 进入搜索模式后取**当前选中内容**当初始检索词 —— 用户选中一个文件名按空格，
/// 立刻用那个文件名搜索。这是 Everything 插件的主打交互
/// （`main.ahk:5` 明写「取当前选中文字作为检索词」）。
///
/// 审计前 Rust 侧完全没有这条路径（`grep seed` 零命中）⇒ 用户选中文件按空格，
/// 检索词是空的，什么都不出。
///
/// # 为什么用标志 + 主循环起线程
///
/// 🔴 **必须异步**。AHK 的注释记录了实测教训（`:193-195`）：
/// 「SeedFromSelection 是同步的「切前台 → 清剪贴板 → ^C → ClipWait(0.4, 无选中时吃满)
///   → 恢复剪贴板 → 切回前台」链, 串行占住钩子线程 0.4~0.6s, 首次 es 查询被整体推迟。」
///
/// 本函数在字符路径上，起线程后会立刻返回；采集与注入都在后台做。
pub(crate) static ESEARCH_NEEDS_SEED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 取走「待采集种子」请求（主循环调用）。
pub(crate) fn take_seed_request() -> bool {
    ESEARCH_NEEDS_SEED.swap(false, std::sync::atomic::Ordering::SeqCst)
}

/// 取走「待解锁 IME」请求（主循环调用）。`swap(false)` 保证只消费一次。
pub(crate) fn take_ime_unlock() -> bool {
    ESEARCH_NEEDS_IME_UNLOCK.swap(false, std::sync::atomic::Ordering::SeqCst)
}

pub(crate) static ESEARCH_ACTIVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 「下一次按键时要抢前台」—— 给钩子回调用的**一次性**标志。
///
/// 🔴 `SetForegroundWindow` 有前台锁：只有当前前台进程调用才生效。
///    主循环发 0x404 时锁已失效（实测：命令框可见但没焦点，字符落到别处）。
///    必须趁钩子回调那一刻（刚收到用户按键）发。
pub(crate) static ESEARCH_NEEDS_FOCUS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 当前搜索结果（供 ↑↓ 导航与回车打开）。
pub(crate) static ESEARCH_HITS: std::sync::Mutex<Vec<crate::searchbridge::Hit>> =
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
    crate::luahost::clear_suggest_actions();
    crate::luahost::clear_suggest_rows();
    crate::luahost::clear_suggest_claimed();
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
    crate::luahost::clear_suggest_actions();
    crate::luahost::clear_suggest_rows();
    crate::luahost::clear_suggest_claimed();
    SUGGEST_CLAIMED.store(false, std::sync::atomic::Ordering::SeqCst);
    QUERIED_THIS_TEXT.store(false, std::sync::atomic::Ordering::Relaxed);
    let _ = crate::commandbox::post(crate::commandbox::APP_RESULTS_CLEAR, 0, 0);
    let _ = crate::commandbox::post(crate::commandbox::APP_BADGE_HIDE, 0, 0);
    // 预览窗随会话关闭：命令框没了，预览窗孤零零留着毫无意义，
    // 而且它会挡住下面那个应用。
    //
    // 先通知插件「没有选中项」（让它可以收尾/清缓存），再关窗。
    esearch_dispatch_select_none();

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
            // 🔴 进入搜索模式**瞬间**就拉起 Everything（后台线程）。
            //
            //   原先由 `everything_search` 插件的 `on_query` 承担 —— 它在进入
            //   搜索模式时就会被触发一次（即使检索词为空），所以 Everything
            //   立刻开始启动，用户打完字它已经就绪。
            //
            //   那个 `on_query` 在 2026-12-05 被移除（理由：会拖慢每次按键），
            //   副作用是 Everything 要等用户**打出第一个字**才被拉起；
            //   加上 Everything 自身 1-2 秒启动时间，用户感觉「晚了很多」。
            //
            //   后台线程拉起：主循环是全机键盘钩子的宿主，绝不能阻塞
            //   （`is_everything_running` 要起 `tasklist` 子进程，约 50ms）。
            //   3 秒冷却在函数内部，不会重复拉。
            std::thread::spawn(ensure_everything_running);

            // 进搜索模式：激活命令框（摘 NOACTIVATE、自取前台焦点）、置徽标。
            // 🔴 wParam 必须是字形 ID（`GLYPH_MAGNIFIER`），不能传 0。
            //    命令框把 0 当作「未注册字形」静默忽略 ⇒ 徽标不显示。
            let _ = crate::commandbox::post(
                crate::commandbox::APP_BADGE_SHOW,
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
            // AHK 的链路是 `EverythingSession` → `CommandImeGuard.UnlockForSearch(ih)`
            // （`CommandImeGuard.ahk:85-98`）：把文本键 KeyOpt 置 `V`（物理键透传）
            // 并把 `CommandDisplay.SuppressKeycap := true`（停投递，防二次显示）。
            //
            // Rust 侧没有 InputHook 对象（用低级钩子），「物理键透传」由
            // `ESEARCH_ACTIVE` 在钩子里 `return CallNextHookEx` 已完成；
            // 剩下的是**引擎侧状态**：让 `ime_guard.search_mode` 置位、
            // 并把 `echo_mode` 切成 PassThrough（停投递）。
            //
            // 这里拿不到 `&mut ime_guard`（本函数在钩子/主循环的字符路径上），
            // 所以只置标志，由主循环统一消费 —— 与 `ABBR.take_open()` 同款做法。
            ESEARCH_NEEDS_IME_UNLOCK.store(true, std::sync::atomic::Ordering::SeqCst);
            // 🔴 ESE-02：请求采集搜索种子（选中内容 → 初始检索词）。
            //
            // AHK 在同一位置 `SetTimer(_SeedFromSelectionAsync, -1)`（`:201`）——
            // 「延后一拍」而不是同步做，因为采集要发 Ctrl+C、等剪贴板，
            // 同步会占住钩子线程 0.4~0.6s。
            //
            // 这里只置标志，主循环起线程 —— 理由同上，且主循环也不该被阻塞。
            ESEARCH_NEEDS_SEED.store(true, std::sync::atomic::Ordering::SeqCst);
            println!("  · Everything 搜索模式");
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

/// 派发「选中项变化」给插件（`kf.suggest.on_select`）。
///
/// # 🔴 调用前必须**不持有任何锁**
///
/// 回调会进 Lua，Lua 里可能再次调 `kf.everything.query` / `kf.suggest.show`，
/// 那些路径会去拿 `ESEARCH_SESSION` / `ESEARCH_HITS`。若本函数在持锁时被调，
/// 就是自死锁。所以签名只收**已取好的快照**，不碰全局。
///
/// # 🔴 不按 `SUGGEST_CLAIMED` 过滤（2026-12-05 设计纠偏）
///
/// 第一版写成「只在插件认领时派发」，那是错的。
///
/// 原因：命令框的实时文件搜索**由引擎内置查询负责**，不是插件认领的
/// （`plugins/examples/everything_search/main.lua:38` 明写
/// 「命令框里的实时文件搜索由引擎内置查询负责」）。
/// 而文件预览要跟随的**正是内置查询的结果** —— 加了认领门槛，
/// 插件永远收不到选中事件，预览功能整个失效。
///
/// 正确语义：只要**有插件注册了 on_select** 就派发。
/// 内置结果在 `ESEARCH_HITS` 里带着完整 `path`，正好是预览需要的。
pub(crate) fn esearch_dispatch_select(index: usize) {
    if !crate::luahost::has_select_callback() {
        return;
    }
    // 一次性诊断：确认主循环线程能拿到 Lua 宿主（thread_local 跨线程会失配）。
    {
        use std::sync::atomic::{AtomicBool, Ordering};
        static LOGGED: AtomicBool = AtomicBool::new(false);
        if !LOGGED.swap(true, Ordering::Relaxed) {
            crate::hooklog::push(format!(
                "  · [preview] 首次派发选中 index={index}，宿主可用={}",
                crate::luahost::current().is_some()
            ));
        }
    }

    // 🔴 数据来源分两路（2026-12-06 自查修正）
    //
    // # 原来的缺陷
    //
    // 第一版只从 `ESEARCH_HITS` 取。但插件认领候选时（`esearchcmd.rs:818`）
    // 内置查询**根本没跑**，`ESEARCH_HITS` 是上一轮的旧命中，而 `set_results(n)`
    // 已把选中范围改成**插件候选数** —— 索引错位。
    //
    // 实测后果：插件 5 条候选 + 旧命中 2 条时，按 ↓ 到第 3 条取不到数据，
    // 预览窗空白。
    //
    // # 现在
    //
    // 先问插件候选表（`suggest_row`），取不到才回落内置命中表。
    // 两者互斥：`SUGGEST_CLAIMED` 时只有插件表有数据，否则只有命中表有。
    let (title, subtitle, path, is_folder) = if let Some(row) = crate::luahost::suggest_row(index) {
        (row.title, row.subtitle, row.path, row.is_folder)
    } else {
        // 回落：内置 Everything 查询的命中。
        // 取快照时锁 HITS 即可（不需要 SESSION：index 已由调用方给出）。
        let hit = {
            let hits = ESEARCH_HITS.lock().ok();
            hits.and_then(|h| h.get(index).cloned())
        };
        match hit {
            Some(h) => (h.name, h.path.clone(), h.path, h.is_folder),
            None => (String::new(), String::new(), String::new(), false),
        }
    };
    crate::hooklog::push(format!(
        "  · [preview] 派发 index={index} title={title:?} path={path:?} is_folder={is_folder}"
    ));
    if let Some(err) =
        crate::luahost::fire_select_callback(index as i32, &title, &subtitle, &path, is_folder)
    {
        crate::hooklog::push(format!("    · [lua err] on_select: {err}"));
    }
}

/// 「待派发选中变化」标志（下标，-2 = 无待派发）。
///
/// # 🔴 为什么要延迟到主循环
///
/// `kf.suggest.show` 本身就跑在 Lua 回调里。若它投递成功后**立即**调
/// `fire_select_callback`，就是「Lua 回调里再进 Lua」——
/// `fire_select_callback` 会 `current()` 后 `borrow()` 宿主，
/// 而宿主此刻已经被外层回调借走了 ⇒ `RefCell` 双重借用 panic。
///
/// 所以只记一个下标，由主循环的 `pump_pending_select()` 消费。
static PENDING_SELECT: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-2);

/// 标记「待派发选中变化」（可在 Lua 回调里安全调用）。
pub(crate) fn mark_select_pending(index: usize) {
    PENDING_SELECT.store(index as i32, std::sync::atomic::Ordering::Relaxed);
}

/// 主循环调用：若有待派发的选中变化，派发它。
///
/// 返回值无意义，纯副作用。
pub(crate) fn pump_pending_select() {
    let v = PENDING_SELECT.swap(-2, std::sync::atomic::Ordering::Relaxed);
    if v >= 0 {
        esearch_dispatch_select(v as usize);
    }
}

/// 通知插件「选中被清空」（列表空了 / 会话结束）。
pub(crate) fn esearch_dispatch_select_none() {
    if !crate::luahost::has_select_callback() {
        return;
    }
    if let Some(err) = crate::luahost::fire_select_callback(-1, "", "", "", false) {
        crate::hooklog::push(format!("    · [lua err] on_select: {err}"));
    }
}

/// 处理命令框的 `0x409` 回推（ESE-12）。
///
/// # 协议
///
/// ```text
/// wParam = 1 基行号，lParam = 1 点选 / 2 高亮变化
/// ```
///
/// # 对应 AHK
///
/// `EverythingSession.ahk:432-442` 的 `OnBoxNotify`：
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
        crate::hooklog::push(format!(
            "  · [preview] 悬浮回推被丢弃（ESEARCH_ACTIVE=false）row={row} kind={kind}"
        ));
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
            // 🔴 必须先 drop(g) 再派发：回调进 Lua 会去拿同一把锁。
            drop(g);
            crate::hooklog::push(format!(
                "  · [preview] 悬浮回推到达 row={row} idx={idx} moved={moved} sel={now_sel} hits={} rc={} has_cb={} host={}",
                ESEARCH_HITS.lock().map(|h| h.len()).unwrap_or(0),
                debug_result_count(),
                crate::luahost::has_select_callback(),
                crate::luahost::current().is_some()
            ));
            if moved {
                esearch_dispatch_select(now_sel);
            }
        }
        // 未知类型：忽略（协议未来可能扩展）。
        _ => {}
    }
}
/// 查询最小间隔（毫秒）—— 快速连打时丢弃中间态。
///
/// # 为什么是 150（2026-12-05 实测定案）
///
/// 分段计时（命令框侧 `on_ipc_query`）实测：
///
/// | 环节 | 平均耗时 |
/// |---|---|
/// | Everything IPC 查询 | **77ms**（52-107） |
/// | 排序（ranking） | 1ms |
/// | 写镜像（write_mirror） | 0ms |
///
/// 全部开销在 Everything 查询本身。而打字速度约 30 字符/秒（33ms/字符），
/// 原来的 60ms 去抖 < 77ms 查询耗时 ⇒ **查询背靠背连续跑**，命令框窗口过程
/// 一直被占，引擎主循环的跨进程调用（读文本、推送结果）全部被堵 ——
/// 主循环是全机键盘钩子的宿主，这就是打字卡顿。
///
/// 150ms 让两次查询之间留出约 73ms 空闲，主循环有喘息窗口。
/// 代价是结果列表最多晚 150ms 更新，远低于感知阈值。
///
/// `hits=0`（空结果）也要 83ms 是另一个异常：注释记录的活体基线是 ~12ms，
/// 怀疑与 `MATCH_PATH` 开启后 Everything 要扫描更多索引有关（实测命中量
/// 涨 385×）。那条线索留待后续，不在本轮改行为。
const QUERY_DEBOUNCE_MS: u64 = 250;

/// 轮询节流 + 指数退避。
///
/// # 为什么需要（2026-12-05 实测）
///
/// 主循环每 5ms 一轮，而读命令框文本是**跨进程同步调用**。命令框忙时
/// （0x40C 桥同步等 Everything 查询）每次读都吃满超时上限，主循环周期
/// 从 5ms 变成 25ms —— 实测每秒约 40 轮 × 20ms，**80% 时间在阻塞**。
/// 主循环是全机键盘钩子的宿主，这就是「打字卡顿」的直接原因。
///
/// AHK 原版是 `SetTimer 40ms`，Rust 版跟着主循环跑成 5ms。
/// 这里补上两层保护：
///
/// 1. **最小间隔 40ms**（与 AHK 对齐）：把每秒 200 次跨进程往返降到 25 次；
/// 2. **指数退避**：命令框连续超时就把间隔翻倍（40 → 80 → 160 → 320ms 上限），
///    成功一次立刻回到 40ms。命令框持续忙时，主循环的阻塞频率自动降到
///    每秒 3 次以下。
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
/// `esearch_drain_results` 每轮主循环都调，而 `post_results` 是
/// 跨进程同步 WM_COPYDATA（50ms 上限）。命令框忙时（0x40C 桥同步等
/// Everything 查询）每次推送都吃满超时 —— 主循环是全机键盘钩子的宿主，
/// 连续阻塞就是「打字卡顿」。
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
/// 对应 AHK 的 `_SyncQuery`（`EverythingSession.ahk:460`，40ms 一次）。
/// 不轮询的话用户打字后列表不更新。
pub(crate) fn esearch_poll(box_hwnd: HWND) {
    // 🔴 轮询最小间隔 40ms —— 与 AHK 原版对齐（2026-12-05 卡顿实测）。
    //
    //   主循环每 5ms 一轮，而本函数要跨进程读命令框文本。
    //   诊断实测：命令框忙时（0x40C 桥同步等 Everything）每次读都吃满
    //   超时上限，于是主循环周期从 5ms 变 25ms —— **每秒约 40 轮 × 20ms，
    //   80% 时间在阻塞**，而主循环是全机键盘钩子的宿主。
    //
    //   AHK 原版是 `SetTimer 40ms`（`EverythingSession.ahk:460`），
    //   Rust 版跟着主循环跑成了 5ms，快了 8 倍却没有对应收益。
    //
    //   叠加**指数退避**（见 poll_backoff）：命令框持续忙时自动拉长间隔，
    //   忙完立刻恢复 40ms。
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

    // 🔴 读文本用**带超时**版本，且**不持锁**。
    //
    //   无超时的 `SendMessageW` 跑在主循环里，命令框忙时（处理 0x40C 桥 /
    //   绘制合成）主循环被堵住 —— 而主循环是全机键盘钩子的宿主，
    //   用户表现为「搜索模式打字卡顿」。
    //
    //   超时返回 None ⇒ **跳过本轮并退避**。绝不能当成「文本空了」，
    //   那会触发空查询、候选列表闪烁。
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
    // 🔴 真正的去抖（debounce），不是节流（throttle）—— 2026-12-05 修正。
    //
    //   # 两版都错过
    //
    //   第一版是**节流**：「距上次**查询**不足 150ms 就跳过」+ 查询时才更新
    //   时间戳。打字时每 150ms 仍查一次，而 Everything 查询实测 67.6ms
    //   ⇒ 查询背靠背连续跑 ⇒ 命令框窗口过程一直被占 ⇒ 主循环被堵。
    //
    //   第二版（本段的第一稿）把去抖检查放在 `on_query_synced` **之后**：
    //   文本没变时 `on_query_synced` 返回 None 直接 return，去抖检查永远
    //   到不了；文本变了时计时器刚被重置（elapsed≈0）又立刻 return。
    //   **两个分支都 return ⇒ 查询永远不发起**（实测 KFC1 从 48 次降到 1 次，
    //   那 1 次是计时器初值 None 时的首次查询）。用户反馈「不卡了」
    //   其实是因为搜索整个停了 —— 严重 bug。
    //
    //   # 现在的正确形态
    //
    //   文本**变了** ⇒ 只重置计时器并返回（本轮不查）。
    //   文本**没变** ⇒ 才走到去抖检查：距上次变化 ≥250ms 才查。
    //
    //   所以打字过程中一次查询都不发（命令框全程空闲、主循环不被堵），
    //   停止打字 250ms 后出结果。
    //
    //   # 与其它保护的关系
    //
    //   · `ESEARCH_BUSY`：防「上一个查询没回来就再起一个」（线程堆积）
    //   · `poll_backoff`：防轮询本身过频（跨进程读文本）
    //   · `push_backoff`：防推送过频（跨进程 WM_COPYDATA）
    //   · 本条：打字过程中**根本不发查询**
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
    // 🔴 同一个文本**只查一次**（2026-12-05 自查发现的 P0 回归）：
    //   去抖的 ready 判定只看「距上次变化多久」，而停止打字后文本一直不变
    //   ⇒ ready 永远为 true ⇒ 每 40ms 轮询都会 fire_query_callback + 起查询。
    //   实测后果：桥通道 77ms/次 > 40ms 轮询 ⇒ 查询背靠背连续跑，
    //   命令框窗口过程持续被占 —— 正是去抖本该消除的形态；
    //   回落 es.exe 时还会每 ~130ms 起一个子进程。
    //
    //   `swap(true)` 原子地「检查并置位」：首个通过 ready 的轮询拿到 false
    //   （放行），后续全部拿到 true（跳过），直到文本再变时复位。
    if QUERIED_THIS_TEXT.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }

    // 🔴 先把检索词交给 Lua 插件（kf.suggest.on_query），再走内置查询。
    //
    // 顺序理由：插件可能完全接管这条链（例如自己查别的数据源），
    // 也可能只是旁听。让它先跑，内置查询仍然照常 —— 两者互不阻塞。
    //
    // 回调执行在主循环线程上（esearch_poll 由主循环调用），
    // 不是键盘钩子回调里，所以同步执行是安全的。
    // 但插件若在回调里同步查 es.exe（约 130ms），会拖慢这一轮主循环 ——
    // 这一点已在 luahost 的 kf.suggest.on_query 文档里写明。
    //
    // 🔴 2026-12-05：插件可以对本轮结果「认领」（exclusive）。
    //    典型是计算器：打 `=1+2` 时它 show「3」，而内置 Everything 查
    //    字面串 `=1+2` 得到空列表 —— 两条链写同一个候选框，后写的赢，
    //    用户会看到计算器结果被**空列表覆盖**。认领后跳过内置查询即可。
    // 每轮先清空上一轮的插件候选动作 —— 否则插件这次没 show（例如
    // 前缀已切走）时，回车会误用上一次残留的 `copy` 文本。
    //
    // 候选行同理：不清的话，插件这轮没 show 时 `on_select` 会拿到
    // 上一轮的路径，预览窗显示**已经不在列表里**的文件。
    crate::luahost::clear_suggest_actions();
    crate::luahost::clear_suggest_rows();
    crate::luahost::clear_suggest_claimed();
    if let Some(err) = crate::luahost::fire_query_callback(&text) {
        crate::hooklog::push(format!("    · [lua] on_query 失败: {err}"));
    }
    if crate::luahost::take_suggest_claimed() {
        // 插件已产出候选：本轮不走内置 Everything。
        // 检索词仍已由 on_query_synced 记下，用户继续打字会重新判定。
        //
        // 🔴 必须把**插件候选数**写进会话（2026-12-05 审查发现的功能缺陷）：
        //   认领时内置查询根本没跑，result_count 还是上一轮的（全新会话是 0），
        //   于是按 ↓ 时 move_selection 不动、鼠标点选被越界保护丢弃 ——
        //   用户看到候选却既不能移动也不能点。
        let n = crate::luahost::suggest_action_count();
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

    // 🔴 查询必须放后台线程 —— 这条主循环就是装钩子的那个线程。
    //
    //    Windows 的 WH_KEYBOARD_LL 回调跑在**安装钩子的线程**上，
    //    而本循环靠 `pump_once()` 泵消息才能收到回调（见 1529 行的注释）。
    //    在主循环里同步查 = 钩子停摆：
    //
    //      · 0x40C 桥失败要等 3.5s 超时（`crate::searchbridge::SEND_TIMEOUT_MS`）
    //      · es.exe 子进程启动约 130ms（`EverythingPrewarm.ahk:5` 实测）
    //
    //    用户感受是「打字卡住」。所以查询走后台，结果回投通道。
    esearch_spawn_query(box_hwnd, query);
}

/// `ESEARCH_BUSY` 的 RAII 守卫。
///
/// # 为什么必须用守卫而不是在闭包末尾手动 store(false)
///
/// `esearch_run_query` 里有跨进程 `SendMessageW`。若它 panic（或者将来有人加了
/// `unwrap`/索引越界），线程展开时闭包末尾那行**不会执行** —— `ESEARCH_BUSY`
/// 永远是 `true`，此后 `esearch_spawn_query` 每次都提前 return，
/// **搜索永久失效且无任何报错**。
///
/// 这类「标志位没复位」的 bug 极难排查：日志干净、代码看着对、就是没结果。
/// `Drop` 保证展开时也复位。
pub(crate) struct BusyGuard;

impl Drop for BusyGuard {
    fn drop(&mut self) {
        ESEARCH_BUSY.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// 后台查询一次，结果投回 `ESEARCH_RESULT_TX`。
///
/// 同一时刻只允许一个在飞：用户快速打字时不该排一队 `es.exe`。
pub(crate) fn esearch_spawn_query(box_hwnd: HWND, query: String) {
    use std::sync::atomic::Ordering;

    // 已有查询在飞 → 跳过本次。下一次轮询（5ms 后）会再试，
    // 且那时检索词已经是最新的 —— 丢弃中间态是对的。
    if ESEARCH_BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    let tx = ESEARCH_RESULT_TX.get().cloned();
    // HWND 内部是 *mut c_void，不实现 Send —— 转成 isize 传过去，
    // 线程里再转回来。句柄本身跨线程使用是安全的（窗口句柄是进程级的）。
    let raw = box_hwnd.0 as isize;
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
        let box_hwnd = HWND(raw as *mut std::ffi::c_void);
        let hits = esearch_run_query(box_hwnd, &query);
        if let Some(tx) = tx {
            let _ = tx.send(hits);
        }
    });
    if let Err(e) = spawned {
        ESEARCH_BUSY.store(false, Ordering::SeqCst);
        crate::hooklog::push(format!("  ✗ 起查询线程失败（BUSY 已复位）: {e}"));
    }
}

/// 收后台查询的结果。主循环每轮调一次（非阻塞）。
pub(crate) fn esearch_drain_results() {
    let Some(rx) = ESEARCH_RESULT_RX.get() else {
        return;
    };
    // 🔴 先把所有结果取出来，**释放通道锁**再处理。
    //
    //    `esearch_push_results` 内部要拿 SESSION + HITS 两把锁，还会做跨进程
    //    `post_results`（WM_COPYDATA，同步阻塞到命令框返回）。
    //    持着通道锁做这些事 = 三把锁嵌套 + 一段跨进程等待，
    //    与其它路径的锁顺序稍有出入就是死锁。
    let mut batches = Vec::new();
    {
        let Ok(rx) = rx.lock() else {
            return;
        };
        while let Ok(hits) = rx.try_recv() {
            batches.push(hits);
        }
    }

    // 🔴 插件认领期间，**在飞的内置查询结果一律丢弃**（2026-12-05 审查发现）：
    //   场景是「上一轮查询还在跑（桥 12ms / es.exe 130ms / 超时 3.5s）时
    //   用户打了前缀触发插件认领」。旧结果晚到后如果照常 set_results + push，
    //   就会把插件候选整个覆盖掉 —— 用户看到刚打出来的候选凭空消失。
    //
    //   认领标志在每轮 esearch_poll 开头由 fire_query_callback 重新判定，
    //   所以这里读到 true 就说明「当前这一轮归插件所有」。
    if SUGGEST_CLAIMED.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }

    // 🔴 只推**最后一批**（2026-12-05 卡顿）：
    //   快速打字时通道里可能积压多批（每批都要 clone 全部 hits + 编码 KFR3
    //   + 跨进程 WM_COPYDATA）。中间态没有意义 —— 检索词早就变了。
    let Some(hits) = batches.into_iter().next_back() else {
        return;
    };
    let n = hits.len();
    if let Ok(mut h) = ESEARCH_HITS.lock() {
        *h = hits;
    }
    if let Ok(mut g) = ESEARCH_SESSION.lock() {
        if let Some(s) = g.as_mut() {
            s.set_results(n);
        }
    }

    // 🔴 推送退避：命令框忙时（0x40C 桥同步等 Everything）post_results
    //   会吃满 50ms 超时，而本函数**每轮主循环都调**（不门控）——
    //   主循环是全机键盘钩子的宿主，连续 50ms 阻塞就是打字卡顿。
    //   超时后拉长下次推送间隔，成功立刻恢复。
    if !push_backoff::allow() {
        return;
    }
    if esearch_push_results() {
        push_backoff::on_success();
    } else {
        push_backoff::on_timeout();
    }
}

/// 确保 Everything 在运行（未运行就拉起）。
///
/// # 为什么引擎必须自己兜住（2026-12-05 实测定位）
///
/// 原本由 `everything_search` 插件的 `on_query` 调 `kf.everything.ensure_running`
/// 拉起，但那个 `on_query` 在 2026-12-05 被移除（理由：注册它会拖慢每次按键）。
/// **副作用是搜索模式不再拉起 Everything** —— Everything 一退出就永久空白，
/// 而且每次查询都要白等 `connect()` 的 5 轮重试（500ms），表现为打字卡顿。
///
/// `ChannelInfo::everything_exe` 与 `kf_core::esearch::launch_everything`
/// 一直都在，只是标着 `#[allow(dead_code)]` 没接线。这里接上。
///
/// 冷却 3 秒：Everything 启动需要时间，期间不重复拉。
fn ensure_everything_running() {
    static LAST_TRY: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

    // 🔴 不能用 `let Ok(..) else { return }`：本函数跑在**后台线程**
    //   （EnterSearch 的 spawn + 查询线程），后台线程 panic 不杀进程，
    //   但会让锁 poison ⇒ 此后每次都 return ⇒ Everything 一退出就永久空白，
    //   且无任何日志。poison 时拿回内部值继续跑（冷却逻辑本身无副作用）。
    let mut last = LAST_TRY.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(t) = *last {
        if t.elapsed() < std::time::Duration::from_secs(3) {
            return;
        }
    }
    *last = Some(std::time::Instant::now());

    if kf_core::esearch::is_everything_running() {
        return;
    }
    let Some(ch) = crate::pluginhost::esearch_channel() else {
        return;
    };
    let Some(exe) = ch.everything_exe.as_ref() else {
        return;
    };
    let started = kf_core::esearch::launch_everything(&exe.to_string_lossy());
    crate::hooklog::push(format!(
        "  · Everything 未运行，{}（{}）",
        if started { "已拉起" } else { "拉起失败" },
        exe.display()
    ));
}

/// 执行一次查询：先试 0x40C 桥，失败回落 `es.exe`。
pub(crate) fn esearch_run_query(box_hwnd: HWND, query: &str) -> Vec<crate::searchbridge::Hit> {
    // 空检索词不查（Everything 会返回全盘，没意义）。
    if query.trim().is_empty() {
        return Vec::new();
    }

    // 🔴 查询前确保 Everything 在跑（后台线程里，不阻塞主循环）。
    ensure_everything_running();

    // 🔴 ESE-05 / ESE-06（2026-11-29 审计）：两条通道都要带上 GUI 的排序设置。
    //
    // 不带时两条通道都按「名称升序」返回，而 Everything GUI 默认
    // 「最近修改降序」。配合条数截断，两组前 N 条完全不同 ——
    // 这正是 2026-09-25 的报障：「命令框结果与 Everything GUI 不一致」。
    //
    // 排序只在**进程启动时**读一次 ini（108KB，实测 1.44ms/次）。
    // 用户中途在 GUI 里改排序不会立即生效，重启引擎后生效 ——
    // 这比「每击键读一次 108KB」划算得多，也与 AHK 的缓存口径一致
    // （AHK 按 `路径|mtime|size` 失效，等价于「文件变了才重读」）。
    let sort_cfg = crate::pluginhost::esearch_channel().map(|ch| {
        // `everything_exe` 是 `Option<PathBuf>`；转成字符串是因为
        // `find_everything_ini` 要的是「exe 路径」这个语义，而不是 Path。
        let exe_str = ch
            .everything_exe
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let ini = kf_core::essort::find_everything_ini(&exe_str);
        let text = ini
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .unwrap_or_default();
        (
            kf_core::essort::es_sort_from_ini(&text),
            kf_core::essort::ipc_sort_from_ini(&text).unwrap_or_default(),
        )
    });
    let (es_sort, ipc_sort) = sort_cfg.unwrap_or((None, Default::default()));

    // 通道 1：0x40C 桥（~12ms，命令框内嵌 Everything 客户端）
    let payload = crate::searchbridge::encode_query(
        query,
        kf_core::esession::MAX_RESULTS,
        ipc_sort.property,
        ipc_sort.descending,
        // 路径匹配：Everything 的 MATCH_PATH 标志。开启后检索词也命中**目录名**，
        // 实测 `hexora` 36 → 13853 条（385×）。代价是结果量暴涨，靠 ranking 排序收拢。
        true,
    );
    // 🔴 桥失败要**记下原因**再回落 —— 它是首选通道，静默吞掉会让
    //    「搜索没结果」完全无从排查（SND_NODEFAULT 那类静默失败我们已经踩过）。
    let bridge_err = match crate::searchbridge::query(box_hwnd, 0, &payload) {
        Ok(hits) => {
            esearch_debug(&format!("桥 {} 条", hits.len()));
            return hits;
        }
        Err(e) => e,
    };
    esearch_debug(&format!("桥失败（{bridge_err}），回落 es.exe"));

    // 通道 2：es.exe 子进程（~130ms）
    let Some(ch) = crate::pluginhost::esearch_channel() else {
        esearch_debug("通道信息未初始化");
        return Vec::new();
    };
    let Some(es) = ch.es_exe.as_ref() else {
        esearch_debug(&format!(
            "Everything 搜索不可用：桥失败（{bridge_err}）且找不到 es.exe"
        ));
        return Vec::new();
    };
    match kf_core::esearch::query_es_sorted(es, query, kf_core::esession::MAX_RESULTS, es_sort) {
        Ok(rows) => {
            esearch_debug(&format!("es.exe {} 条", rows.len()));
            let mut hits: Vec<crate::searchbridge::Hit> = rows
                .into_iter()
                .map(|(name, path, is_folder)| crate::searchbridge::Hit {
                    name,
                    path,
                    is_folder,
                })
                .collect();
            // 🔴 回落通道必须自己沉底噪声（2026-12-05 审查发现）：
            //   排序是显示层职责，命令框只对 0x40C 桥的结果做完整打分；
            //   es.exe 的结果由引擎转成 Hit 后直接推给命令框，
            //   命令框拿到的是**已定序**的 Item，不会再排 ——
            //   于是这条通道里噪声惩罚完全失效，前排全是构建产物。
            //
            //   这里只做「噪声整体沉底」（稳定排序，噪声之间保持 es.exe 的原序），
            //   不复刻 command-input 的完整打分（exact/prefix/substr/深度）——
            //   那是显示层的口径，两端各自带测试，改动时同步。
            hits.sort_by_key(|h| kf_core::noise::is_noise_hit(&h.path, &h.name));
            hits
        }
        // 🔴 ESE-08 + ESE-18（2026-11-29 审计）：失败要**让用户看见**。
        //
        // 旧实现只 `esearch_debug`，而那是 `println!` —— 引擎是 GUI 子系统，
        // 没有控制台，输出不落任何文件。用户看到的是「搜索框里什么都没有」，
        // 无从判断是没匹配到、还是 Everything 没装、还是根本没跑。
        //
        // 现在按 `EsError` 取对应文案，作为一条结果行推给命令框
        // （AHK `EverythingResults.ahk:70-72` 的 `ShowHint`：单行、副标题空）。
        Err(e) => {
            esearch_debug(&format!("es.exe 查询失败: {e:?} (code={})", e.code()));
            esearch_push_hint(kf_core::esmessages::text(
                e.message_key(),
                ui_language_is_chinese(),
            ));

            /// 界面语言是否为中文（简体/繁体都算）。
            ///
            /// # 为什么不用 `kf_core::translation::Translation`
            ///
            /// 那个类型需要调用方传入 lang_id 字符串，而**引擎目前没有任何地方
            /// 取过系统语言**（`grep Translation` 在 `kf-engine/src` 零命中）。
            /// 为一个提示文案去建整套 Translation 单例不划算。
            ///
            /// # 判定规则
            ///
            /// 取 `GetUserDefaultUILanguage` 的低 10 位（`PRIMARYLANGID`），
            /// 等于 `LANG_CHINESE`（0x04）即为中文 —— 简繁都是 0x04，只差 Sublang。
            ///
            /// 与 AHK 插件侧的 `EverythingHost.IsChinese()` 语义一致（它最终也走
            /// 系统 UI 语言），所以两个版本在同一台机器上会选同一种语言。
            ///
            /// # 失败时返回 `false`
            ///
            /// 取不到语言就按英文处理。AHK `EverythingMessages._Init` 在判定失败时
            /// 也是 `this.En := false`（回落中文），但那是插件侧的取舍；引擎侧
            /// 的提示是给开发者看的错误信息，英文更通用。
            #[cfg(windows)]
            fn ui_language_is_chinese() -> bool {
                use windows::Win32::Globalization::GetUserDefaultUILanguage;
                /// `LANG_CHINESE`（`winnt.h` 的宏，`windows` crate 未导出常量）。
                const LANG_CHINESE_ID: u16 = 0x04;
                /// `PRIMARYLANGID` 掩码（`winnt.h`）。
                const PRIMARY_MASK: u16 = 0x3FF;
                // SAFETY: 无参。返回值低 10 位是 PRIMARYLANGID。
                let lang = unsafe { GetUserDefaultUILanguage() };
                (lang & PRIMARY_MASK) == LANG_CHINESE_ID
            }

            #[cfg(not(windows))]
            fn ui_language_is_chinese() -> bool {
                false
            }
            Vec::new()
        }
    }
}

/// 把当前结果推给命令框（0x004A WM_COPYDATA，KFR3 载荷）。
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
    let payload = crate::searchbridge::hits_to_payload(&hits, sel);
    if let Err(e) = crate::commandbox::post_results(&payload) {
        crate::hooklog::push(format!("  ✗ 推送搜索结果失败: {e}"));
        return false;
    }
    true
}

/// 把一条提示推给命令框（ESE-18）。
///
/// 对应 AHK `EverythingResults.ahk:70-72` 的 `ShowHint`：
///
/// ```ahk
/// ShowHint(text) {
///   this.Update([Map("title", text, "subtitle", "")])
/// }
/// ```
///
/// 也就是**一条普通结果行**，标题是文案、副标题空。不是弹窗、不是状态栏 ——
/// 用户在结果列表里直接看到「Everything 未运行」这类说明。
///
/// # 为什么不复用 `esearch_push_results`
///
/// 那个函数从 `ESEARCH_HITS` 读命中列表。提示不是命中，塞进那个全局
/// 会让后续的「打开选中项」误以为有一条真结果可选。
pub(crate) fn esearch_push_hint(text: &str) {
    let hit = crate::searchbridge::Hit {
        name: text.to_string(),
        path: String::new(),
        is_folder: false,
    };
    let payload = crate::searchbridge::hits_to_payload(std::slice::from_ref(&hit), 0);
    if let Err(e) = crate::commandbox::post_results(&payload) {
        // 🔴 不能用 println!：引擎是 GUI 子系统，没有控制台，输出不落任何文件。
        //   Everything 未运行时每次查询都走这条路径 —— 静默等于没日志。
        crate::hooklog::push(format!("  ✗ 推送提示失败: {e}"));
    }
}

/// 采集搜索种子并注入命令框（ESE-02）。**在后台线程调用**。
///
/// 对应 AHK `EverythingSession.ahk:275-309` 的 `_SeedFromSelectionAsync`。
///
/// # 步骤（与 AHK 逐条对齐）
///
/// | AHK | 这里 |
/// |---|---|
/// | `if BoxGetText() != "" return`（`:279`） | 框内已有文本就放弃 —— 抢前台按 ^C 会打断输入 |
/// | `this.capturing := true`（`:281`） | `set_capturing(true)`，采集期吞键 |
/// | `GetSelection(true)`（`:285`） | `selection_platform::get_selection()` |
/// | `_FirstBaseName` / 原样（`:286`） | `esearch::seed_from_selection` |
/// | `this.capturing := false`（`:291`） | 采集一结束就放行 |
/// | `BoxSendText(seed)`（`:297`） | `commandbox::box_send_text` |
/// | `BoxActivateForSearch()`（`:308`） | 焦点还给命令框 |
///
/// # 🔴 捕获锁为什么必须有（ESE-03）
///
/// 取选中要发 Ctrl+C。那一击的 `c` 若被当成普通字符，会同时：
/// ① 进入检索词（污染）② 触发缩写逻辑。AHK 为此专门加了 `capturing` 锁
/// （`:144` 定义，`:167-168`/`:218-219` 吞键）。
///
/// Rust 侧 `esession::set_capturing` 早就实现（`esession.rs:175`），
/// 但 `grep set_capturing` 在 `kf-engine/src` 零命中 —— 死代码。这里接上。
pub(crate) fn seed_from_selection() {
    // ① 框内已有文本 ⇒ 放弃（AHK `:279`）。
    //
    // 判据用命令框的真实文本而不是本地状态：用户可能在采集开始前就打了字。
    let Some(box_hwnd) = crate::commandbox::find_command_box() else {
        return;
    };
    if !crate::commandbox::read_box_text(box_hwnd).is_empty() {
        crate::hooklog::push("  · ESE-02: 框内已有文本，跳过种子采集".to_string());
        return;
    }

    // ② 加捕获锁：采集期间的按键全部吞掉（含 Ctrl+C 那一击的 c）。
    set_capturing(true);

    // ③ 取选中内容。
    let seed = match kf_core::selection_platform::get_selection() {
        Ok(outcome) => kf_core::esearch::seed_from_selection(
            outcome.selection.kind,
            &outcome.selection.content,
        ),
        Err(e) => {
            crate::hooklog::push(format!("  · ESE-02: 取选中失败 {e:?}"));
            String::new()
        }
    };

    // ④ 采集结束立刻放行 —— 用户此刻若已打字，首查要能跑（AHK `:291`）。
    set_capturing(false);

    if seed.is_empty() {
        return;
    }

    // ⑤ 注入。再确认一次框内为空（采集期间用户可能打了字）。
    let Some(box_hwnd) = crate::commandbox::find_command_box() else {
        return;
    };
    if !crate::commandbox::read_box_text(box_hwnd).is_empty() {
        crate::hooklog::push("  · ESE-02: 采集期间用户已输入，放弃注入".to_string());
        return;
    }

    crate::hooklog::push(format!("  · ESE-02: 注入种子 [{seed}]"));
    if let Err(e) = crate::commandbox::box_send_text(&seed) {
        crate::hooklog::push(format!("  ✗ ESE-02: 注入失败 {e}"));
        return;
    }

    // ⑥ 焦点还给命令框（AHK `:308`）—— 不还的话后续字符全漏进原窗口。
    let _ = crate::commandbox::activate_search_sync();
}

/// 设置捕获锁（吞键）。
///
/// 单独抽出来是为了让调用点读起来是「语义」而不是「操作 Mutex」。
fn set_capturing(on: bool) {
    if let Ok(mut g) = ESEARCH_SESSION.lock() {
        if let Some(s) = g.as_mut() {
            s.set_capturing(on);
        }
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
            let _ = crate::commandbox::post(crate::commandbox::APP_RESULTS_SELECT, sel, 0);
            // 🔴 在**所有锁释放之后**才派发给插件：回调会进 Lua，
            //    Lua 可能再调 kf.everything.query（拿 SESSION/HITS）⇒ 持锁就是死锁。
            esearch_dispatch_select(sel);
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
                    crate::hooklog::push("  · ESE-14: IME 组合中，回车交给输入法上屏".to_string());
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
            println!("  · Everything 搜索取消（Esc）");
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
    if let Some(action) = crate::luahost::take_suggest_action(sel) {
        use crate::luahost::SuggestAction;
        let ok = match action {
            SuggestAction::Copy(text) => {
                let r = crate::winexec::write_clipboard_text(&text);
                crate::hooklog::push(if r {
                    format!("  · 插件动作：已复制 [{text}]")
                } else {
                    format!("  ! 插件动作：复制失败（剪贴板被占用？）[{text}]")
                });
                r
            }
            SuggestAction::Open { target, args } => {
                // 用 ShellExecuteW 打开：URL → 浏览器，路径 → 关联程序。
                // 与 `kf.run.program` 同一条通道（`winexec::shell_execute`，
                // 见 winexec.rs:660 的文档「支持 .lnk / 文件夹 / 网址 / exe」）。
                //
                // `args` 走 lpParameters —— 进程结束插件靠它传 `/IM xxx /F`。
                let r = match crate::winexec::shell_execute(&target, args.as_deref()) {
                    Ok(()) => true,
                    Err(e) => {
                        crate::hooklog::push(format!("    · 打开失败: {e}"));
                        false
                    }
                };
                crate::hooklog::push(if r {
                    format!("  · 插件动作：已打开 [{target}]")
                } else {
                    format!("  ! 插件动作：打开失败 [{target}]")
                });
                r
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
            .map(|x| (x.path.clone(), x.is_folder))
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

    // 🔴 ESE-10 第四道闸：路径校验（AHK `EverythingSession.ahk:401-404`）。
    //
    // ```ahk
    // if (path = "" || (!FileExist(path) && !DirExist(path))) {
    //   EverythingResults.ShowHint(EverythingMessages.T("err_item_missing"))
    //   return false
    // }
    // ```
    //
    // 这是四道闸里最要紧的一道：**空路径绝不能传给 explorer**。
    // `explorer.exe ""` 会打开默认「文档」目录 —— 那正是「成批弹出同标题窗口」
    // 的直接来源（每次连击都开一个）。
    //
    // 失败时**不结束会话**：让用户看到提示后还能改检索词或选别的项。
    let p = std::path::Path::new(&path);
    if path.trim().is_empty() || !p.exists() {
        crate::hooklog::push(format!("  ! 打开被拒：路径不存在 [{path}]"));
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
        crate::hooklog::push(format!("  ✗ 打开失败 [{path}]: {e}"));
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
pub(crate) static ESEARCH_RESULT_TX: std::sync::OnceLock<
    std::sync::mpsc::Sender<Vec<crate::searchbridge::Hit>>,
> = std::sync::OnceLock::new();
/// `Receiver` 不是 `Sync`，不能直接放 static —— 包一层 `Mutex`。
///
/// 主循环是唯一消费者，锁竞争为零。
pub(crate) static ESEARCH_RESULT_RX: std::sync::OnceLock<
    std::sync::Mutex<std::sync::mpsc::Receiver<Vec<crate::searchbridge::Hit>>>,
> = std::sync::OnceLock::new();

/// 是否有查询在飞。防止快速打字时排一队 `es.exe` 子进程。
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
