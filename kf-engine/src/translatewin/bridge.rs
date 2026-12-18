//! 翻译窗口的跨线程桥：窗口注册表 + 重译请求队列 + 结果回填。
//!
//! # 为什么需要它
//!
//! 插件路径（`kf.ui.translate`）的重新翻译必须回到**主循环**里调 Lua 回调，
//! 而窗口活在**自己的线程**里。两边不能直接互相调用（Lua 状态不是 Send），
//! 所以拆成三段：
//!
//! 1. 窗口线程：用户按回车 → [`request`] 把「窗口编号 + 新原文」放进队列；
//! 2. 主循环：每轮 [`take_requests`] 取走 → 找到 Lua 回调并调用；
//! 3. Lua 侧翻译完 → `kf.ui.translate_update(编号, 译文)` → [`deliver`]
//!    写回窗口的 pending 槽并 `PostMessage` 唤醒窗口线程。
//!
//! 语义与 `pluginchan` 一致：**`request` 成功只代表已排队**，不代表翻译会发生。
//!
//! # 与原生路径的关系
//!
//! 原生选中动作给的是**同步**回调（`Retranslate`），不经过这里 ——
//! 窗口自己起后台线程调它、拿结果、写 pending。两条路共用同一个 pending 槽
//! 与同一个 `WM_RETRANSLATED` 消息，所以窗口侧的处理代码只有一份。

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use kf_win::api::PostMessageW;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::WM_APP;

/// 译文回填完成：窗口线程收到后从 pending 槽取结果。
///
/// 定义在这里而不是 `mod.rs`：回填方（主线程的 `kf.ui.translate_update`）
/// 与接收方（窗口线程）都要用它，必须是同一份常量。
pub const WM_RETRANSLATED: u32 = WM_APP + 1;

/// 一个已注册窗口的回填入口。
#[derive(Clone)]
pub struct WinHandle {
    /// 窗口句柄（`HWND.0 as isize`）。
    pub hwnd: isize,
    /// 与 `Ui::pending` 是同一个 `Arc` —— 这里写、窗口线程读。
    pub pending: Arc<Mutex<Option<Result<String, String>>>>,
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static WINDOWS: OnceLock<Mutex<BTreeMap<u64, WinHandle>>> = OnceLock::new();
static REQUESTS: OnceLock<Mutex<Vec<(u64, String)>>> = OnceLock::new();

fn windows() -> &'static Mutex<BTreeMap<u64, WinHandle>> {
    WINDOWS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn requests() -> &'static Mutex<Vec<(u64, String)>> {
    REQUESTS.get_or_init(|| Mutex::new(Vec::new()))
}

/// 注册一个窗口，返回它的编号（> 0，进程内唯一且递增）。
///
/// 🔴 句柄分两步给：这里先拿编号（调用方要立刻把它返回给 Lua），
/// 窗口在**自己的线程**里创建好之后再用 [`set_hwnd`] 补上。
pub fn register(pending: Arc<Mutex<Option<Result<String, String>>>>) -> u64 {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    windows()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id, WinHandle { hwnd: 0, pending });
    id
}

/// 窗口线程创建好窗口后补上句柄。
pub fn set_hwnd(id: u64, hwnd: isize) {
    if let Some(h) = windows()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_mut(&id)
    {
        h.hwnd = hwnd;
    }
}

/// 注销窗口（`WM_DESTROY` 里调用）。之后的 `request` / `deliver` 都会失败。
pub fn unregister(id: u64) {
    windows()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&id);
}

/// 窗口是否仍然存活。
///
/// 主循环用它决定「这条重译请求还要不要发给 Lua」——
/// 窗口已经关了还去调回调，只会白跑一次 HTTP。
pub fn is_alive(id: u64) -> bool {
    windows()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&id)
}

/// 窗口线程：提交一次重译请求。窗口已注销时返回 false。
pub fn request(id: u64, text: &str) -> bool {
    if !is_alive(id) {
        return false;
    }
    requests()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((id, text.to_string()));
    true
}

/// 主循环：取走全部排队请求（取完即清空）。
pub fn take_requests() -> Vec<(u64, String)> {
    std::mem::take(&mut *requests().lock().unwrap_or_else(|e| e.into_inner()))
}

