//! KeyFlux Rust 引擎 —— 阶段 1：**影子记录器**。
//!
//! # 这个程序做什么
//!
//! 1. 加载真实 `config.json`，用 `kf-core` 建热键表
//! 2. 装 `WH_KEYBOARD_LL` 全局低级键盘钩子
//! 3. **只记录，绝不拦截** —— 钩子回调永远返回 `CallNextHookEx`
//! 4. 把「按键 + 热键表判定结果」写入日志，供与 AHK 实际行为比对
//!
//! # 安全保证（阶段 1 的全部意义就在于此）
//!
//! - 回调内**零阻塞**：只推无锁 channel，不查配置、不做 IO、不加锁
//! - 回调**永远** `CallNextHookEx`：即使判定命中也只记录，不吞键
//! - 进程退出即卸载钩子（系统自动回收），不会残留
//!
//! # 用法
//!
//! ```text
//! kf-engine.exe --config <path-to-config.json> [--log <path>]
//! ```
//!
//! 默认 config = 当前目录的 `../data/config.json`。
//!
//! # 已知限制（刻意为之）
//!
//! - 不处理鼠标钩子（`MouseKeymap` 相关本轮不验证）
//! - 不实现窗口条件（`winTitle` / `windowGroupID`）——判定只看 vk + 修饰符
//! - 不执行动作，只报告「会命中哪个动作」

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

mod actionhost;
mod audio;
mod brightness;
mod collecttext;
mod commandbox;
mod dialoginspector;
mod keychar;
mod menusurface;
mod pluginhost;
mod quickswitchoverlay;
mod quickswitchpoll;
mod quickswitchui;
mod regkey;
mod searchbridge;

use windows::Win32::Foundation::HWND;
mod runenv;
mod tipwin;
mod tray;
mod winexec;

use kf_core::actionplan::ActionPlan;
use kf_core::binding::BindingPlan;
use kf_core::config::legacy::LegacyConfig;
use kf_core::eventbus::{EventBus, EventData, EventType};
use kf_core::expr::{EvalError, Host, Value};
use kf_core::gate::Gate;
use kf_core::hotkey::{KeyEvent, LeaderMachine, ModeRegistry, Mods, StackChange};
use kf_core::platform::{FolderResolver, KnownFolder};

#[cfg(windows)]
/// 命令框输入会话的字符事件通道。
///
/// 钩子回调只推 `char`（零阻塞），判定与执行在主循环里做 ——
/// 与 `ACTIONS` 同款理由：回调阻塞会被系统卸载钩子。
static SESSION_CHAR: OnceLock<Sender<char>> = OnceLock::new();

/// 插件动作调用请求 `(plugin_id, action_id)`。
///
/// # 为什么走通道而不是直接调用
///
/// `run_action_by_id` 是自由函数，拿不到主循环里的 `plugin_mgr`。
/// 而 `plugin_mgr` 不能全局化：它含 `Box<dyn FnMut>`，
/// 既不 `Send` 也没有可用的静态生命周期。
///
/// 与 `SESSION_CHAR` 同款做法：动作线程发请求，主循环执行。
///
/// 🔴 为什么发完立即返回 `Ok(())` 而不是等结果：
///    同步等待需要双向通道 + 超时，复杂度远超收益。
///    插件动作失败会经 `record_error` 记日志并发 `plugin_error` 事件，
///    用户看得到，不必让调用方等。
static PLUGIN_CALL: OnceLock<Sender<(String, String)>> = OnceLock::new();

/// 动作线程请求开启缩写会话。
///
/// 🔴 钩子回调与动作线程都不能直接动命令框：前者不能阻塞，后者的
///    `PostMessage` 会被 UIPI 挡（实测 ERROR_ACCESS_DENIED）。
///    统一由主循环执行。
static ABBR_OPEN_REQUESTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 动作线程请求关闭缩写会话。
static ABBR_CLOSE_REQUESTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 命令框当前是否可见（缩写会话进行中）。
///
/// # 为什么需要这个独立标志
///
/// AHK 的 `EnterCapslockAbbr` 是**阻塞**的 —— 它 `Wait()` 等用户输入，
/// 期间那个函数还没返回，所以「会话开着」是天然的状态。
///
/// Rust 版非阻塞：动作只置 `ABBR_OPEN_REQUESTED` 就返回了。于是「会话开着」
/// 没有任何地方记录，主循环无从判断「用户按第二下是要关掉」。
///
/// 用它来对齐 AHK 的语义：
///   - `EnterCapslockAbbr` 打开命令框时置 true
///   - 用户再次按同一个引导键时，主循环看到它为 true → 关闭并清回 false
static ABBR_BOX_VISIBLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 最近一次按键**抬起时的按下时长**（毫秒）。
///
/// # 为什么用原子量而不是队列
///
/// 钩子回调算出时长后要交给主线程的动作执行处。钩子回调里**不能加锁**
/// （`LowLevelHooksTimeout` 会卸载钩子），也不能做跨线程等待，
/// 所以用 `AtomicU64` 单值传递：写一次、读一次，没有顺序依赖问题。
///
/// `u64::MAX` 表示「没有有效时长」（还没收到过 Up，或已被消费）。
///
/// # 为什么要消费（读后置 MAX）
///
/// 时长只属于**紧接着的那一次**动作。不消费的话，上一次按键的时长会漏到
/// 下一次 —— 用户短按一次（0.1s）再长按一次（0.8s），如果长按那次没更新，
/// 就会读到 0.1s 而被当成短按，把已有绑定覆盖掉。
static LAST_HOLD_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(u64::MAX);

