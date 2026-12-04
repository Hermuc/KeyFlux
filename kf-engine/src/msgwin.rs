//! 引擎侧的消息窗口 —— 接收命令框的 0x409 回推（ESE-12）。
//!
//! # 为什么需要它
//!
//! 命令框在**鼠标点选/悬停**时向「0x406 的 wParam 窗口」发 `0x409`：
//!
//! ```text
//! wParam = 1 基行号，lParam = 1 点选 / 2 高亮变化
//! ```
//!
//! 命令框侧早已实现（`command-input/src/win/wndproc.rs:319-334`），
//! 但引擎在 0x406 里传的是 `WPARAM(0)`（`commandbox.rs:217`）——
//! 命令框据此判定「没有回推目标」直接 `return`。
//! 结果：**点选结果行没有任何反应，悬停也不高亮**。
//!
//! # 为什么不能像 AHK 那样
//!
//! AHK 用 `OnMessage(0x409, forward)`（`EverythingResults.ahk:41-47`）——
//! 它有一个**隐式主窗口**负责收所有未处理消息。
//!
//! Rust 引擎没有常驻窗口：`brightnesspanel` / `quickswitchoverlay` 等都是
//! 按需创建、用完销毁的临时窗口。所以必须**专门建一个隐藏窗口**当消息接收器。
//!
//! # 为什么用独立线程
//!
//! 窗口必须由创建它的线程 `GetMessage` 泵消息，否则 `WndProc` 永不触发。
//! 主循环是 5ms 轮询式的，没有消息泵 —— 所以这里起一条专用线程。
//!
//! 窗口 `WS_EX_NOACTIVATE` + `SW_HIDE`：它只收消息，不该被用户看见或切到。

use std::sync::atomic::{AtomicIsize, Ordering};

/// 消息窗口的类名。
const CLASS_NAME: &str = "KeyFluxEngineMsg";

/// 命令框 → 引擎的回推消息号（与 `command-input/src/config.rs` 的
/// `APP_RESULTS_NOTIFY` 同值）。
pub const APP_RESULTS_NOTIFY: u32 = 0x0409;

/// 消息窗口句柄。0 = 尚未就绪。
///
/// 用 `AtomicIsize` 而不是 `OnceLock`：窗口在线程里创建，主循环要读，
/// 且启动早期可能还没建好 —— 0 表示「没有」比 `Option` 更省一次判断。
static MSG_HWND: AtomicIsize = AtomicIsize::new(0);

/// 最近一次回推 `(行号, 类型)`。
///
/// # 为什么用「最新值」而不是队列
///
/// 高亮变化（kind=2）在用户滚动时会连续触发几十次，排队没有意义 ——
/// 主循环每轮只关心「现在高亮在哪」。点选（kind=1）虽然只发生一次，
/// 但与高亮共用同一条通道，一起覆盖也能接受：
/// 点选后紧接着的 `hide` 会消费掉它，不会丢。
static LAST_NOTIFY: std::sync::Mutex<Option<(usize, i32)>> = std::sync::Mutex::new(None);

/// 当前消息窗口句柄；未就绪时为 `None`。
pub fn hwnd() -> Option<isize> {
    let h = MSG_HWND.load(Ordering::SeqCst);
    if h == 0 {
        None
    } else {
        Some(h)
    }
}

/// 取走最近一次回推。
///
/// 返回 `(行号, 类型)`：`kind` 1 = 点选（打开），2 = 高亮变化。
pub fn take_notify() -> Option<(usize, i32)> {
    LAST_NOTIFY.lock().ok().and_then(|mut g| g.take())
}

/// 记录一次回推（供窗口过程调用）。
fn record(row: usize, kind: i32) {
    if let Ok(mut g) = LAST_NOTIFY.lock() {
        *g = Some((row, kind));
    }
}
/// 启动消息窗口线程。
///
/// 返回后窗口**不一定**已就绪 —— 用 [`hwnd`] 轮询。
/// 不阻塞等待是刻意的：调用点在主循环启动前，卡住会让引擎晚启动，
/// 而窗口晚几毫秒就绪对 `post_results` 没有影响（那时还没搜索结果）。
pub fn spawn() {
    std::thread::spawn(|| {
        // SAFETY: 全部是 Win32 调用；窗口类与窗口由本线程创建并在本线程泵消息。
        unsafe {
            run_window_thread();
        }
    });
}

/// 建窗口并泵消息。永不返回（线程随进程结束）。
///
/// # SAFETY
///
/// 必须在**创建窗口的那个线程**上调用 —— Win32 的窗口消息是线程亲和的。
unsafe fn run_window_thread() {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::DataExchange::AddClipboardFormatListener;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DispatchMessageW, GetMessageW, RegisterClassW, TranslateMessage, MSG,
        WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_OVERLAPPED,
    };

    let hinstance = match GetModuleHandleW(None) {
        Ok(h) => h,
        Err(_) => return,
    };

    let class_name: Vec<u16> = CLASS_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wndproc),
        hInstance: hinstance.into(),
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };
    // 注册失败（类已存在）不影响后续 CreateWindowEx —— 直接用已有类。
    let _ = RegisterClassW(&wc);

    // 不可见、不激活、不进 Alt+Tab：它只收消息。
    let hwnd = match CreateWindowExW(
        WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
        PCWSTR(class_name.as_ptr()),
        PCWSTR(class_name.as_ptr()),
        WS_OVERLAPPED,
        0,
        0,
        0,
        0,
        None,
        None,
        Some(hinstance.into()),
        None,
    ) {
        Ok(h) => h,
        Err(_) => return,
    };

    MSG_HWND.store(hwnd.0 as isize, Ordering::SeqCst);

    // 剪贴板变化监听（clipboard_history）：注册到本窗口，
    // 让 WM_CLIPBOARDUPDATE 走既有的消息泵，不新建窗口/线程。
    unsafe {
        let _ = AddClipboardFormatListener(hwnd);
    }

    let mut msg = MSG::default();
    // GetMessageW 返回 0 = WM_QUIT；-1 = 错误。两者都退出循环。
    while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }

    MSG_HWND.store(0, Ordering::SeqCst);
    let _ = HWND(hwnd.0);
}

/// 窗口过程：只处理 `0x409`，其余交默认。
///
/// # SAFETY
///
/// 由系统在消息泵线程上调用；参数由系统保证有效。
unsafe extern "system" fn wndproc(
    hwnd: windows::Win32::Foundation::HWND,
    msg: u32,
    wp: windows::Win32::Foundation::WPARAM,
    lp: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    if msg == APP_RESULTS_NOTIFY {
        // 协议（`command-input/src/win/wndproc.rs:319`）：
        //   wParam = 1 基行号，lParam = 1 点选 / 2 高亮变化。
        // `WPARAM` 的 `.0` 本身就是 `usize`，不需要再转。
        let row = wp.0;
        let kind = lp.0 as i32;
        // 行号 0 是非法值（协议是 1 基）—— 拒掉，避免下游按下标 0 误操作。
        if row >= 1 {
            record(row, kind);
        }
        return windows::Win32::Foundation::LRESULT(0);
    }
    // 剪贴板变了：只置标记，绝不在这里读剪贴板（OpenClipboard 可能阻塞消息泵）。
    if msg == windows::Win32::UI::WindowsAndMessaging::WM_CLIPBOARDUPDATE {
        crate::clipwatch::mark_dirty();
        return windows::Win32::Foundation::LRESULT(0);
    }
    unsafe { windows::Win32::UI::WindowsAndMessaging::DefWindowProcW(hwnd, msg, wp, lp) }
}
