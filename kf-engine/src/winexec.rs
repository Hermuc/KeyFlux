//! Windows 执行器：把 [`Executor`] 的调用落到 Win32。
//!
//! # 三条安全设计
//!
//! 1. **默认禁止输入注入**。`kf_engine::winexec` 只在调用方显式打开
//!    `allow_input` 时才调 `SendInput`；否则返回错误。理由：注入错键不会崩，
//!    只会把错误的字符打进用户正在编辑的文档。
//! 2. **回环防护**。Rust 的 `SendInput` 与 AHK 不同 —— 它**不会**临时卸载任何
//!    钩子，所以我们自己装的 `WH_KEYBOARD_LL` 会收到自己发出的键。若不拦，
//!    一次注入会触发一次判定 → 再一次注入 → 无限循环。
//!    `INJECTING` 计数器在注入期间置位，钩子回调据此跳过。
//! 3. **dry-run**。`dry_run = true` 时只打印将要发送的 INPUT，不真正注入。

use std::time::Duration;

use kf_core::executor::{ExecError, Executor};
use kf_core::mouse::MouseAction;
use kf_core::sendseq::{parse_keys_to_send, InputOp, SendStep};
use kf_core::winaction::WindowActionId;
use kf_core::WinMatch;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};

/// 实测生产配置 `options.mouse` 的 fast 档：single=110 repeat=70 delay1=0.13s delay2=0.01s。
const FAST_REPEAT: kf_core::mouserepeat::RepeatSpec = kf_core::mouserepeat::RepeatSpec {
    first_px: 110,
    repeat_px: 70,
    delay1_ms: 130,
    delay2_ms: 10,
};

// ───────────────────────── 回环防护 ─────────────────────────

// 🔴 计数器**只有一份**，在 `kf_core::inject`。
//
// 这里曾经有一份独立的 `static INJECTING`。两份各算各的，防护会失效：
// `kf-core` 发键时置的是它自己的计数，本 crate 的钩子查的是另一份，看不到，
// 于是自己发出的键被当成用户按键处理。
//
// 现在统一 re-export，调用点写法不变，但查的是同一个原子量。
pub use kf_core::inject::is_injecting;
use kf_core::inject::InjectGuard;

/// 转发 `kf_core::inject::take_if_injected`，供钩子回调调用。
pub(crate) use kf_core::inject::take_if_injected;

// ───────────────── HK-02：TaskSwitch 的任务视图跟随 ─────────────────

// `*e` 的动作是「发 `^!{tab}` + 把模式锁定到 TaskSwitchKeymap」
// （AHK `KeyFlux.ahk:155` 的第三个参数）。发完热键后必须启动一个跟踪：
// 等任务视图窗口出现、再等它消失、然后解锁。
//
// 时序逻辑在 `kf_core::taskswitch`（纯逻辑，有单测）；这里只负责
// ① 提供 Win32 探针 ② 通知主循环「该起跟踪了」。
//
// 🔴 为什么用标志而不是直接起线程：动作可能跑在动作线程上，
//    而模式栈由主循环独占 —— 解锁必须在主循环做。
pub(crate) static TASKSWITCH_PENDING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 任务视图窗口的探针（`FindWindowW` 查两个窗口类）。
///
/// 两个类名逐字取自 AHK `KeymapManager.ahk:635-636`：
/// `MultitaskingViewFrame`（Win10 风格）与 `XamlExplorerHostIslandWindow`（Win11 风格）。
/// 只查一个会让另一个系统版本上永远「没出现过」。
pub(crate) struct TaskViewWindowProbe;

impl kf_core::taskswitch::TaskViewProbe for TaskViewWindowProbe {
    fn is_active(&self) -> bool {
        use windows::core::PCWSTR;
        use windows::Win32::UI::WindowsAndMessaging::FindWindowW;

        for class in ["MultitaskingViewFrame", "XamlExplorerHostIslandWindow"] {
            let wide = to_wide(class);
            // SAFETY: wide 以 NUL 结尾且在本栈帧存活；FindWindowW 不保留指针。
            let hwnd = unsafe { FindWindowW(PCWSTR(wide.as_ptr()), None) };
            if let Ok(h) = hwnd {
                if !h.0.is_null() {
                    return true;
                }
            }
        }
        false
    }
}

// ───────────────────────── 工具 ─────────────────────────

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

// ───────────────────── 系统动作辅助函数 ─────────────────────

/// 挂起系统（睡眠）。对应 AHK `DllCall("PowrProf\SetSuspendState")`。
///
/// 参数 `(false, false, false)` = 不休眠到磁盘、不强制、允许唤醒事件。
fn suspend_system() -> Result<(), ExecError> {
    use windows::Win32::System::Power::SetSuspendState;
    // SAFETY: 无指针参数。
    let ok = unsafe { SetSuspendState(false, false, false) };
    if ok {
        Ok(())
    } else {
        Err(ExecError::Platform(
            "SetSuspendState 失败（可能被策略禁用）".into(),
        ))
    }
}

/// 重启系统。
///
/// 🔴 需要 `SE_SHUTDOWN_NAME` 特权，否则 `ExitWindowsEx` 返回失败。
/// 普通权限进程**拿不到**这个特权 —— 引擎以 `RunLevel: Highest` 运行才能用。
fn exit_windows(
    flags: windows::Win32::System::Shutdown::EXIT_WINDOWS_FLAGS,
) -> Result<(), ExecError> {
    use windows::Win32::System::Shutdown::{
        ExitWindowsEx, EWX_FORCEIFHUNG, EXIT_WINDOWS_FLAGS, SHTDN_REASON_MAJOR_OTHER,
    };
    // SAFETY: 无指针参数。
    // SAFETY: 无指针参数。
    unsafe {
        ExitWindowsEx(
            EXIT_WINDOWS_FLAGS(flags.0 | EWX_FORCEIFHUNG.0),
            SHTDN_REASON_MAJOR_OTHER,
        )
    }
    .map_err(|e| {
        ExecError::Platform(format!(
            "ExitWindowsEx 失败（需要 SE_SHUTDOWN_NAME 特权，引擎须以管理员运行）: {e}"
        ))
    })
}

/// 重启 Explorer：结束所有 explorer.exe，再让它自己回来。
///
/// AHK 用 `tools\Rexplorer_x64.exe`（第三方，sordum.org）。
/// 我们自己做同样的事，不需要那个 exe。
fn restart_explorer() -> Result<(), ExecError> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};

    let mut killed = 0usize;
    // SAFETY: 快照句柄在所有路径关闭；PROCESSENTRY32W 的 dwSize 先填。
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return Err(ExecError::Platform("进程快照失败".into()));
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut ok = Process32FirstW(snap, &mut entry).is_ok();
        while ok {
            let end = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let exe = String::from_utf16_lossy(&entry.szExeFile[..end]);
            if exe.eq_ignore_ascii_case("explorer.exe") {
                if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, entry.th32ProcessID) {
                    let _ = TerminateProcess(h, 1);
                    let _ = CloseHandle(h);
                    killed += 1;
                }
            }
            ok = Process32NextW(snap, &mut entry).is_ok();
        }
        let _ = CloseHandle(snap);
    }

    if killed == 0 {
        return Err(ExecError::Platform("没找到 explorer.exe".into()));
    }
    // Windows 通常会自动重启 shell；等一下再确认，没起来就手动拉一个。
    std::thread::sleep(std::time::Duration::from_millis(500));
    if process_exists_by_name("explorer.exe") {
        return Ok(());
    }
    shell_execute("explorer.exe", None).map_err(ExecError::Platform)
}

/// 在文件资源管理器中定位当前前台进程的 exe。
///
/// 对应 AHK `ShowActiveProcessInFolder` → `ShowFileInFolder(path)`。
fn show_active_process_in_folder() -> Result<(), ExecError> {
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

    // SAFETY: GetForegroundWindow 无入参。
    let hwnd = unsafe { GetForegroundWindow() };
    let Some(exe) = process_exe_path(hwnd) else {
        return Err(ExecError::Platform("取不到前台进程路径".into()));
    };
    // 用 ShellExecute 打开父目录更简单可靠；选中文件需要 ITEMIDLIST 构造，
    // 对「打开所在文件夹」这个需求而言 explorer /select 已足够。
    //
    // 🔴 打开后必须**强制前台**：原实现只 shell_execute 就返回，
    //    explorer 的窗口是否抢到前台完全看系统心情（实测「有时在后台打开」）。
    //    匹配条件用 explorer 的窗口类 —— `/select` 会复用已有窗口或新建，
    //    两种情况下 CabinetWClass 都是对的。
    // 用配置同款 AHK 语法构造，避免另造一套参数。
    let m = kf_core::WinMatch::parse("ahk_class CabinetWClass");
    let _ = launch_then_foreground(
        "explorer.exe",
        Some(&format!("/select,\"{exe}\"")),
        &m,
        1500,
    );
    Ok(())
}

/// 剪贴板格式号：Unicode 文本。
///
/// windows crate 不导出这个常量（它是 `windows-sys` 里的 `CF_UNICODETEXT`），
/// Win32 文档固定值 13。
const CF_UNICODETEXT: u32 = 13;

/// 清空剪贴板。
fn clear_clipboard() {
    use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard};
    // SAFETY: 打开-清空-关闭成对出现。
    unsafe {
        if OpenClipboard(None).is_ok() {
            let _ = EmptyClipboard();
            let _ = CloseClipboard();
        }
    }
}

/// 读剪贴板纯文本（无内容返回 None）。
pub fn read_clipboard_text() -> Option<String> {
    use windows::Win32::Foundation::HGLOBAL;
    use windows::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    };
    use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};

    // SAFETY: 句柄与锁在所有路径释放。
    unsafe {
        if IsClipboardFormatAvailable(CF_UNICODETEXT).is_err() {
            return None;
        }
        if OpenClipboard(None).is_err() {
            return None;
        }
        let mut out = None;
        if let Ok(h) = GetClipboardData(CF_UNICODETEXT) {
            let p = GlobalLock(HGLOBAL(h.0));
            if !p.is_null() {
                let len = (0..)
                    .take_while(|&i| *(p as *const u16).add(i) != 0)
                    .count();
                let slice = std::slice::from_raw_parts(p as *const u16, len);
                out = Some(String::from_utf16_lossy(slice));
                let _ = GlobalUnlock(HGLOBAL(h.0));
            }
        }
        let _ = CloseClipboard();
        out
    }
}

/// 写纯文本到剪贴板。返回是否**确实写入成功**。
///
/// # 为什么返回 bool 而不是 ()
///
/// `OpenClipboard` 会失败 —— 别的程序正占用剪贴板是常见情况
/// （剪贴板管理器、输入法、某些编辑器的「粘贴中」状态）。
/// 早期签名是 `()`，调用方无法知道失败，只能假定成功；
/// 剪贴板历史这类插件会把「没写进去」记成「已复制」，用户粘贴时才发现是旧的。
pub fn write_clipboard_text(text: &str) -> bool {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = wide.len() * 2;
    // SAFETY: 全局内存由系统在 SetClipboardData 成功后接管，不在此释放。
    unsafe {
        if OpenClipboard(None).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let mut ok = false;
        if let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, bytes) {
            let p = GlobalLock(h);
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), p as *mut u16, wide.len());
                let _ = GlobalUnlock(h);
                ok = SetClipboardData(CF_UNICODETEXT, Some(HANDLE(h.0))).is_ok();
            }
            // 🔴 失败路径必须自己释放 h，否则泄漏一块 GMEM 内存。
            //
            // SetClipboardData **成功**时系统接管这块内存，调用方不能再释放；
            // 失败时所有权仍在我们手上。原实现两条失败路径都不释放：
            //   - GlobalLock 返回 NULL（内存紧张/句柄无效）
            //   - SetClipboardData 失败（剪贴板被别的程序抢走）
            //
            // 这类泄漏不会立刻显现，但剪贴板管理器是长期驻留进程，
            // 反复「选中历史 → 粘贴」会累积。
            if !ok {
                let _ = windows::Win32::Foundation::GlobalFree(Some(h));
            }
        }
        let _ = CloseClipboard();
        ok
    }
}

// ───────────────────── RunEnv 需要的辅助函数 ─────────────────────

/// 按窗口条件激活 —— **已在前台则最小化**。
///
/// # 对应 AHK `WindowUtils.ahk` 的 `ActivateWindow`（单窗口分支）
///
/// ```ahk
/// if (hwnds.Length = 1) {
///   hwnd := hwnds.Get(1)
///   ; 指定不为活动窗口或窗口被缩小则显示出来
///   if (WinExist("A") != hwnd || WinGetMinMax(hwnd) = -1) {
///     WinActivate(hwnd)
///   } else {
///     WinMinimize(hwnd)      ; ← 已在前台且未最小化 ⇒ 最小化
///   }
/// }
/// ```
///
/// 用户语义：同一个命令按第二次 = 「把它收起来」，按第三次再唤出来。
/// 少了这一支，用户在前台窗口上再输一次命令会觉得「按了没反应」。
///
/// # 🔴 别和 `LoopRelatedWindows` 混淆
///
/// `loop_related_windows`（多窗口轮换，`CapsLock:*r`）的单窗口分支
/// **故意只激活、不最小化**（HK-11 审计结论，理由见那里的注释）。
/// 那是另一个函数、另一个功能 —— 不要把这个分支的最小化搬过去。
///
/// # 置前失败要返回 Err
///
/// 策略层（`runpolicy::activate_or_run`）把 `Err` 当作「没激活成功」，
/// 会继续走「按进程名 / 等待 / 托盘 / 提示」后面几层。旧实现无条件
/// `Ok(())`，第 1 层就返回 `ActivatedByTitle`，后面几层永远走不到。
pub fn activate_window_by_match(m: &kf_core::WinMatch) -> Result<(), ExecError> {
    let Some(hwnd) = find_window(m, false)? else {
        return Err(ExecError::WindowNotFound("activate_window_by_match".into()));
    };
    // 🔴 `Minimized` 也是**成功**（用户要的就是收起），只有 `Failed` 才报错。
    match activate_or_minimize(hwnd) {
        SwitchOutcome::Activated | SwitchOutcome::Minimized => Ok(()),
        SwitchOutcome::Failed => Err(ExecError::Platform(
            "activate_window_by_match: 找到窗口但既没能激活也没能最小化".into(),
        )),
    }
}

/// 单窗口切换的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchOutcome {
    /// 窗口被带到前台。
    Activated,
    /// 窗口本来就在前台，已把它最小化收起。
    Minimized,
    /// 操作失败（句柄无效 / 前台锁拒绝等）。
    Failed,
}

/// 单窗口切换语义：**已在前台且未最小化 ⇒ 最小化；否则激活**。
///
/// 对应 AHK `WindowUtils.ahk` 的 `ActivateWindow` 单窗口分支：
/// ```ahk
/// if (WinExist("A") != hwnd || WinGetMinMax(hwnd) = -1) {
///   WinActivate(hwnd)      ; 不在前台，或已最小化 ⇒ 激活
/// } else {
///   WinMinimize(hwnd)      ; 已在前台且未最小化 ⇒ 收起
/// }
/// ```
///
/// # 为什么返回三态而不是 bool
///
/// 「最小化成功」时窗口**不在前台**，与「激活失败」在 `bool` 上无法区分 ——
/// 而两者对调用方意义完全相反：前者是成功，后者要让策略层继续下探。
fn activate_or_minimize(hwnd: windows::Win32::Foundation::HWND) -> SwitchOutcome {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, IsIconic, ShowWindow, SW_MINIMIZE,
    };

    // SAFETY: hwnd 来自 EnumWindows，已校验有效。
    unsafe {
        let is_fg = GetForegroundWindow() == hwnd;
        // 🔴 已最小化时 `IsIconic` 为真，此时要**还原**而不是再最小化
        //    （AHK 的条件是 `WinGetMinMax(hwnd) = -1` ⇒ 走 WinActivate）。
        let minimized = IsIconic(hwnd).as_bool();

        if is_fg && !minimized {
            // 已在前台且未最小化 ⇒ 收起来
            let _ = ShowWindow(hwnd, SW_MINIMIZE);
            // 回读确认：真的最小化了才算成功
            return if IsIconic(hwnd).as_bool() {
                SwitchOutcome::Minimized
            } else {
                SwitchOutcome::Failed
            };
        }

        // 不在前台，或已最小化 ⇒ 激活（force_foreground 内含 SW_RESTORE）
        if force_foreground(hwnd) {
            SwitchOutcome::Activated
        } else {
            SwitchOutcome::Failed
        }
    }
}

/// 按进程名激活该进程的任一可见顶层窗口。
///
/// 🔴 用途是「微信主窗标题是用户昵称，按标题匹配不到」这种场景
/// （`type1_activate_or_run.ahk` 的第 2a 步）。
pub fn activate_window_by_process(process: &str) -> Result<(), ExecError> {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, IsWindowVisible};

    struct Ctx<'a> {
        target: &'a str,
        found: Option<HWND>,
    }

    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: lparam 是 Ctx 指针，生命周期覆盖 EnumWindows 调用。
        let ctx = unsafe { &mut *(lparam.0 as *mut Ctx) };
        // SAFETY: hwnd 由系统提供。
        if !unsafe { IsWindowVisible(hwnd).as_bool() } {
            return windows::core::BOOL(1);
        }
        let exe = process_exe_name(hwnd);
        if exe.eq_ignore_ascii_case(ctx.target) {
            ctx.found = Some(hwnd);
            return BOOL(0);
        }
        BOOL(1)
    }

    let mut ctx = Ctx {
        target: process,
        found: None,
    };
    // SAFETY: 回调与上下文均在本栈帧内有效。
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut Ctx as isize));
    }
    match ctx.found {
        Some(h) => {
            // 🔴 与 `activate_window_by_match` 同一语义（含「已在前台则最小化」）：
            //    它也是「切到已开窗口」的路径，用户连按两次命令的期望是一样的。
            //    失败必须报错，否则策略层会误判「已激活」而不再尝试后面的层。
            match activate_or_minimize(h) {
                SwitchOutcome::Activated | SwitchOutcome::Minimized => Ok(()),
                SwitchOutcome::Failed => Err(ExecError::Platform(format!(
                    "activate_window_by_process({process}): 找到窗口但既没能激活也没能最小化"
                ))),
            }
        }
        None => Err(ExecError::WindowNotFound(format!("process {process}"))),
    }
}

/// 按进程名找它的可见顶层窗口，**强制置前**（不最小化）。
///
/// # 与 [`activate_window_by_process`] 的区别（关键）
///
/// 那个函数走的是 `activate_or_minimize`：**窗口已在前台**时它会「切到已开窗口」地
/// 把它**最小化**（AHK 单窗口分支的语义，用户连按两次命令的期望）。
/// 而本函数用于「刚启动一个程序，把它拉到前台」—— 此时窗口多半**不在**前台，
/// 但极端情况下（启动极快 + 前台锁宽松）它可能已经是前台，那时最小化就是反效果。
/// 所以这里只做 `force_foreground`，绝不动最小化。
///
/// 返回 `true` 表示**回读确认**拿到了前台；找不到窗口或抢不到都返回 `false`。
pub fn focus_window_by_process(process: &str) -> bool {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, IsWindowVisible};

    struct Ctx<'a> {
        target: &'a str,
        found: Option<HWND>,
    }

    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: lparam 是 Ctx 指针，生命周期覆盖 EnumWindows 调用。
        let ctx = unsafe { &mut *(lparam.0 as *mut Ctx) };
        // SAFETY: hwnd 由系统提供。
        if !unsafe { IsWindowVisible(hwnd).as_bool() } {
            return BOOL(1);
        }
        if process_exe_name(hwnd).eq_ignore_ascii_case(ctx.target) {
            ctx.found = Some(hwnd);
            return BOOL(0);
        }
        BOOL(1)
    }

    let mut ctx = Ctx {
        target: process,
        found: None,
    };
    // SAFETY: 回调与上下文均在本栈帧内有效。
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut Ctx as isize));
    }
    match ctx.found {
        Some(h) => force_foreground(h),
        None => false,
    }
}

/// 轮询等某进程的窗口出现，并强制置前。
///
/// # 为什么要轮询而不是 sleep 一个固定值
///
/// 刚 `ShellExecute` 出去的进程，建窗口耗时波动很大（冷启动 / 首次加载 WinUI 运行时
/// 可能要一两秒）。固定等 300ms 在快机器上白等、在慢机器上不够 —— 这与
/// [`wait_and_foreground`] 当初拆出来的理由相同。
///
/// 超时返回 `false`：调用方应把「没抢到前台」当作**非致命**（窗口至少已经起来了）。
pub fn wait_and_focus_by_process(process: &str, wait_ms: u64) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(wait_ms);
    loop {
        if focus_window_by_process(process) {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
}

/// 把窗口带到前台，**并回读确认是否真的拿到前台**。
///
/// # 🔴 为什么必须 `AttachThreadInput`
///
/// `SetForegroundWindow` 受 Windows「前台锁」限制：只有**持有最近输入事件的
/// 进程**才有豁免。引擎从命令框/热键触发动作时经常不满足，于是
/// `SetForegroundWindow` **静默失败**（返回 false），而旧实现失败后只补一次
/// `BringWindowToTop` —— 那个 API 只调整 Z 序、**突破不了前台锁**，
/// 窗口依然留在后面。
///
/// A/B 实测（2026-12-05，真实资源管理器窗口，每轮先把前台让给记事本）：
///
/// | 实现 | 真正置前 |
/// |---|---|
/// | `SetForegroundWindow` + `BringWindowToTop`（旧） | **1/8** |
/// | 加 `AttachThreadInput`（本实现） | **8/8** |
///
/// 用户反馈的「命令框打开软件，有些不会展示在最前台」就是这个 1/8。
///
/// # 为什么 `AttachThreadInput` 有效
///
/// 把本线程临时挂到「当前前台窗口所属线程」的输入队列上，系统就认为
/// 我们是前台线程，此时 `SetForegroundWindow` 才会被接受。
/// **必须立刻 Detach**：共享输入队列会带来按键被两边重复处理等副作用。
///
/// # 为什么回读
///
/// `SetForegroundWindow` 的返回值不可靠（某些路径下返回 true 但窗口没拿到前台）。
/// 只有 `GetForegroundWindow() == hwnd` 才算成功；调用方据此决定是否继续走
/// 策略层的下一层（等待 / 按进程名 / 提示用户）。
pub fn force_foreground(hwnd: windows::Win32::Foundation::HWND) -> bool {
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, IsIconic,
        SetForegroundWindow, ShowWindow, SW_RESTORE,
    };

    // SAFETY: hwnd 来自 EnumWindows，已校验有效；下面每个调用的入参都在本栈帧内有效。
    unsafe {
        // 🔴 只有最小化时才 SW_RESTORE：对最大化窗口调用会取消最大化，
        //    用户会觉得窗口「变小了」（这是本仓库踩过的坑）。
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }

        // 第 1 层：直接试。引擎在键盘钩子回调里时通常有前台锁豁免，一次就够。
        let _ = SetForegroundWindow(hwnd);
        if GetForegroundWindow() == hwnd {
            return true;
        }

        // 第 2 层：AttachThreadInput 挂到当前前台线程，再试一次。
        let fg = GetForegroundWindow();
        let mut fg_pid = 0u32;
        let fg_tid = if fg.0.is_null() {
            0
        } else {
            GetWindowThreadProcessId(fg, Some(&mut fg_pid))
        };
        let my_tid = GetCurrentThreadId();
        let attached =
            fg_tid != 0 && fg_tid != my_tid && AttachThreadInput(my_tid, fg_tid, true).as_bool();

        let _ = SetForegroundWindow(hwnd);
        let _ = BringWindowToTop(hwnd);

        if attached {
            // 🔴 必须 Detach：共享输入队列会让按键被两个线程重复处理。
            let _ = AttachThreadInput(my_tid, fg_tid, false);
        }

        // 回读确认：失败就返回 false，让策略层走下一层。
        GetForegroundWindow() == hwnd
    }
}