mod win_impl {
    use super::*;
    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Console::{SetConsoleCtrlHandler, CTRL_C_EVENT};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::SystemInformation::GetTickCount64;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, PeekMessageW, SetWindowsHookExW, TranslateMessage,
        UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT, MSG, MSLLHOOKSTRUCT, PM_REMOVE,
        WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP,
        WM_MBUTTONDOWN, WM_MBUTTONUP, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
        WM_XBUTTONDOWN,
    };

    /// 🔴 拦截判定器。钩子回调里同步访问，所以必须是全局的。
    ///
    /// 为什么不用 channel：拦截决定必须**当场**做出（返回 1 还是 CallNextHookEx），
    /// 不能「先放行、事后再补」。
    ///
    /// 为什么不用 Mutex：低级钩子回调里加锁 = 可能卡死全系统键盘。
    /// 这里改用「回调线程独占」的约定：GATE 只被钩子回调线程访问。
    /// 主线程只读 `GATE_ACTIVE` 这个原子量。
    static mut GATE: Option<Gate> = None;

    /// 安装钩子的线程 ID。
    ///
    /// # 为什么需要它
    ///
    /// `WH_KEYBOARD_LL` 的回调在**安装钩子的线程**上执行（该线程必须有
    /// 消息泵，`pump_once` 就是）。`GATE` 的独占约定依赖这一点。
    ///
    /// 热重载要在运行期替换 `GATE` —— 那会与回调线程并发访问同一个
    /// `static mut`。如果两者真的同线程，替换是安全的（主循环与回调
    /// 不会同时跑）；如果不是，就是数据竞争。
    ///
    /// 🔴 所以替换前比对线程 ID：不一致就**拒绝重载**。
    ///    宁可不能热重载，也不能 UB。
    static HOOK_THREAD: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

    /// 记录当前线程为钩子线程（安装钩子时调用）。
    pub fn record_hook_thread() {
        use windows::Win32::System::Threading::GetCurrentThreadId;
        // SAFETY: GetCurrentThreadId 无参数、无副作用。
        let tid = unsafe { GetCurrentThreadId() };
        HOOK_THREAD.store(tid, std::sync::atomic::Ordering::SeqCst);
    }

    /// 当前线程是否就是钩子线程。
    ///
    /// 用于热重载的安全断言：只有同线程才能安全替换 `GATE`。
    pub fn on_hook_thread() -> bool {
        use windows::Win32::System::Threading::GetCurrentThreadId;
        let recorded = HOOK_THREAD.load(std::sync::atomic::Ordering::SeqCst);
        if recorded == 0 {
            // 还没装钩子 —— 没有并发访问，安全。
            return true;
        }
        // SAFETY: GetCurrentThreadId 无参数、无副作用。
        unsafe { GetCurrentThreadId() == recorded }
    }

    /// 是否启用拦截。默认 **false** —— 阶段 3 的门禁。
    ///
    /// 必须显式 `--intercept` 才打开；关掉时行为与阶段 1 完全一致（只记录不拦）。
    pub static INTERCEPT: AtomicBool = AtomicBool::new(false);

    /// 看门狗：连续按住 Esc 超过这个时长就强制退出进程，卸载钩子。
    ///
    /// 🔴 这是「键盘被自己的钩子锁死」的唯一逃生通道。
    /// 阈值取 2 秒：正常按 Esc 不会按住这么久，而用户惊慌时第一反应就是狂按 Esc。
    const PANIC_ESC_MS: u64 = 2000;
    static ESC_DOWN_SINCE: AtomicU64 = AtomicU64::new(0);

    /// 待执行动作队列（钩子回调 → 主线程）。
    ///
    /// 回调里**绝不能**执行动作：SendInput/ShellExecute 都可能阻塞，
    /// 而低级钩子回调阻塞会被系统直接卸载钩子（LowLevelHooksTimeout）。
    static ACTIONS: OnceLock<Sender<String>> = OnceLock::new();

    /// 鼠标按下/抬起事件（vk + 是否按下），供长按跟踪用。
    static MOUSE_DOWN: OnceLock<Sender<(u16, Option<String>)>> = OnceLock::new();

    /// 钩子线程 → 主线程的事件。
    #[derive(Debug, Clone, Copy)]
    pub struct RawEvent {
        pub vk: u16,
        pub down: bool,
        /// 系统消息时间戳（毫秒）
        pub time_ms: u64,
    }

    static TX: OnceLock<Sender<RawEvent>> = OnceLock::new();

    /// 退出标志。Ctrl+C 时置 false，主循环据此退出并卸载钩子。
    pub static RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

    /// Ctrl+C 处理器：只置标志，不做清理（清理在主循环退出后做）。
    unsafe extern "system" fn ctrl_handler(_ctrl_type: u32) -> windows::core::BOOL {
        use std::sync::atomic::Ordering;
        RUNNING.store(false, Ordering::SeqCst);
        let _ = CTRL_C_EVENT; // 保留常量导入，说明只处理 Ctrl+C 语义
        windows::core::BOOL(1)
    }

    /// 注册 Ctrl+C 处理器。
    pub fn install_ctrl_handler() {
        unsafe {
            let _ = SetConsoleCtrlHandler(Some(ctrl_handler), true);
        }
    }

    /// 是否仍在运行。
    pub fn running() -> bool {
        RUNNING.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// 低级键盘钩子回调。
    ///
    /// 🔴 三条铁律：
    ///   1. **绝不阻塞** —— 只做一次 channel send（unbounded/无锁）
    ///   2. **绝不吞键** —— 无条件 `CallNextHookEx`
    ///   3. **绝不 panic** —— 任何 `unsafe` 读取都在 ncode>=0 守卫内
    unsafe extern "system" fn kb_proc(ncode: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        unsafe {
            if ncode >= 0 {
                // 🔴 回环防护：Rust 的 SendInput 不会卸载钩子，我们自己发出的键
                //    会被这里收到。不拦就会「注入 → 判定 → 再注入」无限循环。
                if super::winexec::is_injecting() {
                    return CallNextHookEx(None, ncode, wparam, lparam);
                }
                let data = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
                let down = matches!(wparam.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
                let is_up = matches!(wparam.0 as u32, WM_KEYUP | WM_SYSKEYUP);
                if down || is_up {
                    let vk = data.vkCode as u16;
                    let at = data.time as u64;

                    // ── 看门狗：Esc 按住超过阈值 → 直接退出进程（系统自动卸载钩子）
                    //
                    // 🔴 这是「键盘被自己的钩子锁死」的唯一逃生通道。
                    //    用 GetTickCount 而非 KBDLLHOOKSTRUCT.time：后者是事件时间戳，
                    //    在长按重复时会被系统按重复间隔刷新，不能反映「按住多久」。
                    if vk == 0x1B {
                        if down {
                            let now = GetTickCount64();
                            let since = ESC_DOWN_SINCE.load(Ordering::Relaxed);
                            if since == 0 {
                                ESC_DOWN_SINCE.store(now, Ordering::Relaxed);
                            } else if now.saturating_sub(since) >= PANIC_ESC_MS {
                                // 逃生：立刻结束进程，钩子由系统回收
                                std::process::exit(9);
                            }
                        } else {
                            ESC_DOWN_SINCE.store(0, Ordering::Relaxed);
                        }
                    }

                    if let Some(tx) = TX.get() {
                        // send 失败（主线程已退出）也无所谓，忽略即可
                        let _ = tx.send(RawEvent {
                            vk,
                            down,
                            time_ms: at,
                        });
                    }

                    // ── 拦截判定（仅 --intercept 时）
                    if INTERCEPT.load(Ordering::Relaxed) {
                        if let Some(gate) = (&raw mut GATE).as_mut().and_then(|g| g.as_mut()) {
                            let ev = if down {
                                kf_core::hotkey::KeyEvent::Down { vk, at_ms: at }
                            } else {
                                kf_core::hotkey::KeyEvent::Up { vk, at_ms: at }
                            };
                            // ── 按键时长记账
                            //
                            // 🔴 在 decide 之前记按下：decide 可能返回 Swallow 提前
                            //    返回，但按下时刻仍必须记下，否则 Up 时算不出时长。
                            //
                            //    顺序不能反 —— 先 decide 再 note_down 会让
                            //    「吞掉的键」永远没有按下记录，BindWindow 就永远
                            //    只走短按分支。
                            if down {
                                gate.note_down(vk, at);
                            }
                            // 🔴 菜单激活期间：吞掉所有按键并投给菜单线程。
                            //
                            //    对应 AHK 的 `Suspend(true)` + `DisableHotkey(waitKey)`
                            //    （`Menu.ahk:36-41`）。不拦的话用户按 `1` 会被主循环
                            //    当成热键处理 —— 菜单永远收不到输入。
                            //
                            //    必须在 `decide` **之前**：decide 会把数字键判成
                            //    「模式内未命中 ⇒ Pass」，那个键就漏进前台程序了。
                            if MENU_ACTIVE.load(std::sync::atomic::Ordering::SeqCst) {
                                push_menu_key(vk, down);
                                return LRESULT(1);
                            }

                            // 🔴 Everything 搜索模式下**放行物理键**。
                            //
                            //    AHK 版靠 `EverythingHost.UnlockForSearch(ih)` 让物理键
                            //    透传到命令框（`EverythingSession.ahk:188`），框内文本是
                            //    检索词唯一真源，引擎靠 WM_GETTEXT 轮询读回。
                            //
                            //    Rust 版若不在这里放行，钩子会把字符吞掉，命令框一个字符
                            //    都收不到 —— 检索词永远是空的，搜索结果永远是空的。
                            //
                            //    只放行**字符键**：↑↓/回车/Esc 由搜索会话自己处理
                            //    （`handle_esearch_key`），它们不能落到命令框里，
                            //    否则命令框会把它当输入。
                            if ESEARCH_ACTIVE.load(std::sync::atomic::Ordering::SeqCst) {
                                // 🔴 抢前台必须在**放行之前**做，且必须在钩子回调里。
                                //
                                //    两个理由叠在一起：
                                //      1. `SetForegroundWindow` 有前台锁 —— 只有**当前前台进程**调用
                                //         才生效。钩子回调正是那个时刻（刚收到用户按键）；主循环晚
                                //         了几毫秒，锁已失效，调用静默失败。
                                //      2. 字符键下面会 `return CallNextHookEx` **立即放行** ——
                                //         抢前台若写在那之后，字符键永远走不到。
                                //
                                //    实测证据：命令框 `IsWindowVisible=True` 但没有焦点，放行的字符
                                //    落到了别的前台窗口。AHK 版也在钩子里调 `SetForegroundWindow`
                                //    （`EverythingHost.ahk:448-451`）。
                                //
                                //    只做一次：`swap(false)` 语义保证。
                                if ESEARCH_NEEDS_FOCUS
                                    .swap(false, std::sync::atomic::Ordering::SeqCst)
                                {
                                    // 🔴 抢前台必须由**引擎**做，不能让命令框自己做。
                                    //
                                    //    `SetForegroundWindow` 的前台锁只豁免「持有最近输入事件的进程」
                                    //    = 引擎（它的钩子刚收到按键）。命令框进程从未收到输入，它自己调
                                    //    必然被拒 —— 这与同步/异步无关，是**调用者用错了进程**。
                                    //    AHK 版的注释记录了这次真机实测（`EverythingHost.ahk:440-445`）。
                                    //
                                    //    顺序：先让命令框进搜索模式（摘 NOACTIVATE），
                                    //    再由引擎抢前台 + 回读确认。
                                    let r1 = crate::commandbox::activate_search_sync();
                                    println!("    [focus] 0x404 同步 -> {r1:?}");
                                    match crate::commandbox::find_command_box() {
                                        Some(box_hwnd) => {
                                            let ok =
                                                crate::commandbox::bring_to_foreground(box_hwnd);
                                            println!("    [focus] bring_to_foreground -> {ok}");
                                            if !ok {
                                                // 诊断：谁还在前台 —— 据此判断是前台锁、窗口站隔离，还是别的。
                                                if let Some(fg) =
                                                    crate::commandbox::foreground_hwnd()
                                                {
                                                    println!("    [focus] 前台仍是 hwnd={fg:#x}");
                                                }
                                            }
                                        }
                                        None => println!("    [focus] find_command_box -> None"),
                                    }
                                }
                                // 🔴 只放行**会产生字符**的键（字母/数字/符号/空格）。
                                //
                                //    不能用「排除几个导航键」的黑名单写法 —— Round 93 就是这么写的，
                                //    is_nav 漏了 CapsLock，结果**搜索模式下按 CapsLock 关不掉命令框**
                                //    （用户实际踩到）。黑名单天然会漏，白名单才是对的。
                                //
                                //    交给引擎的键：
                                //      · CapsLock —— 再次按下 = 关闭命令框（ABBR_BOX_VISIBLE 分支）
                                //      · Esc / 回车 / ↑↓ / 退格 —— 搜索会话自己处理（handle_esearch_key）
                                //      · 修饰键 / F 键 / 其它 —— 引擎原有语义
                                if keychar::vk_to_char(vk).is_some() {
                                    return CallNextHookEx(None, ncode, wparam, lparam);
                                }
                            }

                            let d = gate.decide(ev, current_mods());
                            // 诊断开关：`KF_DEBUG_DECIDE=1` 时打印每次判定的结果。
                            //
                            // 留着不是偷懒 —— 钩子路径的问题（模式不退出、动作不触发）
                            // 光看「进入模式」日志分不清是「没判定」还是「判错了」。
                            // 这次就是靠它看出第二次按下被判成 EnterMode 而非 ExitMode。
                            if std::env::var("KF_DEBUG_DECIDE").as_deref() == Ok("1") {
                                println!("    [decide] vk=0x{vk:02X} down={down} -> {d:?}");
                            }
                            // 抬起时算时长。**结果暂不使用** —— BindWindow 的
                            // 动作接线尚未完成（见 winexec.rs 里 BindWindow 分支）。
                            // 这里先把数据采集接通，动作层接线时直接用。
                            //
                            // 🔴 Up 事件本来就不吞键（decide 对 Up 返回 Pass），
                            //    所以这段不影响任何现有拦截行为。
                            if !down {
                                if let Some(hold) = gate.note_up(vk, at) {
                                    // 交给动作执行处：`BindWindow` 靠它区分短按/长按。
                                    LAST_HOLD_MS.store(hold, Ordering::SeqCst);
                                }
                            }
                            // 🔴 挂起时只放行免疫动作（actions.rs:438 给 valueID 1/2 补 S）。
                            //    否则用户按下挂起键后就再也按不到它，无法恢复。
                            if is_suspended() {
                                // 免疫集合在启动时算好（钩子回调里不能碰配置）
                                let immune = d.action_id().map(is_suspend_immune).unwrap_or(false);
                                if !immune {
                                    return CallNextHookEx(None, ncode, wparam, lparam);
                                }
                            }
                            // ── 模式锁定
                            //
                            // 锁定后模式表不再响应子热键（KeymapManager.ahk:105），
                            // 但**锁定键自身必须仍可响应**，否则用户解不开锁。
                            //
                            // 与挂起同款问题：判定必须在这里做，而「哪些键免疫」
                            // 只能在启动时算好（钩子回调不能碰配置）。
                            if is_locked() {
                                let immune = d.action_id().map(is_lock_immune).unwrap_or(false);
                                if !immune {
                                    return CallNextHookEx(None, ncode, wparam, lparam);
                                }
                            }
                            if d.blocks() {
                                // 单击动作要在**动作之后**退出模式，先记标记。
                                if d.exits_after_action() {
                                    win_impl::mark_pending_exit();
                                }
                                if let Some(action) = d.action_id() {
                                    // 动作执行必须**离开**钩子回调：这里只排队
                                    if let Some(q) = ACTIONS.get() {
                                        let _ = q.send(action.to_string());
                                    }
                                }
                                // 🔴 吞掉：返回 1，不调用 CallNextHookEx
                                return LRESULT(1);
                            }
                        }
                    }
                }
            }
            // 未命中或未启用拦截 → 放行
            CallNextHookEx(None, ncode, wparam, lparam)
        }
    }

    /// 读取当前修饰符状态。
    ///
    /// 用 `GetAsyncKeyState` 而非解析事件流，因为它反映的是**此刻**的真实状态，
    /// 不受漏事件影响。
    pub fn current_mods() -> Mods {
        unsafe {
            let down = |vk: i32| (GetAsyncKeyState(vk) as u16 & 0x8000) != 0;
            Mods {
                shift: down(VK_SHIFT.0 as i32),
                ctrl: down(VK_CONTROL.0 as i32),
                alt: down(VK_MENU.0 as i32),
                win: down(VK_LWIN.0 as i32) || down(VK_RWIN.0 as i32),
            }
        }
    }

    /// 低级鼠标钩子回调。
    ///
    /// 🔴 与键盘钩子同一套铁律：绝不阻塞、绝不 panic、未命中必须放行。
    ///
    /// 只处理**按下**：AHK 的 `MouseKeymap` 里鼠标绑定都在按下时触发。
    unsafe extern "system" fn ms_proc(ncode: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        unsafe {
            if ncode >= 0 && INTERCEPT.load(Ordering::Relaxed) {
                if super::winexec::is_injecting() {
                    return CallNextHookEx(None, ncode, wparam, lparam);
                }
                let button = match wparam.0 as u32 {
                    WM_LBUTTONDOWN => Some(kf_core::gate::MouseButton::Left),
                    WM_RBUTTONDOWN => Some(kf_core::gate::MouseButton::Right),
                    WM_MBUTTONDOWN => Some(kf_core::gate::MouseButton::Middle),
                    WM_XBUTTONDOWN => {
                        // MSLLHOOKSTRUCT.mouseData 高字 = XBUTTON1(1)/XBUTTON2(2)
                        let data = &*(lparam.0 as *const MSLLHOOKSTRUCT);
                        let which = (data.mouseData >> 16) & 0xFFFF;
                        Some(if which == 1 {
                            kf_core::gate::MouseButton::X1
                        } else {
                            kf_core::gate::MouseButton::X2
                        })
                    }
                    _ => None,
                };
                if let Some(b) = button {
                    if let Some(gate) = (&raw mut GATE).as_mut().and_then(|g| g.as_mut()) {
                        let d = gate.decide_mouse(b, current_mods());
                        if d.blocks() {
                            if let Some(action) = d.action_id() {
                                if let Some(q) = ACTIONS.get() {
                                    let _ = q.send(action.to_string());
                                }
                            }
                            // 长按跟踪：按下启动会话，主循环负责推进
                            if let Some(h) = MOUSE_DOWN.get() {
                                let _ = h.send((vk_of(b), d.action_id().map(|s| s.to_string())));
                            }
                            return LRESULT(1);
                        }
                    }
                }
            }
            // 抬起事件：结束长按（必须在 INTERCEPT 判断之外，否则松开收不到）
            if ncode >= 0 {
                if let Some(b) = match wparam.0 as u32 {
                    WM_LBUTTONUP => Some(kf_core::gate::MouseButton::Left),
                    WM_RBUTTONUP => Some(kf_core::gate::MouseButton::Right),
                    WM_MBUTTONUP => Some(kf_core::gate::MouseButton::Middle),
                    _ => None,
                } {
                    if let Some(h) = MOUSE_DOWN.get() {
                        let _ = h.send((vk_of(b), None));
                    }
                }
            }
            CallNextHookEx(None, ncode, wparam, lparam)
        }
    }

    /// 鼠标按钮 → 与 `BindingPlan` 一致的 vk。
    pub fn vk_of(b: kf_core::gate::MouseButton) -> u16 {
        use kf_core::gate::MouseButton as M;
        match b {
            M::Left => 0x01,
            M::Right => 0x02,
            M::Middle => 0x04,
            M::X1 => 0x05,
            M::X2 => 0x06,
        }
    }

    /// 安装鼠标钩子。
    pub fn install_mouse() -> Result<HHOOK, String> {
        unsafe {
            let hmod = GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW: {e}"))?;
            SetWindowsHookExW(WH_MOUSE_LL, Some(ms_proc), Some(hmod.into()), 0)
                .map_err(|e| format!("SetWindowsHookExW(mouse): {e}"))
        }
    }

    /// 指定 exe 名是否在运行（不含路径）。
    ///
    /// 用 Toolhelp 快照，不依赖 `tasklist` 之类的外部进程。
    pub fn process_running(name: &str) -> bool {
        super::winexec::process_exists_by_name(name)
    }

    /// 移交拦截判定器并打开拦截开关。
    ///
    /// # Safety 前提
    ///
    /// 必须在**装钩子之前**调用：之后 GATE 只被钩子回调线程访问，
    /// 不再有任何写操作，因此不存在数据竞争。
    pub fn set_gate(gate: Gate) {
        unsafe {
            GATE = Some(gate);
        }
    }

    /// 单击动作执行后待退出模式的标志。
    ///
    /// # 为什么用标志而不是直接退出
    ///
    /// `Gate::decide` 在**钩子回调**里跑，那里不能执行动作
    /// （`SendInput` 会阻塞，阻塞的低级钩子会被系统卸载）。
    /// 所以 `decide` 只能把「要退出」记下来，由主循环在动作跑完之后退出。
    ///
    /// 顺序照抄 AHK `KeymapManager.ahk:87-95`：
    /// 先 `Wait()`（内含 `SinglePressAction.Run()`），再 `Stack.Pop()`。
    ///
    /// 🔴 反过来的后果（Round 84 实测）：缩写会话刚 `begin()` 就被关掉，
    ///    用户后续输入的字符 `is_active()` 为 false，全部丢失。
    static PENDING_EXIT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    /// 标记「动作执行后要退出模式」。钩子侧调用。
    pub fn mark_pending_exit() {
        PENDING_EXIT.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// 取走并清空待退出标志。主循环在动作执行后调用。
    pub fn take_pending_exit() -> bool {
        PENDING_EXIT.swap(false, std::sync::atomic::Ordering::SeqCst)
    }

    /// 真正退出模式，返回退出后的深度。
    pub fn gate_exit_mode() -> usize {
        // SAFETY: 与 set_gate 的约定一致 —— 装钩子后 GATE 不再被写。
        unsafe {
            if let Some(gate) = (&raw mut GATE).as_mut().and_then(|g| g.as_mut()) {
                return gate.exit_mode();
            }
        }
        1
    }

    /// 当前模式栈深度。拦截模式下主循环用它判断「模式进出」。
    ///
    /// # 🔴 返回 0 表示 GATE 还没装（非拦截模式）
    ///
    /// 调用方必须能区分「深度 0」与「GATE 不存在」—— 两者对事件发布的含义
    /// 完全不同。这里统一返回 0，因为非拦截模式下主循环走 shadow 分支，
    /// 根本不会调用本函数。
    pub fn gate_depth() -> usize {
        // SAFETY: 与 set_gate 的约定一致 —— 装钩子后 GATE 不再被写，
        //         这里只读。裸指针绕开 `static mut` 的引用规则。
        unsafe {
            let p = &raw const GATE;
            match *p {
                Some(ref g) => g.registry.depth(),
                None => 0,
            }
        }
    }

    /// 当前模式表的下标（供日志显示）。GATE 不存在时返回 `None`。
    pub fn gate_current_mode_index() -> Option<usize> {
        // SAFETY: 同上。
        unsafe {
            let p = &raw const GATE;
            (*p).as_ref().map(|g| g.registry.current_index())
        }
    }

    /// 安装钩子。返回需要保持存活的 HHOOK。
    pub fn install(
        tx: Sender<RawEvent>,
        actions: Sender<String>,
        mouse: Sender<(u16, Option<String>)>,
    ) -> Result<HHOOK, String> {
        let _ = TX.set(tx);
        let _ = ACTIONS.set(actions);
        let _ = MOUSE_DOWN.set(mouse);
        unsafe {
            let hmod = GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW: {e}"))?;
            let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(kb_proc), Some(hmod.into()), 0)
                .map_err(|e| format!("SetWindowsHookExW: {e}"))?;
            Ok(hook)
        }
    }

    /// 卸载钩子。
    pub fn uninstall(hook: HHOOK) {
        unsafe {
            let _ = UnhookWindowsHookEx(hook);
        }
    }

    /// 抽一次消息队列（钩子需要消息泵才工作）。
    pub fn pump_once() {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

// ───────────────────────── 主程序 ─────────────────────────

/// 单实例保护。
///
/// # 为什么必须有
///
/// 两个 kf-engine 同时跑时，各自装一个 `WH_KEYBOARD_LL`。按
/// `kf-core/HOOK-CHAIN.md` 的实测：后装的先进链，先收到的若吞键就截断链。
/// 结果是**两个实例互相踩踏** —— 谁先收到取决于启动顺序，行为不可预测。
/// 更糟的是两个实例各自维护 `ModeRegistry`，模式状态会分叉。
///
/// # 为什么用命名 Mutex 而不是锁文件
///
/// 命名 Mutex 由内核管理：进程崩溃时句柄自动释放，不会留下「上次没清干净
/// 导致这次起不来」的僵局。锁文件需要额外处理 PID 复用与残留判断。
///
/// 返回 `None` 表示已有实例在跑。调用方应立即退出。
///
/// 🔴 句柄必须在进程生命周期内**一直持有**。一旦 drop 掉，Mutex 就释放了，
/// 后来的实例会误以为没人占用。
/// 当前本地时间的 `HH:MM:SS` 形式（日志前缀用）。
///
/// 不引入 chrono：这里只需要「哪次启动」，完整日期由文件系统时间戳提供。
fn now_stamp() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // 东八区：UTC+8。硬编码时区偏移是**有意的简化** —— 日志时间只用于
    // 对齐「哪次启动」，精确到秒足够，不值得为此引入时区库。
    let local = (secs + 8 * 3600) % 86400;
    format!(
        "{:02}:{:02}:{:02}",
        local / 3600,
        (local % 3600) / 60,
        local % 60
    )
}

/// `--brightness` 子命令。返回进程退出码。
fn run_brightness(spec: &str) -> i32 {
    let (backend, list) = match brightness::detect() {
        Ok(v) => v,
        Err(e) => {
            eprintln!("亮度探测失败: {e}");
            return 3;
        }
    };
    println!("后端: {}", backend.name());
    for (i, m) in list.iter().enumerate() {
        println!("  [{i}] {} = {}%", m.id, m.percent());
    }

    if spec == "list" {
        return 0;
    }

    // 第一块屏作为「当前屏」。多屏选择留给 GUI 面板。
    let Some(cur) = list.first() else {
        eprintln!("没有可调的显示器");
        return 3;
    };
    let now = cur.percent();
    let target = if let Some(rest) = spec.strip_prefix('+') {
        match rest.parse::<i32>() {
            Ok(step) => kf_core::brightness::inc(now, step),
            Err(_) => {
                eprintln!("无法解析增量: {rest}");
                return 2;
            }
        }
    } else if let Some(rest) = spec.strip_prefix('-') {
        match rest.parse::<i32>() {
            Ok(step) => kf_core::brightness::dec(now, step),
            Err(_) => {
                eprintln!("无法解析减量: {rest}");
                return 2;
            }
        }
    } else {
        match spec.parse::<i32>() {
            Ok(v) => v.clamp(0, 100),
            Err(_) => {
                eprintln!("用法: --brightness <list|+N|-N|N>");
                return 2;
            }
        }
    };

    // 只有 WMI 后端实现了写入；DDC/CI 是已知缺口（见 brightness.rs）。
    match backend {
        brightness::Backend::Wmi => match brightness::wmi_set(0, target) {
            Ok(()) => {
                println!("亮度: {now}% -> {target}%");
                0
            }
            Err(e) => {
                eprintln!("设置亮度失败: {e}");
                3
            }
        },
        brightness::Backend::DdcCi => {
            eprintln!("DDC/CI 写入尚未实现");
            3
        }
    }
}

/// 缩写命令表。
///
/// # 为什么值存「动作 ID」而不是「要发的键」
///
/// 实测生产配置的 43 条 Command 命令，TypeID 分布是：
///
/// ```text
/// TypeID 1（打开程序/路径）  32 条
/// TypeID 2（系统动作）        4 条
/// TypeID 3（窗口动作）        2 条
/// TypeID 6（发键）            3 条
/// TypeID 9（KeyFlux 动作）    2 条
/// ```
///
/// **只有 7% 是发键**。第一版只认 `keysToSend`，40 条被跳过 —— 覆盖率 7%，
/// 等于没做。这个错误是靠实际运行二进制、看它打印「3 条可执行」才发现的。
///
/// 这些动作 `run_action_by_id` 已经全部能执行（前几轮实现），所以这里只需
/// 记下「哪个模式里的哪个键」，执行时复用同一条路径，不必重新解释动作。
/// 缩写命令的 scope。
///
/// # 为什么只有 capslock
///
/// AHK 生成器支持两个 scope（`template.rs:224-238`）：
///
/// | scope | 来源 | 生产配置状态 |
/// |---|---|---|
/// | `capslock` | `Command` 模式 | **启用**，43 条 |
/// | `semicolon` | `Abbreviation` 模式 | **禁用**，0 条 |
///
/// 实测生成产物 `bin/KeyFlux.ahk` 里 `CommandResolver.Register` 全部是
/// `capslock`，共 43 条，没有 `semicolon`。
///
/// 所以这里只建 capslock 一张表 —— 与生产配置的实际行为一致。
/// 若将来用户启用分号缩写，需要：
///   1. 加 `semicolon_abbr()` 到 `LegacyConfig`（对应 `Abbreviation` 模式）
///   2. 这里按 scope 建两张表
///   3. `InputSession` 的 scope 随之切换
///
/// 现在只写一个常量而不是散落字面量，是为了让上面这处扩展有唯一定位点。
const ABBR_SCOPE: &str = "capslock";

/// `--tip-test` 子命令：显示提示窗若干毫秒后退出。
///
/// # 为什么需要它
///
/// 提示窗是纯视觉组件。单元测试能验证状态机与几何计算（`kf_core::inputtip`
/// 的 36 个测试），但**验证不了「字有没有真的画出来」**。
///
/// 第一版实现漏了 `DrawTextW`，编译通过、测试全绿、窗口是空的。
/// 有了这个子命令才能用截图确认。
fn run_tip_test(hold_ms: u64) -> i32 {
    let mut state = kf_core::inputtip::TipState::new();
    let mut renderer = tipwin::WinTipRenderer::with_defaults();

    println!("提示窗测试：在鼠标旁显示 3 行文本，持续 {hold_ms}ms");
    show_tip(
        &mut state,
        &mut renderer,
        "cw  中文输入\nmd  新建文档\nbili  打开B站",
        false,
    );

    // 让消息泵转起来 —— 不泵消息就不会收到 WM_PAINT，窗口是白的。
    let deadline = Instant::now() + std::time::Duration::from_millis(hold_ms);
    while Instant::now() < deadline {
        win_impl::pump_once();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    hide_tip(&mut state, &mut renderer);
    println!("提示窗测试结束");
    0
}

/// 在鼠标旁显示提示文本。
///
/// # 为什么需要它而不是直接调 `tip.show()`
///
/// `TipState::show` 需要**鼠标位置与屏幕尺寸**，而那两个值只有引擎知道
/// （`GetCursorPos` / `GetSystemMetrics`）。把这个样板收在一处，调用点只看意图。
///
/// # 🔴 失败不打断调用方
///
/// 提示窗是**辅助显示**：建不出来、位置算错，都不该让命令框会话失败。
/// 这与 AHK 的 `try ... catch as e { _log(...) }` 一致（`FuzzyStrategy.ahk:313-316`）。
fn show_tip(
    state: &mut kf_core::inputtip::TipState,
    renderer: &mut tipwin::WinTipRenderer,
    text: &str,
    addition: bool,
) {
    let mouse = tipwin::mouse_pos();
    let screen = tipwin::screen_size();
    match state.show(text, addition, mouse, screen) {
        Ok(action) => kf_core::inputtip::apply(renderer, &action, state.text()),
        Err(e) => println!("  ! 提示窗未显示: {e:?}"),
    }
}

/// 收起提示窗（幂等）。
fn hide_tip(state: &mut kf_core::inputtip::TipState, renderer: &mut tipwin::WinTipRenderer) {
    let action = state.hide();
    kf_core::inputtip::apply(renderer, &action, "");
}

/// 命令框会话结束时恢复 IME 守卫链。
///
/// # 为什么单独抽成函数
///
/// 会话结束有**两条路径**（显式关闭、缩写执行完毕），两条都必须恢复。
/// 写两遍会让「只改了一处」成为可能 —— 那正是 ImeInputHost.ahk:80 与
/// CommandImeGuard 复位逻辑分开写时留下的形态。
///
/// # 恢复顺序
///
/// 与开始相反：先 CommandImeGuard 后 ImeInputHost。但两者都只是清标志，
/// 最终态一致，所以顺序在这里不敏感 —— 开始时的顺序才是敏感的。
fn end_ime_session(
    host: &mut kf_core::imehost::ImeInputHost,
    guard: &mut kf_core::imeguard::CommandImeGuard,
) {
    // CommandImeGuard 的 on_session_end 只清标志，不返回 SessionEffect：
    // SuppressKeycap 的复位由 ImeInputHost 负责（CommandImeGuard.ahk:24-26）。
    // 这两个模块各自复位一半，所以两个都必须调 —— 漏一个会留下半开状态。
    guard.on_session_end();
    let effect = host.on_session_end();
    match effect {
        Some(e) => println!("  · IME: 会话结束，SuppressKeycap={}", e.suppress_keycap),
        None => println!("  · IME: 会话结束（未启用，无效应）"),
    }
}

/// 从配置构建模式表、引导键机与模式名表。
///
/// # 为什么抽成函数
///
/// 启动与**热重载**要用同一套逻辑。原来这段内联在 `main` 里，
/// 重载时若复制一份，两处必然漂移 —— 改了启动忘了重载，
/// 热重载后的行为与重启后不一致，而这种不一致极难发现。
///
/// # 返回
///
/// - `ModeRegistry`：热键表（index 0 = 全局表）
/// - `LeaderMachine`：引导键进出模式的判定机
/// - 模式名表：`usize` 下标 → 模式名（`singlePress` 拼动作 id 要用）
fn build_mode_tables(
    cfg: &LegacyConfig,
) -> (
    ModeRegistry,
    LeaderMachine,
    std::collections::HashMap<usize, String>,
) {
    let plan = BindingPlan::from_config(cfg);
    let mut registry = ModeRegistry::new();
    let mut leader = LeaderMachine::new();
    let mut mode_names: std::collections::HashMap<usize, String> = std::collections::HashMap::new();

    let loaded = plan.load_into(&mut registry);
    for (name, idx) in &loaded {
        mode_names.insert(*idx, name.clone());
        if let Some(m) = plan.modes.iter().find(|m| &m.name == name) {
            if let Some(l) = m.leader {
                leader.bind_leader(l.vk, *idx);
            }
        }
    }

    // 选中动作的主热键注册进全局表。
    //
    // 🔴 与模式内绑定走**同一张表**（index 0 = GlobalKeymap），
    //    因为 AHK 的 SelectedActionInit 就是 KeymapManager.GlobalKeymap.Map(...)。
    if let Some(hk) = kf_core::selectedaction::parse_hotkey(&cfg.selected_action) {
        match kf_core::hotkey::parse_hotkey_name(&hk) {
            Some((vk, b)) => {
                registry.table_mut(0).insert(vk, b);
            }
            None => println!("  ✗ 选中动作主热键 [{hk}] 无法解析，已跳过"),
        }
    }

    (registry, leader, mode_names)
}

fn build_abbr_tables(
    cfg: &LegacyConfig,
) -> (
    kf_core::commandresolver::CommandTable,
    Vec<kf_core::abbrsuggest::RegisteredCommand>,
    Vec<(String, String)>,
) {
    use kf_core::commandresolver::{CommandStep, ConditionType, StepAction};
    let mut table = kf_core::commandresolver::CommandTable::new();
    let mut reg = Vec::new();
    // (缩写命令, 动作 ID) —— 动作 ID 形如 "Command:cw"，供 run_action_by_id 查表
    let mut action_ids: Vec<(String, String)> = Vec::new();

    for (cmd, _actions) in cfg.command_mode_hotkeys() {
        let step = CommandStep {
            action: StepAction::Custom(cmd.clone()),
            win_title: String::new(),
            condition: ConditionType::None,
        };
        if table.register(ABBR_SCOPE, &cmd, vec![step]) {
            reg.push(kf_core::abbrsuggest::RegisteredCommand {
                scope: ABBR_SCOPE.into(),
                command: cmd.clone(),
                note: String::new(),
            });
            action_ids.push((cmd.clone(), format!("Command:{cmd}")));
        }
    }
    (table, reg, action_ids)
}

/// `--commandbox` 子命令。返回进程退出码。
fn run_commandbox(cmd: &str) -> i32 {
    use commandbox as cb;
    // find 不需要命令框已在运行；其余都需要。
    if cmd == "find" {
        match cb::find_command_box() {
            Some(h) => {
                println!("命令框已运行 (hwnd={:?})", h.0);
                0
            }
            None => {
                println!("命令框未运行（类名 {}）", cb::WINDOW_CLASS);
                1
            }
        }
    } else {
        let r = match cmd {
            "show" => cb::show(),
            "hide" => cb::hide(),
            "cancel" => cb::cancel(),
            "activate" => cb::activate_search(),
            "ime" => match cb::is_ime_composing() {
                Ok(true) => {
                    println!("IME 组合中");
                    return 0;
                }
                Ok(false) => {
                    println!("IME 未组合");
                    return 0;
                }
                Err(e) => Err(e),
            },
            other => {
                eprintln!("未知子命令: {other}");
                eprintln!("用法: --commandbox <find|show|hide|cancel|activate|ime>");
                return 2;
            }
        };
        match r {
            Ok(()) => {
                println!("{cmd} 已发送");
                0
            }
            Err(e) => {
                eprintln!("{cmd} 失败: {e}");
                3
            }
        }
    }
}

/// 单实例获取结果。
///
/// 🔴 三态而不是 `Option`：早先 `None` 同时表示「已有实例」与「创建失败」，
///    调用方只能二选一处理，于是权限问题被报成「已有引擎在运行」。
///    这两种情况的用户动作完全不同 —— 一个该退出，一个该继续。
enum SingleInstance {
    /// 拿到互斥体，本进程是唯一实例。
    Acquired(windows::Win32::Foundation::HANDLE),
    /// 确实已有实例在跑（`ERROR_ALREADY_EXISTS`）。
    AlreadyRunning,
    /// 创建互斥体失败（权限、句柄耗尽等）。保护不可用，但**不代表**有实例。
    Unavailable,
}

fn acquire_single_instance() -> SingleInstance {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;

    // 🔴 **不加 `Global\` 前缀**。
    //
    //    早先用 `Global\\KeyFlux-Rust-Engine-v1`，理由「跨会话可见，
    //    避免用户 A 跑着、用户 B 也能起一个」。实测代价太大：
    //    `Global\` 需要 `SeCreateGlobalPrivilege`，**非管理员会话创建直接失败**，
    //    于是每次普通权限启动都打印「单实例保护不可用」，
    //    紧接着又打印「已有实例在运行」—— 两条互相矛盾，而且 `--exec-test`
    //    这类调试入口根本跑不起来（实测 `IsAdmin: False` 下必现）。
    //
    //    本机会话内的互斥已经足够：KeyFlux 是单用户桌面工具，
    //    引擎由计划任务以固定用户启动，不存在「两个用户各跑一个」的场景。
    let name: Vec<u16> = "Local\\KeyFlux-Rust-Engine-v1"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: name 以 NUL 结尾；无其它指针参数。
    let h = unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) };
    match h {
        Ok(h) => {
            // SAFETY: GetLastError 无参数。
            if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
                // 已有实例：关掉自己刚拿到的句柄，返回 None
                let _ = unsafe { windows::Win32::Foundation::CloseHandle(h) };
                SingleInstance::AlreadyRunning
            } else {
                SingleInstance::Acquired(h)
            }
        }
        Err(e) => {
            // 🔴 创建失败**不等于**已有实例在跑。
            //
            //    早先这里返回 `None`，而调用方把 `None` 一律当成
            //    「已有实例」并直接退出 —— 于是权限问题会伪装成
            //    「已经有引擎在运行」，用户永远查不到真正原因。
            //    现在把失败原因打出来，并继续启动（单实例保护是加固，
            //    不是功能前提；没有它顶多多实例风险，不该整个程序起不来）。
            eprintln!("警告: 单实例保护不可用（CreateMutexW 失败: {e}）");
            eprintln!("      继续启动，但请勿同时运行多个引擎实例。");
            SingleInstance::Unavailable
        }
    }
}


