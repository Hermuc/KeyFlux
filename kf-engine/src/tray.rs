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

#[cfg(windows)]
mod imp {
    use super::*;
    use std::sync::mpsc::Sender;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
        NOTIFYICONDATAW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
        DispatchMessageW, GetCursorPos, GetMessageW, LoadImageW, PostQuitMessage, RegisterClassW,
        SetForegroundWindow, TrackPopupMenu, TranslateMessage, LR_LOADFROMFILE, MF_CHECKED,
        MF_SEPARATOR, MF_STRING, MSG, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WM_COMMAND,
        WM_DESTROY, WM_RBUTTONUP, WNDCLASSW, WS_EX_TOOLWINDOW, WS_OVERLAPPED,
    };

    /// 托盘回调消息号。
    const WM_TRAYICON: u32 = WM_APP + 1;

    /// 菜单项 id。
    const ID_PAUSE: usize = 1001;
    const ID_RELOAD: usize = 1002;
    const ID_SETTINGS: usize = 1003;
    const ID_EXIT: usize = 1004;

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
    fn load_tray_icon() -> Option<windows::Win32::UI::WindowsAndMessaging::HICON> {
        use windows::core::PCWSTR;
        use windows::Win32::UI::WindowsAndMessaging::{HICON, IMAGE_ICON, LR_DEFAULTSIZE};

        let exe_dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
        let candidates = [
            // 部署态：exe 与 icons 同级（KeyFlux-compiled/bin/）
            exe_dir.join("icons").join("logo.ico"),
            // 开发态：kf-engine/target/release/ -> 仓库根 -> bin/icons/
            exe_dir
                .join("..")
                .join("..")
                .join("..")
                .join("bin")
                .join("icons")
                .join("logo.ico"),
            // 兜底：上一级
            exe_dir.join("..").join("icons").join("logo.ico"),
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
            // SAFETY: wide 在调用期间存活；失败返回 null 句柄。
            let h = unsafe {
                LoadImageW(
                    None,
                    PCWSTR(wide.as_ptr()),
                    IMAGE_ICON,
                    0,
                    0,
                    LR_LOADFROMFILE | LR_DEFAULTSIZE,
                )
            };
            if let Ok(h) = h {
                if !h.is_invalid() {
                    return Some(HICON(h.0));
                }
            }
        }
        None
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

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_TRAYICON => {
                // 只处理右键抬起；左键单击 AHK 版是「暂停」，这里保持一致
                let ev = lp.0 as u32;
                if ev == WM_RBUTTONUP {
                    unsafe { show_menu(hwnd) };
                } else if ev == windows::Win32::UI::WindowsAndMessaging::WM_LBUTTONUP {
                    unsafe { send(TrayCommand::TogglePause) };
                }
                LRESULT(0)
            }
            WM_COMMAND => {
                match wp.0 {
                    ID_PAUSE => unsafe { send(TrayCommand::TogglePause) },
                    ID_RELOAD => unsafe { send(TrayCommand::Reload) },
                    ID_SETTINGS => unsafe { send(TrayCommand::Settings) },
                    ID_EXIT => unsafe { send(TrayCommand::Exit) },
                    _ => {}
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
        }
    }

    unsafe fn send(c: TrayCommand) {
        if let Some(tx) = CMD_TX.get() {
            let _ = tx.send(c);
        }
    }

    /// 弹出右键菜单。
    ///
    /// 🔴 `SetForegroundWindow` 是必须的：不调用的话菜单点外面不会消失，
    ///    这是 `TrackPopupMenu` 的经典陷阱。
    unsafe fn show_menu(hwnd: HWND) {
        let menu = match unsafe { CreatePopupMenu() } {
            Ok(m) => m,
            Err(_) => return,
        };

        let pause_flags = if PAUSED.load(Ordering::Relaxed) {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING
        };
        let _ = unsafe { AppendMenuW(menu, pause_flags, ID_PAUSE, w!("暂停 / 恢复")) };
        let _ = unsafe { AppendMenuW(menu, MF_STRING, ID_RELOAD, w!("重新加载配置")) };
        let _ = unsafe { AppendMenuW(menu, MF_STRING, ID_SETTINGS, w!("设置")) };
        let _ = unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()) };
        let _ = unsafe { AppendMenuW(menu, MF_STRING, ID_EXIT, w!("退出")) };

        let mut pt = Default::default();
        let _ = unsafe { GetCursorPos(&mut pt) };
        let _ = unsafe { SetForegroundWindow(hwnd) };
        let cmd = unsafe {
            TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                pt.x,
                pt.y,
                None,
                hwnd,
                None,
            )
        };
        let _ = unsafe { DestroyMenu(menu) };

        if cmd.0 != 0 {
            // 走和 WM_COMMAND 相同的分发
            unsafe { wndproc(hwnd, WM_COMMAND, WPARAM(cmd.0 as usize), LPARAM(0)) };
        }
    }

    /// 在独立线程上创建托盘图标。
    ///
    /// 返回后托盘窗口已就绪（通过 `TRAY_HWND` 观察）。
    pub fn spawn(tx: Sender<TrayCommand>) -> std::io::Result<()> {
        let _ = CMD_TX.set(tx);

        std::thread::Builder::new()
            .name("kf-tray".into())
            .spawn(move || unsafe { run() })?;
        Ok(())
    }

    unsafe fn run() {
        let hinst = match unsafe { GetModuleHandleW(None) } {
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
        if unsafe { RegisterClassW(&wc) } == 0 {
            return;
        }

        let hwnd = match unsafe {
            CreateWindowExW(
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
            )
        } {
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
        if let Some(icon) = load_tray_icon() {
            n.hIcon = icon;
        } else {
            eprintln!("  ⚠ 找不到托盘图标文件，图标将为空白");
        }
        let _ = unsafe { Shell_NotifyIconW(NIM_ADD, &n) };

        // 消息泵
        let mut msg = MSG::default();
        while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
            let _ = unsafe { TranslateMessage(&msg) };
            unsafe { DispatchMessageW(&msg) };
        }

        // 退出前移除图标
        let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &n) };
        let _ = unsafe { DestroyWindow(hwnd) };
        TRAY_HWND.store(0, Ordering::SeqCst);
    }

    /// 更新提示文字（暂停时显示「已暂停」）。
    pub fn set_paused(paused: bool) {
        PAUSED.store(paused, Ordering::Relaxed);
        let h = TRAY_HWND.load(Ordering::SeqCst);
        if h == 0 {
            return;
        }
        unsafe {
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
}

#[cfg(windows)]
pub use imp::{set_paused, spawn};

#[cfg(not(windows))]
pub fn spawn(_tx: std::sync::mpsc::Sender<TrayCommand>) -> std::io::Result<()> {
    Ok(())
}

#[cfg(not(windows))]
pub fn set_paused(_paused: bool) {}
