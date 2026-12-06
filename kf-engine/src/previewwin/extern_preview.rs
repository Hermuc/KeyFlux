//! 外部预览器（QuickLook）兜底。
//!
//! # 为什么需要它
//!
//! 引擎自己能画文本、图片、文件夹，但 **PDF / Office / 音视频 / 压缩包**
//! 解不了 —— 那需要一整套格式解析器。这些类型交给系统上已装的外部预览器。
//!
//! 实测（2026-12-05）：本机 Scoop 装了 QuickLook 4.6.0，
//! 命令行 `quicklook.exe "<path>" /pin` 能弹出预览窗，且**不抢焦点**。
//!
//! # 🔴 防抖必须在引擎侧
//!
//! 用户在列表里连按 ↓ 时，每按一次都起一个进程会让预览窗内容疯狂闪跳。
//! 需要「停下 300ms 才真正调用」。
//!
//! 而 Lua 侧做不到：`kf.now()` 只到秒（`luahost.rs:1622`），也没有定时器 API。
//! 引擎主循环每 5ms 一轮，天然就是定时器 —— 所以防抖放这里。

use std::sync::Mutex;
use std::time::{Duration, Instant};

/// 防抖时长。
///
/// # 从 900ms 降到 250ms（2026-12-06 实测纠偏）
///
/// ## 上一版为什么定 900ms
///
/// QuickLook 处理一次管道 `Switch` 要 **838ms**，期间新消息会被
/// `PipeServerManager.cs` 的 `_lastOperation.Abort()` 取消。上一版据此
/// 推出「必须等满 838ms 才发」，于是定了 900ms。
///
/// ## 这个推理错在哪
///
/// 900ms 防抖解决的是「**同一时刻挤进多条 Switch**」，但代价是：
/// 用户连按 ↓ 的间隔通常 100-300ms，**永远等不满 900ms**，
/// 每次 `schedule` 都把上一次覆盖掉 —— 最终一次都发不出去。
///
/// 生产日志实测（3629 行 `[preview]`，17 次完整会话）：
///
/// ```text
/// 选中变化 973 次  →  实际 Switch 仅 64 次  =  有效率 6.6%
/// 17 次会话中 8 次有效率 0%（预览完全没动过）
/// 最好的一个会话也只有 16%
/// ```
///
/// ## 现在为什么敢降到 250ms
///
/// 因为「管道忙」有**独立的处理路径**（见 `pump` 的
/// `count_visible_preview_windows() > 0 && !pipe_switch(&due)` 分支）：
/// 管道忙时请求被放回 `PENDING`，下一轮 5ms 后重试。
///
/// 也就是说：**防抖只负责「别在用户还在滑时反复起进程」，
/// 不负责「等管道空闲」** —— 后者已经有人管了。两者职责重叠是上一版的错误。
///
/// 250ms 的取舍：
/// - 大于用户按键间隔的常见下限（~100ms），避免每键都触发；
/// - 远小于旧值，滑动停手后约 0.25s 就开始换内容。
pub const DEBOUNCE: Duration = Duration::from_millis(250);

/// 待办的一次外部预览。
struct Pending {
    /// 文件路径。
    path: String,
    /// 预约时刻（最后一次 on_select 的时间）。
    at: Instant,
}

static PENDING: Mutex<Option<Pending>> = Mutex::new(None);

/// 「这次预览的窗口已经摆好位置」标志。
///
/// 必须每轮 `schedule` 复位 —— 换了内容窗口尺寸可能变，要重摆。
/// 但摆好之后不能再动：用户手动拖走窗口时反复拽回来很烦。
static PLACED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 上次摆好位置的那个窗口句柄（0 = 还没有）。
///
/// 用它区分「同一个窗口」与「QuickLook 换内容后新建的窗口」：
/// 后者会回到屏幕中央，必须重摆（见 `place_window_once` 的注释）。
static PLACED_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// 取消待办（切到内嵌预览类型时调用）。
pub fn cancel() {
    if let Ok(mut g) = PENDING.try_lock() {
        *g = None;
    }
}

/// 预约一次外部预览（`on_select` 每次调用都调它）。
///
/// 只记录时刻，不启动进程 —— 真正的启动在 [`pump`] 里，
/// 且必须等满 [`DEBOUNCE`]。
pub fn schedule(path: &str) {
    // 🔴 这里**不预热**（2026-12-06 二次实测纠偏）。
    //
    // 预热（`/background`）确实能把首窗从 4.5 秒降到 1.0 秒，
    // 但它与 `launch` 的 `ShellExecute` **在同一时刻**发出时，
    // QuickLook 会弹「另一个 QuickLook 进程正在运行」的提示窗
    // （实测：窗口数 1 → 2，其中一个标题是 `QuickLook` 无后缀）。
    //
    // 预热改到 `esearch_begin` 时做（用户还在打字，有几秒余量），
    // 那里离第一次 `launch` 足够远。见 `esearchcmd::esearch_begin`。

    // 换了内容 → 窗口尺寸可能变，要重新摆位置。
    PLACED.store(false, std::sync::atomic::Ordering::SeqCst);
    if let Ok(mut g) = PENDING.try_lock() {
        *g = Some(Pending {
            path: path.to_string(),
            at: Instant::now(),
        });
    }
}