/// 日志缓冲：攒够一秒再落盘。
///
/// # 为什么需要它
///
/// 主循环每 5ms 一轮，按键事件密集时每轮都可能产生日志行。每行一次
/// `write` + `flush` 是系统调用，会拖慢消费速度、进而拖慢钩子回调。
///
/// # 为什么单独成类型
///
/// 这套「入队 → 每秒落盘 → 退出前兜底刷完」的逻辑原先散在 `main()` 里：
/// 初始化 24 行、托盘退出时手刷一遍、循环末尾每秒刷一次、退出前再刷一次 ——
/// 同一段三写。封装后只有 `flush_all` 与 `flush_if_due` 两个出口，
/// 不可能漏掉某处。
struct LogSink {
    file: Option<std::fs::File>,
    pending: Vec<String>,
    last_flush: std::time::Instant,
}

impl LogSink {
    /// 打开日志文件。
    ///
    /// 🔴 追加而不是覆盖：崩溃后重启时，上次的记录正是排查依据。
    ///    `File::create` 会把它清掉 —— 那等于每次重启都销毁现场。
    ///    父目录不存在时先建，否则 `--log logs\x.log` 会静默失败。
    fn open(log_path: Option<&str>) -> Self {
        let file = log_path.and_then(|p| {
            if let Some(dir) = std::path::Path::new(p).parent() {
                if !dir.as_os_str().is_empty() {
                    let _ = std::fs::create_dir_all(dir);
                }
            }
            use std::io::Write;
            match std::fs::OpenOptions::new().create(true).append(true).open(p) {
                Ok(mut f) => {
                    let _ = writeln!(f, "\n=== kf-engine 启动 {} ===", now_stamp());
                    Some(f)
                }
                Err(e) => {
                    eprintln!("警告: 无法打开日志文件 {p}: {e}");
                    None
                }
            }
        });
        Self {
            file,
            pending: Vec::new(),
            last_flush: std::time::Instant::now(),
        }
    }

    /// 入队一行。只入队，不落盘。
    fn push(&mut self, line: impl Into<String>) {
        self.pending.push(line.into());
    }

    /// 到点才落盘；没到点什么都不做。
    fn flush_if_due(&mut self) {
        if self.last_flush.elapsed() < std::time::Duration::from_secs(1) {
            return;
        }
        self.flush_all();
    }

    /// 无条件写完并清空（退出路径用）。
    fn flush_all(&mut self) {
        use std::io::Write;
        match self.file.as_mut() {
            Some(f) => {
                for l in self.pending.drain(..) {
                    let _ = writeln!(f, "{l}");
                }
                let _ = f.flush();
            }
            // 没有日志文件时也要清空，否则 `pending` 会无限增长。
            None => self.pending.clear(),
        }
        self.last_flush = std::time::Instant::now();
    }
}


/// 读并解析配置；任一失败直接退出进程。
///
/// # 为什么错误分两步报
///
/// 读盘失败（路径不存在、权限）与解析失败（JSON 语法、字段类型）是两回事。
/// 合并成一条「加载配置失败」会让用户不知道去改路径还是改语法。
fn load_config_or_exit(config_path: &str) -> LegacyConfig {
    let text = match std::fs::read_to_string(config_path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("读取配置失败: {e}");
            std::process::exit(2);
        }
    };
    let cfg = match LegacyConfig::from_json(&text) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("解析配置失败: {e}");
            std::process::exit(2);
        }
    };
    println!(
        "已加载: {} 个模式, {} 个叶子字段",
        cfg.keymaps.len(),
        cfg.count_leaves()
    );
    cfg
}

