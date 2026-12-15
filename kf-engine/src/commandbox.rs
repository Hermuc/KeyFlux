//! 命令框驱动：从引擎侧收发 0x4xx 消息。
//!
//! # 这不是重写，是接线
//!
//! `command-input` crate（8,023 行 / 29 文件）**本来就是 Rust**，
//! 描述写着「rewritten in Rust. Drop-in replacement」。全部 15 处 AHK
//! 提及都在注释里，无一处运行时依赖。
//!
//! 所以命令框**不需要重写**。缺的是引擎侧：`kf-engine` 此前从不与它通信，
//! 于是 TypeID 9 的 `EnterCapslockAbbr` / `EnterSemicolonAbbr` 无法工作。
//!
//! # 协议来源（冻结，不可改）
//!
//! 常量逐条抄自 `command-input/src/config.rs:14-69`，那是权威定义。
//! `CONTRACTS.md §3.7` 说明 L2 JSON-RPC 已冻结（`-32001` = 权限拒绝）。
//!
//! # 🔴 UIPI：引擎与命令框必须同权限运行（2026-11-28 实测）
//!
//! 命令框由计划任务以 `RunLevel=Highest` 启动，普通权限的进程向它
//! `PostMessage`/`SendMessage` 一律得到 `ERROR_ACCESS_DENIED` (5)：
//!
//! ```text
//! show  -> PostMessage(0x0401) 失败: 拒绝访问。 (0x80070005)
//! ime   -> SendMessage(0x405) 被拒绝 (0x00000005)
//! ```
//!
//! 这不是 bug，是 Windows 的完整性级别隔离（UIPI）。同样的现象在第 15 轮
//! 钩子链探针里出现过。**唯一解法是让引擎也以高权限运行** ——
//! 部署时走计划任务（`switch-engine.ps1` 已如此配置），开发时用管理员终端。
//!
//! `is_ime_composing` 曾经把 UIPI 的 0 返回值误判成「IME 未组合」，
//! 那是最危险的失败模式：静默给出错误答案。现在检查 `GetLastError`。

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};

/// 命令框窗口类名（`command-input/src/config.rs` 附近烧录，UTF-16）。
///
/// 🔴 这是**编译进 exe 的 Win32 类名**，不是可配置项。
/// AHK 侧同样硬编码：`core/AbbrInput.ahk:20` 的 `ahk_class MyKeymap_Command_Input`。
pub const WINDOW_CLASS: &str = "MyKeymap_Command_Input";

/// 0x401 = 显示 + 清空 + show 音效（`config.rs:20`）。
pub const APP_SHOW: u32 = 0x0401;
/// 0x402 = 淡出隐藏，不清空（`config.rs:22`）。
pub const APP_HIDE: u32 = 0x0402;
/// 0x403 = cancel 音效 + 立即隐藏，不清空（`config.rs:24`）。
pub const APP_CANCEL: u32 = 0x0403;
/// 0x404 = 搜索激活：SetForegroundWindow + SetFocus（不改 WS_EX_NOACTIVATE，见 `config.rs:31`）。
pub const APP_SEARCH_ACTIVATE: u32 = 0x0404;
/// 0x405 = 查询 IME 组合态，LRESULT 1 = 组合中（`config.rs:33`）。
pub const APP_SEARCH_STATE: u32 = 0x0405;
/// 高亮某一行（`command-input/src/config.rs:53`）。
pub const APP_RESULTS_SELECT: u32 = 0x0407;
/// 收起结果列表（`config.rs:55`）。
pub const APP_RESULTS_CLEAR: u32 = 0x0408;
/// 显示搜索徽标（`config.rs:67`）。
///
/// 🔴 **wParam 必须带字形 ID**，不能是 0。
///
/// 命令框端 `protocol.rs:199-207` 的处理是：
///
/// ```text
/// AppEvent::ShowBadge(glyph) => {
///     if !badge::is_known(glyph) || st.badge == Some(glyph) {
///         vec![]          // 未知字形 ⇒ 忽略（不崩、不重绘）
///     } else { ... }
/// }
/// ```
///
/// 而 `badge::is_known` 只认 `GLYPH_MAGNIFIER = 1`。
/// 曾经这里 `post(APP_BADGE_SHOW, 0, 0)` 传 wParam=0 —— 被当成未知字形静默忽略，
/// 用户看到的就是「搜索能用，但放大镜徽标不出现」（2026-11-30 实测）。
pub const APP_BADGE_SHOW: u32 = 0x040A;

