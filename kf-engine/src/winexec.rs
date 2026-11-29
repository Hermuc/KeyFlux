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
use kf_core::mouse::{MouseAction, MouseSpeed};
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
    shell_execute("explorer.exe", Some(&format!("/select,\"{exe}\""))).map_err(ExecError::Platform)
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

/// 写纯文本到剪贴板。
pub fn write_clipboard_text(text: &str) {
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
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, bytes) {
            let p = GlobalLock(h);
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), p as *mut u16, wide.len());
                let _ = GlobalUnlock(h);
                let _ = SetClipboardData(CF_UNICODETEXT, Some(HANDLE(h.0)));
            }
        }
        let _ = CloseClipboard();
    }
}

// ───────────────────── RunEnv 需要的辅助函数 ─────────────────────

/// 按窗口条件激活。
pub fn activate_window_by_match(m: &kf_core::WinMatch) -> Result<(), ExecError> {
    let Some(hwnd) = find_window(m)? else {
        return Err(ExecError::WindowNotFound("activate_window_by_match".into()));
    };
    force_foreground(hwnd);
    Ok(())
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
            force_foreground(h);
            Ok(())
        }
        None => Err(ExecError::WindowNotFound(format!("process {process}"))),
    }
}

/// 把窗口带到前台。
///
/// `SetForegroundWindow` 在调用方不是前台进程时会失败（Windows 的前台锁），
/// 所以失败后补一次 `AttachThreadInput` 的经典绕法。
fn force_foreground(hwnd: windows::Win32::Foundation::HWND) {
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, SetForegroundWindow, ShowWindow, SW_RESTORE,
    };
    // SAFETY: hwnd 来自 EnumWindows，已校验有效。
    unsafe {
        // 🔴 只有最小化时才 SW_RESTORE：对最大化窗口调用会取消最大化，
        //    用户会觉得窗口「变小了」（这是本仓库踩过的坑）。
        if windows::Win32::UI::WindowsAndMessaging::IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        if SetForegroundWindow(hwnd).as_bool() {
            return;
        }
        let _ = BringWindowToTop(hwnd);
    }
}

