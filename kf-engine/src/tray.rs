//! 系统托盘图标与右键菜单。
//!
//! # 为什么需要这个
//!
//! Round 89 用户实测反馈：「托盘里怎么没有软件的图标」。
//!
//! 引擎切到后台运行后，用户**没有任何方式**确认它在跑、也没法退出——
//! 只能去任务管理器结束进程。AHK 版有 5 个菜单项（`KeyFlux.ahk:274-286`），
//! Rust 版一个都没有。
//!
//! # 实现方式
//!
//! `Shell_NotifyIconW` 需要一个**窗口**来接收菜单消息。这里建一个隐藏的
//! 消息窗口，只用来处理托盘事件 —— 不复用主循环的钩子线程窗口，
//! 因为那个窗口的 `wndproc` 已经在处理钩子相关消息，混进去会让
//! 责任不清且难以排查。
//!
//! # 线程
//!
//! 托盘窗口跑在**自己的线程**上，有自己的消息泵。
//! 主循环继续跑钩子消息泵 —— 两者互不阻塞。

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

/// 托盘菜单命令，通过通道交给主循环执行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    /// 暂停 / 恢复热键拦截
    TogglePause,
    /// 重新加载配置
    Reload,
    /// 打开设置面板
    Settings,
    /// 窗口探测器：显示鼠标下窗口的类名/标题/进程名（HK-18）。
    WindowSpy,
    /// 退出引擎
    Exit,
}

/// 托盘当前是否处于暂停状态（供菜单勾选显示）。
pub static PAUSED: AtomicBool = AtomicBool::new(false);

/// 托盘窗口句柄（0 = 未创建）。
static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);

// ═══════════════════════════════════════════════════════════════
// Win32 绑定
// ═══════════════════════════════════════════════════════════════

/// 切换托盘图标（HK-20）。
///
/// AHK `Functions.ahk:101` 暂停时 `logo2.ico`，`:105` 恢复时 `logo.ico`。
///
/// 真正的加载与 `Shell_NotifyIconW` 在私有子模块 `imp` 里（那里持有窗口过程）。
/// 这里转发一层，让主循环不必知道 `imp` 的存在。
///
/// 返回 `false` 表示没切成（图标文件缺失或托盘未就绪），调用方应记日志。
#[cfg(windows)]
pub fn set_icon_by_file(file: &str) -> bool {
    imp::set_icon_by_file(file)
}

/// 非 Windows 构建：没有托盘，恒 false。
#[cfg(not(windows))]
pub fn set_icon_by_file(_file: &str) -> bool {
    false
}

#[cfg(windows)]
mod imp {
    use super::*;
    use kf_win::api::{
        AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
        DispatchMessageW, GetCursorPos, GetMessageW, GetModuleHandleW, LoadImageW, PostQuitMessage,
        RegisterClassW, Shell_NotifyIconW, TrackPopupMenu, TranslateMessage,
    };
    use std::sync::mpsc::Sender;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::Shell::{
        NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        LR_LOADFROMFILE, MF_CHECKED, MF_SEPARATOR, MF_STRING, MSG, TPM_RETURNCMD, TPM_RIGHTBUTTON,
        WM_APP, WM_COMMAND, WM_DESTROY, WM_RBUTTONUP, WNDCLASSW, WS_EX_TOOLWINDOW, WS_OVERLAPPED,
    };

    /// 托盘回调消息号。
    const WM_TRAYICON: u32 = WM_APP + 1;

    /// 菜单项 id。
    const ID_PAUSE: usize = 1001;