/// 放大镜徽标的字形 ID（命令框 `badge::GLYPH_MAGNIFIER`）。
///
/// 🔴 必须与 `command-input/src/badge.rs` 的常量保持一致。
///    两处不同步 ⇒ 徽标静默不显示，且没有任何报错。
pub const GLYPH_MAGNIFIER: u32 = 1;
/// 隐藏搜索徽标（`config.rs:69`）。
pub const APP_BADGE_HIDE: u32 = 0x040B;

/// 找到命令框窗口。
///
/// 返回 `None` 表示命令框没在运行 —— 调用方应降级，而不是卡住等待。
/// AHK 的 `CommandDisplay.ahk:181` 用 `WinWait(..., 0.5)` 等 500ms，
/// 这里不等待：命令框要么在，要么不在，等它出现是调用方的事。
pub fn find_command_box() -> Option<HWND> {
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::FindWindowW;

    let class: Vec<u16> = WINDOW_CLASS
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: class 以 NUL 结尾；第二个参数为 None 表示不限定标题。
    let hwnd = unsafe { FindWindowW(PCWSTR(class.as_ptr()), None) }.ok()?;
    if hwnd.0.is_null() {
        None
    } else {
        Some(hwnd)
    }
}

/// 取命令框窗口的屏幕矩形（物理像素，左闭右开）。
///
/// `None` = 命令框没在运行，或 `GetWindowRect` 失败。
///
/// # 用途
///
/// 预览窗要贴在命令框**右侧**，不能盖住命令框与候选列表。
/// 位置由 `previewwin::layout::place_beside_box` 按这个矩形算出来。
///
/// 命令框是分层窗口 + 圆角区域，`GetWindowRect` 给的是**窗口矩形**
/// 而不是可见圆角区域 —— 对「贴边定位」来说窗口矩形才是对的：
/// 圆角只影响四个角的 16px，贴边留 gap 后看不出来。
///
/// # 为什么不受「窗口隐藏」影响
///
/// 实测（2026-12-05 U3 spike）：命令框 `IsWindowVisible == false` 时
/// `GetWindowRect` 仍返回正确矩形 `925x200 @ (497,300)` ——
/// 它是窗口创建期 `SetWindowPos` 存下的位置，隐藏不清零。
/// 所以可以在**显示之前**就算好预览窗该放哪。
pub fn command_box_rect() -> Option<kf_core::windowgeom::WindowRect> {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

    let hwnd = find_command_box()?;
    let mut r = RECT::default();
    // SAFETY: hwnd 来自 FindWindowW 且已校验非空；&mut r 是本栈帧局部值。
    if unsafe { GetWindowRect(hwnd, &mut r) }.is_err() {
        return None;
    }
    Some(kf_core::windowgeom::WindowRect::new(
        r.left, r.top, r.right, r.bottom,
    ))
}

/// 向命令框投递一条消息（不等待处理）。
///
/// 用 `PostMessage` 而不是 `SendMessage`：AHK 侧同样是 PostMessage
/// （`CommandDisplay.ahk:179` 注释「SHOW 是跨进程 PostMessage」）。
/// 阻塞式 SendMessage 会让引擎在命令框处理期间卡住钩子线程 ——
/// 而钩子线程绝不能阻塞。
pub fn post(msg: u32, wparam: usize, lparam: isize) -> Result<(), String> {
    use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

    let hwnd = find_command_box().ok_or_else(|| "命令框未运行".to_string())?;
    // SAFETY: hwnd 由 FindWindowW 返回且已校验非空；PostMessage 不阻塞。
    unsafe { PostMessageW(Some(hwnd), msg, WPARAM(wparam), LPARAM(lparam)) }
        .map_err(|e| format!("PostMessage(0x{msg:04X}) 失败: {e}"))
}

/// 把 `kf_core::echo` 产出的投递意图发到命令框。
///
/// # 为什么分两层
///
/// 「该不该投递」是纯逻辑（`kf_core::echo`，有 11 个测试 + 6 个变异），
/// 「怎么投递」是 Win32（这里）。合在一起会让判断逻辑无法在非 Windows 上测。
///
/// # 🔴 恒用 `PostMessage`，不用 `SendMessage`
///
/// 阻塞式发送会让引擎在命令框处理期间卡住 —— 而调用点可能靠近钩子线程，
/// 钩子线程绝不能阻塞（`LowLevelHooksTimeout` 会卸载钩子）。
pub fn echo(e: kf_core::echo::Echo) -> Result<(), String> {
    post(e.message(), e.wparam() as usize, 0)
}

/// 显示命令框（0x401）。
pub fn show() -> Result<(), String> {
    post(APP_SHOW, 0, 0)
}

/// 隐藏命令框（0x402，不清空）。
pub fn hide() -> Result<(), String> {
    post(APP_HIDE, 0, 0)
}