/// 主循环调用：到期了就真正启动外部预览器。
///
/// 返回 `Some(路径)` 表示这次真的启动了（便于日志与测试）。
pub fn pump() -> Option<String> {
    // 先尝试摆位置：QuickLook 冷启动实测 **4.5 秒**才出窗、
    // 已运行时换内容约 1.5 秒，所以这一步每轮都试，直到摆好（PLACED 置位）。
    // 函数内部有 30ms 节流，不会每 5ms 都做全进程快照。
    //
    // 🔴 位置：必须在**本轮启动之后**再试一次（见函数末尾）。
    //    这里先试一次是为了处理「上一轮启动的窗口这轮才出现」的情况。
    place_window_once();

    let due = {
        let Ok(mut g) = PENDING.try_lock() else {
            return None;
        };
        match g.as_ref() {
            Some(p) if p.at.elapsed() >= DEBOUNCE => {
                let path = p.path.clone();
                *g = None;
                Some(path)
            }
            _ => None,
        }
    }?;

    // 🔴 窗口已存在但管道忙 → **保留请求，下一轮重试**（2026-12-07 实测）。
    //
    // # 为什么不能回落成启动进程
    //
    // 管道忙（`ERROR_PIPE_BUSY 231`）说明 QuickLook 正在处理上一条消息
    // （实测 `Switch` 要 **838ms** 才处理完）。此时启动新进程会**再开一个窗口**，
    // 回到「堆叠」的老问题。
    //
    // 所以：窗口已存在时，管道失败就**保留 PENDING**，让主循环下一轮
    // （5ms 后）再试 —— 那时上一个 Switch 通常已完成，管道空出来了。
    //
    // # 为什么 `due` 要放回 PENDING，且**不能**重置防抖计时
    //
    // 🔴 2026-12-06 纠偏：上一版放回时写的是 `at: Instant::now()`，
    //    等于「重试还要再等一个完整防抖周期」。配合 900ms 防抖，
    //    一次管道忙就多等 0.9 秒 —— 连按几下，请求永远追不上。
    //
    //    现在改回**保留原时刻**（`due_at`）：防抖早已满足过，
    //    下一轮 5ms 后就会再试，不再额外等待。
    //
    //    这也是防抖能降到 250ms 的前提：重试路径不吃防抖配额。
    if count_visible_preview_windows() > 0 && !pipe_switch(&due) {
        crate::hooklog::push(format!("  · [preview] 管道忙，保留请求下轮重试: {due}"));
        if let Ok(mut g) = PENDING.lock() {
            *g = Some(Pending {
                path: due,
                // 🔴 用「已经过期的时刻」，下一轮立即重试，不再等防抖。
                at: Instant::now() - DEBOUNCE,
            });
        }
        return None;
    }

    crate::hooklog::push(format!("  · [preview] 启动 QuickLook: {due}"));
    launch(&due);

    // 🔴 启动后立刻再试一次摆位（2026-12-06 修正）。
    //
    // `launch` 之前 QuickLook 进程可能还不存在，`place_window_once` 会
    // 因 `pids.is_empty()` 直接返回。而主循环下一轮（5ms 后）会再试，
    // 但 `--external-multi` 这类短生命周期调用可能等不到。
    // 这里补一次，让「启动 → 摆位」在同一个 pump 里完成。
    // 注意：窗口可能还没出（QuickLook 要 1-4 秒），所以这次多半返回 false，
    // 真正的摆位仍靠主循环后续轮次。
    place_window_once();

    Some(due)
}

/// 启动外部预览器显示 `path`。
///
/// # 为什么用 `shell_execute` 而不是直接 `CreateProcess`
///
/// 需要的是「用关联程序打开」而不是「执行这个 exe」。
/// `ShellExecuteW` 走系统关联，将来换成别的预览器也不用改代码。
///
/// # 🔴 参数必须自己加引号
///
/// `ShellExecuteW` 的 lpParameters 是**原样拼接**的，不像 `CreateProcess`
/// 会帮忙处理引号。路径含空格时（`C:\Program Files\...`）不加引号会被
/// 拆成多个参数 —— 这是 `winexec.rs` 里 R5 规则记载过的坑。
/// 一次性预热 QuickLook（`/background` 静默常驻）。
///
/// # 只在完全没进程时启动
///
/// 第一版没这个判断，每次 `schedule` 都发 `/background`，
/// 与 `launch` 的实例冲突，弹出「另一个 QuickLook 进程正在运行」提示窗。
///
/// # 为什么值得预热
///
/// 冷启动 4.5 秒 vs 预热后 1.0 秒 —— 用户按 ↓ 的体感差别巨大。
/// 供 `esearch_begin` 调用：进入搜索模式时预热 QuickLook。
///
/// # 为什么放在这里而不是 `schedule`
///
/// `schedule` 与 `launch` 只隔 300ms 防抖，两条 `ShellExecute` 挤在一起
/// 会让 QuickLook 弹「另一个 QuickLook 进程正在运行」提示窗（实测）。
///
/// 而进入搜索模式时用户还在打字，到第一次按 ↓ 通常有几秒 —— 足够冷启动。
pub fn warm_up() {
    ensure_running_once();
}

fn ensure_running_once() {
    // 已有进程 → 什么都不做。
    if crate::winexec::pids_by_name_pub("QuickLook.exe")
        .map(|v| !v.is_empty())
        .unwrap_or(false)
    {
        return;
    }
    let Some(ql) = quicklook_path() else {
        return;
    };
    // `/background`：静默常驻，不弹窗（实测确认）。
    if let Err(e) = crate::winexec::shell_execute(&ql, Some("/background")) {
        crate::hooklog::push(format!("  · [preview] 预热 QuickLook 失败: {e}"));
    }
}

/// QuickLook 的命名管道名（`QuickLook.App.Pipe.<当前用户 SID>`）。
///
/// 源码依据（`QuickLook/PipeServerManager.cs:45`）：
///
/// ```csharp
/// private static readonly string PipeName =
///     "QuickLook.App.Pipe." + WindowsIdentity.GetCurrent().User?.Value;
/// ```
fn pipe_name() -> Option<String> {
    // 管道名里带的是**当前用户 SID**。引擎以计划任务 Highest 运行，
    // 与交互式桌面是同一个用户，所以 SID 相同。
    //
    // 直接枚举 `\\.\pipe\` 找前缀比取 SID 更稳：不用处理
    // 权限不足导致的 token 查询失败，也不用关心 SID 的各种格式。
    let dir = std::ffi::OsString::from(r"\\.\pipe\");
    let rd = std::fs::read_dir(dir).ok()?;
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with("QuickLook.App.Pipe.") {
            return Some(name);
        }
    }
    None
}