/// 回填译文（主线程调用）。返回 false = 窗口已注销。
///
/// `Err` 表示翻译失败，窗口会把错误文本显示在译文区。
///
/// 🔴 `PostMessageW` 是跨线程安全的；窗口已经销毁时它返回失败，这里不处理 ——
///    结果只是留在一个没人读的槽里，随 `Arc` 引用计数归零而释放。
pub fn deliver(id: u64, result: Result<String, String>) -> bool {
    let handle = {
        windows()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .cloned()
    };
    let Some(h) = handle else {
        return false;
    };
    if let Ok(mut slot) = h.pending.lock() {
        *slot = Some(result);
    }
    // 窗口还没创建好（句柄未补上）时只写槽：结果会留到下一次回填被覆盖，
    // 不会发到野句柄上。
    if h.hwnd == 0 {
        return true;
    }
    let target = HWND(h.hwnd as *mut std::ffi::c_void);
    let _ = PostMessageW(Some(target), WM_RETRANSLATED, WPARAM(0), LPARAM(0));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 注册表与队列都是**进程级**静态：测试必须串行，否则互相看到对方的请求。
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn lock() -> std::sync::MutexGuard<'static, ()> {
        TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn register_returns_unique_increasing_ids() {
        let _g = lock();
        let a = register(Arc::new(Mutex::new(None)));
        let b = register(Arc::new(Mutex::new(None)));
        assert!(a > 0 && b > 0);
        assert!(b > a, "编号必须递增");
        unregister(a);
        unregister(b);
    }

    #[test]
    fn deliver_writes_pending_slot() {
        let _g = lock();
        let pending = Arc::new(Mutex::new(None));
        let id = register(Arc::clone(&pending));
        assert!(deliver(id, Ok("译文".to_string())));
        assert_eq!(
            pending.lock().unwrap().clone(),
            Some(Ok("译文".to_string()))
        );
        // 错误也要能回填（窗口显示「翻译失败：…」）
        assert!(deliver(id, Err("boom".to_string())));
        assert_eq!(
            pending.lock().unwrap().clone(),
            Some(Err("boom".to_string()))
        );
        unregister(id);
    }

    /// 句柄分两步给：编号先拿、窗口建好再补。补上之前回填只写槽、不发消息。
    #[test]
    fn deliver_before_hwnd_is_set_only_writes_slot() {
        let _g = lock();
        let pending = Arc::new(Mutex::new(None));
        let id = register(Arc::clone(&pending));
        assert!(
            deliver(id, Ok("早到".to_string())),
            "句柄未补上也要接受回填"
        );
        assert_eq!(
            pending.lock().unwrap().clone(),
            Some(Ok("早到".to_string()))
        );
        set_hwnd(id, 0x1234); // 假句柄：PostMessage 会失败但不能 panic
        assert!(deliver(id, Ok("晚到".to_string())));
        assert_eq!(
            pending.lock().unwrap().clone(),
            Some(Ok("晚到".to_string()))
        );
        unregister(id);
    }

    #[test]
    fn deliver_and_request_fail_after_unregister() {
        let _g = lock();
        let pending = Arc::new(Mutex::new(None));
        let id = register(Arc::clone(&pending));
        unregister(id);
        assert!(!is_alive(id));
        assert!(!deliver(id, Ok("x".to_string())), "窗口没了不能回填");
        assert!(!request(id, "x"), "窗口没了不该再排队");
        assert!(pending.lock().unwrap().is_none(), "槽不能被写");
    }

    #[test]
    fn take_requests_drains_queue() {
        let _g = lock();
        let _ = take_requests(); // 清掉别的测试可能留下的
        let id = register(Arc::new(Mutex::new(None)));
        assert!(request(id, "hello"));
        let got = take_requests();
        assert!(got.contains(&(id, "hello".to_string())), "请求必须被取到");
        assert!(take_requests().is_empty(), "取走之后队列要清空");
        unregister(id);
    }

    /// 并发提交不能丢请求（多窗口同时回车）。
    #[test]
    fn concurrent_requests_are_all_kept() {
        let _g = lock();
        let _ = take_requests();
        let id = register(Arc::new(Mutex::new(None)));
        let handles: Vec<_> = (0..8)
            .map(|i| {
                std::thread::spawn(move || {
                    assert!(request(id, &format!("t{i}")));
                })
            })
            .collect();
        for h in handles {
            h.join().expect("线程不能 panic");
        }
        let got = take_requests();
        assert_eq!(got.len(), 8, "8 条请求一条都不能丢");
        unregister(id);
    }
}