/// 取消并隐藏命令框（0x403，播 cancel 音效）。
pub fn cancel() -> Result<(), String> {
    post(APP_CANCEL, 0, 0)
}

/// 搜索模式激活（0x404）：让命令框接受 IME 输入。
pub fn activate_search() -> Result<(), String> {
    post(APP_SEARCH_ACTIVATE, 0, 0)
}

/// 查询 IME 是否正在组合（0x405）。
///
/// 返回 `true` 表示组合中 —— 此时回车应交给 IME 上屏，不能当作「确认」。
/// 这是 `CONTRACTS.md` 里 0x405 存在的唯一理由。
pub fn is_ime_composing() -> Result<bool, String> {
    use windows::Win32::UI::WindowsAndMessaging::SendMessageW;

    use windows::Win32::Foundation::{GetLastError, SetLastError, WIN32_ERROR};

    let hwnd = find_command_box().ok_or_else(|| "命令框未运行".to_string())?;

    // 🔴 SendMessageW 返回 LRESULT 而不是 Result —— UIPI 拒绝时它返回 0，
    //    与「IME 未组合」的 0 无法区分。实测：普通权限进程向高权限的命令框
    //    发 0x405，得到的 0 是**假阳性**，消息根本没送达。
    //    所以必须先清 LastError、调用后检查它。
    // SAFETY: SetLastError/GetLastError 无指针参数。
    unsafe { SetLastError(WIN32_ERROR(0)) };
    // SAFETY: hwnd 有效。这里**必须**用 SendMessage —— 要拿返回值。
    //    但只在命令框处理 0x405 时阻塞，该处理是读一个布尔量，实测极快。
    // 🔴 SendMessageW 的 wparam/lparam 是 Option<...>，与 PostMessageW 不同。
    let r = unsafe { SendMessageW(hwnd, APP_SEARCH_STATE, Some(WPARAM(0)), Some(LPARAM(0))) };
    // SAFETY: GetLastError 无参数。
    let err = unsafe { GetLastError() };
    if err.0 != 0 {
        return Err(format!(
            "SendMessage(0x405) 被拒绝 (0x{:08X}) —— 权限不足？命令框与引擎必须同权限运行",
            err.0
        ));
    }
    Ok(r.0 == 1)
}

/// 投递结果列表载荷（0x406 = WM_COPYDATA）。
///
/// 载荷格式见 `kf_core::resultpayload`（KFR3）。命令框对任何结构问题
/// 返回 None 并静默忽略，所以这里只需保证字节正确。
/// 推送超时上限（毫秒）。
///
/// # 为什么必须有上限（2026-12-05 用户反馈「打字卡顿」）
///
/// 本函数跑在**主循环**里（`esearch_drain_results` → `esearch_push_results`），
/// 而主循环是**全机键盘钩子的宿主**。命令框收到 WM_COPYDATA 后要做
/// 解码 → 排序 → 分层重绘，期间它的窗口过程不返回 ——
/// 无超时的 `SendMessageW` 会把主循环一直挂在那里，用户敲的键全部延迟。
///
/// 实测症状：长按字母约 30 字符/秒，每次「查询 12ms + 推送阻塞」约 33ms，
/// 累积约 7 个字符后用户明显感到「打不动了」。
///
/// 超时即**放弃本次推送**：结果列表这一帧不更新，但下一次推送会整表覆盖，
/// 用户只会看到列表晚一帧，而打字不再卡。
const POST_RESULTS_TIMEOUT_MS: u32 = 10;

pub fn post_results(payload: &[u8]) -> Result<(), String> {
    use windows::Win32::System::DataExchange::COPYDATASTRUCT;
    use windows::Win32::UI::WindowsAndMessaging::{
        SendMessageTimeoutW, SMTO_ABORTIFHUNG, WM_COPYDATA,
    };

    let hwnd = find_command_box().ok_or_else(|| "命令框未运行".to_string())?;
    let cds = COPYDATASTRUCT {
        dwData: kf_core::resultpayload::PAYLOAD_MAGIC as usize,
        cbData: payload.len() as u32,
        lpData: payload.as_ptr() as *mut _,
    };
    // SAFETY: hwnd 有效；cds 与 payload 在本调用期间存活。
    //    用 SendMessage 而非 Post：WM_COPYDATA 必须同步投递，
    //    系统会在接收方返回前保持 lpData 有效。
    // 🔴 ESE-12（2026-11-29 审计）：wParam 必须是**引擎自己的窗口句柄**。
    //
    // 命令框把它存成 `notify_target`（`wndproc.rs:435-438`），鼠标点选/悬停时
    // 往那个窗口发 `0x409` 回推。原先这里传 `WPARAM(0)`，命令框判定
    // 「没有回推目标」直接 return —— 结果行点了没反应、悬停不高亮。
    //
    // 传 0 时行为与旧版一致（命令框静默丢弃），所以窗口没就绪也不会坏。
    let target = crate::msgwin::hwnd().unwrap_or(0);
    // 🔴 带超时的同步投递（理由见 POST_RESULTS_TIMEOUT_MS 的文档）。
    //    WM_COPYDATA 仍必须同步 —— 系统在接收方返回前保持 lpData 有效，
    //    但我们不再无限等它。
    let mut result: usize = 0;
    let sent = unsafe {
        SendMessageTimeoutW(
            hwnd,
            WM_COPYDATA,
            WPARAM(target as usize),
            LPARAM(&cds as *const _ as isize),
            SMTO_ABORTIFHUNG,
            POST_RESULTS_TIMEOUT_MS,
            Some(&mut result as *mut usize),
        )
    };
    if sent.0 == 0 {
        return Err("命令框忙（推送超时）".to_string());
    }
    Ok(())
}