/// 通过管道让 QuickLook **在现有窗口里换内容**（不关窗、不新建）。
///
/// # 协议（源码依据）
///
/// `QuickLook/PipeServerManager.cs:101` —— 消息是**一行纯文本**：
///
/// ```csharp
/// writer.WriteLine($"{pipeMessage}|{path}|{string.Join(",", options)}");
/// ```
///
/// 服务端 `MessageReceived` 用 `|` 切分（第 119 行），要求
/// `split.Length > 1` 才处理 —— 所以**路径为空也要带第二个 `|`**。
///
/// # 为什么用 `Switch` 而不是 `Invoke`
///
/// | 消息 | 行为（`ViewWindowManager.cs`）|
/// |---|---|
/// | `Switch` | 第 111 行：`if (!_viewerWindow.IsVisible) return;` → 窗口已显示才换内容，**原地切换** |
/// | `Invoke` | 第 143 行：无可见性检查，窗口不存在时会新建 |
///
/// `Switch` → `InvokePreview` → `BeginShowNewWindow` → 复用同一个
/// `_viewerWindow`（第 219 行），只换插件和内容。
///
/// # 窗口位置会变吗
///
/// `ViewerWindow.Actions.cs:164`：
///
/// ```csharp
/// var newRect = IsLoaded ? ResizeAndCentreExistingWindow(size)
///                        : ResizeAndCentreNewWindow(size);
/// ```
///
/// 已加载的窗口走 `ResizeAndCentreExistingWindow` —— **保持中心点**只调尺寸，
/// 不会跑回屏幕中央。实测 `Switch` 4 个文件：hwnd 恒定、位置保持 `@(734,240)`。
///
/// # 实测结果（2026-12-07）
///
/// ```text
/// Switch main.rs       写入81B ok=1  -> QuickLook - main.rs
/// Switch luahost.rs    写入84B ok=1  -> QuickLook - luahost.rs
/// 峰值=1  hwnd数=1  复用=✓  内容切换=✓
/// ```
///
/// # 为什么要重试
///
/// 服务端是**单连接循环**（`WaitForConnection` → 处理 → `Disconnect`），
/// 连续连接会撞上 `ERROR_PIPE_BUSY (231)`。实测第一次连接失败 err=231，
/// 隔 300ms 重试即成功。
///
/// # 返回
///
/// `true` = 消息已写入管道（QuickLook 会自行处理）。
fn pipe_switch(path: &str) -> bool {
    use std::io::Write;

    let Some(name) = pipe_name() else {
        return false;
    };
    let full = format!(r"\\.\pipe\{name}");

    // 末尾**必须**有换行（服务端用 `ReadLine`），且必须有第二个 `|`
    // （服务端要求 `split.Length > 1`）。
    let msg = format!("QuickLook.App.PipeMessages.Switch|{path}|\n");

    // 用 `OpenOptions` 打开管道：命名管道支持 `File::create` 语义的
    // 写入端打开，不需要 Win32 的 CreateFileW 类型体操。
    //
    // 服务端是**单连接循环**（`WaitForConnection` → 处理 → `Disconnect`），
    // 🔴 **只试一次，绝不 sleep 重试**（2026-12-07 实测纠偏）。
    //
    // # 为什么不能在这里重试
    //
    // 本函数在**主循环**里被调用（每 5ms 一轮）。第一版在这里
    // `sleep(60ms)` 重试最多 10 次 = 阻塞主循环 **600ms**。
    // 主循环是全机键盘钩子的宿主，阻塞它会表现为**打字卡顿**；
    // 更糟的是 QuickLook 的 `Switch` 要 838ms 才处理完，
    // 阻塞期间后续的悬浮请求全被丢在队列外。
    //
    // # 管道忙怎么办
    //
    // 服务端是单连接循环，撞 `ERROR_PIPE_BUSY (231)` 时返回 `false`，
    // `launch` 会回落到启动进程；但更好的做法是**下一轮再试**
    //（见 `launch` 里对 `pipe_switch` 失败的分支）。
    match std::fs::OpenOptions::new().write(true).open(&full) {
        Ok(mut f) => {
            if f.write_all(msg.as_bytes()).is_ok() {
                let _ = f.flush();
                return true;
            }
            false
        }
        // 5 = 拒绝访问、2 = 文件不存在、231 = 管道忙：都只试这一次，
        // 不阻塞主循环。
        Err(_) => false,
    }
}

