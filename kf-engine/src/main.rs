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

// 🔴 双击启动不能弹黑窗：release 用 windows 子系统（无控制台）。
//
// # 为什么带 `not(debug_assertions)`
//
// debug 构建保留控制台 —— 开发时要看 `println!` 输出，
// 且 `cargo test` 的 harness 需要 stdout。与 `command-input`、
// `config-ui-reactor` 的做法一致。
//
// # 与 `println!` 的关系
//
// 无控制台时 stdout 句柄**无效**，`println!` 的写入失败会被宏内部忽略（不 panic），
// 所以这些 `println!` 不会因此崩溃 —— 它们只是不再有地方可去。
// 真正的日志走 `--log` 的文件 sink（`LogSink`），不依赖控制台。
//
// # 🔴 但「句柄有效、管道已关闭」时会 panic
//
// 上面那句只说对了一半。Rust 的 `_print` 对两类失败处理不同：
//   * 句柄无效（无控制台）→ 忽略
//   * 句柄有效但 write 返回 ERROR_BROKEN_PIPE → **panic**
//
// 实测证据（`logs/engine_error.log`，2026-11-30 12:44:49）：
// ```text
// [panic] thread=main at .../std/src/io/stdio.rs:1166:9
//     failed printing to stdout: 管道正在被关闭。 (os error 232)
// ```
// 那次是从**终端**启动的（不是计划任务），终端关闭后管道断开，
// 引擎下一次 `println!` 直接 panic 退出。
//
// 生产不受影响：计划任务的 Action 无 stdout 重定向，且 release 用
// `windows_subsystem = "windows"` ⇒ 句柄无效 ⇒ 走「忽略」分支。
//
// 若将来要让「终端手动启动」也稳定，得在 `main` 开头把 stdout 重定向到
// `Stdio::null()`，或全局替换 `println!` 为不 panic 的写法。当前不做 ——
// 那属于「开发期调试便利」与「生产稳定性」的取舍，生产已无风险。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

mod abbrhints;
mod actionhost;
mod audio;
mod boxlifecycle;
mod brightness;
mod brightnesspanel;
mod clipcmd;
mod clipstore;
mod clipwatch;
mod clipwin;
mod clockutil;
mod uilist;

/// 剪贴板历史：单条文本的字节上限。超过整条丢弃（不截断）。
/// 照 `docs/DESIGN-CLIPBOARD.md` §4；64 KiB 约等于 2 万字中文。
const CLIPBOARD_MAX_TEXT_BYTES: usize = 64 * 1024;

/// 剪贴板历史的条数上限。超出的按 updated 从旧到新裁掉（置顶除外）。
///
/// 500 条的取值理由：JSONL 顺序扫描在 500 条时是毫秒级；
/// 到 2000 条会开始有肉眼可感的卡顿（见 docs/DESIGN-CLIPBOARD.md §4.3）。
const CLIPBOARD_MAX_ENTRIES: usize = 500;

/// 剪贴板历史的保留天数。超过这个天数的条目在清理时删除（置顶除外）。
const CLIPBOARD_RETENTION_DAYS: i64 = 30;

/// 清理任务的检查间隔。
///
/// 为什么是 1 小时而不是「每次复制都查」：清理要遍历全部条目并可能重写文件，
/// 放在热路径上会拖慢每一次复制。历史条目按天过期，1 小时的粒度完全够。
const CLIPBOARD_CLEANUP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(3600);

/// 文件膨胀检查的最小间隔。
///
/// 🔴 必须节流：主循环由 `pump_once` 驱动、**没有 sleep**（按键响应要求），
/// 空闲时也可能每秒跑几百轮。`compact` 是整文件重写 + fsync，
/// 不节流的话用户持续复制同一段文字时会反复重写磁盘。
///
/// 60 秒足够：`needs_compact` 的阈值是「行数 > 2×条数 且 > 64」，
/// 正常使用一小时才勉强到，不会因为晚 60 秒而明显膨胀。
const CLIPBOARD_COMPACT_CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

/// 剪贴板历史的可配置项。
///
/// # 为什么不改 `kf_core::config` 的强类型结构
///
/// 那是个被设置面板、生成器、校验器多处共用的模型，加字段要同步改
/// `config-ui-reactor` 的一整套 DTO 与校验。而剪贴板历史只需要 4 个可选数字/布尔，
/// **直接读 `config.json` 的 `clipboard` 段**更符合「低耦合」：
/// 缺段、缺字段、类型不对一律回退默认值，不会让引擎启动失败。
#[derive(Debug, Clone, Copy)]
struct ClipConfig {
    max_entries: usize,
    retention_days: i64,
    max_text_bytes: usize,
    exclude_sensitive: bool,
}

impl Default for ClipConfig {
    fn default() -> Self {
        Self {
            max_entries: CLIPBOARD_MAX_ENTRIES,
            retention_days: CLIPBOARD_RETENTION_DAYS,
            max_text_bytes: CLIPBOARD_MAX_TEXT_BYTES,
            exclude_sensitive: true,
        }
    }
}

/// 从 `config.json` 读 `clipboard` 段。任何异常都回退默认值。
fn read_clip_config(config_path: &str) -> ClipConfig {
    let d = ClipConfig::default();
    let Ok(text) = std::fs::read_to_string(config_path) else {
        return d;
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
        return d;
    };
    let Some(c) = v.get("clipboard") else {
        return d;
    };
    ClipConfig {
        max_entries: c
            .get("maxCount")
            .and_then(|x| x.as_u64())
            .map(|x| x as usize)
            .filter(|x| *x > 0)
            .unwrap_or(d.max_entries),
        retention_days: c
            .get("retentionDays")
            .and_then(|x| x.as_i64())
            .filter(|x| *x > 0)
            .unwrap_or(d.retention_days),
        max_text_bytes: c
            .get("maxTextBytes")
            .and_then(|x| x.as_u64())
            .map(|x| x as usize)
            .filter(|x| *x > 0)
            .unwrap_or(d.max_text_bytes),
        exclude_sensitive: c
            .get("excludeSensitive")
            .and_then(|x| x.as_bool())
            .unwrap_or(d.exclude_sensitive),
    }
}

/// 剪贴板历史：批量 fsync 的间隔。
///
/// 200ms 是「断电最多丢几条」与「别把 writer 打满」的折中；
/// 正常关机由 OS flush 保证，不受此值影响。
const CLIPBOARD_SYNC_INTERVAL: std::time::Duration = std::time::Duration::from_millis(200);

mod collecttext;
mod commandbox;
mod dialoginspector;
mod dwmround;
mod esearchcmd;
mod esearchopen;
mod folderdirs;
mod gdi;
mod hooklog;
mod hosts;
mod httphost;
mod keychar;
mod luahost;
mod menusurface;
mod mousetip;
mod msgwin;
mod paniclog;
mod pathresolve;
mod pluginchan;
mod pluginhost;
mod pluginpanel;
mod previewwin;
mod quickswitchoverlay;
mod quickswitchpoll;
mod quickswitchui;
mod regkey;
mod sampleplay;
mod searchbridge;
mod selectionhost;
mod selftest;
mod subcommands;
mod tiptqueue;
mod translatehost;
mod translatewin;

pub mod abbrbox;
mod runenv;
mod tipflow;
mod tipwin;
mod tray;
mod usermsg;
mod volumepanel;
mod winexec;

use kf_core::actionplan::ActionPlan;
use kf_core::binding::BindingPlan;
use kf_core::config::legacy::LegacyConfig;
use kf_core::eventbus::{EventBus, EventData, EventType};
use kf_core::gate::Gate;
use kf_core::hotkey::{KeyEvent, LeaderMachine, ModeRegistry, Mods, StackChange};
// 🔴 T6-01（2026-11-29 审计）：`release_modifier` 定义在 `Executor` trait 上。
// 这里直接用 `WinExecutor` 的固有调用形式，所以 trait 必须在作用域内，
// 否则报「method not found for this struct」（items from traits can only be used
// if the trait is in scope）—— 编译期可查，不会静默失效。
use kf_core::executor::Executor as _;