/// 当前前台窗口句柄（仅用于会话开始时记录后台窗口，供「切回后台窗口」用）。
///
/// 🔴 **不得拿它判断命令框是否在运行**：只要桌面上有任何前台窗口它就返回
/// `Some`，与命令框存活无关（2026-12-15 实测误用导致「关闭命令框后按
/// CapsLock 报命令框未运行且不再自愈」）。判断存在性请用 `find_command_box()`
/// 或 `ensure_running()`。
pub fn foreground_hwnd() -> Option<isize> {
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    // SAFETY: 无入参。
    let h = unsafe { GetForegroundWindow() };
    if h.0.is_null() {
        None
    } else {
        Some(h.0 as isize)
    }
}

/// 命令框可执行文件名（部署名）。
const COMMAND_INPUT_EXE: &str = "KeyFlux-CommandInput.exe";

/// `ensure_running` 的结果：调用方必须区分「窗口已可用」与「正在启动」。
///
/// 旧接口 `Result<(), String>` 把「已拉起」「处于冷却期、不重复拉起」都揉成
/// `Ok(())`，调用方只能猜 —— 冷却期也会被误报成「命令框已重新启动」。三态显式
/// 表达后，match 的穷举性也保证未来新增状态时所有调用点同步更新。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnsureOutcome {
    /// 窗口已在运行：调用方可以直接 `show()`。
    AlreadyRunning,
    /// 本次刚发起启动，窗口异步建立中（约 0.3-1 秒）：本轮不要 `show()`。
    Started,
    /// 距上次发起启动不足冷却窗口：本次未重复拉起，让调用方稍后再试。
    CoolingDown,
}

/// 命令框启动冷却窗口（8 秒来自 2026-12-07 的双实例实测，见 `SpawnCooldown`）。
const SPAWN_COOLDOWN_WINDOW: std::time::Duration = std::time::Duration::from_secs(8);

/// 命令框启动冷却状态机（防同一时间重复拉起多个实例）。
///
/// # 为什么需要冷却（2026-12-07 实测定位）
///
/// 命令框从 `ShellExecute` 到建出窗口要几百毫秒。这期间 `find_command_box()`
/// 仍返回 `None`，于是**下一次调用**又拉起一个：
///
/// - 症状：日志连续两次「命令框不在，尝试重新启动」，系统里同时存在两个
///   `KeyFlux-CommandInput.exe`（实测 PID 15508 + 15564，同一秒启动，各有窗口）。
/// - 为什么命令框自己的单实例互斥体挡不住：`command-input/src/win/single_instance.rs`
///   顶部明写「互斥体并不阻止第二进程存活（跨完整性级别并存是实测常态，R31）」；
///   引擎由计划任务以 Highest 启动、命令框继承同一权限，而用户手动启动的是
///   普通权限 —— 两者的命名互斥体不在同一会话对象里，互不可见。
/// - 双实例的后果：`FindWindowW` 只返回其中一个窗口，消息发错进程，表现为
///   「预览窗在运行，但悬浮不预览」。
///
/// 8 秒远大于实测建窗耗时（约 0.3-1 秒），又不至于让「命令框真的崩了」要等太久。
struct SpawnCooldown {
    last_spawn: std::sync::Mutex<Option<std::time::Instant>>,
}

/// 冷却占位凭据：成功过门后返回。`commit()` 表示启动指令已投出；
/// 未 commit 就 Drop（路径解析/校验/`ShellExecute` 失败）时自动归还冷却槽，
/// 下一次调用可立即重试，不被一次失败白封 8 秒。
struct SpawnReservation<'a> {
    cooldown: &'a SpawnCooldown,
    committed: bool,
}