/// 引擎入口。
///
/// # 结构
///
/// 这个函数长，是因为它在做三件本质上串行的事。按出现顺序：
///
/// 1. **命令行分发** —— 20 余个子命令（`--exec-test` / `--qs-overlay-test` /
///    `--brightness` / `--collect-text` …）。每个都以 `return` 或
///    `process::exit` 结束，不会落到后面的引擎路径。多数已抽成独立函数；
///    留在本函数里的是分发本身。
/// 2. **引擎装配** —— 加载配置 → 建热键表 → 装钩子 → 起托盘 → 开日志。
///    这一段按依赖顺序初始化，顺序不可重排（例：亮度调节必须在配置加载之前）。
/// 3. **事件循环** —— 每 5ms 一轮，处理钩子事件、托盘命令、插件回调、
///    QuickSwitch 轮询、命令框会话、日志落盘。循环体里的每一段都由一个
///    `// ──` 分节标题带出，按标题跳读即可。
///
/// 🔴 改动前先读第 3 段的「为什么必须在这里做」注释：钩子回调阻塞会被系统
///    卸载钩子（LowLevelHooksTimeout），所以凡是可能阻塞的动作都排到主循环。
///
fn main() {
    // 🔴 必须在做任何事之前：两个实例会互相踩踏钩子链（见 kf-core/HOOK-CHAIN.md）。
    //    句柄绑定到 `_instance_guard` 的生命周期，进程结束才释放。
    let _instance_guard = match acquire_single_instance() {
        SingleInstance::Acquired(h) => Some(h),
        // 🔴 只有这一种情况该退出：确实已有实例。
        SingleInstance::AlreadyRunning => {
            eprintln!("错误: 已有 kf-engine 实例在运行。");
            eprintln!("      两个实例会各自安装低级键盘钩子，按 HOOK-CHAIN.md 的实测，");
            eprintln!("      后装的先进链且吞键会截断链 —— 行为不可预测。");
            std::process::exit(4);
        }
        // 保护不可用：已经打过警告，继续跑（见 acquire_single_instance 的注释）。
        SingleInstance::Unavailable => None,
    };

    let args: Vec<String> = std::env::args().collect();
    let config_path = arg_value(&args, "--config").unwrap_or_else(|| {
        let mut p = std::env::current_exe().unwrap_or_default();
        p.pop();
        p.push("data");
        p.push("config.json");
        p.to_string_lossy().into_owned()
    });
    let log_path = arg_value(&args, "--log");

    // 连续复制收集器（独立子命令：不需要配置，不需要钩子）。
    //
    // 🔴 放在这里（横幅与配置加载**之前**）有两个原因：
    //
    //    1. 它不需要 `config.json`。第一版放在配置加载之后，
    //       结果在源码树跑时先去找 exe 旁边的 `data/config.json`，
    //       找不到就 os error 3 退出，窗口根本没建起来。
    //       `--brightness` 早先踩的是同一个坑。
    //
    //    2. 它不该打印引擎横幅。「kf-engine —— 影子记录器」对收集器
    //       是误导：用户看到的是一个收集窗口，不是引擎。
    //
    // 用法：--collect-text
    if args.iter().any(|a| a == "--collect-text") {
        if let Err(e) = collecttext::run() {
            eprintln!("收集器失败: {e}");
            std::process::exit(1);
        }
        return;
    }

    // 🔴 横幅不能写死「只记录不拦截」（Round 75 修）：
    //    加 `--intercept` 时它仍打印这句，与实际状态相反。
    //    实测踩过：以为 intercept 没生效，其实是 KeyFlux 在跑被拒绝了。
    let intercept_requested = args.iter().any(|a| a == "--intercept");
    println!(
        "kf-engine —— {}",
        if intercept_requested {
            "接管模式（--intercept）"
        } else {
            "影子记录器（只记录，不拦截）"
        }
    );
    println!("config: {config_path}");

    // 🔴 亮度调节必须放在**加载配置之前**：它不需要 config.json。
    //    之前放在配置加载之后，导致 --brightness 先去读配置、
    //    在 exe 旁边没有 data/config.json 时直接报 os error 3 退出。
    //
    // 用法：--brightness <list|+N|-N|N>
    if let Some(spec) = arg_value(&args, "--brightness") {
        std::process::exit(run_brightness(&spec));
    }

    // 命令框探测（独立子命令：不需要配置，不需要钩子）
    //
    // 用法：--commandbox <find|show|hide|cancel|activate|ime>
    if let Some(cmd) = arg_value(&args, "--commandbox") {
        std::process::exit(run_commandbox(&cmd));
    }

    // 提示窗探测（独立子命令：不需要配置，不需要钩子）
    //
    // 用法：--tip-test [毫秒]
    //
    // 没有这个子命令时，提示窗的绘制代码**只能编译、无法验证** ——
    // 而「能编译」和「能显示文字」是两件不同的事（第一版就漏了 DrawTextW）。
    if let Some(ms) = arg_value(&args, "--tip-test") {
        let hold: u64 = ms.parse().unwrap_or(2000);
        std::process::exit(run_tip_test(hold));
    }


    // 1. 加载配置（读盘与解析的错误分开报，否则用户分不清是路径错还是语法错）
    let mut cfg = load_config_or_exit(&config_path);

    // 2. 建热键表（走 BindingPlan：会检查 enable、区分伪热键/鼠标键、注册子热键）
    register_suspend_immune(&cfg);
    register_lock_immune(&cfg);
    let plan = BindingPlan::from_config(&cfg);
    let (registry, leader, mode_names) = build_mode_tables(&cfg);

    // 先打印被跳过的项 —— 这是审计入口，避免「为什么这个键没反应」无从查起
    for sk in &plan.skipped {
        println!("  跳过 [{}] {} : {:?}", sk.mode, sk.key, sk.reason);
    }

    println!(
        "  全局热键 {} 条，模式 {} 个，合计绑定 {} 条（含引导键）",
        plan.global.bindings.len(),
        plan.modes.len(),
        plan.total_bindings()
    );
    // 打印每个模式的子热键数。`mode_names` 就是 `build_mode_tables` 的产出，
    // 与原来的 `loaded` 内容一致（都是 index → name）。
    let mut names_sorted: Vec<(&usize, &String)> = mode_names.iter().collect();
    names_sorted.sort_by_key(|(i, _)| **i);
    for (idx, name) in names_sorted {
        let n = plan
            .modes
            .iter()
            .find(|m| &m.name == name)
            .map(|m| m.bindings.len())
            .unwrap_or(0);
        println!("    [{idx}] {name}: {n} 个子热键");
    }

    // 2.4 --exec-test：只执行**一个**指定动作，验证执行器。
    //     这是第一次让 Rust 真的操作系统，所以整条路径默认 dry-run：
    //       必须 KF_EXEC_DRY=0 才真正执行；输入注入还需 KF_ALLOW_INPUT=1。
    if let Some(action_id) = arg_value(&args, "--exec-test") {
        match run_exec_test(&action_id, &cfg, &config_path) {
            Ok(()) => println!("  exec-test 完成"),
            Err(e) => {
                eprintln!("  exec-test 失败: {e}");
                std::process::exit(4);
            }
        }
        return;
    }

    // 2.5 dry-run：只加载配置 + 建表，不装钩子，打印摘要后退出。
    //     用途：验证配置可解析、热键可解析，且**零副作用**（不碰键盘）。
    // 2.55 --menu-test：弹一个测试菜单，验证窗口层与选择逻辑。
    //
    // 用途：`samenu` 的逻辑层有 100+ 单元测试，但窗口层（`menusurface`）
    // 与「接管键盘 → 取按键 → 判定」这条链只能真跑。没有这个入口，
    // 唯一验证方式是配一个多 entry 的选中动作再手动按键 —— 不可重复。
    //
    // 用法：`kf-engine --menu-test`，2 秒后自动按 `2`（模拟用户选择），
    // 打印选中项后退出。加 `--menu-test-wait` 则等人按键。

    if args.iter().any(|a| a == "--qs-test") {
        run_qs_test();
        return;
    }
    if args.iter().any(|a| a == "--qs-overlay-test") {
        run_qs_overlay_test();
        return;
    }
    if args.iter().any(|a| a == "--qs-poll-test") {
        run_qs_poll_test(&config_path);
        return;
    }
    if args.iter().any(|a| a == "--box-test") {
        run_box_test();
        return;
    }
    if args.iter().any(|a| a == "--menu-test") {
        run_menu_test(&args);
        return;
    }
    if args.iter().any(|a| a == "--dry-run") {
        println!(
            "
--dry-run: 配置与热键表均已就绪，不安装钩子。"
        );
        println!("  模式表数: {}", registry.table_count());
        println!("  dry-run 通过。");
        return;
    }

    // 2.6 --intercept：真正接管。默认关闭，必须显式打开。
    //
    //     🔴 一旦打开，未命中的键仍然放行，但命中的键会被吞掉。
    //     逃生通道：连续按住 Esc 2 秒 → 进程退出 → 系统自动卸载钩子。
    let intercept = args.iter().any(|a| a == "--intercept");

    // 🔴 实测结论（kf-core/HOOK-CHAIN.md）：两个拦截型低级钩子**不能共存**。
    //    后装先进链，且吞键会截断链 —— 后装的一旦拦截，先装的完全收不到。
    //
    //    所以拦截模式下若 KeyFlux 还在跑，两者必然互相踩踏：
    //      - 我们后装 → KeyFlux 的热键全失效，但它仍以为自己工作
    //      - 它后装 → 我们收不到任何键，`--intercept` 形同虚设
    //
    //    这种情况必须显式拒绝，而不是让用户面对「一半热键有效」的诡异状态。
    if intercept && win_impl::process_running("KeyFlux.exe") {
        eprintln!("错误: --intercept 与正在运行的 KeyFlux 冲突。");
        eprintln!("      两个拦截型键盘钩子不能共存（后装先进链，吞键会截断链）。");
        eprintln!("      详见 kf-core/HOOK-CHAIN.md。");
        eprintln!("      请先停 KeyFlux：Stop-Process -Name KeyFlux");
        std::process::exit(5);
    }
    // 拦截模式下 registry/leader 的所有权移交给 GATE，主循环改用另一条路径
    let mut shadow: Option<(ModeRegistry, LeaderMachine)> = None;
    if intercept {
        let mut gate = Gate::new();
        gate.registry = registry;
        gate.leader = leader;
        // 🔴 必须把模式名表交给 GATE（Round 80）。
        //
        // 引导键单击要拼出 `"<模式名>:singlePress"` 这个动作 id。
        // 没有名字只能生成 `":singlePress"` —— 永远匹配不到任何动作，
        // 用户按 CapsLock 不会有任何反应，且**没有任何报错**。
        gate.mode_names = mode_names.clone();
        win_impl::set_gate(gate);
        win_impl::INTERCEPT.store(true, std::sync::atomic::Ordering::SeqCst);
        println!("  ⚠ 拦截模式已启用：命中的键会被吞掉。按住 Esc 2 秒可强制退出。");
    } else {
        shadow = Some((registry, leader));
        println!("  拦截模式未启用（只记录不拦截）。加 --intercept 打开。");
    }

    // 3. 装钩子
    let (tx, rx) = mpsc::channel::<win_impl::RawEvent>();
    // 钩子回调只往这里塞「要执行的动作 id」，执行在下面的循环里做
    let (atx, arx) = mpsc::channel::<String>();
    // 鼠标按下/抬起（vk）—— 供长按跟踪
    let (mtx, mrx) = mpsc::channel::<(u16, Option<String>)>(); // 命令框输入会话的字符通道
    let (stx, srx) = mpsc::channel::<char>();
    let _ = SESSION_CHAR.set(stx);
    esearch_init_channel();
    // 🔴 先记录钩子线程 —— 之后的热重载要靠它判断能否安全替换 GATE。
    //    必须在 install 之前：install 之后回调随时可能触发。
    win_impl::record_hook_thread();
    // 钩子 handle 必须存活到进程退出；进程结束时系统自动卸载，无需显式 Unhook
    let hook = match win_impl::install(tx, atx, mtx) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("安装钩子失败: {e}");
            std::process::exit(3);
        }
    };

    // 鼠标钩子只在拦截模式下装 —— 阶段 1 的影子记录器不需要它
    let _mouse_hook = if intercept {
        match win_impl::install_mouse() {
            Ok(h) => {
                println!("  鼠标钩子已安装。");
                Some(h)
            }
            Err(e) => {
                eprintln!("  安装鼠标钩子失败: {e}（鼠标动作将不可用）");
                None
            }
        }
    } else {
        None
    };
    if intercept {
        println!("钩子已安装（**拦截模式**）。命中的键会被吞掉；未命中的键正常放行。");
        println!("按 Ctrl+C 退出，或按住 Esc 2 秒强制退出。");
    } else {
        println!("钩子已安装。按 Ctrl+C 退出。所有按键都会被记录但**不会**被拦截。");
    }

    // ── 托盘图标
    //
    // 🔴 引擎在后台跑，用户没有别的方式确认它在、也没法退出（Round 89 用户反馈
    //    「托盘里怎么没有软件的图标」）。AHK 版有 5 个菜单项，Rust 版一个都没有。
    //
    // 托盘窗口跑在独立线程上（`tray::spawn`），有自己的消息泵，
    // 不干扰主循环的钩子消息泵。命令通过通道回到主循环执行 ——
    // 这样「退出」「重载」这些动作和按键触发的走同一条路径。
    let (tray_tx, tray_rx) = mpsc::channel::<tray::TrayCommand>();
    match tray::spawn(tray_tx) {
        Ok(()) => println!("  托盘图标已添加。"),
        Err(e) => eprintln!("  ✗ 托盘图标创建失败: {e}（不影响热键）"),
    }

    // 4. 日志文件（缓冲写：每秒 flush 一次，避免每键一次系统调用拖慢消费）
    //
    // 🔴 追加而不是覆盖：崩溃后重启时，上次的记录正是排查依据。
    //    `File::create` 会把它清掉 —— 那等于每次重启都销毁现场。
    //    父目录不存在时先建，否则 `--log logs\x.log` 会静默失败。
    let mut log = LogSink::open(log_path.as_deref());

    let started = Instant::now();

    // 5. 事件循环（Ctrl+C 退出）
    win_impl::install_ctrl_handler();
    // None = 还没收到过事件。用 Option 而不是 0，是因为 raw.time_ms 是
    // 系统开机以来的 tick —— 初始值 0 会让第一个事件的 gap 显示成「开机时长」
    // （实测 8305437ms ≈ 2.3 小时），把真正有意义的按键间隔淹没掉。
    let mut last_tick: Option<u64> = None;
    // 长按跟踪器。钩子只投递「哪个鼠标键动了」，这里负责推进状态机。
    let mut holds = kf_core::mouserepeat::HoldTracker::new();
    // 执行器：长按注入要用它，构造一次复用
    let mut exec = winexec::WinExecutor::from_env();
    exec.scroll_lines = cfg.options.scroll.once_line_count_value();


    // 缩写输入会话。表与注册表从配置构建一次，循环内只读。
    //
    // 🔴 会话**不在启动时打开**（Round 32 的实现错误）：那样引擎一启动就
    //    弹出命令框。正确行为是按下 CapsLock 时由 EnterCapslockAbbr 动作触发。
    let mut abbr_session = kf_core::session::InputSession::new(ABBR_SCOPE);
    // IME 守卫链：ImeInputHost 恒透传，CommandImeGuard 在非搜索会话覆盖为锁英文。
    //
    // 🔴 两者都只在主循环里被调用，绝不在钩子回调里：它们要写显示层标志，
    //    而钩子回调必须零阻塞（LowLevelHooksTimeout 会卸载钩子）。
    let mut ime_host = kf_core::imehost::ImeInputHost::new();
    let mut ime_guard = kf_core::imeguard::CommandImeGuard::new();
    // 会话期间的字符回显策略。会话外无意义，故初值与 Deliver 无关。
    let mut echo_mode = kf_core::echo::EchoMode::Deliver;
    // 进程内事件总线。
    //
    // 🔴 只在**慢事件点**发布（`KeymapManager.ahk:13`）：模式进出、选中动作、
    //    插件加载。绝不从钩子回调发布 —— 那是快路径，红线禁止引入间接层。
    //
    // 目前**零订阅者**：AHK 侧也只有薄观察层。留着是为了让插件系统接上时
    // 有现成的发布点，而不是回头再插一遍。
    let mut events = EventBus::new();
    // 拦截模式下 GATE 自己推进状态机，主循环看不到 `StackChange`。
    // 这里记住上一次的深度，靠深度变化推断「模式进出」。
    // 最近一次进入的模式名。
    //
    // 🔴 退出时**必须用它**，不能现查 `gate_current_mode_index()`：
    //    退出时 registry 已经把 current 弹回 0，而 mode_names 只登记了
    //    index >= 1 的模式 ⇒ 现查必然拿到 "?"（Round 76 实测踩到）。
    let mut last_mode_name = String::from("?");
    // 🔴 初值必须是 GATE 的**实际初始深度**，不能写 0。
    //
    // 全局表就是 index 0，`ModeRegistry::new()` 的 stack 已经是 [0]，
    // depth 初始为 1。写成 0 会让第一个按键误报「进入模式 ? (深度 1)」——
    // 实测踩到过。
    //
    // 非拦截模式下走 shadow 分支，这个值用不到。
    let mut last_depth = if intercept_requested {
        win_impl::gate_depth()
    } else {
        0
    };
    // 一个最小订阅者：把事件打到 stdout。
    //
    // 🔴 存在的意义是**证明总线真的被调用**，而不是让代码看起来完整。
    //    没有订阅者时 `publish` 是空遍历 —— 事件发了也看不见，
    //    接线检查（清单第 6 项）就答不上「谁接收它」。
    //    插件系统接上后，这里会换成真正的分发。
    for et in EventType::ALL {
        events.subscribe(et, move |d| {
            let mut parts = Vec::new();
            for key in ["name", "behavior", "pluginId"] {
                if let Some(v) = d.get(key) {
                    parts.push(format!("{key}={v}"));
                }
            }
            println!("  · 事件 {} {}", et.as_str(), parts.join(" "));
        });
    }
    // 跟随鼠标的提示小窗（多候选提示 / 选中动作菜单复用）。
    // 惰性建窗：构造时不创建任何窗口，首次 show 才建。
    let mut tip = kf_core::inputtip::TipState::new();
    let mut tip_renderer = tipwin::WinTipRenderer::with_defaults();
    let (mut abbr_table, mut abbr_registry, mut abbr_actions) = build_abbr_tables(&cfg);
    println!("  缩写命令: {} 条", abbr_table.len());

    // ── 插件加载（方案 A：编译进主程序）
    //
    // 🔴 必须在事件总线建好之后：`register` / `load_entry` 会发
    //    `plugin_loaded` / `plugin_error` 事件。
    //
    // 插件目录与配置同源：`<config 所在目录>/plugins`。
    // 找不到目录不是错误 —— 用户可能没装任何插件。
    // 🔴 `plugin_mgr` 必须在**块外**：它持有已注册的动作表，
    //    出块即销毁 —— 之前就是这样，动作注册了但注册表立刻消失，
    //    `invoke_action` 永远拿不到任何动作。
    let mut plugin_mgr = kf_core::pluginmgr::PluginManager::new();
    // 插件目录与配置同源：`<config 所在目录>/plugins`。
    // 找不到目录不是错误 —— 用户可能没装任何插件。
    let plugins_dir = std::path::Path::new(&config_path)
        .parent()
        .map(|p| p.join("plugins"))
        .unwrap_or_else(|| std::path::PathBuf::from("plugins"));
    // 插件设置文件与 plugins 同源：`<config 目录>/plugin-settings.json`。
    let settings_path = std::path::Path::new(&config_path)
        .parent()
        .map(|p| p.join("plugin-settings.json"))
        .unwrap_or_else(|| std::path::PathBuf::from("plugin-settings.json"));
    // ── QuickSwitch 轮询
    //
    // 🔴 周期 800ms，**不是**主循环的 5ms：
    //    `sample_foreground` 命中 `#32770` 时要 `EnumChildWindows`，
    //    每 5ms 枚举一次会明显吃 CPU，而对话框出现与否不需要这个精度。
    //    AHK 原实现的 `pollIntervalMs` 默认值也是 800（`QuickSwitch.ahk:52`）。
    //
    // 🔴 采集只在句柄跳变时发生（`PollState::tick` 的状态机保证），
    //    因为采集含磁盘 IO —— 原实现的硬约束（`QuickSwitch.ahk:173`）。
    let mut qs_poll = quickswitchpoll::PollScheduler::new(
        quickswitchpoll::DEFAULT_POLL_INTERVAL_MS,
    );
    let mut qs_state = quickswitchui::PollState::new();
    // 浮层窗口：懒创建（首次 ShowOverlay 才建窗），复用同一个 HWND。
    let mut qs_overlay = quickswitchoverlay::OverlayWindow::new();
    // 历史文件与 `goto` 动作同源（见 `pluginhost::history_path`）。
    let qs_history = pluginhost::quick_switch_history_path(&plugins_dir);
    // `autoShow`：默认 true（`QuickSwitch.ahk:49`）。
    // 🔴 读不到就按默认 —— 浮层不显示是用户能立刻察觉的退化，
    //    而配置缺失/写错是偶发的；不该因此让整个功能静默关闭。
    let qs_auto_show = pluginhost::read_bool_setting(&settings_path, "quick_switch", "autoShow")
        .unwrap_or(true);

    // 🔴 目录要交给宿主：插件动作要读写自己的数据文件（如 history.tsv），
    //    而 `run_entry` 只有 `ApiView`（权限信息），拿不到路径。
    let mut plugin_host = pluginhost::EnginePluginHost::new()
        .with_plugins_dir(plugins_dir.clone())
        .with_settings_path(settings_path.clone());
    // 插件动作调用通道：`run_action_by_id` 发请求，主循环执行。
    let (pc_tx, pc_rx) = mpsc::channel::<(String, String)>();
    let _ = PLUGIN_CALL.set(pc_tx);
    {
        let report =
            pluginhost::load_all(&plugins_dir, &mut plugin_mgr, &mut plugin_host, &mut events);
        println!("  {}", report.summary());
        for id in &report.loaded {
            let n = report.actions.iter().filter(|(p, _)| p == id).count();
            if n == 0 {
                println!("    ✓ 插件 [{id}]（无动作）");
            } else {
                println!("    ✓ 插件 [{id}]（{n} 个动作）");
                for (p, a) in &report.actions {
                    if p == id {
                        println!("        · {a}");
                    }
                }
            }
        }
        // 失败必须逐条打印 —— 静默失败的插件用户查不到原因
        for (id, why) in &report.failed {
            if id.is_empty() {
                println!("    ✗ {why}");
            } else {
                println!("    ✗ 插件 [{id}]: {why}");
            }
        }
        for w in plugin_host.take_warnings() {
            println!("    · {w}");
        }
    }
    // ── 拉起命令框进程
    //
    // 🔴 AHK 版在 `KeyFlux.ahk:78` 直接 Run 它，Rust 版之前**漏了这一行**。
    //    后果：`show()` 必然失败，整条命令框会话（字符回显 / IME 守卫 / 候选显示）
    //    全部空转。实测证据：
    //      · IME: 会话开始，EchoMode=Deliver
    //      ✗ 打开命令框失败: 命令框未运行
    //
    // 失败不阻止引擎启动：没有命令框时热键动作仍然可用，
    // 只是缩写会话不可用。降级而不是崩溃。
    match commandbox::ensure_running() {
        Ok(()) => println!("  命令框已就绪"),
        Err(e) => println!("  ! {e}（缩写会话将不可用）"),
    }

    let mut pending_abbr: Option<(String, String, Instant)> = None;
    // 动作线程请求开启缩写会话时置位（钩子回调不能直接动命令框）
    // 会话由 EnterCapslockAbbr 触发，见下方主循环。
    while win_impl::running() {
        // 动作线程可能请求退出（KeyFluxExit）—— 必须在主循环收尾，
        // 不能在动作线程里直接 exit：那会跳过钩子卸载与日志刷新。
        if REQUEST_EXIT.load(std::sync::atomic::Ordering::SeqCst) {
            println!("  收到退出请求，正在收尾");
            win_impl::RUNNING.store(false, std::sync::atomic::Ordering::SeqCst);
        }
        // ── 配置热重载
        //
        // 重建三样东西：模式表 + 缩写表 + GATE。
        //
        // 🔴 安全前提：GATE 是 `static mut`，钩子回调与主循环**必须同线程**。
        //    `on_hook_thread()` 检查这一点；不一致就拒绝重载 ——
        //    宁可不能热重载，也不能让 static mut 并发访问（UB）。
        if take_reload_request() {
            println!("  ⟳ 收到重载请求");
            if !win_impl::on_hook_thread() {
                println!("  ✗ 当前不在钩子线程，拒绝重载（替换 GATE 会与回调竞争）");
            } else {
                // 自己读文件再 from_json —— legacy 模块只暴露 from_json，
                // 读盘失败与解析失败要分开报，否则用户不知道是路径错还是语法错。
                let reloaded = std::fs::read_to_string(&config_path)
                    .map_err(|e| format!("读配置失败: {e}"))
                    .and_then(|t| {
                        LegacyConfig::from_json(&t).map_err(|e| format!("解析配置失败: {e}"))
                    });
                match reloaded {
                    Ok(new_cfg) => {
                        // 1. 缩写表
                        let (t, r, a) = build_abbr_tables(&new_cfg);
                        abbr_table = t;
                        abbr_registry = r;
                        abbr_actions = a;
                        // 2. 模式表 + GATE
                        let (reg, lead, names) = build_mode_tables(&new_cfg);
                        if intercept {
                            let mut g = Gate::new();
                            g.registry = reg;
                            g.leader = lead;
                            g.mode_names = names;
                            win_impl::set_gate(g);
                        } else {
                            shadow = Some((reg, lead));
                        }
                        cfg = new_cfg;
                        println!(
                            "  ✓ 重载完成：{} 个模式，{} 条缩写",
                            cfg.keymaps.len(),
                            abbr_table.len()
                        );
                    }
                    Err(e) => println!("  ✗ 重载失败，沿用旧配置: {e}"),
                }
            }
        }
        // 先泵消息 —— 钩子必须靠消息泵才能持续收到回调
        win_impl::pump_once();

        // ── 执行钩子排队过来的动作
        //
        // 🔴 必须在这里做，不能在钩子回调里：SendInput / ShellExecute 都可能阻塞，
        //    而低级钩子回调阻塞会被系统直接卸载钩子（LowLevelHooksTimeout）。
        {
            const MAX_ACTIONS: usize = 8;
            let mut n = 0;
            while n < MAX_ACTIONS {
                let Ok(action_id) = arx.try_recv() else { break };
                n += 1;
                // 选中动作要往总线发事件，走带总线的版本；其余走原路径。
                let outcome = if action_id == SELECTED_ACTION_ID {
                    run_selected_action_with(&cfg, &mut events)
                } else {
                    run_action_by_id(&action_id, &cfg)
                };
                match outcome {
                    Ok(()) => println!("  ▶ 执行 [{action_id}] 完成"),
                    Err(e) => println!("  ✗ 执行 [{action_id}] 失败: {e}"),
                }
            }
        }

        // 🔴 单击动作执行**之后**才退出模式（AHK 顺序）。
        //
        //    放在动作队列**外面**：动作是异步排队的，`arx` 收不到时上面
        //    那个 while 直接 break，标记会被跳过。每轮无条件检查一次。
        //
        //    为什么要等动作跑完：`EnterCapslockAbbr` 在动作里 `begin()` 会话，
        //    提前退出模式会让会话刚开就失去上下文（Round 84 实测）。
        // ── 插件动作调用
        //
        // `run_action_by_id` 只发请求（它拿不到 `plugin_mgr`），在这里执行。
        // 上限与动作队列一致：防止插件动作自己又触发动作造成单轮无限循环。
        {
            const MAX_PLUGIN_CALLS: usize = 8;
            let mut pn = 0;
            while pn < MAX_PLUGIN_CALLS {
                let Ok((pid, aid)) = pc_rx.try_recv() else {
                    break;
                };
                pn += 1;
                // `invoke_action` 内部已处理失败：记错误 + 发 plugin_error 事件。
                // 这里只补一行可读日志，不重复报错。
                let ok = plugin_mgr.invoke_action(&pid, &aid, &mut plugin_host, &mut events);
                if ok {
                    println!("  ▶ 插件动作 [{pid}:{aid}] 完成");
                } else {
                    println!("  ✗ 插件动作 [{pid}:{aid}] 失败（详见 plugin_error）");
                }
            }
        }

        // ── 缩写会话的开启/关闭请求
        //
        // EnterCapslockAbbr / EnterSemicolonAbbr 动作只置标志，真正动命令框
        // 必须在这里做（钩子回调不能阻塞，动作线程会被 UIPI 挡）。
        if ABBR_OPEN_REQUESTED.swap(false, std::sync::atomic::Ordering::SeqCst) {
            match commandbox::foreground_hwnd() {
                Some(h) => {
                    abbr_session.begin(h);
                    // Everything 搜索会话与缩写会话同生命周期（AHK 的
                    // `CommandInputHooks.BeginSession` 会通知所有 provider）。
                    esearch_begin();
                    // 🔴 注册顺序决定最终效果：ImeInputHost 先置「透传」，
                    //    CommandImeGuard 后置「锁英文」覆盖它（CommandImeGuard.ahk:24-26）。
                    //    反过来写会让命令框在中英文输入法下随机变成中文。
                    let _host_effect = ime_host.on_session_begin();
                    let guard_effect = ime_guard.on_session_begin();
                    // `SuppressKeycap` 是**引擎内部**状态（控制 EchoChar 是否投递），
                    // 不是命令框进程的状态 —— 没有消息可发。
                    // 目前 kf-engine 还没有字符投递路径（见 CommandDisplay.ahk:85-89），
                    // 所以这个值先只用于日志，等投递落地后再接上去。
                    // `SuppressKeycap` 是**引擎内部**状态（控制 EchoChar 是否投递），
                    // 不是命令框进程的状态 —— 没有消息可发，它是本进程的变量。
                    echo_mode =
                        kf_core::echo::EchoMode::from_suppress_keycap(guard_effect.suppress_keycap);
                    println!("  · IME: 会话开始，EchoMode={:?}", echo_mode);
                    if let Err(e) = commandbox::show() {
                        println!("  ✗ 打开命令框失败: {e}");
                    } else {
                        ABBR_BOX_VISIBLE.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                }
                None => println!("  ! 取不到前台窗口，缩写会话未开始"),
            }
        }
        if ABBR_CLOSE_REQUESTED.swap(false, std::sync::atomic::Ordering::SeqCst) {
            let _ = commandbox::hide();
            abbr_session.end();
            esearch_end();
            end_ime_session(&mut ime_host, &mut ime_guard);
        }

        // 🔴 待退出标记必须在 `ABBR_OPEN_REQUESTED` **之后**消费（Round 84）。
        //
        //    AHK 的 `Activate` 阻塞：`Wait()` 内跑 `SinglePressAction.Run()`，
        //    而 `EnterCapslockAbbr` 会 `ih.Wait()` 等用户打字，整个会话期间
        //    模式保持激活，会话结束才 `Stack.Pop()`（`KeymapManager.ahk:87-95`）。
        //
        //    Rust 的动作非阻塞（只置标志），若在会话开启前就消费标记，
        //    模式会在 `begin()` 之前退掉 —— 实测表现：`会话开始` 紧接
        //    `退出模式`，之后字符 `is_active()` 为 false 全部丢失。
        //
        //    放在这里：会话刚开时 `is_active()` 已为 true，标记被保留。
        //
        // 🔴 但「保留」不能变成「永远不消费」（Round 89e 修）。
        //
        //    旧写法是 `if !is_active() && take_pending_exit()` —— `&&` 短路，
        //    会话一活跃，`take_pending_exit()` 根本不会被调用。
        //
        //    后果：CapsLock 弹框后，**再按 CapsLock 关不掉**。用户实测反馈
        //    「按下能弹出，再次按下不能关闭」，日志里模式深度一路累积 4→5→6→7。
        //
        //    正确语义：会话活跃时**不退出模式**（那是上面的理由），
        //    但标志要保留给「会话结束后」用，而不是让它在活跃期永远得不到处理。
        //
        //    这里拆成两步：先看有没有请求，再看能不能执行。
        //
        // 🔴 但「会话活跃时关闭命令框」是我加错的（Round 89e 二次修）。
        //
        //    `singlePress` 在**抬起**时触发，它置了 pending_exit；如果这里
        //    看到 `is_active()` 就 hide，等于「按下弹框、一松手就关掉」——
        //    实测命令框句柄始终是 0，用户根本看不到框。
        //
        //    正确语义（对齐 AHK 的阻塞式 `Wait()`）：
        //      - `singlePress` 触发的退出 = 弹框并**保持**，等用户打字
        //      - 用户再次按同一个引导键 = 关闭（由 gate 的「同键再按」分支处理，
        //        那条路径返回 `SwallowExitAndRun { action_id: "" }`）
        //
        //    所以这里只在**会话不活跃**时执行模式出栈；会话活跃期间
        //    不清标志、不隐藏 —— 让 ABBR_CLOSE_REQUESTED 那条路径负责收尾。
        if !abbr_session.is_active() && win_impl::take_pending_exit() {
            let depth = win_impl::gate_exit_mode();
            println!("  -> 退出模式 (深度 {depth})");
        }

        // 🔴 用户再次按同一个引导键 → 关闭命令框（Round 89e）。
        //
        // gate 的「同键再按」分支返回 `SwallowExitAndRun { action_id: "" }`
        // （空动作 id = 只退出不跑动作），模式栈已经弹回去了。
        // 但命令框是我们自己开的，gate 不知道它的存在 —— 这里收尾。
        //
        // 判据用 `ABBR_BOX_VISIBLE` 而不是 `is_active()`：
        //   `singlePress` 在抬起时执行，那一刻会话刚 `begin()` 还没结束，
        //   `is_active()` 为 true，用它会把刚弹出的框立刻关掉（实测句柄恒 0）。
        if ABBR_BOX_VISIBLE.load(std::sync::atomic::Ordering::SeqCst) && win_impl::gate_depth() <= 1
        {
            // 🔴 用 `cancel()`（0x403）而不是 `hide()`（0x402）。
            //
            //    用户反馈「关闭时没有音效，应该和弹出时的不同」。协议里这两条
            //    消息本来就有区别（`command-input/src/protocol.rs:230-240`）：
            //
            //      0x402 HideFade   → 淡出隐藏，**无音效**
            //      0x403 CancelHide → **cancel 音效** + 立即隐藏 + 收起列表
            //
            //    AHK 侧的分工（`type9_keyflux.ahk:77-96`）：
            //      EndKey（Esc / 用户取消）→ CANCEL_COMMAND_INPUT，有音效
            //      普通收尾（命中执行完）  → HIDE_COMMAND_INPUT，无音效
            //
            //    再按一次 CapsLock 的意图是「我不要了」—— 语义上等于取消，走 cancel。
            //    AHK 里这个动作不存在（它阻塞在 `Wait()` 里，再按 CapsLock 进不来），
            //    所以这条路径的语义由我们定义。
            let _ = commandbox::cancel();
            abbr_session.end();
            // IME 与提示窗的收尾交给既有的 `ABBR_CLOSE_REQUESTED` 路径 ——
            // 它们需要 `ImeInputHost` / `TipState` 的可变借用，这里拿不到。
            // 命令框关掉后用户已经看到结果，那两个是锦上添花。
            ABBR_CLOSE_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
            ABBR_BOX_VISIBLE.store(false, std::sync::atomic::Ordering::SeqCst);
            println!("  -> 关闭命令框（再次按引导键）");
        }

        // ── 托盘菜单命令
        //
        // 托盘窗口在自己的线程上，菜单点击经通道回到这里执行 ——
        // 和按键触发的动作走同一条路径，避免两套逻辑漂移。
        while let Ok(cmd) = tray_rx.try_recv() {
            match cmd {
                tray::TrayCommand::TogglePause => {
                    let now_paused = !tray::PAUSED.load(Ordering::Relaxed);
                    tray::set_paused(now_paused);
                    // 暂停 = 让钩子原样放行（不拦截），热键暂时失效但打字正常
                    win_impl::INTERCEPT.store(!now_paused, Ordering::SeqCst);
                    println!(
                        "  -> {}",
                        if now_paused {
                            "已暂停（热键失效，打字正常）"
                        } else {
                            "已恢复"
                        }
                    );
                }
                tray::TrayCommand::Reload => {
                    println!("  -> 托盘请求重新加载");
                    RELOAD_REQUESTED.store(true, Ordering::SeqCst);
                }
                tray::TrayCommand::Settings => {
                    println!("  -> 托盘请求打开设置");
                    // 🔴 GUI 是 `bin\ui\KeyFlux.Settings.exe`，**不是** `bin\settings.exe`。
                    //
                    // `settings.exe` 是命令行工具（`GenerateScripts` / `DumpPlan` 那些），
                    // 直接运行会立刻退出、什么都不显示 —— 实测就是这样，
                    // 用户点「设置」看不到任何反应。
                    //
                    // AHK 侧同样指向 ui 版（`Functions.ahk:119-127`）：
                    //   Run('"' A_ScriptDir '\ui\KeyFlux.Settings.exe"', A_ScriptDir)
                    let bin = std::path::Path::new(&config_path)
                        .parent()
                        .and_then(|p| p.parent())
                        .map(|p| p.join("bin"));
                    match bin {
                        Some(dir) => {
                            let gui = dir.join("ui").join("KeyFlux.Settings.exe");
                            if gui.exists() {
                                // 工作目录设 bin：GUI 以相对路径找 settings.exe 作后端
                                if let Err(e) = winexec::shell_execute_in(
                                    &gui.to_string_lossy(),
                                    None,
                                    &dir.to_string_lossy(),
                                ) {
                                    println!("  ✗ 打开设置失败: {e}");
                                }
                            } else {
                                println!(
                                    "  ✗ 找不到设置面板: {}（AHK 侧同名，见 Functions.ahk:119）",
                                    gui.display()
                                );
                            }
                        }
                        None => println!("  ✗ 无法从配置路径推出 bin 目录"),
                    }
                }
                tray::TrayCommand::Exit => {
                    println!("  -> 托盘请求退出");
                    // 🔴 直接退出进程而不是 break 主循环：
                    //    钩子 handle 与托盘窗口都靠进程结束时由系统回收，
                    //    手动 unwind 容易漏掉某个 Drop（托盘图标会残留在托盘区
                    //    直到用户把鼠标移过去）。
                    //    日志的尾部 flush 在循环外，这里先手动刷一次。
                    log.flush_all();
                    std::process::exit(0);
                }
            }
        }

        // ── Everything 搜索：检索词轮询
        //
        // 对应 AHK 的 `_SyncQuery`（`EverythingSession.ahk:460`，SetTimer 40ms）。
        // 命令框自己持有输入缓冲，引擎靠 WM_GETTEXT 读回 —— 不轮询的话
        // 用户打字后结果列表不更新。
        //
        // 🔴 必须门控：主循环每 5ms 一轮（=200 次/秒），而 `find_command_box()`
        //    走 `FindWindowW`（系统调用，遍历窗口链）。无脑每轮查 = 每秒 200 次
        //    系统调用，纯浪费。只在搜索模式真的活跃时才查。
        // 收后台查询的结果（非阻塞）。
        esearch_drain_results();
        if esearch_is_active() {
            if let Some(box_hwnd) = commandbox::find_command_box() {
                esearch_poll(box_hwnd);
            }
        }

        // ── 命令框输入会话
        //
        // 缩写输入是跨多次按键的过程，状态在 InputSession 里。
        // 字符从钩子回调经 SESSION_CHAR 通道过来（回调只推，不判定）。
        //
        // 🔴 命中后**不立即执行**：终止字符要经 EchoTerminalChar 补投，
        //    需要 1~2 个绘制周期才上屏（用户实测「最后一个字母不显示」）。
        //    故记下待执行时间，到点再跑 —— 主循环每轮都在跑，天然是定时器。
        {
            const MAX_CHARS: usize = 32;
            let mut cn = 0;
            while cn < MAX_CHARS {
                let Ok(ch) = srx.try_recv() else { break };
                cn += 1;
                if !abbr_session.is_active() {
                    continue;
                }

                // ── Everything 搜索：触发键必须**先于**缩写模糊匹配截获
                //
                //    AHK 版由 `CommandInputHooks` 的 OnChar 拦截（`EverythingSession.ahk:162`），
                //    它排在引擎原有语义之前。这里同理：用户在命令框按空格想搜索，
                //    不能被当成缩写检索词。
                if handle_esearch_char(ch).is_some() {
                    continue;
                }
                // 字符回显。历史形态下靠投递显示（命令框自己不会显示），
                // 透传形态下物理键已原生显示，投递会造成双显 —— 由 echo 判定。
                if let Some(e) = kf_core::echo::echo_char(echo_mode, ch) {
                    if let Err(err) = commandbox::echo(e) {
                        println!("  ✗ 字符回显失败: {err}");
                    }
                }
                match abbr_session.push_char(ch, &abbr_table, &abbr_registry) {
                    kf_core::session::CharEffect::ShowCandidates(cands) => {
                        let payload = kf_core::resultpayload::candidates_to_payload(&cands, -1);
                        if let Err(e) = commandbox::post_results(&payload) {
                            println!("  ✗ 显示候选失败: {e}");
                        }
                        // 跟随鼠标的多行候选提示（FuzzyStrategy.ahk:305-327 同款）。
                        // 与命令框的结果表是**两个不同的显示面**：命令框显示匹配到的
                        // 命令，提示窗显示候选缩写本身。
                        let text = cands
                            .iter()
                            .map(|c| c.command.as_str())
                            .collect::<Vec<_>>()
                            .join("\n");
                        show_tip(&mut tip, &mut tip_renderer, &text, false);
                    }
                    kf_core::session::CharEffect::Pending { scope, command } => {
                        pending_abbr = Some((
                            scope,
                            command,
                            Instant::now()
                                + std::time::Duration::from_millis(
                                    kf_core::session::FINISH_DELAY_MS,
                                ),
                        ));
                    }
                    kf_core::session::CharEffect::Continue => {}
                }
            }
            // 到点则执行待收尾命令
            let due_now = match &pending_abbr {
                Some((_, _, due)) => Instant::now() >= *due,
                None => false,
            };
            if due_now {
                if let Some((_scope, cmd, _)) = pending_abbr.take() {
                    println!("  ▶ 执行缩写 [{cmd}]");
                    // 复用 run_action_by_id —— 它已支持全部 TypeID，
                    // 不必在这里重新解释动作（那会变成第二套实现，必然漂移）。
                    let action_id = abbr_actions
                        .iter()
                        .find(|(c, _)| *c == cmd)
                        .map(|(_, id)| id.clone());
                    match action_id {
                        Some(id) => {
                            if let Err(e) = run_action_by_id(&id, &cfg) {
                                println!("  ✗ 缩写执行失败: {e}");
                            }
                        }
                        None => println!("  ✗ 找不到缩写动作: {cmd}"),
                    }
                    let _ = commandbox::hide();
                    abbr_session.end();
                    end_ime_session(&mut ime_host, &mut ime_guard);
                    // 提示窗与会话同生共死：留着会在下次会话里显示过期候选。
                    hide_tip(&mut tip, &mut tip_renderer);
                }
            }
        }

        // ── 长按推进
        //
        // 每轮循环按真实时间推进状态机。这里**不 sleep**：主循环本身
        // 由 pump_once 的 PeekMessage 节奏驱动，加 sleep 会拖慢按键响应。
        {
            // 先处理鼠标按下/抬起
            const MAX_MOUSE: usize = 16;
            let mut mn = 0;
            while mn < MAX_MOUSE {
                let Ok((vk, action_id)) = mrx.try_recv() else {
                    break;
                };
                mn += 1;
                match action_id {
                    // 按下且命中移动/滚动类动作 → 启动长按
                    Some(id) => {
                        if let Some(kind) = hold_kind_of(&id, &cfg) {
                            // 🔴 滚动用 options.scroll 的 delay1/2，鼠标用 options.mouse 的。
                            //    两者实测差一倍以上（滚动 200/30，鼠标 130/10）。
                            let spec = match kind {
                                kf_core::mouserepeat::HoldKind::Scroll { .. } => {
                                    let mut s = exec.repeat;
                                    s.delay1_ms = cfg.options.scroll.delay1_ms();
                                    s.delay2_ms = cfg.options.scroll.delay2_ms();
                                    s
                                }
                                _ => exec.repeat,
                            };
                            let now = started.elapsed().as_millis() as u64;
                            apply_step(&mut exec, holds.press(vk, kind, spec, now));
                        }
                    }
                    // 抬起 → 结束
                    None => holds.release(vk),
                }
            }
            // 再按时间推进当前会话
            if holds.is_active() {
                let now = started.elapsed().as_millis() as u64;
                if let Some(step) = holds.tick(now) {
                    apply_step(&mut exec, step);
                }
            }
        }

        // 🔴 每轮最多处理 MAX_BATCH 个事件：
        //    若写成 `while let Ok(..) = rx.try_recv()`，打字时事件不断，
        //    这个内层循环可以长时间不返回，饿死上面的消息泵，
        //    进而让系统判定钩子超时并静默卸载。
        const MAX_BATCH: usize = 64;
        let mut processed = 0usize;
        while processed < MAX_BATCH {
            let Ok(raw) = rx.try_recv() else { break };
            processed += 1;

            // ── 字符回显：vk -> char，推进会话通道
            //
            // 🔴 转换必须在这里（主循环），不能在钩子回调：
            //    `ToUnicodeEx` 会查键盘布局与状态，可能触碰布局 DLL，
            //    而低级钩子回调阻塞会被系统卸载（LowLevelHooksTimeout）。
            //    钩子只推 vk（RawEvent），这里转字符。
            //
            // 只在会话活跃时转 —— 会话外没有接收方，转了也没用。
            //
            // 只处理按下：抬起不产生字符。
            if raw.down && abbr_session.is_active() {
                // Everything 搜索模式下，↑↓/回车要先被搜索层拿走。
                //
                // 否则这些键会走缩写逻辑（↑↓ 在缩写里无意义，回车会提交缩写），
                // 而用户此刻的意图是「在搜索结果里选一项」。
                if handle_esearch_key(raw.vk) {
                    // 搜索层消费了，跳过缩写与热键处理。
                } else if !esearch_is_active() {
                    // 🔴 搜索模式活跃时**不再转发字符**。
                    //
                    //    钩子在搜索模式下放行物理键（见 `kb_proc` 里的
                    //    `ESEARCH_ACTIVE` 分支），字符已经由命令框原生接收。
                    //    这里再发一份会变成双份输入 —— 用户打 `a` 出现 `aa`。
                    if let Some(tx) = SESSION_CHAR.get() {
                        if let Some(ch) = keychar::vk_to_char(raw.vk) {
                            let _ = tx.send(ch);
                        }
                    }
                }
            }

            let mods = win_impl::current_mods();
            let at_ms = started.elapsed().as_millis() as u64;
            let ev = if raw.down {
                KeyEvent::Down { vk: raw.vk, at_ms }
            } else {
                KeyEvent::Up { vk: raw.vk, at_ms }
            };
            // 拦截模式下 registry/leader 归 GATE 所有，主循环只记原始事件。
            //
            // 🔴 但事件发布**不能因此跳过**（Round 75 修）：
            //    `continue` 会让「模式进出」事件在拦截模式下永远发不出去 ——
            //    而那正是产品实际运行的唯一模式。
            //    这里改成：shadow 有就走原路径，没有就从 GATE 读快照。
            let Some((reg, lead)) = shadow.as_mut() else {
                // 拦截模式：GATE 自己推进状态机，主循环只取「当前深度」判断进出。
                // 深度变化就是模式进出的信号。
                // 深度轮询**只用于发事件**，不驱动任何状态。
                // 退出由 `take_pending_exit` 在动作之后显式做（见下方）。
                // 🔴 按键本身必须先记进日志（Round 89）。
                //
                // 这段 `continue` 跳过了下面所有的 `pending.push` 与 flush，
                // 而**拦截模式是产品实际运行的唯一模式** ——
                // 结果就是 `--log` 指定的文件里除了启动行永远为空，
                // 用户报「按键没反应」时没有任何证据可查。
                let line = format!(
                    "[{:>8}ms] {} vk=0x{:02X} mods={}{}{}{}",
                    at_ms,
                    if raw.down { "DOWN" } else { "UP  " },
                    raw.vk,
                    if mods.ctrl { "C" } else { "-" },
                    if mods.alt { "A" } else { "-" },
                    if mods.shift { "S" } else { "-" },
                    if mods.win { "W" } else { "-" },
                );
                println!("{line}");
                log.push(line);

                let depth = win_impl::gate_depth();
                if depth != last_depth {
                    let entering = depth > last_depth;
                    last_depth = depth;
                    // 进入：现查当前模式名并记住；退出：用记住的那个。
                    if entering {
                        last_mode_name = win_impl::gate_current_mode_index()
                            .and_then(|i| mode_names.get(&i).cloned())
                            .unwrap_or_else(|| "?".to_string());
                    }
                    let name = last_mode_name.clone();
                    let msg = format!(
                        "  -> {}模式 {} (深度 {depth})",
                        if entering { "进入" } else { "退出" },
                        name
                    );
                    println!("{msg}");
                    log.push(msg);
                    events.publish(
                        if entering {
                            EventType::ModeEnter
                        } else {
                            EventType::ModeExit
                        },
                        &EventData::new().with("name", name),
                    );
                }
                continue;
            };
            let outcome = lead.on_event(ev);

            // 查表必须在 apply 之前：表示「按这个键时，当前模式里它绑了什么」
            let hit = reg.lookup(raw.vk, mods);

            let gap = match last_tick {
                Some(prev) => raw.time_ms.saturating_sub(prev),
                None => 0, // 首个事件没有「上一个」，显示 0 而不是开机时长
            };
            last_tick = Some(raw.time_ms);
            let line = format!(
                "[{:>8}ms +{:>4}ms] {} vk=0x{:02X} mods={}{}{}{} hit={:?} outcome={:?}",
                started.elapsed().as_millis(),
                gap,
                if raw.down { "DOWN" } else { "UP  " },
                raw.vk,
                if mods.ctrl { "C" } else { "-" },
                if mods.alt { "A" } else { "-" },
                if mods.shift { "S" } else { "-" },
                if mods.win { "W" } else { "-" },
                hit.map(|b| b.action_id.as_str()),
                outcome
            );
            println!("{line}");
            log.push(line);

            // 应用模式切换，并检测状态机与栈是否失步
            let change = reg.apply(outcome);
            if change.is_desync() {
                let warn = format!("  !! 失步（状态机与模式栈不一致）: {change:?}");
                println!("{warn}");
                log.push(warn);
            } else {
                match change {
                    StackChange::Entered(m) => {
                        let name = mode_names.get(&m).cloned().unwrap_or_else(|| "?".into());
                        let msg = format!("  -> 进入模式 {} (深度 {})", name, reg.depth());
                        println!("{msg}");
                        log.push(msg);
                        // 🔴 慢事件点发布（KeymapManager.ahk:13）：这里在主循环，
                        //    不在钩子回调里，符合「EventBus 不进快路径」的红线。
                        events.publish(EventType::ModeEnter, &EventData::new().with("name", name));
                    }
                    StackChange::Exited {
                        expected,
                        single_press,
                        ..
                    } => {
                        let name = mode_names
                            .get(&expected)
                            .cloned()
                            .unwrap_or_else(|| "?".into());
                        let msg = format!(
                            "  -> 退出模式 {} (single_press={}) 深度 {}",
                            name,
                            single_press,
                            reg.depth()
                        );
                        println!("{msg}");
                        log.push(msg);
                        events.publish(EventType::ModeExit, &EventData::new().with("name", name));
                    }
                    StackChange::None => {}
                }
            }
        }

    pump_quickswitch(
        &mut qs_overlay,
        &mut qs_poll,
        &mut qs_state,
        &qs_history,
        qs_auto_show,
        &mut log,
    );

        // 每秒最多 flush 一次，避免每键一次 write+flush 系统调用
        log.flush_if_due();

        std::thread::sleep(Duration::from_millis(5));
    }

    // 退出前把剩余日志刷完
    log.flush_all();

    win_impl::uninstall(hook);
    println!("钩子已卸载，退出。");
}