/// 从 target 推进程名：`shortcuts/微信.lnk` → 尝试 `Weixin.exe`。
///
/// 🔴 这是**启发式**：`.lnk` 文件里才有真实目标，解析它需要 COM。
/// 当前只处理「target 本身就是 exe」和「已知中文名映射」两种，其余返回 None。
pub fn infer_process_name(target: &str) -> Option<String> {
    // 设置面板的 target 允许带英文双引号（`"D:\...\app.exe"`）；
    // 直接取文件名会把尾引号算进去，导致 `.exe` 判定失败。
    let target = kf_core::programpath::strip_outer_quotes(target);
    let name = target.rsplit(['/', '\\']).next().unwrap_or(target);
    if name.to_lowercase().ends_with(".exe") {
        return Some(name.to_string());
    }
    // 实测生产配置里出现的中文快捷方式名 → 进程名。
    // 依据：`data/config.json` 的 3 处 TypeID 8 与若干 TypeID 1 的 target。
    match name.trim_end_matches(".lnk") {
        "微信" => Some("Weixin.exe".into()),
        "TIM" => Some("TIM.exe".into()),
        "QQ" => Some("QQ.exe".into()),
        _ => None,
    }
}

/// 采集鼠标**正下方**窗口的信息，并弹窗显示（HK-18 窗口探测器）。
///
/// # 与旧 `WindowSpy.ahk` 的对应
///
/// 旧版是常驻浮窗 + 250ms 定时刷新 + 「跟随鼠标」勾选 + Ctrl 冻结。
/// 这里改成**点一次弹一次**：
///
/// | 旧版 | 这里 |
/// |---|---|
/// | 常驻窗口，250ms 刷新 | 点托盘菜单，读一次 |
/// | `MouseGetPos` 拿鼠标下窗口 | 同样 |
/// | `AlwaysOnTop` 浮窗 | `MessageBox` |
/// | Ctrl 冻结 | 不需要（本来就不刷新） |
///
/// # 为什么用 `MessageBox` 而不是自绘窗口
///
/// 用户要的是「把标识符抄到配置里」。`MessageBox` 的正文**可以直接
/// Ctrl+C 复制**（Win11 起支持），而且天然置顶、天然不抢主窗焦点、
/// 不用维护窗口类与绘制代码。旧版的浮窗反而要用户手动选中文本。
///
/// # 取的是鼠标下窗口，不是前台窗口
///
/// 这是旧版的核心行为（`Ctrl_FollowMouse` 默认勾选时的分支）。
/// 用户点托盘时，鼠标在托盘上 —— 但那不是他想查的窗口。
/// 所以先记住鼠标位置，**再**弹窗；弹窗出现后鼠标位置已被用户移动，
/// 但采集在此之前完成。
///
/// # 找不到窗口时
///
/// `WindowFromPoint` 在桌面空白处会返回 `Progman`/`WorkerW`。
/// 那不是错误，照常显示（用户可能正想查桌面的类名）。
/// 只有真的拿不到句柄（理论上不会）才显示「未找到窗口」。
pub fn show_window_spy() {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetCursorPos, MessageBoxW, WindowFromPoint, MB_ICONINFORMATION, MB_OK, MB_TOPMOST,
    };

    // SAFETY: 无入参。
    // `GetCursorPos` 在 windows crate 里返回 `Result<()>`，不是 `BOOL`。
    let mut pt = POINT::default();
    if unsafe { GetCursorPos(&mut pt) }.is_err() {
        // 拿不到鼠标位置就退回前台窗口，总比什么都不做有用。
        return show_window_spy_for_foreground();
    }

    // SAFETY: pt 已填充。
    let hwnd = unsafe { WindowFromPoint(pt) };
    if hwnd.0.is_null() {
        return show_window_spy_for_foreground();
    }

    // 🔴 必须提升到**顶层**窗口，不能用 `WindowFromPoint` 的原始结果。
    //
    // # 实测暴露的问题
    //
    // 在 Edge 窗口上实测，`WindowFromPoint` 返回的是：
    //   class = `Chrome_RenderWidgetHostHWND`
    //   title = `Chrome Legacy Window`
    // 那是**渲染子窗口**，不是用户看到的窗口。拿它去写配置条件，
    // 热键永远匹配不上（`EnumWindows` 只枚举顶层窗口）。
    //
    // 同理，在记事本里点到编辑区会得到 `Edit`，在资源管理器里
    // 点到列表会得到 `DirectUIHWND` —— 都不是能用的条件。
    //
    // # `GetAncestor(GA_ROOT)`
    //
    // 取顶层祖先，一次调用到位。不用 `GetParent` 循环：
    // `GetParent` 在 `WS_POPUP` 窗口上返回 owner 而不是父窗，
    // 循环会走错方向。
    let hwnd = {
        use windows::Win32::UI::WindowsAndMessaging::{GetAncestor, GA_ROOT};
        // SAFETY: hwnd 非空。`GetAncestor` 失败时返回 NULL，下面判。
        let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
        if root.0.is_null() {
            hwnd
        } else {
            root
        }
    };

    let facts = window_facts(hwnd);
    let body = format_window_spy_body(&facts, pt.x, pt.y);

    // SAFETY: 字符串在本栈帧内有效；MessageBoxW 同步返回。
    unsafe {
        let _ = MessageBoxW(
            None,
            &windows::core::HSTRING::from(body),
            &windows::core::HSTRING::from("当前窗口的标识符"),
            MB_OK | MB_ICONINFORMATION | MB_TOPMOST,
        );
    }
}

/// 采集前台窗口的信息并弹窗（`show_window_spy` 的兜底路径）。
fn show_window_spy_for_foreground() {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, MessageBoxW, MB_ICONINFORMATION, MB_OK, MB_TOPMOST,
    };

    // SAFETY: 无入参。
    let hwnd = unsafe { GetForegroundWindow() };
    let body = if hwnd.0.is_null() {
        "未找到窗口。\n\n（鼠标不在任何窗口上，且没有前台窗口）".to_string()
    } else {
        let facts = window_facts(hwnd);
        format_window_spy_body(&facts, i32::MIN, i32::MIN)
    };

    // SAFETY: 字符串在本栈帧内有效。
    unsafe {
        let _ = MessageBoxW(
            None,
            &windows::core::HSTRING::from(body),
            &windows::core::HSTRING::from("当前窗口的标识符"),
            MB_OK | MB_ICONINFORMATION | MB_TOPMOST,
        );
    }
}

/// 把句柄的标题/类名/进程名读成 [`kf_core::windowspy::WindowFacts`]。
fn window_facts(hwnd: windows::Win32::Foundation::HWND) -> kf_core::windowspy::WindowFacts {
    use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetWindowTextW};

    let mut tbuf = [0u16; 512];
    // SAFETY: tbuf 足够大。
    let tn = unsafe { GetWindowTextW(hwnd, &mut tbuf) };
    let title = String::from_utf16_lossy(&tbuf[..tn.max(0) as usize]);

    let mut cbuf = [0u16; 256];
    // SAFETY: cbuf 足够大。
    let cn = unsafe { GetClassNameW(hwnd, &mut cbuf) };
    let class = String::from_utf16_lossy(&cbuf[..cn.max(0) as usize]);

    let exe = process_exe_name(hwnd);
    kf_core::windowspy::WindowFacts::new(title, class, exe)
}

/// 把窗口信息拼成弹窗正文。
///
/// `x`/`y` 传 `i32::MIN` 表示「不显示鼠标坐标」（兜底路径没有坐标）。
fn format_window_spy_body(facts: &kf_core::windowspy::WindowFacts, x: i32, y: i32) -> String {
    let mut out = String::new();
    if x != i32::MIN {
        out.push_str(&format!("鼠标位置: {x}, {y}\n\n"));
    }
    out.push_str("三种标识符：\n");
    for line in facts.identifier_lines() {
        out.push_str("  ");
        out.push_str(&line);
        out.push('\n');
    }
    out.push_str("\n组合形式（最精确）：\n  ");
    out.push_str(&facts.combined());
    out.push_str("\n\n提示：组合形式三项同时成立才算匹配。");
    out
}

/// 把焦点让给 `ForegroundStaging` 窗口（AHK `ActivateDesktop`，HK-15）。
///
/// # 对应 `WindowUtils.ahk:34-44`
///
/// 见 `runenv::RealRunEnv::yield_focus` 的文档 —— 三个细节
/// （开隐藏检测、找不到跳过、激活失败不报错）都在那里说明。
///
/// # 为什么找第一个就够了
///
/// 本机实测有 2 个 `ForegroundStaging`，都是隐藏的辅助窗口。
/// AHK 的 `WinExist` 也只返回**第一个**匹配（`WinActivate` 作用于
/// `WinExist` 的当前结果）。多找几个没有意义 —— 焦点只能给一个。
///
/// # 🔴 `ForegroundStaging` 是**动态**的
///
/// 本机两次枚举得到不同结果：一次 2 个、一次 0 个。
/// 它不是常驻窗口，而是**焦点切换过程中的中间态**窗口 ——
/// 系统在交接前台时临时创建，交接完成就销毁。
///
/// 这解释了 AHK 为什么要「先让出焦点再启动程序」：它找的本来就是一个
/// 转瞬即逝的空位。找不到是**正常情况**，不是异常。
///
/// 也正因如此，`false` 返回值不能当成错误 —— 见下。
///
/// # 返回值
///
/// 是否成功让出。调用方（`runpolicy`）**不看**这个值 ——
/// 让焦点失败不该阻断后续的 Run，而「没找到」是常态。
pub fn activate_foreground_staging() -> bool {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, SetForegroundWindow,
    };

    struct Ctx {
        found: Option<HWND>,
    }

    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: lparam 是 Ctx 的指针，生命周期覆盖整个 EnumWindows 调用。
        let ctx = unsafe { &mut *(lparam.0 as *mut Ctx) };

        let mut cbuf = [0u16; 256];
        // SAFETY: cbuf 足够大；返回值为写入字符数。
        let cn = unsafe { GetClassNameW(hwnd, &mut cbuf) };
        let class = String::from_utf16_lossy(&cbuf[..cn.max(0) as usize]);

        // 🔴 不做 `IsWindowVisible` 过滤 —— AHK 是 `DetectHiddenWindows true`
        //    之后才 `WinExist`，也就是**包括隐藏窗口**。
        //    `ForegroundStaging` 本身就是隐藏窗口（本机实测 visible=false），
        //    加可见性过滤会让这个函数永远找不到目标。
        if class.eq_ignore_ascii_case("ForegroundStaging") {
            ctx.found = Some(hwnd);
            return BOOL(0); // 找到即停止
        }
        BOOL(1)
    }

    let mut ctx = Ctx { found: None };
    // SAFETY: 回调与上下文均在本栈帧内有效。
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut Ctx as isize));
    }

    let Some(hwnd) = ctx.found else {
        // 系统没有这个类（旧版 Windows）—— 静默跳过，与 AHK 的 `if WinExist` 一致。
        return false;
    };

    // SAFETY: hwnd 来自 EnumWindows，有效。
    unsafe { SetForegroundWindow(hwnd).as_bool() }
}

/// 轮询等待窗口出现（毫秒）。
pub fn wait_for_window(m: &kf_core::WinMatch, ms: u64) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(ms);
    while std::time::Instant::now() < deadline {
        if matches!(find_window(m, false), Ok(Some(_))) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    matches!(find_window(m, false), Ok(Some(_)))
}

/// 用 ShellExecute 打开 target（支持 .lnk / 文件夹 / 网址 / exe）。
/// UTF-8 百分号编码（对应 `AlignComment.ahk:35-52` 的 `URIEncode`）。
///
/// # 必须逐字节、必须 UTF-8
///
/// 原实现把字符串 `StrPut` 成 UTF-8 字节缓冲后**逐字节**遍历：
/// 字母数字原样保留，其余每字节编码成 `%XX`。
///
/// 🔴 不能对 `char` 编码：中文是 3 个 UTF-8 字节，
///    按字符编码会得到 `%4E2D` 这种**非法**百分号序列（必须两位十六进制）。
///
/// 🔴 保留集只有 `[0-9A-Za-z]`，**不含** `-_.~`。
///    虽然 RFC 3986 允许它们不编码，但原实现没有放行 ——
///    这里跟原实现一致，避免同一段文本在两边产生不同 URL。
fn uri_encode_utf8(s: &str) -> String {
    // 🔴 实现已上移到 `kf_core::uriencode::uri_encode`（HK-08）。
    //
    // 理由：`planexpand` 的 `{selected}` 展开也要编码，而那里在 `kf-core`，
    // 拿不到本文件的私有函数。两份实现并存必然漂移 ——
    // 改一处忘另一处，同一个字符串在两条路径上编码结果不同。
    //
    // 保留这个薄包装是为了让本文件内的调用点与测试不用改（它们按
    // `uri_encode_utf8` 的名字引用），语义完全等价。
    kf_core::uriencode::uri_encode(s)
}

pub fn shell_execute(target: &str, args: Option<&str>) -> Result<(), String> {
    shell_execute_in(target, args, "")
}

/// 同 [`shell_execute`]，但显式指定**工作目录**。
///
/// # 为什么需要它
///
/// 与 AHK 的调用形态对齐：`Functions.ahk:126` 是 `Run(exe, A_ScriptDir)`，
/// 两个参数都在。少传工作目录时行为取决于被启动程序自己怎么找资源，
/// 不取决于这里 —— 那是**不可控**的，显式传过去才是确定的。
///
/// # 🔴 但不要据此以为「不传就会坏」
///
/// 我曾在这里写过「`KeyFlux.Settings.exe` 靠 cwd 找后端 `settings.exe`，
/// 不传就找不到」。**实测否证**：`config-ui-reactor/src/app/glue.rs:101`
/// 用的是 `std::env::current_exe()`，不是 cwd ——
/// 把工作目录设成 `C:\` 与设成 `bin\` 都能正常拉起后端（两个 PID 都在）。
///
/// 保留这个函数是因为「显式优于隐式」，不是因为它修了什么 bug。
pub fn shell_execute_in(target: &str, args: Option<&str>, workdir: &str) -> Result<(), String> {
    shell_execute_full(target, args, workdir, false, true)
}

/// `ShellExecuteW` 的完整形态：工作目录 + 提权 + 显示方式。
///
/// # 三个参数的来源
///
/// | 参数 | AHK 对应 | 说明 |
/// |---|---|---|
/// | `workdir` | `ShellRun(..., workingDir, ...)` 的第三参 | 空串 = 用引擎自己的 cwd |
/// | `run_as_admin` | verb `"RunAs"` | 触发 UAC |
/// | `show` | `ShellRun(..., runInBackground ? 0 : unset)` | `0` = `SW_HIDE` |
///
/// # 🔴 `run_as_admin` 与引擎自身的提权状态
///
/// 引擎由计划任务以 `RunLevel=Highest` 启动（见 AGENTS.md）。
/// 已经是最高权限的进程再对**同一个** exe 发 `runas`，UAC 不会再弹 ——
/// 但会创建一个**新的**高权限实例，而不是复用当前进程。
/// 这与 AHK 的行为一致（AHK 也是 `Run "*RunAs " target`）。
///
/// # 为什么 `show` 用 `bool` 而不是 `i32`
///
/// 调用方只有两种意图：「正常显示」和「后台不显示」。
/// 传 `i32` 会让人以为可以传 `SW_MINIMIZE` 之类，
/// 而 AHK 侧只有 `runInBackground ? 0 : unset` 这一个分支。
pub fn shell_execute_full(
    target: &str,
    args: Option<&str>,
    workdir: &str,
    run_as_admin: bool,
    show_window: bool,
) -> Result<(), String> {
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNORMAL};

    // `ShellExecuteW` 的 `lpFile` 是**文件路径本身**，不是命令行 —— 带外层
    // 引号会被当成文件名的一部分而找不到文件。设置面板输入框允许粘贴
    // `"D:\...\app.exe"`，选中动作 `open_path` 也会传 `quote_if_space` 包过
    // 引号的路径，所以在唯一出口统一剥掉，避免每个调用方各自处理。
    let target = kf_core::programpath::strip_outer_quotes(target);
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
    let file = wide(target);
    let params = args.map(wide);
    // `runas` 触发 UAC；`open` 是默认动词。
    let op = wide(if run_as_admin { "runas" } else { "open" });
    let cwd = if workdir.is_empty() {
        None
    } else {
        Some(wide(workdir))
    };
    // SAFETY: 所有宽字符串在调用期间存活。
    let ret = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(op.as_ptr()),
            PCWSTR(file.as_ptr()),
            params
                .as_ref()
                .map_or(PCWSTR::null(), |p| PCWSTR(p.as_ptr())),
            cwd.as_ref().map_or(PCWSTR::null(), |c| PCWSTR(c.as_ptr())),
            if show_window { SW_SHOWNORMAL } else { SW_HIDE },
        )
    };
    // ShellExecuteW 返回值 <= 32 表示失败。
    if ret.0 as isize <= 32 {
        return Err(format!(
            "ShellExecute 失败: {} (code {})",
            target, ret.0 as isize
        ));
    }
    Ok(())
}

/// 按映像名结束进程，并最多等待 `timeout_ms` 毫秒。
///
/// 对应 AHK 的 `ProcessClose(name)` + `ProcessWaitClose(name, timeout)`。
///
/// # 返回值
///
/// 是否在超时前**确实退出了**。调用方**可以忽略** ——
/// `sahandlers.rs:413-414` 明确记录 AHK 也不看 `ProcessWaitClose` 的结果，
/// 因为无论它是否及时退出，下一步都要启动目标程序。
///
/// # 🔴 结束的是**所有**同名进程
///
/// AHK 的 `ProcessClose` 也只作用于第一个匹配的进程，但 `sahandlers` 的用法是
/// 「重启 regedit」—— 用户可能开了多个窗口。这里逐个结束，更符合意图。
///
/// # 为什么不用 `taskkill`
///
/// 会闪黑框（控制台窗口），且要处理引号与本地化输出。
///
/// 注：原先紧跟其后的「关闭外部预览窗」函数已删除 —— 文件预览改为引擎
/// 自建窗口，该函数再无调用方。当时 `esearch_end` 里那一行忘了跟着改，
/// 导致预览窗永远不关（命令框隐藏后仍浮在最上层），已同步修复。
pub fn close_process_and_wait(name: &str, timeout_ms: u64) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};

    let Some(pids) = pids_by_name(name) else {
        // 枚举失败时保守返回 true：当作「已经不在运行」，
        // 让调用方继续走启动分支。这与 AHK 的 ProcessWaitClose 超时返回 0 不同，
        // 但调用方忽略返回值，所以不影响行为。
        return true;
    };
    if pids.is_empty() {
        return true;
    }
    for pid in &pids {
        // SAFETY: pid 来自系统枚举；句柄必须关闭。
        if let Ok(h) = unsafe { OpenProcess(PROCESS_TERMINATE, false, *pid) } {
            unsafe {
                let _ = TerminateProcess(h, 1);
                let _ = CloseHandle(h);
            }
        }
    }
    // 等所有目标进程消失
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    loop {
        match pids_by_name(name) {
            Some(now) => {
                if now.is_empty() {
                    return true;
                }
                // 只等原来那批 —— 新启动的同名进程不该被计入
                if !now.iter().any(|p| pids.contains(p)) {
                    return true;
                }
            }
            None => return true,
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// 按映像名枚举进程 PID。
///
/// 返回 `None` 表示枚举本身失败（拿不到快照），与「没有匹配进程」（`Some(vec![])`）
/// 区分开。
fn pids_by_name(name: &str) -> Option<Vec<u32>> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    // SAFETY: 快照句柄由系统创建，必须关闭。
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }.ok()?;
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut out = Vec::new();
    let want = name.to_ascii_lowercase();
    // SAFETY: entry 的 dwSize 已正确设置。
    let mut ok = unsafe { Process32FirstW(snap, &mut entry) }.is_ok();
    while ok {
        let exe = String::from_utf16_lossy(
            &entry.szExeFile[..entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len())],
        );
        if exe.eq_ignore_ascii_case(&want) {
            out.push(entry.th32ProcessID);
        }
        // SAFETY: 同上。
        ok = unsafe { Process32NextW(snap, &mut entry) }.is_ok();
    }
    // SAFETY: snap 由 CreateToolhelp32Snapshot 创建。
    unsafe {
        let _ = CloseHandle(snap);
    }
    Some(out)
}

// ───────────────────────── 窗口查找 ─────────────────────────

/// 采集**当前前台窗口**的匹配信息（HK-06 的排除组判定用）。
///
/// 取不到（没有前台窗口 / 进程已退出）时返回 `None`。
///
/// # 🔴 不能在钩子回调里调用
///
/// 这里做 4 次系统调用（`GetForegroundWindow` + `GetWindowTextW` +
/// `GetClassNameW` + `OpenProcess`/`QueryFullProcessImageNameW`）。
/// 钩子回调里做这些会逼近 `LowLevelHooksTimeout`（约 300ms），
/// 超时后系统**卸载钩子**。
///
/// 正确用法：主循环定时调用，把结果写进 `hosts::EXCLUDED`。
/// 桌面目录的绝对路径。
///
/// 对应 AHK 的 `A_Desktop`。`sampleplay` 的 `path` 样例需要一个**真实存在**的目录
/// （否则 `open_path` 会失败），文件样例也用它当选中项。
///
/// 取不到时返回空串 —— 调用方（示例播放）会把它当「打开失败」处理，
/// 而不是 panic。
///
/// # 为什么用 `SHGetKnownFolderPath` 而不是读注册表或 `%USERPROFILE%\Desktop`
///
/// 它尊重重定向：用户把桌面挪到 OneDrive 或别的盘时，环境变量拼接会拿到
/// 一个不存在的路径，而 known folder API 返回系统认为的真实位置。
pub fn desktop_path() -> String {
    use windows::Win32::UI::Shell::{FOLDERID_Desktop, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
    // SAFETY: 返回的 PWSTR 由 CoTaskMemAlloc 分配，下面用 CoTaskMemFree 释放。
    unsafe {
        let p = match SHGetKnownFolderPath(&FOLDERID_Desktop, KF_FLAG_DEFAULT, None) {
            Ok(p) => p,
            Err(_) => return String::new(),
        };
        let s = p.to_string().unwrap_or_default();
        // 🔴 必须用 CoTaskMemFree，不能用 free/delete —— 分配器不同。
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

/// 枚举当前所有可见的顶层窗口。
///
/// # 为什么放在 winexec 而不是调用点
///
/// 这里全是 Win32 调用（`EnumWindows`/`GetWindowTextW`/`OpenProcess`），
/// 与 `foreground_window_info`、`process_exe_name` 同一层。能力层只做
/// 「Lua 值 ↔ Rust 值」的转换与权限判定，不直接碰 Win32 —— 这条分工让
/// 窗口枚举能在本模块内被单元测试，也让 Lua 层保持薄。
///
/// # 过滤规则（与 `loop_related_windows` 保持一致）
///
/// - 只要 `IsWindowVisible` 为真的窗口（不可见窗口对「切换窗口」没有意义）
/// - 跳过没有标题的窗口（大量隐藏的工具窗、IME 窗都有句柄但无标题）
/// - 跳过 `exe` 为空的（进程已退出或权限不足，取不到进程名）
/// - `limit` 是硬上限：`EnumWindows` 在桌面窗口多的机器上可能枚举上百个，
///   全量跨进 Lua 会撑爆一次调用；超出直接截断，由调用方决定够不够用。
pub fn list_visible_windows(limit: usize) -> Vec<kf_core::WindowInfo> {
    use windows::core::BOOL;
    use windows::Win32::Foundation::LPARAM as LP;
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindowTextW, IsWindowVisible,
    };

    struct Ctx {
        limit: usize,
        list: Vec<kf_core::WindowInfo>,
    }

    unsafe extern "system" fn cb(w: HWND, lp: LP) -> BOOL {
        // SAFETY: lp 指向 Ctx，生命周期覆盖 EnumWindows。
        let ctx = unsafe { &mut *(lp.0 as *mut Ctx) };
        if ctx.list.len() >= ctx.limit {
            return BOOL(0); // 提前停止
        }
        // SAFETY: w 由系统提供。
        if !unsafe { IsWindowVisible(w).as_bool() } {
            return BOOL(1);
        }

        let mut buf = [0u16; 512];
        // SAFETY: buf 足够大，返回值为写入字符数。
        let n = unsafe { GetWindowTextW(w, &mut buf) };
        let title = String::from_utf16_lossy(&buf[..n.max(0) as usize]);
        if title.trim().is_empty() {
            return BOOL(1);
        }

        let mut cbuf = [0u16; 256];
        // SAFETY: 同上。
        let cn = unsafe { GetClassNameW(w, &mut cbuf) };
        let class = String::from_utf16_lossy(&cbuf[..cn.max(0) as usize]);

        let exe = process_exe_name(w);
        if exe.is_empty() {
            return BOOL(1);
        }
        ctx.list.push(kf_core::WindowInfo { title, class, exe });
        BOOL(1)
    }

    let mut ctx = Ctx {
        limit,
        list: Vec::new(),
    };
    // SAFETY: 回调与上下文均在本栈帧内有效。
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut Ctx as isize));
    }
    ctx.list
}