impl SpawnReservation<'_> {
    fn commit(mut self) {
        self.committed = true;
    }
}

impl Drop for SpawnReservation<'_> {
    fn drop(&mut self) {
        if !self.committed {
            self.cooldown.clear();
        }
    }
}

impl SpawnCooldown {
    const fn new() -> Self {
        Self {
            last_spawn: std::sync::Mutex::new(None),
        }
    }

    /// 以当前时刻尝试过门；冷却中返回 `None`。
    fn try_acquire(&self) -> Option<SpawnReservation<'_>> {
        self.try_acquire_at(std::time::Instant::now(), SPAWN_COOLDOWN_WINDOW)
    }

    /// 注入时刻与窗口的版本（单测无需真等 8 秒）。
    ///
    /// 检查与记录在同一把锁内完成：即使将来有多个调用方，也不会同时过门。
    /// `saturating_duration_since` 避免时钟异常回退时 panic；锁毒化用
    /// `into_inner` 继续工作，不因一次崩溃永久卡死恢复路径。
    fn try_acquire_at(
        &self,
        now: std::time::Instant,
        window: std::time::Duration,
    ) -> Option<SpawnReservation<'_>> {
        let mut g = self
            .last_spawn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(last) = *g {
            if now.saturating_duration_since(last) < window {
                return None;
            }
        }
        *g = Some(now);
        Some(SpawnReservation {
            cooldown: self,
            committed: false,
        })
    }

    fn clear(&self) {
        let mut g = self
            .last_spawn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *g = None;
    }
}

static SPAWN_COOLDOWN: SpawnCooldown = SpawnCooldown::new();

/// 解析命令框可执行文件路径。
///
/// 命令框与引擎同目录部署（`bin/` 下两个 exe 并列）。
/// 用 `current_exe()` 的父目录而不是当前工作目录 —— 后者取决于谁启动的引擎。
fn resolve_command_input_exe(exe_path: Option<&str>) -> Result<std::path::PathBuf, String> {
    match exe_path {
        Some(p) => Ok(std::path::PathBuf::from(p)),
        None => {
            let exe_dir = std::env::current_exe()
                .map_err(|e| format!("取不到引擎路径: {e}"))?
                .parent()
                .ok_or_else(|| "引擎路径没有父目录".to_string())?
                .to_path_buf();
            Ok(exe_dir.join(COMMAND_INPUT_EXE))
        }
    }
}

/// 确保命令框进程在运行。
///
/// # 为什么引擎要负责拉起它
///
/// AHK 版在 `KeyFlux.ahk:78` 直接 `Run("bin\\KeyFlux-CommandInput.exe")` ——
/// 命令框是**引擎的子进程**，不是计划任务单独拉起的。
/// 计划任务的 Action 只有 `KeyFlux.exe`（实测确认）。
///
/// Rust 引擎缺了这一行，后果是 `show()` 必然失败：
///
/// ```text
///   · IME: 会话开始，EchoMode=Deliver
///   ✗ 打开命令框失败: 命令框未运行
/// ```
///
/// 会话逻辑（`begin` / IME 守卫 / `show`）全部正确执行了，
/// 只是没有窗口可以接收消息。
///
/// # 路径解析
///
/// 命令框与引擎同目录部署（`bin/` 下两个 exe 并列）。
/// 用 `current_exe()` 的父目录而不是当前工作目录 —— 后者取决于谁启动的引擎。
///
/// # 幂等
///
/// 已在运行就什么都不做。多实例会让 `FindWindowW` 找到其中一个，
/// 消息发错进程。
///
/// # 返回
///
/// - [`EnsureOutcome::AlreadyRunning`]：窗口已在运行，可 `show()`；
/// - [`EnsureOutcome::Started`]：刚发起启动、窗口尚未建立，本轮不要 `show()`；
/// - [`EnsureOutcome::CoolingDown`]：启动冷却中，本次未重复拉起；
/// - `Err`：路径非法/缺失或 `ShellExecute` 失败（不消耗冷却，可立刻重试）。
pub fn ensure_running() -> Result<EnsureOutcome, String> {
    ensure_running_from(None)
}