/// 接真实 Windows 的表达式求值宿主。
struct RealHost {
    working_dir: std::path::PathBuf,
    folders: Box<dyn FolderResolver>,
}

impl RealHost {
    fn new() -> Self {
        #[cfg(windows)]
        let folders: Box<dyn FolderResolver> = Box::new(kf_core::platform::WinFolderResolver);
        #[cfg(not(windows))]
        let folders: Box<dyn FolderResolver> = Box::new(NoopFolders);
        Self {
            working_dir: std::env::current_dir().unwrap_or_default(),
            folders,
        }
    }
}

#[cfg(not(windows))]
struct NoopFolders;
#[cfg(not(windows))]
impl FolderResolver for NoopFolders {
    fn resolve(&self, _f: KnownFolder) -> Option<std::path::PathBuf> {
        None
    }
}

impl Host for RealHost {
    fn builtin_var(&self, name: &str) -> Option<String> {
        match name {
            "A_WorkingDir" => Some(self.working_dir.to_string_lossy().into_owned()),
            "A_Desktop" => self
                .folders
                .resolve(KnownFolder::Desktop)
                .map(|p| p.to_string_lossy().into_owned()),
            "A_MyDocuments" => self
                .folders
                .resolve(KnownFolder::Documents)
                .map(|p| p.to_string_lossy().into_owned()),
            // 时间类：用 Win32 GetLocalTime（chrono 不在依赖里）
            "A_YYYY" | "A_MM" | "A_DD" | "A_Hour" | "A_Min" => {
                let st = local_time();
                Some(match name {
                    "A_YYYY" => format!("{:04}", st.0),
                    "A_MM" => format!("{:02}", st.1),
                    "A_DD" => format!("{:02}", st.2),
                    "A_Hour" => format!("{:02}", st.3),
                    _ => format!("{:02}", st.4),
                })
            }
            _ => None,
        }
    }