pub(crate) fn foreground_window_info() -> Option<kf_core::WindowInfo> {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClassNameW, GetForegroundWindow, GetWindowTextW,
    };

    // SAFETY: 无入参；返回空句柄时下面返回 None。
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        return None;
    }

    let mut buf = [0u16; 512];
    // SAFETY: buf 足够大；返回值为写入的字符数。
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    let title = String::from_utf16_lossy(&buf[..n.max(0) as usize]);

    let mut cbuf = [0u16; 256];
    // SAFETY: 同上。
    let cn = unsafe { GetClassNameW(hwnd, &mut cbuf) };
    let class = String::from_utf16_lossy(&cbuf[..cn.max(0) as usize]);

    let exe = process_exe_name(hwnd);
    Some(kf_core::WindowInfo { title, class, exe })
}

/// 按窗口条件找窗口并激活（HK-17）。
///
/// # 对应 AHK `WindowUtils.ahk:52-85` 的 `ActivateWindow`
///
/// 这里只实现「找到一个就激活」的最小闭环 —— AHK 的完整版本还有
/// 「多个窗口则 `LoopRelatedWindows` 轮换」与「唯一窗口已是前台则最小化」
/// 两个分支，那些属于 `GoToLastWindow`/`LoopRelatedWindows` 的职责，
/// 不在 `activate_or_run` 的路径上。
///
/// # `include_hidden` 的两步顺序
///
/// 1. 找到后先 `ShowWindow(SW_SHOW)` —— 隐藏窗口不显示就激活等于没做
/// 2. 再 `SetForegroundWindow`
///
/// # 返回值
///
/// 是否成功激活。`SetForegroundWindow` 可能因前台锁失败，
/// 那种情况返回 `false`，让策略层继续往下走（等待 / 托盘 / 提示）。
pub fn try_activate_window_by_match(m: &kf_core::WinMatch, include_hidden: bool) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{SetForegroundWindow, ShowWindow, SW_SHOW};

    let Ok(Some(hwnd)) = find_window(m, include_hidden) else {
        return false;
    };

    if include_hidden {
        // SAFETY: hwnd 来自 EnumWindows，有效。
        // 先显示：隐藏窗口不显示就激活，用户看不到任何变化。
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
    }

    // SAFETY: hwnd 有效。
    unsafe { SetForegroundWindow(hwnd).as_bool() }
}

/// 启动一个 shell 目标后，把它的窗口**强制**带到前台。
///
/// # 🔴 要解决的问题
///
/// `explorer.exe` 打开窗口时，是否抢到前台**取决于系统心情**：
///
/// - 用户刚在别的窗口里点过 → 前台锁不给豁免 → 新窗口在后台
/// - 引擎从命令框里调 `ShellExecute` → 引擎不持有最近输入事件（命令框才是）
///
/// 实测症状（2026-11-30）：命令框输入 `fe` / `pd`，资源管理器**有时**在后台打开。
///
/// # 为什么不能只靠 `ShellExecuteW` 的 `nShowCmd`
///
/// `SW_SHOWNORMAL` 只决定**窗口自身的显示状态**，不决定 Z 序。
/// 窗口按系统规则被放到后台时，它依然是「正常显示」的。
///
/// # 为什么不能用 `try_activate_window_by_match`
///
/// 那个函数要求窗口**已经存在**（`find_window` 立刻返回）。
/// 刚启动的 explorer 进程要几十到几百毫秒才建出窗口，
/// 立刻查必然查不到 —— 这也是原实现「有时」成功、有时失败的原因之一。
///
/// # 做法：轮询等窗口出现，再激活
///
/// 1. 按 `match` 轮询找窗口（最多 `wait_ms`）
/// 2. 找到后 `ShowWindow(SW_SHOW)` + `SetForegroundWindow`
/// 3. 用 `GetForegroundWindow` 回读确认，不假设成功
///
/// 返回是否**确认**拿到了前台。失败不报错 —— 窗口至少已经打开了。
pub fn launch_then_foreground(
    target: &str,
    args: Option<&str>,
    match_on: &kf_core::WinMatch,
    wait_ms: u64,
) -> Result<bool, String> {
    shell_execute(target, args)?;
    Ok(wait_and_foreground(match_on, wait_ms))
}

/// 等窗口出现并强制前台，**不启动任何东西**。
///
/// # 为什么要拆出来
///
/// `ActivateOrRun` 的策略层已经启动了程序（返回 `RunDecision::Ran`），
/// 这时再调 `launch_then_foreground` 会**再启动一次** ——
/// 用户会看到两个资源管理器窗口。
///
/// 拆开之后：启动路径用 `launch_then_foreground`（先启动再激活），
/// 已启动路径用 `wait_and_foreground`（只激活）。
pub fn wait_and_foreground(match_on: &kf_core::WinMatch, wait_ms: u64) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_SHOW};

    // 🔴 轮询而不是 sleep 一个固定值：
    //    explorer 建窗口的耗时波动很大（冷启动 vs 已有一个实例）。
    //    固定等 300ms 在快的机器上白等，在慢的机器上不够。
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(wait_ms);
    let mut hwnd = None;
    while std::time::Instant::now() < deadline {
        if let Ok(Some(h)) = find_window(match_on, false) {
            hwnd = Some(h);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    let Some(hwnd) = hwnd else {
        // 窗口没出现（或被配置的匹配条件排除）—— 不算错，只是没得激活。
        return false;
    };

    // SAFETY: hwnd 来自 EnumWindows，有效。
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
    }

    // 🔴 复用 `force_foreground`：它带 `AttachThreadInput` 与回读确认。
    //    旧实现这里只调 `SetForegroundWindow`，前台锁下静默失败 ——
    //    这正是「新启动的软件有时在后台」的另一半原因
    //    （另一半是 `activate_window_by_match`，见该函数的文档）。
    if force_foreground(hwnd) {
        return true;
    }

    // 回读重试：新窗口可能还在建自己的 UI，前台切换会滞后几十毫秒。
    for _ in 0..10 {
        if force_foreground(hwnd) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    false
}

/// 隐藏窗口是否够格被当作「要找的窗口」（AHK `FindHiddenWindows` 的谓词）。
///
/// 对应 `WindowUtils.ahk:149-155`：
/// ```ahk
/// Predicate(hwnd) {
///   if (WinGetTitle(hwnd) = "")
///     return false
///   style := WinGetStyle(hwnd)
///   return style & WS_MINIMIZEBOX
/// }
/// ```
///
/// # 两条谓词各自的用
///
/// | 谓词 | 排除掉什么 |
/// |---|---|
/// | 标题非空 | IME 辅助窗、输入法候选窗、各类无标题的消息窗 |
/// | `WS_MINIMIZEBOX` | 工具窗（`WS_EX_TOOLWINDOW`）、弹出层、提示窗 |
///
/// 第二条尤其重要：工具窗没有最小化按钮，用户也不会期望「热键把某个
/// 工具提示窗激活出来」。
///
/// # 为什么用 `GetWindowLongW(GWL_STYLE)` 而不是 `GetWindowLongPtrW`
///
/// `GWL_STYLE` 返回的是 32 位样式位，`GetWindowLongW` 就够。
/// `GetWindowLongPtrW` 在 64 位下也只是个转调，没有额外收益。
fn hidden_window_is_candidate(hwnd: windows::Win32::Foundation::HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongW, GetWindowTextW, GWL_STYLE, WS_MINIMIZEBOX,
    };

    // 谓词 1：标题非空。
    let mut buf = [0u16; 512];
    // SAFETY: buf 足够大。
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if n <= 0 {
        return false;
    }

    // 谓词 2：有 WS_MINIMIZEBOX 样式位。
    //
    // SAFETY: hwnd 由 EnumWindows 提供；GWL_STYLE 无额外前置条件。
    let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32;
    style & WS_MINIMIZEBOX.0 != 0
}

/// 枚举所有顶层窗口，返回第一个满足条件的。
///
/// 语义对齐 AHK：`WinExist(winTitle)` 默认只看**可见**窗口（除非
/// `DetectHiddenWindows On`）。
///
/// # `include_hidden`（HK-17）
///
/// `false` = 只看可见窗口（AHK 默认行为）。
/// `true`  = **包括隐藏窗口**（AHK `DetectHiddenWindows true` 的效果）。
///
/// 对应 AHK `WindowUtils.ahk:143-168` 的 `FindHiddenWindows`，
/// 它比主查找多两道谓词（见该函数内的注释）：
/// 标题非空 + 有 `WS_MINIMIZEBOX`。
fn find_window(
    m: &WinMatch,
    include_hidden: bool,
) -> Result<Option<windows::Win32::Foundation::HWND>, ExecError> {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindowTextW, IsWindowVisible,
    };

    // EnumWindows 回调不能带状态，用「out 参数 + 提前停止」的经典做法。
    struct Ctx<'a> {
        target: &'a WinMatch,
        found: Option<HWND>,
        /// 是否包括隐藏窗口（HK-17）。
        include_hidden: bool,
    }

    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: lparam 是 Ctx 的指针，生命周期覆盖整个 EnumWindows 调用。
        let ctx = unsafe { &mut *(lparam.0 as *mut Ctx) };
        // SAFETY: hwnd 由系统提供。
        let visible = unsafe { IsWindowVisible(hwnd).as_bool() };
        if !visible {
            // 🔴 HK-17：`include_hidden == false` 时跳过隐藏窗口（AHK 默认行为）。
            //    `true` 时继续往下走，但要过 `FindHiddenWindows` 的两道谓词。
            if !ctx.include_hidden {
                return windows::core::BOOL(1); // 继续枚举
            }
            // 隐藏窗口的额外谓词（AHK `WindowUtils.ahk:149-155`）：
            // 标题非空 + 有 WS_MINIMIZEBOX。
            //
            // # 为什么必须有这两条
            //
            // 隐藏窗口的数量远大于可见窗口（本机 314 个顶层窗口里绝大多数
            // 是隐藏的辅助窗口）。不加谓词的话，任何宽松的类名匹配都会
            // 命中一堆看不见的辅助窗口 —— 用户按热键，激活的却是
            // 某个后台的输入法候选窗或 IME 辅助窗。
            //
            // `WS_MINIMIZEBOX` 是关键的一条：它把「能最小化的正经应用窗口」
            // 与「工具窗/弹出层/提示窗」区分开。后者没有最小化按钮，
            // 也不该被热键激活。
            if !hidden_window_is_candidate(hwnd) {
                return windows::core::BOOL(1);
            }
        }

        let mut buf = [0u16; 512];
        // SAFETY: buf 足够大；返回值为写入的字符数。
        let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
        let title = String::from_utf16_lossy(&buf[..n.max(0) as usize]);

        let mut cbuf = [0u16; 256];
        // SAFETY: 同上。
        let cn = unsafe { GetClassNameW(hwnd, &mut cbuf) };
        let class = String::from_utf16_lossy(&cbuf[..cn.max(0) as usize]);

        // 🔴 HK-14（2026-11-29 审计）：先排除桌面壳窗口，再谈匹配。
        //
        // # 对应 AHK `WindowUtils.ahk:24-32` 的 `IsShellWindow`
        //
        // # 为什么这一步必须在 `matches` 之前
        //
        // 宽泛匹配（`ahk_exe explorer.exe`）会把任务栏、托盘、桌面都算成
        // 「已打开窗口」。AHK 原注释记录了后果（2026-11-14 的真实故障）：
        //
        // > 当 `DetectHiddenWindows` 全局泄漏成 true 时，
        // > `ahk_exe explorer.exe` 这类宽泛匹配会把「系统托盘溢出窗口」
        // > 当成已打开窗口 → 走 `LoopRelatedWindows` 轮换 →
        // > 用户看到「弹系统托盘什么也没做」（fe 命令偶发失效的最深层根因）。
        //
        // 也就是说：漏排的后果是**动作被静默吞掉**，而不是多开一个窗口。
        //
        // 放在 `matches` 之前而不是之后：匹配成功后若发现是 shell 窗口再
        // 回头找下一个，需要重新枚举，代价高且代码绕。先过滤更直接。
        if kf_core::shellwindow::is_shell_window_class(&class) {
            return BOOL(1); // 是壳窗口，继续枚举下一个
        }

        let exe = process_exe_name(hwnd);

        let info = kf_core::WindowInfo { title, class, exe };
        if ctx.target.matches(&info) {
            ctx.found = Some(hwnd);
            return windows::core::BOOL(0); // 找到即停止
        }
        BOOL(1)
    }

    let mut ctx = Ctx {
        target: m,
        found: None,
        include_hidden,
    };
    // SAFETY: 回调与上下文均在本栈帧内有效。
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut Ctx as isize));
    }
    Ok(ctx.found)
}