/// 同 [`ensure_running`]，但可指定命令框 exe 路径。
///
/// 默认实现只在引擎自身目录找 `KeyFlux-CommandInput.exe`；
/// 开发时引擎跑在 `target\release\` 而命令框构建到别处，需要显式指定。
pub fn ensure_running_from(exe_path: Option<&str>) -> Result<EnsureOutcome, String> {
    // 已经能查到窗口 = 已在运行
    if find_command_box().is_some() {
        return Ok(EnsureOutcome::AlreadyRunning);
    }

    // 先校验路径再占冷却：缺文件不白封 8 秒，恢复 exe 后可立即重试。
    let cmd_input = resolve_command_input_exe(exe_path)?;
    if !cmd_input.exists() {
        return Err(format!("命令框不存在: {}", cmd_input.display()));
    }

    let Some(reservation) = SPAWN_COOLDOWN.try_acquire() else {
        // 冷却中：说明刚拉过一个，正在建窗。不报错，让调用方稍后重试。
        return Ok(EnsureOutcome::CoolingDown);
    };

    // 用 shell_execute 而不是 CreateProcess：
    // 前者已在本 crate 里实现并测过，且不需要再引 Win32 进程 API。
    // 失败时 `?` 提前返回，reservation 的 Drop 自动归还冷却槽。
    crate::winexec::shell_execute(&cmd_input.to_string_lossy(), None)
        .map_err(|e| format!("启动命令框失败: {e}"))?;
    reservation.commit();
    Ok(EnsureOutcome::Started)
}

/// 读命令框当前文本（`WM_GETTEXT` 读回通道）。
///
/// # 为什么这条消息能读到文本
///
/// 命令框窗口的标题恒为一个空格（`command-input/src/config.rs:13` 的 R4/R19），
/// 原版对 `WM_GETTEXT` 一律 `DefWindowProcW`（文本只写不读）。
///
/// 2026-10-04 的 Rust 版**有意扩展**了它（`config.rs:34-37`、`wndproc.rs:8-9`）：
/// `WM_GETTEXT` 返回框内文本缓冲、`WM_GETTEXTLENGTH` 返回码元数。
/// 这不是原生控件行为，是两端约定的协议 —— 引擎靠它把「框里打了什么」读回来，
/// 显示与检索词天然一致。
///
/// # 跨进程
///
/// 命令框是独立进程，`WM_GETTEXT` 的缓冲区指针在**本进程**，
/// 系统会替我们做跨进程封送（`WM_GETTEXT` 是系统消息之一）。
/// 带超时的读回（主循环高频路径专用）。
///
/// # 为什么需要它（2026-12-05 用户反馈「搜索模式打字卡顿」）
///
/// `read_box_text` 用的是**无超时** `SendMessageW`，而它跑在**主循环**里
/// （`esearch_poll`，每 5ms 一轮）。命令框正在处理 0x40C 查询桥
/// 或做分层合成/绘制时，它的窗口过程要等 —— 主循环就在这两次
/// 跨进程调用上被堵住，而主循环是**全机键盘钩子的宿主**：
/// 堵住期间用户敲的键全部延迟，表现为「打字卡顿」。
///
/// 更糟的是 0x40C 桥自己也在 `SendMessageTimeout` 等命令框，
/// 两条链互相等待。
///
/// `None` = 超时或失败，调用方应**跳过本轮**（下轮自然重试），
/// 不要当成「文本变空了」—— 那会触发空查询、候选列表闪烁。
pub fn read_box_text_timeout(box_hwnd: HWND, timeout_ms: u32) -> Option<String> {
    use windows::Win32::UI::WindowsAndMessaging::{
        SendMessageTimeoutW, SMTO_ABORTIFHUNG, WM_GETTEXT, WM_GETTEXTLENGTH,
    };

    let mut len_out: usize = 0;
    let ok = unsafe {
        SendMessageTimeoutW(
            box_hwnd,
            WM_GETTEXTLENGTH,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            timeout_ms,
            Some(&mut len_out as *mut usize),
        )
    };
    // 0 = 超时 / 目标无响应 / 失败。
    if ok.0 == 0 {
        return None;
    }
    let n = len_out;
    if n == 0 {
        return Some(String::new());
    }
    // 🔴 超长文本返回 None（跳过本轮），不能返回 Some("")：
    //   函数契约写明「None = 超时或失败，调用方应跳过本轮，
    //   **不要当成『文本变空了』**—— 那会触发空查询、候选列表闪烁」。
    //   `esearch_poll` 按契约把 Some("") 当真实文本 ⇒ on_query_synced("")
    //   ⇒ 空查询 ⇒ 列表被清空。触发条件：粘贴 >8192 字符。
    if n > 8192 {
        return None;
    }
    let mut buf = vec![0u16; n + 1];
    let mut copied: usize = 0;
    let ok2 = unsafe {
        SendMessageTimeoutW(
            box_hwnd,
            WM_GETTEXT,
            WPARAM(buf.len()),
            LPARAM(buf.as_mut_ptr() as isize),
            SMTO_ABORTIFHUNG,
            timeout_ms,
            Some(&mut copied as *mut usize),
        )
    };
    if ok2.0 == 0 {
        return None;
    }
    let got = copied.min(n);
    Some(String::from_utf16_lossy(&buf[..got]))
}

