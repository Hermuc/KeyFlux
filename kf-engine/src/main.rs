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

use std::io::Write;
use std::sync::mpsc::{self, Sender};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

mod winexec;

use kf_core::actionplan::ActionPlan;
use kf_core::binding::BindingPlan;
use kf_core::config::legacy::LegacyConfig;
use kf_core::expr::{EvalError, Host, Value};
use kf_core::hotkey::{KeyEvent, LeaderMachine, ModeRegistry, Mods, StackChange};
use kf_core::platform::{FolderResolver, KnownFolder};

#[cfg(windows)]
mod win_impl {
    use super::*;
    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Console::{SetConsoleCtrlHandler, CTRL_C_EVENT};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, PeekMessageW, SetWindowsHookExW, TranslateMessage,
        UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT, MSG, PM_REMOVE, WH_KEYBOARD_LL, WM_KEYDOWN,
        WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
    };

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
                    if let Some(tx) = TX.get() {
                        // send 失败（主线程已退出）也无所谓，忽略即可
                        let _ = tx.send(RawEvent {
                            vk: data.vkCode as u16,
                            down,
                            time_ms: data.time as u64,
                        });
                    }
                }
            }
            // 🔴 永远放行 —— 这是阶段 1「零风险」的核心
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

    /// 安装钩子。返回需要保持存活的 HHOOK。
    pub fn install(tx: Sender<RawEvent>) -> Result<HHOOK, String> {
        let _ = TX.set(tx);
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

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let config_path = arg_value(&args, "--config").unwrap_or_else(|| {
        let mut p = std::env::current_exe().unwrap_or_default();
        p.pop();
        p.push("data");
        p.push("config.json");
        p.to_string_lossy().into_owned()
    });
    let log_path = arg_value(&args, "--log");

    println!("kf-engine (shadow recorder) —— 只记录，不拦截");
    println!("config: {config_path}");

    // 1. 加载配置
    let text = match std::fs::read_to_string(&config_path) {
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

    // 2. 建热键表（走 BindingPlan：会检查 enable、区分伪热键/鼠标键、注册子热键）
    let plan = BindingPlan::from_config(&cfg);
    let mut registry = ModeRegistry::new();
    let mut leader = LeaderMachine::new();
    let mut mode_names: std::collections::HashMap<usize, String> = std::collections::HashMap::new();

    // 先打印被跳过的项 —— 这是审计入口，避免「为什么这个键没反应」无从查起
    for sk in &plan.skipped {
        println!("  跳过 [{}] {} : {:?}", sk.mode, sk.key, sk.reason);
    }

    let loaded = plan.load_into(&mut registry);
    for (name, idx) in &loaded {
        mode_names.insert(*idx, name.clone());
        if let Some(m) = plan.modes.iter().find(|m| &m.name == name) {
            if let Some(l) = m.leader {
                leader.bind_leader(l.vk, *idx);
            }
        }
    }

    println!(
        "  全局热键 {} 条，模式 {} 个，合计绑定 {} 条（含引导键）",
        plan.global.bindings.len(),
        plan.modes.len(),
        plan.total_bindings()
    );
    for (name, idx) in &loaded {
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
        match run_exec_test(&action_id, &cfg) {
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
    if args.iter().any(|a| a == "--dry-run") {
        println!(
            "
--dry-run: 配置与热键表均已就绪，不安装钩子。"
        );
        println!("  模式表数: {}", registry.table_count());
        println!("  dry-run 通过。");
        return;
    }

    // 3. 装钩子
    let (tx, rx) = mpsc::channel::<win_impl::RawEvent>();
    // 钩子 handle 必须存活到进程退出；进程结束时系统自动卸载，无需显式 Unhook
    let hook = match win_impl::install(tx) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("安装钩子失败: {e}");
            std::process::exit(3);
        }
    };
    println!("钩子已安装。按 Ctrl+C 退出。所有按键都会被记录但**不会**被拦截。");

    // 4. 日志文件（缓冲写：每秒 flush 一次，避免每键一次系统调用拖慢消费）
    let mut log_file = log_path.and_then(|p| std::fs::File::create(&p).ok());
    let mut pending: Vec<String> = Vec::new();
    let mut last_flush = Instant::now();

    let started = Instant::now();

    // 5. 事件循环（Ctrl+C 退出）
    win_impl::install_ctrl_handler();
    // None = 还没收到过事件。用 Option 而不是 0，是因为 raw.time_ms 是
    // 系统开机以来的 tick —— 初始值 0 会让第一个事件的 gap 显示成「开机时长」
    // （实测 8305437ms ≈ 2.3 小时），把真正有意义的按键间隔淹没掉。
    let mut last_tick: Option<u64> = None;

    while win_impl::running() {
        // 先泵消息 —— 钩子必须靠消息泵才能持续收到回调
        win_impl::pump_once();

        // 🔴 每轮最多处理 MAX_BATCH 个事件：
        //    若写成 `while let Ok(..) = rx.try_recv()`，打字时事件不断，
        //    这个内层循环可以长时间不返回，饿死上面的消息泵，
        //    进而让系统判定钩子超时并静默卸载。
        const MAX_BATCH: usize = 64;
        let mut processed = 0usize;
        while processed < MAX_BATCH {
            let Ok(raw) = rx.try_recv() else { break };
            processed += 1;

            let mods = win_impl::current_mods();
            let at_ms = started.elapsed().as_millis() as u64;
            let ev = if raw.down {
                KeyEvent::Down { vk: raw.vk, at_ms }
            } else {
                KeyEvent::Up { vk: raw.vk, at_ms }
            };
            let outcome = leader.on_event(ev);

            // 查表必须在 apply 之前：表示「按这个键时，当前模式里它绑了什么」
            let hit = registry.lookup(raw.vk, mods);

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
            pending.push(line);

            // 应用模式切换，并检测状态机与栈是否失步
            let change = registry.apply(outcome);
            if change.is_desync() {
                let warn = format!("  !! 失步（状态机与模式栈不一致）: {change:?}");
                println!("{warn}");
                pending.push(warn);
            } else {
                match change {
                    StackChange::Entered(m) => {
                        let msg = format!(
                            "  -> 进入模式 {} (深度 {})",
                            mode_names.get(&m).map(|s| s.as_str()).unwrap_or("?"),
                            registry.depth()
                        );
                        println!("{msg}");
                        pending.push(msg);
                    }
                    StackChange::Exited {
                        expected,
                        single_press,
                        ..
                    } => {
                        let msg = format!(
                            "  -> 退出模式 {} (single_press={}) 深度 {}",
                            mode_names.get(&expected).map(|s| s.as_str()).unwrap_or("?"),
                            single_press,
                            registry.depth()
                        );
                        println!("{msg}");
                        pending.push(msg);
                    }
                    StackChange::None => {}
                }
            }
        }

        // 每秒最多 flush 一次，避免每键一次 write+flush 系统调用
        if last_flush.elapsed() >= Duration::from_secs(1) {
            if let Some(f) = log_file.as_mut() {
                for l in pending.drain(..) {
                    let _ = writeln!(f, "{l}");
                }
                let _ = f.flush();
            } else {
                pending.clear();
            }
            last_flush = Instant::now();
        }

        std::thread::sleep(Duration::from_millis(5));
    }

    // 退出前把剩余日志刷完
    if let Some(f) = log_file.as_mut() {
        for l in pending.drain(..) {
            let _ = writeln!(f, "{l}");
        }
        let _ = f.flush();
    }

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
fn run_exec_test(action_id: &str, cfg: &LegacyConfig) -> Result<(), String> {
    let mut ex = winexec::WinExecutor::from_env();
    // 滚动行数来自 options.scroll.onceLineCount（实测默认 1）
    ex.scroll_lines = cfg.options.scroll.once_line_count_value();
    println!(
        "  exec-test {action_id}  (allow_input={} dry_run={})",
        ex.allow_input, ex.dry_run
    );

    let host = RealHost::new();
    for (km, key, act) in cfg.all_actions() {
        let id = format!("{}:{}", km.name, key);
        if id == action_id {
            let plan = ActionPlan::from_legacy(act, &host).map_err(|e| e.to_string())?;
            println!("  plan = {plan:?}");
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