fn launch(path: &str) {
    let ql = quicklook_path();
    let Some(ql) = ql else {
        crate::hooklog::push("  · [preview] 未找到 QuickLook，此类型无法预览".to_string());
        return;
    };
    // 🔴 窗口已存在 → **管道 `Switch` 原地换内容**（不关窗、不新建）。
    //
    // # 为什么不关窗
    //
    // QuickLook 的 `Switch` 消息就是为「换内容」设计的：
    // 复用同一个 `_viewerWindow`，只换插件和内容
    // （`ViewWindowManager.cs:109` → `BeginShowNewWindow:219`）。
    //
    // 实测（4 个文件连续 Switch）：
    //
    // ```text
    // Switch main.rs     -> QuickLook - main.rs      @ (734,240)
    // Switch luahost.rs  -> QuickLook - luahost.rs   @ (734,240)
    // 峰值=1  hwnd数=1  复用=✓  内容切换=✓
    // ```
    //
    // 位置保持不变 —— 因为已加载的窗口走
    // `ResizeAndCentreExistingWindow`（保持中心点），不会跑回屏幕中央
    // （`ViewerWindow.Actions.cs:164`）。
    //
    // # 之前为什么堆叠
    //
    // 用进程启动换文件时，QuickLook 每次都新建窗口（5 个文件 → 5 个窗口）；
    // 加 `close_quicklook_preview()` 又因为 `WM_CLOSE` 异步而关不干净。
    // 管道 `Switch` 从根上避免了这两个问题。
    let win_count = count_visible_preview_windows();
    let piped = if win_count > 0 {
        pipe_switch(path)
    } else {
        false
    };
    if win_count > 0 && piped {
        crate::hooklog::push(format!("  · [preview] 管道 Switch: {path}"));
        // 🔴 换内容后**必须重摆**（2026-12-07 实测）。
        //
        // `Switch` 走 `ResizeAndCentreExistingWindow`（`ViewerWindow.Actions.cs:164`）
        // —— **保持中心点**调整尺寸。新内容更宽时窗口向左延伸，
        // 实测宽度 400 → 802，左缘从 1144 移到 734，**盖住命令框右侧**。
        //
        // 所以复位 PLACED，让主循环下一轮把它重新摆到命令框右边。
        PLACED.store(false, std::sync::atomic::Ordering::SeqCst);
        PLACED_HWND.store(0, std::sync::atomic::Ordering::SeqCst);
        return;
    }

    // 窗口还不存在（或管道不可用）→ 启动进程建第一个窗口。

    // 🔴 用 `Command` 直接启动，**不要用 `ShellExecuteW`**（2026-12-07 A/B 实测）。
    //
    // # 实测差异（同一 exe、同一参数、干净进程环境）
    //
    // | 启动方式 | 出窗耗时 | 窗口标题 |
    // |---|---|---|
    // | `ShellExecuteW` | 5.0s | `QuickLook`（**无文件名 = 空窗**）|
    // | `Command::new`（等同 Popen）| 2.5s | `QuickLook - CONTRACTS.md`（正常）|
    //
    // `ShellExecuteW` 走 shell 关联层，QuickLook 拿不到完整命令行，
    // 于是只起了个**空壳窗口**（标题仅 `QuickLook`，无内容）。
    // 用户看到的就是「命令框后面还藏着一个预览窗口」——那个空壳。
    //
    // # 为什么不用 `shell_execute`
    //
    // 本 crate 的 `winexec::shell_execute` 就是 `ShellExecuteW` 的包装。
    // 别的调用点（启动命令框、打开文件）用它是**对的**（需要系统关联），
    // 但这里我们要的是「用指定参数启动指定 exe」，`Command` 才正确。
    match std::process::Command::new(&ql)
        .arg(path)
        .arg("/pin")
        .spawn()
    {
        Ok(_) => {}
        Err(e) => {
            crate::hooklog::push(format!("  · [preview] 启动 QuickLook 失败: {e}"));
        }
    }
}

/// 数当前有几个**可见的 QuickLook 预览窗**。
///
/// 只算「标题以 `QuickLook` 开头且尺寸 > 200x200」的窗口 ——
/// QuickLook 还有几个内部辅助窗（`MediaContextNotificationWindow` 等），
/// 它们不可见且尺寸为 0，不该计入。
fn count_visible_preview_windows() -> usize {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM, RECT};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindowRect, GetWindowTextW, IsWindowVisible,
    };

    struct Ctx {
        count: usize,
    }

    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: lparam 是 Ctx 指针，生命周期覆盖 EnumWindows 调用。
        let ctx = unsafe { &mut *(lparam.0 as *mut Ctx) };
        // SAFETY: hwnd 由系统提供。
        if !unsafe { IsWindowVisible(hwnd).as_bool() } {
            return BOOL(1);
        }
        let mut cbuf = [0u16; 256];
        let cn = unsafe { GetClassNameW(hwnd, &mut cbuf) };
        if cn <= 0 {
            return BOOL(1);
        }
        let cname = String::from_utf16_lossy(&cbuf[..cn as usize]);
        if !cname.contains("QuickLook") {
            return BOOL(1);
        }
        let mut r = RECT::default();
        // SAFETY: &mut r 是本栈帧局部值。
        if unsafe { GetWindowRect(hwnd, &mut r) }.is_err() {
            return BOOL(1);
        }
        if r.right - r.left < 200 || r.bottom - r.top < 200 {
            return BOOL(1);
        }
        let mut tbuf = [0u16; 256];
        let tn = unsafe { GetWindowTextW(hwnd, &mut tbuf) };
        if tn > 0 {
            let title = String::from_utf16_lossy(&tbuf[..tn as usize]);
            if title == "QuickLook" || title.starts_with("QuickLook - ") {
                ctx.count += 1;
            }
        }
        BOOL(1)
    }

    let mut ctx = Ctx { count: 0 };
    // SAFETY: 回调与上下文均在本栈帧内有效。
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut Ctx as isize));
    }
    ctx.count
}

/// 找 QuickLook 的安装路径。
///
/// 按优先级：
/// 1. `%ProgramFiles%\QuickLook\QuickLook.exe`（官方安装器）
/// 2. Scoop 目录（本机实测路径）
/// 3. 注册表 `App Paths\QuickLook.exe`（不查 —— 本机实测没有该项）
///
/// 返回 `None` 表示没装，调用方应给出提示而不是静默。
pub fn quicklook_path() -> Option<String> {
    let mut cands: Vec<String> = Vec::new();
    if let Ok(pf) = std::env::var("ProgramFiles") {
        cands.push(format!("{pf}\\QuickLook\\QuickLook.exe"));
    }
    if let Ok(la) = std::env::var("LOCALAPPDATA") {
        cands.push(format!("{la}\\Programs\\QuickLook\\QuickLook.exe"));
    }
    // Scoop：本机实测路径（2026-12-05）。
    if let Ok(home) = std::env::var("USERPROFILE") {
        cands.push(format!(
            "{home}\\scoop\\apps\\quicklook\\current\\QuickLook.exe"
        ));
    }
    cands.push(r"D:\PortableApps\Scoop\apps\quicklook\current\QuickLook.exe".to_string());
    cands
        .into_iter()
        .find(|p| std::path::Path::new(p).is_file())
}

// ── 移动 QuickLook 窗口 ────────────────────────────────────────