    fn call(&self, name: &str, args: &[Value]) -> Result<Value, EvalError> {
        // 这两个是 TypeID 8 的 ahkCode 里用到的宿主函数。
        // 阶段 2 只**记录**调用，真正执行留给后续动作实现。
        match name {
            "CenterAndResizeWindow" => {
                println!("    [host] CenterAndResizeWindow({args:?})");
                Ok(Value::Str(String::new()))
            }
            "ProcessExistSendKeyOrRun" => {
                println!("    [host] ProcessExistSendKeyOrRun({args:?})");
                Ok(Value::Str(String::new()))
            }
            _ => Err(EvalError::UnknownFunc(name.to_string())),
        }
    }
}

/// 本地时间 (年, 月, 日, 时, 分)。
#[cfg(windows)]
fn local_time() -> (u16, u16, u16, u16, u16) {
    let st = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    (st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute)
}

#[cfg(not(windows))]
fn local_time() -> (u16, u16, u16, u16, u16) {
    (1970, 1, 1, 0, 0)
}

/// 执行单个动作（受控验证）。
/// 免疫挂起的动作 id 集合（启动时算好）。
///
/// 🔴 必须在启动时预计算：钩子回调里不能遍历配置（那会拖慢回调，
///    Windows 会因超时卸载钩子）。
static SUSPEND_IMMUNE: std::sync::OnceLock<std::collections::HashSet<String>> =
    std::sync::OnceLock::new();

/// 计算并登记免疫挂起的动作 id。
fn register_suspend_immune(cfg: &LegacyConfig) {
    let host = RealHost::new();
    let mut set = std::collections::HashSet::new();
    for (km, key, act) in cfg.all_actions() {
        if let Ok(ActionPlan::Keyflux { action }) = ActionPlan::from_legacy(act, &host) {
            if action.immune_to_suspend() {
                set.insert(format!("{}:{}", km.name, key));
            }
        }
    }
    if !set.is_empty() {
        println!("  挂起免疫动作: {}", set.len());
    }
    let _ = SUSPEND_IMMUNE.set(set);
}

/// 该动作 id 是否免疫挂起。
fn is_suspend_immune(action_id: &str) -> bool {
    SUSPEND_IMMUNE
        .get()
        .map(|s| s.contains(action_id))
        .unwrap_or(false)
}

/// 锁定模式下仍可用的动作 id 集合（启动时算好）。
///
/// 🔴 与 `SUSPEND_IMMUNE` 同款理由：钩子回调里不能遍历配置。
///
/// 锁定后模式表不再响应子热键（`KeymapManager.ahk:105`），但**锁定键自身
/// 必须仍可响应** —— 否则用户锁上就再也解不开，只能杀进程。
static LOCK_IMMUNE: std::sync::OnceLock<std::collections::HashSet<String>> =
    std::sync::OnceLock::new();

/// 计算并登记锁定模式下仍可用的动作 id。
///
/// 只放行 `ToggleLock`（解锁）与 `Reload`（配置改坏了还能救回来）。
/// 不放行 `Exit`：锁定时误按退出会让人以为程序崩了。
fn register_lock_immune(cfg: &LegacyConfig) {
    let host = RealHost::new();
    let mut set = std::collections::HashSet::new();
    for (km, key, act) in cfg.all_actions() {
        if let Ok(ActionPlan::Keyflux { action }) = ActionPlan::from_legacy(act, &host) {
            if action.immune_to_lock() {
                set.insert(format!("{}:{}", km.name, key));
            }
        }
    }
    let _ = LOCK_IMMUNE.set(set);
}

/// 该动作在锁定时是否仍可执行。
fn is_lock_immune(action_id: &str) -> bool {
    LOCK_IMMUNE
        .get()
        .map(|s| s.contains(action_id))
        .unwrap_or(false)
}

// ───────────────────── 引擎状态（EngineHost）─────────────────────

/// 全局挂起标志。
///
/// 🔴 挂起时钩子必须**只放行免疫动作**，否则用户按什么都没反应、也没法解除挂起。
static SUSPENDED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 锁定模式标志：模式表不再响应子热键。
static LOCKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 请求重载配置（主循环看到就重建模式表）。
static RELOAD_REQUESTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 请求退出（动作线程设置，主循环收尾）。
pub static REQUEST_EXIT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 真实引擎状态。
pub struct RealEngineHost;

impl kf_core::enginehost::EngineHost for RealEngineHost {
    fn toggle_suspend(&mut self) -> bool {
        use std::sync::atomic::Ordering;
        let now = !SUSPENDED.load(Ordering::SeqCst);
        SUSPENDED.store(now, Ordering::SeqCst);
        println!(
            "  {} KeyFlux",
            if now {
                "⏸ 已挂起"
            } else {
                "▶ 已恢复"
            }
        );
        now
    }

    fn is_suspended(&self) -> bool {
        SUSPENDED.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn reload(&mut self) -> kf_core::enginehost::EngineOutcome {
        RELOAD_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
        println!("  ↻ 请求重载配置");
        kf_core::enginehost::EngineOutcome::ShouldReload
    }

    fn exit(&mut self) -> kf_core::enginehost::EngineOutcome {
        println!("  ⏻ 请求退出");
        kf_core::enginehost::EngineOutcome::ShouldExit
    }

    fn open_settings(&mut self) -> Result<(), String> {
        // AHK 的 KeyFluxOpenSettings 是 Run(bin\ui\KeyFlux.Settings.exe)。
        // 路径相对引擎工作目录，与 AHK 一致。
        crate::winexec::shell_execute("bin\\ui\\KeyFlux.Settings.exe", None)
    }

    fn toggle_lock(&mut self) -> bool {
        use std::sync::atomic::Ordering;
        let now = !LOCKED.load(Ordering::SeqCst);
        LOCKED.store(now, Ordering::SeqCst);
        println!(
            "  {} 模式锁定",
            if now {
                "🔒 已锁定"
            } else {
                "🔓 已解锁"
            }
        );
        now
    }
}

/// 当前是否挂起（供钩子判定使用）。
pub fn is_suspended() -> bool {
    SUSPENDED.load(std::sync::atomic::Ordering::SeqCst)
}

/// 当前是否锁定模式表。
pub fn is_locked() -> bool {
    LOCKED.load(std::sync::atomic::Ordering::SeqCst)
}

/// 是否有人请求重载。
pub fn take_reload_request() -> bool {
    RELOAD_REQUESTED.swap(false, std::sync::atomic::Ordering::SeqCst)
}

/// 把一个 `MoveStep` 落到实际注入。移动和滚动共用这条出口。
fn apply_step(exec: &mut winexec::WinExecutor, step: kf_core::mouserepeat::MoveStep) {
    match step {
        kf_core::mouserepeat::MoveStep::Move { dx, dy } => {
            let _ = exec.inject_mouse_move(dx, dy);
        }
        kf_core::mouserepeat::MoveStep::Scroll { dir, amount } => {
            let _ = exec.inject_wheel(dir, amount);
        }
        kf_core::mouserepeat::MoveStep::Idle => {}
    }
}

/// 动作 id → 长按类型（移动或滚动）。其它动作返回 None。
///
/// 依据 `KeymapManager.ahk:501-543`：只有 `_moveMouse` 和 `_scrollWheel`
/// 有「首次 → delay1 → 重复 → delay2」的加速结构，点击类都是单次。
fn hold_kind_of(action_id: &str, cfg: &LegacyConfig) -> Option<kf_core::mouserepeat::HoldKind> {
    use kf_core::mouse::MouseAction;
    use kf_core::mouserepeat::{Direction, HoldKind, ScrollDir};
    let host = RealHost::new();
    let amount = cfg.options.scroll.once_line_count_value();
    for (km, key, act) in cfg.all_actions() {
        if format!("{}:{}", km.name, key) == action_id {
            let plan = ActionPlan::from_legacy(act, &host).ok()?;
            if let ActionPlan::MouseAction { action } = plan {
                return match action {
                    MouseAction::MoveUp => Some(HoldKind::Move { dir: Direction::UP }),
                    MouseAction::MoveDown => Some(HoldKind::Move {
                        dir: Direction::DOWN,
                    }),
                    MouseAction::MoveLeft => Some(HoldKind::Move {
                        dir: Direction::LEFT,
                    }),
                    MouseAction::MoveRight => Some(HoldKind::Move {
                        dir: Direction::RIGHT,
                    }),
                    MouseAction::ScrollUp => Some(HoldKind::Scroll {
                        dir: ScrollDir::Up,
                        amount,
                    }),
                    MouseAction::ScrollDown => Some(HoldKind::Scroll {
                        dir: ScrollDir::Down,
                        amount,
                    }),
                    MouseAction::ScrollLeft => Some(HoldKind::Scroll {
                        dir: ScrollDir::Left,
                        amount,
                    }),
                    MouseAction::ScrollRight => Some(HoldKind::Scroll {
                        dir: ScrollDir::Right,
                        amount,
                    }),
                    _ => None,
                };
            }
            return None;
        }
    }
    None
}

/// 按 id 找到动作并执行。**不含任何打印**（钩子热路径上调用）。
///
/// # 模板展开（`{selected}` 等）
///
/// 实测生产配置里只有**一处**热键动作带占位符：
///
/// ```json
/// "target": "wt.exe", "args": "-d \"{selected}\""
/// ```
///
/// （`data/config.json` 的 `keymaps[13].hotkeys.wt[0]`，注释是
/// 「用 Windows Terminal 打开选中的文件夹」）
///
/// # 为什么按需取选中内容，而不是每次都取
///
/// 取选中内容要**动剪贴板**：快照 → 清空 → 发 Ctrl+C → 等 → 读回 → 还原。
/// 实测 5MB 内容往返 266ms，而且会**覆盖用户剪贴板**。
///
/// 所以先扫一遍模板，确认真的含占位符才去取。绝大多数热键动作（发送按键、
/// 窗口操作、鼠标移动）不含占位符，不该为此付出剪贴板代价。
///
/// # 取不到选中内容时怎么办
///
/// `{selected}` 绑定为空字符串，动作照常执行。
///
/// 理由：用户可能只是想「打开终端」，`-d ""` 让终端在当前目录打开，
/// 这是合理结果；而不是因为没选中东西就整条动作失败。
/// 这与 AHK 侧 `SelectionContext.Normalize` 的行为一致（未取到就替换成空）。
///
/// 🔴 但**未定义的变量名仍然报错**（见 `execctx`），只有 `selected` 这一项
/// 被容错。两者不同：`selected` 取不到是正常状态，`{nmae}` 拼错是配置错误。
/// 选中动作的保留 action_id。
///
/// # 为什么用保留名而不是另一条通道
///
/// 钩子只往 `arx` 通道发 `String`（action_id）。再加一条通道意味着钩子回调里
/// 要做两件事，而钩子回调必须尽量短。用保留名让执行路径保持单一入口，
/// `run_action_by_id` 一处分派即可。
///
/// # 🔴 定义在 kf-core 而不是这里
///
/// `kf_core::hotkey::parse_hotkey_name` 要把它写进 `Binding.action_id`，
/// 而 kf-core 不能依赖 kf-engine。两处各写一个字符串会漂移 ——
/// 一旦不一致，钩子发出的 id 和这里比较的 id 不同，**功能静默失效**。
const SELECTED_ACTION_ID: &str = kf_core::hotkey::SELECTED_ACTION_ACTION_ID;

/// 执行一次选中动作：取选中内容 → 决定 → 执行。
///
/// # 对应 AHK
///
/// `SelectedAction.Trigger(hotkeyName, entries)`（`Dispatch.ahk`）→
/// `SelectionContext.Get()` → `_Dispatch` → `_Execute`。
///
/// # 取不到选中内容时静默返回
///
/// AHK 的 `SelectionContext.Get()` 失败时也是直接返回，不弹提示 ——
/// 用户在空选区上按热键不该看到报错。
fn run_selected_action(cfg: &LegacyConfig) -> Result<(), String> {
    run_selected_action_with(cfg, &mut EventBus::new())
}

/// 带事件总线的版本 —— 供主循环传入手上的那一个。
///
/// # 为什么拆成两个
///
/// `run_action_by_id` 被 `--exec-test` 等无总线路径复用，不能强制它建总线。
/// 拆开后：无总线路径用临时总线（发布即丢弃，等价于零订阅者），
/// 主循环路径用真实总线。
fn run_selected_action_with(cfg: &LegacyConfig, events: &mut EventBus) -> Result<(), String> {
    let mappings = kf_core::selectedaction::parse_mappings(&cfg.selected_action);
    let rules = kf_core::selectedaction::expand_rules(&mappings);
    if rules.is_empty() {
        return Err("选中动作未配置".to_string());
    }

    let selection = match kf_core::selection_platform::get_selection() {
        Ok(o) => o.selection,
        // 🔴 取不到选中内容**不是错误**，但**也不能报「完成」**。
        //
        // Round 76 第一版返回 `Err`：用户在空选区按 RShift 看到「执行失败」，
        // 一个正常操作看起来像故障。改成 `Ok(())` 后又过头了 ——
        // 日志打印「▶ 执行完成」，与真的执行成功**无法区分**。
        //
        // Round 77 实测踩到：引擎说「完成」，但 regedit 根本没启动。
        // 查了半天才发现是这里静默返回，而 execute 压根没被调用。
        //
        // 正确做法：返回一个**可区分的中性结果**，日志如实说「没有选中内容」。
        Err(_) => {
            println!("  · 选中动作：没有选中内容，跳过");
            return Ok(());
        }
    };
    if selection.content.trim().is_empty() {
        println!("  · 选中动作：选中内容为空，跳过");
        return Ok(());
    }
    println!(
        "  · 选中动作：拿到 {} 字符，类型 {:?}",
        selection.content.chars().count(),
        selection.kind
    );

    let decision = kf_core::selectedaction::decide(&rules, selection.kind, &selection.content);
    let mut host = actionhost::WinActionHost::new();
    match decision {
        kf_core::selectedaction::Decision::NoMatch => {
            // AHK 是 Tip("未识别的类型")，这里先打日志。
            println!("  · 选中动作：未识别的类型");
            Ok(())
        }
        kf_core::selectedaction::Decision::Run(rule) => {
            match kf_core::selectedaction::execute(&rule, &selection.content, &mut host) {
                kf_core::selectedaction::Executed::Done => {
                    println!("  ▶ 选中动作 [{}] 完成", rule.action);
                    // 慢事件点（Execute.ahk:16 的 selection_action）
                    events.publish(
                        EventType::SelectionAction,
                        &EventData::new()
                            .with("behavior", rule.action.clone())
                            .with("name", rule.name.clone())
                            .with("selected", selection.content.clone()),
                    );
                    Ok(())
                }
                kf_core::selectedaction::Executed::UnknownAction(a) => {
                    Err(format!("未知动作: {a}"))
                }
                kf_core::selectedaction::Executed::Failed(e) => Err(e),
            }
        }
        kf_core::selectedaction::Decision::Menu(group) => {
            run_selected_action_menu(&group, &mut host)
        }
    }
}

fn run_action_by_id(action_id: &str, cfg: &LegacyConfig) -> Result<(), String> {
    // 选中动作走独立路径：它不看 action_id 对应的配置条目，而是查 selectedAction。
    if action_id == SELECTED_ACTION_ID {
        return run_selected_action(cfg);
    }

    // ── 插件动作：`plugin:<plugin_id>:<action_id>`
    //
    // 只发请求，不在这里执行 —— `plugin_mgr` 在主循环作用域内，
    // 这里拿不到（理由见 `PLUGIN_CALL` 的文档）。
    //
    // 🔴 格式错要**报错**而不是当作「找不到动作」：
    //    两者对用户的意义完全不同 —— 前者是配置写错，后者是插件没加载。
    if kf_core::pluginaction::is_plugin_action(action_id) {
        let parsed = kf_core::pluginaction::parse(action_id).ok_or_else(|| {
            format!("插件动作 id 格式错: {action_id}（应为 plugin:<插件>:<动作>）")
        })?;
        let tx = PLUGIN_CALL
            .get()
            .ok_or_else(|| "插件通道未初始化".to_string())?;
        tx.send((parsed.plugin_id.to_string(), parsed.action_id.to_string()))
            .map_err(|_| "插件通道已关闭".to_string())?;
        return Ok(());
    }
    let mut ex = winexec::WinExecutor::from_env();
    ex.scroll_lines = cfg.options.scroll.once_line_count_value();
    let host = RealHost::new();
    for (km, key, act) in cfg.all_actions() {
        if format!("{}:{}", km.name, key) == action_id {
            let plan = ActionPlan::from_legacy(act, &host).map_err(|e| e.to_string())?;
            let plan = expand_if_needed(plan)?;
            // 🔴 执行前告诉执行器「这是哪个热键触发的」。
            //    `BindWindow` 要按动作 ID 分别记绑定，否则所有窗口绑定热键共用一个槽位。
            ex.current_action_id = action_id.to_string();
            // 读后置 MAX：时长只属于紧接着的这一次动作（见 LAST_HOLD_MS 的注释）。
            ex.current_hold_ms = LAST_HOLD_MS.swap(u64::MAX, Ordering::SeqCst);
            return plan.execute(&mut ex).map_err(|e| e.to_string());
        }
    }
    Err(format!("找不动作: {action_id}"))
}

/// 处理浮层点选：在对话框内跳转，成功后关闭浮层。
///
/// 返回一行日志。
///
/// # 为什么失败时不关浮层
///
/// 跳转可能因为「对话框已不在前台」「路径没了」等原因失败。
/// 这时关掉浮层等于把用户刚点的东西收走，还没告诉他为什么 ——
/// 保留浮层，让用户能重试或换个候选。
///
/// # 成功后立刻关
///
/// 对应 AHK 的 `_QuickSwitchOnPick`：跳转成功即 `HideOverlay`。
/// 留着不关会挡住对话框里刚跳过去的内容。
fn handle_qs_pick(
    path: &str,
    history: &std::path::Path,
    overlay: &mut quickswitchoverlay::OverlayWindow,
) -> String {
    if path.is_empty() {
        return "  [qs] 点选失败：路径为空".to_string();
    }

    // 找当前文件对话框。
    let Some(hwnd) = pluginhost::current_file_dialog() else {
        return "  [qs] 点选失败：当前前台不是文件对话框".to_string();
    };

    match pluginhost::jump_in_dialog(hwnd, path) {
        Ok(()) => {
            overlay.hide();
            // 跳转成功 = 一次访问，记进历史（与 goto 一致）。
            let now = pluginhost::now_unix();
            let (mut store, _) = kf_core::quickswitch::history::load(history);
            kf_core::quickswitch::history::record(&mut store, path, now);
            let _ = kf_core::quickswitch::history::save(history, &store, 100);
            format!("  [qs] 已跳转到 {path}，浮层关闭")
        }
        Err(e) => format!("  [qs] 跳转失败（浮层保留）: {e}"),
    }
}

/// 泵若干条线程消息（自检用）。
///
/// 返回本轮分发的消息数。
///
/// # 为什么需要它
///
/// `WM_PAINT` / `WM_LBUTTONUP` 都是投递到线程消息队列的，
/// 没有 `PeekMessage`+`DispatchMessage` 就不会到达窗口过程。
/// 自检路径没有主循环，必须自己泵。
fn pump_messages_for(budget: usize) -> usize {
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
    };