/// 取窗口所属进程的**完整路径**。
///
/// 与 [`process_exe_name`] 的区别：那个只给文件名（用于匹配），
/// 这个给全路径（用于「在文件夹中显示」）。
fn process_exe_path(hwnd: windows::Win32::Foundation::HWND) -> Option<String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

    let mut pid = 0u32;
    // SAFETY: hwnd 有效，pid 是可写局部变量。
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 {
        return None;
    }
    // SAFETY: pid 来自系统；进程可能已退出，失败返回 None。
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: buf 与 len 都是有效局部变量。
    let ok = unsafe {
        QueryFullProcessImageNameW(
            h,
            PROCESS_NAME_FORMAT(0),
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
    }
    .is_ok();
    // SAFETY: h 由 OpenProcess 取得，必须关闭。
    let _ = unsafe { CloseHandle(h) };
    if !ok {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

/// 取窗口所属进程的可执行文件名（小写）。
fn process_exe_name(hwnd: windows::Win32::Foundation::HWND) -> String {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

    let mut pid = 0u32;
    // SAFETY: hwnd 有效，pid 是可写局部变量。
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 {
        return String::new();
    }

    // SAFETY: pid 来自系统；进程可能已退出，失败返回空串。
    let Ok(h) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
        return String::new();
    };
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: buf 与 len 都是有效局部变量。
    let ok = unsafe {
        QueryFullProcessImageNameW(
            h,
            PROCESS_NAME_FORMAT(0),
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
    }
    .is_ok();
    unsafe {
        let _ = CloseHandle(h);
    };
    if !ok {
        return String::new();
    }
    let full = String::from_utf16_lossy(&buf[..len as usize]);
    // 只取文件名部分，并统一小写（匹配时大小写不敏感，这里统一减少分支）
    full.rsplit(['\\', '/']).next().unwrap_or("").to_lowercase()
}

// ───────────────────────── 执行器 ─────────────────────────

/// `BindWindow` 的重复抑制窗口（毫秒）。
///
/// 对应 AHK `type3_window.ahk:151` 的 `KeyWait(waitkey, "T2")`：
/// 「避免按住时每隔 0.6 秒重复执行这个动作」。
///
/// 没有它，长按会每 600ms 重绑一次 —— 用户按住不放，绑定被反复覆盖。
const BIND_REPEAT_GUARD_MS: u64 = 2000;

/// Windows 执行器。
pub struct WinExecutor {
    /// 是否允许真实输入注入（默认 false）
    pub allow_input: bool,
    /// 只打印不执行
    pub dry_run: bool,
    /// 滚轮一次滚动的行数（`options.scroll.onceLineCount`，实测默认 1）。
    ///
    /// 🔴 早期版本硬编码 120（WHEEL_DELTA），那是**滚轮的一个刻度**，不是行数。
    /// AHK 用的是 `MouseClick("WheelUp", , , onceLineCount)` —— 第 4 个参数是
    /// **滚动次数**，即「一次发几个 WHEEL_DELTA」。
    pub scroll_lines: i32,
    /// 长按移动参数（`options.mouse` 的 fast 档）
    pub repeat: kf_core::mouserepeat::RepeatSpec,
    /// 鼠标单次移动/重复的像素档位（HK-03）。
    ///
    /// # 为什么需要独立字段
    ///
    /// AHK 的 `MouseKeymap` 有 `fast` 与 `slow` **两个独立实例**，
    /// 同一键各绑一次（`KeyFlux.ahk:170-173`）：
    /// ```ahk
    /// km.Map("*i", fast.MoveMouseUp, slow), slow.Map("*i", slow.MoveMouseUp)
    /// ```
    /// 第一个 `Map` 的第三参数让「按完之后把模式锁到 slow」——
    /// 于是**第一次按是快速（110px），之后每次都是精细（10px）**。
    ///
    /// Rust 侧没有「执行后锁定某模式」的机制（`Binding` 无此字段），
    /// 所以改用动作 id 后缀 `#slow` 表达同一意图：
    /// 由 `run_action_by_id` 解析后缀、设到本字段，执行完复位。
    ///
    /// 🔴 默认必须是 FAST：绝大多数调用点不关心档位，
    /// 而 `MouseSpeed::FAST` 是生产配置实测的常规值。
    pub mouse_speed: kf_core::mouse::MouseSpeed,
    /// `BindWindow` 的绑定表（AHK 用闭包捕获，Rust 放显式表）。
    ///
    /// 键是「模式:键」的完整动作 ID —— 同一动作挂多个键时各绑各的。
    ///
    /// 🔴 每次动作新建执行器会让绑定**每次都丢**。
    pub bind: kf_core::windowbind::BindTable,
    /// 上次绑定时刻，抑制长按重复触发（AHK `KeyWait(waitkey, "T2")`）。
    pub bind_guard_until: Option<std::time::Instant>,
    /// 当前正在执行的动作 ID（形如 `CapsLock:*t`）。
    ///
    /// # 为什么需要它
    ///
    /// `BindWindow` 要按「哪个热键触发的」分别记绑定。而 `Executor::window_action`
    /// 的签名只给 `WindowActionId`（valueID 14），拿不到触发键 ——
    /// 于是 Round 103 之前用了占位键 `"*"`，结果是**所有 BindWindow 热键共用一个槽位**：
    /// 绑了 A 键再绑 B 键，A 的绑定就被覆盖了。
    ///
    /// 这里用「执行前设置」而不是改 trait 签名：trait 有 4 个实现 + 多处测试，
    /// 而真正需要这个值的只有 `BindWindow` 一个分支。
    ///
    /// 主循环每次执行动作前都会覆盖它，所以不会串到下一次。
    pub current_action_id: String,
    /// 触发本次动作的那次按键的**按下时长**（毫秒）。
    ///
    /// `u64::MAX` = 没有有效时长（非热键路径 / 时长已被消费）。
    ///
    /// `BindWindow` 靠它区分短按（绑定）与长按（使用绑定），
    /// 对应 AHK 的 `KeyWait(waitkey, "T0.6")`（`type3_window.ahk:146`）。
    pub current_hold_ms: u64,
    /// 已被 `hold_modifier` 按下、**尚未抬起**的修饰键 vk。
    ///
    /// # 为什么需要记
    ///
    /// AHK 的 `HoldDownModifierKey`（`type6_send_keys.ahk:6-11`）是
    /// `send("{mod down}") -> keywait(当前热键) -> send("{mod up}")` —— 按下与抬起在
    /// **同一个函数**里成对出现。Rust 侧拆成了两个时刻（动作执行 / 热键释放），
    /// 中间靠这张表承接，否则抬起就没人做了。
    ///
    /// 🔴 2026-11-29 审计 T6-01：此前只有按下没有抬起（`release_modifier` 不存在），
    /// 生产配置的 4 条按住类动作（type7 valueID 19/30/31/32）执行后修饰键**永久按下**，
    /// 用户之后所有按键都带 Shift/Ctrl/Alt，系统近乎不可用。
    pub held_modifiers: Vec<u16>,
}

/// 把 `selection_platform::get_selection` 的结果翻译成 `Executor` 的返回类型。
///
/// # 为什么抽成独立函数
///
/// 原来这段翻译内联在 `WinExecutor::get_selection` 里，测试**测不到**：
/// 想覆盖「`NoContent` → 空内容」这条分支，就必须让真实剪贴板返回空，
/// 而那取决于测试机上剪贴板里恰好有什么。
///
/// 实测踩到过：我写的第一版测试断言「`allow_input=false` 时返回 Err」，
/// 变异掉 `allow_input` 检查后**测试仍然通过** —— 因为调用走到了真实剪贴板，
/// 恰好返回 `ClipboardBusy`，也是 Err。测试通过的理由和它想验证的东西无关。
///
/// 抽成纯函数后，三条分支都能直接构造输入来测。
///
/// # 三条分支
///
/// | 输入 | 输出 | 理由 |
/// |---|---|---|
/// | `Ok(outcome)` | `Ok(selection)` | 正常 |
/// | `Err(NoContent)` | `Ok(空 Selection)` | 「没选中」不是故障，调用方按空处理 |
/// | 其它 `Err` | `Err` | 剪贴板被占用/格式不支持都是真实故障，不能吞 |
fn translate_selection_result(
    r: Result<kf_core::selection_get::SelectionOutcome, kf_core::selection_get::SelectionError>,
) -> Result<kf_core::selection::Selection, ExecError> {
    use kf_core::selection_get::SelectionError;
    match r {
        Ok(outcome) => Ok(outcome.selection),
        // 「没选中东西」不是错误，调用方按空内容处理
        Err(SelectionError::NoContent) => Ok(kf_core::selection::Selection {
            kind: kf_core::selection::SelectionKind::Text,
            content: String::new(),
        }),
        // 其余错误向上传播：剪贴板被占用、格式不支持都是真实故障
        Err(e) => Err(ExecError::Platform(format!("取选中内容失败: {e:?}"))),
    }
}

impl WinExecutor {
    /// 新建。两个开关都默认关闭 —— 想真正执行必须显式打开。
    pub fn new() -> Self {
        Self {
            allow_input: false,
            dry_run: true,
            scroll_lines: 1,
            repeat: FAST_REPEAT,
            mouse_speed: kf_core::mouse::MouseSpeed::FAST,
            bind: kf_core::windowbind::BindTable::new(),
            bind_guard_until: None,
            current_action_id: String::new(),
            current_hold_ms: u64::MAX,
            held_modifiers: Vec::new(),
        }
    }

    /// 从环境变量读取配置。
    ///
    /// - `KF_ALLOW_INPUT=1` → 允许注入
    /// - `KF_EXEC_DRY=0`   → 关闭 dry-run（真正执行）
    ///
    /// # 🔴 为什么还要看命令行
    ///
    /// 这两个开关原先**只能**由环境变量给，而计划任务为了设置它们必须套一层
    /// `cmd.exe /c set ... && start ...` —— 那层 cmd 就是用户看到的黑窗。
    ///
    /// 现在同时接受命令行开关（`--allow-input` / `--exec`），计划任务可以
    /// **直接**启动 exe，不再需要 cmd。环境变量仍然生效，向后兼容。
    ///
    /// 默认值不变：无任何开关时 `allow=false, dry=true`（安全默认）。
    pub fn from_env() -> Self {
        let args: Vec<String> = std::env::args().collect();
        let has_flag = |name: &str| args.iter().any(|a| a == name);

        // 命令行开关优先于环境变量（显式 > 隐式）。
        let allow = has_flag("--allow-input")
            || std::env::var("KF_ALLOW_INPUT")
                .map(|v| v == "1")
                .unwrap_or(false);
        let dry = if has_flag("--exec") {
            false
        } else {
            std::env::var("KF_EXEC_DRY")
                .map(|v| v != "0")
                .unwrap_or(true)
        };
        Self {
            allow_input: allow,
            dry_run: dry,
            scroll_lines: 1,
            repeat: FAST_REPEAT,
            // HK-03：默认 FAST（生产配置的常规档）。`#slow` 后缀会临时改成 SLOW。
            mouse_speed: kf_core::mouse::MouseSpeed::FAST,
            bind: kf_core::windowbind::BindTable::new(),
            bind_guard_until: None,
            current_action_id: String::new(),
            current_hold_ms: u64::MAX,
            held_modifiers: Vec::new(),
        }
    }

    /// 把 [`InputOp`] 序列展开成 `INPUT` 数组。
    fn build_inputs(ops: &[InputOp]) -> Vec<windows::Win32::UI::Input::KeyboardAndMouse::INPUT> {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
            VIRTUAL_KEY,
        };

        let mut out = Vec::new();
        for op in ops {
            match op {
                InputOp::KeyDown(vk) => out.push(INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VIRTUAL_KEY(*vk),
                            wScan: 0,
                            dwFlags: Default::default(),
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                }),
                InputOp::KeyUp(vk) => out.push(INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VIRTUAL_KEY(*vk),
                            wScan: 0,
                            dwFlags: KEYEVENTF_KEYUP,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                }),
                InputOp::Text(s) => {
                    // Unicode 注入：每个 UTF-16 码元一对 down/up
                    for u in s.encode_utf16() {
                        for flags in [Default::default(), KEYEVENTF_KEYUP] {
                            out.push(INPUT {
                                r#type: INPUT_KEYBOARD,
                                Anonymous: INPUT_0 {
                                    ki: KEYBDINPUT {
                                        wVk: VIRTUAL_KEY(0),
                                        wScan: u,
                                        dwFlags: KEYEVENTF_UNICODE | flags,
                                        time: 0,
                                        dwExtraInfo: 0,
                                    },
                                },
                            });
                        }
                    }
                }
            }
        }
        out
    }

    /// 居中并调整大小。对齐 AHK `CenterAndResizeWindow`：
    /// 先还原最大化状态，再用**工作区**（不含任务栏）计算居中。
    fn center_window(
        &self,
        hwnd: windows::Win32::Foundation::HWND,
        w: i32,
        h: i32,
    ) -> Result<(), ExecError> {
        use windows::Win32::Foundation::RECT;
        use windows::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            IsZoomed, SetWindowPos, ShowWindow, SWP_NOACTIVATE, SWP_NOZORDER, SW_RESTORE,
        };

        // SAFETY: 所有句柄来自系统调用；RECT/MONITORINFO 均为可写局部变量。
        unsafe {
            if IsZoomed(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(mon, &mut mi).as_bool() {
                return Err(ExecError::Platform("GetMonitorInfoW failed".into()));
            }
            let wa: RECT = mi.rcWork;
            let avail_w = wa.right - wa.left;
            let avail_h = wa.bottom - wa.top;
            let win_w = w.min(avail_w);
            let win_h = h.min(avail_h);
            let x = wa.left + (avail_w - win_w) / 2;
            let y = wa.top + (avail_h - win_h) / 2;
            SetWindowPos(
                hwnd,
                None,
                x,
                y,
                win_w,
                win_h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
            .map_err(|e| ExecError::Platform(format!("SetWindowPos: {e}")))?;
        }
        Ok(())
    }

    /// 切换置顶。
    fn toggle_topmost(&self, hwnd: windows::Win32::Foundation::HWND) -> Result<(), ExecError> {
        use windows::Win32::UI::WindowsAndMessaging::{
            GetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE, HWND_NOTOPMOST, HWND_TOPMOST,
            SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, WS_EX_TOPMOST,
        };

        // SAFETY: 句柄有效；GetWindowLongPtrW 只读扩展样式。
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            let is_top = (ex & WS_EX_TOPMOST.0) != 0;
            let target = if is_top { HWND_NOTOPMOST } else { HWND_TOPMOST };
            SetWindowPos(
                hwnd,
                Some(target),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            )
            .map_err(|e| ExecError::Platform(format!("SetWindowPos(topmost): {e}")))?;
        }
        Ok(())
    }

    /// 执行一次完整的「按下 → 长按加速 → 松开」移动序列。
    ///
    /// ⚠️ 会**阻塞**直到 `hold_ms` 结束，只能用于 `--exec-test`。
    ///    钩子路径必须用 [`Self::mouse_action_step`]，绝不能阻塞回调。
    pub(crate) fn mouse_move_hold(
        &mut self,
        dir: kf_core::mouserepeat::Direction,
        hold_ms: u64,
    ) -> Result<(), ExecError> {
        if self.dry_run {
            println!("    [dry-run] mouse_move_hold {dir:?} {hold_ms}ms");
            return Ok(());
        }
        if !self.allow_input {
            return Err(ExecError::Platform(
                "input injection disabled (set KF_ALLOW_INPUT=1 to enable)".into(),
            ));
        }
        let start = std::time::Instant::now();
        // 🔴 HK-03：长按也按当前档位取参数，不再用固定的 `self.repeat`。
        //
        // AHK 的 `_moveMouse` 首次与重复都用**实例自己的** `this.single`/`this.repeat`
        // （`KeymapManager.ahk:503-512`），档位切换对两者同时生效。
        // 这里用 `mouse_speed.to_repeat_spec()` 收口，避免「单击精细、长按仍飞快」。
        let spec = self.mouse_speed.to_repeat_spec();
        let mut sess = kf_core::mouserepeat::RepeatSession::start_move(spec, dir, 0);
        loop {
            let t = start.elapsed().as_millis() as u64;
            match sess.tick(t) {
                kf_core::mouserepeat::MoveStep::Move { dx, dy } => {
                    self.inject_mouse_move(dx, dy)?
                }
                kf_core::mouserepeat::MoveStep::Scroll { dir, amount } => {
                    self.inject_wheel(dir, amount)?
                }
                kf_core::mouserepeat::MoveStep::Idle => {}
            }
            if t >= hold_ms {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        Ok(())
    }

    /// 相对移动鼠标 (dx, dy)。
    /// 发滚轮事件。`amount` 是 `onceLineCount`（AHK `MouseClick("WheelUp", , , n)`）。
    pub(crate) fn inject_wheel(
        &mut self,
        dir: kf_core::mouserepeat::ScrollDir,
        amount: i32,
    ) -> Result<(), ExecError> {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_WHEEL,
            MOUSEINPUT,
        };
        if self.dry_run {
            println!("    [dry-run] wheel {dir:?} x{amount}");
            return Ok(());
        }
        if !self.allow_input {
            return Err(ExecError::Platform(
                "input injection disabled (set KF_ALLOW_INPUT=1 to enable)".into(),
            ));
        }
        // 🔴 mouseData 是有符号的：向上/向左是正 delta，向下/向右是负。
        //    AHK 的 MouseClick("WheelDown") 等价于负 delta。
        // WHEEL_DELTA 固定 120（一个滚轮刻度），windows crate 不导出，本地定义。
        const DELTA: i32 = 120;
        let (flags, delta) = match dir {
            kf_core::mouserepeat::ScrollDir::Up => (MOUSEEVENTF_WHEEL, DELTA),
            kf_core::mouserepeat::ScrollDir::Down => (MOUSEEVENTF_WHEEL, -DELTA),
            kf_core::mouserepeat::ScrollDir::Left => (MOUSEEVENTF_HWHEEL, -DELTA),
            kf_core::mouserepeat::ScrollDir::Right => (MOUSEEVENTF_HWHEEL, DELTA),
        };
        let times = amount.max(1);
        let mut inputs = Vec::with_capacity(times as usize);
        for _ in 0..times {
            inputs.push(INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: delta as u32,
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            });
        }
        let _guard = InjectGuard::enter();
        // SAFETY: inputs 是有效切片。
        let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
        if sent as usize != inputs.len() {
            return Err(ExecError::Platform(format!(
                "SendInput(wheel) 只发送 {sent}/{}",
                inputs.len()
            )));
        }
        Ok(())
    }

    pub(crate) fn inject_mouse_move(&mut self, dx: i32, dy: i32) -> Result<(), ExecError> {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEINPUT,
        };
        let inputs = [INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: 0,
                    dwFlags: MOUSEEVENTF_MOVE,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }];
        let _guard = InjectGuard::enter();
        // SAFETY: inputs 是有效切片。
        let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
        if sent != 1 {
            return Err(ExecError::Platform(format!(
                "SendInput(move) 发送 {sent}/1"
            )));
        }
        Ok(())
    }

    /// 复制选中内容为纯文本：清空剪贴板 → 发 Ctrl+C → 等待 → 去格式重设。
    ///
    /// 对应 `type2_system.ahk:49-58`。AHK 的 `A_Clipboard := A_Clipboard`
    /// 是「重新赋值以剥离格式」的惯用法；Rust 侧显式读纯文本再写回。
    fn copy_selected_as_plain_text(&mut self) -> Result<(), ExecError> {
        if !self.allow_input {
            return Err(ExecError::Platform(
                "input injection disabled (set KF_ALLOW_INPUT=1 to enable)".into(),
            ));
        }
        clear_clipboard();
        self.inject(&[InputOp::KeyDown(0x11), InputOp::KeyDown(0x43)])?;
        self.inject(&[InputOp::KeyUp(0x43), InputOp::KeyUp(0x11)])?;
        // 等剪贴板被目标程序填上（AHK 用 ClipWait(1) = 最多 1 秒）
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1000);
        while std::time::Instant::now() < deadline {
            if let Some(text) = read_clipboard_text() {
                // 去格式：只写回纯文本
                // 写失败（剪贴板被占用）时仍返回 Ok —— 调用方要的是
                // 「剪贴板里是纯文本」，此时剪贴板里是目标程序刚填的富文本，
                // 比清空更接近意图；且这条路径在动作链上，报错会中断后续注入。
                let _ = write_clipboard_text(&text);
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        Err(ExecError::Platform(
            "复制超时（目标程序没有响应 Ctrl+C）".into(),
        ))
    }

    fn inject(&mut self, ops: &[InputOp]) -> Result<(), ExecError> {
        use windows::Win32::UI::Input::KeyboardAndMouse::SendInput;

        let inputs = Self::build_inputs(ops);
        if inputs.is_empty() {
            return Ok(());
        }

        if self.dry_run {
            println!("    [dry-run] 将注入 {} 个 INPUT: {:?}", inputs.len(), ops);
            return Ok(());
        }

        // SendInput 单次调用有上限（经验值 64 足够安全），分块发送
        const CHUNK: usize = 64;
        let _guard = InjectGuard::enter();
        for chunk in inputs.chunks(CHUNK) {
            // SAFETY: chunk 是有效切片；cbSize 为 INPUT 的实际大小。
            let sent = unsafe {
                SendInput(
                    chunk,
                    std::mem::size_of::<windows::Win32::UI::Input::KeyboardAndMouse::INPUT>()
                        as i32,
                )
            };
            if sent as usize != chunk.len() {
                return Err(ExecError::Platform(format!(
                    "SendInput 只发送了 {sent}/{} 项（可能被 UIPI 阻止）",
                    chunk.len()
                )));
            }
        }

        // 🔴 记录本次注入的键，供钩子识别（**替代原来的 sleep(30ms)**）。
        //
        // `SendInput` 是异步入队：它返回时事件还没到我们自己的钩子。
        // `InjectGuard` 在本函数返回时 Drop，届时 `is_injecting()` 为假 ——
        // 钩子会把注入的 `f` 当成用户按键吞掉。
        //
        // 原来的解法是 `sleep(30ms)` 让 guard 多活一会儿，代价是**每次注入
        // 都多等 30ms**（用户感知为「按 f 卡一下」）。
        // 现在改用事件级判据：`note_injected(vk)` + 钩子的 `take_if_injected(vk)`。
        for op in ops {
            if let InputOp::KeyDown(vk) = op {
                kf_core::inject::note_injected(*vk);
            }
        }

        // 🔴 `SendInput` 是**异步**的：它把事件放进系统输入队列就返回了。
        //
        // 注入的按键稍后才到达我们自己的 `WH_KEYBOARD_LL` 回调。如果 guard
        // 在这之前就 drop 了，`is_injecting()` 会返回 false，钩子把这批按键
        // 当成**用户按键**重新判定 ——
        //
        //   `f` 是 F 模式引导键 → 判为 blocks → 吞掉
        //   → 而吞掉的正是「为了把 f 还给用户」而发出的那个 f
        //
        // 用户现象：按 f 什么都不出来，日志却写「▶ 执行 [F 模式:singlePress] 完成」。
        //
        // 🔴 **不再 sleep**（2026-11-30 实测：这 30ms 就是用户感知的「卡顿」）。
        //
        // 历史：这里原本 `sleep(30ms)`，目的是让 `InjectGuard` 活到注入的事件
        // 回到我们自己的钩子回调为止。否则钩子把补发的 `f` 当成用户按键吞掉。
        //
        // 代价：**每次 SendInput 都固定多等 30ms**。单击引导键走的是
        // `singlePress` 动作 → `SendInput` → 这个 sleep，所以用户按 f 后要等
        // 30ms 才看到字符。实测日志（`HOOK UP` → `REPLAY-RECV`）显示：
        //
        // | 路径 | 延迟 |
        // |---|---|
        // | `SwallowAndReplay`（`tap_vk`/`keybd_event`） | ~0ms |
        // | `singlePress`（`SendInput` + 本 sleep） | **30ms** |
        //
        // 同一个「单击 f」两种路径手感完全不同 —— 这就是「有时卡有时不卡」。
        //
        // # 现在靠什么防回环
        //
        // `kf_core::inject::note_injected(vk)` + 钩子里的 `take_if_injected(vk)`：
        // 按「同 vk + 50ms 窗口」识别自己注入的键。这是**事件级**判据，
        // 不依赖 guard 存活多久，所以不需要阻塞。
        //
        // 见 `inject.rs` 的 `note_injected` 文档。
        Ok(())
    }

    fn close_window_processes(&mut self, hwnd: HWND) -> Result<(), ExecError> {
        let exe = process_exe_name(hwnd);
        if exe.is_empty() {
            return Err(ExecError::Platform("取不到进程名".into()));
        }
        // 🔴 AHK 的注释：删了 explorer 会导致桌面白屏，改走「关同类窗口」
        if exe.eq_ignore_ascii_case("explorer.exe") {
            return self.close_same_class(hwnd);
        }
        // taskkill 是系统自带，不需要额外依赖
        let mut cmd = std::process::Command::new("taskkill");
        cmd.args(["/f", "/im", &exe]);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        cmd.spawn()
            .map(|_| ())
            .map_err(|e| ExecError::Platform(format!("taskkill {exe}: {e}")))
    }

    /// 对应 `type3_window.ahk:182-197`。
    fn close_same_class(&mut self, hwnd: HWND) -> Result<(), ExecError> {
        use windows::core::BOOL;
        use windows::Win32::Foundation::LPARAM;
        use windows::Win32::UI::WindowsAndMessaging::{
            EnumWindows, GetClassNameW, IsWindowVisible, PostMessageW, WM_CLOSE,
        };

        let exe = process_exe_name(hwnd);
        let mut cbuf = [0u16; 256];
        // SAFETY: cbuf 足够大。
        let cn = unsafe { GetClassNameW(hwnd, &mut cbuf) };
        let want_class = String::from_utf16_lossy(&cbuf[..cn.max(0) as usize]);
        let by_class = exe.eq_ignore_ascii_case("explorer.exe");

        struct Ctx {
            exe: String,
            class: String,
            by_class: bool,
            closed: usize,
        }

        unsafe extern "system" fn cb(w: HWND, lparam: LPARAM) -> BOOL {
            // SAFETY: lparam 是 Ctx 指针，生命周期覆盖 EnumWindows。
            let ctx = unsafe { &mut *(lparam.0 as *mut Ctx) };
            // SAFETY: w 由系统提供。
            if !unsafe { IsWindowVisible(w).as_bool() } {
                return windows::core::BOOL(1);
            }
            let matched = if ctx.by_class {
                let mut b = [0u16; 256];
                // SAFETY: b 足够大。
                let n = unsafe { GetClassNameW(w, &mut b) };
                String::from_utf16_lossy(&b[..n.max(0) as usize]) == ctx.class
            } else {
                process_exe_name(w).eq_ignore_ascii_case(&ctx.exe)
            };
            if matched {
                // SAFETY: w 有效；PostMessage 不阻塞。
                unsafe {
                    let _ = PostMessageW(Some(w), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
                ctx.closed += 1;
            }
            BOOL(1)
        }

        let mut ctx = Ctx {
            exe,
            class: want_class,
            by_class,
            closed: 0,
        };
        // SAFETY: 回调与上下文均在本栈帧内有效。
        unsafe {
            let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut Ctx as isize));
        }
        if ctx.closed == 0 {
            return Err(ExecError::WindowNotFound("同类窗口".into()));
        }
        Ok(())
    }

    /// 智能关闭：按窗口类型选不同方式。
    ///
    /// 对应 `type3_window.ahk:22-38`。三档策略不是随意定的：
    ///
    /// | 情况 | 做法 | 为什么 |
    /// |---|---|---|
    /// | VS 主窗 | `Ctrl+F4` | 只关当前文档，不退出 IDE |
    /// | `ApplicationFrameWindow` / explorer | `Alt+F4` | UWP 与资源管理器不响应 `WM_CLOSE` |
    /// | 其它 | `PostMessage(WM_SYSCOMMAND, SC_CLOSE)` | 最温和，让程序自己决定 |
    fn smart_close(&mut self, hwnd: HWND) -> Result<(), ExecError> {
        use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, PostMessageW, WM_SYSCOMMAND};

        let exe = process_exe_name(hwnd);
        let mut cbuf = [0u16; 256];
        // SAFETY: cbuf 足够大；返回值为写入字符数。
        let cn = unsafe { GetClassNameW(hwnd, &mut cbuf) };
        let class = String::from_utf16_lossy(&cbuf[..cn.max(0) as usize]);

        // VS：只关当前文档
        if exe.eq_ignore_ascii_case("devenv.exe") {
            return self.send_keys("^{F4}");
        }
        // UWP / 资源管理器：不响应 WM_CLOSE，必须走系统热键
        if class == "ApplicationFrameWindow" || exe.eq_ignore_ascii_case("explorer.exe") {
            return self.send_keys("!{F4}");
        }
        // 其它：最温和的关闭请求
        const SC_CLOSE: usize = 0xF060;
        // SAFETY: hwnd 有效；PostMessage 不阻塞。
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_SYSCOMMAND, WPARAM(SC_CLOSE), LPARAM(0));
        }
        Ok(())
    }

    /// 读当前选区（AHK `SelectionContext.Get`，`SelectionContext.ahk:16-35`）。
    ///
    /// # 这里曾经有一份独立的实现
    ///
    /// 本函数原本自己走一遍「快照 → 清空 → Ctrl+C → 轮询 → 还原」，而且
    /// 注释里自承是**有意的简化**：只保存纯文本，丢掉文件类剪贴板内容。
    ///
    /// 后来 `kf-core` 有了完整实现（`clipboard_win` 全格式快照 +
    /// `selection_platform::get_selection`），两份逻辑重叠但行为不同：
    ///
    /// | 项 | 旧（本函数） | 新（kf-core） |
    /// |---|---|---|
    /// | 剪贴板快照 | 只文本 | 全格式 |
    /// | 超时 | 400ms | 800ms（实测 5MB 往返 266ms） |
    /// | 轮询间隔 | 20ms | 5ms |
    /// | 文件列表 | 只判格式存在 | 解析出真实路径 |
    ///
    /// 两套行为并存会让「同一个快捷键在不同路径下表现不同」，所以合并到
    /// kf-core 的那一份。
    ///
    /// # 行为差异（有意接受）
    ///
    /// 新实现拿不到内容时返回 `Err(NoContent)`，旧实现返回空 `Selection`。
    /// 这里把 `NoContent` 翻译成空 `Selection` —— 因为本函数的调用方
    /// `insert_space_zh_en` 对空内容的处理就是「直接返回，不提示」
    /// （`winexec.rs:1389-1392` 注释：AHK 里 GetSelectedText 返回空就直接返回）。
    /// **其余错误（剪贴板被占用、格式不支持）仍然向上传播**，不吞。
    fn get_selection(&mut self) -> Result<kf_core::selection::Selection, ExecError> {
        if !self.allow_input {
            return Err(ExecError::Platform(
                "input injection disabled (set KF_ALLOW_INPUT=1 to enable)".into(),
            ));
        }

        translate_selection_result(kf_core::selection_platform::get_selection())
    }

    /// 把光标移到文本插入点（`MouseAction::MoveToCaret`）。
    ///
    /// 用 `GetGUIThreadInfo` 取目标线程的 `hCaret` / `rcCaret`。
    ///
    /// 🔴 **已知限制**：`GetGUIThreadInfo` 只对**本进程**或**同权限**的
    /// 前台线程可靠。很多现代应用（Chrome、VS Code、Electron 系）
    /// 用自绘光标，`hCaret` 为 NULL —— 这时返回错误，**不猜位置**。
    fn move_to_caret_impl(&mut self) -> Result<(), ExecError> {
        use windows::Win32::UI::WindowsAndMessaging::{
            GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId, GUITHREADINFO,
        };

        // SAFETY: GetForegroundWindow 无入参。
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.0.is_null() {
            return Err(ExecError::WindowNotFound("<foreground>".into()));
        }

        let mut pid = 0u32;
        // SAFETY: hwnd 有效，pid 可写。
        let tid = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if tid == 0 {
            return Err(ExecError::Platform("取不到前台线程".into()));
        }

        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: info.cbSize 已按文档填写。
        unsafe { GetGUIThreadInfo(tid, &mut info) }
            .map_err(|e| ExecError::Platform(format!("GetGUIThreadInfo: {e}")))?;

        // 🔴 HK-09（2026-11-29 审计）：没有真实插入符时**兜底到窗口中心**。
        //
        // # 这里曾经是「明确报错，不猜位置」
        //
        // 那是一个有意的设计决定，但它偏离了 AHK，而且代价很具体：
        // Chrome、VS Code、Electron 系全是自绘光标（`hwndCaret` 为 NULL），
        // 而这些恰恰是最常见的应用 —— 用户按 CapsLock+/ 在浏览器里**永远**失败。
        //
        // # AHK 原义（`type4_mouse.ahk:17-27`）
        // ```ahk
        // MoveMouseToCaret() {
        //   GetCaretPos(&x, &y)
        //   if (StrLen(x) | StrLen(y)) { MouseMove(x, y, 100) }
        //   else { MouseToActiveWindowCenter() }   ; ← 兜底
        // }
        // ```
        // 注意 `StrLen(x) | StrLen(y)` 是**字符串**判空 —— 只要有一个非空就走正常路径。
        // 两者都空时调 `MouseToActiveWindowCenter()`：`WinGetPos` 取窗口矩形，
        // 移到 `(x + w/2, y + h/2)`。
        //
        // 兜底比报错好：用户按这个键的意图是「把鼠标挪到能打字的地方」，
        // 窗口中心虽然不精确，但比「什么都没发生」有用得多。
        if info.hwndCaret.0.is_null() {
            return self.move_to_window_center();
        }

        // rcCaret 是相对 hwndCaret 客户区的坐标，需转屏幕坐标
        use windows::Win32::Foundation::POINT;
        use windows::Win32::Graphics::Gdi::ClientToScreen;
        let mut pt = POINT {
            x: info.rcCaret.left,
            y: info.rcCaret.bottom,
        };
        // SAFETY: pt 可写，hwndCaret 已校验非空。
        // ClientToScreen 返回 BOOL（不是 Result），失败说明 hwndCaret 已失效。
        //
        // 🔴 T4-05：失效时也走窗口中心兜底，而不是报错 ——
        //    `hwndCaret` 非空但已销毁是竞态（窗口刚关闭/切走），
        //    此时报错等于「用户按了键什么都没发生」。
        if !unsafe { ClientToScreen(info.hwndCaret, &mut pt) }.as_bool() {
            return self.move_to_window_center();
        }

        // 🔴 T4-06（2026-11-29 审计）：平滑移动，而不是瞬移。
        //
        // # AHK 原义（`type4_mouse.ahk:23`）
        //
        // `MouseMove(x, y, 100)` —— 第三参是**速度**（1..=100，越大越快），
        // 不是时长。AHK 内部换算成「按 10px 一步、每步睡几毫秒」，
        // 所以视觉速度恒定：距离长短不影响「看起来多快」。
        //
        // # 为什么不像审计建议的那样「固定 6~8 帧」
        //
        // 固定帧数在两端都错：
        //   距离 20px → 每帧 2.5px，看不出移动；
        //   距离 2000px → 每帧 250px，还是跳，只是跳 8 次。
        // 按步长算（`kf_core::mousemove`）才能复现 AHK 的视觉速度。
        self.smooth_move_to(pt.x, pt.y)
    }

    /// 分步把鼠标移到 `(x, y)`，复现 AHK `MouseMove(x, y, 100)` 的平滑感。
    ///
    /// # 为什么用 `SetCursorPos` 而不是 `SendInput(MOUSEEVENTF_MOVE|ABSOLUTE)`
    ///
    /// 审计建议用 `SendInput`，理由是「AHK 用 SendInput」。但那是
    /// `SendMode("Event")` 的**副作用**，不是目的 —— 目的是让用户看清落点。
    ///
    /// `SetCursorPos` 在本机实测可用（返回 True，坐标确实改变），
    /// 且不需要构造 40 字节的 `INPUT` 结构体、不经过输入队列。
    /// 分步调用的视觉效果与 `SendInput` 一致。
    ///
    /// # 用户中途动鼠标会打架
    ///
    /// 会。AHK 也一样。区别是 AHK 的 `MouseMove` 是阻塞的（一次性做完），
    /// 这里也是 —— 整个移动在同一个调用里完成，不存在「后台线程与用户抢鼠标」。
    /// 最坏情况是 600ms 内用户拖不动鼠标，这在按热键的语境下可接受。
    fn smooth_move_to(&mut self, x: i32, y: i32) -> Result<(), ExecError> {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, SetCursorPos};

        if self.dry_run {
            println!("    [dry-run] smooth_move_to {x},{y}");
            return Ok(());
        }

        let mut from = POINT::default();
        // SAFETY: from 可写。
        let got = unsafe { GetCursorPos(&mut from) }.is_ok();
        // 取不到起点就直接瞬移 —— 平滑是体验优化，不该因它而失败。
        if !got {
            // SAFETY: 无指针参数。
            return unsafe { SetCursorPos(x, y) }
                .map_err(|e| ExecError::Platform(format!("SetCursorPos: {e}")));
        }

        let plan = kf_core::mousemove::plan_move((from.x, from.y), (x, y));
        for (px, py) in plan.points {
            // SAFETY: 无指针参数。
            if let Err(e) = unsafe { SetCursorPos(px, py) } {
                return Err(ExecError::Platform(format!("SetCursorPos({px},{py}): {e}")));
            }
            if plan.delay_ms > 0 {
                std::thread::sleep(std::time::Duration::from_millis(plan.delay_ms));
            }
        }
        Ok(())
    }

    /// 把鼠标移到**前台窗口中心**（AHK `MouseToActiveWindowCenter`）。
    ///
    /// 对应 `type4_mouse.ahk:9-12`：
    /// ```ahk
    /// WinGetPos(&X, &Y, &W, &H, "A")
    /// MouseMove(x + w / 2, y + h / 2)
    /// ```
    ///
    /// # 两个用途
    ///
    /// 1. `MoveToCaret` 拿不到插入符时的兜底（HK-09）
    /// 2. `T4-05` 的失败回退（同一条路径，所以共用这个函数）
    ///
    /// # 为什么用 `GetWindowRect` 而不是 `DwmGetWindowAttribute`
    ///
    /// AHK 的 `WinGetPos` 返回的就是 `GetWindowRect` 的值（含阴影边框）。
    /// 用 `DWMWA_EXTENDED_FRAME_BOUNDS` 会更贴近视觉边界，但那样
    /// 结果与 AHK 不同 —— 这里的首要目标是行为一致，不是「更准」。
    fn move_to_window_center(&mut self) -> Result<(), ExecError> {
        use windows::Win32::Foundation::RECT;
        use windows::Win32::UI::WindowsAndMessaging::{
            GetForegroundWindow, GetWindowRect, SetCursorPos,
        };

        // SAFETY: 无入参。
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.0.is_null() {
            return Err(ExecError::WindowNotFound("<foreground>".into()));
        }

        let mut rc = RECT::default();
        // SAFETY: rc 可写，hwnd 已校验非空。
        unsafe { GetWindowRect(hwnd, &mut rc) }
            .map_err(|e| ExecError::Platform(format!("GetWindowRect: {e}")))?;

        // 中心点计算走 `kf_core::windowgeom`：纯逻辑，有单测覆盖
        // （`SetCursorPos` 在沙箱里跑不了，但「中心点怎么算」可以独立验证）。
        let geom = kf_core::windowgeom::WindowRect::new(rc.left, rc.top, rc.right, rc.bottom);
        let (cx, cy) = geom.center();

        // SAFETY: 无指针参数。
        unsafe { SetCursorPos(cx, cy) }
            .map_err(|e| ExecError::Platform(format!("SetCursorPos: {e}")))?;
        Ok(())
    }
    /// 让当前窗口进入拖动状态。
    ///
    /// 对应 `type3_window.ahk:9-17`：
    ///
    /// ```ahk
    /// PostMessage("0x0112", "0xF010", 0)   ; WM_SYSCOMMAND / SC_MOVE
    /// Sleep 50
    /// SendInput("{Right}")                 ; 触发系统移动循环
    /// ```
    ///
    /// 为什么发 Right：`SC_MOVE` 之后窗口进入「等待方向键」状态，
    /// 必须有一个方向键输入才会真正开始跟随鼠标。
    fn make_draggable(&mut self, hwnd: HWND) -> Result<(), ExecError> {
        use windows::Win32::UI::WindowsAndMessaging::{
            GetWindowPlacement, PostMessageW, ShowWindow, SW_RESTORE, WINDOWPLACEMENT,
            WM_SYSCOMMAND,
        };

        // 🔴 HK-33（2026-11-29 审计）：**最大化也要先还原**，不只是最小化。
        //
        // AHK `type3_window.ahk:9-17`：
        //
        // ```ahk
        // if (WindowMaxOrMin())
        //   WinRestore("A")
        // ```
        //
        // `WindowMaxOrMin()` 是 `WinGetMinMax()`（`WindowUtils.ahk:222-224`），
        // 返回 **1=最大化 / -1=最小化 / 0=普通**，非零即还原。
        //
        // 旧实现只判 `IsIconic`（仅最小化）。对**最大化**的窗口发 `SC_MOVE` 时，
        // Windows 会自己把窗口弹回普通尺寸 —— 但那个「弹回」不是 `SW_RESTORE`，
        // 位置与尺寸可能不是用户原来的。显式还原保证与 AHK 一致：先回普通态再进入移动。
        //
        // 用 `GetWindowPlacement` 而不是 `IsZoomed || IsIconic`：
        // 一次调用同时覆盖两种非普通态，与 `WinGetMinMax` 的三态语义一一对应。
        let mut wp = WINDOWPLACEMENT {
            length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        // SAFETY: hwnd 有效；wp 已设 length。
        let got = unsafe { GetWindowPlacement(hwnd, &mut wp).is_ok() };
        // showCmd: 1 = 普通，2 = 最小化，3 = 最大化 —— 非 1 都要还原。
        if !got || wp.showCmd != 1 {
            // SAFETY: 同上。
            unsafe {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
        }

        const SC_MOVE: usize = 0xF010;
        // SAFETY: PostMessage 不阻塞。
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_SYSCOMMAND, WPARAM(SC_MOVE), LPARAM(0));
        }
        // AHK 用 Sleep 50 等窗口进入移动状态。这里同样要等 ——
        // 提前发方向键的话窗口还没进入 SC_MOVE 循环，键会被吞掉。
        std::thread::sleep(std::time::Duration::from_millis(50));
        self.send_keys("{Right}")
    }

    /// 判断窗口的类名是否等于给定值（不区分大小写）。
    ///
    /// 与 AHK 的 `WinGetClass(hwnd) = "CabinetWClass"` 等价。
    /// 类名最大 256 字符，`GetClassNameW` 返回实际长度。
    fn window_class_is(hwnd: HWND, want: &str) -> bool {
        use windows::Win32::UI::WindowsAndMessaging::GetClassNameW;
        let mut buf = [0u16; 256];
        // SAFETY: buf 是本地数组，长度由 GetClassNameW 自己限制。
        let n = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
        if n == 0 {
            return false;
        }
        String::from_utf16_lossy(&buf[..n]).eq_ignore_ascii_case(want)
    }

    /// 在同应用的多个窗口之间轮换。
    ///
    /// 对应 `WindowUtils.ahk:84` 的 `LoopRelatedWindows`：
    ///
    /// - 只有一个匹配窗口：已在前台就最小化，否则激活
    /// - 多个：切到下一个（不是当前前台的那个）
    ///
    /// 简化说明：AHK 版接受 `winTitle` 参数做窗口匹配，这里的
    /// `WindowActionId` 不带参数，所以按**当前窗口的进程**取同类窗口。
    /// 这与生产配置里的用法一致（CapsLock:*r 就是「在同应用窗口间切换」）。
    fn loop_related_windows(&mut self, hwnd: HWND) -> Result<(), ExecError> {
        use windows::core::BOOL;
        use windows::Win32::Foundation::LPARAM as LP;
        // 🔴 HK-11：`ShowWindow`/`SW_MINIMIZE` 已移除 —— 单窗口分支改为无条件激活，
        //    不再有最小化路径（AHK `type1_activate_or_run.ahk:93-97` 也没有）。
        //    `GetClassNameW` 也不在这里导入：它只在 `window_class_is` 内部用到。
        use windows::Win32::UI::WindowsAndMessaging::{
            EnumWindows, GetForegroundWindow, IsWindowVisible,
        };

        let exe = process_exe_name(hwnd);
        if exe.is_empty() {
            return Err(ExecError::Platform("取不到进程名".into()));
        }
        let fg = unsafe { GetForegroundWindow() };

        struct Ctx {
            exe: String,
            fg: HWND,
            list: Vec<HWND>,
        }

        unsafe extern "system" fn cb(w: HWND, lp: LP) -> BOOL {
            // SAFETY: lp 指向 Ctx，生命周期覆盖 EnumWindows。
            let ctx = unsafe { &mut *(lp.0 as *mut Ctx) };
            // SAFETY: w 由系统提供。
            if unsafe { IsWindowVisible(w).as_bool() }
                && process_exe_name(w).eq_ignore_ascii_case(&ctx.exe)
            {
                // 🔴 HK-11：explorer.exe 要额外过滤窗口类。
                //
                // AHK `type1_activate_or_run.ahk:87-89`：
                // ```ahk
                // if (GetProcessName() == "explorer.exe") {
                //   predicate := (hwnd) => WinGetClass(hwnd) = "CabinetWClass"
                // }
                // ```
                // 原因：explorer.exe 同时拥有任务栏、桌面、托盘等大量窗口，
                // 不过滤的话「轮换同应用窗口」会在任务栏和桌面之间乱跳。
                // `CabinetWClass` 才是真正的文件资源管理器窗口。
                let is_explorer = ctx.exe.eq_ignore_ascii_case("explorer.exe");
                if !is_explorer || WinExecutor::window_class_is(w, "CabinetWClass") {
                    ctx.list.push(w);
                }
            }
            BOOL(1)
        }

        let mut ctx = Ctx {
            exe,
            fg,
            list: Vec::new(),
        };
        // SAFETY: 回调与上下文均在本栈帧内有效。
        unsafe {
            let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut Ctx as isize));
        }

        match ctx.list.len() {
            0 => Err(ExecError::WindowNotFound("同类窗口".into())),
            1 => {
                // 🔴 HK-11（2026-11-29 审计）：单窗口时**无条件激活**，不最小化。
                //
                // AHK `type1_activate_or_run.ahk:93-97`：
                // ```ahk
                // ; 只有一个窗口显示出来就行
                // if (hwnds.Length = 1) {
                //   WinActivate(hwnds.Get(1))
                //   return
                // }
                // ```
                // 注释「显示出来就行」说明设计意图就是**激活**，没有最小化分支。
                //
                // 旧实现写的是「已在前台就最小化」—— 那不是 AHK 的行为，而且有害：
                // 用户在某个应用的唯一窗口里按切换键，期望「回到它」，
                // 结果窗口被最小化，看起来像引擎在捣乱。
                self.activate_hwnd(ctx.list[0])?;
                Ok(())
            }
            _ => {
                // 切到「当前前台之后的那个」，形成轮换
                let pos = ctx.list.iter().position(|w| *w == ctx.fg).unwrap_or(0);
                let next = ctx.list[(pos + 1) % ctx.list.len()];
                self.activate_hwnd(next)
            }
        }
    }

    /// 激活指定窗口（内部用，已校验句柄有效）。
    ///
    /// 🔴 置前失败要返回 Err：调用方（窗口轮换 / 单窗口激活）把它当
    ///    「这次没切成」，用户能看到失败而不是静默停在后台。
    fn activate_hwnd(&mut self, hwnd: HWND) -> Result<(), ExecError> {
        if force_foreground(hwnd) {
            Ok(())
        } else {
            Err(ExecError::Platform(
                "activate_hwnd: 没能把窗口带到前台".into(),
            ))
        }
    }
    /// `BindWindow` 用的绑定槽位键。
    ///
    /// 正常情况返回当前动作 ID（形如 `CapsLock:*t`），让每个热键各绑各的。
    /// 空串时退化为 `"*"`：直连测试或非热键路径没有动作 ID，
    /// 至少保证功能可用，而不是写进一个空键。
    ///
    /// # 为什么单独抽出来
    ///
    /// `BindWindow` 分支需要真实前台窗口才能跑，测不了；
    /// 而「选哪个键」是纯逻辑，抽出来就能测。
    /// Round 106 之前的 bug 正是这里写死成 `"*"`。
    fn bind_key_id(&self) -> &str {
        if self.current_action_id.is_empty() {
            "*"
        } else {
            self.current_action_id.as_str()
        }
    }

    /// 使用已有绑定：已激活则最小化，否则激活。
    ///
    /// 对应 AHK `type3_window.ahk:155-178`：
    ///
    /// ```ahk
    /// if (windowID && WinExist("ahk_id " windowID)) {
    ///   if WinActive()
    ///     WinMinimize
    ///   else
    ///     WinActivate(windowID)
    ///   return
    /// }
    /// ```
    ///
    /// # 为什么先按句柄找、找不到再按标题
    ///
    /// 句柄会因窗口重建而失效（用户关掉再打开同一个程序），
    /// 标题虽然不唯一但通常够用。原实现就是这个两级顺序。
    ///
    /// 两级都找不到时不报错 —— 只提示「请长按绑定窗口」并**清掉失效绑定**，
    /// 避免用户对着一个永远不工作的键反复按。
    fn use_window_binding(&mut self, key_id: &str) -> Result<(), ExecError> {
        use windows::Win32::UI::WindowsAndMessaging::{
            GetForegroundWindow, IsWindow, SetForegroundWindow, ShowWindow, SW_MINIMIZE,
        };

        let Some(binding) = self.bind.get(key_id).cloned() else {
            println!("    · 请长按绑定窗口（该键还没有绑定）");
            return Ok(());
        };

        // ① 按句柄找。
        let hwnd = windows::Win32::Foundation::HWND(binding.hwnd as *mut std::ffi::c_void);
        // SAFETY: IsWindow 只读窗口状态，句柄无效时返回 false 而不是崩。
        let target = if unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            Some(hwnd)
        } else {
            // ② 句柄失效 → 按标题找。
            find_window_by_title(&binding.title)
        };

        let Some(target) = target else {
            // 两级都失效：清掉绑定，别让用户对着死键按。
            println!("    · 绑定的窗口已不存在，已清除绑定");
            self.bind.clear(key_id);
            return Ok(());
        };

        if self.dry_run {
            println!("    [dry-run] use_window_binding hwnd={:?}", target.0);
            return Ok(());
        }

        // SAFETY: GetForegroundWindow 无入参。
        let fg = unsafe { GetForegroundWindow() };
        let outcome = kf_core::windowbind::use_outcome(fg == target);
        match outcome {
            kf_core::windowbind::BindUseOutcome::Minimize => {
                // SAFETY: target 已被 IsWindow 或标题查找确认有效。
                unsafe {
                    let _ = ShowWindow(target, SW_MINIMIZE);
                }
                println!("    · 已最小化绑定窗口");
            }
            kf_core::windowbind::BindUseOutcome::Activate => {
                // SAFETY: 同上。
                unsafe {
                    let _ = SetForegroundWindow(target);
                }
                println!("    · 已激活绑定窗口");
            }
        }
        Ok(())
    }
}