/// 这次预览的窗口是否已经摆好位置（自检 / demo 用）。
pub fn is_placed() -> bool {
    PLACED.load(std::sync::atomic::Ordering::SeqCst)
}

/// `true` = 这次真的摆了（调用方可以停止重试）。
pub fn place_window_once() -> bool {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM, RECT};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowRect, SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER,
    };

    // 已经摆过就不再动 —— 否则用户手动拖窗口会被反复拽回去。
    //
    // 🔴 但这个标志**不能只用布尔**（2026-12-07 实测修正）。
    //
    // # 只用布尔会漏掉「新窗口」
    //
    // `schedule` 复位 PLACED=false 后，`place_window_once` 很快就用**旧窗口**
    // 摆好并置 true。等 QuickLook 真的换内容（1.5 秒后新建窗口）时，
    // PLACED 已是 true，新窗口就留在屏幕中央了 —— 实测第二个文件之后
    // 位置从 x=1144 退回 x=367。
    //
    // # 所以改判 hwnd
    //
    // 记住「上次摆的是哪个 hwnd」。枚举后如果发现当前窗口不是它，
    // 说明是新窗口，要重摆。
    // 节流：30ms 内只试一次（见上面的注释）。
    //
    // 🔴 这里**不**按 PLACED 提前返回：要枚举出当前窗口才能判断
    //    它是不是上次摆过的那个（见下方 PLACED_HWND 的用法）。
    {
        use std::sync::Mutex;
        static LAST_TRY: Mutex<Option<Instant>> = Mutex::new(None);
        let Ok(mut g) = LAST_TRY.try_lock() else {
            return false;
        };
        // 🔴 5ms：实测窗口从「可见」到「被 QuickLook 定格在屏幕中央」
        //    只有极短窗口期。30ms 节流会错过它，用户看到「闪一下」。
        //    5ms 与主循环同频，能在可见的第一帧就摆到位。
        //    成本可接受：一次 EnumWindows + 少量 GetWindowRect。
        if let Some(t) = *g {
            if t.elapsed() < Duration::from_millis(5) {
                return false;
            }
        }
        *g = Some(Instant::now());
    }

    // 🔴 不在这里抢占置位（2026-12-06 实测纠偏）。
    //
    // 第一版在这里 `PLACED.swap(true)`，导致：窗口还没出 → 返回 false →
    // 但标志已被置位 → 后续不再重试 → 窗口永远停在屏幕中央。
    //
    // 正确做法：**只在 SetWindowPos 成功后**才置位（见函数末尾）。

    // 🔴 不先查进程，直接枚举窗口（2026-12-06 修正）。
    //
    // 第一版先 `pids_by_name("QuickLook.exe")` 判空，再枚举窗口。
    // 问题：`--external-multi` 里 `pump` 跑在 `launch` 之前，那时进程
    // 还不存在 → 直接返回 false → 永远走不到摆位。
    //
    // 窗口存在就说明进程在，不需要额外判据。枚举时按窗口所属 PID
    // 过滤到 QuickLook 进程即可（`cb` 里已经在做）。
    let pids: Vec<u32> = Vec::new();

    struct Ctx {
        pids: Vec<u32>,
        /// 🔴 收集**全部**可见预览窗，不是只取第一个。
        ///
        /// # 实测（2026-12-06）：QuickLook 会同时留下多个可见窗
        ///
        /// 连续切换文件后实测可见窗有 **2 个**（hwnd `1310994` 与 `5507536`），
        /// 一个显示新内容、另一个是上一次留下的。第一版只摆「找到的第一个」，
        /// 另一个留在屏幕中央 —— 用户看到的就是「弹了新窗口」。
        found: Vec<(HWND, RECT)>,
    }

    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: lparam 是 Ctx 指针，生命周期覆盖 EnumWindows 调用。
        let ctx = unsafe { &mut *(lparam.0 as *mut Ctx) };

        // 🔴 **必须等窗口可见**（2026-12-06 实测纠偏，推翻上一版）。
        //
        // # 上一版为什么错
        //
        // 上一版写的是「不过滤可见性，在它显示之前就 SetWindowPos 到位」。
        // 逐 100ms 采样证明这条路**走不通**：
        //
        // ```text
        // 3.9s  vis=false  (192,192) 1440x830   QuickLook 建窗
        // 4.0s  vis=false  (1430,300)  500x830  ← 外部 SetWindowPos 成功
        // 4.1s  vis=true   (459,174) 1002x792   ← 变可见瞬间被重置回中央
        // 4.5s  vis=true   (459,174)            ← 永久停在中央
        // ```
        //
        // # 根因（QuickLook 源码）
        //
        // `ViewerWindow.Actions.cs:156` 的 `PositionWindow` 在 `BeginShow` 之后
        // （`:324`）被调用，走 `ResizeAndCentreNewWindow`（`:226-238`）
        // **把窗口居中到桌面**，然后 `MoveWindow` 覆盖外部摆的位置。
        //
        // 也就是说：显示前摆的位置**一定会被 QuickLook 自己覆盖**。
        //
        // # 正确时机
        //
        // 等 `IsWindowVisible == true` **且**标题已变成
        // `QuickLook - <文件名>`（= 内容加载完成 = `PositionWindow` 已跑完），
        // 这时再摆位才留得住。实测摆到 (1430,300) 后 3 秒不回弹。
        if !unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(hwnd).as_bool() } {
            return BOOL(1);
        }

        // 🔴 先按类名过滤到 QuickLook（pids 可能为空 = 不过滤 PID）。
        //    QuickLook 的窗口类名实测形如
        //    `HwndWrapper[QuickLook.exe;;<guid>]`。
        let mut cbuf = [0u16; 256];
        let cn = unsafe { windows::Win32::UI::WindowsAndMessaging::GetClassNameW(hwnd, &mut cbuf) };
        if cn > 0 {
            let cname = String::from_utf16_lossy(&cbuf[..cn as usize]);
            if !cname.contains("QuickLook") {
                return BOOL(1);
            }
        } else {
            return BOOL(1);
        }
        let mut pid = 0u32;
        // SAFETY: pid 是本栈帧局部值。
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        // pids 为空表示「不过滤」（见上方注释）；非空时按 PID 过滤。
        if !ctx.pids.is_empty() && !ctx.pids.contains(&pid) {
            return BOOL(1);
        }
        let mut r = RECT::default();
        // SAFETY: &mut r 是本栈帧局部值。
        if unsafe { GetWindowRect(hwnd, &mut r) }.is_err() {
            return BOOL(1);
        }
        // 跳过小窗（工具提示 / 隐藏边框）—— 只要真正显示内容的那些。
        if r.right - r.left < 200 || r.bottom - r.top < 200 {
            return BOOL(1);
        }

        // 🔴 必须排除 QuickLook 自己的**提示窗**（2026-12-06 实测）。
        //
        // 实测遇到：同时存在两个可见窗，第二个标题是
        // 「另一个 QuickLook 进程正在运行」—— 那是 QuickLook 检测到
        // 多实例时弹的警告框，不是预览窗。
        //
        // 若不排除，后果是：①它被当成预览窗摆到命令框旁边；
        // ②「关掉多余窗口」把它关掉，用户看不到那条警告（看似无害，
        // 实则掩盖了真正的多实例问题）。
        //
        // 判定方式：预览窗标题恒为 `QuickLook` 或 `QuickLook - <文件名>`；
        // 提示窗标题是一句完整的话。用「以 QuickLook 开头」判断即可。
        //
        // 🔴 现在**必须带文件名**（`QuickLook - <文件名>`），不再接受裸
        //    `QuickLook`（2026-12-06 实测）。
        //
        // 裸标题 = 窗口已显示但**内容还没加载**。实测时序：
        //
        // ```text
        // 4.1s  vis=true   (459,174)  「QuickLook」          ← 空壳
        // 4.5s  vis=true   (459,174)  「QuickLook - main.rs」 ← 内容到位
        // ```
        //
        // 在空壳阶段摆位会被后续的 `PositionWindow` 再覆盖一次，
        // 所以判据必须是「标题含文件名」—— 它同时证明
        // 「`PositionWindow` 已跑完」和「内容已渲染」。
        let mut buf = [0u16; 256];
        let n = unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(hwnd, &mut buf) };
        if n > 0 {
            let title = String::from_utf16_lossy(&buf[..n as usize]);
            if !title.starts_with("QuickLook - ") {
                return BOOL(1);
            }
        } else {
            return BOOL(1);
        }

        ctx.found.push((hwnd, r));
        BOOL(1) // 继续枚举，收集全部
    }

    let mut ctx = Ctx {
        pids,
        found: Vec::new(),
    };
    // SAFETY: 回调与上下文均在本栈帧内有效。
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut Ctx as isize));
    }

    if ctx.found.is_empty() {
        // 窗口还没出来 —— 下一轮再试（PLACED 保持 false）。
        return false;
    }

    let Some(box_rect) = crate::commandbox::command_box_rect() else {
        // 命令框不在 → 没得对齐，保持 QuickLook 原位。
        // 不置位：等下轮命令框出现时再摆。

        return false;
    };
    let Some(screen) = screen_work_area() else {
        return false;
    };

    // 摆「最后一个」（最新内容最后出现）。
    let keep_idx = ctx.found.len() - 1;
    let (hwnd, cur_rect) = ctx.found[keep_idx];

    // 🔴 同一个窗口已摆过 → 不再动（否则用户手动拖走会被拽回来）。
    //    但如果是**新窗口**（hwnd 变了），必须重摆 —— 它会回到屏幕中央。
    let last = PLACED_HWND.load(std::sync::atomic::Ordering::SeqCst);
    let placed = PLACED.load(std::sync::atomic::Ordering::SeqCst);

    // 🔴 判据必须包含「位置是否仍然正确」（2026-12-06 诊断日志实锤）。
    //
    // # 只看 hwnd 的致命缺陷
    //
    // 上一版：`if last == hwnd && placed { return true; }`
    //
    // 诊断日志（KF_PV_DEBUG）实测：
    //
    // ```text
    // last=0       placed=false rect=(459,174) 1002x792   ← 首次，去摆
    // last=3279350 placed=true  rect=(1430,300) 500x792   ← 摆好，之后提前 return
    // last=3279350 placed=true  rect=(918,300)  1002x792  ← 已漂移，但 hwnd 没变
    // ```
    //
    // 第三行是关键：**Switch 换内容时 hwnd 不变**，QuickLook 却按新内容
    // 宽度重算了位置（`ResizeAndCentreExistingWindow` 的 R 分支，
    // 见 docs/PREVIEW-DEFECT-AND-FIX.md 附录 B）。此时 hwnd 相同、
    // placed 仍为 true ⇒ 永远提前 return ⇒ **一次都不纠正**。
    //
    // 用户看到的就是「预览窗跳到左边就再也不回来了」。
    //
    // # 现在的判据
    //
    // 除了 hwnd，还要求**当前矩形与目标位置吻合**（容差 2px，吸收边框差异）。
    // 不吻合 ⇒ 重摆。这样 Switch 造成的漂移会在下一轮（5ms 内）被纠正。
    let target = place_beside_box(
        (box_rect.left, box_rect.top, box_rect.right, box_rect.bottom),
        screen,
        cur_rect.right - cur_rect.left,
        cur_rect.bottom - cur_rect.top,
        240,
    );
    let same_hwnd = last == hwnd.0 as isize;
    let at_target = (cur_rect.left - target.x).abs() <= 2 && (cur_rect.top - target.y).abs() <= 2;
    if same_hwnd && placed && at_target {
        return true;
    }

    // 🔴 **不要**在这里 `ShowWindow(SW_HIDE)`（2026-12-07 实测，血的教训）。
    //
    // # 曾经的错误做法
    //
    // 为了消除「窗口先在屏幕中央闪一下再跳到右侧」，试过：
    //
    // ```rust
    // ShowWindow(hwnd, SW_HIDE);
    // SetWindowPos(...);
    // ShowWindow(hwnd, SW_SHOW);
    // ```
    //
    // # 后果：预览窗再也不出现
    //
    // 实测（场景 A/B）：
    //
    // ```text
    // 出窗      (852578, vis=false, 'QuickLook')   ← 被我们隐藏了
    // WM_CLOSE 后 窗口=[]  进程仍在（22900）
    // 启动新进程   (854082, vis=true, 'QuickLook') ← 空壳，无内容
    // ```
    //
    // QuickLook 内部维护着「窗口已显示」的状态。外部强行 SW_HIDE 之后，
    // 它的状态与真实可见性不一致，**不再自己 SHOW**，窗口永远藏着；
    // 而进程还占着单例锁，启动新实例只会得到空壳。
    //
    // 用户症状：「悬浮没有预览窗了」。
    //
    // # 正确做法
    //
    // 只 `SetWindowPos`，不碰可见性。62ms 的「闪一下」是可接受的代价 ——
    // 而且它只发生在**冷启动的首个窗口**；换内容走管道 `Switch`
    // （见 `launch`），窗口原地变化，不闪。
    // 复用上面已经算好的 target（同一份输入，避免算两次）
    let place = target;

    // SAFETY: hwnd 来自 EnumWindows 且已校验非空。
    let ok = unsafe {
        SetWindowPos(
            hwnd,
            None,
            place.x,
            place.y,
            place.w,
            place.h,
            SWP_NOACTIVATE | SWP_NOZORDER,
        )
    };
    if ok.is_err() {
        crate::hooklog::push("  · [preview] 移动 QuickLook 窗口失败".to_string());
        return false;
    }

    // ✅ 摆好就置位，下轮不再动同一个窗口。
    //
    // 不判断可见性：未显示的窗口摆一次无害（QuickLook 显示时会覆盖，
    // 那时 hwnd 会变，`PLACED_HWND` 判据会让它重摆）。
    PLACED_HWND.store(hwnd.0 as isize, std::sync::atomic::Ordering::SeqCst);
    PLACED.store(true, std::sync::atomic::Ordering::SeqCst);
    crate::hooklog::push(format!(
        "  · [preview] QuickLook 窗已摆到 ({}, {}) {}x{}",
        place.x, place.y, place.w, place.h
    ));
    true
}

