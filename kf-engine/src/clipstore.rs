//! 剪贴板历史的全局句柄（供 Lua 能力层访问）。
//!
//! # 为什么需要这个模块
//!
//! 主循环里的 `ClipStore` 是 `main()` 的**局部变量**（见 `main.rs` 的
//! `let mut clip_store = ...`）。Lua 插件通过 `kf.clipboard.*` 要读写同一份
//! 历史，但拿不到那个局部变量。
//!
//! # 为什么可以安全共享
//!
//! `luahost` 的 Lua 运行时是 `Rc<RefCell<LuaHost>>`，**只在主循环线程**执行
//! （`luahost.rs:2734` 的注释明确写了「这条调用跑在主循环里，无 thread::spawn」）。
//! 因此「主循环写 store」与「Lua 回调读写 store」不会并发。
//!
//! 即便如此仍然用 `Mutex` 而不是 `RefCell`：`--clip-show` 是**独立进程**，
//! 它有自己的 store；用 `Mutex` 能让「误在别的线程调用」时至少不会 UB，
//! 只是串行化。
//!
//! # 生命周期
//!
//! - `install()` 在引擎启动、store 打开成功后调用一次；
//! - 引擎退出时不清理（进程结束即释放）；
//! - 没 install 时所有访问返回 `None`，Lua 侧得到空结果而不是 panic。
//!
//! 这是**有意的**：`--clip-show` / `--clip-test` 这些子命令不装钩子、
//! 不走主循环，它们不该触发能力层的读写。

use std::sync::Mutex;

use kf_core::clipboard_history::store::ClipStore;

/// 全局 store 句柄。
///
/// `None` = 未安装（子命令进程 / store 打开失败）。
static STORE: Mutex<Option<ClipStore>> = Mutex::new(None);

/// 安装全局 store（引擎启动时调用一次）。
///
/// 重复调用会**替换**旧值：热重载或测试里重新安装是合理场景。
pub fn install(store: ClipStore) {
    if let Ok(mut g) = STORE.lock() {
        *g = Some(store);
    }
}

/// 记录开关：`false` = 暂停收录新内容（历史仍可读）。
///
/// # 为什么需要它
///
/// 「插件化」的判定标准不是「界面由插件画」，而是**禁用插件后功能真的消失**。
/// 如果引擎无条件记录，禁用插件后历史仍在增长 —— 那只是换了个 UI，
/// 不是插件化。
///
/// 由能力调用方（旧 `clipboard` 插件）在加载时开启；该插件已于 2026-12-12 移除，
/// 引擎侧默认 `false`（fail-closed：没有调用方就不记录）。
static RECORDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 开启/关闭收录。插件加载时开启。
#[allow(dead_code)] // Lua 运行时已移除；保留给后续接入
pub fn set_recording(on: bool) {
    RECORDING.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// 当前是否在收录。
pub fn is_recording() -> bool {
    RECORDING.load(std::sync::atomic::Ordering::Relaxed)
}

/// 是否已安装（诊断/测试用）。
/// 是否已装好 store。
///
/// 供启动自检与诊断用（`--lua-run` 与主循环都会先 install）。
/// 生产路径不需要它，但没有它就无法区分「store 没装」与「store 装了但为空」，
/// 这两种情况的日志应当不同。
#[allow(dead_code)] // Lua 运行时已移除；保留给后续接入
pub fn is_installed() -> bool {
    STORE.lock().map(|g| g.is_some()).unwrap_or(false)
}

/// 只读访问。
///
/// # 为什么用闭包而不是返回锁
///
/// 返回 `MutexGuard` 会把锁的生命周期交给调用方，很容易在持有锁时
/// 调用 Lua（Lua 里又调回这里）造成自死锁。闭包把临界区限制在内部。
pub fn with<R>(f: impl FnOnce(&ClipStore) -> R) -> Option<R> {
    let g = STORE.lock().ok()?;
    g.as_ref().map(f)
}

/// 可变访问（写入、删除、置顶）。
///
/// 与 `with` 同理：临界区必须短，**不要在闭包里调用 Lua**。
pub fn with_mut<R>(f: impl FnOnce(&mut ClipStore) -> R) -> Option<R> {
    let mut g = STORE.lock().ok()?;
    g.as_mut().map(f)
}

/// 卸载（测试用：让用例之间互不影响）。
#[cfg(test)]
pub fn uninstall() {
    if let Ok(mut g) = STORE.lock() {
        *g = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 串行化：这些用例都动全局静态。
    static SERIAL: Mutex<()> = Mutex::new(());

    fn temp_store() -> ClipStore {
        let dir = std::env::temp_dir().join(format!(
            "kf-clipstore-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        ClipStore::open(&dir).expect("open temp store")
    }

    /// 守护：未安装时所有访问都返回 None，不 panic。
    ///
    /// 这是 `--clip-show` 子命令的保障：它不装钩子，能力层不该炸。
    #[test]
    fn uninstalled_returns_none() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        uninstall();
        assert!(!is_installed());
        assert!(with(|_| 1).is_none());
        assert!(with_mut(|_| 1).is_none());
    }

    /// 守护：安装后能读到同一个 store 的内容。
    #[test]
    fn install_then_read() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut s = temp_store();
        s.upsert("hello", 1000).expect("upsert");
        install(s);

        assert!(is_installed());
        let len = with(|s| s.len()).expect("installed");
        assert_eq!(len, 1);
        let text = with(|s| s.items()[0].text.clone()).expect("installed");
        assert_eq!(text, "hello");

        uninstall();
    }

    /// 守护：重复安装是替换，不是叠加。
    #[test]
    fn reinstall_replaces() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut a = temp_store();
        a.upsert("aaa", 1000).expect("upsert a");
        install(a);

        let mut b = temp_store();
        b.upsert("bbb", 2000).expect("upsert b");
        install(b);

        let text = with(|s| s.items()[0].text.clone()).expect("installed");
        assert_eq!(text, "bbb", "重新安装必须替换旧 store");

        uninstall();
    }
}