/// 前台窗口是否是桌面，或根本没有活动窗口（AHK `NotActiveWin()`）。
///
/// # 对应 `WindowUtils.ahk:261-262`
/// ```ahk
/// NotActiveWin() {
///   return IsDesktop() || not WinExist("A")
/// }
/// ```
///
/// 判定逻辑本身在 `kf_core::desktopwin`（纯函数，有单测）；
/// 这里只负责取类名/标题喂给它。
fn desktop_or_no_active_window(hwnd: windows::Win32::Foundation::HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetWindowTextW};

    if hwnd.0.is_null() {
        // `not WinExist("A")` —— 没有活动窗口也算「不可操作」。
        return true;
    }

    let mut cbuf = [0u16; 256];
    // SAFETY: cbuf 足够大；返回值为写入字符数（0 表示失败）。
    let cn = unsafe { GetClassNameW(hwnd, &mut cbuf) };
    let class = String::from_utf16_lossy(&cbuf[..cn.max(0) as usize]);

    let mut tbuf = [0u16; 256];
    // SAFETY: tbuf 足够大；返回值为写入字符数。
    let tn = unsafe { GetWindowTextW(hwnd, &mut tbuf) };
    let title = String::from_utf16_lossy(&tbuf[..tn.max(0) as usize]);

    kf_core::desktopwin::not_active_win(&class, &title, true)
}

/// 该动作是否需要「桌面窗口」前置判定（HK-13）。
///
/// 对应 AHK `type3_window.ahk` 里**显式**加了 `if NotActiveWin() { return }`
/// 的 6 个函数。不在列表里的动作在 AHK 侧没有这个判定，
/// 这里也不能加 —— 否则是「少做」，同样偏离原义。
fn needs_desktop_guard(action: WindowActionId) -> bool {
    matches!(
        action,
        WindowActionId::SmartClose
            | WindowActionId::Minimize
            | WindowActionId::Maximize
            | WindowActionId::CloseProcesses
            | WindowActionId::CloseSameClass
            | WindowActionId::MoveToNextMonitor
    )
}

impl Default for WinExecutor {
    fn default() -> Self {
        Self::new()
    }
}

impl Executor for WinExecutor {
    fn center_resize(&mut self, width: i32, height: i32) -> Result<(), ExecError> {
        use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

        if self.dry_run {
            println!("    [dry-run] center_resize {width}x{height}");
            return Ok(());
        }
        // SAFETY: GetForegroundWindow 无入参。
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.0.is_null() {
            return Err(ExecError::WindowNotFound("<foreground>".into()));
        }
        self.center_window(hwnd, width, height)
    }

    fn hold_modifier(&mut self, vk: u16) -> Result<(), ExecError> {
        if self.dry_run {
            println!("    [dry-run] hold_modifier vk=0x{vk:02X}");
            return Ok(());
        }
        if !self.allow_input {
            return Err(ExecError::Platform(
                "input injection disabled (set KF_ALLOW_INPUT=1 to enable)".into(),
            ));
        }

        // AHK `HoldDownModifierKey`（type6_send_keys.ahk:6-11）：
        //   send("{mod down}") -> keywait(当前热键) -> send("{mod up}")
        //
        // 🔴 2026-11-29 审计 T6-01：这里只发 KeyDown，抬起由钩子在该热键的
        //    WM_KEYUP 时调 `release_modifier`。此前没有那个函数，修饰键永久卡住。
        let ops = vec![InputOp::KeyDown(vk)];
        self.inject(&ops)?;
        // 记账：同一 vk 重复按只记一次（连发时 hold_modifier 可能被多次调用）
        if !self.held_modifiers.contains(&vk) {
            self.held_modifiers.push(vk);
        }
        Ok(())
    }

    fn release_modifier(&mut self, vk: u16) -> Result<(), ExecError> {
        // 只有真按下过才抬 —— 否则会给一个从未按下的修饰键发 KeyUp，
        // 那会让用户**正在按着**的同名修饰键被意外释放（例如用户手按 Shift 的同时
        // 某条动作收尾）。
        if !self.held_modifiers.contains(&vk) {
            return Ok(());
        }
        self.held_modifiers.retain(|&v| v != vk);
        if self.dry_run {
            println!("    [dry-run] release_modifier vk=0x{vk:02X}");
            return Ok(());
        }
        if !self.allow_input {
            return Err(ExecError::Platform(
                "input injection disabled (set KF_ALLOW_INPUT=1 to enable)".into(),
            ));
        }
        let ops = vec![InputOp::KeyUp(vk)];
        self.inject(&ops)
    }

    fn send_keys(&mut self, keys: &str) -> Result<(), ExecError> {
        if !self.allow_input {
            return Err(ExecError::Platform(
                "input injection disabled (set KF_ALLOW_INPUT=1 to enable)".into(),
            ));
        }
        let steps = parse_keys_to_send(keys).map_err(|e| ExecError::Platform(e.to_string()))?;
        for step in steps {
            match step {
                SendStep::Sleep(ms) => {
                    if !self.dry_run {
                        std::thread::sleep(Duration::from_millis(ms));
                    } else {
                        println!("    [dry-run] sleep {ms}ms");
                    }
                }
                SendStep::Send(ops) => self.inject(&ops)?,
            }
        }
        Ok(())
    }

    fn activate_window(&mut self, m: &WinMatch) -> Result<bool, ExecError> {
        if self.dry_run {
            println!("    [dry-run] activate_window {m:?}");
            return Ok(false);
        }
        use windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow;
        match find_window(m, false)? {
            Some(hwnd) => {
                // SAFETY: hwnd 来自 EnumWindows，仍在系统中。
                unsafe {
                    let _ = SetForegroundWindow(hwnd);
                }
                Ok(true)
            }
            None => Ok(false),
        }
    }