    /// 托盘左键单击执行的菜单项 id（对应 AHK `A_TrayMenu.Default`）。
    ///
    /// # 对应 AHK（HK-19，2026-11-29 审计）
    ///
    /// `KeyFlux.ahk:281-282`：
    /// ```ahk
    /// A_TrayMenu.Default := Translation().menu_pause   ; 左键单击 = 暂停
    /// A_TrayMenu.ClickCount := 1                        ; 单击即触发，不弹菜单
    /// ```
    ///
    /// AHK 的 `Default` 是**可改的**（右键菜单里点某一项会把它设为默认）。
    /// Rust 侧先前把 `WM_LBUTTONUP` 硬编码成 `TogglePause` —— 当前行为恰好与
    /// AHK 默认值一致，但**没有可配置性**，将来加「设为默认项」就是死路。
    ///
    /// 用 `AtomicUsize` 而不是 `static mut`：托盘 wndproc 在 UI 线程，
    /// 而设置默认项可能来自主循环 —— 跨线程读必须原子。
    static DEFAULT_ITEM: std::sync::atomic::AtomicUsize =
        std::sync::atomic::AtomicUsize::new(ID_PAUSE);

    /// 当前默认项 id。
    pub(super) fn default_item() -> usize {
        DEFAULT_ITEM.load(std::sync::atomic::Ordering::SeqCst)
    }

    // 审计只要求「加 `DEFAULT_ITEM` 并让左键读它分发」，这里不提供 `set_default_item`：
    // AHK 的「设为默认项」交互（右键菜单点某项）Rust 侧还没做，
    // 提前加一个没人调的 setter 只会变成死代码（clippy `-D warnings` 会拦）。
    // 真要做「设为默认项」时再加，那时它会有真实调用点。

    const ID_RELOAD: usize = 1002;
    const ID_SETTINGS: usize = 1003;
    const ID_EXIT: usize = 1004;
    /// 窗口探测器（HK-18）。
    ///
    /// 编号 1005 与 AHK 的菜单顺序无关 —— `WM_COMMAND` 只按 ID 派发。
    /// AHK 侧 `menu_window_spy` 是第 5 项（暂停/退出/重载/设置/WindowSpy），
    /// 但 Rust 的菜单顺序本来就不一样（暂停/重载/设置/分隔/退出），
    /// 这里不为对齐顺序而重排 —— 用户按文字点，不按位置。
    const ID_WINDOWSPY: usize = 1005;

    /// 托盘图标 id。
    const ICON_ID: u32 = 1;

    /// 全局发送端 —— 窗口过程是 C 回调，拿不到 Rust 闭包捕获。
    static CMD_TX: std::sync::OnceLock<Sender<TrayCommand>> = std::sync::OnceLock::new();

    /// 找并加载托盘图标。
    ///
    /// 查找顺序，覆盖两种部署形态：
    ///
    /// | 形态 | exe 在哪 | 图标在哪 | 相对路径 |
    /// |---|---|---|---|
    /// | 部署 | `KeyFlux-compiled/bin/` | 同目录 `icons/` | `icons/` |
    /// | 开发 | `kf-engine/target/release/` | `<仓库>/bin/icons/` | `../../../bin/icons/` |
    ///
    /// 🔴 第一版写的是 `../bin/icons/` —— 从 `target/release/` 往上**两级**是
    ///    `target/`，不是仓库根，三个候选全落空，图标照样空白。
    ///    实测：`target/release/../bin` = `target/bin`（不存在）。
    ///
    /// 都找不到就返回 None，调用方打印警告 —— 空白图标比「假装成功」诚实。
    /// 🔴 HK-20（2026-11-29 审计）：文件名参数化，因为暂停态要换图标。
    ///
    /// AHK `Functions.ahk:101` 暂停时 `TraySetIcon("./bin/icons/logo2.ico")`，
    /// `:105` 恢复时换回 `logo.ico`。用户一眼就能看出「现在是暂停的」。
    ///
    /// 只传文件名（`"logo.ico"` / `"logo2.ico"`）而不是完整路径 ——
    /// 三处候选目录的解析逻辑对两个图标完全相同，传路径会把这段重复两遍。
    fn load_tray_icon(file: &str) -> Option<windows::Win32::UI::WindowsAndMessaging::HICON> {
        use windows::core::PCWSTR;
        use windows::Win32::UI::WindowsAndMessaging::{HICON, IMAGE_ICON, LR_DEFAULTSIZE};

        let exe_dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
        let candidates = [
            // 部署态：exe 与 icons 同级（KeyFlux-compiled/bin/）
            exe_dir.join("icons").join(file),
            // 开发态：kf-engine/target/release/ -> 仓库根 -> bin/icons/
            exe_dir
                .join("..")
                .join("..")
                .join("..")
                .join("bin")
                .join("icons")
                .join(file),
            // 兜底：上一级
            exe_dir.join("..").join("icons").join(file),
        ];
        for path in candidates {
            let Ok(path) = path.canonicalize() else {
                continue;
            };
            if !path.is_file() {
                continue;
            }
            let wide: Vec<u16> = path
                .to_string_lossy()
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            // wide 在调用期间存活；失败返回 null 句柄。
            let h = LoadImageW(
                None,
                PCWSTR(wide.as_ptr()),
                IMAGE_ICON,
                0,
                0,
                LR_LOADFROMFILE | LR_DEFAULTSIZE,
            );
            if let Ok(h) = h {
                if !h.is_invalid() {
                    return Some(HICON(h.0));
                }
            }
        }
        None
    }