pub fn read_box_text(box_hwnd: HWND) -> String {
    use windows::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_GETTEXT, WM_GETTEXTLENGTH};

    // 先问长度，再分配。
    let len = unsafe { SendMessageW(box_hwnd, WM_GETTEXTLENGTH, Some(WPARAM(0)), Some(LPARAM(0))) };
    let n = len.0 as usize;
    if n == 0 {
        return String::new();
    }
    // 防御异常长度：命令框正常不会有几万个字符。
    if n > 8192 {
        return String::new();
    }
    let mut buf = vec![0u16; n + 1];
    let copied = unsafe {
        SendMessageW(
            box_hwnd,
            WM_GETTEXT,
            Some(WPARAM(buf.len())),
            Some(LPARAM(buf.as_mut_ptr() as isize)),
        )
    };
    let got = (copied.0.max(0) as usize).min(n);
    String::from_utf16_lossy(&buf[..got])
}

/// 搜索模式激活（0x404）—— **同步版**，供钩子回调使用。
///
/// # 为什么必须是同步的
///
/// 0x404 在命令框侧要做 `SetForegroundWindow` + `SetFocus`
/// （`command-input/src/wndproc.rs:385`）。而 `SetForegroundWindow` 有**前台锁**：
/// 只有**当前前台进程**调用才生效。
///
/// `post()` 走 `PostMessageW` —— 投递完立即返回，命令框在稍后某个时刻才处理。
/// 那一刻引擎的钩子回调早已结束，前台锁已经不在我们手上，
/// `SetForegroundWindow` 静默失败，命令框拿不到焦点。
///
/// 实测证据（Round 92-93）：命令框 `IsWindowVisible=True` 但
/// `GetForegroundWindow() != 命令框`，随后打的字符落到别的前台窗口。
///
/// # 为什么在钩子回调里同步调用是安全的
///
/// `SendMessageTimeoutW` 带 300ms 上限与 `SMTO_ABORTIFHUNG`：
/// 命令框若卡住，系统会在超时后放弃，不会把钩子线程拖死。
/// 0x404 的处理只有两次 API 调用，正常在微秒级。
pub fn activate_search_sync() -> Result<(), String> {
    use windows::Win32::UI::WindowsAndMessaging::SendMessageTimeoutW;
    use windows::Win32::UI::WindowsAndMessaging::SMTO_ABORTIFHUNG;

    let hwnd = find_command_box().ok_or_else(|| "命令框未运行".to_string())?;
    let mut result: usize = 0;
    let ok = unsafe {
        SendMessageTimeoutW(
            hwnd,
            APP_SEARCH_ACTIVATE,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            300,
            Some(&mut result),
        )
    };
    if ok.0 == 0 {
        return Err("0x404 同步发送失败或超时".to_string());
    }
    Ok(())
}