    fn run(&mut self, target: &str, args: Option<&str>) -> Result<(), ExecError> {
        use windows::core::PCWSTR;
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        // 与 `shell_execute_full` 同一口径：`ShellExecuteW` 的 `lpFile` 是
        // 路径本身而非命令行，带外层引号会被当成文件名的一部分。
        let target = kf_core::programpath::strip_outer_quotes(target);
        if self.dry_run {
            println!("    [dry-run] run target={target:?} args={args:?}");
            return Ok(());
        }

        let verb = to_wide("open");
        let t = to_wide(target);
        let a = args.map(to_wide);
        let a_ptr = a
            .as_ref()
            .map(|v| PCWSTR(v.as_ptr()))
            .unwrap_or(PCWSTR::null());

        // SAFETY: 两个字符串均以 NUL 结尾且在本调用期间存活；ShellExecuteW 不保留入参。
        let r = unsafe {
            ShellExecuteW(
                None,
                PCWSTR(verb.as_ptr()),
                PCWSTR(t.as_ptr()),
                a_ptr,
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        // HINSTANCE 截断为 isize：<= 32 为 SE_ERR_* 失败码
        if (r.0 as isize) <= 32 {
            return Err(ExecError::Platform(format!(
                "ShellExecuteW 失败: SE_ERR {}",
                r.0 as isize
            )));
        }
        Ok(())
    }

    fn process_exists(&mut self, name: &str) -> bool {
        process_exists_by_name(name)
    }

    fn insert_space_zh_en(&mut self) -> Result<(), ExecError> {
        let sel = self.get_selection()?;
        if sel.is_empty() {
            // AHK 里 GetSelectedText 返回空就直接返回，不提示
            return Ok(());
        }
        let fixed = kf_core::selection::insert_space_between_zh_and_en(&sel.content);
        if fixed == sel.content {
            // 没有需要补的地方：不写回，避免无谓地覆盖剪贴板
            return Ok(());
        }
        // AHK: A_Clipboard := text; Send("{LShift down}{Insert down}{Insert up}{LShift up}")
        // 即 Shift+Insert = 粘贴。用 Ctrl+V 语义相同但会绕过部分终端的
        // 粘贴处理，所以沿用 Shift+Insert。
        // 写失败时仍继续粘贴：此时剪贴板是 `get_selection` 采到的原文，
        // 粘出来的只是「没补空格」，比中止整条动作更可接受。
        let _ = write_clipboard_text(&fixed);
        self.inject(&[
            InputOp::KeyDown(0xA0),
            InputOp::KeyDown(0x2D),
            InputOp::KeyUp(0x2D),
            InputOp::KeyUp(0xA0),
        ])
    }

    /// 启动连续复制收集器（原 `bin/CollectText.ahk`）。
    ///
    /// # 为什么启动自己而不是内联跑窗口
    ///
    /// 收集器是**常驻窗口**（用户按 Esc 才退出），而 `Executor` 的调用发生在
    /// 引擎主循环里。内联跑窗口会阻塞主循环 —— 键盘钩子收不到消息，
    /// 整个 KeyFlux 哑掉。
    ///
    /// 原实现也是独立进程（`AutoHotkey64.exe bin\CollectText.ahk`），
    /// 这里保持同样形态：启动 `本 exe --collect-text`，立即返回。
    ///
    /// # 为什么用 `current_exe`
    ///
    /// 部署后引擎可能从任意路径启动（计划任务、调试、生产树）。
    /// 用 `current_exe()` 拿到**自己**的绝对路径，避免猜「部署树在哪」。
    fn collect_text(&mut self) -> Result<(), ExecError> {
        if self.dry_run {
            return Ok(());
        }
        let exe = std::env::current_exe()
            .map_err(|e| ExecError::Platform(format!("取自身路径失败: {e}")))?;
        // SAFETY: 只启动进程，不传危险参数。
        let mut cmd = std::process::Command::new(&exe);
        cmd.arg("--collect-text");
        cmd.spawn()
            .map(|_| ())
            .map_err(|e| ExecError::Platform(format!("启动收集器失败: {e}")))
    }

    /// 对齐代码注释（原 `bin/AlignComment.ahk` 的 Rust 原生实现）。
    ///
    /// # 与原实现的对应关系
    ///
    /// | AHK | 这里 |
    /// |---|---|
    /// | `GetSelectedText()`（备份→清空→`^c`→等 0.4s→读回→还原） | [`Self::get_selection`] |
    /// | `RTrim(text, "`r`n")` | 同样只去尾部换行，保留内部缩进 |
    /// | `URIEncode(text)` | [`uri_encode_utf8`] |
    /// | `Run("msedge.exe --app=...")` | `shell_execute` 传完整 URL |
    ///
    /// # 为什么没选中就静默返回
    ///
    /// AHK 弹了一个 Tip 提示「no items selected」后返回。
    /// Rust 侧没有轻量的 Tip 通道（`tipwin` 要建窗口），
    /// 而「没选中东西」是**正常操作**不是故障 —— 返回 `Ok` 比报错更合适，
    /// 否则用户会看到一条「执行失败」的日志，其实什么也没坏。
    fn align_comment(&mut self) -> Result<(), ExecError> {
        let sel = self.get_selection()?;
        // 只去尾部换行：代码注释的对齐依赖前导缩进，不能 trim 掉。
        let text = sel.content.trim_end_matches(['\r', '\n']).to_string();
        if text.is_empty() {
            return Ok(());
        }
        let encoded = uri_encode_utf8(&text);
        // 与 AHK 一致：页面在 `bin/html/AlignText.html`，相对脚本目录。
        // 这里用引擎工作目录（部署树根）拼，得到同样的 `<root>\bin\html\...`。
        let page = "bin\\html\\AlignText.html";
        let url = format!("file:///{page}?text={encoded}");
        if self.dry_run {
            return Ok(());
        }
        // AHK 用 `msedge.exe --app=`，走应用窗口而不是标签页。
        self.run("msedge.exe", Some(&format!("--app={url}")))
    }

    fn move_to_caret(&mut self) -> Result<(), ExecError> {
        self.move_to_caret_impl()
    }

    fn activate_or_run(
        &mut self,
        a: kf_core::runpolicy::ActivateOrRunArgs<'_>,
    ) -> Result<kf_core::runpolicy::RunDecision, ExecError> {
        // 这里只是把 Executor 的调用转给策略层；真正的 5 层分支在
        // kf_core::runpolicy::activate_or_run，已由 16 条单测覆盖。
        let mut env = super::runenv::RealRunEnv::new(self.dry_run);

        // 🔴 先留住匹配条件与后台标志 —— `a` 会被下面 consume。
        let win_match = a.win_match.clone();
        let run_in_background = a.run_in_background;

        // 参数已是打包好的结构体，原样下传。
        let decision =
            kf_core::runpolicy::activate_or_run(&mut env, a).map_err(ExecError::Platform)?;

        // ── 新启动的程序补一次「强制前台」
        //
        // # 🔴 为什么 runpolicy 覆盖不到
        //
        // 策略层的 `activate_by_match` 只在**窗口已存在**时才激活。
        // 新启动的进程要几十到几百毫秒才建窗口，策略层拿到 `Ran`
        // 就返回了 —— 之后的窗口出现在后台还是前台，全看系统心情。
        //
        // 实测症状（2026-11-30）：命令框输入 `fe`，资源管理器**有时**在后台打开。
        //
        // # 🔴 这段只对 `Ran` 生效 —— 不改变「先激活已有窗口」的设计
        //
        // `runpolicy::activate_or_run` 的分支顺序（runpolicy.rs:176-234）：
        //
        //   1. 有窗口条件 → `activate_by_match` → `ActivatedByTitle`（**先激活已有**）
        //   1b. 隐藏窗口 → `ActivatedByTitle`
        //   2. 进程还在 → 按进程/等待/托盘 → 各种 `Activated*`
        //   3. 程序没在运行 → **`Ran`** ← 只有这里会走到下面
        //
        // 所以「已开着资源管理器时 `fe` 激活旧窗口」这条**故意设计**
        // （AHK `ActivateOrRun` 第 2 层的语义）完全不受影响：
        // 那种情况在第 1 层就返回了，根本到不了这里。
        //
        // 反过来，能到 `Ran` 就说明**当前没有任何匹配窗口**，
        // 此时 `wait_and_foreground` 找到的第一个必然是新窗口，
        // 不存在「激活错窗口」的可能。
        //
        // # 为什么跳过 run_in_background
        //
        // 配置明确要求「后台运行」时，抢前台是**违背用户意图**的
        // （AHK 的 `runInBackground` 就是不让焦点、不显示窗口）。
        if matches!(decision, kf_core::runpolicy::RunDecision::Ran)
            && !run_in_background
            && !win_match.is_empty()
        {
            // 只激活，不重复启动（程序已由策略层启动了）。
            wait_and_foreground(&win_match, 1500);
        }
        Ok(decision)
    }

    fn window_action(&mut self, action: WindowActionId) -> Result<(), ExecError> {
        if self.dry_run {
            println!("    [dry-run] window_action {action:?}");
            return Ok(());
        }
        if !action.is_implemented() {
            return Err(ExecError::NotImplemented("window_action (not ported yet)"));
        }

        // 🔴 4 个动作靠**发送系统热键**实现（AHK 也是这么做的，
        //    见 type3_window.ahk:199-213）。它们不需要活动窗口，
        //    而且虚拟桌面切换没有公开 API，发热键是唯一稳定做法。
        if action.sends_system_hotkey() {
            let seq = action
                .hotkey_sequence()
                .ok_or(ExecError::NotImplemented("hotkey_sequence"))?;
            let r = self.send_keys(seq);
            // 🔴 HK-02（2026-11-29 审计）：TaskSwitch 发完热键后必须启动
            //    「任务视图跟随」—— 等视图出现、再等它消失、然后解锁。
            //
            //    只发 `^!{tab}` 不跟踪的后果比「什么都不做」更怪：
            //    任务视图确实弹出来了，但模式没切、也没解锁，用户接着按
            //    `d`/`s` 走的是普通热键而不是方向键。
            //
            //    置标志而不是在这里起线程：解锁要改 `ModeRegistry`，
            //    而它由主循环独占。
            if action == WindowActionId::TaskSwitch && r.is_ok() {
                TASKSWITCH_PENDING.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            return r;
        }

        use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, ShowWindow};

        // SAFETY: GetForegroundWindow 无入参；返回空句柄时下面显式报错。
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.0.is_null() {
            return Err(ExecError::WindowNotFound("<foreground>".into()));
        }

        // 🔴 HK-13（2026-11-29 审计）：6 个动作在桌面窗口上**静默返回**。
        //
        // # 对应 AHK `type3_window.ahk` 的 `if NotActiveWin() { return }`
        //
        // | 行 | 函数 |
        // |---|---|
        // | 23, 47 | `SmartCloseWindow` |
        // | 83 | `MaximizeWindow` |
        // | 98 | `MinimizeWindow`（另有 Rainmeter 特判，见下） |
        // | 122 | `CloseWindowProcesses` |
        // | 183 | `CloseSameClassWindows` |
        // | 225 | `MoveWindowToNextMonitor` |
        //
        // # 为什么必须跳过
        //
        // 桌面不是可操作的窗口。对 `Progman` 调 `ShowWindow(SW_MINIMIZE)`
        // 会打乱桌面图标布局，且用户无法用同样的热键恢复。
        // AHK 的做法就是什么都不做 —— 这里保持一致。
        //
        // # 为什么用白名单而不是「全部动作」
        //
        // AHK 只在上面 6 个函数里加了判定。其余动作（`Center*`、
        // `ToggleTopMost`、`BindWindow` 等）在 AHK 里**没有**判定，
        // 在桌面上按了会照常执行（`ToggleTopMost` 对桌面无害，
        // `BindWindow` 绑桌面是用户自己的选择）。全量加判定会改变
        // 这些动作的现有行为 —— 那是「少做」，同样偏离原义。
        if needs_desktop_guard(action) && desktop_or_no_active_window(hwnd) {
            return Ok(());
        }

        match action {
            WindowActionId::Minimize => {
                use windows::Win32::UI::WindowsAndMessaging::SW_MINIMIZE;
                // 🔴 HK-12（2026-11-29 审计）：Rainmeter 窗口不最小化。
                //
                // AHK `type3_window.ahk:97-102`：
                // ```ahk
                // MinimizeWindow() {
                //   if (NotActiveWin() || WinGetProcessName("A") == "Rainmeter.exe")
                //     return
                //   WinMinimize("A")
                // }
                // ```
                //
                // 原因：Rainmeter 是桌面小部件宿主，它的窗口本身不该被最小化
                // （最小化后桌面部件会消失，用户得去任务栏恢复，体验很差）。
                //
                // 返回值用 `Ok(())` 而不是错误：这是**有意的跳过**，不是失败。
                // 返回错误会让上层写一条「最小化失败」日志，误导排查。
                if process_exe_name(hwnd).eq_ignore_ascii_case("Rainmeter.exe") {
                    return Ok(());
                }
                // SAFETY: hwnd 来自 GetForegroundWindow，已校验非空。
                unsafe {
                    let _ = ShowWindow(hwnd, SW_MINIMIZE);
                }
                Ok(())
            }
            WindowActionId::Maximize => {
                use windows::Win32::UI::WindowsAndMessaging::{
                    GetWindowPlacement, SW_MAXIMIZE, SW_RESTORE, WINDOWPLACEMENT,
                };
                // 🔴 HK-32（2026-11-29 审计）：`MaximizeWindow` 是 **toggle**，不是单向最大化。
                //
                // AHK `type3_window.ahk:82-92`：
                //
                // ```ahk
                // if WindowMaxOrMin() {
                //   WinRestore("A")
                // } else {
                //   WinMaximize("A")
                // }
                // ```
                //
                // `WindowMaxOrMin()` 是 `WinGetMinMax()`（`WindowUtils.ahk:222-224`），
                // 返回 1=最大化 / -1=最小化 / 0=普通，**非零即还原**。
                //
                // 旧实现无条件 `SW_MAXIMIZE`：用户再按一次想还原，窗口纹丝不动。
                // 这是「同一个键按两次应该回到原状」的直觉被破坏。
                //
                // 用 `GetWindowPlacement` 而不是 `IsZoomed`：
                // 前者同时给出 `showCmd`，能区分「最大化」与「最小化」两种非零态，
                // 与 AHK 的 `WinGetMinMax` 三态语义一一对应。
                let mut wp = WINDOWPLACEMENT {
                    length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                    ..Default::default()
                };
                // SAFETY: hwnd 来自 GetForegroundWindow，已校验非空；wp 已设 length。
                let ok = unsafe { GetWindowPlacement(hwnd, &mut wp).is_ok() };
                if !ok {
                    // 取不到状态时退回「最大化」—— 与旧行为一致，不会更糟。
                    unsafe {
                        let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                    }
                    return Ok(());
                }
                // showCmd: 1 = SW_SHOWNORMAL(普通)，2 = SW_SHOWMINIMIZED，3 = SW_SHOWMAXIMIZED
                let maximized = wp.showCmd == 3;
                // SAFETY: 同上。
                unsafe {
                    let _ = ShowWindow(hwnd, if maximized { SW_RESTORE } else { SW_MAXIMIZE });
                }
                Ok(())
            }
            WindowActionId::Center1200x800 => self.center_window(hwnd, 1200, 800),
            WindowActionId::Center1370x930 => self.center_window(hwnd, 1370, 930),
            WindowActionId::ToggleTopMost => {
                // 🔴 只切置顶，**不动**最大化/还原状态。
                // 早期版本这里误调了 ShowWindow(SW_RESTORE)，会把用户最大化的
                // 窗口打回原尺寸 —— AHK 的 ToggleWindowTopMost 不做这件事。
                self.toggle_topmost(hwnd)
            }
            WindowActionId::MakeDraggable => self.make_draggable(hwnd),
            WindowActionId::LoopRelatedWindows => self.loop_related_windows(hwnd),
            WindowActionId::SmartClose => self.smart_close(hwnd),
            WindowActionId::CloseProcesses => self.close_window_processes(hwnd),
            WindowActionId::CloseSameClass => self.close_same_class(hwnd),
            WindowActionId::BindWindow => {
                // 对应 AHK `type3_window.ahk:141-186` 的 `BindWindow`。
                //
                // 语义（与原实现一致）：
                //   短按（< 600ms） → 把当前窗口绑到本热键，然后抑制 2 秒
                //   长按（≥ 600ms） → 使用已有绑定：已激活则最小化，否则激活
                //   无绑定时长按    → 提示「请长按绑定窗口」
                //
                // 🔴 抑制窗口只作用于**短按**分支。原实现的 `KeyWait(waitkey, "T2")`
                //    在短按分支 return 之前，长按分支不经过它 —— 因为「使用绑定」
                //    不是持续动作，抑制它反而会让连按失效。
                let key_id = self.bind_key_id().to_string();
                let intent = kf_core::windowbind::intent_for(self.current_hold_ms);

                if intent == kf_core::windowbind::BindIntent::Use {
                    return self.use_window_binding(&key_id);
                }

                // ── 短按：绑定当前窗口
                //
                // 抑制窗口：长按会持续产生动作，不挡住会每 600ms 重绑一次。
                // 对应 AHK 的 `KeyWait(waitkey, "T2")`。
                if let Some(until) = self.bind_guard_until {
                    if std::time::Instant::now() < until {
                        return Ok(());
                    }
                }

                use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
                // SAFETY: GetForegroundWindow 无参数、无副作用。
                let fg = unsafe { GetForegroundWindow() };
                if fg.0.is_null() {
                    return Err(ExecError::Platform("取不到前台窗口".into()));
                }

                if self.dry_run {
                    println!("    [dry-run] bind_window hwnd={:?}", fg.0);
                    return Ok(());
                }

                let mut buf = [0u16; 512];
                // SAFETY: buf 足够大；返回值为写入的字符数（不含 NUL）。
                let n = unsafe {
                    windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(fg, &mut buf)
                };
                let title = String::from_utf16_lossy(&buf[..n.max(0) as usize]);

                self.bind.bind(&key_id, fg.0 as isize, &title);
                self.bind_guard_until = Some(
                    std::time::Instant::now()
                        + std::time::Duration::from_millis(BIND_REPEAT_GUARD_MS),
                );
                println!("    · 已绑定窗口 [{title}]");
                Ok(())
            }
            // 这五个在上面的 `sends_system_hotkey()` 分支已经 return 了，
            // 走不到这里。显式列出来而不是用 `_ =>`：
            // `_ =>` 会把将来新增但忘记实现的动作一起吞掉。
            WindowActionId::GoToLastWindow
            | WindowActionId::TaskSwitch
            | WindowActionId::PrevDesktop
            | WindowActionId::NextDesktop
            | WindowActionId::MoveToNextMonitor => {
                unreachable!("{action:?} 由 sends_system_hotkey 分支提前返回")
            }
        }
    }

    fn mouse_action(&mut self, action: MouseAction) -> Result<(), ExecError> {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
            MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
            MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEINPUT,
        };

        if self.dry_run {
            println!("    [dry-run] mouse_action {action:?}");
            return Ok(());
        }
        // 🔴 与 send_keys 同一道门禁。早期版本这里漏了检查 ——
        //    实测 KF_ALLOW_INPUT 未设、dry_run=0 时鼠标真的被移动了 110px。
        //    键鼠都是「向系统注入输入」，必须共用同一个开关。
        if !self.allow_input {
            return Err(ExecError::Platform(
                "input injection disabled (set KF_ALLOW_INPUT=1 to enable)".into(),
            ));
        }

        // 单次移动像素。
        //
        // 🔴 HK-03（2026-11-29 审计）：这里曾经硬编码 `MouseSpeed::FAST`，
        //    导致「慢速精细档」完全失效 —— 用户按 CapsLock+i 每次跳 110px，
        //    无法微调。生产配置 `options.mouse` 实测 fast=110/70、slow=10/13，
        //    差 10 倍。
        //
        // 现在由 `self.mouse_speed` 决定（由动作 id 的 `#slow` 后缀驱动，
        // 见 `run_action_by_id`）。
        let step = self.mouse_speed.single_px;

        // MoveToCaret 不走「位移」路径：它要读插入符位置再 SetCursorPos。
        if matches!(action, MouseAction::MoveToCaret) {
            return self.move_to_caret_impl();
        }

        let (flags, data) = match action {
            MouseAction::MoveUp => (MOUSEEVENTF_MOVE, -step),
            MouseAction::MoveDown => (MOUSEEVENTF_MOVE, step),
            MouseAction::MoveLeft => (MOUSEEVENTF_MOVE, -step),
            MouseAction::MoveRight => (MOUSEEVENTF_MOVE, step),
            // WHEEL_DELTA = 120 是「一个刻度」；onceLineCount 是「发几个刻度」
            MouseAction::ScrollUp => (MOUSEEVENTF_WHEEL, 120),
            MouseAction::ScrollDown => (MOUSEEVENTF_WHEEL, -120),
            MouseAction::ScrollRight => (MOUSEEVENTF_HWHEEL, 120),
            MouseAction::ScrollLeft => (MOUSEEVENTF_HWHEEL, -120),
            MouseAction::LeftClick => (MOUSEEVENTF_LEFTDOWN, 0),
            MouseAction::RightClick => (MOUSEEVENTF_RIGHTDOWN, 0),
            MouseAction::MiddleClick => (MOUSEEVENTF_MIDDLEDOWN, 0),
            MouseAction::LeftButtonDown => (MOUSEEVENTF_LEFTDOWN, 0),
            // 已在函数开头提前 return，这里不可达；写出来只为让 match 穷尽
            MouseAction::MoveToCaret => unreachable!("MoveToCaret 已提前处理"),
        };

        let is_move = matches!(
            action,
            MouseAction::MoveUp
                | MouseAction::MoveDown
                | MouseAction::MoveLeft
                | MouseAction::MoveRight
        );
        let (dx, dy, mdata) = if is_move {
            let (x, y) = match action {
                MouseAction::MoveUp => (0, -step),
                MouseAction::MoveDown => (0, step),
                MouseAction::MoveLeft => (-step, 0),
                _ => (step, 0),
            };
            (x, y, 0u32)
        } else {
            (0, 0, data as u32)
        };

        // 🔴 T4-07：移动类动作后要显示跟随提示窗（AHK `KeymapManager.ahk:504,511`）。
        //
        // # 为什么只置标志，不直接显示
        //
        // `WinTipRenderer` 内含 `HWND`（裸指针），不是 `Sync`：
        // 它只能活在一个线程里，而执行器是 `&mut self` 借出去用的，
        // 拿不到主循环里的渲染器。
        //
        // 所以执行器只记录「刚才移动过」，由主循环在动作返回后调
        // `mousetip::MouseTip::show`。多一次跳转，换来的是渲染器
        // 始终只有一个持有者 —— 不会出现两个渲染器抢同一个窗口。
        if is_move {
            super::mousetip::request_show();
        }

        let mut inputs = Vec::new();
        // 滚动类：AHK 的 `MouseClick(..., onceLineCount)` 发的是「几个刻度」
        let repeats = if matches!(
            action,
            MouseAction::ScrollUp
                | MouseAction::ScrollDown
                | MouseAction::ScrollLeft
                | MouseAction::ScrollRight
        ) {
            self.scroll_lines.max(1)
        } else {
            1
        };
        for _ in 0..repeats {
            inputs.push(INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx,
                        dy,
                        mouseData: mdata,
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            });
        }

        // 单击类补一个抬起事件（AHK 的 LButton() 是 click 不是 down）
        let up_flag = match action {
            MouseAction::LeftClick => Some(MOUSEEVENTF_LEFTUP),
            MouseAction::RightClick => Some(MOUSEEVENTF_RIGHTUP),
            MouseAction::MiddleClick => Some(MOUSEEVENTF_MIDDLEUP),
            _ => None,
        };
        if let Some(f) = up_flag {
            inputs.push(INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: 0,
                        dwFlags: f,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            });
        }