    let mut n = 0;
    for _ in 0..budget {
        let mut msg = MSG::default();
        // SAFETY: msg 是本栈结构；PM_REMOVE 表示取走。
        let got = unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) };
        if !got.as_bool() {
            break;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        n += 1;
    }
    n
}

/// 显示 QuickSwitch 浮层。
///
/// # 为什么候选文本要带「访问次数」后缀
///
/// 浮层只有一列，没有标题栏（C16 定的范围）。用户看到一串目录名时，
/// 很难判断为什么第一个排在最前 —— 带上次数能直接解释排序。
///
/// 同时保留完整路径：点选时要从这一行还原出目标目录，
/// 所以文本必须是 `路径` 在前、附加信息在后，且用固定分隔符。
fn show_qs_overlay(
    overlay: &mut quickswitchoverlay::OverlayWindow,
    state: &quickswitchui::PollState,
    candidates: &[kf_core::quickswitch::rank::Candidate],
    log: &mut LogSink,
) {
    use windows::Win32::Foundation::HWND;

    // 需要对话框句柄来算锚点与工作区。
    let hwnd = HWND(state.dialog_hwnd() as *mut std::ffi::c_void);
    if hwnd.0.is_null() {
        log.push("  [qs] 浮层跳过：没有对话框句柄".to_string());
        return;
    }

    let Some(dlg) = quickswitchoverlay::window_rect(hwnd) else {
        log.push("  [qs] 浮层跳过：读不到对话框矩形".to_string());
        return;
    };
    let Some(work) = quickswitchoverlay::work_area(hwnd) else {
        log.push("  [qs] 浮层跳过：读不到工作区".to_string());
        return;
    };

    if candidates.is_empty() {
        log.push("  [qs] 浮层跳过：没有候选".to_string());
        return;
    }

    // 行文本：`<path>` 在前，后面跟次数与相对时间。
    // 🔴 点选时按第一个 `\t` 切出路径 —— 路径本身不会含制表符。
    let rows: Vec<String> = candidates
        .iter()
        .map(|c| format!("{}\t{} 次 · {}", c.path, c.count, c.relative_time))
        .collect();

    match overlay.show(dlg, work, &rows) {
        Some(p) => log.push(format!(
            "  [qs] 浮层显示于 ({},{}) {}x{} 行={} 放置={}",
            p.x,
            p.y,
            p.w,
            p.h,
            p.rows,
            p.placement.name()
        )),
        None => log.push("  [qs] 浮层创建失败".to_string()),
    }
}

/// 模板含占位符时展开，否则原样返回（避免无谓的剪贴板操作）。
fn expand_if_needed(plan: ActionPlan) -> Result<ActionPlan, String> {
    use kf_core::execctx::{ExecContext, Value};

    if !kf_core::planexpand::plan_has_placeholder(&plan) {
        return Ok(plan);
    }

    // 取不到就绑空串 —— 理由见 run_action_by_id 的文档
    let content = match kf_core::selection_platform::get_selection() {
        Ok(o) => o.selection.content,
        Err(_) => String::new(),
    };

    let mut ctx = ExecContext::new();
    ctx.set("selected", Value::Text(content));

    kf_core::planexpand::expand_plan(&plan, &ctx).map_err(|e| format!("展开模板失败: {e}"))
}



/// `--qs-overlay-test` 自检入口（原 `main()` 内联块，抽出以缩小 main）。
/// 2.59 --qs-overlay-test：浮层渲染自检。
//
/// 用途：浮层窗口层已实现，但「真的画出来了没有」只能真跑才知道。
/// 单元测试能验证几何与命中，验证不了「窗口里有没有像素」。
//
/// 做法：在屏幕左上角造一个假的对话框矩形，显示浮层，
/// 然后回读窗口像素，报告非背景色的像素数。
fn run_qs_overlay_test() {
    println!("=== QuickSwitch 浮层自检 ===");
    let mut ow = quickswitchoverlay::OverlayWindow::new();
    // 造一个 800x600 的假对话框，放在 (200,150)。
    let dlg = quickswitchui::Rect {
        x: 200,
        y: 150,
        w: 800,
        h: 600,
    };
    // 1920x1040 的工作区（1920x1080 减 40px 任务栏）。
    let work = quickswitchui::Rect {
        x: 0,
        y: 0,
        w: 1920,
        h: 1040,
    };
    let rows: Vec<String> = vec![
        "D:\\UserData\\Downloads\t30 次 · 刚刚".to_string(),
        "D:\\PortableApps\\optics-report\t2 次 · 3 天前".to_string(),
        "D:\\Repos\\KeyFlux-source\t1 次 · 11-20".to_string(),
        "C:\\Users\\An1\t5 次 · 昨天".to_string(),
    ];
    match ow.show(dlg, work, &rows) {
        Some(p) => {
            println!(
                "  面板: ({},{}) {}x{} 行={} 放置={}",
                p.x,
                p.y,
                p.w,
                p.h,
                p.rows,
                p.placement.name()
            );
            // 🔴 必须自己跑消息泵，否则 `WM_PAINT` 永远到不了 wndproc。
            //
            //    `WM_PAINT` 是投递到**线程消息队列**的，只有 `PeekMessage`
            //    + `DispatchMessage` 才会把它分发给窗口过程。
            //    早先这里只 `sleep`，结果窗口可见、矩形正确、内容却是
            //    终端窗口的残影 —— 因为 paint 从未被调用过。
            //
            //    主循环本身有消息泵（`pump_once`），所以生产路径没这个问题；
            //    只有这条自检路径需要显式泵。
            for _ in 0..20 {
                pump_messages_for(20);
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            if let Some((cw, ch)) = ow.client_size() {
                println!("  客户区: {cw}x{ch}");
            }
            match ow.debug_state() {
                Some((vis, r, ws)) => println!(
                    "  诊断: IsWindowVisible={vis} WS_VISIBLE={ws} 实际矩形=({},{}) {}x{}",
                    r.x, r.y, r.w, r.h
                ),
                None => println!("  诊断: 无窗口句柄"),
            }
            // 命中自检。
            let s = quickswitchui::LayoutSpec::default();
            for (name, px, py) in [
                ("标题区", 10, 5),
                ("第0行", 10, s.chrome_h + 5),
                ("第1行", 10, s.chrome_h + s.row_h + 5),
                ("空白行", 10, s.chrome_h + 6 * s.row_h + 5),
                ("窗口外", -5, 5),
            ] {
                println!("  命中[{name}] -> {:?}", ow.hit(px, py));
            }
            // ── 像素回读：证明真的画了东西
            //
            // 只看「窗口创建成功」不够 —— 空窗口也是创建成功。
            // 必须确认客户区里有非背景色的像素（文字/高亮）。
            match ow.read_back_pixels() {
                Some(hist) => {
                    let total: usize = hist.values().sum();
                    let mut sorted: Vec<_> = hist.iter().collect();
                    sorted.sort_by(|a, b| b.1.cmp(a.1));
                    println!("  像素回读: 采样={total} 不同颜色={}", hist.len());
                    for (c, n) in sorted.iter().take(5) {
                        let c = **c;
                        let n = *n;
                        // COLORREF = 0x00BBGGRR
                        let b = (c >> 16) & 0xFF;
                        let g = (c >> 8) & 0xFF;
                        let r = c & 0xFF;
                        println!("    0x{c:06X} (R{r:02X} G{g:02X} B{b:02X}): {n}");
                    }
                    let bg = quickswitchoverlay::OverlayWindow::bg_colorref();
                    let bg_n = hist.get(&bg).copied().unwrap_or(0);
                    let non_bg = total.saturating_sub(bg_n);
                    println!("  背景色命中: {bg_n} / {total}，非背景: {non_bg}");
                    if total == 0 {
                        println!("  ✗ 失败：一个像素都没读到");
                    } else if bg_n == 0 {
                        println!("  ✗ 失败：背景色一像素未命中 —— 绘制没生效");
                    } else if non_bg == 0 {
                        println!("  ✗ 失败：只有背景色，文字没画出来");
                    } else {
                        println!("  ✓ 通过：底色 {bg_n} px + 内容 {non_bg} px");
                    }
                }
                None => println!("  ✗ 失败：回读返回空"),
            }

            // ── 点击链路自检：模拟点第 1 行，确认能取回行号与路径
            //
            // 不真的发鼠标事件（那需要屏幕坐标且会受 DPI 影响），
            // 而是直接投递 `WM_LBUTTONUP` 到浮层窗口 ——
            // 走的正是真实点击会走的那条 wndproc 分支。
            {
                use windows::Win32::Foundation::{LPARAM, WPARAM};
                use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_LBUTTONUP};
                let s = quickswitchui::LayoutSpec::default();
                let click_y = s.chrome_h + s.row_h + 5; // 第 1 行
                let lp = ((click_y as isize) << 16) | 10isize;
                if let Some(h) = ow.raw_hwnd() {
                    let posted = unsafe { PostMessageW(Some(h), WM_LBUTTONUP, WPARAM(0), LPARAM(lp)) };
                    println!("  投递 WM_LBUTTONUP(第1行) -> {posted:?}");
                    pump_messages_for(20);
                    match ow.take_click() {
                        Some(Some(row)) => {
                            let text = ow.row_text(row).unwrap_or_default();
                            let path = text.split('\t').next().unwrap_or("");
                            println!("  ✓ 点击命中第 {row} 行，路径={path}");
                        }
                        Some(None) => println!("  ✗ 点击未命中任何行"),
                        None => println!("  ✗ 没取到点击记录"),
                    }
                }
            }

            // 🔴 写标记文件供外部抓屏同步：
            //    单纯 sleep 无法与外部脚本对齐（谁先谁后不确定），
            //    标记文件出现 = 浮层已经在屏幕上。
            let _ = std::fs::write("D:\\PortableApps\\_Temp\\qs_overlay_ready.flag", format!("{} {} {} {}", p.x, p.y, p.w, p.h));
            println!("  浮层保持显示 6 秒供截图...");
            std::thread::sleep(std::time::Duration::from_millis(6000));
            let _ = std::fs::remove_file("D:\\PortableApps\\_Temp\\qs_overlay_ready.flag");
            ow.hide();
            println!("=== 自检结束 ===");
        }
        None => println!("  ✗ 浮层创建失败"),
    }
}

/// `--qs-poll-test` 自检入口（原 `main()` 内联块，抽出以缩小 main）。
/// 2.58 --qs-poll-test：QuickSwitch 轮询自检。
//
/// 用途：轮询已接进主循环，但「切到文件对话框会不会真的 Collect」
/// 只能真跑才能验证 —— 单元测试用的是构造出来的 Foreground。
//
/// 用法：`kf-engine --qs-poll-test`，它会连续采样若干次并打印每次的结果。
/// 期间请切换前台窗口（打开一个「打开文件」对话框再切回）。
fn run_qs_poll_test(config_path: &str) {
    println!("=== QuickSwitch 轮询自检（每 800ms 采样一次，共 12 次 ≈ 10 秒）===");
    println!("  提示：期间打开一个「打开文件」对话框，看是否触发 Collect。");
    let mut st = quickswitchui::PollState::new();
    // 自检在插件加载之前，`plugins_dir` 还没建 —— 就地按同样的规则推。
    // 🔴 规则必须与主循环一致：`<config 目录>/plugins`。
    let pdir = std::path::Path::new(&config_path)
        .parent()
        .map(|p| p.join("plugins"))
        .unwrap_or_else(|| std::path::PathBuf::from("plugins"));
    let hist = pluginhost::quick_switch_history_path(&pdir);
    println!("  历史文件: {}", hist.display());
    for i in 0..12 {
        let fg = quickswitchpoll::sample_foreground();
        let out = quickswitchpoll::poll_once(&mut st, true, Some(hist.as_path()));
        println!(
            "  [{:>2}] hwnd=0x{:x} dialog={} explorer={} -> {} ({})",
            i + 1,
            fg.hwnd,
            fg.is_file_dialog as u8,
            fg.is_explorer as u8,
            match out.action {
                quickswitchui::PollAction::None => "None",
                quickswitchui::PollAction::HideOverlay => "HideOverlay",
                quickswitchui::PollAction::NoteExplorer => "NoteExplorer",
                quickswitchui::PollAction::Collect => "Collect",
                quickswitchui::PollAction::ShowOverlay => "ShowOverlay",
            },
            out.summary()
        );
        std::thread::sleep(std::time::Duration::from_millis(
            quickswitchpoll::DEFAULT_POLL_INTERVAL_MS,
        ));
    }
    println!("=== 自检结束 ===");
}

/// `--box-test` 自检入口（原 `main()` 内联块，抽出以缩小 main）。
/// 2.56 --box-test：命令框连通性自检。
//
/// 用途：`find_command_box()` 走 `FindWindowW`，而探针用 `EnumWindows` 能看到
/// 窗口却 `FindWindowW` 找不到 —— 这种「窗口存在但查不到」必须由**引擎自己**
/// 判定，跨进程探针分不清是权限、窗口站还是类名不匹配。
//
/// 输出：句柄、`WM_GETTEXTLENGTH` 返回值、一次真实 `WM_GETTEXT` 读回。
fn run_box_test() {
    println!("=== 命令框连通性自检 ===");
    match commandbox::find_command_box() {
        Some(h) => {
            println!("  find_command_box -> hwnd={:?}", h.0);
            let text = commandbox::read_box_text(h);
            println!("  read_box_text    -> {:?}", text);
        }
        None => {
            println!("  find_command_box -> None（FindWindowW 查不到）");
            println!("  尝试启动命令框...");
            match commandbox::ensure_running() {
                Ok(()) => println!("  ensure_running -> Ok"),
                Err(e) => println!("  ensure_running -> Err({e})"),
            }
            // 给它 2 秒建窗
            std::thread::sleep(std::time::Duration::from_millis(2000));
            match commandbox::find_command_box() {
                Some(h) => println!("  重试 -> hwnd={:?}", h.0),
                None => println!("  重试 -> 仍然 None"),
            }
        }
    }
}

/// `--menu-test` 自检入口（原 `main()` 内联块，抽出以缩小 main）。
fn run_menu_test(args: &[String]) {
    use kf_core::samenu::{build_menu, MenuEntryRef};
    let refs = [
        MenuEntryRef {
            key: 1,
            name: "第一项 alpha",
        },
        MenuEntryRef {
            key: 2,
            name: "第二项 beta",
        },
        MenuEntryRef {
            key: 3,
            name: "第三项 gamma",
        },
    ];
    let layout = build_menu(&refs).expect("build_menu 失败");
    println!("  菜单文本:\n{}", layout.text());

    let auto = !args.iter().any(|a| a == "--menu-test-wait");
    if auto {
        // 模拟用户按 `2`：等窗口出来再投键。
        let h = std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(600));
            push_menu_key(0x32, true); // '2'
        });
        let chosen = actionhost::run_menu(&layout);
        let _ = h.join();
        match chosen {
            Some(i) => println!("  ✓ 选中下标 {i}（期望 1 = 第二项）"),
            None => println!("  ✗ 取消（期望选中）"),
        }
        return;
    }
    let chosen = actionhost::run_menu(&layout);
    println!("  结果: {chosen:?}");
}