    /// 缓存两个托盘图标的 HICON，避免每次暂停/恢复都泄漏一个 USER 句柄。
    static ICON_NORMAL: AtomicIsize = AtomicIsize::new(0);
    static ICON_PAUSED: AtomicIsize = AtomicIsize::new(0);

    fn load_icon_cached(file: &str) -> Option<windows::Win32::UI::WindowsAndMessaging::HICON> {
        let slot = if file == "logo2.ico" {
            &ICON_PAUSED
        } else {
            &ICON_NORMAL
        };
        let raw = slot.load(Ordering::SeqCst);
        if raw != 0 {
            return Some(windows::Win32::UI::WindowsAndMessaging::HICON(
                raw as *mut core::ffi::c_void,
            ));
        }
        let h = load_tray_icon(file)?;
        slot.store(h.0 as isize, Ordering::SeqCst);
        Some(h)
    }

    /// 供模块级 `set_icon_by_file` 调用（HK-20）。
    pub(super) fn set_icon_by_file(file: &str) -> bool {
        let raw = TRAY_HWND.load(Ordering::SeqCst);
        if raw == 0 {
            return false;
        }
        set_icon(HWND(raw as *mut core::ffi::c_void), file)
    }

    /// 换托盘图标（HK-20）。
    ///
    /// AHK `Functions.ahk:101,105`：暂停时 `logo2.ico`，恢复时 `logo.ico`。
    ///
    /// 找不到图标文件时**保持原样**并返回 false —— 图标不变比变成空白好。
    /// 调用方据此决定是否记日志。
    fn set_icon(hwnd: HWND, file: &str) -> bool {
        use windows::Win32::UI::Shell::{NIF_ICON, NIM_MODIFY};
        let Some(h) = load_icon_cached(file) else {
            return false;
        };
        let mut n = nid(hwnd);
        n.uFlags = NIF_ICON;
        n.hIcon = h;
        // n 已按 nid() 设好 cbSize/hWnd/uID，hIcon 是刚加载的有效句柄。
        Shell_NotifyIconW(NIM_MODIFY, &n).as_bool()
    }