        let _guard = InjectGuard::enter();
        // SAFETY: inputs 是有效切片；cbSize 为 INPUT 实际大小。
        let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
        if sent as usize != inputs.len() {
            return Err(ExecError::Platform(format!(
                "SendInput(mouse) 只发送 {sent}/{}",
                inputs.len()
            )));
        }
        Ok(())
    }

    fn system_action(&mut self, action: kf_core::sysaction::SystemAction) -> Result<(), ExecError> {
        use windows::Win32::System::Shutdown::LockWorkStation;

        if self.dry_run {
            println!("    [dry-run] system_action {action:?}");
            return Ok(());
        }
        if !action.is_implemented() {
            return Err(ExecError::NotImplemented("system_action (not ported yet)"));
        }
        use kf_core::sysaction::SystemAction as A;
        match action {
            A::LockScreen => {
                // AHK 先 Sleep 300 再锁屏（`type2_system.ahk:10-11`），
                // 否则刚按下热键的那一下可能被锁屏界面吞掉。
                std::thread::sleep(std::time::Duration::from_millis(300));
                // SAFETY: LockWorkStation 无入参。
                unsafe { LockWorkStation() }
                    .map_err(|e| ExecError::Platform(format!("LockWorkStation: {e}")))
            }
            A::Sleep => suspend_system(),
            A::Shutdown => {
                // AHK 用的是 `Run("SlideToShutDown.exe")`（滑动关机），
                // 不是直接关机 —— 因为它更符合触屏/防误触的预期。
                // 这里沿用同一行为，用系统自带的 SlideToShutDown.exe。
                let windir = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
                shell_execute(&format!("{windir}\\System32\\SlideToShutDown.exe"), None)
                    .map_err(ExecError::Platform)
            }
            A::Reboot => {
                // AHK 的 `Shutdown(2)` = 重启（不带强制）。
                use windows::Win32::System::Shutdown::EWX_REBOOT;
                exit_windows(EWX_REBOOT)
            }
            A::RestartExplorer => restart_explorer(),
            A::CopySelectedAsPlainText => self.copy_selected_as_plain_text(),
            A::ShowActiveProcessInFolder => show_active_process_in_folder(),
            A::BrightnessControl => {
                // 🔴 HK-22（2026-11-29 审计）：这里曾经**只列举不调节**。
                //
                // 原实现的后果：用户绑了这个动作、按下去，屏幕上什么都不变，
                // 也没有报错 —— 看起来像程序坏了。
                //
                // # 与 AHK 的关系（读代码时容易误判，记清楚）
                //
                // AHK `type2_system.ahk:45-47` 是
                // `Run("KeyFlux.exe /script bin\ChangeBrightness.ahk")`，
                // 但那个脚本**已经在 336ab79 里被删除**（「actions are now builtin」），
                // 所以 AHK 侧这条路现在也是坏的 —— 不是「Rust 缺了 AHK 有的功能」，
                // 而是「两边都坏，Rust 应当做得更好」。
                //
                // # 为什么默认是「加一格」
                //
                // AHK 那个 440px 面板上有 e/f/d/s 四个键分别加 10/加 5/减 10/减 5
                // （`kf-core/src/brightness.rs` 的 STEP_COARSE/STEP_FINE 注释）。
                // 热键动作本身**不带方向参数**，所以要选一个确定的行为。
                // 选「加」的理由：加错了用户能看见屏幕变亮，减到 0 会黑屏更难恢复。
                //
                // 🔴 T2-02（2026-11-29 审计）：改成**拉起亮度面板**，与 AHK 对齐。
                //
                // # 为什么不再「加一格」
                //
                // HK-22 的「加一格」是为了让动作**不静默失败**（比只打印日志好）。
                // 但那仍是**偏离 AHK** 的行为：AHK 打开的是一个可拖动的面板，
                // 用户想调多少就调多少；「加一格」每次只能 +10，减方向还得另配热键。
                //
                // 面板落地后，这里回到 AHK 的原语义。
                //
                // # 先探测再开面板
                //
                // 没有可用后端时开一个拖了没反应的面板，比直接报错更糟 ——
                // 用户会以为是自己拖得不对。所以先 `detect()`，失败就报错。
                super::brightness::detect()
                    .map_err(|e| ExecError::Platform(format!("亮度探测失败: {e}")))?;
                super::brightnesspanel::toggle();
                Ok(())
            }
            A::MuteActiveApp => {
                // 对应 type2_system.ahk:60-67：静音**当前前台进程**的会话，
                // 不是静音整台机器。见 kf-engine/src/audio.rs。
                let pid = super::audio::foreground_pid()
                    .ok_or(ExecError::Platform("取不到前台进程".into()))?;
                match super::audio::toggle_mute_for_pid(pid) {
                    Ok(true) => {
                        println!("    已静音 (pid {pid})");
                        Ok(())
                    }
                    Ok(false) => {
                        println!("    已取消静音 (pid {pid})");
                        Ok(())
                    }
                    Err(e) => Err(ExecError::Platform(e)),
                }
            }
            A::SoundControl => {
                // 🔴 T2-01：拉起自建音量面板（`super::volumepanel`）。
                //
                // AHK 是 `ActivateOrRun(, "bin\SoundControl.exe")` —— 一个 623 KB
                // 的预编译 .NET GUI，无源码。改成自建的理由见 `kf_core::sysaction`
                // 的模块文档：「AHK 退场」要求不依赖无源码的二进制。
                //
                // # 切换语义
                //
                // 面板已开时再按热键就关掉。面板是 `WS_EX_NOACTIVATE`，
                // 拿不到键盘焦点，用户没法用 Esc 或 Alt+F4 关它 ——
                // 热键必须是唯一的关闭途径。
                super::volumepanel::toggle();
                Ok(())
            }
        }
    }

    fn keyflux(&mut self, action: kf_core::sysaction::KeyfluxAction) -> Result<(), ExecError> {
        if self.dry_run {
            println!("    [dry-run] keyflux {action:?}");
            return Ok(());
        }
        if !action.is_implemented() {
            return Err(ExecError::NotImplemented("keyflux (needs engine state)"));
        }
        use kf_core::enginehost::EngineHost;
        use kf_core::sysaction::KeyfluxAction as K;
        // 需要引擎状态的动作走 EngineHost；纯 Win32 的留在这里。
        let mut host = super::hosts::RealEngineHost;
        match action {
            K::ToggleSuspend => {
                host.toggle_suspend();
                Ok(())
            }
            K::Reload => {
                host.reload();
                Ok(())
            }
            K::Exit => {
                host.exit();
                // 🔴 不在这里 std::process::exit：动作在独立线程里跑，
                //    直接退出会跳过队列里剩下的动作。让主循环看到标志后正常收尾。
                super::hosts::REQUEST_EXIT.store(true, std::sync::atomic::Ordering::SeqCst);
                Ok(())
            }
            K::OpenSettings => host.open_settings().map_err(ExecError::Platform),
            // 缩写会话：只置标志，由主循环动命令框（理由见 ABBR_OPEN_REQUESTED）。
            //
            // 两个动作语义相同 —— AHK 里 EnterSemicolonAbbr / EnterCapslockAbbr
            // 都是「进入命令框输入模式」，只是引导键不同（`;` vs CapsLock）。
            // Rust 版用同一个会话，scope 由主循环的 InputSession 决定。
            // 缩写会话：只置标志，由主循环动命令框（理由见 ABBR_OPEN_REQUESTED）。
            //
            // 🔴 两个入口的**作用域不同**：CapsLock 用 capslock 表，分号用 semicolon 表。
            //    早先合并成同一分支、作用域硬编码 capslock，导致分号模式的 18 条缩写
            //    永远查不到（用户按 `;` 输入 dq 毫无反应）。
            K::EnterCapslockAbbr => {
                super::abbrbox::ABBR.request_open(super::abbrbox::SCOPE_CAPSLOCK);
                Ok(())
            }
            K::EnterSemicolonAbbr => {
                super::abbrbox::ABBR.request_open(super::abbrbox::SCOPE_SEMICOLON);
                Ok(())
            }
            K::ToggleLock => {
                host.toggle_lock();
                Ok(())
            }
            // ToggleCapslock 不依赖引擎状态：直接切 CapsLock 键
            K::ToggleCapslock => {
                use windows::Win32::UI::Input::KeyboardAndMouse::{
                    GetKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
                    KEYEVENTF_KEYUP, VIRTUAL_KEY,
                };
                if !self.allow_input {
                    return Err(ExecError::Platform(
                        "input injection disabled (set KF_ALLOW_INPUT=1 to enable)".into(),
                    ));
                }

                // 读「此刻 Alt 是否按着」，交给纯函数决定序列。
                //
                // 这里用 `GetKeyState` 而非 `is_key_down` 位图：本函数跑在**主循环
                // 线程**（`arx` 由主循环消费，见 `main.rs` 的动作队列），不是钩子
                // 线程，`GetKeyState` 可用。同文件的 `release_lctrl_if_down`
                // 也在主循环用同样的调用，有先例。
                //
                // 高位（符号位）置位 = 当前按下。
                // SAFETY: GetKeyState 无入参风险。
                let alt_down = unsafe { GetKeyState(VK_MENU) } < 0;

                let inputs: Vec<INPUT> = capslock_plan(alt_down)
                    .into_iter()
                    .map(|(vk, down)| INPUT {
                        r#type: INPUT_KEYBOARD,
                        Anonymous: INPUT_0 {
                            ki: KEYBDINPUT {
                                wVk: VIRTUAL_KEY(vk),
                                wScan: 0,
                                dwFlags: if down {
                                    Default::default()
                                } else {
                                    KEYEVENTF_KEYUP
                                },
                                time: 0,
                                dwExtraInfo: 0,
                            },
                        },
                    })
                    .collect();

                let _guard = InjectGuard::enter();
                // SAFETY: inputs 是有效切片。
                let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
                if sent as usize != inputs.len() {
                    return Err(ExecError::Platform(format!(
                        "SendInput(capslock) 只发送 {sent}/{}",
                        inputs.len()
                    )));
                }
                Ok(())
            } // 8 个动作已全部覆盖，无需兜底分支。
              // 加动作时编译器会在此报 non-exhaustive，而不是静默落进 `_ =>`。
        }
    }
}

/// 指定 exe 名是否在运行（大小写不敏感）。
///
/// 独立函数而非 trait 方法：启动期的冲突检查（`--intercept` vs KeyFlux）
/// 在构造 `WinExecutor` 之前就要用，不能依赖实例。
pub fn process_exists_by_name(name: &str) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    // SAFETY: 快照句柄在所有返回路径上关闭；PROCESSENTRY32W 的 dwSize 必须先填。
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return false;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut ok = Process32FirstW(snap, &mut entry).is_ok();
        let target = name.to_lowercase();
        while ok {
            let end = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let exe = String::from_utf16_lossy(&entry.szExeFile[..end]).to_lowercase();
            if exe == target {
                let _ = CloseHandle(snap);
                return true;
            }
            ok = Process32NextW(snap, &mut entry).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    false
}

/// 按标题找窗口。
///
/// 只找**可见**的顶层窗口，且标题**完全相等** —— 用 `Contains` 会把
/// 「无标题 - 记事本」和「x.txt - 记事本」混起来。
///
/// 按标题查找时的上下文（`EnumWindows` 的 `lparam`）。
///
/// 提到模块级是因为 `find_window_by_title` 和它的回调都要用 ——
/// 在两处各定义一次会变成两个不同的类型，指针转换就是未定义行为。
struct TitleSearchCtx<'a> {
    title: &'a str,
    found: Option<windows::Win32::Foundation::HWND>,
}

/// 找不到返回 `None`。
fn find_window_by_title(title: &str) -> Option<windows::Win32::Foundation::HWND> {
    use windows::Win32::Foundation::LPARAM;
    use windows::Win32::UI::WindowsAndMessaging::EnumWindows;

    if title.is_empty() {
        return None;
    }

    let mut ctx = TitleSearchCtx { title, found: None };
    let ptr = &mut ctx as *mut TitleSearchCtx;

    // SAFETY: ptr 指向本栈帧的 ctx，EnumWindows 同步执行，回调期间 ctx 独占。
    unsafe {
        let _ = EnumWindows(Some(enum_title_proc), LPARAM(ptr as isize));
    }
    ctx.found
}

unsafe extern "system" fn enum_title_proc(
    hwnd: windows::Win32::Foundation::HWND,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::core::BOOL {
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowTextW, IsWindowVisible};

    let ctx = &mut *(lparam.0 as *mut TitleSearchCtx);

    if !IsWindowVisible(hwnd).as_bool() {
        return windows::core::BOOL(1);
    }
    let mut buf = [0u16; 512];
    let n = GetWindowTextW(hwnd, &mut buf);
    if n <= 0 {
        return windows::core::BOOL(1);
    }
    let t = String::from_utf16_lossy(&buf[..n as usize]);
    if t == ctx.title {
        ctx.found = Some(hwnd);
        return windows::core::BOOL(0); // 找到即停止
    }
    windows::core::BOOL(1)
}
/// 补发一次按键（Down + Up 成对）。
///
/// # 🔴 用 `keybd_event` 而不是 `SendInput`（对齐 AHK 的 `SendMode "Event"`）
///
/// `KeyFlux.ahk:39`：
/// ```text
/// SendMode "Event"  ; 执行 SendInput 的期间会短暂卸载 Hook，这时候松开引导键
///                    ; 会丢失 up 事件，所以 Event 模式更适合 KeyFlux
/// ```
///
/// `SendInput` 把整批 INPUT 交给系统并**等待**输入队列处理完；
/// `keybd_event` 只把一条事件异步入队、立即返回。补发走的是「按了就该立刻出字」
/// 的路径，任何多余等待都会变成用户可感知的打字延迟。
///
/// 调用方仍必须在**非钩子线程**上调它 —— 见 `main.rs` 的 `REPLAY` 队列。
pub(crate) fn tap_vk(vk: u16) -> Result<(), ExecError> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        keybd_event, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    };

    let _guard = InjectGuard::enter();
    // SAFETY: keybd_event 无指针参数；vk 来自配置/热键表，是合法虚拟键码。
    unsafe {
        keybd_event(vk as u8, 0, KEYBD_EVENT_FLAGS(0), 0);
        keybd_event(vk as u8, 0, KEYEVENTF_KEYUP, 0);
    }
    // 🔴 必须在 `keybd_event` **之后**记录：它异步入队就返回，钩子回调稍后才到。
    //    而 `_guard` 在本函数返回时 Drop、计数归零 —— 那时注入的键可能还没到钩子。
    //    单靠 `is_injecting()` 拦不住，见 `note_injected` 的文档。
    kf_core::inject::note_injected(vk);
    Ok(())
}

/// `VK_LCONTROL` —— 左 Ctrl 的虚拟键码。
///
/// AHK 的 `Send("{LCtrl Up}")` 对应的就是这个键。
pub(crate) const VK_LCONTROL: u16 = 0xA2;

/// `VK_CAPITAL` —— CapsLock 键。
const VK_CAPITAL: u16 = 0x14;

/// `VK_LMENU` —— 左 Alt。
const VK_LMENU: u16 = 0xA4;

/// `VK_MENU` —— 通用 Alt（`GetKeyState` 用它查「Alt 是否按着」）。
const VK_MENU: i32 = 0x12;

/// 「切换 CapsLock 大小写」要发送的按键序列（纯逻辑，不碰 Win32）。
///
/// # 为什么抽成独立函数
///
/// 原先这段序列构造写在 `keyflux()` 的 `K::ToggleCapslock` 分支里，
/// 测试只能**grep 源码字符串**来断言 —— 那验证的是「代码长什么样」，
/// 不是「行为是什么」：改个变量名会误报，注释里出现同字面量也会误报
/// （实测踩过），而逻辑真错了只要字符串还在就**漏报**。
///
/// 抽出来后测试直接断言返回的序列，与写法无关。
///
/// # 参数
///
/// `alt_down` —— 调用方传入「此刻 Alt 是否按着」（由 `GetKeyState` 读，
/// 本函数不自己读，才能被测）。
///
/// # 返回
///
/// `(虚拟键码, 是否抬起)` 序列，按发送顺序排列。
///
/// # 🔴 CapsLock 只发一次
///
/// 这是本函数唯一的不变量，也是「能开不能关」那个 bug 的根：
/// CapsLock 每次按键翻转一次，连按两次等于没按。
///
/// 历史实现曾按 `GetKeyState(VK_CAPITAL) & 1` 决定发 1 次还是 2 次：
///
/// | 当前状态 | 次数 | 结果 |
/// |---|---|---|
/// | 关 | 1 | 开 ✅ |
/// | 开 | 2 | 关→开 ⇒ **还是开** ❌ |
///
/// AHK 原版（`type9_keyflux.ahk:157-161`）**不读状态、只发一次**，
/// 由系统自己翻转。所以这里也不读状态。
///
/// # Alt 特判
///
/// AHK 原文：
/// ```ahk
/// ToggleCapslock() {
///   if GetKeyState("Alt", "P")
///     send("{blind}{LCtrl}{LAlt Up}")
///   send("{blind}{CapsLock}")
/// }
/// ```
///
/// 按住 Alt 时先松开 Alt 再发 CapsLock。
///
/// ⚠️ 「不这么做的话系统会把 Alt+CapsLock 当组合键吃掉」这个说法来自
/// `docs/PARITY-AUDIT-AHK-VS-RUST.md` 的 T9-02 条目，是**文档推断，
/// 未在本机实测**。这里照抄 AHK 行为是为了对齐，不是因为验证过其必要性。
fn capslock_plan(alt_down: bool) -> Vec<(u16, bool)> {
    let mut plan = Vec::with_capacity(5);
    if alt_down {
        // 「用 LCtrl 顶替 Alt」：按下并松开 LCtrl，再松开左 Alt。
        plan.push((VK_LCONTROL, true));
        plan.push((VK_LCONTROL, false));
        plan.push((VK_LMENU, false));
    }
    // 🔴 恰好一次按下 + 一次抬起。不要加循环、不要读状态。
    plan.push((VK_CAPITAL, true));
    plan.push((VK_CAPITAL, false));
    plan
}

