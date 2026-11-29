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
pub(crate) static ESEARCH_ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 「下一次按键时要抢前台」—— 给钩子回调用的**一次性**标志。
///
/// 🔴 `SetForegroundWindow` 有前台锁：只有当前前台进程调用才生效。
///    主循环发 0x404 时锁已失效（实测：命令框可见但没焦点，字符落到别处）。
///    必须趁钩子回调那一刻（刚收到用户按键）发。
pub(crate) static ESEARCH_NEEDS_FOCUS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 当前搜索结果（供 ↑↓ 导航与回车打开）。
pub(crate) static ESEARCH_HITS: std::sync::Mutex<Vec<crate::searchbridge::Hit>> = std::sync::Mutex::new(Vec::new());

/// 会话开始时调用：建/复位会话。
pub(crate) fn esearch_begin() {
    let Some(ch) = crate::pluginhost::esearch_channel() else {
        return;
    };
    let mut s = kf_core::esession::Session::with_trigger(ch.trigger);
    s.begin();
    if let Ok(mut g) = ESEARCH_SESSION.lock() {
        *g = Some(s);
    }
}

/// 会话结束时调用。
pub(crate) fn esearch_end() {
    ESEARCH_ACTIVE.store(false, std::sync::atomic::Ordering::SeqCst);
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
    let _ = crate::commandbox::post(crate::commandbox::APP_RESULTS_CLEAR, 0, 0);
    let _ = crate::commandbox::post(crate::commandbox::APP_BADGE_HIDE, 0, 0);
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
            // 进搜索模式：激活命令框（摘 NOACTIVATE、自取前台焦点）、置徽标。
            let _ = crate::commandbox::post(crate::commandbox::APP_BADGE_SHOW, 0, 0);
            // 🔴 不在这里调 `activate_search()` —— 前台锁已失效，调用静默失败。
            //    置标志，让**钩子回调**在下一次按键时发（那时本进程是前台）。
            ESEARCH_NEEDS_FOCUS.store(true, std::sync::atomic::Ordering::SeqCst);
            // 同步给钩子：从这一刻起放行物理键，让命令框自己收字符。
            ESEARCH_ACTIVE.store(true, std::sync::atomic::Ordering::SeqCst);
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

/// 轮询命令框文本，检索词变了就重查。
///
/// 对应 AHK 的 `_SyncQuery`（`EverythingSession.ahk:460`，40ms 一次）。
/// 不轮询的话用户打字后列表不更新。
pub(crate) fn esearch_poll(box_hwnd: HWND) {
    // 🔴 先读文本，**不持锁**。
    //
    //    `read_box_text` 是跨进程 `SendMessageW`（WM_GETTEXT），命令框忙时要等。
    //    持锁读会把锁占住几百毫秒 —— 而 `esearch_drain_results` 与
    //    `handle_esearch_key` 都要拿同一把锁，等于把主循环也堵住。
    //    读文本不需要会话状态，先做完再进锁。
    let text = crate::commandbox::read_box_text(box_hwnd);

    let Ok(mut g) = ESEARCH_SESSION.lock() else {
        return;
    };
    let Some(s) = g.as_mut() else {
        return;
    };
    if !s.is_active() {
        return;
    }
    let Some(intent) = s.on_query_synced(&text) else {
        return;
    };
    if intent != kf_core::esession::Intent::Refresh {
        return;
    }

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
    std::thread::spawn(move || {
        // RAII：panic 时也复位 BUSY，否则搜索永久失效（见 BusyGuard 的注释）。
        let _guard = BusyGuard;
        let box_hwnd = HWND(raw as *mut std::ffi::c_void);
        let hits = esearch_run_query(box_hwnd, &query);
        if let Some(tx) = tx {
            let _ = tx.send(hits);
        }
    });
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

    for hits in batches {
        let n = hits.len();
        if let Ok(mut h) = ESEARCH_HITS.lock() {
            *h = hits;
        }
        if let Ok(mut g) = ESEARCH_SESSION.lock() {
            if let Some(s) = g.as_mut() {
                s.set_results(n);
            }
        }
        esearch_push_results();
    }
}

/// 执行一次查询：先试 0x40C 桥，失败回落 `es.exe`。
pub(crate) fn esearch_run_query(box_hwnd: HWND, query: &str) -> Vec<crate::searchbridge::Hit> {
    // 空检索词不查（Everything 会返回全盘，没意义）。
    if query.trim().is_empty() {
        return Vec::new();
    }

    // 通道 1：0x40C 桥（~12ms，命令框内嵌 Everything 客户端）
    let payload = crate::searchbridge::encode_query(query, kf_core::esession::MAX_RESULTS, 0, false);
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
    match kf_core::esearch::query_es(es, query, kf_core::esession::MAX_RESULTS) {
        Ok(rows) => {
            esearch_debug(&format!("es.exe {} 条", rows.len()));
            rows.into_iter()
                .map(|(name, path, is_folder)| crate::searchbridge::Hit {
                    name,
                    path,
                    is_folder,
                })
                .collect()
        }
        Err(e) => {
            esearch_debug(&format!("es.exe 查询失败: {e}"));
            Vec::new()
        }
    }
}

/// 把当前结果推给命令框（0x004A WM_COPYDATA，KFR3 载荷）。
pub(crate) fn esearch_push_results() {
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
        println!("  ✗ 推送搜索结果失败: {e}");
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
            esearch_push_results();
            // 高亮同步给命令框（0x407）。
            let sel = ESEARCH_SESSION
                .lock()
                .ok()
                .and_then(|g| g.as_ref().map(|s| s.selected()))
                .unwrap_or(0);
            let _ = crate::commandbox::post(crate::commandbox::APP_RESULTS_SELECT, sel, 0);
            true
        }
        kf_core::esession::Intent::OpenSelected => {
            esearch_open_selected();
            true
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
            crate::ABBR_CLOSE_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
            crate::ABBR_BOX_VISIBLE.store(false, std::sync::atomic::Ordering::SeqCst);
            true
        }
        _ => true,
    }
}

/// 打开当前高亮项。
pub(crate) fn esearch_open_selected() {
    let path = {
        let sel = ESEARCH_SESSION
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|s| s.selected()))
            .unwrap_or(0);
        let h = ESEARCH_HITS.lock().ok();
        h.as_ref().and_then(|h| h.get(sel)).map(|x| x.path.clone())
    };
    let Some(path) = path else {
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

    println!("  · 打开 {path}");
    if let Err(e) = crate::winexec::shell_execute_in(&path, None, "") {
        println!("  ✗ 打开失败: {e}");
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
pub(crate) static ESEARCH_RESULT_TX: std::sync::OnceLock<std::sync::mpsc::Sender<Vec<crate::searchbridge::Hit>>> =
    std::sync::OnceLock::new();
/// `Receiver` 不是 `Sync`，不能直接放 static —— 包一层 `Mutex`。
///
/// 主循环是唯一消费者，锁竞争为零。
pub(crate) static ESEARCH_RESULT_RX: std::sync::OnceLock<
    std::sync::Mutex<std::sync::mpsc::Receiver<Vec<crate::searchbridge::Hit>>>,
> = std::sync::OnceLock::new();

/// 是否有查询在飞。防止快速打字时排一队 `es.exe` 子进程。
pub(crate) static ESEARCH_BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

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