    fn nid(hwnd: HWND) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: ICON_ID,
            ..Default::default()
        }
    }

    fn set_tip(n: &mut NOTIFYICONDATAW, tip: &str) {
        // 全零 = 空串；`utf16` 保证以 NUL 结尾
        let utf16: Vec<u16> = tip.encode_utf16().take(127).collect();
        n.szTip[..utf16.len()].copy_from_slice(&utf16);
    }

    extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_TRAYICON => {
                let ev = lp.0 as u32;
                if ev == WM_RBUTTONUP {
                    show_menu(hwnd);
                } else if ev == windows::Win32::UI::WindowsAndMessaging::WM_LBUTTONUP {
                    // 🔴 HK-19：左键执行**默认项**，不是硬编码暂停。
                    //
                    // AHK `KeyFlux.ahk:281-282` 用 `A_TrayMenu.Default` +
                    // `ClickCount := 1`：单击直接触发默认项，不弹菜单。
                    // 默认值当前就是「暂停」，与旧行为等价，但这里走同一张表 ——
                    // 将来加「设为默认项」不用再改这里。
                    match imp::default_item() {
                        ID_RELOAD => send(TrayCommand::Reload),
                        ID_SETTINGS => send(TrayCommand::Settings),
                        ID_WINDOWSPY => send(TrayCommand::WindowSpy),
                        ID_EXIT => send(TrayCommand::Exit),
                        // 含 ID_PAUSE 与任何异常值：暂停是安全的兜底。
                        _ => send(TrayCommand::TogglePause),
                    }
                }
                LRESULT(0)
            }
            WM_COMMAND => {
                match wp.0 {
                    ID_PAUSE => send(TrayCommand::TogglePause),
                    ID_RELOAD => send(TrayCommand::Reload),
                    ID_SETTINGS => send(TrayCommand::Settings),
                    ID_WINDOWSPY => send(TrayCommand::WindowSpy),
                    ID_EXIT => send(TrayCommand::Exit),
                    _ => {}
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }

    /// 把托盘菜单/点击产生的命令送回引擎主循环。
    ///
    /// 只是 `std::sync::mpsc` 的发送，没有任何 Win32 前置条件；
    /// 原先标 `unsafe` 是历史遗留 —— 它把 10 个调用点都染成了 unsafe 块。
    fn send(c: TrayCommand) {
        if let Some(tx) = CMD_TX.get() {
            let _ = tx.send(c);
        }
    }

    /// 弹出右键菜单。
    ///
    /// 🔴 `SetForegroundWindow` 是必须的：不调用的话菜单点外面不会消失，
    ///    这是 `TrackPopupMenu` 的经典陷阱。
    fn show_menu(hwnd: HWND) {
        let menu = match CreatePopupMenu() {
            Ok(m) => m,
            Err(_) => return,
        };

        let pause_flags = if PAUSED.load(Ordering::Relaxed) {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING
        };
        let _ = AppendMenuW(menu, pause_flags, ID_PAUSE, w!("暂停 / 恢复"));
        let _ = AppendMenuW(menu, MF_STRING, ID_RELOAD, w!("重新加载配置"));
        let _ = AppendMenuW(menu, MF_STRING, ID_SETTINGS, w!("设置"));
        // 🔴 HK-18：窗口探测器放在「设置」之后、分隔线之前。
        //
        // 它和「设置」同属工具类，与下面「退出」这种终止操作分开。
        let _ = AppendMenuW(menu, MF_STRING, ID_WINDOWSPY, w!("查看窗口标识符"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, ID_EXIT, w!("退出"));

        let mut pt = Default::default();
        let _ = GetCursorPos(&mut pt);
        kf_win::set_foreground_window(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            None,
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);

        if cmd.0 != 0 {
            // 走和 WM_COMMAND 相同的分发
            wndproc(hwnd, WM_COMMAND, WPARAM(cmd.0 as usize), LPARAM(0));
        }
    }

    /// 在独立线程上创建托盘图标。
    ///
    /// 返回后托盘窗口已就绪（通过 `TRAY_HWND` 观察）。
    pub fn spawn(tx: Sender<TrayCommand>) -> std::io::Result<()> {
        let _ = CMD_TX.set(tx);

        std::thread::Builder::new()
            .name("kf-tray".into())
            .spawn(run)?;
        Ok(())
    }

    fn run() {
        let hinst = match GetModuleHandleW(None) {
            Ok(h) => h,
            Err(_) => return,
        };

        let cls = w!("KeyFluxTrayWindow");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: cls,
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 {
            return;
        }

        let hwnd = match CreateWindowExW(
            WS_EX_TOOLWINDOW,
            cls,
            w!("KeyFlux"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinst.into()),
            None,
        ) {
            Ok(h) => h,
            Err(_) => return,
        };
        TRAY_HWND.store(hwnd.0 as isize, Ordering::SeqCst);

        // 加图标
        let mut n = nid(hwnd);
        n.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        n.uCallbackMessage = WM_TRAYICON;
        set_tip(&mut n, "KeyFlux");
        // 🔴 图标必须从**外部文件**加载，不能指望 exe 内嵌资源。
        //
        // 第一版写的是 `LoadIconW(hinst, PCWSTR(1))` —— 加载 exe 的资源 ID 1。
        // 但 `kf-engine.exe` 没有 .rc、没有内嵌图标，那个调用返回空，
        // 结果是**托盘里有个位置但图标是空白**（用户实测反馈）。
        //
        // AHK 版同样用外部文件（`KeyFlux.ahk:285`）：
        //   TraySetIcon("./bin/icons/logo.ico", , true)
        //
        // `LoadImageW` + `LR_LOADFROMFILE` 才能读 .ico 文件；
        // `LoadIconW` 只认 exe 内嵌资源。
        if let Some(icon) = load_icon_cached("logo.ico") {
            n.hIcon = icon;
        } else {
            eprintln!("  ⚠ 找不到托盘图标文件，图标将为空白");
        }
        let _ = Shell_NotifyIconW(NIM_ADD, &n);

        // 消息泵
        let mut msg = MSG::default();
        loop {
            let r = GetMessageW(&mut msg, None, 0, 0);
            if r.0 <= 0 {
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // 退出前移除图标并释放缓存 HICON
        let _ = Shell_NotifyIconW(NIM_DELETE, &n);
        for slot in [&ICON_NORMAL, &ICON_PAUSED] {
            let raw = slot.swap(0, Ordering::SeqCst);
            if raw != 0 {
                let _ = DestroyIcon(windows::Win32::UI::WindowsAndMessaging::HICON(
                    raw as *mut core::ffi::c_void,
                ));
            }
        }
        kf_win::destroy_window(hwnd);
        TRAY_HWND.store(0, Ordering::SeqCst);
    }

    /// 更新提示文字（暂停时显示「已暂停」）。
    pub fn set_paused(paused: bool) {
        PAUSED.store(paused, Ordering::Relaxed);
        let h = TRAY_HWND.load(Ordering::SeqCst);
        if h == 0 {
            return;
        }
        let hwnd = HWND(h as *mut _);
        let mut n = nid(hwnd);
        n.uFlags = NIF_TIP;
        set_tip(
            &mut n,
            if paused {
                "KeyFlux（已暂停）"
            } else {
                "KeyFlux"
            },
        );
        let _ = Shell_NotifyIconW(NIM_MODIFY, &n);
    }
}

#[cfg(windows)]
pub use imp::{set_paused, spawn};

#[cfg(not(windows))]
pub fn spawn(_tx: std::sync::mpsc::Sender<TrayCommand>) -> std::io::Result<()> {
    Ok(())
}

#[cfg(not(windows))]
pub fn set_paused(_paused: bool) {}

#[cfg(test)]
mod tests {
    use super::*;

    /// 🔴 HK-19：托盘左键默认项必须是「暂停」（AHK `KeyFlux.ahk:281`）。
    ///
    /// AHK 写的是 `A_TrayMenu.Default := Translation().menu_pause`。
    /// 改这个默认值会改变用户单击托盘图标的**主要**行为 ——
    /// 用户习惯了「单击=暂停」，改成别的会以为程序坏了。
    ///
    /// 这条测试把默认值钉住：将来若有人加「设为默认项」功能，
    /// 至少要显式意识到默认值变了。
    #[test]
    fn default_tray_item_is_pause() {
        assert_eq!(
            imp::default_item(),
            1001,
            "默认项应为 ID_PAUSE（AHK menu_pause）"
        );
    }

    /// 默认项必须是菜单里真实存在的 id。
    ///
    /// 指向不存在的 id 会让左键变成死键（点了没反应），
    /// 那比「还是暂停」糟得多 —— 用户会以为托盘坏了。
    #[test]
    fn default_tray_item_matches_a_real_menu_id() {
        let id = imp::default_item();
        assert!(
            id == 1001 || id == 1002 || id == 1003 || id == 1004,
            "默认项 {id} 不在菜单 id 集合里"
        );
    }
}