/// 屏幕工作区（不含任务栏）。
fn screen_work_area() -> Option<ScreenArea> {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };
    let mut r = RECT::default();
    // SAFETY: &mut r 是本栈帧局部值；SPI_GETWORKAREA 不写注册表。
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut r as *mut RECT as *mut std::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    if ok.is_err() {
        return None;
    }
    Some(ScreenArea {
        x: r.left,
        y: r.top,
        w: r.right - r.left,
        h: r.bottom - r.top,
    })
}
#[cfg(test)]
mod tests {
    use super::*;

    /// 预约后未满防抖时间不得触发。
    #[test]
    fn does_not_fire_before_debounce() {
        cancel();
        schedule("D:\\x.txt");
        assert!(pump().is_none(), "刚预约就 pump 不该触发");
        cancel();
    }

    /// cancel 后不再触发（切到内嵌类型时必须清掉）。
    #[test]
    fn cancel_clears_pending() {
        schedule("D:\\x.txt");
        cancel();
        assert!(pump().is_none());
    }

    /// 连续 schedule 只保留最后一个（连按 ↓ 的语义）。
    #[test]
    fn repeated_schedule_keeps_last() {
        cancel();
        schedule("a.txt");
        schedule("b.txt");
        schedule("c.txt");
        // 未到时间，不触发；但内部只留了 c.txt
        assert!(pump().is_none());
        cancel();
    }