/// 把命令框带到前台，并确认焦点真的在它身上。
///
/// # 为什么必须由**引擎**调用，不能让命令框自己做
///
/// `SetForegroundWindow` 有前台锁：只有**持有最近输入事件的进程**才有豁免。
///
/// AHK 版的注释把这条说得很透（`EverythingHost.ahk:440-445`）：
///
/// > 引擎的输入钩子收到了最近输入事件 ⇒ 引擎调 `SetForegroundWindow` 有权成功；
/// > 而命令框自身进程从未收到输入 ⇒ 它自己的 `SetForegroundWindow` 会被前台锁拒绝。
/// > （2026-10-04 用户实测「输入不了文字」的根因：0x404 只摘了 NOACTIVATE，
/// >  但框进程的前台锁豁免不存在，SetForegroundWindow 静默失败 → 键盘继续流向原窗口）
///
/// 所以 0x404 里命令框自己调 `SetForegroundWindow`（`wndproc.rs:385`）注定失败 ——
/// 这与同步还是异步无关，是**调用者用错了进程**。
///
/// # 三层兜底（对应 `CommandDisplay.ahk:172-206`）
///
/// 1. `SetForegroundWindow` —— 引擎在钩子回调里调用，有前台锁豁免
/// 2. `AttachThreadInput` + `SetFocus` —— 不受前台激活锁限制，跨线程强制焦点
/// 3. 回读确认 —— 用 `GetForegroundWindow` 验证，不假设成功
///
/// 返回 `true` 表示焦点已确认在命令框。
pub fn bring_to_foreground(box_hwnd: HWND) -> bool {
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowThreadProcessId, SetForegroundWindow};

    // ── 第 1 层：SetForegroundWindow
    unsafe {
        let _ = SetForegroundWindow(box_hwnd);
    }
    // 🔴 预算必须小：本函数在**钩子回调**里同步执行，
    //    而 `WH_KEYBOARD_LL` 回调跑在安装钩子的线程上 ——
    //    在这里阻塞 = 键盘卡住（`main.rs:1529` 的注释）。
    //
    //    120ms 是实测的激活延迟上界（`CommandDisplay.ahk:189` 说 NOACTIVATE
    //    窗口激活可能慢一拍）；两层合计 180ms，用户感觉不到，但也不会卡键。
    //
    //    Round 99 这里是 20×20 + 10×20 = 600ms —— 失败路径会让键盘停 0.6 秒。
    if wait_foreground(box_hwnd, 12, 10) {
        return true;
    }

    // ── 第 2 层：AttachThreadInput + SetFocus
    //
    // 不受前台激活锁限制：把本线程的输入队列附加到命令框线程，
    // 此时 SetFocus 才允许跨线程设置焦点。用完立即 detach ——
    // 不 detach 会让两个线程共享输入队列，键鼠事件会串。
    unsafe {
        let mut pid = 0u32;
        let target_tid = GetWindowThreadProcessId(box_hwnd, Some(&mut pid));
        let cur_tid = GetCurrentThreadId();
        if target_tid != 0 && target_tid != cur_tid {
            let attached = AttachThreadInput(cur_tid, target_tid, true).as_bool();
            if attached {
                let _ = SetFocus(Some(box_hwnd));
                let _ = AttachThreadInput(cur_tid, target_tid, false);
            }
        } else {
            // 同线程（不该发生：命令框是独立进程），直接 SetFocus。
            let _ = SetFocus(Some(box_hwnd));
        }
    }

    wait_foreground(box_hwnd, 6, 10)
}

/// 轮询等命令框成为前台窗口。
///
/// `tries` 次 × `interval_ms` 毫秒。NOACTIVATE 窗口的激活可能慢一拍
/// （`CommandDisplay.ahk:189` 的注释），所以要等而不是假设立即成功。
fn wait_foreground(box_hwnd: HWND, tries: u32, interval_ms: u64) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    for _ in 0..tries {
        if unsafe { GetForegroundWindow() } == box_hwnd {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(interval_ms));
    }
    // 最后一次回读：循环里已经 sleep 过，这里不再等。
    let fg = unsafe { GetForegroundWindow() };
    fg == box_hwnd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_constants_match_command_input_crate() {
        // 逐条对照 command-input/src/config.rs，写错一个值就是另一条消息。
        assert_eq!(APP_SHOW, 0x0401);
        assert_eq!(APP_HIDE, 0x0402);
        assert_eq!(APP_CANCEL, 0x0403);
        assert_eq!(APP_SEARCH_ACTIVATE, 0x0404);
        assert_eq!(APP_SEARCH_STATE, 0x0405);
    }

    #[test]
    fn window_class_is_exact() {
        // 类名烧录在 exe 里，写错就是永远找不到窗口。
        assert_eq!(WINDOW_CLASS, "MyKeymap_Command_Input");
    }

    /// 冷却过门：已 commit 的首次启动在窗口内拒绝，窗口结束后允许。
    #[test]
    fn spawn_cooldown_allows_then_cools_down_until_window_ends() {
        use std::time::{Duration, Instant};
        let cd = SpawnCooldown::new();
        let t0 = Instant::now();
        let win = Duration::from_secs(8);

        let first = cd.try_acquire_at(t0, win).expect("首次应允许启动");
        first.commit();

        assert!(
            cd.try_acquire_at(t0 + Duration::from_secs(1), win)
                .is_none(),
            "冷却期内不得重复拉起"
        );
        assert!(
            cd.try_acquire_at(t0 + win, win).is_some(),
            "冷却窗口结束后应允许再次启动"
        );
    }

    /// 失败归还：未 commit 的凭据 Drop 后立即允许重试（不被失败白封 8 秒）。
    #[test]
    fn spawn_cooldown_releases_uncommitted_reservation() {
        use std::time::{Duration, Instant};
        let cd = SpawnCooldown::new();
        let t0 = Instant::now();
        let win = Duration::from_secs(8);

        {
            let r = cd.try_acquire_at(t0, win).expect("首次应允许启动");
            drop(r); // 模拟路径缺失 / ShellExecute 失败提前返回
        }
        assert!(
            cd.try_acquire_at(t0 + Duration::from_millis(1), win)
                .is_some(),
            "失败路径不得消耗冷却"
        );
    }
}