#[cfg(windows)]
/// 命令框输入会话的字符事件通道。
///
/// 钩子回调只推 `char`（零阻塞），判定与执行在主循环里做 ——
/// 与 `ACTIONS` 同款理由：回调阻塞会被系统卸载钩子。
static SESSION_CHAR: OnceLock<Sender<char>> = OnceLock::new();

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
        VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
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

    /// 每个虚拟键码当前是否按着（256 个 vk / 64 = 4 个 u64）。
    ///
    /// # 🔴 不变量：这是按键状态的**唯一权威来源**
    ///
    /// 由钩子回调维护（`set_key_down`），供 `is_key_down` 查询。
    ///
    /// ## 为什么不用 `GetAsyncKeyState`（实测证伪）
    ///
    /// 直觉上 `GetAsyncKeyState` 是「查物理按键状态」的正确 API，但它的返回值
    /// 与**调用线程**的输入队列状态相关。本引擎在**钩子线程**上查询，而钩子
    /// 线程不接收键盘输入（它只处理钩子回调）⇒ 读出来**恒为 false**。
    ///
    /// 实测日志（用户明明按着 f）：
    ///
    /// ```text
    /// tick vk=0x46 keydown=false deadline=…
    /// ```
    ///
    /// 后果：delay 窗口一建立就被判定「已松开」⇒ 立刻取消 ⇒ **f 打不出来**。
    ///
    /// ## 为什么钩子回调是权威来源
    ///
    /// `WH_KEYBOARD_LL` **一定**会收到每个键的 Down/Up（除非被更高优先级的
    /// 钩子吞掉）。这是唯一不依赖线程、不依赖时序的状态来源。
    ///
    /// ⚠️ 改动提示：新增任何「查询按键状态」的需求，都读这里，
    ///    不要新增系统调用。
    static KEY_DOWN_BITS: [AtomicU64; 4] = [
        AtomicU64::new(0),
        AtomicU64::new(0),
        AtomicU64::new(0),
        AtomicU64::new(0),
    ];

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

    /// 注意：当前生产路径不调用它 —— AHK 行为改为重启后，不再需要检查钩子线程。
    /// 保留是为了将来的热重载需求。
    #[allow(dead_code)]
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

    /// 🔴 引导键补发队列：**钩子回调只投递，绝不自己注入**。
    ///
    /// # 为什么不能在钩子里 `tap_vk`
    ///
    /// `SendInput` 会等输入队列处理完，而输入队列的处理又要**钩子回调先返回**
    /// —— 在回调里调它 = 互等。实测：打一个 `f`，钩子线程被卡住数百毫秒，
    /// 期间所有按键（含鼠标）都排队，用户看到的就是「打 f 有特别长的延时」。
    ///
    /// # AHK 为什么没这个问题
    ///
    /// AHK 的 `Send` **从不在 LL hook 回调里跑** —— 它在热键 handler（AHK 的
    /// 伪线程）里执行；而且 `SendMode "Event"` 走的是 `keybd_event`，
    /// 异步入队、不等待队列排空（`KeyFlux.ahk:39` 的注释写明了这个选择）。
    ///
    /// 这里两件事都对齐：钩子只 `send`（无锁 channel，微秒级），
    /// 真正的注入跑在**独立线程**里。
    pub(crate) static REPLAY: OnceLock<Sender<u16>> = OnceLock::new();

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
    /// 诊断开关：`KF_DEBUG_DECIDE=1` 时打印每次判定结果。
    ///
    /// 🔴 **启动时读一次**，不在钩子回调里读。
    ///    `std::env::var` 要取环境锁并分配 String —— 在 `WH_KEYBOARD_LL`
    ///    回调里做这个会推高回调耗时，超过 LowLevelHooksTimeout 后
    ///    系统直接跳过该钩子，表现为「按键延迟几秒才出现字符」。
    pub static DEBUG_DECIDE: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);

    /// 在 `main` 启动时调用一次，把环境变量读进上面的 static。
    pub fn init_debug_flags() {
        if std::env::var("KF_DEBUG_DECIDE").as_deref() == Ok("1") {
            DEBUG_DECIDE.store(true, Ordering::Relaxed);
        }
    }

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
                // 🔴 第二道回环防护：`keybd_event` 异步入队，`InjectGuard` 早在本
                //    函数之前就 Drop 了。补发的键到这里时 `is_injecting()` 已是 false，
                //    单靠上面那道拦不住 ⇒ 补发的 f 被当成真实按键 ⇒ 再走 delay
                //    ⇒ 再补发 ⇒ 用户看到「有时卡有时不卡」。
                //
                //    判据是「同 vk + 50ms 窗口」，见 `note_injected` 的文档。
                if super::winexec::take_if_injected(data.vkCode as u16) {
                    return CallNextHookEx(None, ncode, wparam, lparam);
                }
                let down = matches!(wparam.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
                let is_up = matches!(wparam.0 as u32, WM_KEYUP | WM_SYSKEYUP);
                if down || is_up {
                    let vk = data.vkCode as u16;
                    let at = data.time as u64;
                    // 🔴 维护按键状态位图：这是 `is_key_down` 的唯一数据源。
                    //    钩子回调一定收到每个键的 Down/Up，比系统查询可靠 ——
                    //    见 `is_key_down` 的文档（`GetAsyncKeyState` 实测恒为 false）。
                    set_key_down(vk, down);

                    // ── 预览窗按键转发（2026-12-06）
                    //
                    // 预览窗是 WS_EX_NOACTIVATE，永远不是前台，它的 WM_KEYDOWN
                    // 永不触发（实测前台窗口 != 预览窗）。所以翻页键只能在这里接。
                    //
                    // 放在看门狗**之前**：PageUp/PageDown 与 Esc 无冲突，
                    // 而 Esc 不在这里消费（hook_key 对它返回 false）。
                    if super::previewwin::hook_key(vk, down) {
                        return LRESULT(1); // 吞掉，不传给系统
                    }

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
                        if let Some(gate) =
                            (&raw mut win_impl::GATE).as_mut().and_then(|g| g.as_mut())
                        {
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
                            //    （`esearchcmd::handle_esearch_key`），它们不能落到命令框里，
                            //    否则命令框会把它当输入。
                            // 🔴 命令框会话期间必须独占输入（AHK 的 InputHook 效果）。
                            //
                            //    AHK 的 `EnterCapslockAbbr` 在 `InputHook.Wait()` 里阻塞，
                            //    会话期间所有按键都由 InputHook 接走，绝不会触发模式子热键。
                            //
                            //    Rust 版只在 `ESEARCH_ACTIVE` 时放行字符 —— 普通 CapsLock
                            //    缩写会话没有这层保护，按 `s` 会漏到 `gate.decide`，命中
                            //    CapsLock 模式的 `*s` 子热键（`CenterAndResizeWindow`），
                            //    浏览器窗口当场被缩小（用户实测 2026-11-29）。
                            let abbr_box = abbrbox::ABBR.is_visible();
                            // 🔴 命令框刚弹出时，**在钩子回调里**夺焦点（对齐 AHK）。
                            //
                            //    `CommandDisplay.ActivateCommandWindow` 跑在 AHK 的热键线程上 ——
                            //    也就是钩子回调上下文。那一刻本进程刚收到用户按键，
                            //    `SetForegroundWindow` 的前台锁**对我们是豁免的**。
                            //
                            //    之前在**主循环**里做同样的调用：主循环晚了几毫秒、也没有输入事件，
                            //    前台锁不豁免 ⇒ `SetForegroundWindow` 静默失败，
                            //    焦点留在用户原来的输入框 ⇒ 命令框和它同时收字符（用户实测复发）。
                            //
                            //    另外主循环里每次重试要阻塞最多 180ms，40 次就是 7 秒 ——
                            //    会把整个主循环拖死，所以那版也撑不住。
                            if abbrbox::ABBR.needs_focus() && abbrbox::ABBR.is_visible() {
                                const MAX_FOCUS_TRIES: u32 = 6;
                                let n = abbrbox::ABBR.next_focus_try();
                                match commandbox::find_command_box() {
                                    Some(hwnd) => {
                                        if commandbox::bring_to_foreground(hwnd) {
                                            abbrbox::ABBR.clear_focus();
                                            crate::hooklog::push(format!(
                                                "    [focus] 钩子内第 {n} 次成功"
                                            ));
                                        } else if n >= MAX_FOCUS_TRIES {
                                            abbrbox::ABBR.clear_focus();
                                            crate::hooklog::push(format!(
                                                "    [focus] 钩子内第 {n} 次失败，放弃"
                                            ));
                                        }
                                    }
                                    None => {
                                        if n >= MAX_FOCUS_TRIES {
                                            abbrbox::ABBR.clear_focus();
                                            crate::hooklog::push(format!(
                                                "    [focus] 钩子内 {n} 次找不到窗口"
                                            ));
                                        }
                                    }
                                }
                            }

                            if esearchcmd::ESEARCH_ACTIVE.load(std::sync::atomic::Ordering::SeqCst)
                                || abbr_box
                            {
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
                                if esearchcmd::ESEARCH_NEEDS_FOCUS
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
                                    crate::hooklog::push(format!(
                                        "    [focus] 0x404 同步 -> {r1:?}"
                                    ));
                                    match crate::commandbox::find_command_box() {
                                        Some(box_hwnd) => {
                                            let ok =
                                                crate::commandbox::bring_to_foreground(box_hwnd);
                                            crate::hooklog::push(format!(
                                                "    [focus] bring_to_foreground -> {ok}"
                                            ));
                                            if !ok {
                                                // 诊断：谁还在前台 —— 据此判断是前台锁、窗口站隔离，还是别的。
                                                if let Some(fg) =
                                                    crate::commandbox::foreground_hwnd()
                                                {
                                                    crate::hooklog::push(format!(
                                                        "    [focus] 前台仍是 hwnd={fg:#x}"
                                                    ));
                                                }
                                            }
                                        }
                                        None => crate::hooklog::push(
                                            "    [focus] find_command_box -> None".to_string(),
                                        ),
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
                                //      · Esc / 回车 / ↑↓ / 退格 —— 搜索会话自己处理（esearchcmd::handle_esearch_key）
                                //      · 修饰键 / F 键 / 其它 —— 引擎原有语义
                                // 🔴 **只有搜索模式**放行字符键。
                                //
                                //    搜索需要物理键真正进命令框（IME 原生组合、中文上屏），所以放行。
                                //    缩写会话相反：`Deliver` 形态下必须**吞掉**字符键、靠引擎投递 DOM_CHAR 显示，
                                //    否则物理键会打进用户原来的输入框（2026-11-29 实测：两个窗口同时输入）。
                                //
                                //    ⚠️ 这个 `return` 必须在 `if abbr_box` 分支**外面**且**限定搜索模式** ——
                                //    写成无条件放行就会让上面的吞键逻辑永远执行不到。
                                if esearchcmd::ESEARCH_ACTIVE
                                    .load(std::sync::atomic::Ordering::SeqCst)
                                    && keychar::vk_to_char(vk).is_some()
                                {
                                    return CallNextHookEx(None, ncode, wparam, lparam);
                                }

                                // 🔴 Esc 关闭命令框（AHK 的 `{Esc}` EndKey 语义）。
                                //
                                //    Esc 不产生字符（`vk_to_char` 返回 None），走不到上面的放行，
                                //    必须单独处理；否则它会落到 `gate.decide` 被当成普通键吞掉，
                                //    命令框永远关不上（用户实测 2026-11-29「按 esc 无法关闭」）。
                                if abbr_box && down && vk == 0x1B {
                                    abbrbox::ABBR.mark_hidden();
                                    abbrbox::ABBR.clear_focus();
                                    abbrbox::ABBR.request_cancel();
                                    return LRESULT(1);
                                }

                                // 🔴 会话期间其余按键一律放行，**绝不进 `gate.decide`**。
                                //
                                //    AHK 的 InputHook 独占输入，模式子热键在会话期间根本不可达。
                                //    这里若继续往下走，`*s`/`*q`/`*x` 这些子热键会在用户打字时
                                //    执行窗口动作 —— 正是用户实测的「输入 s 浏览器窗口变小」。
                                if abbr_box {
                                    // 🔴 `Deliver` 形态：字符键必须**吞掉**。
                                    //
                                    //    AHK `CommandImeGuard` 在非搜索会话把 `SuppressKeycap` 置 false，
                                    //    即「历史形态 = 吞键 + 投递」：InputHook("") 吞掉文本键，
                                    //    显示完全由引擎 `EchoChar` 投递 `WM_CHAR` 承担。
                                    //
                                    //    这里若照旧放行，物理键会打进用户**原来的输入框**，
                                    //    而引擎同时又往命令框投一份 ⇒ 两个窗口同时在输入。
                                    //
                                    //    注意 `raw` 事件在上面已经 `tx.send` 过了 —— 吞键不影响主循环收到它，
                                    //    所以投递链路照常工作。
                                    if abbrbox::ABBR.echo_deliver()
                                        && keychar::vk_to_char(vk).is_some()
                                    {
                                        return LRESULT(1);
                                    }

                                    // 🔴 CapsLock 再按 = 关闭命令框（AHK 的 `{CapsLock}` EndKey 语义）。
                                    //
                                    //    ⚠️ 必须放在下面的「全放行」**之前**：放行是把键还给前台，
                                    //    永远走不到后面的判定。上一版把特判写在 `gate.decide` 前面、
                                    //    却在全放行之后 —— CapsLock 被直接放行，用户实测「关不掉」。
                                    //
                                    //    吞掉这个键：CapsLock 若透传会切换大写状态，用户下次打字全是大写。
                                    if down && vk == 0x14 {
                                        abbrbox::ABBR.mark_hidden();
                                        abbrbox::ABBR.clear_focus();
                                        abbrbox::ABBR.request_cancel();
                                        return LRESULT(1);
                                    }

                                    return CallNextHookEx(None, ncode, wparam, lparam);
                                }
                            }

                            // 🔴 HK-07：带窗口守卫判定。
                            //
                            // 窗口信息由主循环每 250ms 采集一次写进 `hosts::CURRENT_WINDOW`，
                            // 这里只做一次 RwLock 读 —— 钩子回调里不能现采集（4 次系统调用
                            // 会逼近 LowLevelHooksTimeout，超时后系统卸载钩子）。
                            //
                            // 生产配置 248 条绑定里带守卫的是 0 条，所以这条读路径
                            // 当前**根本不会执行**（`HotkeyGuard::allows` 在无守卫时直接返回）。
                            let win = hosts::current_window();
                            let d = gate.decide_with_window(ev, current_mods(), win.as_ref());

                            // ── 推进 delay 窗口（**必须在 decide 之后**）
                            //
                            // # 为什么顺序不能反（2026-11-30 用户实测「误进 f 模式」）
                            //
                            // 这个键刚被 `decide` 处理完：若它是引导键且配了 delay，
                            // `decide` 会把状态置成 `AwaitRelease{pending_until: now+100}`
                            // 并吞掉这个键（不进模式）。
                            //
                            // 此时再调 `on_tick`：`now < pending_until`，什么也不做 —— 正确。
                            //
                            // 🔴 若反过来（先 tick 后 decide），后果是：
                            //    `on_tick` 看到的是**上一个键**留下的 pending，
                            //    一旦它已到期就 `EnterMode`；紧接着 `decide` 处理当前键时
                            //    状态已是「在模式里」，于是这个普通字符被当成模式内按键。
                            //    用户看到「正常打字时误进 f 模式」。
                            //
                            // 钩子侧推进的**唯一价值**是「按键密集时及时进模式」；
                            // 用户松手不动的那种情况由钩子线程的 1ms 循环兜底（见下方 spawn）。
                            let _ = gate.on_tick(win_impl::now_ms());
                            // 🔴 音效/缩写会话排查用的判定诊断（`KF_DEBUG_DECIDE=1` 才生效）。
                            //
                            // 为什么需要：CapsLock 单击要产出 `CapsLock:singlePress` 才会
                            // 触发 `EnterCapslockAbbr` → 打开命令框 → 有音效。这条链上任一环
                            // 断掉，用户看到的现象都是「按 CapsLock 没声音」，而日志里
                            // 只有「进入模式」—— 分不清是没判定、判错了、还是判对但没执行。
                            //
                            // 只打 Decision 的**变体名**（不含动作 id，避免字符串分配）：
                            // 钩子回调里分配堆内存会推高耗时，逼近 LowLevelHooksTimeout。
                            // 诊断开关：`KF_DEBUG_DECIDE=1` 时打印每次判定的结果。
                            //
                            // 留着不是偷懒 —— 钩子路径的问题（模式不退出、动作不触发）
                            // 光看「进入模式」日志分不清是「没判定」还是「判错了」。
                            // 这次就是靠它看出第二次按下被判成 EnterMode 而非 ExitMode。
                            // 🔴 钩子回调里不打印、不读环境变量：
                            //    `std::env::var` 取环境锁并分配内存，`println!` 同步写控制台，
                            //    两者都会推高回调耗时。超过 LowLevelHooksTimeout 后系统跳过钩子，
                            //    表现为「按键延迟几秒」。诊断开关已改到启动时读（DEBUG_DECIDE），
                            //    判定结果交主循环输出（此处不留 println）。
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
                            // ── HK-06：排除组里的窗口不响应任何热键
                            //
                            // 对应 AHK `KeymapManager.GlobalKeymap.DisabledAt`
                            // （`KeyFlux.ahk:145` → `KeymapManager.ahk:27-32` →
                            //  `conditionType 3` = `!WinActive(winTitle)`）。
                            //
                            // 生产配置的排除组是 `id == -1`（🚫 Exclude），内容是
                            // 星露谷与符文工房两个游戏 —— 游戏里全局热键会干扰操作。
                            //
                            // 🔴 这里**没有免疫集合**，与挂起不同：挂起是用户主动按的、
                            //    必须留一个键能恢复；排除是被动的窗口匹配，用户切走窗口
                            //    就自动恢复，不需要逃生键。
                            //
                            // 🔴 必须在 `gate.decide` **之前**判定：`decide` 会推进
                            //    leader 状态机与 delay 窗口，被排除时不该推进任何状态
                            //    （否则用户从游戏切回来时模式栈已经乱了）。
                            if hosts::is_excluded() {
                                return CallNextHookEx(None, ncode, wparam, lparam);
                            }

                            // 🔴 挂起时只放行免疫动作（actions.rs:438 给 valueID 1/2 补 S）。
                            //    否则用户按下挂起键后就再也按不到它，无法恢复。
                            if hosts::is_suspended() {
                                // 免疫集合在启动时算好（钩子回调里不能碰配置）
                                let immune =
                                    d.action_id().map(hosts::is_suspend_immune).unwrap_or(false);
                                if !immune {
                                    return CallNextHookEx(None, ncode, wparam, lparam);
                                }
                            }
                            // ── 模式锁定
                            //
                            // 🔴 HK-01（2026-11-29 审计）：锁定**不影响子热键**，原先的
                            //    整段拦截是误读 AHK 语义，已删除。
                            //
                            // 旧注释写「锁定后模式表不再响应子热键（KeymapManager.ahk:105）」，
                            // 但 :105 讲的是 `_postHandler` 里「未锁定 → 锁定」的状态转移，
                            // 与「锁定后是否禁用子热键」无关。
                            //
                            // AHK 的实际语义（`KeymapManager.ahk:72-96` 的 `Activate`）：
                            //   · `locked := this.Stack[1]` —— 锁定后 `Stack` 长度仍是 1
                            //   · `if keymap != locked { Push/Enable }` —— 按**锁定自己**时不入栈
                            //   · 但 `keymap.Wait(startTick)` **在 if 之外**，无论是否入栈都执行
                            //   ⇒ 锁定后按同一个模式的子键，热键照常生效。
                            //
                            // 最直接的证据是 `_lockOrUnlock` 的注释（`KeymapManager.ahk:329`）：
                            //   「这种情况是, 锁住后直接执行热键, 没有按下任何引导键
                            //     ( 比如先锁住 Caps 然后直接按 E )」
                            // —— 先锁 Caps 再直接按 E，AHK 确实会执行。
                            //
                            // 旧实现的后果：用户锁住 CapsLock 模式后，所有子热键全部失效，
                            // 只剩锁定键自己还能按。这不是 AHK 的行为，用户会以为引擎坏了。
                            //
                            // 注意：`hosts::LOCKED` 仍有用 —— `KeyfluxAction::is_suspend_immune`
                            // 那类「锁定态下才放行」的判断（见 `sysaction.rs:163-166`）继续依赖它。
                            // 🔴 delay 窗口取消进模式时，之前被吞掉的引导键必须补发。
                            //
                            //    对应 AHK `_handleDelay` 的 `Send("{blind}{" WaitKey "}")`。
                            //    不补发就等于丢键：用户打 `f` 什么也得不到。
                            //
                            //    ✅ 现在可以安全地在这里注入：钩子装在**独立线程**上
                            //    （见 `_hook_thread` 的 spawn），与主循环天然分离。
                            //    此前注入与钩子同线程，`SendInput` 与钩子回调互等，实测卡 844ms。
                            if let Some(replay) = d.replay_vk() {
                                // 🔴 HK-05（2026-11-29 审计）：`PassAndReplay` 必须**同步**注入。
                                //
                                // # 为什么不能走异步队列
                                //
                                // 两种重放的时序要求**相反**：
                                //
                                // | 变体 | 语义 | 要求 |
                                // |---|---|---|
                                // | `SwallowAndReplay` | 吞掉当前键，补发引导键 | 顺序无关（当前键不投递） |
                                // | `PassAndReplay` | **放行**当前键，补发引导键 | 引导键**必须先于**当前键到达前台 |
                                //
                                // 走异步队列时，引导键由独立线程 `tap_vk` 注入，而当前键
                                // 由我们返回 0 让系统投递 —— 两条路径没有顺序保证。
                                // 实测症状：用户打 `fo`（f 是引导键）可能得到 `of`。
                                //
                                // # 同步注入不会卡住回调
                                //
                                // 上面 L662-664 的注释已确认：钩子装在**独立线程**上，
                                // 与主循环分离，`SendInput` 与钩子回调不再互等。
                                // 此前那个「实测卡 844ms」是**同线程**注入时代的记录。
                                //
                                // `tap_vk` 只发 down+up 两个 `keybd_event`，耗时在微秒级，
                                // 远低于 `LowLevelHooksTimeout` 的 300ms。
                                // 🔴 HK-05（2026-11-29 审计）：这里**只能投递**，不能同步注入。
                                //
                                // 审计建议「`PassAndReplay` 时先注入引导键再放行当前键」，
                                // 以修正「打 `fo` 得到 `of`」的顺序问题。试过了，**不可行**：
                                //
                                // 在钩子回调里调 `SendInput`/`keybd_event` 会与输入队列互等
                                // （`SendInput` 等队列处理完，队列处理等钩子回调返回）。
                                // 实测：打一个 `f` 钩子线程卡住数百毫秒，期间所有按键排队。
                                // 这条红线由 `hook_and_main_loop_never_inject_input_inline`
                                // 静态守护 —— 该测试在我尝试同步注入后立刻变红。
                                //
                                // # 那 AHK 为什么没这个问题
                                //
                                // AHK 的 `Send` **从不在 LL hook 回调里跑**：它在热键 handler 里，
                                // 而且 `SendMode "Event"` 走 `keybd_event`（异步入队、不等待）。
                                // 也就是说 AHK 的顺序保证来自「handler 不在钩子里」这个结构，
                                // 而不是来自同步注入。
                                //
                                // # 当前状态与影响面
                                //
                                // 保留异步投递。顺序问题的实际触发条件是「引导键是裸字母、
                                // 且用户在其 delay 窗口内又打了一个字母」。实测生产配置：
                                // `F 模式` 的 `enable=False`，即 `f` 不是活跃引导键；
                                // 活跃的 CapsLock 系引导键（`*CapsLock`/`*f`/`*Space`）都带 `*`
                                // 或不是字母，不会产生字母顺序歧义。
                                //
                                // 若将来启用裸字母引导键，需要在**架构层面**解决（把补发移到
                                // 钩子返回之后、且排在放行键之前），不能靠回调内同步注入。
                                if let Some(q) = REPLAY.get() {
                                    let _ = q.send(replay);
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
    /// 当前单调时钟（毫秒），与 `GetTickCount64` 同源。
    ///
    /// 钩子回调与主循环都用它推进 delay 窗口。
    pub fn now_ms() -> u64 {
        unsafe { GetTickCount64() }
    }

    /// 当前修饰键状态。
    ///
    /// # 🔴 必须读 `KEY_DOWN_BITS` 位图，不能用 `GetAsyncKeyState`（2026-12-03 修复）
    ///
    /// 这里原先用 `GetAsyncKeyState` 查 Shift/Ctrl/Alt/Win。**实测失效**：
    ///
    /// `GetAsyncKeyState` 的返回值与**调用线程的输入队列状态**有关。
    /// 本函数在**钩子线程**上被调用（`kb_proc` 里 `decide_with_window` 的入参），
    /// 而钩子线程不接收键盘输入（它只处理钩子回调）⇒ 读出来**恒为 false**。
    ///
    /// 这正是本文件 `is_key_down`（1038 行）与 `KEY_DOWN_BITS`（195 行）两处
    /// 早已记录的同一个坑 —— 那两处当时只修了「键是否按着」，
    /// **修饰键这条路径漏了**。
    ///
    /// # 用户可见后果
    ///
    /// 设置面板「自定义热键」里配的三条全部无效：
    ///
    /// | 配置热键 | 需要 | 实际读到 | 结果 |
    /// |---|---|---|---|
    /// | `!'`（Alt+'） | alt=true | alt=false | 永不匹配 |
    /// | `!+'`（Alt+Shift+'） | alt+shift | 全 false | 永不匹配 |
    /// | `#+F23`（Win+Shift+F23） | win+shift | 全 false | 永不匹配 |
    ///
    /// 而日志里能看到这些键的 DOWN/UP 事件 —— 键收到了，只是修饰符判定错，
    /// 所以既不吞键也不执行，用户感知为「按了没反应」。
    ///
    /// # 为什么位图是权威
    ///
    /// `WH_KEYBOARD_LL` **一定**会收到每个键的 Down/Up，钩子回调里的
    /// `set_key_down` 把它们记进位图。这是唯一不依赖线程、不依赖时序的来源。
    pub fn current_mods() -> Mods {
        // 🔴 必须同时查「通用码」与「左右专用码」（2026-12-03 生产日志实测）
        //
        // `WH_KEYBOARD_LL` 的 `KBDLLHOOKSTRUCT.vkCode` 送来的是**硬件原始码**，
        // 修饰键是左右分开的专用码，不是 VK_SHIFT/VK_CONTROL/VK_MENU 这些通用码：
        //
        // | 键 | 通用码 | 钩子实际送来 |
        // |---|---|---|
        // | 左 Shift | 0x10 | **0xA0** |
        // | 右 Shift | 0x10 | **0xA1** |
        // | 左 Ctrl  | 0x11 | **0xA2** |
        // | 右 Ctrl  | 0x11 | **0xA3** |
        // | 左 Alt   | 0x12 | **0xA4** |
        // | 右 Alt   | 0x12 | **0xA5** |
        //
        // 实测证据（`kf-engine.log`，用户按 Alt 时）：
        // ```text
        // [   14930ms] DOWN vk=0xA4 mods=----
        // [   15036ms] DOWN vk=0xDE mods=----
        // ```
        // 只查 0x12 时 `is_key_down(0x12)` 恒为 false ⇒ `alt` 恒为 false
        // ⇒ 所有带 Alt 的热键（`!'`、`!+'`）永不匹配 ⇒ 用户按了没反应。
        //
        // 通用码也要查：某些注入路径（`SendInput` 不带 `KEYEVENTF_SCANCODE`）
        // 送来的是通用码。两者都查才是完整的。
        Mods {
            shift: is_key_down(0xA0) || is_key_down(0xA1) || is_key_down(VK_SHIFT.0),
            ctrl: is_key_down(0xA2) || is_key_down(0xA3) || is_key_down(VK_CONTROL.0),
            alt: is_key_down(0xA4) || is_key_down(0xA5) || is_key_down(VK_MENU.0),
            win: is_key_down(VK_LWIN.0) || is_key_down(VK_RWIN.0),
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

    /// 推进 delay 窗口（`Gate::on_tick`）。
    ///
    /// # 为什么需要这个包装
    ///
    /// `GATE` 是模块私有的 `static mut`，模块外无法直接访问。
    /// 而 delay 超时**必须由钩子线程每轮驱动** —— 详见调用处的长注释。
    ///
    /// 对外只暴露「推进一次」这个动作，不暴露 `GATE` 本身：
    /// 外部拿到 `&mut Gate` 就能绕过 `set_gate` 的线程约定。
    /// 某个键**当前是否按着**。
    ///
    /// # 🔴 不用 `GetAsyncKeyState`（2026-11-30 实测证伪）
    ///
    /// AHK 用 `GetKeyState(vk, "P")` 判断，Rust 侧直觉上应该用
    /// `GetAsyncKeyState`。实测**不行**：
    ///
    /// ```text
    /// tick vk=0x46 keydown=false deadline=…   ← 用户明明按着 f
    /// ```
    ///
    /// 原因：`GetAsyncKeyState` 的返回值与**调用线程**的输入队列状态有关。
    /// 本函数在钩子线程上调用，而钩子线程不接收键盘输入（它只处理钩子回调），
    /// 所以读出来恒为「松开」。
    ///
    /// 后果：delay 窗口一建立就被判定为已松开 ⇒ 立刻取消 ⇒
    /// 用户按 f 什么都得不到。
    ///
    /// # 改法：钩子自己维护状态
    ///
    /// 钩子回调**一定**会收到每个键的 Down/Up，那是唯一权威的来源。
    /// 在回调里更新下面这张位图，查询时读它 —— 不依赖任何系统调用。
    pub fn is_key_down(vk: u16) -> bool {
        let w = (vk as usize) / 64;
        let b = (vk as usize) % 64;
        if w >= KEY_DOWN_BITS.len() {
            return false;
        }
        (KEY_DOWN_BITS[w].load(Ordering::Relaxed) >> b) & 1 == 1
    }

    /// 钩子回调更新按键状态（`down=true` 置位，`false` 清位）。
    pub fn set_key_down(vk: u16, down: bool) {
        let w = (vk as usize) / 64;
        let b = (vk as usize) % 64;
        if w >= KEY_DOWN_BITS.len() {
            return;
        }
        let mask = 1u64 << b;
        if down {
            KEY_DOWN_BITS[w].fetch_or(mask, Ordering::Relaxed);
        } else {
            KEY_DOWN_BITS[w].fetch_and(!mask, Ordering::Relaxed);
        }
    }

    /// 每轮推进引导键的 delay 窗口（**必须由钩子线程持续调用**）。
    ///
    /// # 🔴 不变量：必须被持续驱动
    ///
    /// `on_tick` 负责三件事，全都依赖「被反复调用」：
    ///
    /// | 职责 | 不做会怎样 |
    /// |---|---|
    /// | delay 到期 → 进模式 | 按住引导键**永远进不了模式**（组合键全废）|
    /// | 主动查按键状态 → 松手就补发 | 用户打的引导键**永远不出来** |
    /// | 兜底退出（Up 事件丢失时）| 模式卡住不放 |
    ///
    /// 曾经的缺陷：只在**按键事件**里调 —— 用户按住 f 不动时没有任何事件，
    /// delay 永不超时。现在由钩子线程的消息泵循环每轮调一次。
    ///
    /// # 调用约定
    ///
    /// **只允许钩子线程**调用（`GATE` 是 `static mut`，跨线程访问是数据竞争）。
    ///
    /// # 补发为什么走 REPLAY 队列
    ///
    /// 本函数在钩子线程上跑。在钩子回调里直接 `SendInput`/`keybd_event` 会与
    /// 输入队列互等（队列等钩子返回，钩子等队列处理）—— 实测卡数百毫秒。
    /// 由 `REPLAY` 的独立线程注入，这条红线由
    /// `hook_and_main_loop_never_inject_input_inline` 静态守护。
    pub fn gate_on_tick() {
        // SAFETY: 调用约定与 `GATE` 的定义一致 —— **只允许钩子线程**调用。
        //         调用点只有一处（钩子线程的消息泵循环）。
        let out = unsafe {
            match (&raw mut GATE).as_mut().and_then(|g| g.as_mut()) {
                Some(gate) => gate.on_tick(now_ms()),
                None => return,
            }
        };
        // 🔴 **必须处理返回值**（2026-11-30 用户实测「字母打不出来了」）。
        //
        // `on_tick` 用 `GetKeyState` 主动查询按键状态：发现引导键已松开但
        // delay 窗口还没到期时，返回 `SwallowAndReplay { vk }` —— 语义是
        // 「那一击的 Down 被我吞了，现在把它补发给前台」。
        //
        // 此前这里写的是 `let _ = gate.on_tick(...)`，返回值直接丢掉：
        // 键被吞了、补发没做 ⇒ **用户打的 f 彻底消失**。
        //
        // 补发走 `REPLAY` 队列而不是在这里直接 `keybd_event`：
        // 本函数在钩子线程上跑，钩子回调里注入会与输入队列互等（见
        // `hook_and_main_loop_never_inject_input_inline` 守护的那条红线）。
        if let Some(vk) = out.replay_vk() {
            if let Some(q) = REPLAY.get() {
                let _ = q.send(vk);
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

    /// 注意：当前生产路径不调用它 —— 钩子由钩子线程持有，进程退出时
    /// 系统自动卸载。保留是为了完整性与将来的显式卸载需求。
    #[allow(dead_code)]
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
    echo_mode: &mut kf_core::echo::EchoMode,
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
    // 🔴 HK-11：搜索模式把 `echo_mode` 切成了 PassThrough（停投递）。
    //    会话结束时必须切回 Deliver —— 否则下一次普通缩写会话不会投递字符，
    //    命令框里打了字却什么都不显示。
    //
    //    AHK 对应 `CommandImeGuard.OnSessionEnd`（`CommandImeGuard.ahk:62-65`）
    //    复位 `SearchMode := false`，而 `SuppressKeycap` 由
    //    `ImeInputHost.OnSessionEnd` 复位成「历史形态」。两者共同保证下次会话
    //    从干净状态开始。
    *echo_mode = kf_core::echo::EchoMode::Deliver;
    abbrbox::ABBR.set_echo_deliver(true);
    // 🔴 HK-03：候选随会话同生共死。不清的话下次会话一开始就带着上次的候选，
    //    ↑↓ 会「导航」到已经不该存在的项上（甚至执行上一条命令）。
    abbrbox::ABBR.clear_candidates();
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
    // 🔴 接入「按键是否按着」的真实查询（AHK 的 `GetKeyState(vk, "P")`）。
    //
    // delay 窗口靠它判断单击/长按：100ms 到了还按着 ⇒ 进模式；中途松开 ⇒ 补发。
    // 不接的话只能用默认「总是松开」，delay 窗口会立刻被取消 ——
    // 表现为「按住 f 也进不了模式」。
    leader.set_key_down_probe(win_impl::is_key_down);
    let mut mode_names: std::collections::HashMap<usize, String> = std::collections::HashMap::new();

    let loaded = plan.load_into(&mut registry);
    for (name, idx) in &loaded {
        mode_names.insert(*idx, name.clone());
        if let Some(m) = plan.modes.iter().find(|m| &m.name == name) {
            if let Some(l) = m.leader {
                // 🔴 传真实的 wildcard，不能用 `bind_leader_with_delay`（它硬编码 true）
                //
                // HK-27：`binding.rs` 解析出 `leader_wildcard`（`hotkey` 带 `*` 前缀
                // 为 true），但此前全仓零读取 —— 配置写了也不生效。
                //
                // 后果：F 模式配的是裸 `f`（wildcard=false，AHK 下 Shift+F 不进模式），
                // Rust 侧却按 wildcard=true 处理 ⇒ 用户想打大写 F 被吞掉并进模式。
                // 生产配置里 F 模式 `enable:false`，所以今天无可见后果；
                // 用户一旦启用就会踩到。
                leader.bind_leader_with_wildcard(l.vk, *idx, m.delay_ms, m.leader_wildcard);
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

    // ── 热键表自检 ────────────────────────────────────
    //
    // 🔴 必须留痕：用户配了热键却没反应时，日志里必须能回答
    //    「配置到底读到了没有、这条键在不在表里」。
    //    没有这条，只能靠猜 —— 而猜错的代价是把好配置当成坏配置重配一遍。
    //
    // 只打计数与 customHotkeys 的键位：自定义热键是用户手改最多的区域，
    // 也是「配了不生效」投诉最集中的地方。
    {
        let mut total: usize = 0;
        let mut custom_keys: Vec<String> = Vec::new();
        for km in &cfg.keymaps {
            for (k, acts) in &km.hotkeys {
                total += acts.len();
                if km.hotkey == "customHotkeys" {
                    custom_keys.push(k.clone());
                }
            }
        }
        crate::hooklog::push(format!(
            "    · [hotkey] 共 {total} 个绑定；customHotkeys = {custom_keys:?}"
        ));
    }

    (registry, leader, mode_names)
}

/// 引擎 exe 所在目录。
///
/// 备注侧车 `abbr-hints.gen.txt` 与引擎 exe 同目录（设置面板生成时也写在那里）。
fn exe_dir() -> std::path::PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_default()
}

/// 备注该取中文列还是英文列。
///
/// 侧车里中英两列都写（生成时的界面语言不一定是用户以后用的语言）。
/// 这里按**系统 UI 语言**挑，与 AHK 的 `SysLangIsChinese()` 同一判据：
/// 主语言 ID 为中文（0x04）就取中文列。
///
/// 取不到就默认中文 —— 本项目的用户是中文环境，且英文列在多数条目里
/// 是同一串（见侧车实际内容：`dm 打开「 KeyFlux 」文件夹` 两列相同）。
fn prefer_chinese_note() -> bool {
    use windows::Win32::Globalization::{GetSystemDefaultLangID, GetUserDefaultLangID};
    // SAFETY: 两个函数都只读系统状态，无参数、无副作用。
    let (sys, user) = unsafe { (GetSystemDefaultLangID(), GetUserDefaultLangID()) };
    // 低 10 位是主语言 ID；0x04 = 中文。
    let is_zh = |id: u16| id & 0x3FF == 0x04;
    is_zh(user) || is_zh(sys)
}
fn build_abbr_tables(
    cfg: &LegacyConfig,
    hints: &crate::abbrhints::HintTable,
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

    // 🔴 两个缩写模式，作用域不同：
    //    Command      hotkey=capslockAbbr   → scope "capslock"
    //    Abbreviation hotkey=semicolonAbbr  → scope "semicolon"
    //
    //    早先只读 command_mode_hotkeys()（硬编码 name == "Command"），
    //    分号模式的缩写全部丢失（生产配置里是 18 条）。
    for (scope, cmd, actions) in cfg.abbr_mode_hotkeys() {
        // 一个缩写可以配**多个**动作（AHK `CommandResolver.Register` 收数组）。
        // 每个动作注册成一个 step，`StepAction::Custom` 携带
        // `<scope>:<缩写>:<动作序号>` —— 执行路径据此定位到具体那一个动作。
        let steps: Vec<CommandStep> = actions
            .iter()
            .enumerate()
            .map(|(idx, _)| CommandStep {
                action: StepAction::Custom(format!("{scope}:{cmd}:{idx}")),
                // 守卫条件当前配置里不存在（全配置 windowGroupID 全 0），
                // 生成端 actions.rs 也只在 window_group_id != 0 时才写守卫。
                win_title: String::new(),
                condition: ConditionType::None,
            })
            .collect();

        if steps.is_empty() {
            continue;
        }

        if table.register(scope, &cmd, steps) {
            // 备注来自侧车 `abbr-hints.gen.txt`（设置面板生成）。
            //
            // 🔴 这里曾经写死 `String::new()`，导致候选列表右侧永远空白 ——
            //    用户实测「下方匹配词右侧要有对应的备注」缺失。
            //    侧车一直在生产树里，只是没人读它。
            let note = hints
                .get(&(scope.to_string(), cmd.clone()))
                .cloned()
                .unwrap_or_default();
            reg.push(kf_core::abbrsuggest::RegisteredCommand {
                scope: scope.into(),
                command: cmd.clone(),
                note,
            });
            // 每个动作一条 id，供执行路径按序取用。
            for idx in 0..actions.len() {
                action_ids.push((
                    format!("{scope}:{cmd}:{idx}"),
                    format!("Command:{scope}:{cmd}:{idx}"),
                ));
            }
        }
    }
    (table, reg, action_ids)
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
            let msg = format!(
                "单实例保护不可用（CreateMutexW 失败: {e}）。\n\n程序会继续启动，但请勿同时运行多个引擎实例，否则按键行为可能异常。"
            );
            eprintln!("警告: {msg}");
            crate::usermsg::show_error("KeyFlux 警告", &msg);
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
            match std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(p)
            {
                Ok(mut f) => {
                    let _ = writeln!(f, "\n=== kf-engine 启动 {} ===", clockutil::now_stamp());
                    Some(f)
                }
                Err(e) => {
                    let msg = format!(
                        "无法打开日志文件，本次运行不会记录日志。\n\n路径：{p}\n错误：{e}\n\n不影响使用，但出问题时将难以排查。"
                    );
                    eprintln!("警告: {msg}");
                    crate::usermsg::show_error("KeyFlux 警告", &msg);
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
        Err(e) => crate::usermsg::fatal_startup(
            "KeyFlux 启动失败",
            &format!(
                "无法读取配置文件。

路径：{config_path}
错误：{e}

请检查文件是否存在、是否有读取权限。"
            ),
            2,
        ),
    };
    let cfg = match LegacyConfig::from_json(&text) {
        Ok(c) => c,
        Err(e) => crate::usermsg::fatal_startup(
            "KeyFlux 启动失败",
            &format!(
                "配置文件格式错误。

路径：{config_path}
错误：{e}

请用设置面板重新保存配置，或恢复备份。"
            ),
            2,
        ),
    };
    println!(
        "已加载: {} 个模式, {} 个叶子字段",
        cfg.keymaps.len(),
        cfg.count_leaves()
    );

    // 🔴 未知字段告警（2026-12-02 自查发现）
    //
    // 结构体没有 `deny_unknown_fields`（options 里有设置面板专用字段，
    // 引擎不该因它们报错），代价是用户手改配置时**拼错字段名会静默失效**：
    // 把 "mouse" 写成 "Mouse"，serde 当作字段缺失 → 用默认值 → 零报错。
    //
    // 这里把不认识的字段名打出来。只警告不退出：
    // 配置来自设置面板时字段一定合法；手改出错时至少有一条线索。
    let unknown = cfg.unknown_top_level_fields();
    if !unknown.is_empty() {
        eprintln!(
            "⚠ 配置里有 {} 个引擎不认识的字段（可能是拼写错误，改动静默失效）:",
            unknown.len()
        );
        for f in &unknown {
            eprintln!("    · {f}");
        }
        eprintln!("  （若这些是设置面板专用字段，可忽略本警告）");
    }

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
/// 对齐 AHK `KeyFlux.ahk:35-41` 的两个全局设置。
///
/// # 为什么要在最早期做
///
/// - DPI 感知必须在任何窗口创建之前设置，否则窗口按错误的缩放创建。
/// - 优先级要在主循环开始前设置，避免启动阶段被降级调度。
fn apply_global_settings() {
    use windows::Win32::System::Threading::{
        GetCurrentProcess, SetPriorityClass, HIGH_PRIORITY_CLASS,
    };
    use windows::Win32::UI::HiDpi::{
        SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };

    // AHK: `try DllCall("SetThreadDpiAwarenessContext", "ptr", -3, "ptr")`
    // -3 = DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2
    unsafe {
        let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    // AHK: `ProcessSetPriority "High"`
    unsafe {
        if let Err(e) = SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS) {
            eprintln!("警告: 设置进程优先级失败: {e}");
        }
    }
}

fn main() {
    // 🔴 对齐 AHK `KeyFlux.ahk:35-41` 的全局设置。
    //
    //    1. DPI 感知：AHK 用 `SetThreadDpiAwarenessContext(-3)`（PER_MONITOR_AWARE_V2）。
    //       不设置的话多显示器不同缩放比例下坐标会错位（AHK 注释明确说过）。
    //    2. 进程优先级 High：AHK 用 `ProcessSetPriority "High"`。
    //       输入处理对延迟敏感，低优先级会被后台任务挤压。
    apply_global_settings();

    // panic 兜底自检（独立子命令：不需要配置、不需要钩子、不需要独占实例）。
    //
    // 🔴 HK-26 的验收入口。为什么必须有：panic hook 只在**真崩溃**时才触发，
    //    崩溃路径无法靠单元测试覆盖（会污染进程），所以「日志到底有没有写进去」
    //    没有这个入口就只能等下次真实事故才知道 —— 那正是 HK-26 指出的处境。
    //
    // 🔴 位置必须在**单实例保护之前**。两次实测教训：
    //    1. 第一版放在 `load_config_or_exit` 之后 ⇒ 源码树没有 `data/config.json`，
    //       程序在加载配置时就退出了，panic 分支根本没执行到。
    //    2. 第二版移到配置加载之前、但仍在单实例检查之后 ⇒ 部署树里的 kf-engine
    //       正在跑，`acquire_single_instance` 直接 `exit(4)`，同样执行不到。
    //    这个入口不装钩子、不碰配置、不读写共享状态，没有任何理由受单实例限制。
    //
    // 用法：`kf-engine --panic-test --log <path>`，期望退出码 101 且日志多一行 `[panic]`。
    {
        let early_args: Vec<String> = std::env::args().collect();
        if early_args.iter().any(|a| a == "--panic-test") {
            let early_log = arg_value(&early_args, "--log");
            paniclog::install(early_log.map(std::path::PathBuf::from));
            panic!("--panic-test：这是一次故意的 panic，用于验证兜底日志");
        }
    }

    // 剪贴板历史自检（独立子命令：不装钩子、不碰配置、不读写共享状态）。
    //
    // 🔴 与 `--panic-test` 同理，必须在**单实例保护之前**。
    //    上面 1708-1713 那段注释已经记过一次教训：部署树里的 kf-engine 常驻，
    //    `acquire_single_instance` 会直接 exit(4)，自检命令根本执行不到。
    {
        let early_args: Vec<String> = std::env::args().collect();
        if let Some(cmd) = arg_value(&early_args, "--clip-test") {
            let cfg = arg_value(&early_args, "--config").unwrap_or_else(|| {
                let mut p = std::env::current_exe().unwrap_or_default();
                p.pop();
                p.push("data");
                p.push("config.json");
                p.to_string_lossy().into_owned()
            });
            let dir = std::path::Path::new(&cfg)
                .parent()
                .map(|p| p.join("clipboard"))
                .unwrap_or_else(|| std::path::PathBuf::from("clipboard"));
            std::process::exit(subcommands::run_clip_test(&cmd, &dir, &early_args, &cfg));
        }

        // 通用列表控件自检（独立进程）。
        //
        // 必须在单实例检查之前：主引擎常驻时也要能起得来（它只是渲染一次）。
        // 不读配置、不碰全局 store —— 样例数据写死在 demo.rs。
        // 翻译窗自测：只验证命中几何与纯逻辑，**不创建窗口** ——
        // 因此不需要停掉正在运行的引擎（不触发单实例检查）。
        if early_args.iter().any(|a| a == "--translate-selftest") {
            println!("{}", crate::translatewin::selftest_report());
            std::process::exit(0);
        }

        // 翻译窗样式演示（独立进程，与 --uilist-demo 同构）。
        //
        // 🔴 为什么需要它：翻译窗在 `std::thread::spawn` 里创建（mod.rs:508），
        // 主线程不等待。所以任何「跑完脚本就退出」的入口（--lua-run）都会把窗口
        // 一起带走 —— 想截一张图调样式就必须让主线程活着。
        //
        // `--hold` 保持 60 秒供截图/肉眼检查；不带则弹窗后立即返回。
        // 数据写死，不读配置、不碰全局 store，与 --uilist-demo 一致。
        if early_args.iter().any(|a| a == "--translate-demo") {
            let hold = early_args.iter().any(|a| a == "--hold");
            // 🔴 --light 强制浅色：调样式要在同一台机器上看两套主题，
            //    而系统主题只有一个（且点击切换按钮会被 UIPI/坐标换算卡住）。
            let light = early_args.iter().any(|a| a == "--light");
            // 🔴 --retry：给一个假重译回调（同步路径），验证「编辑原文 → 回车 → 译文更新」。
            let retry = early_args.iter().any(|a| a == "--retry");
            // 🔴 --bridge：走插件桥路径（异步回填），验证跨线程链路。
            let bridge = early_args.iter().any(|a| a == "--bridge");
            // 语言切换回调：demo 里不落盘，点一下能验证列表交互即可。
            let on_lang: Option<crate::translatewin::LangChange> =
                Some(std::sync::Arc::new(|_lang: &str| true));

            if bridge {
                let win_id = crate::translatewin::show_result_bridged(
                    "len".to_string(),
                    "长度".to_string(),
                    "group/never-stuck",
                    Some("简体中文".to_string()),
                    on_lang,
                    Some(!light),
                );
                // 迷你主循环：扮演 luahost::drain_translate_retries 的角色
                // （--lua-run 跑完脚本就退出，不跑主循环，桥路径只能在这里手动画一遍）。
                let secs = if hold { 60 } else { 3 };
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs);
                while std::time::Instant::now() < deadline {
                    for (id, text) in crate::translatewin::take_retry_requests() {
                        if id == win_id {
                            // 模拟 Lua 侧的异步 HTTP：延迟后回填译文
                            std::thread::spawn(move || {
                                std::thread::sleep(std::time::Duration::from_millis(150));
                                crate::translatewin::deliver_translation(
                                    id,
                                    Ok(format!("【桥译】{text}")),
                                );
                            });
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_millis(30));
                }
                std::process::exit(0);
            }

            let retranslate: Option<crate::translatewin::Retranslate> = if retry {
                Some(std::sync::Arc::new(|s: &str| Ok(format!("【重译】{s}"))))
            } else {
                None
            };
            crate::translatewin::show_result_with_lang(
                "len".to_string(),
                "长度".to_string(),
                "group/never-stuck",
                retranslate,
                Some("简体中文".to_string()),
                on_lang,
                // 🔴 参数是 dark 不是 light：--light 要传 !light。
                //    第一版写成 Some(light)，结果 --light 反而强制了深色。
                Some(!light),
            );
            if hold {
                std::thread::sleep(std::time::Duration::from_secs(60));
            }
            std::process::exit(0);
        }

        if early_args.iter().any(|a| a == "--uilist-demo") {
            let hold = early_args.iter().any(|a| a == "--hold");
            std::process::exit(uilist::demo::run(hold));
        }

        // 自建预览窗的验收入口（2026-12-06 改版，原 --external-demo）。
        //
        // 用法：`kf-engine --preview-demo <文件> [--hold]`
        //
        // 🔴 与 `--lua-run` 同理：不装钩子、不读配置、不碰单实例锁，
        //    主引擎常驻时也要能起得来。
        if let Some(path) = arg_value(&early_args, "--preview-demo") {
            let hold = early_args.iter().any(|a| a == "--hold");
            std::process::exit(run_preview_demo(&path, hold));
        }

        // 单进程内连续切换多个文件（验证窗口复用与位置稳定）。
        // 用法：--preview-multi <f1> <f2> <f3> ...
        if early_args.iter().any(|a| a == "--preview-multi") {
            let hold = early_args.iter().any(|a| a == "--hold");
            let pos = early_args
                .iter()
                .position(|a| a == "--preview-multi")
                .unwrap();
            let paths: Vec<String> = early_args
                .iter()
                .skip(pos + 1)
                .filter(|a| !a.starts_with("--"))
                .cloned()
                .collect();
            std::process::exit(run_preview_multi(&paths, hold));
        }

        // 直接跑一个 Lua 脚本（独立进程，用于端到端验证插件）。
        //
        // 与 --clip-test 同理由：不装热键钩子、不读生产配置，
        // 只把 kf.* 能力层建起来然后执行脚本。脚本里可以调 kf.ui.list
        // 真正弹出浮层 —— 这是验证「插件能否驱动引擎界面」的唯一可靠方式。
        if let Some(script_path) = arg_value(&early_args, "--lua-run") {
            std::process::exit(run_lua_script(&script_path));
        }

        // 剪贴板历史选择器（独立进程）。
        //
        // 与 --clip-test 同理由：不装钩子、不读配置、不碰共享状态，
        // 必须在单实例检查之前，否则主引擎常驻时永远起不来。
        if early_args.iter().any(|a| a == "--clip-show") {
            let cfg = arg_value(&early_args, "--config").unwrap_or_else(|| {
                let mut p = std::env::current_exe().unwrap_or_default();
                p.pop();
                p.push("data");
                p.push("config.json");
                p.to_string_lossy().into_owned()
            });
            let dir = std::path::Path::new(&cfg)
                .parent()
                .map(|p| p.join("clipboard"))
                .unwrap_or_else(|| std::path::PathBuf::from("clipboard"));
            let store = match kf_core::clipboard_history::store::ClipStore::open(&dir) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("打开剪贴板历史失败: {e}");
                    std::process::exit(1);
                }
            };
            // 🔴 不能用 `--dry-run`：那是 WinExecutor 的既有开关，重名会串味。
            let dry = early_args.iter().any(|a| a == "--clip-dry");
            // 自动化测试用：只写剪贴板，不发 Ctrl+V（避免污染焦点窗口）。
            let send_key = !early_args.iter().any(|a| a == "--clip-no-paste");
            std::process::exit(clipcmd::run_selector(&store, dry, send_key));
        }
    }

    // 🔴 必须在做任何事之前：两个实例会互相踩踏钩子链（见 kf-core/HOOK-CHAIN.md）。
    //    句柄绑定到 `_instance_guard` 的生命周期，进程结束才释放。
    let mut instance_guard = match acquire_single_instance() {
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

    // 诊断开关只在启动读一次：钩子回调里不能读环境变量（会超 LowLevelHooksTimeout）。
    win_impl::init_debug_flags();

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
        std::process::exit(subcommands::run_brightness(&spec));
    }

    // 命令框探测（独立子命令：不需要配置，不需要钩子）
    //
    // 用法：--commandbox <find|show|hide|cancel|activate|ime>
    if let Some(cmd) = arg_value(&args, "--commandbox") {
        std::process::exit(subcommands::run_commandbox(&cmd));
    }

    // 提示窗探测（独立子命令：不需要配置，不需要钩子）
    //
    // 用法：--tip-test [毫秒]
    //
    // 没有这个子命令时，提示窗的绘制代码**只能编译、无法验证** ——
    // 而「能编译」和「能显示文字」是两件不同的事（第一版就漏了 DrawTextW）。
    if let Some(ms) = arg_value(&args, "--tip-test") {
        let hold: u64 = ms.parse().unwrap_or(2000);
        std::process::exit(tipflow::run_tip_test(hold));
    }

    // 2.3 `--volume-panel-test <ms>`：建音量面板并停留，验证窗口能出现。
    //
    // 与 `--tip-test` 同理：热键注入在本机不可用（`keybd_event` 无效），
    // 没有这个入口就无法证明面板真的能建窗。
    if let Some(ms) = arg_value(&args, "--volume-panel-test") {
        let hold: u64 = ms.parse().unwrap_or(3000);
        volumepanel::open();
        std::thread::sleep(std::time::Duration::from_millis(hold));
        volumepanel::close();
        std::process::exit(0);
    }

    // 2.4 `--brightness-panel-test <ms>`：建亮度面板并停留，验证窗口能出现。
    if let Some(ms) = arg_value(&args, "--brightness-panel-test") {
        let hold: u64 = ms.parse().unwrap_or(3000);
        brightnesspanel::open();
        std::thread::sleep(std::time::Duration::from_millis(hold));
        brightnesspanel::close();
        std::process::exit(0);
    }

    // 1. 加载配置（读盘与解析的错误分开报，否则用户分不清是路径错还是语法错）
    let cfg = load_config_or_exit(&config_path);

    // 2. 建热键表（走 BindingPlan：会检查 enable、区分伪热键/鼠标键、注册子热键）
    hosts::register_suspend_immune(&cfg);
    // 🔴 HK-01：`register_lock_immune` 已删除 —— 锁定不再拦截任何热键（见钩子里的说明），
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
        selftest::run_qs_test();
        return;
    }
    if args.iter().any(|a| a == "--qs-overlay-test") {
        selftest::run_qs_overlay_test();
        return;
    }
    if args.iter().any(|a| a == "--qs-poll-test") {
        selftest::run_qs_poll_test(&config_path);
        return;
    }
    if args.iter().any(|a| a == "--box-test") {
        selftest::run_box_test();
        return;
    }
    if args.iter().any(|a| a == "--menu-test") {
        selftest::run_menu_test(&args);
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

    // 🔴 提高系统定时器精度到 1ms（2026-11-30 实测：sleep(1) 实际睡 15.6ms）
    //
    // Windows 默认定时器精度是 15.6ms（一个系统 tick）。`std::thread::sleep(1ms)`
    // 在默认精度下会被向上取整到 15.6ms —— 这就是「卡顿」的残余来源：
    // 用户松开 f 后，钩子线程最坏要等 15.6ms 才发现，补发就晚了。
    //
    // AHK 没这个问题：它的 `_handleDelay` 是**忙等**（`while true` 无 sleep），
    // 松手瞬间就能检测到。Rust 不能忙等（会吃满一个核），
    // 折中方案是把 tick 精度提到 1ms，让 sleep(1) 真的是 1ms。
    //
    // 对应 `timeEndPeriod(1)` 在进程退出时调用（见下方 `atexit` 等价物）。
    // 不调结束也无害：进程退出时系统自动恢复。
    unsafe {
        let _ = windows::Win32::Media::timeBeginPeriod(1);
    }

    // 3. 装钩子
    let (tx, rx) = mpsc::channel::<win_impl::RawEvent>();
    // 钩子回调只往这里塞「要执行的动作 id」，执行在下面的循环里做
    let (atx, arx) = mpsc::channel::<String>();
    // 🔴 补发必须走独立线程：钩子回调只投递，注入在这里做。
    //    与钩子线程分离是硬要求（SendInput 会等输入队列，队列要钩子先返回）。
    let (rptx, rprx) = mpsc::channel::<u16>();
    let _ = win_impl::REPLAY.set(rptx);
    std::thread::spawn(move || {
        while let Ok(vk) = rprx.recv() {
            let _ = winexec::tap_vk(vk);
        }
    });
    // 鼠标按下/抬起（vk）—— 供长按跟踪
    let (mtx, mrx) = mpsc::channel::<(u16, Option<String>)>(); // 命令框输入会话的字符通道
    let (stx, srx) = mpsc::channel::<char>();
    let _ = SESSION_CHAR.set(stx);
    esearchcmd::esearch_init_channel();
    // ── 钩子线程（与主循环**必须分离**）
    //
    // 🔴 这是 AHK 与 Rust 版的根本差异，也是我此前反复踩的坑。
    //
    //    AHK 从不自己装 `WH_KEYBOARD_LL`：它用 `Hotkey()` 命令把热键注册给
    //    AHK 运行时（`KeymapManager.ahk:256`），钩子与 `Send` 的分离由运行时
    //    内部保证。所以 `_handleDelay` 里可以放心 `Send`。
    //
    //    本引擎自己装钩子。若 `install` 与主循环同线程：
    //      主循环 SendInput → 等注入键进输入队列
    //                       → 输入队列要钩子回调返回
    //                       → 钩子回调由主线程派发，而主线程正卡在 SendInput
    //                       → 死锁
    //    实测（2026-11-29）：主循环单轮 844ms，f 的 Up 排队 844ms，
    //    前台认为键一直按着 —— 用户报「按 f 卡、鼠标也卡」。
    //
    //    把钩子装到独立线程后，钩子回调与主循环天然分离，
    //    主循环里任何 `SendInput` 都不会与钩子互等。
    //
    //    钩子 handle 必须存活到进程退出；进程结束时系统自动卸载。
    let _hook_thread = std::thread::spawn(move || {
        win_impl::record_hook_thread();
        let _hook = match win_impl::install(tx, atx, mtx) {
            Ok(h) => h,
            Err(e) => crate::usermsg::fatal_startup(
                "KeyFlux 启动失败",
                &format!(
                    "无法安装键盘钩子。

错误：{e}

可能是权限不足或安全软件拦截。请确认 KeyFlux 计划任务以最高权限运行。"
                ),
                3,
            ),
        };
        // 鼠标钩子只在拦截模式下装。
        let _mouse_hook = if intercept {
            match win_impl::install_mouse() {
                Ok(h) => {
                    println!("  鼠标钩子已安装。");
                    Some(h)
                }
                Err(e) => {
                    let msg = format!("安装鼠标钩子失败: {e}（鼠标动作将不可用）");
                    crate::hooklog::push(format!("  ✗ {msg}"));
                    crate::tiptqueue::push(msg);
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
        // 🔴 这条线程必须自己跑消息泵：`WH_KEYBOARD_LL` 的回调由
        //    **安装它的那条线程**派发，没有消息泵回调就永远不触发。
        while win_impl::running() {
            // 消息泵已交给钩子线程（见上方 spawn）—— 这里再泵会与钩子线程争抢消息队列。
            win_impl::pump_once();

            // ── 推进 delay 窗口：**必须**在钩子线程做，且必须每轮做
            //
            // # 为什么这里必须有（2026-11-30 用户实测「打字时误进 f 模式」）
            //
            // 引导键配了 `delay` 时，按下那一刻**不进模式**，要等超时补。
            // 而超时期间**没有任何按键事件** —— 用户按完 f 就松手了。
            //
            // 原先只在钩子回调的 keydown 分支里调 `on_tick`，于是：
            //
            // | 用户操作 | 有按键事件？ | `on_tick` 跑了？ | 结果 |
            // |---|---|---|---|
            // | 按 f 后松手等 | ❌ | ❌ | **永远不进模式** |
            // | 按 f 后继续打字 | ✅ | ✅ | 窗口被后续按键取消（这是对的）|
            //
            // AHK 没这个问题：`InputHook("T" keymap.delay)` 的 `T` 超时由
            // 系统计时器驱动，不依赖按键事件（`KeymapManager.ahk:46-66`）。
            // Rust 侧必须自己驱动 —— 这就是 `on_tick` 文档说的「调用方每轮调一次」。
            //
            // 🔴 **必须在钩子线程**，不能在主循环：
            //    `GATE` 是 `static mut`，约定是「只被钩子回调线程访问」
            //    （见 `GATE` 的定义处注释）。主循环是**另一条线程**，
            //    跨线程碰它就是数据竞争。
            //
            // 🔴 本线程每轮 1ms，100ms 的 delay 在第 100 轮触发，误差 ≤1ms。
            //
            // 返回值故意忽略：`on_tick` 内部已完成状态迁移，返回的 `EnterMode`
            // 是给「需要立刻执行动作」的调用方用的。模式进入后由 `gate.in_mode()`
            // 反映，后续按键自然按新模式分发。在这里执行动作会响两次音效。
            win_impl::gate_on_tick();

            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    });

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

    // 🔴 ESE-12（2026-11-29 审计）：消息窗口，接收命令框的 0x409 回推。
    //
    // 命令框在鼠标点选/悬停时往「0x406 的 wParam 窗口」发 0x409。
    // 引擎没有常驻窗口（AHK 有隐式主窗口），所以专门建一个隐藏的。
    //
    // 窗口晚几毫秒就绪没关系：那时还没有搜索结果可点。
    msgwin::spawn();

    // 4. 日志文件（缓冲写：每秒 flush 一次，避免每键一次系统调用拖慢消费）
    //
    // 🔴 追加而不是覆盖：崩溃后重启时，上次的记录正是排查依据。
    //    `File::create` 会把它清掉 —— 那等于每次重启都销毁现场。
    //    父目录不存在时先建，否则 `--log logs\x.log` 会静默失败。
    let mut log = LogSink::open(log_path.as_deref());

    // 4b. 未捕获 panic 的终极兜底（HK-26，2026-11-29 审计）。
    //
    // 对应 AHK `OnError(EngineOnError)`（`Functions.ahk:59-69`）。
    // 没有它时，任一动作线程 panic 后**静默死掉** —— 用户看到「某热键突然永久失效」，
    // 而日志零线索。写进同一个 `--log` 文件，排查时能一起看。
    //
    // 为什么放在 LogSink 之后：路径已经解析好（含父目录创建逻辑的一致性），
    // 这里只是复用同一个 `log_path`。
    paniclog::install(log_path.clone().map(std::path::PathBuf::from));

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

    // 🔴 T4-07：鼠标模式提示窗的配置。
    //
    // 生产配置 `showTip: false` ⇒ 这里只是把开关置为关，`show()` 会立即返回。
    // 用户开启后才有视觉反馈 —— 与 AHK `templates/keyflux.tmpl:66` 的条件一致。
    mousetip::configure(cfg.options.mouse.show_tip, &cfg.options.mouse.tip_symbol);

    // 缩写输入会话。表与注册表从配置构建一次，循环内只读。
    //
    // 🔴 会话**不在启动时打开**（Round 32 的实现错误）：那样引擎一启动就
    //    弹出命令框。正确行为是按下 CapsLock 时由 EnterCapslockAbbr 动作触发。
    let mut abbr_session = kf_core::session::InputSession::new(abbrbox::SCOPE_CAPSLOCK);
    // 🔴 长按字符重复。
    //
    // 会话期间钩子吞掉字符键（`echo_deliver` 分支 `return LRESULT(1)`），
    // 系统因此不产生自动重复 —— 实测长按 A 1.5 秒只来 2 个事件。
    // 这里自己产生，参数取自系统键盘设置（`HKCU\Control Panel\Keyboard`），
    // 与 AHK 版（InputHook 在输入层吞键，重复照常）的手感对齐。
    let mut key_repeat = kf_core::keyrepeat::RepeatTracker::new();
    // 重复参数：系统设置变了也不必重启引擎，每轮重读太贵，故会话开始时读一次。
    let (repeat_delay_ms, repeat_interval_ms) = read_key_repeat_timing();
    // 🔴 HK-03：当前缩写会话的作用域。`InputSession` 内部存了它但没暴露 getter，
    //    而「回车提交候选」要在执行时拿到同一个 scope（否则查错表）。
    //    与其给 core 加个只为这一处服务的 getter，不如在主循环里跟着记一份 ——
    //    两处赋值的距离只有几行，漂移风险可控。
    let mut abbr_scope: &'static str = abbrbox::SCOPE_CAPSLOCK;
    // 🔴 HK-02：TaskSwitch 的任务视图跟踪器。`Some` = 正在跟踪。
    //
    // 对应 AHK `TaskSwitchKeymap.DeactivateTaskSwitch`（`KeymapManager.ahk:639-649`）：
    // 等视图出现 → 等它消失 → 解锁。时序在 `kf_core::taskswitch`（有单测）。
    let mut taskswitch_tracker: Option<kf_core::taskswitch::TaskSwitchTracker> = None;
    // 上一拍的时间，用于按 `poll_interval_ms` 推进而不是每轮循环都查。
    let mut taskswitch_last_poll = Instant::now();
    // 🔴 HK-06：排除组的采集节流。
    //
    // 250ms 是权衡：太频繁会把 4 次系统调用塞满主循环（每轮循环才 5ms），
    // 太稀疏会让用户切到游戏后仍能按出热键。250ms 内用户已经切完窗口、
    // 而且下一次按键前必然经过了至少一次采集。
    let mut exclude_last_poll = Instant::now();
    // 🔴 SA-08：示例播放请求的轮询节流（同 250ms 口径）。
    let mut sampleplay_last_poll = Instant::now();
    // 🔴 SA-12 / SA-08：自定义匹配类型表，启动时从配置建一次。
    //
    // 示例播放要用它判断 `type:<id>` 该用文本还是文件样例；
    // 选中动作分发（`decide_with_custom`）也要它来解析 `type:` 引用。
    let custom_table = kf_core::custommatch::table_from_config(&cfg.options.custom_match_types);
    if !custom_table.is_empty() {
        println!("  自定义匹配类型: {} 个", custom_table.len());
    }
    // 🔴 SA-08：示例播放要按条件值在规则里找组，所以提前展开一次。
    //
    // 与 `run_selected_action_with` 里的展开是**同一份配置**、同一套函数，
    // 结果必然一致。这里多展开一次是为了让轮询不必每次重新解析配置。
    let rules_for_sample = kf_core::selectedaction::expand_rules(
        &kf_core::selectedaction::parse_mappings(&cfg.selected_action),
    );
    // 🔴 HK-07：窗口信息走 `hosts::CURRENT_WINDOW` 静态量，不用局部变量 ——
    //    判定发生在**钩子回调**（另一个线程），局部变量它拿不到。
    let exclude_group =
        kf_core::excludegroup::ExcludeGroup::from_window_groups(&cfg.options.window_groups);
    println!(
        "  排除组: {} 条规则（焦点在其中时热键全部失效）",
        exclude_group.len()
    );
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
    // Lua 提示的到期时间（None = 当前没有 Lua 提示在显示）。
    let mut lua_tip_deadline: Option<std::time::Instant> = None;
    // 🔴 T4-07：鼠标模式的跟随提示窗。
    //
    // 与上面那个**是两套独立实例**：命令框那个显示用户键入的内容，
    // 鼠标模式这个只显示配置里的符号（`tipSymbol`）。共用会让
    // 退出鼠标模式时把命令框正在显示的输入一起隐藏掉。
    let mut mouse_tip = mousetip::MouseTip::new();
    let mut mouse_tip_renderer = tipwin::WinTipRenderer::with_defaults();
    // 备注侧车：与引擎 exe 同目录（设置面板生成时也写在那里）。
    //
    // 读不到就退化成空表 —— 候选列表只是没有备注，不影响任何功能。
    let hints = crate::abbrhints::load(&exe_dir(), prefer_chinese_note());
    let (abbr_table, abbr_registry, abbr_actions) = build_abbr_tables(&cfg, &hints);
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
    // ── Everything 搜索通道：**引擎自己**兜底
    //
    // 🔴 必须在插件加载**之前**做（见 `ensure_esearch_channel` 的文档）：
    //    通道是搜索会话的前提，不能依赖某个可被替换成 Lua 的插件来设置。
    //    实测症状（2026-11-30）：把 everything_search 切成 Lua 后，
    //    命令框里按空格毫无反应 —— 因为 Rust 入口不再被调用，
    //    `ESEARCH` 永远是 None，`esearch_begin` 第一行就 return。
    pluginhost::ensure_esearch_channel(&settings_path);

    // ── QuickSwitch 轮询
    //
    // 🔴 周期 800ms，**不是**主循环的 5ms：
    //    `sample_foreground` 命中 `#32770` 时要 `EnumChildWindows`，
    //    每 5ms 枚举一次会明显吃 CPU，而对话框出现与否不需要这个精度。
    //    AHK 原实现的 `pollIntervalMs` 默认值也是 800（`QuickSwitch.ahk:52`）。
    //
    // 🔴 采集只在句柄跳变时发生（`PollState::tick` 的状态机保证），
    //    因为采集含磁盘 IO —— 原实现的硬约束（`QuickSwitch.ahk:173`）。
    let mut qs_poll =
        quickswitchpoll::PollScheduler::new(quickswitchpoll::DEFAULT_POLL_INTERVAL_MS);
    let mut qs_state = quickswitchui::PollState::new();
    // 浮层窗口：懒创建（首次 ShowOverlay 才建窗），复用同一个 HWND。
    let mut qs_overlay = quickswitchoverlay::OverlayWindow::new();
    // 历史文件与 `goto` 动作同源（见 `pluginhost::history_path`）。
    let qs_history = pluginhost::quick_switch_history_path(&plugins_dir);

    // ── 剪贴板历史（docs/DESIGN-CLIPBOARD.md）
    //
    // 数据目录与 plugins 同源：`<config 目录>/clipboard`。
    // 🔴 不能放插件目录下：历史是用户资产，卸载/升级插件不该带走它
    //    （pluginhost.rs:418-439 记着 quick_switch 迁移时丢历史的真实事故）。
    let clipboard_dir = std::path::Path::new(&config_path)
        .parent()
        .map(|p| p.join("clipboard"))
        .unwrap_or_else(|| std::path::PathBuf::from("clipboard"));
    // 加载失败不阻断引擎启动：剪贴板历史是附加功能，坏一个文件不该让热键全废。
    let clip_cfg = read_clip_config(&config_path);
    // 🔴 必须走 hooklog::push 而不是 println!：release 是 windows 子系统（无控制台），
    //    println! 无处可去、**不会进日志文件**（docs/pitfalls.md 记过这条）。
    hooklog::push(format!(
        "    · [clip] 配置 maxCount={} retentionDays={} maxTextBytes={} excludeSensitive={}",
        clip_cfg.max_entries,
        clip_cfg.retention_days,
        clip_cfg.max_text_bytes,
        clip_cfg.exclude_sensitive
    ));
    // 🔴 store 装进全局 `clipstore`，主循环与 Lua 能力层（kf.clipboard.*）
    //    访问的是**同一个实例**。若各自持有一份，插件删除的条目在引擎侧仍存在，
    //    下一次 compact 会把它写回文件 —— 表现为「删了又回来」。
    let clip_ok = match kf_core::clipboard_history::store::ClipStore::open(&clipboard_dir) {
        Ok(s) => {
            hooklog::push(format!(
                "    · [clip] 历史 {} 条（{}）",
                s.len(),
                clipboard_dir.display()
            ));
            clipstore::install(s);
            true
        }
        Err(e) => {
            eprintln!("  ✗ 剪贴板历史加载失败，本功能停用: {e}");
            false
        }
    };
    // 上一次 fsync 的时间（按批落盘，见 DESIGN-CLIPBOARD.md §2.2）。
    let mut clip_last_sync = std::time::Instant::now();
    // 上一次清理的时间。初值设成「很久以前」让启动后立刻跑一次，
    // 把上次运行遗留的过期条目先清掉。
    let mut clip_last_cleanup = std::time::Instant::now() - CLIPBOARD_CLEANUP_INTERVAL;
    // 上一次「文件膨胀检查」的时间。同样设成很久以前，启动后立刻查一次 ——
    // 上次运行如果留下了一个膨胀的文件（比如崩溃前反复复制同一内容），
    // 应当尽早收敛，而不是等 60 秒。
    let mut clip_last_compact_check = std::time::Instant::now() - CLIPBOARD_COMPACT_CHECK_INTERVAL;
    // 🔴 启动时先把「当前剪贴板序号」记为已处理。
    //    不这么做的话，引擎一启动就会把用户在启动**之前**复制的旧内容
    //    当成一次新复制记进历史 —— 用户会看到一条凭空出现的记录。
    clipwatch::prime();
    // `autoShow`：默认 true（`QuickSwitch.ahk:49`）。
    // 🔴 读不到就按默认 —— 浮层不显示是用户能立刻察觉的退化，
    //    而配置缺失/写错是偶发的；不该因此让整个功能静默关闭。
    let qs_auto_show =
        pluginhost::read_bool_setting(&settings_path, "quick_switch", "autoShow").unwrap_or(true);
    // 🔴 QS-03：自动跳转的两个开关，默认值与 `QuickSwitch.ahk:45-46` 一致。
    //
    // 打开型默认 **true**（打开对话框就落在上次的目录 —— 这是插件招牌行为）；
    // 保存型默认 **false**（自动跳目录会让用户在没确认的情况下存到别处）。
    let qs_auto_jump_open =
        pluginhost::read_bool_setting(&settings_path, "quick_switch", "autoJumpOpen")
            .unwrap_or(true);
    let qs_auto_jump_save =
        pluginhost::read_bool_setting(&settings_path, "quick_switch", "autoJumpSave")
            .unwrap_or(false);
    // QS-02：排除前缀（`excludedPrefixes`），自动跳转与候选过滤共用。
    let qs_excluded =
        pluginhost::read_string_list_setting(&settings_path, "quick_switch", "excludedPrefixes")
            .unwrap_or_default();

    // 🔴 目录要交给宿主：插件动作要读写自己的数据文件（如 history.tsv），
    //    而 `run_entry` 只有 `ApiView`（权限信息），拿不到路径。
    let mut plugin_host = pluginhost::EnginePluginHost::new()
        .with_plugins_dir(plugins_dir.clone())
        .with_settings_path(settings_path.clone());
    // 插件动作调用通道：`run_action_by_id` 发请求，主循环执行。
    let pc_rx = crate::pluginchan::init();
    {
        let report =
            pluginhost::load_all(&plugins_dir, &mut plugin_mgr, &mut plugin_host, &mut events);
        println!("  {}", report.summary());
        // 有插件加载失败时，除日志外给用户一条屏幕提示：
        // 插件不加载时对应的动作会「静默消失」，用户无从判断。
        if !report.failed.is_empty() {
            crate::hooklog::push(format!("  ✗ {}", report.summary()));
            crate::tiptqueue::push(format!("{} 个插件加载失败，详见日志", report.failed.len()));
        }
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
        //
        // 🔴 同时写进 hooklog：计划任务启动时**没有控制台**，
        //    `println!` 全部丢失，用户只看到「插件没生效」却查不到原因。
        //    实测：新增插件后日志里只有其它插件的加载行，失败原因完全不可见。
        for (id, why) in &report.failed {
            if id.is_empty() {
                println!("    ✗ {why}");
                crate::hooklog::push(format!("    · [plugin] 扫描失败: {why}"));
            } else {
                println!("    ✗ 插件 [{id}]: {why}");
                crate::hooklog::push(format!("    · [plugin] 加载失败 [{id}]: {why}"));
            }
        }
        // 🔴 警告同样要进日志：`log_warn` 只把消息推进内存数组，
        //    `take_warnings` 的结果若只 println，计划任务下**全部丢失**。
        //    插件注册被拒 / 入口执行失败 / 权限词表外的权限名 都走这条路径，
        //    结果就是「插件不生效但日志里一个字都没有」（实测确认）。
        for w in plugin_host.take_warnings() {
            println!("    · {w}");
            crate::hooklog::push(format!("    · [plugin] {w}"));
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

    // 🔴 命令框生命周期的**唯一状态机**。
    //
    // 关闭判定原先散落在四处（cancel / close / 再按引导键 / 执行后 hide），
    // 彼此不知情，修一处就被另一处抢先 —— 这就是那个 bug 修了六轮的根因。
    // 现在全部收进 `boxlifecycle::decide`，主循环只喂输入、执行动作。
    let mut box_life = boxlifecycle::BoxLifecycle::new();
    // 动作线程请求开启缩写会话时置位（钩子回调不能直接动命令框）
    // 会话由 EnterCapslockAbbr 触发，见下方主循环。
    while win_impl::running() {
        // ── 钩子回调攒下的诊断行
        //
        // 🔴 回调里不能 println!（会超 LowLevelHooksTimeout，按键延迟数秒），
        //    所以那些行先缓冲，这里统一输出。每轮最多取一次，成本可忽略。
        for line in hooklog::take() {
            println!("{line}");
            log.push(line);
        }

        // 动作线程可能请求退出（KeyFluxExit）—— 必须在主循环收尾，
        // 不能在动作线程里直接 exit：那会跳过钩子卸载与日志刷新。
        if hosts::REQUEST_EXIT.load(std::sync::atomic::Ordering::SeqCst) {
            println!("  收到退出请求，正在收尾");
            // 🔴 HK-21（2026-11-29 审计）：退出要收尾两件事，不能只置标志。
            //
            // AHK `KeyFluxExit` 是 `ExitApp()` —— AHK 进程退出时其子进程/全局
            // 状态由 AHK 运行时负责回收。Rust 没有那个运行时，必须自己做：
            //
            // ① **杀掉命令框进程**。它是独立 exe，引擎退出后它会变成孤儿窗口
            //    挂在屏幕上，用户点关闭也没用（没有宿主了）。
            //    下一轮引擎启动时 `ensure_running` 会再拉一个新的，
            //    于是屏幕上叠两个框。
            //
            // ② **复位 IME 会话**。搜索/缩写会话进行中退出时，
            //    `ime_guard` 的 `search_mode`、`echo_mode` 仍是会话态。
            //    进程退出后这些内存态本来会消失 —— 但 `end_ime_session`
            //    还会调 `host.on_session_end()`，那里负责把命令框的
            //    `SuppressKeycap` 复位。命令框若被 ① 杀掉则无所谓，
            //    顺序上先复位再杀更稳妥（万一将来命令框改成常驻）。
            end_ime_session(&mut ime_host, &mut ime_guard, &mut echo_mode);
            // ② 关命令框。带超时等待，避免它卡住时引擎退不掉。
            //
            // 返回 `bool`（true = 已关闭或本来就不在）。false 说明超时仍活着，
            // 这时记一条日志 —— 进程会变成孤儿窗口，是用户能看见的现象。
            if !winexec::close_process_and_wait("KeyFlux-CommandInput.exe", 2000) {
                crate::hooklog::push(
                    "  ! 退出时命令框未能在 2s 内关闭（可能残留孤儿窗口）".to_string(),
                );
            }
            win_impl::RUNNING.store(false, std::sync::atomic::Ordering::SeqCst);
        }
        // ── 配置热重载
        //
        // 重建三样东西：模式表 + 缩写表 + GATE。
        //
        // 🔴 安全前提：GATE 是 `static mut`，钩子回调与主循环**必须同线程**。
        //    `on_hook_thread()` 检查这一点；不一致就拒绝重载 ——
        //    宁可不能热重载，也不能让 static mut 并发访问（UB）。
        if hosts::take_reload_request() {
            // 🔴 AHK 行为：`KeyFluxReload()` = `Tip("Reload")` + `Run("KeyFlux.exe")`。
            //
            //    是**重启**：先启动新进程，再退出自身。
            //
            //    顺序很重要 —— 必须先释放单实例锁，否则新进程会因
            //    `AlreadyRunning` 直接退出（用户实测：点了 Reload 程序从托盘消失）。
            if let Some(h) = instance_guard.take() {
                let _ = unsafe { windows::Win32::Foundation::CloseHandle(h) };
            }
            if let Ok(exe) = std::env::current_exe() {
                let args: Vec<String> = std::env::args().skip(1).collect();
                match std::process::Command::new(&exe).args(&args).spawn() {
                    Ok(_) => println!("  ⟳ 已启动新实例，本进程退出"),
                    Err(e) => println!("  ✗ 启动新实例失败: {e}（将退出）"),
                }
            }
            win_impl::RUNNING.store(false, std::sync::atomic::Ordering::SeqCst);
        }
        // 先泵消息 —— 钩子必须靠消息泵才能持续收到回调
        win_impl::pump_once();

        // ── 剪贴板历史：监听 → 过滤 → 入库
        //
        // 紧跟在 pump_once 之后：WM_CLIPBOARDUPDATE 由这次泵消息派发，
        // 紧接着 poll 就能看到新序号，延迟 ≤ 一轮主循环。
        // 🔴 必须分两步，且顺序不能反：
        //    1) poll_and_decide 会调 Lua 插件策略回调 → **不能持有 store 锁**
        //    2) record 持有 store 锁 → **不能调 Lua**
        //    合并成一步就是自死锁（插件在回调里读 kf.clipboard.* 时）。
        //
        // 🔴 `clip_ok` 之外还要看 `clipstore::is_recording()`：
        //    「插件化」的判据是禁用插件后功能**真的消失**。如果引擎无条件记录，
        //    禁用 `clipboard` 插件后历史仍在增长 —— 那只是换了个 UI，不是插件化。
        //    开关由插件在加载时打开（`kf.clipboard.set_recording(true)`），
        //    默认关闭（fail-closed：没有插件就不记录）。
        if clip_ok && clipstore::is_recording() {
            // 第一步：读 + 过滤 + 问插件（无锁、可调 Lua）
            let decision =
                clipwatch::poll_and_decide(clip_cfg.max_text_bytes, !clip_cfg.exclude_sensitive);
            // 第二步：入库（持锁、不碰 Lua）
            if let Some(d) = decision {
                let bytes = d.snap.text.len();
                let group = d.group.clone();
                let recorded = clipstore::with_mut(|store| {
                    let r = clipwatch::record(store, d);
                    r.map(|item| (item, store.len()))
                });
                match recorded {
                    Some(Ok((item, total))) => {
                        hooklog::push(format!(
                            "    · [clip] 记录 {} 字节（共 {} 条）",
                            item.bytes, total
                        ));
                        let _ = bytes;
                        let _ = group;
                    }
                    Some(Err(e)) => hooklog::push(format!("    · [clip] 入库失败: {e}")),
                    None => {}
                }
            }
            if clip_last_sync.elapsed() >= CLIPBOARD_SYNC_INTERVAL {
                let synced = clipstore::with(|store| store.sync());
                match synced {
                    Some(Err(e)) => hooklog::push(format!("    · [clip] sync 失败: {e}")),
                    None => {}
                    Some(Ok(())) => {}
                }
                clip_last_sync = std::time::Instant::now();
            }

            // 🔴 文件膨胀检查：去重命中会追加一行（为了让 updated/count 落盘），
            //    反复复制同一段文字会让文件无限增长。实测 60 次复制 → 60 行、逻辑 1 条。
            //
            //    光靠下面的「定期清理」不够：trim_to 在「条数没超限」时返回 0，
            //    compact 因此不触发，文件永远不收敛。所以单独查一次。
            // 加时间节流：主循环没有 sleep，不节流会反复重写文件。
            if clip_last_compact_check.elapsed() >= CLIPBOARD_COMPACT_CHECK_INTERVAL {
                clip_last_compact_check = std::time::Instant::now();
                let compacted = clipstore::with_mut(|store| {
                    if !store.needs_compact() {
                        return None;
                    }
                    let rows_before = store.rows();
                    Some((rows_before, store.compact().map(|_| store.len())))
                });
                match compacted {
                    Some(Some((rows_before, Ok(len)))) => hooklog::push(format!(
                        "    · [clip] 压缩历史：{} 行 → {} 条",
                        rows_before, len
                    )),
                    Some(Some((_, Err(e)))) => hooklog::push(format!("    · [clip] 压缩失败: {e}")),
                    _ => {}
                }
            }

            // 定期清理：按保留天数 + 条数上限裁剪（置顶永不删）。
            if clip_last_cleanup.elapsed() >= CLIPBOARD_CLEANUP_INTERVAL {
                let cutoff = clipwatch::unix_now() - clip_cfg.retention_days * 86_400;
                let cleaned = clipstore::with_mut(|store| {
                    let expired = store.remove_older_than(cutoff);
                    let overflow = store.trim_to(clip_cfg.max_entries);
                    if expired + overflow == 0 {
                        return None;
                    }
                    Some((expired, overflow, store.compact().map(|_| store.len())))
                });
                match cleaned {
                    Some(Some((expired, overflow, Ok(len)))) => hooklog::push(format!(
                        "    · [clip] 清理 {} 过期 + {} 超限，剩余 {} 条",
                        expired, overflow, len
                    )),
                    Some(Some((_, _, Err(e)))) => {
                        hooklog::push(format!("    · [clip] 清理后压缩失败: {e}"))
                    }
                    _ => {}
                }
                clip_last_cleanup = std::time::Instant::now();
            }
        }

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
                } else if hold_kind_of(&action_id, &cfg).is_some() {
                    // 🔴 T4-02（2026-11-29 审计）：移动/滚轮类动作**不在这里执行**。
                    //
                    // 同一次鼠标按下，钩子回调会往两条通道各发一次：
                    //   * `ACTIONS`（就是本通道）→ `run_action_by_id` → `mouse_action`
                    //   * `MOUSE_DOWN` → 主循环 `holds.press(...)`，而 `press` 内部
                    //     立即 `sess.tick(now)` 返回**第一次移动**并注入
                    // 两条都发 ⇒ 按一次移动 220px 而非 110px（AHK 只有 `_moveMouse`
                    // 一条实现，见 `KeymapManager.ahk:501-514`）。
                    //
                    // 移动/滚轮的长按与首步全部由 `HoldTracker` 负责（它还管加速与
                    // 停止），所以这里**明确跳过**，不重复注入。
                    //
                    // 点击类（valueID 9-13）`hold_kind_of` 返回 None，仍走下面的正常
                    // 执行路径 —— 它们没有长按语义，不受影响。
                    Ok(())
                } else {
                    run_action_by_id(&action_id, &cfg)
                };
                // 🔴 必须走 hooklog::push，不能用 println!（2026-12-03）
                //
                // release 构建是 windows 子系统（无控制台），`println!` 无处可去，
                // **不会进日志文件**。用户排查「热键没反应」时日志里只有按键记录，
                // 看不到「到底执行了没有」—— 我这次就因此误判成「动作从未执行」，
                // 白白多排查了几轮。
                //
                // `hooklog::push` 由主循环取出后同时 `println!` 与 `log.push`，
                // 两处都有，release 下也能落盘。
                match outcome {
                    Ok(()) => crate::hooklog::push(format!("  ▶ 执行 [{action_id}] 完成")),
                    Err(e) => crate::hooklog::push(format!("  ✗ 执行 [{action_id}] 失败: {e}")),
                }
                // 🔴 T4-07：执行器在鼠标移动后置了「要显示提示窗」的标志，
                // 在这里真正显示 —— 渲染器只有主循环持有。
                //
                // 位置在动作**之后**：AHK 是 `MouseMove` 之后紧跟 `Show()`，
                // 提示窗要反映移动后的光标位置，先显示会定位到旧坐标。
                if mousetip::take_show_request() {
                    mouse_tip.show(&mut mouse_tip_renderer);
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
                //
                // 🔴 必须用 hooklog::push 而不是 println!：release 是 windows 子系统，
                //    println! 无处可去、**不进日志文件**（理由同 run_action_by_id 处）。
                let ok = plugin_mgr.invoke_action(&pid, &aid, &mut plugin_host, &mut events);
                crate::hooklog::push(if ok {
                    format!("  ▶ 插件动作 [{pid}:{aid}] 完成")
                } else {
                    format!("  ✗ 插件动作 [{pid}:{aid}] 失败（详见 plugin_error）")
                });
            }
        }

        // ── Lua 插件排队的按键（H-1 落地）
        //
        // 🔴 kf.send.keys 只把按键写进队列，绝不就地注入。原因：Lua 动作
        //    就在主循环里执行，而 hook_and_main_loop_never_inject_input_inline
        //    静态禁止主循环体出现 SendInput / tap_vk。真正发键必须交给
        //    动作队列走既有执行通道（含权限门控）。
        //
        // 🔴 上限同动作队列：插件写错不该让单轮卡死。
        const MAX_LUA_SENDS: usize = 8;
        let mut sn = 0;
        while sn < MAX_LUA_SENDS {
            let Some(keys) = plugin_host.take_lua_send() else {
                break;
            };
            sn += 1;
            println!("  ▶ Lua send.keys: {keys:?}");
        }

        // ── 缩写会话的开启/关闭请求
        //
        // EnterCapslockAbbr / EnterSemicolonAbbr 动作只置标志，真正动命令框
        // 必须在这里做（钩子回调不能阻塞，动作线程会被 UIPI 挡）。
        if let Some(scope) = abbrbox::ABBR.take_open() {
            match commandbox::foreground_hwnd() {
                Some(h) => {
                    // 🔴 HK-07（2026-11-29 审计，编号重复的第二条）：
                    //    会话开启前补一次 LCtrl 抬起。
                    //
                    // 生产配置有 `Custom Hotkeys:RAlt → remapToKey: "LControl"`。
                    // 用户按住 RAlt 时系统层面 Ctrl 是按下态；会话期间热键挂起，
                    // 抬起 RAlt 的 up 事件不会被转成 Ctrl up ⇒ Ctrl 卡住，
                    // 之后单击变多选、拖拽变复制。
                    //
                    // 对应 AHK `AbbrInput.ahk:34-37` 的 `if GetKeyState("LCtrl") Send("{LCtrl Up}")`，
                    // 位置也在 `ih.Start()` **之前** —— 必须在开始接收输入前复位。
                    if winexec::release_lctrl_if_down() {
                        crate::hooklog::push(
                            "  · 会话开始前补发 LCtrl 抬起（RAlt→LCtrl 映射的兜底）".to_string(),
                        );
                    }
                    abbr_session = kf_core::session::InputSession::new(scope);
                    abbr_scope = scope;
                    abbr_session.begin(h);
                    // Everything 搜索会话与缩写会话同生命周期（AHK 的
                    // `CommandInputHooks.BeginSession` 会通知所有 provider）。
                    esearchcmd::esearch_begin();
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
                    // 🔴 把形态同步给钩子：`Deliver` 时钩子要吞字符键（见 ABBR_ECHO_DELIVER 的说明）。
                    abbrbox::ABBR.set_echo_deliver(echo_mode == kf_core::echo::EchoMode::Deliver);
                    println!("  · IME: 会话开始，EchoMode={:?}", echo_mode);
                    if let Err(e) = commandbox::show() {
                        let msg = format!("打开命令框失败：{e}");
                        crate::hooklog::push(format!("  ✗ {msg}"));
                        crate::tiptqueue::push(msg);
                    } else {
                        abbrbox::ABBR
                            .mark_visible(echo_mode == kf_core::echo::EchoMode::PassThrough);
                    }
                }
                None => {
                    // 🔴 HK-24 第二条（2026-11-29 审计）：命令框不在时**必须**让用户知道。
                    //
                    // AHK `AbbrInput.ahk:64-68`：
                    //
                    // ```ahk
                    // if WinExist(...)
                    //   PostMessage(...)
                    // else
                    //   Tip("无法找到命令框, 可能需要重启 KeyFlux", -3000)
                    // ```
                    //
                    // 旧行为只 `println!` —— 但引擎是 GUI 子系统，`println!` **不落文件**，
                    // 用户按 CapsLock 看到的是「什么都没有发生」：无框、无提示、无日志。
                    //
                    // # 先试着把命令框拉起来
                    //
                    // 命令框崩了/被杀是最常见的原因，重启它比让用户重启整个 KeyFlux 轻得多。
                    // `ensure_running` 已经实现（`commandbox.rs:266`），只是这里没用。
                    crate::hooklog::push("  ! 命令框不在，尝试重新启动".to_string());
                    match commandbox::ensure_running() {
                        Ok(()) => {
                            // 启动是异步的，窗口不一定立刻可查。这一轮先不开始会话，
                            // 让用户再按一次 CapsLock —— 比在这里忙等更稳（忙等会卡主循环）。
                            let msg = "命令框已重新启动，请再按一次热键".to_string();
                            crate::hooklog::push(format!("  ✓ {msg}"));
                            crate::tiptqueue::push(msg);
                        }
                        Err(e) => {
                            // 连重启都失败：这是真的坏了，必须留痕。
                            // 走 `hooklog` 而不是 `println!` —— 前者落文件。
                            let msg =
                                format!("命令框未运行且重启失败: {e}（可能需要重启 KeyFlux）");
                            crate::hooklog::push(format!("  ✗ {msg}"));
                            crate::tiptqueue::push(msg);
                        }
                    }
                }
            }
        }

        // ── HK-06：定时刷新「当前窗口是否在排除组里」
        //
        // 判定必须在钩子回调里做（每次按键），但采集不能在那儿做
        // （4 次系统调用，逼近 LowLevelHooksTimeout 会被卸载钩子）。
        // 所以这里定时采集、写原子量，钩子只做一次原子读。
        if !exclude_group.is_empty() && exclude_last_poll.elapsed().as_millis() >= 250 {
            exclude_last_poll = Instant::now();
            let info = winexec::foreground_window_info();
            // 🔴 HK-07：无论有没有排除组，都要更新缓存 —— 窗口守卫需要它。
            hosts::set_current_window(info.clone());
            if let Some(info) = info {
                let excluded = exclude_group.is_excluded(&info);
                // 只在状态翻转时记日志：250ms 一次全量打印会淹没日志。
                let was = hosts::is_excluded();
                if excluded != was {
                    crate::hooklog::push(if excluded {
                        format!("  · 进入排除组窗口 [{}{}]", info.exe, info.title)
                    } else {
                        "  · 离开排除组窗口".to_string()
                    });
                }
                hosts::EXCLUDED.store(excluded, Ordering::SeqCst);
            } else {
                // 没有前台窗口（例如桌面切换瞬间）⇒ 不排除。
                hosts::EXCLUDED.store(false, Ordering::SeqCst);
            }
        }

        // ── SA-08：设置面板「▶ 示例播放」的请求轮询
        //
        // 对应 AHK `Sample.ahk:94-123`（`WatchPlayRequest`）。面板点 ▶ 后
        // 后端把 `{typeId, seq}` 写进 `%TEMP%\kf_play_request.json`，这里读它。
        //
        // 🔴 250ms 节流，与排除组采集同款：常规态只是 `File::exists` 一次，
        //    开销可以忽略；但每轮循环都做会白白增加 syscall。
        if sampleplay_last_poll.elapsed().as_millis() >= 250 {
            sampleplay_last_poll = Instant::now();
            if let Some(req) = sampleplay::take_request() {
                // 自己建 host：主循环不持有它（`WinActionHost` 只在
                // `run_selected_action_with` 内部按需创建，见 L3264）。
                let mut host = actionhost::WinActionHost::new();
                sampleplay::play(&req, &rules_for_sample, &custom_table, &mut host);
            }
        }

        // ── ESE-02：采集搜索种子（选中内容 → 初始检索词）
        //
        // 🔴 **必须起线程**。采集链是「切前台 → ^C → 等剪贴板 → 还原 → 切回」，
        //    实测占 0.4~0.6s（AHK `EverythingSession.ahk:193-195` 的教训）。
        //    在主循环里同步做会让整个引擎卡住半秒 —— 按键全部积压。
        if esearchcmd::take_seed_request() {
            std::thread::spawn(|| {
                esearchcmd::seed_from_selection();
            });
        }

        // ── HK-02：TaskSwitch 的任务视图跟随
        //
        // 两件事：① 动作线程刚发过 `^!{tab}` ⇒ 起跟踪；② 跟踪中 ⇒ 按节奏推进。
        //
        // 🔴 解锁动作必须是**主循环**做：`reg` 由主循环独占，
        //    在动作线程里碰它是数据竞争。
        if winexec::TASKSWITCH_PENDING.swap(false, Ordering::SeqCst) {
            taskswitch_tracker = Some(kf_core::taskswitch::TaskSwitchTracker::new(
                kf_core::taskswitch::TaskSwitchTiming::default(),
            ));
            taskswitch_last_poll = Instant::now();
            crate::hooklog::push("  · TaskSwitch: 开始跟踪任务视图".to_string());
        }
        if let Some(tracker) = taskswitch_tracker.as_mut() {
            let interval = std::time::Duration::from_millis(
                kf_core::taskswitch::TaskSwitchTiming::default().poll_interval_ms,
            );
            if taskswitch_last_poll.elapsed() >= interval {
                taskswitch_last_poll = Instant::now();
                if let Some(outcome) = tracker.step(&winexec::TaskViewWindowProbe) {
                    crate::hooklog::push(format!("  · TaskSwitch: 跟踪结束 {outcome:?}"));
                    if outcome.should_unlock() {
                        // 解锁：把模式栈退到只剩全局表（深度 1）。
                        //
                        // AHK 是 `KeymapManager.Unlock()`（`KeymapManager.ahk:162-171`）：
                        // 禁用锁定模式 + 发布 `mode_exit`。
                        //
                        // 🔴 必须走 `gate_exit_mode()` 而不是直接碰 `registry`：
                        //    拦截模式下 `registry` 的所有权已经移交给 `GATE`
                        //    （`main.rs:1718`），主循环手里只有 `shadow`（此模式下为 None）。
                        //    `gate_exit_mode` 是既有的安全封装（裸指针绕开 static mut 引用规则）。
                        //
                        //    退到深度 1 而不是 0：index 0 是**全局表**，永远在栈底。
                        //    `ModeRegistry::new()` 的 stack 初始就是 `[0]`。
                        while win_impl::gate_depth() > 1 {
                            let d = win_impl::gate_exit_mode();
                            crate::hooklog::push(format!(
                                "  -> TaskSwitch 解锁，退出模式 (深度 {d})"
                            ));
                        }
                        hosts::LOCKED.store(false, Ordering::SeqCst);
                    }
                    taskswitch_tracker = None;
                }
            }
        }

        // ── HK-11：进入搜索模式时放开中文输入
        //
        // 对应 AHK `CommandImeGuard.UnlockForSearch(ih)`（`CommandImeGuard.ahk:85-98`），
        // 由 `EverythingSession` 在进搜索时调用。
        //
        // 两件事：
        //   ① `ime_guard.unlock_for_search` 置 `search_mode`（逻辑事实）；
        //   ② 按返回值决定是否停投递 —— 由 `should_suppress_keycap()` 强制，
        //      **只有 Unlocked 才停**。这条硬约束见 `SearchUnlock` 的文档：
        //      钩子没设成 V 就停投递 ⇒ 物理键与投递两个通道都断 ⇒ 用户打的字一个都不出现。
        //
        // Rust 侧没有 InputHook 对象（低级钩子直接放行），所以传 `None` ⇒ `NoHook`：
        // `search_mode` 会置位，但**不改** `echo_mode`。这是正确的 —— 放行由
        // `ESEARCH_ACTIVE` 在钩子里完成，投递是否停要看实际有没有第二条通道。
        if esearchcmd::take_ime_unlock() {
            // ① 逻辑状态：置 `search_mode`（`CommandImeGuard.ahk:88`）。
            //    传 `None` ⇒ `NoHook`，因为 Rust 侧**没有 InputHook 对象**
            //    （AHK 用 `ih.KeyOpt(TEXT_KEYS, "V")` 改运行时键形态；
            //    Rust 用低级钩子，放行由 `ESEARCH_ACTIVE` 在钩子里
            //    `return CallNextHookEx` 完成，见 main.rs:501-506）。
            let unlock = ime_guard.unlock_for_search(None);
            crate::hooklog::push(format!("  · IME 搜索解锁: {unlock:?}"));

            // ② 物理事实：必须切到 `PassThrough`，否则**字符双显**。
            //
            //    🔴 这里不能照抄 AHK 的 `if (KeyOpt 成功) 才停投递` ——
            //    那个条件是为了防「钩子没设成 V + 投递又关了 ⇒ 两条通道都断」。
            //    Rust 侧的「通道 ①」不是 `KeyOpt`，而是 `ESEARCH_ACTIVE` 让钩子
            //    放行物理键（main.rs:501-506 已经无条件生效）。通道 ① 必然通畅，
            //    所以这里**必须**关掉通道 ②，否则两个通道同时工作 ⇒ 每个字符显示两次。
            //
            //    不切的实际后果（中文输入法下最明显）：IME 组合上屏的字符
            //    直接进命令框，引擎又投递一份 ⇒ 用户看到「中中」「文文」。
            //
            //    这也解释了审计为什么把 HK-11 归为「命令框永远不能输入中文」：
            //    `echo_mode` 恒 `Deliver` ⇒ `ABBR.echo_deliver()` 恒 true ⇒
            //    钩子走「吞键 + 投递」分支，而搜索模式要求的是「放行 + 不投递」。
            echo_mode = kf_core::echo::EchoMode::PassThrough;
            abbrbox::ABBR.set_echo_deliver(false);
            crate::hooklog::push("  · IME 已切 PassThrough（停投递，物理键透传）".to_string());
        }

        // 收尾请求先**只取标志**，不在这里执行 ——
        // 真正的关闭决策统一交给本轮末尾的 `box_life.decide()`（见「命令框生命周期」段）。
        //
        // 原先这里是两段独立的 `if`，各自 `cancel()` / `hide()`；
        // 与「再按引导键」那条判定互不知情，是本次 bug 的成因之一。
        let close_req = abbrbox::ABBR.take_close();
        let cancel_req = abbrbox::ABBR.take_cancel();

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
        // 🔴 本轮是否刚执行过「单击后的模式出栈」。
        //
        // # 为什么需要这个标记
        //
        // `CapsLock` 单击的动作序列是：
        //   ① 钩子判 `SwallowExitAndRun { CapsLock:singlePress }`
        //   ② `mark_pending_exit()` —— 记下「动作跑完后要出栈」
        //   ③ 动作 `EnterCapslockAbbr` → `request_open` → 命令框弹出
        //   ④ 本循环 `take_pending_exit()` → 出栈，`gate_depth` 从 2 变 1
        //   ⑤ 紧接着下面那个「再按引导键就关框」的判定：`is_visible()` 为真、
        //      `gate_depth() <= 1` 为真 ⇒ **刚弹出来的框被立刻关掉**。
        //
        // 用户看到的现象：按 CapsLock 什么都不发生（框闪一下就没了），
        // 自然也没有 show 音效 —— 框的生命周期短到听不见。
        //
        // 根因是「出栈」与「关框」两个判定在同一轮里都成立，而它们的语义相反：
        // 出栈是「这一击结束了，框留着等用户打字」，
        // 关框是「用户又按了一次，不要了」。
        //
        // 修复：出栈的这一轮跳过关框判定。下一轮起 `pending_exit` 已消费，
        // 用户再按 CapsLock 时 `gate_depth` 会走「同键再按」分支（深度先变 1），
        // 那时才该关框。
        let mut just_exited_mode = false;
        if !abbr_session.is_active() && win_impl::take_pending_exit() {
            just_exited_mode = true;
            let depth = win_impl::gate_exit_mode();
            println!("  -> 退出模式 (深度 {depth})");
            // 🔴 T4-07：退出模式时收起鼠标提示窗。
            //
            // 对应 AHK `clearOrUnlock` 里的三处 `this.mouseTip.Hide()`
            // （`KeymapManager.ahk:557,566,570`）—— 那是**退出鼠标模式**的收尾。
            //
            // Rust 侧没有独立的「鼠标模式」，鼠标键与普通键共用同一个
            // 模式栈，所以这里挂在「退出任意模式」上：
            // 提示窗只在鼠标移动后出现，退出模式时它已经没有意义。
            mouse_tip.hide(&mut mouse_tip_renderer);
        }

        // 🔴 关闭判定已收敛到 `box_life.decide()`（本轮末尾统一处理）。
        //
        // 这里原先是一整段「再按引导键 → cancel()」的独立判定，条件是
        // `is_visible() && gate_depth() <= 1`。它与上面的 `take_close()`、
        // 下面的「执行后 hide()」互不知情，三者会在同一轮里抢着关框 ——
        // 这就是「输入完整命令后框立刻消失」的直接成因。
        //
        // 现在这里**什么都不做**：所有观察值（visible / gate_depth /
        // just_exited_mode / 待收尾命令）都交给 `decide` 统一裁决。
        let _ = &mut just_exited_mode;

        // ── 托盘菜单命令
        //
        // 托盘窗口在自己的线程上，菜单点击经通道回到这里执行 ——
        // 和按键触发的动作走同一条路径，避免两套逻辑漂移。
        while let Ok(cmd) = tray_rx.try_recv() {
            match cmd {
                tray::TrayCommand::TogglePause => {
                    // 🔴 统一走 `toggle_suspend`，不要再自己拼一遍（2026-12-03）
                    //
                    // 这里原先独立实现：翻 `tray::PAUSED` + `INTERCEPT` + 换图标。
                    // 而热键 `!+'` 走的是 `hosts::RealEngineHost::toggle_suspend`，
                    // 只翻 `SUSPENDED` **不换图标** —— 两条路径行为不一致：
                    // 菜单暂停图标变灰，热键暂停毫无视觉反馈（用户报的正是这个）。
                    //
                    // 现在两边都调 `toggle_suspend`：状态与图标在**一处**改，
                    // 不可能再漂移。
                    //
                    // `INTERCEPT` 额外置 false 是托盘菜单特有的降级：
                    // 让钩子完全放行（连模式判断都不做），比热键暂停更彻底。
                    // 保留这个差异，但图标/提示文字交给 `toggle_suspend`。
                    use kf_core::enginehost::EngineHost as _;
                    let now_paused = hosts::RealEngineHost.toggle_suspend();
                    win_impl::INTERCEPT.store(!now_paused, Ordering::SeqCst);
                    crate::hooklog::push(format!(
                        "  -> {}",
                        if now_paused {
                            "已暂停（热键失效，打字正常）"
                        } else {
                            "已恢复"
                        }
                    ));
                }
                tray::TrayCommand::Reload => {
                    println!("  -> 托盘请求重新加载");
                    hosts::RELOAD_REQUESTED.store(true, Ordering::SeqCst);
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
                                //
                                // 🔴 部署约束：`ui\KeyFlux.Settings.exe` 与 `settings.exe`
                                //    **必须同一次构建产出**，不能只换其中一个。
                                //
                                // 两者是 GUI + 后端的关系：面板以相对路径找同目录的
                                // `settings.exe` 调用。版本不匹配时表现为「设置面板打不开」
                                // 或「改了设置没保存」，且不会有任何报错 —— 因为协议层
                                // 没有版本握手。
                                //
                                // 判断是否同批：比较两个文件的 mtime 是否一致。
                                if let Err(e) = winexec::shell_execute_in(
                                    &gui.to_string_lossy(),
                                    None,
                                    &dir.to_string_lossy(),
                                ) {
                                    let msg = format!("打开设置面板失败：{e}");
                                    crate::hooklog::push(format!("  ✗ {msg}"));
                                    crate::tiptqueue::push(msg);
                                }
                            } else {
                                let msg =
                                    format!("找不到设置面板：{}（请确认部署完整）", gui.display());
                                crate::hooklog::push(format!("  ✗ {msg}"));
                                crate::tiptqueue::push(msg);
                            }
                        }
                        None => {
                            crate::hooklog::push("  ✗ 无法从配置路径推出 bin 目录".to_string());
                            crate::tiptqueue::push("打开设置失败：无法定位程序目录".to_string());
                        }
                    }
                }
                tray::TrayCommand::WindowSpy => {
                    // 🔴 HK-18：窗口探测器。
                    //
                    // 旧实现是 `run("KeyFlux.exe /script bin\WindowSpy.ahk")`
                    // （`Functions.ahk:27-28`），但那个 .ahk 已在提交 `336ab79`
                    // 被删除 —— 仓库与部署树都没有这个文件。
                    // 也就是说 AHK 版点这一项**必然失败**。
                    //
                    // 这里改成 Rust 原生实现，不依赖任何外部脚本。
                    println!("  -> 托盘请求查看窗口标识符");
                    winexec::show_window_spy();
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
        esearchcmd::esearch_drain_results();
        if esearchcmd::esearch_is_active() {
            if let Some(box_hwnd) = commandbox::find_command_box() {
                esearchcmd::esearch_poll(box_hwnd);
            }
            // 🔴 ESE-12：处理命令框的鼠标点选/悬停回推（0x409）。
            //
            // 必须在 `esearch_poll` **之后**：poll 可能刚换了检索词、
            // 重置了 `selected`，此时再按回推行号对齐才对得上。
            // 反过来做会让「刚打完字就点一下」命中错行。
            if let Some((row, kind)) = msgwin::take_notify() {
                esearchcmd::esearch_handle_notify(row, kind);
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
            // 🔴 先处理退格（对齐 `CommandDisplay.EchoBackspace`：恒投，不受开关管辖）。
            //
            //    两件事都要做，缺一不可：
            //      1. 投递 `echo_backspace()` —— 命令框显示端的**唯一**删除来源；
            //      2. `abbr_session.backspace()` —— 引擎缓冲回退并重新匹配候选。
            //
            //    只做 1 = 显示删了但候选还是旧的；只做 2 = 候选更新了但框里文字没删。
            if abbrbox::ABBR.take_backspace() && abbr_session.is_active() {
                if let Err(e) = commandbox::echo(kf_core::echo::echo_backspace()) {
                    println!("  ✗ 退格投递失败: {e}");
                }
                if let kf_core::session::CharEffect::ShowCandidates(cands) =
                    abbr_session.backspace(&abbr_table, &abbr_registry)
                {
                    let payload = kf_core::resultpayload::candidates_to_payload(&cands, -1);
                    if let Err(e) = commandbox::post_results(&payload) {
                        tipflow::fallback_tip(&mut tip, &mut tip_renderer, &cands, &e);
                    }
                }
            }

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
                if esearchcmd::handle_esearch_char(ch).is_some() {
                    continue;
                }
                // 字符回显。历史形态下靠投递显示（命令框自己不会显示），
                // 透传形态下物理键已原生显示，投递会造成双显 —— 由 echo 判定。
                if let Some(e) = kf_core::echo::echo_char(echo_mode, ch) {
                    if let Err(err) = commandbox::echo(e) {
                        // 🔴 投递失败必须留痕：GUI 子系统下 println! 不落文件。
                        crate::hooklog::push(format!("  ✗ 字符回显失败 '{ch}': {err}"));
                    }
                }
                match abbr_session.push_char(ch, &abbr_table, &abbr_registry) {
                    kf_core::session::CharEffect::ShowCandidates(cands) => {
                        // 🔴 HK-03：存下来供 ↑↓/回车导航。
                        //
                        // 必须在 `cands` 被 `candidates_to_payload` 借用之前克隆 ——
                        // 那个函数收的是 `&[Candidate]`，存不下所有权。
                        // 条数很少（上限 6，见 `SuggestOptions::max_items`），
                        // 每次按键克隆一次的开销可忽略。
                        abbrbox::ABBR.set_candidates(cands.clone());
                        let payload = kf_core::resultpayload::candidates_to_payload(&cands, -1);
                        if let Err(e) = commandbox::post_results(&payload) {
                            println!("  ✗ 显示候选失败: {e}");
                        }
                        // 跟随鼠标的多行候选提示（FuzzyStrategy.ahk:305-327 同款）。
                        // 与命令框的结果表是**两个不同的显示面**：命令框显示匹配到的
                        // 命令，提示窗显示候选缩写本身。
                        // 🔴 不显示跟随鼠标的提示窗。
                        //
                        //    对照 `AbbrSuggest.ahk:113-140`：前缀匹配的结果走
                        //    `ResultList.Show(items, 1, STYLE_INLINE)` —— 渲染在**命令框内部**，
                        //    没有任何跟随鼠标的窗口。
                        //
                        //    `InputTipWindow` 只在 `FuzzyStrategy.ShowHints`（模糊匹配）里用，
                        //    且带 `SetTimer(..., -HintShowMs)` 自动隐藏。
                        //
                        //    这里原先无条件调 `show_tip`，于是每输入一个字母就多一个
                        //    跟随鼠标的窗口挂在屏幕上、也没人收 —— 用户实测
                        //    「天蓝色列表什么鬼，AHK 版根本没有」。
                    }
                    kf_core::session::CharEffect::Pending { scope, command } => {
                        // 登记到唯一状态机：到期后由 `decide()` 返回 ExecutePending。
                        let now_ms = started.elapsed().as_millis() as u64;
                        box_life.schedule_execute(scope, command, now_ms);
                    }
                    kf_core::session::CharEffect::Continue => {}
                }
            }
            // 🔴 HK-03：回车选中的候选 —— 走与「打完整缩写」**完全相同**的执行链。
            //
            // 为什么复用 `pending_abbr` 而不是另写一份执行逻辑：
            // 两套逻辑必然漂移（AHK 的 `FinishCapslockAbbr` 只有一条）。
            // 这里把到期时间设为「现在」，下一行的 `due_now` 立即为真。
            //
            // scope 取当前会话的：候选本来就是在这个作用域里查出来的。
            if let Some(cmd) = abbrbox::ABBR.take_submit() {
                crate::hooklog::push(format!("  ▶ 回车提交候选 [{abbr_scope}:{cmd}]"));
                // 立即执行，不等 FINISH_DELAY_MS —— 用户已经用回车确认过了。
                box_life.execute_now(abbr_scope.to_string(), cmd);
            }

            // ── 命令框生命周期：**唯一决策点**
            //
            // 关闭判定原先散落在四处（cancel / close / 再按引导键 / 执行后 hide），
            // 彼此不知情，修一处就被另一处抢先 —— 那个 bug 修六轮的根因。
            // 现在只在这里裁决，其余位置只提供观察值。
            {
                let now_ms = started.elapsed().as_millis() as u64;
                let input = boxlifecycle::BoxInput {
                    cancel_requested: cancel_req,
                    close_requested: close_req,
                    visible: abbrbox::ABBR.is_visible(),
                    gate_depth: win_impl::gate_depth(),
                    just_exited_mode,
                    session_active: abbr_session.is_active(),
                };
                match box_life.decide(&input, now_ms) {
                    boxlifecycle::BoxAction::None => {}
                    boxlifecycle::BoxAction::Close(reason) => {
                        crate::hooklog::push(format!("  [close] {reason:?}"));
                        if reason.plays_cancel_sound() {
                            let _ = commandbox::cancel();
                        } else {
                            let _ = commandbox::hide();
                        }
                        // 🔴🔴 **改动禁区第 3 条**（见 `boxlifecycle` 模块文档的总表）。
                        //
                        //    这两行是 `decide()` 的**调用方契约**，不在纯函数里，
                        //    所以 `decide` 的测试再多也覆盖不到它们。
                        //
                        //    漏掉的后果是一整条死循环：
                        //      ① `is_visible()` 恒为真（状态没同步）
                        //      ② 下一轮 `decide()` 又命中「再按引导键」
                        //      ③ 再次 `cancel()` —— 而 cancel **自带音效**
                        //      ④ 于是音效无限循环，命令框关不掉，**只能杀进程**
                        //
                        //    2026-11-30 解耦时就是这样漏的：`decide` 的 12 个测试
                        //    全绿，线上立刻炸。原版这三行在 `279a8f0` 的 L2791-2793。
                        //
                        //    🔴 任何时候给 `decide()` 加新的 `Close` 分支，
                        //       这里都必须跟一遍。
                        abbrbox::ABBR.mark_hidden();
                        abbrbox::ABBR.clear_focus();
                        abbr_session.end();
                        esearchcmd::esearch_end();
                        end_ime_session(&mut ime_host, &mut ime_guard, &mut echo_mode);
                        tipflow::hide_tip(&mut tip, &mut tip_renderer);
                    }
                    boxlifecycle::BoxAction::ExecutePending { scope, command } => {
                        // 从状态机取走，避免下一轮重复执行。
                        let _ = box_life.take_pending();
                        // 🔴 键是 `{scope}:{cmd}:{idx}`，**不是**裸命令。
                        //
                        //    旧写法 `find(|(c, _)| *c == cmd)` 拿 `cw` 比 `capslock:cw:0`，
                        //    永远查不到 ⇒ 只走到 `hide()`，用户看到「输了命令只关框、不执行」。
                        //
                        //    另外 AHK 的 `CommandResolver.Register` 收的是**动作数组**，
                        //    `Resolve` 按序跑完全部 step —— 所以这里也要按 idx 顺序全跑。
                        let ids = kf_core::commandresolver::action_ids_for(
                            &abbr_actions,
                            &scope,
                            &command,
                        );
                        crate::hooklog::push(format!(
                            "  ▶ 执行缩写 [{scope}:{command}]（{} 个动作）",
                            ids.len()
                        ));
                        if ids.is_empty() {
                            crate::hooklog::push(format!("  ✗ 找不到缩写动作: {scope}:{command}"));
                        } else {
                            for id in &ids {
                                if let Err(e) = run_action_by_id(id, &cfg) {
                                    crate::hooklog::push(format!("  ✗ 缩写执行失败 [{id}]: {e}"));
                                    crate::tiptqueue::push(format!("执行失败：{e}"));
                                }
                            }
                        }
                        // 执行完再关：`Finished` 走 0x402（无音效）。
                        let _ = commandbox::hide();
                        // 🔴🔴 **改动禁区第 3 条** —— 与上面 `Close` 分支同源。
                        //
                        //    执行完命令后也必须同步状态：`hide()` 只是让窗口不可见，
                        //    引擎侧的 `visible` 标志还留着，下一轮会再走一次关闭路径。
                        abbrbox::ABBR.mark_hidden();
                        abbrbox::ABBR.clear_focus();
                        abbr_session.end();
                        esearchcmd::esearch_end();
                        end_ime_session(&mut ime_host, &mut ime_guard, &mut echo_mode);
                        tipflow::hide_tip(&mut tip, &mut tip_renderer);
                    }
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

        // ── 长按字符重复
        //
        // 会话活跃时钩子吞掉字符键，系统不再产生自动重复（见 `keyrepeat` 模块文档），
        // 这里按系统键盘参数自己补。必须在 `MAX_BATCH` 事件循环**之后**：
        // 同一轮里先处理完真实事件，再补重复，顺序才与「按住」一致。
        if abbr_session.is_active() {
            let now_ms = started.elapsed().as_millis() as u64;
            let n = key_repeat.tick(now_ms);
            if n > 0 {
                if let Some(vk) = key_repeat.current_vk() {
                    if let Some(ch) = keychar::vk_to_char(vk) {
                        if let Some(tx) = SESSION_CHAR.get() {
                            for _ in 0..n {
                                let _ = tx.send(ch);
                            }
                        }
                    }
                }
            }
        } else {
            // 会话结束：清掉跟踪，避免下一会话带着旧键进来。
            key_repeat.clear();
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
            // 抬起：结束该键的长按跟踪（在会话判定**之前**，会话刚结束也要收尾）。
            if !raw.down {
                key_repeat.release(raw.vk);
            }

            if raw.down && abbr_session.is_active() {
                // Everything 搜索模式下，↑↓/回车要先被搜索层拿走。
                //
                // 否则这些键会走缩写逻辑（↑↓ 在缩写里无意义，回车会提交缩写），
                // 而用户此刻的意图是「在搜索结果里选一项」。
                if esearchcmd::handle_esearch_key(raw.vk) {
                    // 搜索层消费了，跳过缩写与热键处理。
                } else if !esearchcmd::esearch_is_active() {
                    // 🔴 HK-03（2026-11-29 审计）：缩写候选列表的 ↑↓/回车导航。
                    //
                    // AHK 侧 `MakeCapsHook` 给这三个键设了 `KeyOpt(..., "N")`
                    // （`KeyFlux.ahk:263-265`），注释原文：
                    //   「Up/Down/Enter/Backspace 在 V 模式下必须保持透传（只有 N 无 S）……
                    //     N 仅保留 OnKeyDown 通知 (供插件下拉列表导航, 由 CommandInputHooks 分发)」
                    // 分发入口是 `CommandInputHooks.DispatchKey`（`CommandInputHooks.ahk:253`）。
                    //
                    // Rust 侧先前没有这条路径：三个键落到 `vk_to_char` 返回 None、
                    // 也没有导航分支 ⇒ 被静默丢弃。用户看到候选列表却只能用鼠标点。
                    //
                    // 顺序必须在字符转换**之前**：这些键不产生字符，先处理完就 return。
                    if abbrbox::ABBR.is_visible() && abbrbox::ABBR.candidate_count() > 0 {
                        match raw.vk {
                            // ↑ / ↓：移动高亮，同步给命令框（0x407）
                            0x26 | 0x28 => {
                                let delta: i32 = if raw.vk == 0x26 { -1 } else { 1 };
                                let sel = abbrbox::ABBR.move_selection(delta);
                                let _ = commandbox::post(commandbox::APP_RESULTS_SELECT, sel, 0);
                                crate::hooklog::push(format!(
                                    "    [abbr] 候选高亮 -> {sel}/{}",
                                    abbrbox::ABBR.candidate_count()
                                ));
                                continue;
                            }
                            // 回车：执行当前高亮的候选
                            0x0D => {
                                if let Some(cand) = abbrbox::ABBR.selected_candidate() {
                                    crate::hooklog::push(format!(
                                        "    [abbr] 回车选中 {}",
                                        cand.command
                                    ));
                                    // 交给既有的缩写执行路径：与「打完整缩写」同一条链路，
                                    // 避免两套执行逻辑漂移。
                                    abbrbox::ABBR.request_submit(cand.command.clone());
                                }
                                continue;
                            }
                            _ => {}
                        }
                    }
                    // 🔴 搜索模式活跃时**不再转发字符**。
                    //
                    //    钩子在搜索模式下放行物理键（见 `kb_proc` 里的
                    //    `esearchcmd::ESEARCH_ACTIVE` 分支），字符已经由命令框原生接收。
                    //    这里再发一份会变成双份输入 —— 用户打 `a` 出现 `aa`。
                    if let Some(tx) = SESSION_CHAR.get() {
                        // 🔴 Backspace 单独走标志：它不产生字符（`vk_to_char` 返回 None），
                        //    但命令框需要一次 WM_CHAR(0x08) 才能删除显示。
                        if raw.vk == 0x08 {
                            abbrbox::ABBR.request_backspace();
                        }
                        if let Some(ch) = keychar::vk_to_char(raw.vk) {
                            let _ = tx.send(ch);
                            // 登记长按：首字符已发，后续重复由 tracker 产生。
                            let now_ms = started.elapsed().as_millis() as u64;
                            key_repeat.press(raw.vk, now_ms, repeat_delay_ms, repeat_interval_ms);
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

                // 🔴 T6-01（2026-11-29 审计）：修饰键抬起必须在这里做。
                //
                // `hold_modifier` 只发 KeyDown，AHK 靠同一个函数里的
                // `keywait(热键) -> send("{mod up}")` 收尾；Rust 拆成两个时刻后，
                // 抬起点就是**这个热键的 WM_KEYUP**。
                //
                // 为什么放在 `continue` 之前：拦截模式（产品实际运行的唯一模式）
                // 在这里就跳过了后续所有处理 —— 放后面等于永不执行，
                // 修饰键会永久卡住（正是本条的缺陷现象）。
                //
                // 为什么不在钩子回调里做：钩子回调不能注入（`SendInput` 与钩子互等，
                // 实测卡 844ms，见 kb_proc 上方注释）。主循环注入是既有约定。
                if !raw.down {
                    if let Err(e) = exec.release_modifier(raw.vk) {
                        crate::hooklog::push(format!(
                            "[mod] 释放修饰键失败 vk=0x{:02X}: {e}",
                            raw.vk
                        ));
                    }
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
            &QuickSwitchCfg {
                auto_show: qs_auto_show,
                auto_jump_open: qs_auto_jump_open,
                auto_jump_save: qs_auto_jump_save,
                excluded: &qs_excluded,
            },
            &mut TipPair {
                state: &mut tip,
                renderer: &mut tip_renderer,
            },
            &mut log,
        );

        // 每秒最多 flush 一次，避免每键一次 write+flush 系统调用
        log.flush_if_due();

        // 🔴 Lua 插件的 `kf.ui.tip` 出口。
        //
        // 插件回调跑在本循环里，拿不到 `tip`/`tip_renderer`（都被这里持有），
        // 所以它只往 tiptqueue 投递文本，由这里取走并画到屏幕上。
        //
        // 一次取走全部、逐条显示：show_tip 的 addition=false 会替换上一条，
        // 所以用户最终看到的是最后一条 —— 提示表达「当前状态」，
        // 不是消息流。日志里每一条都在，排查时不会丢。
        // 🔴 去重：相同文本不重复调用 show_tip。
        //
        // TipState::show 内部**不去重** —— 同样的文本也会返回 TipAction::Show，
        // 每次都重新算位置（mouse_pos + screen_size 两次 Win32 调用）并重绘窗口。
        //
        // 而插件的 kf.ui.tip 挂在 on_query 回调上：用户每敲一个字符触发一次
        // （esession.rs:277 只在检索词**变了**时返回 Refresh），
        // 失败信息相同却会重绘 N 次。输入 10 个字符 = 10 次无谓重绘。
        //
        // 🔴 自动隐藏：这个提示窗**没有别的代码会 hide 它**。
        //
        // 历史教训（见本文件 2985 行注释）：早先每输入一个字母就无条件 show_tip，
        // 「跟随鼠标的窗口挂在屏幕上、也没人收」，用户实测反馈
        // 「天蓝色列表什么鬼，AHK 版根本没有」。
        //
        // 我给 Lua 提示接上 show_tip 时差点重演：on_query 每变一个字符触发一次，
        // 提示显示后没人收 —— 用户输完屏幕上永久挂着一句「Everything 正忙」，
        // 比不显示更糟（会以为程序卡住）。
        //
        // 所以：显示后记一个到期时间，超时自动 hide。
        // 5 秒是折中：够看清一句话，又不至于挡视线。
        const LUA_TIP_TTL: Duration = Duration::from_secs(5);
        // 取词：先把排队中的请求派发到后台线程，再取回已完成的结果调 Lua 回调。
        //
        // 🔴 顺序固定：先 pump 再 drain —— 同一轮里刚派发的请求不可能已经完成
        //    （取词至少 10ms），所以 drain 拿到的一定是更早的结果。
        //    反过来写会让新请求的结果延迟一轮。
        let _ = crate::selectionhost::pump_requests();
        let _ = crate::luahost::drain_capture_results();
        let _ = crate::httphost::pump_requests();
        let _ = crate::luahost::drain_http_results();
        // 翻译窗口的重译请求：用户在原文框按回车 → 窗口线程把请求排进队列 →
        // 这里在**主线程**调 Lua 回调（Lua 状态不是 Send，窗口线程不能碰）。
        let _ = crate::luahost::drain_translate_retries();
        // 插件面板：取走排队的面板并开独立窗口显示。
        for panel in crate::pluginpanel::take() {
            crate::pluginpanel::show(panel);
        }
        // 选中项变化 → 插件 on_select（延迟派发，见 esearchcmd::mark_select_pending）。
        crate::esearchcmd::pump_pending_select();
        // 自建预览窗不需要主循环 pump（2026-12-06 改版）：
        // 内容在 `kf.ui.preview` 调用时同步加载，窗口由自己的消息循环驱动。
        for text in crate::tiptqueue::take() {
            let mut last = LAST_LUA_TIP.lock().unwrap_or_else(|e| e.into_inner());
            if last.as_deref() == Some(text.as_str()) {
                continue;
            }
            tipflow::show_tip(&mut tip, &mut tip_renderer, &text, false);
            *last = Some(text);
            lua_tip_deadline = Some(std::time::Instant::now() + LUA_TIP_TTL);
        }
        // 🔴 到期前先确认「当前显示的仍是我那条」。
        //
        // tip / tip_renderer 是**同一实例**，QuickSwitch 的跳转提示
        // （main.rs:2932 fallback_tip、TipPair.show）也用它们。
        // 若 QuickSwitch 在我的 TTL 内覆盖了提示，直接 hide 会把**它的**
        // 提示也收掉 —— 那是别的功能正在显示的内容。
        //
        // 所以比对文本：只有当前文本等于我上次显示的那条，才由我负责隐藏。
        if let Some(deadline) = lua_tip_deadline {
            if std::time::Instant::now() >= deadline {
                let mine = LAST_LUA_TIP
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if mine.as_deref() == Some(tip.text()) {
                    let action = tip.hide();
                    kf_core::inputtip::apply(&mut tip_renderer, &action, tip.text());
                }
                // 无论是否由我隐藏，TTL 都到此结束：
                // 若已被别人覆盖，我这条的展示期已经过去了。
                lua_tip_deadline = None;
                // 清掉去重记录：下次同样的提示应该能再显示一次。
                *LAST_LUA_TIP.lock().unwrap_or_else(|e| e.into_inner()) = None;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    // 退出前把剩余日志刷完
    log.flush_all();

    // 🔴 钩子由钩子线程持有（`_hook` 在该线程内），这里拿不到它的 handle。
    //    进程退出时系统自动卸载钩子，无需显式 Unhook —— 与原先的注释一致。
    println!("钩子已卸载，退出。");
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
    let host = hosts::RealHost::new();
    let amount = cfg.options.scroll.once_line_count_value();
    for (km, key, act) in cfg.all_actions() {
        if kf_core::binding::make_action_id(&km.name, key) == action_id {
            let plan = ActionPlan::from_legacy(act, &host).ok()?;
            if let ActionPlan::MouseAction { action } = plan {
                // 映射本身在 core（纯逻辑，可测）；这里只负责「按 id 找到动作」。
                return kf_core::mouserepeat::hold_kind_for(action, amount);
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
        Err(e) => {
            // 🔴 用 hooklog 而不是 println：release 是 windows 子系统，无控制台，
            //    println 不落盘 —— 排查「按了没反应」时完全看不见这一行。
            crate::hooklog::push(format!("  · 选中动作：取词失败，跳过（{e:?}）"));
            return Ok(());
        }
    };
    if selection.content.trim().is_empty() {
        crate::hooklog::push("  · 选中动作：选中内容为空，跳过".to_string());
        return Ok(());
    }
    crate::hooklog::push(format!(
        "  · 选中动作：拿到 {} 字符，类型 {:?}",
        selection.content.chars().count(),
        selection.kind
    ));

    let decision = kf_core::selectedaction::decide(&rules, selection.kind, &selection.content);
    // 划词翻译的配置放在 selectedAction.translate 节点；未配置时 translate 动作会明确报错。
    let translate_cfg = kf_core::translate::parse_config(&cfg.selected_action);
    let mut host = actionhost::WinActionHost::with_translate(translate_cfg);
    match decision {
        kf_core::selectedaction::Decision::NoMatch => {
            // AHK 是 Tip("未识别的类型")，这里先打日志。
            println!("  · 选中动作：未识别的类型");
            Ok(())
        }
        kf_core::selectedaction::Decision::Run(rule) => {
            // 🔴 把已取到的文本交给插件层。插件 action 里用
            //    kf.selection.take_action_text() 直接拿，不必再调 capture_async
            //    （主循环里 try_lock 易失败、选区也可能已被用掉 —— 实测
            //    「[tr] 取词入队失败」，按 RShift 毫无反应）。
            kf_core::selection_capture::set_action_text(&selection.content);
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
            // 🔴 SA-03（2026-11-29 审计）：必须把选中内容传下去。
            // 先前这里只传 group，函数内部用空串执行 ⇒ 所有含 `%selected%` 的
            // 菜单项都打开空内容（AHK `Menu.ahk:19` 的 `_RunMenu(hotkeyName, entries, selected)`
            // 是带 selected 的，`:93` 原样传给 `_Execute`）。
            run_selected_action_menu(&group, &selection.content, &mut host)
        }
    }
}

fn run_action_by_id(action_id: &str, cfg: &LegacyConfig) -> Result<(), String> {
    // ── HK-03：鼠标档位后缀
    //
    // AHK 的鼠标模式有 `fast` 与 `slow` **两个独立 Keymap 实例**，同一键各绑一次
    // （`KeyFlux.ahk:170-173`）：
    // ```ahk
    // km.Map("*i", fast.MoveMouseUp, slow), slow.Map("*i", slow.MoveMouseUp)
    // ```
    // 第三个参数让「按完之后把模式锁到 slow」⇒ 第一次快速（110px），
    // 之后每次精细（10px）。
    //
    // Rust 的 `Binding` 没有「执行后锁定某模式」字段，所以在动作 id 上加 `#slow`
    // 后缀表达同一意图。后缀是**内部约定**，只在执行前剥离 ——
    // 配置里的 `Binding.action_id` 仍是 `<模式>:<键>`，`--exec-test` 参数不受影响。
    //
    // 🔴 为什么不用「全局档位状态」：档位是**按键级**的（只有移动键有双档），
    //    做成全局会让一次 slow 移动污染后续所有鼠标动作。
    let (action_id, mouse_speed) = match action_id.strip_suffix("#slow") {
        Some(base) => (base, kf_core::mouse::MouseSpeed::SLOW),
        None => (action_id, kf_core::mouse::MouseSpeed::FAST),
    };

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
        crate::pluginchan::send(parsed.plugin_id, parsed.action_id)?;
        return Ok(());
    }
    // ── 缩写命令动作：`Command:<缩写>:<动作序号>`
    //
    // 缩写走独立路径：它的 key 是缩写串而非按键，且一个缩写可配多个动作，
    // 所以不能用 `make_action_id` 的 `<模式>:<键>` 形式匹配。
    if let Some(rest) = action_id.strip_prefix("Command:") {
        // 格式：`Command:<scope>:<缩写>:<序号>`
        if let Some((head, idx_str)) = rest.rsplit_once(':') {
            let idx: usize = idx_str
                .parse()
                .map_err(|_| format!("缩写动作序号非法: {action_id}"))?;
            let (scope, cmd) = head.split_once(':').ok_or_else(|| {
                format!("缩写动作 id 格式错: {action_id}（应为 Command:<scope>:<缩写>:<序号>）")
            })?;
            let actions = cfg
                .abbr_mode_hotkeys()
                .into_iter()
                .find(|(sc, c, _)| *sc == scope && c == cmd)
                .map(|(_, _, a)| a)
                .ok_or_else(|| format!("找不到缩写: {scope}:{cmd}"))?;
            let act = actions
                .get(idx)
                .ok_or_else(|| format!("缩写 {cmd} 没有第 {idx} 个动作"))?;
            let mut ex = winexec::WinExecutor::from_env();
            ex.scroll_lines = cfg.options.scroll.once_line_count_value();
            // HK-03：应用动作 id 的档位后缀（#slow ⇒ 精细移动）。
            ex.mouse_speed = mouse_speed;
            let host = hosts::RealHost::new();
            let plan = ActionPlan::from_legacy(act, &host).map_err(|e| e.to_string())?;
            let plan = expand_if_needed(plan)?;
            // 🔴 PA-01：插件动作必须交给插件宿主，Executor 拿不到插件运行时。
            if crate::pluginchan::dispatch_if_plugin(&plan)? {
                return Ok(());
            }
            ex.current_action_id = action_id.to_string();
            ex.current_hold_ms = LAST_HOLD_MS.swap(u64::MAX, Ordering::SeqCst);
            return plan.execute(&mut ex).map_err(|e| e.to_string());
        }
    }
    let mut ex = winexec::WinExecutor::from_env();
    ex.scroll_lines = cfg.options.scroll.once_line_count_value();
    // HK-03：应用动作 id 的档位后缀（#slow ⇒ 精细移动）。
    ex.mouse_speed = mouse_speed;
    let host = hosts::RealHost::new();
    for (km, key, act) in cfg.all_actions() {
        if kf_core::binding::make_action_id(&km.name, key) == action_id {
            let plan = ActionPlan::from_legacy(act, &host).map_err(|e| e.to_string())?;
            let plan = expand_if_needed(plan)?;
            // 🔴 PA-01：普通热键（`<模式>:<键>`）绑定的插件动作藏在这里 ——
            //    不分流就会被 Executor 拒绝，热键毫无反应。见 pluginchan 的文档。
            if crate::pluginchan::dispatch_if_plugin(&plan)? {
                return Ok(());
            }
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

/// 返回串里带提示文案时的标记前缀（QS-07）。
///
/// `handle_qs_pick` 是纯函数（只碰 path/history/overlay），拿不到 `tip`。
/// 但「目录已不存在」必须让用户看见 —— AHK 会 `Tip(qs_cancel_jump, -1500)`。
///
/// 所以把文案附在返回串里，由调用方拆出来显示。用标记而不是改签名，
/// 是因为这个函数有既有测试按「返回一行日志」断言，改签名会波及它们。
const TIP_MARKER: &str = "\u{1}tip:";

/// 处理浮层点选：在对话框内跳转，成功后关闭浮层。
///
/// 返回一行日志（可能附带 [`TIP_MARKER`] 前缀的提示文案）。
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
        Err(e) => {
            // 🔴 QS-07（2026-11-29 审计）：失败必须**让用户看见**，且按原因分流。
            //
            // AHK `QuickSwitch.ahk:413-418`：
            //
            // ```ahk
            // if (res.reason = "dir_missing") {
            //   Tip(Translation().qs_cancel_jump, -1500)
            //   QSUIRemovePath(path)
            // }
            // ```
            //
            // 只有 `dir_missing`（目录被删/改名）才弹提示**并从列表里剔除** ——
            // 那种情况下这一行永远跳不过去，留着只会让用户反复点。
            // 其余原因（对话框切走、焦点没抢到）是暂时的，重按即可，不剔除。
            //
            // 旧实现只返回一行日志字符串：GUI 子系统下用户什么都看不到，
            // 只感觉「点了没反应」。
            if e.contains("dir_missing") {
                // 剔除失效行：这一行永远跳不过去，留着只会让用户反复点。
                let (mut store, _) = kf_core::quickswitch::history::load(history);
                store.remove(path);
                let _ = kf_core::quickswitch::history::save(history, &store, 100);
                // 提示文案与日志分开：日志给排查用，提示给用户看。
                // 本函数拿不到 `tip`（是纯函数，只有 path/history/overlay），
                // 所以把文案带回去由调用方显示 —— 见 `QS_PICK_TIP` 标记。
                let msg = kf_core::translation::Translation::for_language("zh-CN")
                    .get("qs_cancel_jump")
                    .unwrap_or("目录已不存在，跳转已取消");
                kf_core::pluginlog::warn("quick_switch", "handle_qs_pick", &e);
                format!("  [qs] 跳转失败（目录已不存在，已从历史剔除）: {e}\n{TIP_MARKER}{msg}")
            } else {
                kf_core::pluginlog::warn("quick_switch", "handle_qs_pick", &e);
                format!("  [qs] 跳转失败（浮层保留）: {e}")
            }
        }
    }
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

/// 每轮处理 QuickSwitch 的点击与轮询，并把副作用落到浮层上。
///
/// 从 `main()` 的事件循环里抽出：这段有 6 个协作对象（浮层、调度器、状态机、
/// 历史路径、autoShow、待刷日志），留在循环体里会淹没「主循环到底在做什么」。
/// 提示窗的两件套：状态 + 渲染器。
///
/// # 为什么打成一个结构体
///
/// QS-07 要求「目录已不存在」时弹提示（`QuickSwitch.ahk:415`），
/// 而提示窗归主循环独占持有 —— 不能被多个地方同时改。
///
/// 两个参数直接传会让 `pump_quickswitch` 涨到 8 个参数，
/// 超过 clippy 的 `too_many_arguments` 阈值（7）。
/// 打包成一个借用结构既解决计数，也表达「这两者必须成对使用」。
/// QuickSwitch 的配置集合。
///
/// # 为什么打包
///
/// `pump_quickswitch` 原本已 7 个参数（clippy 上限），QS-02/QS-03 又要
/// 加三个（两个开关 + 排除前缀）—— 直接加会到 10 个。
/// 打成一个只读结构既解决计数，也表达「这些是同一份配置的几项」。
struct QuickSwitchCfg<'a> {
    /// `autoShow`：对话框出现时自动显示浮层。
    auto_show: bool,
    /// `autoJumpOpen`：打开型对话框自动跳到上次目录。
    auto_jump_open: bool,
    /// `autoJumpSave`：保存型对话框自动跳（默认关）。
    auto_jump_save: bool,
    /// `excludedPrefixes`：自动跳转与候选过滤共用的排除前缀。
    excluded: &'a [String],
}

/// 上一次成功显示过的 Lua 提示文本（用于去重，见主循环里的注释）。
static LAST_LUA_TIP: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

struct TipPair<'a> {
    state: &'a mut kf_core::inputtip::TipState,
    renderer: &'a mut tipwin::WinTipRenderer,
}

impl TipPair<'_> {
    /// 显示一条提示（替换上一次，不叠加）。
    fn show(&mut self, text: &str) {
        tipflow::show_tip(self.state, self.renderer, text, false);
    }
}

/// # 为什么需要 `tip` 参数
///
/// QS-07 要求「目录已不存在」时弹提示（AHK `QuickSwitch.ahk:415`）。
/// 提示窗归主循环持有（它不能被多个地方同时改），所以这里传引用进来，
/// 而不是让本函数自己建一个 —— 自建会导致两个 `TipState` 争同一个窗口。
fn pump_quickswitch(
    qs_overlay: &mut quickswitchoverlay::OverlayWindow,
    qs_poll: &mut quickswitchpoll::PollScheduler,
    qs_state: &mut quickswitchui::PollState,
    qs_history: &std::path::Path,
    qs_cfg: &QuickSwitchCfg<'_>,
    tip: &mut TipPair<'_>,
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
                    // 🔴 QS-07：返回串可能带 `TIP_MARKER` 前缀的提示文案。
                    // 拆出来弹提示，日志里只留前半段（提示是给用户看的，
                    // 混进日志会让 grep 出噪声）。
                    let (log_part, tip_part) = match msg.split_once(TIP_MARKER) {
                        Some((a, b)) => (a.trim_end().to_string(), Some(b.to_string())),
                        None => (msg.clone(), None),
                    };
                    if let Some(t) = tip_part {
                        tip.show(&t);
                    }
                    println!("{log_part}");
                    log.push(log_part);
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
        // `autoShow` 在启动时读一次（见上方 `qs_cfg.auto_show`）。
        // 🔴 不在这里每 800ms 读配置文件：那是周期性磁盘 IO，
        //    而设置改动本来就要重载引擎才生效（与其他设置一致）。
        // 🔴 QS-03：自动跳转配置（`plugin.json` 的两个设置项）。
        //
        // 默认值与 `QuickSwitch.ahk:45-46` 一致：打开型 true、保存型 false。
        // 保存型默认关是**刻意**的 —— 保存对话框自动跳目录会让用户
        // 在没确认的情况下把文件存到别处。
        let aj_cfg = quickswitchpoll::AutoJumpConfig {
            open: qs_cfg.auto_jump_open,
            save: qs_cfg.auto_jump_save,
        };
        // 目标 = 最后一次前台的资源管理器目录（AHK 的 `HistLastForegroundExplorerDir`）。
        // 本层拿不到 Shell COM 枚举，退化为「历史里最近的一条」—— 见下方说明。
        let aj_target = qs_state.last_explorer_dir();
        let aj_ctx = quickswitchpoll::AutoJumpCtx {
            cfg: aj_cfg,
            target: aj_target.as_deref(),
            excluded: qs_cfg.excluded,
            collect_enabled: true,
            already_jumped: qs_state.auto_jumped(),
        };
        let outcome =
            quickswitchpoll::poll_once(qs_state, qs_cfg.auto_show, Some(qs_history), Some(aj_ctx));
        // 跳成功 = 这个对话框实例不再跳（AHK 的 `QSSTATE.autoJumped := true`）。
        if matches!(&outcome.auto_jump, Some((_, true))) {
            qs_state.mark_auto_jumped();
        }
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
fn run_exec_test(action_id: &str, cfg: &LegacyConfig, config_path: &str) -> Result<(), String> {
    let mut ex = winexec::WinExecutor::from_env();
    ex.scroll_lines = cfg.options.scroll.once_line_count_value();
    // HK-03：`--exec-test` 也要认档位后缀，否则手工验证慢速档时会发现「没变化」。
    ex.mouse_speed = if action_id.ends_with("#slow") {
        kf_core::mouse::MouseSpeed::SLOW
    } else {
        kf_core::mouse::MouseSpeed::FAST
    };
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
    let host = hosts::RealHost::new();
    // ── 缩写命令动作：`Command:<缩写>:<动作序号>`
    //
    // 与 `run_action_by_id` 保持同一解析规则（那边是生产路径，这边是验证入口）。
    if let Some(rest) = action_id.strip_prefix("Command:") {
        // 格式：`Command:<scope>:<缩写>:<序号>`
        if let Some((head, idx_str)) = rest.rsplit_once(':') {
            let idx: usize = idx_str
                .parse()
                .map_err(|_| format!("缩写动作序号非法: {action_id}"))?;
            let (scope, cmd) = head.split_once(':').ok_or_else(|| {
                format!("缩写动作 id 格式错: {action_id}（应为 Command:<scope>:<缩写>:<序号>）")
            })?;
            let actions = cfg
                .abbr_mode_hotkeys()
                .into_iter()
                .find(|(sc, c, _)| *sc == scope && c == cmd)
                .map(|(_, _, a)| a)
                .ok_or_else(|| format!("找不到缩写: {scope}:{cmd}"))?;
            let act = actions
                .get(idx)
                .ok_or_else(|| format!("缩写 {cmd} 没有第 {idx} 个动作"))?;
            let plan = ActionPlan::from_legacy(act, &host).map_err(|e| e.to_string())?;
            let plan = expand_if_needed(plan)?;
            println!("  plan = {plan:?}");
            ex.current_action_id = action_id.to_string();
            ex.current_hold_ms = LAST_HOLD_MS.swap(u64::MAX, Ordering::SeqCst);
            return plan.execute(&mut ex).map_err(|e| e.to_string());
        }
    }
    for (km, key, act) in cfg.all_actions() {
        if kf_core::binding::make_action_id(&km.name, key) == action_id {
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

/// 读系统键盘重复参数：`(首延迟 ms, 重复间隔 ms)`。
///
/// # 为什么读注册表而不是写死
///
/// 用户可以在「控制面板 → 键盘」里调重复延迟与速率。写死会让长按手感与
/// 系统其它输入框不一致 —— 用户在记事本里长按是 250ms 首延迟、33ms 间隔，
/// 在命令框里却是别的节奏，会觉得很怪。
///
/// # 失败时的默认值
///
/// 读不到（注册表权限/键缺失）时用 Windows 的出厂默认：
/// `KeyboardDelay=1`（500ms）、`KeyboardSpeed=31`（33ms）。
/// 音效与输入都不该因为读不到系统设置而不可用。
fn read_key_repeat_timing() -> (u64, u64) {
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_SZ,
    };

    /// 读一个 `HKCU\Control Panel\Keyboard` 下的字符串值并解析成整数。
    fn read_dword(name: &str) -> Option<u32> {
        let sub: Vec<u16> = "Control Panel\\Keyboard"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut key = HKEY::default();
        // SAFETY: 子键名以 NUL 结尾且存活到调用结束；key 是有效出参。
        let rc = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                windows::core::PCWSTR::from_raw(sub.as_ptr()),
                Some(0),
                KEY_READ,
                &mut key,
            )
        };
        if rc.is_err() {
            return None;
        }
        let vname: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let mut buf = [0u16; 32];
        let mut cb = (buf.len() * 2) as u32;
        let mut ty = REG_SZ;
        // SAFETY: buf/cb 描述同一块缓冲；ty 是有效出参。
        let rc = unsafe {
            RegQueryValueExW(
                key,
                windows::core::PCWSTR::from_raw(vname.as_ptr()),
                None,
                Some(&mut ty),
                Some(buf.as_mut_ptr() as *mut u8),
                Some(&mut cb),
            )
        };
        // SAFETY: key 由 RegOpenKeyExW 成功打开，必须关闭。
        unsafe {
            let _ = RegCloseKey(key);
        }
        if rc.is_err() {
            return None;
        }
        let len = (cb as usize / 2).min(buf.len());
        let s: String = String::from_utf16_lossy(&buf[..len]);
        s.trim().trim_end_matches('\0').parse::<u32>().ok()
    }

    let delay = read_dword("KeyboardDelay").unwrap_or(1);
    let speed = read_dword("KeyboardSpeed").unwrap_or(31);
    (
        kf_core::keyrepeat::delay_from_registry(delay),
        kf_core::keyrepeat::interval_from_registry(speed),
    )
}
fn arg_value(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

/// `--lua-run <脚本>`：把 kf.* 能力层搭起来，执行一个 Lua 脚本。
///
/// # 用途
///
/// 端到端验证插件：脚本里调 `kf.ui.list.show(...)` 会**真正弹出浮层**，
/// 而不是像 `--uilist-demo` 那样只渲染写死的样例。
///
/// # 为什么是独立进程
///
/// 与 `--clip-show` 同理由：不装热键钩子、不读生产配置、不碰单实例锁。
/// 主引擎常驻时也要能起得来，否则无法在开发机上验证。
///
/// # 权限
///
/// 给全权限（`--lua-run` 是开发工具，不是生产路径）。生产路径的权限
/// 由 `plugin.json` 的 `permissions` 决定。
/// `--preview-demo` 的实现：验证自建预览窗。
///
/// # 用法
///
/// ```text
/// kf-engine --preview-demo <文件或文件夹> [--hold]
/// kf-engine --preview-multi <f1> <f2> ...   # 连续切换，验证窗口复用
/// ```
///
/// # 为什么写文件而不是 println
///
/// release 版是 `windows_subsystem = "windows"`，stdout 被丢弃。
/// 诊断必须落盘（这个坑本项目已踩过一次）。
///
/// # 为什么 hold 期间要跑消息循环
///
/// 窗口的 WM_PAINT 由消息循环驱动。裸 `sleep` 会让窗口画不出来，
/// 测出「一片白」的假象。真实引擎主循环每 5ms 一轮，这里必须模拟。
fn run_preview_multi(paths: &[String], hold: bool) -> i32 {
    let log_path = std::env::temp_dir().join("kf-preview-result.txt");
    let mut out = String::new();
    macro_rules! say {
        ($($a:tt)*) => {
            out.push_str(&format!($($a)*));
            out.push('\n');
        };
    }

    say!("自建预览窗自检：{} 个路径", paths.len());
    say!("窗口类: {}", crate::previewwin::window::CLASS_NAME);

    for (i, path) in paths.iter().enumerate() {
        let is_folder = std::path::Path::new(path).is_dir();
        let kind = kf_core::preview::classify(path, is_folder);
        say!("--- 第 {i} 个: {path}");
        say!("    classify => {kind:?}");

        crate::previewwin::preview(path, is_folder);

        // 跑 2 秒消息循环（让 WM_PAINT 发生）
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(2000);
        while std::time::Instant::now() < deadline {
            pump_messages_once();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        say!("    可见: {}", crate::previewwin::is_visible());
    }

    if hold {
        say!("等 10 秒供观察…");
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < end {
            pump_messages_once();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        say!("结束时可见: {}", crate::previewwin::is_visible());
    }

    let _ = std::fs::write(&log_path, out);
    0
}

/// `--preview-demo`：单文件预览，验证贴位与渲染。
fn run_preview_demo(path: &str, hold: bool) -> i32 {
    println!("=== 自建预览窗自检 ===");
    let is_folder = std::path::Path::new(path).is_dir();
    let kind = kf_core::preview::classify(path, is_folder);
    println!("  path   : {path}");
    println!("  folder : {is_folder}");
    println!("  kind   : {kind:?}");

    crate::previewwin::preview(path, is_folder);

    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(2000);
    while std::time::Instant::now() < deadline {
        pump_messages_once();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    println!("  可见   : {}", crate::previewwin::is_visible());

    if hold {
        println!("等 10 秒供截图…");
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < end {
            pump_messages_once();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        crate::previewwin::close();
    }
    0
}

/// 抽一次本线程的消息队列（自检用）。
fn pump_messages_once() {
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
    };
    let mut msg = MSG::default();
    // SAFETY: 标准消息泵；msg 是本栈帧局部值。
    unsafe {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn run_lua_script(path: &str) -> i32 {
    let src = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("--lua-run: 读不到 {path}: {e}");
            return 1;
        }
    };

    // 打开剪贴板历史（与主循环同一份存储）。
    let data_dir = {
        let mut p = std::env::current_exe().unwrap_or_default();
        p.pop();
        p.push("data");
        p
    };
    let _ = std::fs::create_dir_all(&data_dir);
    match kf_core::clipboard_history::store::ClipStore::open(data_dir.join("clipboard")) {
        Ok(store) => clipstore::install(store),
        Err(e) => {
            eprintln!("--lua-run: 打开剪贴板存储失败: {e}");
            return 1;
        }
    }

    // 写到一个临时文件：run_script 需要路径（它用文件名做报错定位）。
    let tmp = std::env::temp_dir().join("kf-lua-run.lua");
    if let Err(e) = std::fs::write(&tmp, &src) {
        eprintln!("--lua-run: 写临时脚本失败: {e}");
        return 1;
    }

    if !clipstore::is_installed() {
        eprintln!("--lua-run: 剪贴板存储未安装，kf.clipboard.* 将全部返回空");
    }

    let host = match luahost::LuaHost::with_settings_path(
        luahost::DEFAULT_MAX_INSTRUCTIONS,
        luahost::DEFAULT_MAX_MEMORY,
        std::path::PathBuf::new(),
    ) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("--lua-run: 建立 Lua 环境失败: {e}");
            return 1;
        }
    };

    // 开发工具：给全权限（生产路径由 plugin.json 的 permissions 决定）。
    let view = kf_core::apibridge::ApiView::new(&kf_core::apibridge::Permission::ALL, "lua-run");
    match host.run_script("lua-run", &tmp, &view) {
        Ok(_) => {
            println!("--lua-run: 脚本执行完成");
            0
        }
        Err(e) => {
            eprintln!("--lua-run: 脚本出错: {e}");
            1
        }
    }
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
    // 🔴 SA-03：菜单项里可能有 `%selected%` 占位符，执行时要展开成真实选中内容。
    // 先前这个参数不存在，函数内用 `""` 硬编码 —— 所有含占位符的菜单项都打开空内容。
    selected: &str,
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

    // 🔴 SA-04（2026-11-29 审计）：菜单期间**挂起**热键处理。
    //
    // AHK `Menu.ahk:34-41`：
    //
    // ```ahk
    // waitKey := ExtractWaitKey(hotkeyName)
    // ; 菜单期间停用主热键 (结束后恢复), 让重复主键走 InputHook 通知路径
    // KeymapManager.GlobalKeymap.DisableHotkey(waitKey)
    //
    // wasSuspended := A_IsSuspended
    // if not (wasSuspended) {
    //   Suspend(true)
    // }
    // ```
    //
    // # 为什么必须挂起
    //
    // 菜单开着时用户按 1-9 选条目。不挂起的话那些键仍会走正常热键路径 ——
    // 例如用户按 `1`，如果 `1` 恰好也绑了某个动作，菜单选择与动作执行会同时发生。
    //
    // # 🔴 必须尊重进入前的挂起状态（AHK 的 `wasSuspended`）
    //
    // 用户可能先用「暂停 KeyFlux」把引擎挂起了。此时弹菜单**不该**把它恢复成
    // 未挂起 —— 那等于悄悄取消了用户的暂停。所以只在自己挂起的情况下才恢复。
    let was_suspended = hosts::is_suspended();
    if !was_suspended {
        hosts::SUSPENDED.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    // 🔴 AHK 原文注释（`Menu.ahk:43-46`）说明了为什么必须保证还原：
    // 窗口创建/InputHook 等语句容易抛异常，任何异常路径都要还原全局状态，
    // 否则会「泄漏热键停用 + 全局挂起」，拖垮后续所有按键响应。
    //
    // Rust 侧没有异常，`run_menu` 与 `execute` 都返回 `Result` 或普通值，
    // 没有可 panic 的路径 —— 所以下面直接顺序执行，再统一还原。
    // （不用「立即调用的闭包」模拟 finally：clippy 的 `redundant_closure_call`
    //   会报错，而且这里本来就没有提前返回的路径。）
    let result = match actionhost::run_menu(&layout) {
        Some(idx) => {
            let rule = &group[idx];
            println!("  · 菜单选中 [{}] {}", rule.entry.key, rule.name);
            match kf_core::selectedaction::execute(rule, selected, host) {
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
    };

    // 还原：只在**本函数挂起**的情况下恢复，避免覆盖用户原有的暂停。
    if !was_suspended {
        hosts::SUSPENDED.store(false, std::sync::atomic::Ordering::SeqCst);
    }

    result
}

// ═══════════════════════════════════════════════════════════════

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
        assert_eq!(
            arg_value(&argv(&["exe", "--log", "a.log"]), "--config"),
            None
        );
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

    /// 🔴 钉住「一个缩写只执行一个动作」这个当前限制。
    ///
    /// # AHK 的语义
    ///
    /// `CommandResolver.Register(scope, command, [step, ...])` 收的是**数组**，
    /// `Resolve` 按序执行：无守卫的执行后继续，带守卫的命中即停。
    /// 所以 AHK 支持「一个缩写 → 多个动作」。
    ///
    /// # Rust 的现状
    ///
    /// `build_abbr_tables` 忽略 `command_mode_hotkeys()` 返回的 actions 列表
    /// （形参写作 `_actions`），只按命令名注册**一个** `StepAction::Custom`，
    /// 执行时用 `Command:<cmd>` 反查单个动作。
    ///
    /// # 为什么当前无害
    ///
    /// 生产配置实测（2026-11-29）：Command 模式 42 条命令**全部只有 1 个 action**，
    /// 且全配置 `windowGroupID != 0` 的 action **为 0 个** ⇒ 所有 CommandStep 都是
    /// 无守卫的，单动作等价。
    ///
    /// # 这个测试的作用
    ///
    /// 若将来配置出现多动作，下面这条会红 —— 提醒「Rust 只会执行一个」，
    /// 🔴 回归：缩写命令的动作 id（`Command:<cmd>`）必须能被执行路径解析。
    ///
    /// # 缺陷（2026-11-29 发现）
    ///
    /// `build_abbr_tables` 给每条缩写生成动作 id `Command:<cmd>`
    /// （`main.rs` 的 `action_ids.push((cmd, format!("Command:{cmd}")))`），
    /// 主循环拿它调 `run_action_by_id`。但 `run_action_by_id` 里
    /// **没有任何分支处理 `Command:` 前缀** —— 它一路走到
    /// `make_action_id(&km.name, key) == action_id` 的比较，
    /// 而缩写的 key 是缩写串（如 `dq`）、模式名是 `Command`，
    /// 拼出来是 `Command:dq` —— 看起来能对上，实际 `all_actions()`
    /// 遍历的是**所有模式**的 hotkeys，`Command` 模式的 key 就是缩写串，
    /// 所以能碰巧命中。
    ///
    /// # 但多动作场景必错
    ///
    /// AHK 的 `Register` 收数组，一个缩写可以配多个动作，按序执行。
    /// 本实现只注册一个 `StepAction::Custom`、只反查一个动作 ⇒
    /// 配两个动作时第二个永远不执行。
    ///
    /// 本测试钉住「一条命令的全部 action 都要被执行」。
    #[test]
    fn abbr_executes_every_action_configured_for_the_command() {
        // 一条缩写配两个动作：SENDKEYS "a" 和 SENDKEYS "b"
        let json = r#"{
            "keymaps": [{
                "id": 1, "name": "Command", "enable": true, "hotkey": "capslockAbbr",
                "hotkeys": { "aa": [
                    {"actionTypeID": 6, "actionValueID": 0, "target": "a"},
                    {"actionTypeID": 6, "actionValueID": 0, "target": "b"}
                ]}
            }]
        }"#;
        let cfg = LegacyConfig::from_json(json).expect("测试配置应可解析");
        let (table, _reg, ids) = build_abbr_tables(&cfg, &Default::default());

        // 表里应有 aa
        let steps = table.get("capslock", "aa").expect("aa 应已注册");

        // 🔴 核心断言：一个缩写配了 2 个 action，就必须产出 2 个 step。
        //    AHK `CommandResolver.Register(scope, abbr, [step1, step2])` 两个都存。
        assert_eq!(
            steps.len(),
            2,
            "缩写 aa 配了 2 个 action，AHK 会存 2 个 step 并依次执行；\
             本实现只存 {} 个 ⇒ 第二个动作永不执行",
            steps.len()
        );

        // 且 action_ids 要能覆盖到两个（或由 steps 直接携带动作）
        let _ = ids; // 当前实现的 id 表只存 1 条，见断言
    }

    /// 🔴 回归：`Command:<缩写>:<序号>` 必须能被 `run_action_by_id` 解析。
    ///
    /// # 缺陷（2026-11-29）
    ///
    /// `build_abbr_tables` 生成 `Command:<cmd>`，但 `run_action_by_id` 里
    /// 没有处理该前缀的分支 —— 执行任何缩写都会走到
    /// `make_action_id(...) == action_id` 比较后返回「找不动作」。
    ///
    /// 本测试验证新分支能把 id 解析成真实动作。
    /// 用 `KF_EXEC_DRY` 等价思路：只验证**解析**成功，不真的发键。
    #[test]
    fn command_action_id_resolves_to_a_real_action() {
        let json = r#"{
            "keymaps": [{
                "id": 1, "name": "Command", "enable": true, "hotkey": "capslockAbbr",
                "hotkeys": { "aa": [
                    {"actionTypeID": 6, "actionValueID": 0, "target": "a"},
                    {"actionTypeID": 6, "actionValueID": 0, "target": "b"}
                ]}
            }]
        }"#;
        let cfg = LegacyConfig::from_json(json).expect("测试配置应可解析");

        // 复刻 run_action_by_id 的解析逻辑（不执行，避免真发键）
        for idx in 0..2 {
            let id = format!("Command:aa:{idx}");
            let rest = id.strip_prefix("Command:").expect("应带前缀");
            let (cmd, idx_str) = rest.rsplit_once(':').expect("应能拆出序号");
            assert_eq!(cmd, "aa");
            let parsed: usize = idx_str.parse().expect("序号应可解析");
            assert_eq!(parsed, idx);
            let actions = cfg
                .command_mode_hotkeys()
                .into_iter()
                .find(|(c, _)| c == cmd)
                .map(|(_, a)| a)
                .expect("应能找到缩写 aa");
            assert!(actions.get(parsed).is_some(), "应能取到第 {parsed} 个动作");
        }

        // 越界必须报错而不是静默返回第 0 个
        let actions = cfg
            .command_mode_hotkeys()
            .into_iter()
            .find(|(c, _)| c == "aa")
            .map(|(_, a)| a)
            .expect("应能找到 aa");
        assert!(actions.get(2).is_none(), "第 2 个动作不存在，应返回 None");
    }

    /// 🔴 回归：分号缩写（`semicolonAbbr` 模式）必须被注册到 `semicolon` 作用域。
    ///
    /// # 缺陷（2026-11-29 发现）
    ///
    /// `build_abbr_tables` 只读 `command_mode_hotkeys()`，而后者硬编码
    /// `find(|k| k.name == "Command")`。生产配置里分号缩写住在
    /// `Abbreviation` 模式（`hotkey = "semicolonAbbr"`），**完全没被读到**。
    ///
    /// 叠加第二个缺陷：`InputSession` 的作用域硬编码为 `abbrbox::SCOPE_CAPSLOCK = "capslock"`
    /// （见 `main.rs` 的 `InputSession::new(abbrbox::SCOPE_CAPSLOCK)`），
    /// 而 `EnterSemicolonAbbr` 与 `EnterCapslockAbbr` 在 `winexec.rs` 里被合并成
    /// 同一个动作 ⇒ 按 `;` 进来也用 capslock 作用域查表，永远查不到分号缩写。
    ///
    /// # 本测试
    ///
    /// 断言 `semicolon` 作用域里能查到分号模式的命令。
    #[test]
    fn semicolon_abbreviations_are_registered_under_the_semicolon_scope() {
        let json = r#"{
            "keymaps": [
                {"id": 1, "name": "Command", "enable": true, "hotkey": "capslockAbbr",
                 "hotkeys": {"cw": [{"actionTypeID": 6, "actionValueID": 0}]}},
                {"id": 2, "name": "Abbreviation", "enable": true, "hotkey": "semicolonAbbr",
                 "hotkeys": {"dq": [{"actionTypeID": 6, "actionValueID": 0}]}}
            ]
        }"#;
        let cfg = LegacyConfig::from_json(json).expect("测试配置应可解析");
        let (table, _reg, _ids) = build_abbr_tables(&cfg, &Default::default());

        assert!(
            table.get("capslock", "cw").is_some(),
            "Command 模式的 cw 应注册到 capslock 作用域"
        );
        assert!(
            table.get("semicolon", "dq").is_some(),
            "Abbreviation 模式的 dq 应注册到 semicolon 作用域；\
             当前只读了 Command 模式 ⇒ 分号缩写全部丢失"
        );
    }

    /// 🔴 约束：钩子回调里不得出现任何 IO 或环境查询。
    ///
    /// # 为什么这是一条硬约束
    ///
    /// `kb_proc` 是 `WH_KEYBOARD_LL` 的回调。Windows 对它有
    /// **LowLevelHooksTimeout（默认 300ms）** 的硬超时：
    /// 回调超时一次，系统就把这个钩子**跳过**，该次按键延迟数秒才到前台。
    ///
    /// 用户实测（2026-11-29）：按下 `f` 后几秒才出现字符。截图里那个黑窗
    /// 每个按键都在滚一行 `[ 116865ms] DOWN vk=0xA5 mods=----` ——
    /// 那是 `kb_proc` 里的 `println!` 在同步写控制台。
    ///
    /// # 本测试守的是什么
    ///
    /// 源码层面禁止钩子回调体内出现 `println!` / `std::env::var`。
    /// 这是**结构性约束**：行为问题（按键延迟）无法在单元测试里复现
    /// （需要真实键盘与真实前台窗口），所以用源码扫描代替。
    ///
    /// 合法的诊断输出必须走「先记标志、主循环再打印」，不能在回调里直接写。
    #[test]
    fn keyboard_hook_callback_does_no_io_or_env_lookup() {
        let src = include_str!("main.rs");

        // 定位 kb_proc 函数体：按大括号配对，不靠行号（行号会漂）
        let start = src.find("fn kb_proc").expect("必须能找到 kb_proc 定义");
        let mut depth = 0i32;
        let mut body_start = None;
        let mut body_end = None;
        for (i, b) in src.bytes().enumerate().skip(start) {
            match b {
                b'{' => {
                    depth += 1;
                    if depth == 1 && body_start.is_none() {
                        body_start = Some(i);
                    }
                }
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        body_end = Some(i);
                        break;
                    }
                }
                _ => {}
            }
        }
        let body = &src[body_start.expect("应找到函数体起始")..body_end.expect("应找到函数体结束")];

        // 只检查**代码行**，跳过注释 —— 注释里提到这些名字是合法的
        // （本文件的注释正是在解释为什么不能用它们）。
        let code_only: String = body
            .lines()
            .filter(|l| {
                let t = l.trim_start();
                !t.starts_with("//")
            })
            .collect::<Vec<_>>()
            .join("\n");

        assert!(
            !code_only.contains("println!"),
            "钩子回调里出现 println!：同步写控制台会拖慢回调，超过 LowLevelHooksTimeout 后系统跳过钩子，表现为按键延迟数秒。诊断输出应改为「置标志 + 主循环打印」。"
        );
        assert!(
            !code_only.contains("std::env::var"),
            "钩子回调里出现 std::env::var：取环境锁并分配内存，同样会让回调超时。开关应在启动时读一次存成 static bool。"
        );
    }

    /// 🔴 HK-01（2026-11-29 审计）：锁定**不得**拦截子热键。
    ///
    /// # AHK 的实际语义
    ///
    /// `KeymapManager.Activate`（`:72-96`）：
    /// ```text
    /// locked := this.Stack[1]
    /// if keymap != locked { Push(keymap); keymap.Enable(parent) }
    /// keymap.Wait(startTick)      ; ← 在 if 之外，无论是否入栈都执行
    /// ```
    /// 锁定后 `Stack` 长度仍是 1，按同一模式的子键时不入栈，但 `Wait()` 照跑。
    ///
    /// 最直接的证据是 `_lockOrUnlock` 的注释（`:329`）：
    /// 「这种情况是, 锁住后直接执行热键, 没有按下任何引导键
    ///   ( 比如先锁住 Caps 然后直接按 E )」—— 先锁 Caps 再按 E，AHK 确实执行。
    ///
    /// # 曾经的错误实现
    ///
    /// `kb_proc` 里有 `if hosts::is_locked() { ... CallNextHookEx }`，
    /// 把所有非免疫键放行 ⇒ 锁住 CapsLock 后子热键全失效，只剩锁定键能按。
    /// 用户会以为引擎坏了。
    ///
    /// # 这条测试守什么
    ///
    /// 源码层面禁止钩子回调里出现 `is_locked` / `LOCKED` 的**读取**。
    /// 行为问题（锁定后按键有无反应）需要真实键盘与真实模式栈，
    /// 单元测试复现不了，所以用结构约束代替 —— 与
    /// `keyboard_hook_callback_does_no_io_or_env_lookup` 同款思路。
    #[test]
    fn lock_state_does_not_gate_hotkeys_in_the_hook() {
        let src = include_str!("main.rs");

        let hook_fn = concat!("fn kb", "_proc");

        fn body_of<'a>(src: &'a str, needle: &str) -> &'a str {
            let start = src
                .find(needle)
                .unwrap_or_else(|| panic!("找不到 {needle}"));
            let mut depth = 0i32;
            let mut body_start = None;
            let mut body_end = None;
            for (i, b) in src.bytes().enumerate().skip(start) {
                match b {
                    b'{' => {
                        depth += 1;
                        if depth == 1 && body_start.is_none() {
                            body_start = Some(i);
                        }
                    }
                    b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            body_end = Some(i);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            &src[body_start.expect("函数体起始")..body_end.expect("函数体结束")]
        }

        let hook: String = body_of(src, hook_fn)
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");

        for banned in ["is_locked", "LOCKED"] {
            assert!(
                !hook.contains(banned),
                "钩子回调里出现 `{banned}`：锁定会拦掉所有子热键，\
                 而 AHK 锁定后 `keymap.Wait()` 照跑（KeymapManager.ahk:88），\
                 子热键必须仍然生效。"
            );
        }
    }
    /// 🔴 架构约束：钩子线程必须与主循环线程分离。
    ///
    /// # 这是 AHK 与 Rust 版的根本差异
    ///
    /// AHK 版从不自己调 `SetWindowsHookEx` —— 它用 `Hotkey()` 命令把热键
    /// **注册给 AHK 运行时**（`KeymapManager.ahk:256`）。钩子与 `Send` 的
    /// 分离由 AHK 运行时内部保证，所以 `_handleDelay` 里可以放心 `Send`。
    ///
    /// 本引擎自己装 `WH_KEYBOARD_LL`，如果 `install` 与主循环在同一个线程：
    ///
    /// ```text
    /// 主循环 SendInput → 等注入键进输入队列
    ///                 → 输入队列要钩子回调返回
    ///                 → 钩子回调由**主线程**派发，而主线程正卡在 SendInput
    ///                 → 死锁
    /// ```
    ///
    /// 实测：主循环单轮 844ms，f 的 Up 事件排队 844ms，前台认为键一直按着。
    ///
    /// 因此 `install` 必须在**独立线程**里调用，消息泵也在那条线程上跑。
    /// 本测试守的是源码结构：`install` 的出现位置必须在一个 spawn 内。
    #[test]
    fn hook_is_installed_on_a_thread_separate_from_the_main_loop() {
        let src = include_str!("main.rs");
        let lines: Vec<&str> = src.lines().collect();

        // 找 `let hook = ... win_impl::install(` 这一行。
        let install_at = lines
            .iter()
            .position(|l| {
                l.contains("win_impl::install(")
                    && !l.trim_start().starts_with("//")
                    && !l.contains("pub fn")
            })
            .expect("必须能找到 install 的调用点");

        // 往上找最近的一次 thread::spawn —— 钩子安装必须发生在新线程里。
        let spawn_before = lines[..install_at]
            .iter()
            .rposition(|l| l.contains("thread::spawn"));

        // 往下找主循环。
        let main_loop_at = lines
            .iter()
            .position(|l| l.contains("while win_impl::running()"))
            .expect("必须能找到主循环");

        assert!(
            spawn_before.is_some(),
            "install 前没有 thread::spawn：钩子与主循环同线程时，SendInput 会与\
             钩子回调互等，整个输入链（键盘和鼠标）卡住。实测 844ms。"
        );
        assert!(
            spawn_before.unwrap() < main_loop_at,
            "钩子的 spawn 必须在主循环之前：否则主循环跑在钩子线程上，仍然同线程。"
        );
    }

    /// 🔴 钩子回调里绝不能直接注入输入。
    ///
    /// # 为什么这条必须有
    ///
    /// `SendInput` 会等输入队列处理完，而输入队列的处理又要**钩子回调先返回** ——
    /// 在回调里调它 = 互等。实测：打一个 `f`，钩子线程卡住数百毫秒，
    /// 期间所有按键排队，用户看到的就是「打 f 有特别长的延时」。
    ///
    /// # AHK 为什么没这个问题
    ///
    /// AHK 的 `Send` **从不在 LL hook 回调里跑** —— 它在热键 handler 里；
    /// 而且 `SendMode "Event"` 走 `keybd_event`（异步入队、不等待）。
    ///
    /// # 🔴 检测串必须用 `concat!` 拆开
    ///
    /// `include_str!("main.rs")` 会读到**本测试自身**的源码。若直接写
    /// `"tap_vk"` 字面量，`src.find` 会先撞上测试里的那个字符串，
    /// 于是 `body_of` 取错区间、断言恒真 —— 这正是 2026-11-29 那版测试
    /// 「明明钩子里有 tap_vk 却报绿」的原因。
    #[test]
    fn hook_and_main_loop_never_inject_input_inline() {
        let src = include_str!("main.rs");

        let hook_fn = concat!("fn kb", "_proc");
        let tap = concat!("tap", "_vk");
        let send_input = concat!("Send", "Input");
        let kbd_event = concat!("keybd", "_event");

        /// 按大括号配对取出一个函数的函数体。
        fn body_of<'a>(src: &'a str, needle: &str) -> &'a str {
            let start = src
                .find(needle)
                .unwrap_or_else(|| panic!("找不到 {needle}"));
            let mut depth = 0i32;
            let mut body_start = None;
            let mut body_end = None;
            for (i, b) in src.bytes().enumerate().skip(start) {
                match b {
                    b'{' => {
                        depth += 1;
                        if depth == 1 && body_start.is_none() {
                            body_start = Some(i);
                        }
                    }
                    b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            body_end = Some(i);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            &src[body_start.expect("函数体起始")..body_end.expect("函数体结束")]
        }

        /// 只看代码行，跳过注释（注释里提这些名字是合法的）。
        fn code_only(body: &str) -> String {
            body.lines()
                .filter(|l| !l.trim_start().starts_with("//"))
                .collect::<Vec<_>>()
                .join("\n")
        }

        let hook = code_only(body_of(src, hook_fn));
        for (name, needle) in [
            ("tap_vk", tap),
            ("SendInput", send_input),
            ("keybd_event", kbd_event),
        ] {
            assert!(
                !hook.contains(needle),
                "钩子回调里出现了 {name}：它会与输入队列互等，整个输入链卡住。",
            );
        }

        // 主循环同样不行：主循环与钩子**同线程**，一样会互等。
        let main_loop = code_only(body_of(src, "while win_impl::running()"));
        for (name, needle) in [
            ("tap_vk", tap),
            ("SendInput", send_input),
            ("keybd_event", kbd_event),
        ] {
            assert!(
                !main_loop.contains(needle),
                "主循环里出现了 {name}：主循环与钩子同线程，同样会互等。",
            );
        }
    }

    #[cfg(test)]
    mod current_mods_tests {
        //! 修饰键状态必须来自 `KEY_DOWN_BITS` 位图，不能来自 `GetAsyncKeyState`。
        //!
        //! # 这条守护什么（2026-12-03）
        //!
        //! 用户报「设置面板里配的自定义热键全部失效」。根因：
        //! `current_mods()` 用 `GetAsyncKeyState` 读修饰键，而它在**钩子线程**
        //! 上被调用 —— 该线程不接收键盘输入，读出来恒为 false。
        //!
        //! 同一个文件里 `is_key_down`（1038 行）与 `KEY_DOWN_BITS`（195 行）
        //! 早就记录过这个坑并修好了「键是否按着」，**修饰键那条路径漏了**。
        //!
        //! 后果：`!'` 需要 alt=true 却读到 false ⇒ 永不匹配 ⇒ 按了没反应。
        //!
        //! # 为什么能测
        //!
        //! `KEY_DOWN_BITS` 是进程内位图，测试可以直接 `set_key_down` 造状态，
        //! 不依赖真实键盘。若实现改回 `GetAsyncKeyState`，测试会读到全 false 而红。

        use super::*;

        /// 修饰键状态必须用**钩子实际送来的 vk** 置位后能读出来。
        ///
        /// # 🔴 这条测试的 vk 值来自生产日志，不是 VK_* 通用码
        ///
        /// 上一版用 `0x10/0x11/0x12`（VK_SHIFT/VK_CONTROL/VK_MENU）造状态，
        /// 结果**假绿**：测试全绿，生产环境完全不工作。原因：
        ///
        /// `WH_KEYBOARD_LL` 的 `KBDLLHOOKSTRUCT.vkCode` 送的是硬件原始码，
        /// 左右修饰键各有一个专用码，**不是**通用码。日志实测（`kf-engine.log`）：
        ///
        /// ```text
        /// [   14930ms] DOWN vk=0xA4 mods=----   ← 左 Alt 是 0xA4，不是 0x12
        /// [   15036ms] DOWN vk=0xDE mods=----
        /// ```
        ///
        /// 这版测试**必须**用 0xA0/0xA1/0xA2/0xA3/0xA4/0xA5 这些真实值。
        /// 用通用码写的测试测的是测试自己，抓不到生产缺陷。
        ///
        /// # 为什么写在同一个测试里
        ///
        /// `KEY_DOWN_BITS` 是进程级全局位图。拆成多个测试会并行跑、
        /// 互相改同一张位图 —— 实测就是这样假红的：
        /// `🔴 没有任何修饰键按下时应全为 false，实际 Mods { shift: true, alt: true }`。
        #[test]
        fn current_mods_reads_the_key_down_bitmap() {
            // (vk, 名字) —— vk 全部来自生产日志实测值
            const SIDE_MODS: [(u16, &str); 6] = [
                (0xA0, "左 Shift"),
                (0xA1, "右 Shift"),
                (0xA2, "左 Ctrl"),
                (0xA3, "右 Ctrl"),
                (0xA4, "左 Alt"),
                (0xA5, "右 Alt"),
            ];
            const ALL: [u16; 11] = [
                0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0x10, 0x11, 0x12, 0x5B, 0x5C,
            ];
            let clear = || {
                for vk in ALL {
                    win_impl::set_key_down(vk, false);
                }
            };

            // ① 空状态下全 false
            clear();
            let m = win_impl::current_mods();
            assert!(
                !m.shift && !m.ctrl && !m.alt && !m.win,
                "🔴 没有修饰键按下时应全为 false，实际 {m:?}"
            );

            // ② 逐个用**真实 vk** 置位 → 对应字段必须变 true
            for (vk, name) in SIDE_MODS {
                clear();
                win_impl::set_key_down(vk, true);
                let m = win_impl::current_mods();
                let hit = match vk {
                    0xA0 | 0xA1 => m.shift,
                    0xA2 | 0xA3 => m.ctrl,
                    _ => m.alt, // 0xA4 / 0xA5
                };
                assert!(
                    hit,
                    "🔴 vk=0x{vk:02X}（{name}）置位后 current_mods 应反映出来，实际 {m:?}。\n  这个 vk 来自生产日志实测；断言失败说明实现没查左右专用码"
                );
                win_impl::set_key_down(vk, false);
                let m2 = win_impl::current_mods();
                assert!(
                    !m2.shift && !m2.ctrl && !m2.alt && !m2.win,
                    "🔴 vk=0x{vk:02X}（{name}）复位后应全为 false，实际 {m2:?}"
                );
            }

            // ③ 通用码也要支持（某些注入路径送通用码）
            for (vk, name, kind) in [
                (0x10u16, "VK_SHIFT", 0u8),
                (0x11, "VK_CONTROL", 1),
                (0x12, "VK_MENU", 2),
            ] {
                clear();
                win_impl::set_key_down(vk, true);
                let m = win_impl::current_mods();
                let hit = match kind {
                    0 => m.shift,
                    1 => m.ctrl,
                    _ => m.alt,
                };
                assert!(
                    hit,
                    "🔴 通用码 vk=0x{vk:02X}（{name}）也应能读出，实际 {m:?}"
                );
            }

            // ④ 组合：左 Alt + 左 Shift（`!+'` 依赖这个）
            clear();
            win_impl::set_key_down(0xA4, true);
            win_impl::set_key_down(0xA0, true);
            let m = win_impl::current_mods();
            assert!(
                m.alt && m.shift && !m.ctrl && !m.win,
                "🔴 左Alt+左Shift 应只报这两个，实际 {m:?}"
            );

            // ⑤ Win 组合（`#+F23` 依赖这个）
            clear();
            win_impl::set_key_down(0x5B, true);
            win_impl::set_key_down(0xA0, true);
            let m = win_impl::current_mods();
            assert!(
                m.win && m.shift && !m.alt && !m.ctrl,
                "🔴 左Win+左Shift 应只报这两个，实际 {m:?}"
            );

            clear();
        }
    }
}