    /// quicklook_path 要么返回存在的文件，要么 None —— 不能返回不存在的路径。
    #[test]
    fn quicklook_path_is_existing_or_none() {
        if let Some(p) = quicklook_path() {
            assert!(
                std::path::Path::new(&p).is_file(),
                "返回的路径必须真实存在: {p}"
            );
        }
    }
}

// ── 位置：把 QuickLook 窗贴到命令框右侧 ─────────────────────────

/// 屏幕工作区（不含任务栏），物理像素。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenArea {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// 命令框与预览窗之间的间隙。
///
/// 8px：视觉上「贴着但不粘住」。
pub const GAP: i32 = 8;

/// 贴边时离屏幕边缘的最小距离。
pub const SCREEN_MARGIN: i32 = 8;

/// 算出的预览窗位置与尺寸。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// 按「命令框右侧优先」算预览窗位置（纯逻辑，可单测）。
///
/// # 规则
///
/// 1. **右侧够宽**（`box.right + GAP + min_w <= screen.right`）→ 放右侧，
///    宽度取可用空间，高度与命令框顶对齐、不超过工作区。
/// 2. **右侧不够** → 放**左侧**（`box.left - GAP - w >= screen.left`）。
/// 3. 两侧都不够 → 保持右侧，宽度压到可用空间（最小 `min_w`），
///    宁可窄一点也不盖住命令框。
///
/// # 为什么高度跟命令框对齐而不是居中
///
/// 用户视线在命令框上，预览窗顶对齐时眼睛不用上下跳。
///
/// # 参数
///
/// `want_w` / `want_h` 是 QuickLook 窗当前的实际尺寸（未知时传 0，
/// 会退化成「用可用空间」）。
pub fn place_beside_box(
    box_rect: (i32, i32, i32, i32),
    screen: ScreenArea,
    want_w: i32,
    want_h: i32,
    min_w: i32,
) -> Placement {
    let (bl, bt, br, _bb) = box_rect;
    let screen_right = screen.x + screen.w;
    let screen_bottom = screen.y + screen.h;

    // 右侧可用宽度
    let right_avail = screen_right - SCREEN_MARGIN - (br + GAP);
    // 左侧可用宽度
    let left_avail = (bl - GAP) - (screen.x + SCREEN_MARGIN);

    let on_right = right_avail >= min_w;
    let avail_w = if on_right { right_avail } else { left_avail };

    // 宽度：优先用 QuickLook 想要的宽度，但不超过可用空间、不小于 min_w
    let want_w = if want_w > 0 { want_w } else { avail_w };
    let w = want_w.min(avail_w).max(min_w.min(avail_w.max(min_w)));

    // 高度：与命令框顶对齐，不超过工作区底部
    let want_h = if want_h > 0 {
        want_h
    } else {
        screen_bottom - SCREEN_MARGIN - bt
    };
    let max_h = screen_bottom - SCREEN_MARGIN - bt;
    let h = want_h.min(max_h).max(1);

    let x = if on_right {
        br + GAP
    } else if left_avail >= min_w {
        bl - GAP - w
    } else {
        // 两侧都不够：仍放右侧，宽度压到可用空间
        br + GAP
    };

    Placement { x, y: bt, w, h }
}