/// 若左 Ctrl 处于按下状态，补一个抬起事件（HK-07 第二条）。
///
/// # 为什么需要（AHK `AbbrInput.ahk:34-37`）
///
/// 生产配置里有一条 `Custom Hotkeys:RAlt → remapToKey: "LControl"`
/// （注释「重映射为 LControl」）。用户按住 RAlt 时，那个物理键已经被
/// 重映射成 Ctrl —— 系统层面 Ctrl 处于**按下**态。
///
/// 此时若触发 CapsLock 缩写会话，会话期间热键被挂起（AHK 的 `Suspend(true)`），
/// 抬起 RAlt 的 up 事件**不会**被转换成 Ctrl up（重映射层已停）。
/// 结果是 Ctrl 在系统看来一直按着：之后单击变多选、拖拽变复制，
/// 用户只能手动按一下 Ctrl 才能恢复。
///
/// AHK 的注释原话：「RAlt 映射到 LCtrl 后, 按下 RAlt 再触发 Capslock 命令
/// 会导致 LCtrl 键一直处于按下状态」。
///
/// # 返回
///
/// 是否真的补发了抬起事件（供日志与测试）。
///
/// # 🔴 与「用户真的按着 Ctrl」的冲突
///
/// 用户若**真的**按着 Ctrl 再按 CapsLock，这里会把 Ctrl 松开。
/// AHK 也是这个行为（它不做区分），保持一致。
pub(crate) fn release_lctrl_if_down() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    use windows::Win32::UI::Input::KeyboardAndMouse::{keybd_event, KEYEVENTF_KEYUP};

    // SAFETY: GetAsyncKeyState 无入参风险；高字节位 0x8000 表示当前按下。
    let down = unsafe { (GetAsyncKeyState(VK_LCONTROL as i32) as u16 & 0x8000) != 0 };
    if !down {
        return false;
    }
    let _guard = InjectGuard::enter();
    // SAFETY: keybd_event 无指针参数；0xA2 是合法虚拟键码。
    unsafe {
        keybd_event(VK_LCONTROL as u8, 0, KEYEVENTF_KEYUP, 0);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 🔴 单窗口切换必须区分「已在前台 ⇒ 最小化」与「不在前台 ⇒ 激活」。
    ///
    /// # 这条测试守护什么
    ///
    /// 2026-12-05 用户反馈「窗口已经在最前台时，再次在命令框输命令不能把它
    /// 隐藏到后台」。根因是 Rust 版只移植了「激活」，漏掉了 AHK
    /// `WindowUtils.ahk` `ActivateWindow` 的 `else { WinMinimize(hwnd) }` 分支。
    ///
    /// 危险点：`loop_related_windows`（多窗口轮换）的单窗口分支**故意**
    /// 只激活不最小化（HK-11 审计结论）。两个函数语义不同，改错一个就会
    /// 让「同应用窗口轮换」变成「按一下把窗口收起」。
    ///
    /// 这里钉住 `SwitchOutcome` 的三态语义 —— 它是两个分支的契约，
    /// 真实窗口操作（需要前台锁）不在此测。
    #[test]
    fn switch_outcome_distinguishes_minimize_from_failure() {
        // Minimized 是**成功**：窗口不在前台，但用户要的就是收起。
        // 若把它和 Failed 合并成 bool，调用方会把成功的收起当成失败，
        // 策略层于是继续走「按进程名 / 等待 / 托盘」，最终弹出
        // 「程序在后台运行」的误导提示。
        assert_ne!(SwitchOutcome::Minimized, SwitchOutcome::Failed);
        assert_ne!(SwitchOutcome::Activated, SwitchOutcome::Minimized);
        assert_eq!(SwitchOutcome::Activated, SwitchOutcome::Activated);
    }

    /// `ShellExecuteW` 的 `lpFile` 不是命令行：带外层引号的路径必须在
    /// 唯一出口剥掉，否则系统把引号算进文件名而找不到目标。
    /// 这里用必然失败的不存在路径验证：错误信息里的目标应是不带引号的。
    #[test]
    fn shell_execute_full_unwraps_outer_quotes_from_target() {
        let err = shell_execute_full(
            r#""Z:\__kf_no_such_dir__\missing.exe""#,
            None,
            "",
            false,
            true,
        )
        .expect_err("不存在的路径必须失败");
        assert!(
            err.contains(r"Z:\__kf_no_such_dir__\missing.exe"),
            "错误信息应包含干净路径，实际: {err}"
        );
        assert!(
            !err.contains(r#""Z:"#),
            "错误信息不应保留外层引号，实际: {err}"
        );
    }

    /// 带英文双引号的 target 也要能推出进程名 —— 设置面板允许粘贴
    /// `"D:\...\etalien.exe"` 这种形态；不剥引号时尾引号混进进程名，
    /// `.exe` 判断失败，已开着的窗口会被再启动一个实例。
    #[test]
    fn infer_process_name_unwraps_quoted_target() {
        assert_eq!(
            infer_process_name(r#""D:\InstalledApps\xyz\ETAlien Booster\etalien.exe""#),
            Some("etalien.exe".to_string())
        );
        assert_eq!(
            infer_process_name(r#""shortcuts\微信.lnk""#),
            Some("Weixin.exe".to_string())
        );
        assert_eq!(
            infer_process_name(r"D:\a\notepad.exe"),
            Some("notepad.exe".to_string())
        );
    }

    /// 🔴 `force_foreground` 必须**回读确认**，不能假定成功。
    ///
    /// # 这条测试守护什么
    ///
    /// 2026-12-05 用户反馈「命令框打开软件，有些不会展示在最前台」。
    /// 根因：`force_foreground` 只调 `SetForegroundWindow` + `BringWindowToTop`，
    /// 前台锁下两者都静默失败，且**无回读** —— 调用方以为激活成功，
    /// 策略层第 1 层就返回 `ActivatedByTitle`，后面几层永远走不到。
    ///
    /// 受控 A/B 实测（同一进程内连续 12 轮，每轮先把前台让给记事本）：
    ///   旧实现（SetForegroundWindow + BringWindowToTop）  1/12 真正置前
    ///   新实现（+ AttachThreadInput + 回读）              12/12
    ///
    /// # 为什么这里只测「无效句柄必须返回 false」
    ///
    /// 真实置前需要另一个进程的前台窗口、且受 Windows 前台锁影响，
    /// 在单元测试里不可控（并行跑测试还会互相抢前台）。
    /// 能稳定测的是**契约**：拿不到前台就必须返回 false，
    /// 而不是像旧实现那样无条件当成功。
    #[test]
    fn force_foreground_reports_failure_instead_of_assuming_success() {
        // 无效句柄：SetForegroundWindow / GetForegroundWindow 都不可能成功
        let bogus = windows::Win32::Foundation::HWND(std::ptr::null_mut());
        assert!(
            !force_foreground(bogus),
            "🔴 无效句柄必须返回 false —— 无条件返回 true 会让策略层\
             误判「已激活」，窗口留在后台（这就是用户报的 bug）"
        );
    }

    /// 🔴 HK-07：`VK_LCONTROL` 必须是 0xA2。
    ///
    /// AHK 用的是 `Send("{LCtrl Up}")`，其虚拟键码 0xA2。
    /// 写错会松开**右** Ctrl（0xA3）或什么都不松 —— 用户看到 Ctrl 仍然卡住。
    #[test]
    fn lcontrol_vk_is_0xa2() {
        assert_eq!(VK_LCONTROL, 0xA2, "VK_LCONTROL 的 Win32 定义值");
        // 与 VK_CONTROL(0x11)、VK_RCONTROL(0xA3) 都不同：
        // 0x11 是「通用 Ctrl」，释放它不会复位具体哪一侧的状态。
        assert_ne!(VK_LCONTROL, 0x11);
        assert_ne!(VK_LCONTROL, 0xA3);
    }

    /// 左 Ctrl 未按下时不应补发任何事件（返回 false）。
    ///
    /// # 这条测试能验证什么、不能验证什么
    ///
    /// 能验证：**未按下时函数静默返回**，不会发出多余的 KEYUP。
    /// 用户没按 Ctrl 时补发 KEYUP 是有害的 —— 有些程序收到
    /// 「未按下就抬起」的 Ctrl 会短暂进入修饰键状态。
    ///
    /// 🔴 不能验证：「按下时能释放」那条路径。
    /// `GetAsyncKeyState` 反映的是**物理键盘**状态，
    /// `SendInput`/`keybd_event` 注入的事件**不会**让它返回按下
    /// （本机实测确认：注入后 `GetAsyncKeyState(0xA2)` 仍为 0）。
    /// 所以「按下→释放」只能在真人按住 RAlt 时验证，
    /// 单测环境无法构造。这一点必须写清楚，不能假装测过了。
    #[test]
    fn release_lctrl_is_noop_when_ctrl_is_not_down() {
        // 测试环境下没有人按着 Ctrl，所以这里必然走「未按下」分支。
        let released = release_lctrl_if_down();
        assert!(
            !released,
            "未按下时不该补发事件（若为 true 说明环境里有物理 Ctrl 按着）"
        );
    }

    /// 字母数字原样保留，其余逐字节 `%XX`。
    ///
    /// 对应 `AlignComment.ahk:45` 的判定：只有 `0-9A-Za-z` 放行。
    #[test]
    fn uri_encode_keeps_only_alphanumerics() {
        assert_eq!(uri_encode_utf8("abcXYZ123"), "abcXYZ123");
        // 空格 → %20；`-_.~` 虽符合 RFC 3986 但原实现不放行。
        assert_eq!(uri_encode_utf8("a b"), "a%20b");
        assert_eq!(uri_encode_utf8("a-b_c.d~e"), "a%2Db%5Fc%2Ed%7Ee");
    }

    /// 🔴 中文必须按 **UTF-8 字节**编码成 3 组 `%XX`，不是按字符。
    ///
    /// 「中」的 UTF-8 是 E4 B8 AD，所以结果是 `%E4%B8%AD`。
    /// 如果误按字符编码（`%4E2D`），URL 会非法，页面打不开。
    #[test]
    fn uri_encode_handles_cjk_as_utf8_bytes() {
        assert_eq!(uri_encode_utf8("中"), "%E4%B8%AD");
        // 每个 %XX 都必须恰好两位十六进制。
        let enc = uri_encode_utf8("测试");
        for part in enc.split('%').skip(1) {
            assert_eq!(part.len(), 2, "每个 %XX 必须两位: {enc}");
        }
    }

    /// 空串编码为空串（不能 panic，也不能产出 `%`）。
    #[test]
    fn uri_encode_of_empty_is_empty() {
        assert_eq!(uri_encode_utf8(""), "");
    }

    #[test]
    fn default_is_locked_down() {
        let e = WinExecutor::new();
        assert!(!e.allow_input, "默认必须禁止注入");
        assert!(e.dry_run, "默认必须 dry-run");
    }

    #[test]
    fn send_keys_refused_without_permission() {
        let mut e = WinExecutor::new();
        let r = e.send_keys("{tab}");
        assert!(matches!(r, Err(ExecError::Platform(_))));
    }

    #[test]
    fn mouse_action_refused_without_permission() {
        // 回归：早期 mouse_action 没检查 allow_input，实测真的移动了鼠标。
        let mut e = WinExecutor {
            allow_input: false,
            dry_run: false,
            scroll_lines: 1,
            repeat: FAST_REPEAT,
            mouse_speed: kf_core::mouse::MouseSpeed::FAST,
            bind: kf_core::windowbind::BindTable::new(),
            bind_guard_until: None,
            current_action_id: String::new(),
            current_hold_ms: u64::MAX,
            held_modifiers: Vec::new(),
        };
        let r = e.mouse_action(MouseAction::MoveUp);
        assert!(
            matches!(r, Err(ExecError::Platform(_))),
            "未授权时鼠标动作必须被拒绝"
        );
    }

    #[test]
    fn window_action_does_not_need_input_permission() {
        // 窗口操作不注入输入，不需要 allow_input（但 dry-run 时只打印）
        let mut e = WinExecutor {
            allow_input: false,
            dry_run: true,
            scroll_lines: 1,
            repeat: FAST_REPEAT,
            mouse_speed: kf_core::mouse::MouseSpeed::FAST,
            bind: kf_core::windowbind::BindTable::new(),
            bind_guard_until: None,
            current_action_id: String::new(),
            current_hold_ms: u64::MAX,
            held_modifiers: Vec::new(),
        };
        assert!(e.window_action(WindowActionId::Minimize).is_ok());
    }

    /// 🔴 计数器必须是**同一份**（`kf_core::inject`），不是本 crate 的副本。
    ///
    /// 这条测试的价值不在「置位/复位能工作」——那个 kf-core 已测过。
    /// 它的价值在于：如果有人把 `pub use kf_core::inject::is_injecting` 改回
    /// 本地 static，两条独立的计数器会让「kf-core 发键 → 本 crate 的钩子」
    /// 这条路径看不见防护，自己发出的键被当成用户按键。
    ///
    /// 验证方式：用 kf_core 的 guard 置位，本 crate 的 is_injecting 必须能看到。
    /// 🔴 `get_selection` 的错误翻译：`NoContent` 是「没选中」不是故障，
    /// 其余错误必须向上传播。
    ///
    /// 这条测试的价值：合并两份实现时，最容易犯的错是把 `NoContent` 当成
    /// 错误抛出去（用户按快捷键没选中东西就弹错误），或者把所有错误都
    /// 吞成空内容（剪贴板被占用时静默失败）。
    ///
    /// 🔴 三条分支直接构造输入来测，不碰真实剪贴板。
    ///
    /// 我写的第一版测试断言「allow_input=false 时返回 Err」，变异掉那个检查
    /// 后**仍然通过** —— 因为调用走到真实剪贴板，恰好返回 ClipboardBusy。
    /// 测试通过的理由和它想验证的东西无关，这是假阳性。
    #[test]
    fn translate_no_content_becomes_empty_selection() {
        use kf_core::selection_get::SelectionError;
        let r = translate_selection_result(Err(SelectionError::NoContent));
        let sel = r.expect("NoContent 不是错误");
        assert!(sel.is_empty(), "应翻译成空内容");
    }

    #[test]
    fn translate_clipboard_busy_propagates() {
        use kf_core::selection_get::SelectionError;
        let r = translate_selection_result(Err(SelectionError::ClipboardBusy));
        assert!(r.is_err(), "剪贴板被占用是真实故障，不能吞成空内容");
    }

    #[test]
    fn translate_unsupported_format_propagates() {
        use kf_core::selection_get::SelectionError;
        let r = translate_selection_result(Err(SelectionError::UnsupportedFormat));
        assert!(r.is_err(), "格式不支持是真实故障，不能吞成空内容");
    }

    #[test]
    fn translate_ok_passes_selection_through() {
        use kf_core::selection::SelectionKind;
        use kf_core::selection_get::SelectionOutcome;
        let r = translate_selection_result(Ok(SelectionOutcome {
            selection: kf_core::selection::Selection {
                kind: SelectionKind::Text,
                content: "hello".into(),
            },
            restore: None,
        }));
        assert_eq!(r.expect("应成功").content, "hello");
    }

    /// `allow_input=false` 必须在**接触剪贴板之前**就拒绝。
    ///
    /// 这条不能用「返回了 Err」来判 —— 真实剪贴板路径也会返回 Err。
    /// 判据是错误信息里必须出现 allow_input 的提示。
    #[test]
    fn get_selection_rejects_before_touching_clipboard() {
        let mut e = WinExecutor {
            allow_input: false,
            dry_run: false,
            scroll_lines: 3,
            repeat: FAST_REPEAT,
            mouse_speed: kf_core::mouse::MouseSpeed::FAST,
            bind: kf_core::windowbind::BindTable::new(),
            bind_guard_until: None,
            current_action_id: String::new(),
            current_hold_ms: u64::MAX,
            held_modifiers: Vec::new(),
        };
        let msg = format!("{:?}", e.get_selection().unwrap_err());
        assert!(
            msg.contains("input injection disabled"),
            "必须是 allow_input 的拒绝，而不是剪贴板故障。实际: {msg}"
        );
    }

    #[test]
    fn inject_counter_is_shared_with_kf_core() {
        assert!(!is_injecting());
        {
            // 用 kf-core 的 guard —— 如果两份计数器，这里置位对本 crate 不可见
            let _g = kf_core::inject::InjectGuard::enter();
            assert!(
                is_injecting(),
                "🔴 本 crate 的 is_injecting 看不到 kf_core 的 guard —— 计数器被拆成两份了"
            );
        }
        assert!(!is_injecting());
    }

    /// 本 crate 的 InjectGuard 也必须落到同一份计数器。
    #[test]
    fn local_guard_writes_to_the_shared_counter() {
        assert!(!kf_core::inject::is_injecting());
        {
            let _g = InjectGuard::enter();
            assert!(
                kf_core::inject::is_injecting(),
                "🔴 本 crate 的 guard 没有落到共享计数器"
            );
        }
        assert!(!kf_core::inject::is_injecting());
    }

    #[test]
    fn build_inputs_expands_text_to_unicode_pairs() {
        let ops = vec![InputOp::Text("ab".into())];
        let inputs = WinExecutor::build_inputs(&ops);
        assert_eq!(inputs.len(), 4, "2 个字符 × (down+up)");
    }

    #[test]
    fn build_inputs_handles_cjk() {
        let ops = vec![InputOp::Text("你好".into())];
        let inputs = WinExecutor::build_inputs(&ops);
        assert_eq!(inputs.len(), 4, "2 个 BMP 字符 × 2");
    }

    #[test]
    fn build_inputs_key_pair() {
        let ops = vec![InputOp::KeyDown(0x09), InputOp::KeyUp(0x09)];
        assert_eq!(WinExecutor::build_inputs(&ops).len(), 2);
    }

    #[test]
    fn dry_run_does_not_inject() {
        let mut e = WinExecutor {
            allow_input: true,
            dry_run: true,
            scroll_lines: 1,
            repeat: FAST_REPEAT,
            mouse_speed: kf_core::mouse::MouseSpeed::FAST,
            bind: kf_core::windowbind::BindTable::new(),
            bind_guard_until: None,
            current_action_id: String::new(),
            current_hold_ms: u64::MAX,
            held_modifiers: Vec::new(),
        };
        assert!(e.send_keys("{tab}").is_ok());
        assert!(!is_injecting(), "dry-run 不应置位注入标志");
    }

    #[test]
    fn scroll_lines_defaults_to_one() {
        // options.scroll.onceLineCount 实测默认 1（不是 120）
        assert_eq!(WinExecutor::new().scroll_lines, 1);
        assert_eq!(WinExecutor::from_env().scroll_lines, 1);
    }

    #[test]
    fn process_exists_finds_running_process() {
        // 当前进程自己一定在跑：取其 exe 名验证
        let mut e = WinExecutor::new();
        let me = std::env::current_exe()
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_default();
        assert!(!me.is_empty(), "拿不到自身 exe 名");
        assert!(e.process_exists(&me), "应找到自身进程 {me}");
        // 大小写不敏感
        assert!(e.process_exists(&me.to_uppercase()), "应大小写不敏感");
        // 不存在的进程
        assert!(!e.process_exists("definitely-not-a-real-process-xyz.exe"));
    }

    #[test]
    fn run_dry_run_is_noop() {
        let mut e = WinExecutor::new();
        assert!(e.run("notepad.exe", None).is_ok());
    }

    #[test]
    fn bind_key_id_uses_action_id_when_set() {
        // 🔴 这是 Round 106 修的 bug：之前写死 "*"，
        //    导致所有 BindWindow 热键共用一个绑定槽位。
        let mut e = WinExecutor::from_env();
        e.current_action_id = "CapsLock:*t".to_string();
        assert_eq!(e.bind_key_id(), "CapsLock:*t");
    }

    #[test]
    fn bind_key_id_falls_back_to_star_when_empty() {
        // 直连测试 / 非热键路径没有动作 ID —— 退化而不是写空键。
        let e = WinExecutor::from_env();
        assert_eq!(e.bind_key_id(), "*");
    }

    #[test]
    fn different_action_ids_bind_independently() {
        // 端到端语义：两个热键绑到不同窗口，互不覆盖。
        let mut e = WinExecutor::from_env();
        e.current_action_id = "CapsLock:*t".to_string();
        let k = e.bind_key_id().to_string();
        e.bind.bind(&k, 111, "A");
        e.current_action_id = "CapsLock:*y".to_string();
        let k = e.bind_key_id().to_string();
        e.bind.bind(&k, 222, "B");

        assert_eq!(e.bind.len(), 2, "两个热键应各占一个槽位");
        assert_eq!(e.bind.get("CapsLock:*t").map(|b| b.hwnd), Some(111));
        assert_eq!(e.bind.get("CapsLock:*y").map(|b| b.hwnd), Some(222));
    }

    #[test]
    fn same_action_id_rebinds() {
        // 同一热键再按一次 = 改绑（覆盖），不是新增。
        let mut e = WinExecutor::from_env();
        e.current_action_id = "CapsLock:*t".to_string();
        let k = e.bind_key_id().to_string();
        e.bind.bind(&k, 111, "A");
        let k = e.bind_key_id().to_string();
        e.bind.bind(&k, 999, "B");
        assert_eq!(e.bind.len(), 1);
        assert_eq!(e.bind.get("CapsLock:*t").map(|b| b.hwnd), Some(999));
    }

    #[test]
    fn hold_ms_defaults_to_max() {
        // 非热键路径没有时长 —— 必须是 u64::MAX，不能是 0。
        // 若是 0，会被 intent_for 判成短按（绑定），把已有绑定覆盖掉。
        let e = WinExecutor::from_env();
        assert_eq!(e.current_hold_ms, u64::MAX);
        assert_eq!(
            kf_core::windowbind::intent_for(e.current_hold_ms),
            kf_core::windowbind::BindIntent::Use,
            "无时长应走「使用」而不是「绑定」"
        );
    }

    #[test]
    fn short_hold_binds_and_long_hold_uses() {
        // 端到端语义：执行器里的时长直接喂给判定函数。
        let mut e = WinExecutor::from_env();
        e.current_hold_ms = 100;
        assert_eq!(
            kf_core::windowbind::intent_for(e.current_hold_ms),
            kf_core::windowbind::BindIntent::Bind
        );
        e.current_hold_ms = 700;
        assert_eq!(
            kf_core::windowbind::intent_for(e.current_hold_ms),
            kf_core::windowbind::BindIntent::Use
        );
    }

    #[test]
    fn use_without_binding_does_not_panic() {
        // 长按但该键从没绑定过 —— 只提示，不报错、不崩。
        let mut e = WinExecutor::from_env();
        e.current_action_id = "CapsLock:*t".to_string();
        assert!(e.use_window_binding("CapsLock:*t").is_ok());
    }

    #[test]
    fn stale_binding_is_cleared() {
        // 绑定的窗口已不存在 → 清掉绑定，别让用户对着死键按。
        let mut e = WinExecutor::from_env();
        e.bind.bind("CapsLock:*t", 0xDEAD, "不存在的窗口标题");
        assert_eq!(e.bind.len(), 1);
        assert!(e.use_window_binding("CapsLock:*t").is_ok());
        assert_eq!(e.bind.len(), 0, "失效绑定必须被清掉");
    }

    // ---- from_env 的命令行开关 ----

    /// 无任何开关时保持安全默认：不允许注入、dry-run 开启。
    ///
    /// 🔴 这条守的是「双击 exe 不会意外注入按键」。`cargo test` 进程本身
    /// 不带 KF_* 环境变量，也不带 --allow-input/--exec 参数，正好是这个场景。
    #[test]
    fn no_flags_keeps_the_safe_default() {
        let e = WinExecutor::from_env();
        assert!(!e.allow_input, "默认不允许注入");
        assert!(e.dry_run, "默认 dry-run");
    }

    /// 🔴 记录 `--allow-input` / `--exec` 两个开关的存在。
    ///
    /// # 为什么不能直接断言开关生效
    ///
    /// `from_env()` 读的是**当前进程**的 `std::env::args()`，而测试进程的
    /// 命令行由 cargo 决定，无法在测试里伪造。所以只能断言「没有开关时走安全默认」，
    /// 开关本身的效果靠手工验证（已记录在提交说明里）：
    ///
    /// ```text
    /// 无开关                          → allow_input=false dry_run=true
    /// --allow-input --exec            → allow_input=true  dry_run=false
    /// KF_ALLOW_INPUT=1 KF_EXEC_DRY=0  → allow_input=true  dry_run=false
    /// ```
    ///
    /// 这条测试存在的原因：将来若有人想「给 from_env 加参数以便测试」，
    /// 应该改函数签名，而不是把开关悄悄改回只认环境变量 ——
    /// 那样计划任务又得套一层 cmd.exe，黑窗会回来。
    #[test]
    fn flag_names_are_stable() {
        let src = include_str!("winexec.rs");
        assert!(
            src.contains("--allow-input"),
            "命令行开关 --allow-input 必须存在：计划任务 XML 用它替代环境变量"
        );
        assert!(
            src.contains("--exec"),
            "命令行开关 --exec 必须存在：计划任务 XML 用它替代环境变量"
        );
    }

    /// 🔴 HK-14：`find_window` 必须跳过桌面壳窗口。
    ///
    /// # 第一版测试是无效的（留档）
    ///
    /// 我最初写的是：用空匹配 `WinMatch::default()` 找一个窗口，
    /// 断言拿到的类名不是 shell 窗口。
    ///
    /// 负向对照（删掉排除逻辑）时它**仍然通过** —— 因为本机枚举顺序里
    /// 第一个命中的是 `ThumbnailDeviceHelperWnd`，不是 `Progman`。
    /// 无论排不排除，都不会碰到 shell 窗口，测试恒绿。
    ///
    /// 教训：**「没命中坏东西」不等于「坏东西被排除了」**。
    /// 要证明排除生效，必须**直接以 shell 窗口为匹配目标**，
    /// 断言它**找不到**。
    ///
    /// # 这条测试怎么做的
    ///
    /// 用 `class = "Progman"` 精确匹配桌面窗口。
    /// - 排除生效 ⇒ 返回 `None`
    /// - 排除失效 ⇒ 返回 `Progman` 的句柄 ⇒ 断言变红
    ///
    /// # 本机前提
    ///
    /// 实测（2026-11-29）本机有 1 个 `Progman`（标题 `Program Manager`，
    /// `visible=true`）。若某台机器没有桌面窗口（CI 容器），
    /// 这条测试会因「本来就找不到」而通过 —— 那是可接受的，
    /// 因为它不会给出**错误**的通过结论（找不到的原因不是排除）。
    #[test]
    fn find_window_skips_shell_windows() {
        // 精确匹配 Progman：只要排除生效，就永远找不到。
        let m = kf_core::WinMatch {
            title: None,
            class: Some("Progman".to_string()),
            exe: None,
        };
        let found = find_window(&m, false).expect("枚举不该报错");

        assert!(
            found.is_none(),
            "find_window 找到了 Progman —— HK-14 的 shell 窗口排除没生效"
        );
    }

    /// 对照：非 shell 的类名**能**被找到，证明 `find_window` 本身工作正常。
    ///
    /// 没有这条，上面那条测试的「找不到」可能只是「find_window 坏了」。
    /// 用 `Shell_TrayWnd`（任务栏，本机必有且 visible=true）验证：
    /// 它在排除名单里 ⇒ 找不到；换成任意一个真实存在的非 shell 类名 ⇒ 找得到。
    #[test]
    fn find_window_still_finds_non_shell_windows() {
        // 用空匹配拿到任意一个窗口的类名，再以它为条件重查一次。
        let any = find_window(&kf_core::WinMatch::default(), false).expect("枚举不该报错");
        let Some(hwnd) = any else {
            return; // 无可见窗口的环境，跳过
        };

        use windows::Win32::UI::WindowsAndMessaging::GetClassNameW;
        let mut cbuf = [0u16; 256];
        // SAFETY: cbuf 足够大。
        let cn = unsafe { GetClassNameW(hwnd, &mut cbuf) };
        let class = String::from_utf16_lossy(&cbuf[..cn.max(0) as usize]);

        // 前提：空匹配拿到的那个必然不是 shell 窗口（否则第一条测试会红）。
        assert!(!kf_core::shellwindow::is_shell_window_class(&class));

        // 以这个类名为条件，必须能重新找到它 —— 证明 find_window 没坏。
        let m = kf_core::WinMatch {
            title: None,
            class: Some(class.clone()),
            exe: None,
        };
        let again = find_window(&m, false).expect("枚举不该报错");
        assert!(
            again.is_some(),
            "find_window 连非 shell 窗口 `{class}` 都找不到，说明排除逻辑误伤了"
        );
    }

    /// CapsLock 必须**恰好发一次**按下 + 一次抬起 —— 与 Alt 是否按下无关。
    ///
    /// # 这条守的是「能开不能关」（2026-12-03 用户报）
    ///
    /// 历史实现按 `GetKeyState(VK_CAPITAL) & 1` 决定发 1 次还是 2 次：
    ///
    /// | 当前状态 | 次数 | 结果 |
    /// |---|---|---|
    /// | 关 | 1 | 开 ✅ |
    /// | 开 | 2 | 关→开 ⇒ **还是开** ❌ |
    ///
    /// # 为什么断言序列而不是 grep 源码
    ///
    /// 上一版是静态搜源码字符串。那验证的是「代码长什么样」，不是「行为是什么」：
    /// 改个变量名会误报，注释里出现同字面量也会误报（实测踩过），
    /// 而逻辑真错了只要字符串还在就**漏报**。
    ///
    /// 现在断言 `capslock_plan` 返回的序列 —— 与写法完全无关。
    #[test]
    fn toggle_capslock_injects_exactly_once() {
        for alt_down in [false, true] {
            let plan = capslock_plan(alt_down);

            let downs = plan
                .iter()
                .filter(|(vk, d)| *vk == VK_CAPITAL && *d)
                .count();
            let ups = plan
                .iter()
                .filter(|(vk, d)| *vk == VK_CAPITAL && !*d)
                .count();

            assert_eq!(
                downs, 1,
                "🔴 alt_down={alt_down}：CapsLock 应恰好按下 1 次，实际 {downs} 次（计划 {plan:?}）"
            );
            assert_eq!(
                ups, 1,
                "🔴 alt_down={alt_down}：CapsLock 应恰好抬起 1 次，实际 {ups} 次（计划 {plan:?}）"
            );
        }
    }

    /// 不按 Alt 时只发 CapsLock 两个事件，不夹带任何修饰键。
    #[test]
    fn capslock_plan_without_alt_is_just_two_events() {
        assert_eq!(
            capslock_plan(false),
            vec![(VK_CAPITAL, true), (VK_CAPITAL, false)],
            "不按 Alt 时只应有 CapsLock down+up"
        );
    }

    /// 按住 Alt 时先「用 LCtrl 顶替 Alt」，再发 CapsLock（照抄 AHK）。
    #[test]
    fn capslock_plan_with_alt_replaces_alt_first() {
        let plan = capslock_plan(true);
        assert_eq!(
            plan,
            vec![
                (VK_LCONTROL, true),
                (VK_LCONTROL, false),
                (VK_LMENU, false),
                (VK_CAPITAL, true),
                (VK_CAPITAL, false),
            ],
            "按住 Alt 时应先松开 Alt 再切 CapsLock"
        );

        // CapsLock 必须在最后两个位置 —— 修饰键处理完才发。
        let n = plan.len();
        assert_eq!(
            plan[n - 2],
            (VK_CAPITAL, true),
            "CapsLock down 应在倒数第二位"
        );
        assert_eq!(plan[n - 1], (VK_CAPITAL, false), "CapsLock up 应在最后一位");
    }
}