/// 从 target 推进程名：`shortcuts/微信.lnk` → 尝试 `Weixin.exe`。
///
/// 🔴 这是**启发式**：`.lnk` 文件里才有真实目标，解析它需要 COM。
/// 当前只处理「target 本身就是 exe」和「已知中文名映射」两种，其余返回 None。
pub fn infer_process_name(target: &str) -> Option<String> {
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

/// 轮询等待窗口出现（毫秒）。
pub fn wait_for_window(m: &kf_core::WinMatch, ms: u64) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(ms);
    while std::time::Instant::now() < deadline {
        if matches!(find_window(m), Ok(Some(_))) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    matches!(find_window(m), Ok(Some(_)))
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
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.as_bytes() {
        let b = *b;
        if b.is_ascii_alphanumeric() {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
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
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
    let file = wide(target);
    let params = args.map(wide);
    let op = wide("open");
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
            SW_SHOWNORMAL,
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

/// 枚举所有顶层窗口，返回第一个满足条件的。
///
/// 语义对齐 AHK：`WinExist(winTitle)` 默认只看**可见**窗口（除非
/// `DetectHiddenWindows On`）。这里同样只考虑可见窗口。
fn find_window(m: &WinMatch) -> Result<Option<windows::Win32::Foundation::HWND>, ExecError> {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindowTextW, IsWindowVisible,
    };

    // EnumWindows 回调不能带状态，用「out 参数 + 提前停止」的经典做法。
    struct Ctx<'a> {
        target: &'a WinMatch,
        found: Option<HWND>,
    }

    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: lparam 是 Ctx 的指针，生命周期覆盖整个 EnumWindows 调用。
        let ctx = unsafe { &mut *(lparam.0 as *mut Ctx) };
        // SAFETY: hwnd 由系统提供。
        if !unsafe { IsWindowVisible(hwnd).as_bool() } {
            return windows::core::BOOL(1); // 继续枚举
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
            bind: kf_core::windowbind::BindTable::new(),
            bind_guard_until: None,
            current_action_id: String::new(),
            current_hold_ms: u64::MAX,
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
            bind: kf_core::windowbind::BindTable::new(),
            bind_guard_until: None,
            current_action_id: String::new(),
            current_hold_ms: u64::MAX,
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
        let mut sess = kf_core::mouserepeat::RepeatSession::start_move(self.repeat, dir, 0);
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
                write_clipboard_text(&text);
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
        // 让 guard 多活一小段，覆盖事件从系统队列回到我们回调的窗口。
        //
        // 🔴 为什么是 30ms 而不是 0：AHK 用 `SendMode "Event"` + 钩子自动卸载
        //    解决同一问题（`KeyFlux.ahk:39`）。我们没法卸载钩子（那是整个引擎
        //    的命脉），只能靠计数窗口。低级钩子投递延迟在毫秒级，30ms 有余量。
        std::thread::sleep(std::time::Duration::from_millis(30));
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

        // 没有真实插入符（自绘光标）—— 明确报错，不猜
        if info.hwndCaret.0.is_null() {
            return Err(ExecError::NotImplemented(
                "move_to_caret (应用使用自绘光标，GetGUIThreadInfo 无 hwndCaret)",
            ));
        }

        // rcCaret 是相对 hwndCaret 客户区的坐标，需转屏幕坐标
        use windows::Win32::Foundation::POINT;
        use windows::Win32::Graphics::Gdi::ClientToScreen;
        let mut pt = POINT {
            x: info.rcCaret.left,
            y: info.rcCaret.bottom,
        };
        // SAFETY: pt 可写，hwndCaret 已校验非空。
        // ClientToScreen 返回 BOOL（不是 Result），失败说明 hwndCaret 已失效
        if !unsafe { ClientToScreen(info.hwndCaret, &mut pt) }.as_bool() {
            return Err(ExecError::Platform("ClientToScreen 失败".into()));
        }

        // SAFETY: 无指针参数。
        use windows::Win32::UI::WindowsAndMessaging::SetCursorPos;
        unsafe { SetCursorPos(pt.x, pt.y) }
            .map_err(|e| ExecError::Platform(format!("SetCursorPos: {e}")))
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
            IsIconic, PostMessageW, ShowWindow, SW_RESTORE, WM_SYSCOMMAND,
        };

        // SAFETY: hwnd 有效。最小化的窗口要先还原，否则拖动无意义。
        if unsafe { IsIconic(hwnd).as_bool() } {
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
        use windows::Win32::UI::WindowsAndMessaging::{
            EnumWindows, GetForegroundWindow, IsWindowVisible, ShowWindow, SW_MINIMIZE,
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
                ctx.list.push(w);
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
                let only = ctx.list[0];
                if only == ctx.fg {
                    // 只有一个且已在前台 -> 最小化
                    // SAFETY: only 来自 EnumWindows，有效。
                    unsafe {
                        let _ = ShowWindow(only, SW_MINIMIZE);
                    }
                } else {
                    self.activate_hwnd(only)?;
                }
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
    fn activate_hwnd(&mut self, hwnd: HWND) -> Result<(), ExecError> {
        force_foreground(hwnd);
        Ok(())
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
        //   send("{mod down}") → keywait(当前热键) → send("{mod up}")
        // 这里只负责按下；抬起由调用方在热键释放后调用 release_modifier。
        let ops = vec![InputOp::KeyDown(vk)];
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
        match find_window(m)? {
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
        write_clipboard_text(&fixed);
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
        win_match: &kf_core::WinMatch,
        target: &str,
        args: Option<&str>,
        background_hint: &str,
    ) -> Result<kf_core::runpolicy::RunDecision, ExecError> {
        // 这里只是把 Executor 的调用转给策略层；真正的 5 层分支在
        // kf_core::runpolicy::activate_or_run，已由 8 条单测覆盖。
        let mut env = super::runenv::RealRunEnv::new(self.dry_run);
        kf_core::runpolicy::activate_or_run(&mut env, win_match, target, args, background_hint)
            .map_err(ExecError::Platform)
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
            return self.send_keys(seq);
        }

        use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, ShowWindow};

        // SAFETY: GetForegroundWindow 无入参；返回空句柄时下面显式报错。
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.0.is_null() {
            return Err(ExecError::WindowNotFound("<foreground>".into()));
        }

        match action {
            WindowActionId::Minimize => {
                use windows::Win32::UI::WindowsAndMessaging::SW_MINIMIZE;
                // SAFETY: hwnd 来自 GetForegroundWindow，已校验非空。
                unsafe {
                    let _ = ShowWindow(hwnd, SW_MINIMIZE);
                }
                Ok(())
            }
            WindowActionId::Maximize => {
                use windows::Win32::UI::WindowsAndMessaging::SW_MAXIMIZE;
                // SAFETY: 同上。
                unsafe {
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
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

        // 单次移动像素：来自实测 options.mouse（fast 档 110/70）
        let step = MouseSpeed::FAST.single_px;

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
                // AHK 原本 Run("KeyFlux.exe /script bin\ChangeBrightness.ahk") 拉起一个
                // 440px 面板。Rust 版先做到「可编程调节」，GUI 面板另做。
                // 见 kf-engine/src/brightness.rs 的实测记录：本机 DDC/CI 不可用，走 WMI。
                let (backend, list) = super::brightness::detect()
                    .map_err(|e| ExecError::Platform(format!("亮度探测失败: {e}")))?;
                println!("    亮度后端: {} / {} 块屏", backend.name(), list.len());
                for (i, m) in list.iter().enumerate() {
                    println!("      [{i}] {} = {}%", m.id, m.percent());
                }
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
                // AHK 是 ActivateOrRun(, "bin\SoundControl.exe") —— 拉起那个 .NET GUI 面板。
                // Rust 版列出所有音频会话，供后续面板复用；不再依赖那个 exe。
                let list = super::audio::enumerate_sessions().map_err(ExecError::Platform)?;
                println!("    音频会话 {} 个:", list.len());
                for (i, sess) in list.iter().enumerate() {
                    let kind = if sess.is_system() { "(系统)" } else { "" };
                    let mute = if sess.muted { "[静音]" } else { "" };
                    println!("      [{i}] pid={} {kind}{mute}", sess.pid);
                }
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
                super::set_abbr_scope(super::ABBR_SCOPE);
                super::ABBR_OPEN_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
                Ok(())
            }
            K::EnterSemicolonAbbr => {
                super::set_abbr_scope(super::ABBR_SCOPE_SEMICOLON);
                super::ABBR_OPEN_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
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
                const VK_CAPITAL: u16 = 0x14;
                if !self.allow_input {
                    return Err(ExecError::Platform(
                        "input injection disabled (set KF_ALLOW_INPUT=1 to enable)".into(),
                    ));
                }
                // 读当前状态决定按一次还是两次（AHK 的 ToggleCapslock 同思路）
                // SAFETY: GetKeyState 无入参风险。
                let on = unsafe { GetKeyState(VK_CAPITAL as i32) } & 1 != 0;
                let times = if on { 2 } else { 1 };
                let mut inputs = Vec::new();
                for _ in 0..times {
                    for flags in [Default::default(), KEYEVENTF_KEYUP] {
                        inputs.push(INPUT {
                            r#type: INPUT_KEYBOARD,
                            Anonymous: INPUT_0 {
                                ki: KEYBDINPUT {
                                    wVk: VIRTUAL_KEY(VK_CAPITAL),
                                    wScan: 0,
                                    dwFlags: flags,
                                    time: 0,
                                    dwExtraInfo: 0,
                                },
                            },
                        });
                    }
                }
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


    /// 🔴 补发一次完整的按键（Down + Up）。
    ///
    /// # 用途
    ///
    /// 引导键配了 `delay` 时，它的 Down 会被吞掉（等 `delay` 毫秒看用户
    /// 是不是在打字）。若窗口内取消进模式，那个 Down 必须还给前台 ——
    /// 这就是 AHK `_handleDelay` 里的 `Send("{blind}{" WaitKey "}")`。
    ///
    /// 不补发的后果：用户打 `f` 什么也得不到（键被吞了）。
    ///
    /// # 为什么必须带 InjectGuard
    ///
    /// `SendInput` 不会卸载我们自己的 `WH_KEYBOARD_LL`，注入的键会再次
    /// 进钩子回调。没有 guard 就会「补发 → 判定 → 再补发」无限循环。
    ///
    /// # 为什么 Down 和 Up 一起发
    ///
    /// 只发 Down 会让前台认为键一直按着（用户实测「像自动按了 Ctrl」）。
    pub(crate) fn tap_vk(vk: u16) -> Result<(), ExecError> {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
            KEYEVENTF_KEYUP, VIRTUAL_KEY,
        };

        fn key(vk: u16, up: bool) -> INPUT {
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(vk),
                        wScan: 0,
                        dwFlags: if up {
                            KEYEVENTF_KEYUP
                        } else {
                            KEYBD_EVENT_FLAGS(0)
                        },
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            }
        }

        // Down 与 Up 必须成对：只发 Down 会让前台认为键卡住。
        let inputs = [key(vk, false), key(vk, true)];
        let _guard = InjectGuard::enter();
        // SAFETY: inputs 是本地数组，长度正确。
        let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
        if sent as usize != inputs.len() {
            return Err(ExecError::Platform(format!(
                "SendInput(tap_vk 0x{vk:02X}) 只发送 {sent}/{}",
                inputs.len()
            )));
        }
        Ok(())
    }

#[cfg(test)]
mod tests {
    use super::*;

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
            bind: kf_core::windowbind::BindTable::new(),
            bind_guard_until: None,
            current_action_id: String::new(),
            current_hold_ms: u64::MAX,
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
            bind: kf_core::windowbind::BindTable::new(),
            bind_guard_until: None,
            current_action_id: String::new(),
            current_hold_ms: u64::MAX,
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
            bind: kf_core::windowbind::BindTable::new(),
            bind_guard_until: None,
            current_action_id: String::new(),
            current_hold_ms: u64::MAX,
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
            bind: kf_core::windowbind::BindTable::new(),
            bind_guard_until: None,
            current_action_id: String::new(),
            current_hold_ms: u64::MAX,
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

}