/// 每轮处理 QuickSwitch 的点击与轮询，并把副作用落到浮层上。
///
/// 从 `main()` 的事件循环里抽出：这段有 6 个协作对象（浮层、调度器、状态机、
/// 历史路径、autoShow、待刷日志），留在循环体里会淹没「主循环到底在做什么」。
fn pump_quickswitch(
    qs_overlay: &mut quickswitchoverlay::OverlayWindow,
    qs_poll: &mut quickswitchpoll::PollScheduler,
    qs_state: &mut quickswitchui::PollState,
    qs_history: &std::path::Path,
    qs_auto_show: bool,
    log: &mut LogSink,
) {
    // ── QuickSwitch 浮层点击处理
    //
    // 浮层的鼠标消息由它自己的 wndproc 收（`WS_EX_NOACTIVATE` 只挡激活，
    // 不挡鼠标），这里每轮取走结果。取走式而非只读，避免重复跳转。
    if let Some(clicked) = qs_overlay.take_click() {
        match clicked {
            Some(row) => {
                if let Some(text) = qs_overlay.row_text(row) {
                    // 行文本是 `<path>\t<附加信息>`，切出路径部分。
                    let path = text.split('\t').next().unwrap_or("").to_string();
                    let msg = handle_qs_pick(&path, qs_history, qs_overlay);
                    println!("{msg}");
                    log.push(msg);
                }
            }
            None => {
                // 点了标题区或空白行：不跳转，但要留痕便于排查。
                log.push("  [qs] 点击未命中有效行".to_string());
            }
        }
    }

    // ── QuickSwitch 轮询
    //
    // 🔴 这里只做「到点了吗」的判断（每轮 5ms 一次，很便宜）；
    //    真正的采样与采集按 800ms 节拍跑。
    if qs_poll.should_poll(Instant::now()) {
        // `autoShow` 在启动时读一次（见上方 `qs_auto_show`）。
        // 🔴 不在这里每 800ms 读配置文件：那是周期性磁盘 IO，
        //    而设置改动本来就要重载引擎才生效（与其他设置一致）。
        let outcome = quickswitchpoll::poll_once(
            qs_state,
            qs_auto_show,
            Some(qs_history),
        );
        // ── 落副作用：显示/隐藏浮层
        //
        // 🔴 这里才真正建窗。`poll_once` 只判断「该做什么」，
        //    不碰窗口 —— 那样它才能脱离 GUI 测试。
        match outcome.action {
            quickswitchui::PollAction::ShowOverlay => {
                show_qs_overlay(qs_overlay, qs_state, &outcome.candidates, log);
            }
            quickswitchui::PollAction::HideOverlay if qs_overlay.is_created() => {
                qs_overlay.hide();
                log.push("  [qs] 浮层已隐藏".to_string());
            }
            _ => {}
        }

        if outcome.is_notable() {
            let msg = format!("  [qs] {}", outcome.summary());
            println!("{msg}");
            log.push(msg);
        }
    }
}
/// `--qs-test`：QuickSwitch 对话框层自检。
///
/// 单元测试用的是构造出来的 `ChildStats`，不是真实窗口；这个入口让它在真机上
/// 跑一遍：列出当前所有 `#32770` 窗口，逐个判别并读目录。
///
/// 用法：先打开一个文件对话框，再运行 `kf-engine --qs-test`。
fn run_qs_test() {
    println!("=== QuickSwitch 对话框层自检 ===");
    let mut found = 0u32;
    for hwnd in crate::dialoginspector::all_dialog_windows() {
        found += 1;
        let kind = crate::dialoginspector::classify_window(hwnd);
        let title = crate::dialoginspector::window_title(hwnd);
        println!("  hwnd={:?}", hwnd.0);
        println!("    标题: {title}");
        println!(
            "    分类: {} (可处理={})",
            kind.name(),
            kind.is_file_dialog()
        );
        if kind.is_file_dialog() {
            let d = crate::dialoginspector::read_dir(hwnd);
            match &d.path {
                Some(p) => println!("    目录: {p}  (变体={:?})", d.variant),
                None => println!(
                    "    目录: 读不到  (w_fail={}, a_fail={})",
                    d.w_fail, d.a_fail
                ),
            }
        }
    }
    if found == 0 {
        println!("  （没找到 #32770 窗口 —— 先打开一个文件对话框再试）");
    } else {
        println!("  共 {found} 个对话框窗口");
    }
}
fn run_exec_test(action_id: &str, cfg: &LegacyConfig, config_path: &str) -> Result<(), String> {
    let mut ex = winexec::WinExecutor::from_env();
    ex.scroll_lines = cfg.options.scroll.once_line_count_value();
    println!(
        "  exec-test {action_id}  (allow_input={} dry_run={})",
        ex.allow_input, ex.dry_run
    );

    // ── 插件动作：在 exec-test 里**直接**执行，不走 PLUGIN_CALL 通道
    //
    // 🔴 exec-test 跑在主循环之前，通道还没建；而且这里就是验证入口，
    //    同步执行才能把结果报给用户（通道是「发完不等」的）。
    //
    // 插件动作在主线程执行是安全的：exec-test 本来就没有钩子。
    if kf_core::pluginaction::is_plugin_action(action_id) {
        let parsed = kf_core::pluginaction::parse(action_id).ok_or_else(|| {
            format!("插件动作 id 格式错: {action_id}（应为 plugin:<插件>:<动作>）")
        })?;
        // 插件目录与配置同源：`<config 所在目录>/plugins`（与主循环一致）。
        let plugins_dir = std::path::Path::new(config_path)
            .parent()
            .map(|p| p.join("plugins"))
            .unwrap_or_else(|| std::path::PathBuf::from("plugins"));
        let settings_path = std::path::Path::new(config_path)
            .parent()
            .map(|p| p.join("plugin-settings.json"))
            .unwrap_or_else(|| std::path::PathBuf::from("plugin-settings.json"));
        let mut mgr = kf_core::pluginmgr::PluginManager::new();
        // 🔴 必须带目录：`quick_switch` 的动作要读写 `history.tsv`，
        //    不带目录会退回默认的 `plugins`（相对路径），读不到真实历史。
        let mut ph = pluginhost::EnginePluginHost::new()
            .with_plugins_dir(plugins_dir.clone())
            .with_settings_path(settings_path.clone());
        let mut bus = kf_core::eventbus::EventBus::new();
        let report = pluginhost::load_all(&plugins_dir, &mut mgr, &mut ph, &mut bus);
        println!("  {}", report.summary());
        let ok = mgr.invoke_action(parsed.plugin_id, parsed.action_id, &mut ph, &mut bus);
        if ok {
            println!(
                "  ▶ 插件动作 [{}:{}] 完成",
                parsed.plugin_id, parsed.action_id
            );
            return Ok(());
        }
        // 🔴 失败原因必须打出来。
        //
        // `invoke_action` 把细节交给 `record_error` → `plugin_error` 事件，
        // 而 exec-test 的 bus 没有订阅者 —— 事件发出去就消失了。
        // 只报「详见上方日志」而上方什么都没有，等于没报。
        for w in ph.take_warnings() {
            println!("    · {w}");
        }
        // 先收集再打印：`errors()` 借用 `mgr`，与后面的 `Err(...)` 无冲突，
        // 但直接遍历会让借用跨度跨越 `format!`，写起来更绕。
        let msgs: Vec<String> = mgr
            .errors()
            .iter()
            .map(|e| format!("[{}] {}", e.plugin_id, e.message))
            .collect();
        for m in &msgs {
            println!("    ✗ {m}");
        }
        return Err(format!(
            "插件动作失败: {}:{}",
            parsed.plugin_id, parsed.action_id
        ));
    }
    let host = RealHost::new();
    for (km, key, act) in cfg.all_actions() {
        if format!("{}:{}", km.name, key) == action_id {
            let plan = ActionPlan::from_legacy(act, &host).map_err(|e| e.to_string())?;
            println!("  plan = {plan:?}");
            // 🔴 与 run_action_by_id 保持一致：exec-test 是用户验证动作的入口，
            //    不展开的话 `{selected}` 会原样传给程序（wt.exe -d "{selected}"），
            //    用户看到的「执行成功」和真实热键行为不符。
            let plan = expand_if_needed(plan)?;
            println!("  expanded = {plan:?}");
            // 移动类动作：KF_HOLD_MS>0 时走长按加速路径，验证状态机
            let hold: u64 = std::env::var("KF_HOLD_MS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            if hold > 0 {
                if let ActionPlan::MouseAction { action } = &plan {
                    use kf_core::mouserepeat::Direction;
                    let dir = match action {
                        kf_core::mouse::MouseAction::MoveUp => Some(Direction::UP),
                        kf_core::mouse::MouseAction::MoveDown => Some(Direction::DOWN),
                        kf_core::mouse::MouseAction::MoveLeft => Some(Direction::LEFT),
                        kf_core::mouse::MouseAction::MoveRight => Some(Direction::RIGHT),
                        _ => None,
                    };
                    if let Some(d) = dir {
                        println!("  长按 {hold}ms 测试");
                        return ex.mouse_move_hold(d, hold).map_err(|e| e.to_string());
                    }
                }
            }
            return plan.execute(&mut ex).map_err(|e| e.to_string());
        }
    }
    Err(format!("找不动作: {action_id}"))
}

fn arg_value(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

#[cfg(not(windows))]
fn main() {
    eprintln!("kf-engine 目前只支持 Windows");
    std::process::exit(1);
}

/// 菜单是否正在等待用户选择。
///
/// 钩子回调看到它为 true 就**吞掉所有按键**并投进 `MENU_KEYS` —— 否则用户按 `1`
/// 会被主循环当成热键处理。
///
/// 对应 AHK 的 `Suspend(true)` + `KeymapManager.GlobalKeymap.DisableHotkey(waitKey)`
/// （`Menu.ahk:36-41`）。AHK 用两个全局开关做同一件事；Rust 用一个标志更直接。
pub static MENU_ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 菜单期间被吞下的按键，由动作线程取走。
static MENU_KEYS: std::sync::Mutex<Vec<MenuKey>> = std::sync::Mutex::new(Vec::new());

/// 投递一个按键给菜单。
///
/// 只在 `MENU_ACTIVE` 为 true 时由钩子回调调用。**不能阻塞** —— 用 `try_lock`，
/// 拿不到锁就丢弃（菜单一帧内会再取，丢一个键不影响判定，而阻塞钩子是硬错误）。
pub fn push_menu_key(vk: u16, down: bool) {
    if let Ok(mut q) = MENU_KEYS.try_lock() {
        // 队列上限：菜单只关心 1-9 与 Esc，积压说明消费方卡住了。
        if q.len() < 64 {
            q.push(MenuKey { vk, down });
        }
    }
}

/// 取一个按键（非阻塞）。
pub fn take_menu_key() -> Option<MenuKey> {
    MENU_KEYS.lock().ok()?.pop()
}

/// 清空队列（菜单开始时调用，丢掉上一轮的残留）。
pub fn clear_menu_keys() {
    if let Ok(mut q) = MENU_KEYS.lock() {
        q.clear();
    }
}

/// 菜单期间的一个按键事件。
#[derive(Debug, Clone, Copy)]
pub struct MenuKey {
    pub vk: u16,
    pub down: bool,
}

/// 弹菜单让用户选一条选中动作，执行它。
///
/// 对应 AHK `SelectedAction._RunMenu`（`Menu.ahk:10-120`）。
///
/// # 分工
///
/// | 层 | 职责 |
/// |---|---|
/// | 本函数 | 规则 → 菜单条目、执行选中的规则 |
/// | `kf_core::samenu` | 序号收集、菜单文本、结束判定（纯逻辑） |
/// | `actionhost::run_menu` | 建窗、淡入淡出、接管键盘（Win32） |
///
/// # 为什么取消不算错误
///
/// 用户按 Esc 是正常操作，不是失败。返回 `Ok(())` 让调用方知道「已经处理完了」，
/// 不要弹错误提示。
fn run_selected_action_menu(
    group: &[kf_core::selectedaction::Rule],
    host: &mut actionhost::WinActionHost,
) -> Result<(), String> {
    use kf_core::samenu::{build_menu, MenuEntryRef};

    let refs: Vec<MenuEntryRef<'_>> = group
        .iter()
        .map(|r| MenuEntryRef {
            key: r.entry.key as i32,
            name: r.name.as_str(),
        })
        .collect();

    let Some(layout) = build_menu(&refs) else {
        return Err(format!(
            "菜单条目无合法序号（{} 条），配置里 key 必须是 1-9",
            group.len()
        ));
    };

    println!("  · 选中动作菜单（{} 项）", layout.len());
    clear_menu_keys();

    match actionhost::run_menu(&layout) {
        Some(idx) => {
            let rule = &group[idx];
            println!("  · 菜单选中 [{}] {}", rule.entry.key, rule.name);
            match kf_core::selectedaction::execute(rule, "", host) {
                kf_core::selectedaction::Executed::Done => Ok(()),
                kf_core::selectedaction::Executed::UnknownAction(a) => {
                    Err(format!("未知动作: {a}"))
                }
                kf_core::selectedaction::Executed::Failed(e) => Err(e),
            }
        }
        None => {
            println!("  · 菜单取消");
            Ok(())
        }
    }
}

// ═══════════════════════════════════════════════════════════════
// Everything 搜索：会话驱动
// ═══════════════════════════════════════════════════════════════

/// 当前 Everything 搜索会话。
///
/// 全局可变是因为钩子回调与主循环共享它 —— 与 `GATE` 同样的约束：
/// **不能加锁**（钩子回调里加锁会阻塞键盘）。
///
/// 这里的访问只在主循环线程（`handle_esearch_char` 从字符通道消费，
/// 不在钩子回调里），所以用 `Mutex` 是安全的。
static ESEARCH_SESSION: std::sync::Mutex<Option<kf_core::esession::Session>> =
    std::sync::Mutex::new(None);

/// 搜索模式是否活跃 —— **给钩子回调用的原子镜像**。
///
/// 🔴 钩子回调不能加锁（`WH_KEYBOARD_LL` 回调里拿锁会阻塞键盘，见 GATE 的约束）。
///    所以会话状态变了之后必须把 `is_active()` 同步到这个原子量。
///    漏同步的后果：搜索模式不放行物理键 → 命令框收不到字符 → 检索词永远为空。
static ESEARCH_ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 「下一次按键时要抢前台」—— 给钩子回调用的**一次性**标志。
///
/// 🔴 `SetForegroundWindow` 有前台锁：只有当前前台进程调用才生效。
///    主循环发 0x404 时锁已失效（实测：命令框可见但没焦点，字符落到别处）。
///    必须趁钩子回调那一刻（刚收到用户按键）发。
static ESEARCH_NEEDS_FOCUS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 当前搜索结果（供 ↑↓ 导航与回车打开）。
static ESEARCH_HITS: std::sync::Mutex<Vec<searchbridge::Hit>> = std::sync::Mutex::new(Vec::new());

/// 会话开始时调用：建/复位会话。
fn esearch_begin() {
    let Some(ch) = pluginhost::esearch_channel() else {
        return;
    };
    let mut s = kf_core::esession::Session::with_trigger(ch.trigger);
    s.begin();
    if let Ok(mut g) = ESEARCH_SESSION.lock() {
        *g = Some(s);
    }
}

/// 会话结束时调用。
fn esearch_end() {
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
    let _ = commandbox::post(commandbox::APP_RESULTS_CLEAR, 0, 0);
    let _ = commandbox::post(commandbox::APP_BADGE_HIDE, 0, 0);
}

/// 处理一个输入字符。返回 `Some(())` 表示搜索层消费了它（调用方应跳过缩写逻辑）。
fn handle_esearch_char(ch: char) -> Option<()> {
    let (intent, consumed) = {
        let mut g = ESEARCH_SESSION.lock().ok()?;
        let s = g.as_mut()?;
        s.on_char(ch)
    };

    match intent {
        kf_core::esession::Intent::EnterSearch => {
            // 进搜索模式：激活命令框（摘 NOACTIVATE、自取前台焦点）、置徽标。
            let _ = commandbox::post(commandbox::APP_BADGE_SHOW, 0, 0);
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
fn esearch_poll(box_hwnd: HWND) {
    // 🔴 先读文本，**不持锁**。
    //
    //    `read_box_text` 是跨进程 `SendMessageW`（WM_GETTEXT），命令框忙时要等。
    //    持锁读会把锁占住几百毫秒 —— 而 `esearch_drain_results` 与
    //    `handle_esearch_key` 都要拿同一把锁，等于把主循环也堵住。
    //    读文本不需要会话状态，先做完再进锁。
    let text = commandbox::read_box_text(box_hwnd);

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
    //      · 0x40C 桥失败要等 3.5s 超时（`searchbridge::SEND_TIMEOUT_MS`）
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
struct BusyGuard;

impl Drop for BusyGuard {
    fn drop(&mut self) {
        ESEARCH_BUSY.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// 后台查询一次，结果投回 `ESEARCH_RESULT_TX`。
///
/// 同一时刻只允许一个在飞：用户快速打字时不该排一队 `es.exe`。
fn esearch_spawn_query(box_hwnd: HWND, query: String) {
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
fn esearch_drain_results() {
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
fn esearch_run_query(box_hwnd: HWND, query: &str) -> Vec<searchbridge::Hit> {
    // 空检索词不查（Everything 会返回全盘，没意义）。
    if query.trim().is_empty() {
        return Vec::new();
    }

    // 通道 1：0x40C 桥（~12ms，命令框内嵌 Everything 客户端）
    let payload = searchbridge::encode_query(query, kf_core::esession::MAX_RESULTS, 0, false);
    // 🔴 桥失败要**记下原因**再回落 —— 它是首选通道，静默吞掉会让
    //    「搜索没结果」完全无从排查（SND_NODEFAULT 那类静默失败我们已经踩过）。
    let bridge_err = match searchbridge::query(box_hwnd, 0, &payload) {
        Ok(hits) => {
            esearch_debug(&format!("桥 {} 条", hits.len()));
            return hits;
        }
        Err(e) => e,
    };
    esearch_debug(&format!("桥失败（{bridge_err}），回落 es.exe"));

    // 通道 2：es.exe 子进程（~130ms）
    let Some(ch) = pluginhost::esearch_channel() else {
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
                .map(|(name, path, is_folder)| searchbridge::Hit {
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
fn esearch_push_results() {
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
    let payload = searchbridge::hits_to_payload(&hits, sel);
    if let Err(e) = commandbox::post_results(&payload) {
        println!("  ✗ 推送搜索结果失败: {e}");
    }
}

/// 处理搜索模式下的按键（↑↓ / 回车）。返回 `true` 表示消费。
fn handle_esearch_key(vk: u16) -> bool {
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
            let _ = commandbox::post(commandbox::APP_RESULTS_SELECT, sel, 0);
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
            let _ = commandbox::cancel();
            ABBR_CLOSE_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
            ABBR_BOX_VISIBLE.store(false, std::sync::atomic::Ordering::SeqCst);
            true
        }
        _ => true,
    }
}

/// 打开当前高亮项。
fn esearch_open_selected() {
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
    if let Err(e) = winexec::shell_execute_in(&path, None, "") {
        println!("  ✗ 打开失败: {e}");
    }
    esearch_end();
    let _ = commandbox::cancel();
}

/// 搜索模式是否活跃（轮询门控用）。
///
/// 主循环每 5ms 一轮，`find_command_box()` 走系统调用 —— 不能无脑每轮查。
/// 这个判定本身只是一次原子读 + 一次 `is_active()`，代价可忽略。
fn esearch_is_active() -> bool {
    ESEARCH_ACTIVE.load(std::sync::atomic::Ordering::SeqCst)
}

/// 后台查询的结果通道。
static ESEARCH_RESULT_TX: std::sync::OnceLock<std::sync::mpsc::Sender<Vec<searchbridge::Hit>>> =
    std::sync::OnceLock::new();
/// `Receiver` 不是 `Sync`，不能直接放 static —— 包一层 `Mutex`。
///
/// 主循环是唯一消费者，锁竞争为零。
static ESEARCH_RESULT_RX: std::sync::OnceLock<
    std::sync::Mutex<std::sync::mpsc::Receiver<Vec<searchbridge::Hit>>>,
> = std::sync::OnceLock::new();

/// 是否有查询在飞。防止快速打字时排一队 `es.exe` 子进程。
static ESEARCH_BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 初始化结果通道（进程启动一次）。
fn esearch_init_channel() {
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = ESEARCH_RESULT_TX.set(tx);
    let _ = ESEARCH_RESULT_RX.set(std::sync::Mutex::new(rx));
}

/// 搜索路径的诊断输出（`KF_DEBUG_ESEARCH=1` 时可见）。
///
/// 为什么不用裸 `println!`：搜索查询跑在**后台线程**，它的 stdout 与主循环
/// 交错，日志会乱序；而且平时不该刷屏。统一走这个函数，排查时开开关即可。
fn esearch_debug(msg: &str) {
    if std::env::var("KF_DEBUG_ESEARCH").as_deref() == Ok("1") {
        println!("    [esearch] {msg}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    /// 正常：flag 后面跟着值。
    #[test]
    fn arg_value_reads_the_token_after_the_flag() {
        assert_eq!(
            arg_value(&argv(&["exe", "--log", "a.log"]), "--log"),
            Some("a.log".to_string())
        );
    }

    /// flag 不在命令行里。
    #[test]
    fn arg_value_returns_none_when_flag_absent() {
        assert_eq!(arg_value(&argv(&["exe", "--log", "a.log"]), "--config"), None);
    }

    /// flag 是最后一个参数（用户忘了给值）。
    #[test]
    fn arg_value_returns_none_when_flag_is_last() {
        assert_eq!(arg_value(&argv(&["exe", "--log"]), "--log"), None);
    }

    /// 🔴 边界：flag 后面跟的是**另一个 flag** 时，当前实现会把它当成值返回。
    ///
    /// 例：`--log --config c.json` 会把 `--config` 当成日志路径。
    /// 这不是理想行为，但本测试**记录现状**而不是顺手改掉 —— 改它会改变
    /// 所有子命令的参数解析，需要单独评估。将来谁动了 `arg_value`，
    /// 这条会立刻暴露行为变化。
    #[test]
    fn arg_value_treats_a_following_flag_as_a_value() {
        assert_eq!(
            arg_value(&argv(&["exe", "--log", "--config", "c.json"]), "--log"),
            Some("--config".to_string())
        );
    }

    /// 重复 flag 取第一个出现的位置。
    #[test]
    fn arg_value_takes_the_first_occurrence() {
        assert_eq!(
            arg_value(&argv(&["exe", "--log", "a.log", "--log", "b.log"]), "--log"),
            Some("a.log".to_string())
        );
    }
}