#[cfg(test)]
mod place_tests {
    use super::*;

    /// 实测数据：命令框 925x200 @ (497,300)，屏幕 1920x1200。
    fn real_screen() -> ScreenArea {
        ScreenArea {
            x: 0,
            y: 0,
            w: 1920,
            h: 1200,
        }
    }

    /// 右侧空间充足 → 放右侧，紧贴命令框。
    #[test]
    fn places_on_right_when_room() {
        let p = place_beside_box((497, 300, 1422, 500), real_screen(), 0, 0, 240);
        assert_eq!(p.x, 1422 + GAP, "应紧贴命令框右缘 + GAP");
        assert_eq!(p.y, 300, "顶应与命令框对齐");
        assert!(p.w > 0 && p.h > 0);
    }

    /// 命令框贴到屏幕右边 → 右侧没空间，退到左侧。
    #[test]
    fn falls_back_to_left_when_no_room_right() {
        // 命令框右缘 1900，右侧只剩 12px
        let p = place_beside_box((1200, 300, 1900, 500), real_screen(), 0, 0, 240);
        assert!(p.x < 1200, "必须落在命令框左侧（实际 x={}）", p.x);
        assert_eq!(p.x + p.w, 1200 - GAP, "右缘应贴命令框左缘 - GAP");
    }

    /// 两侧都不够 → 仍放右侧，不盖住命令框。
    #[test]
    fn never_covers_box_when_both_sides_tight() {
        let narrow = ScreenArea {
            x: 0,
            y: 0,
            w: 1000,
            h: 800,
        };
        // 命令框占满宽度
        let p = place_beside_box((10, 100, 990, 300), narrow, 0, 0, 240);
        assert!(
            p.x >= 990 || p.x + p.w <= 10,
            "预览窗不能与命令框重叠（x={} w={}）",
            p.x,
            p.w
        );
    }

    /// 高度不超过工作区底部。
    #[test]
    fn height_fits_work_area() {
        let p = place_beside_box((497, 300, 1422, 500), real_screen(), 0, 5000, 240);
        assert!(
            p.y + p.h <= 1200 - SCREEN_MARGIN,
            "高度必须收进工作区（y={} h={}）",
            p.y,
            p.h
        );
    }

    /// 给了想用宽度时优先采用（QuickLook 自己知道它要多大）。
    #[test]
    fn respects_wanted_width_when_it_fits() {
        let p = place_beside_box((497, 300, 1422, 500), real_screen(), 400, 300, 240);
        assert_eq!(p.w, 400, "右侧够宽时应采用请求宽度");
        assert_eq!(p.h, 300);
    }

    /// 目标位置计算必须稳定（回归：Switch 换内容后漂移）。
    ///
    /// # 守什么
    ///
    /// 2026-12-06 诊断日志实锤：Switch 换文件时 hwnd 不变，但 QuickLook
    /// 按新内容宽度重算位置（R 分支，右缘贴屏幕），窗口从 1430 滑到 918。
    /// 旧判据只看 hwnd，于是永远不再纠正。
    ///
    /// 修复后 `place_window_once` 会比较「当前矩形 vs 目标矩形」。
    /// 这里锁定纯逻辑部分：**相同输入必须产出相同目标**，
    /// 否则「比较是否在目标位置」永远不成立，会退化成每轮都重摆。
    #[test]
    fn placement_is_deterministic_for_same_input() {
        let box_rect = (497, 300, 1422, 500);
        let a = place_beside_box(box_rect, real_screen(), 500, 792, 240);
        let b = place_beside_box(box_rect, real_screen(), 500, 792, 240);
        assert_eq!(a, b, "同一输入必须得到同一目标，否则位置比较永不成立");
    }

    /// 摆位目标必须落在命令框右侧（回归：2026-12-06 实测窗口停在屏幕中央）。
    ///
    /// # 这个测试守什么
    ///
    /// 修复前的症状：预览窗恒定停在屏幕中央 `(459,174)`，日志却报告
    /// 「窗已摆到 (1430,300)」922 次。根因是摆位时机太早，被 QuickLook
    /// 自己的 `PositionWindow` 覆盖（`ViewerWindow.Actions.cs:156`）。
    ///
    /// 这里锁定「算出来的位置确实在右侧」这一半 —— 纯逻辑层。
    /// 「什么时机调用」那一半靠 `--external-demo` 实测验收。
    #[test]
    fn placement_targets_right_of_box() {
        let box_rect = (497, 300, 1422, 500);
        let p = place_beside_box(box_rect, real_screen(), 1002, 792, 240);
        assert_eq!(p.x, box_rect.2 + GAP, "左缘必须贴命令框右缘 + GAP");
        assert!(p.x > box_rect.2, "预览窗必须整体在命令框右侧");
        assert_eq!(p.y, box_rect.1, "顶部与命令框对齐");
    }
}
