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
//! 菜单 / 图标 / `Shell_NotifyIconW` 走 winsafe 安全 API；隐藏窗口本身
//! 经 `kf_win::winhost` 创建（进程内窗口通道统一），winsafe 不初始化 GUI
//! 全局状态，不会把进程默认 DPI 感知改掉。
//!
//! # 线程
//!
//! 托盘窗口跑在**自己的线程**上，有自己的消息泵。
//! 主循环继续跑钩子消息泵 —— 两者互不阻塞。

use std::sync::atomic::AtomicBool;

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
    use kf_win::winhost::{self, WindowOpts};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::Sender;
    use std::sync::Mutex;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        WM_COMMAND, WM_DESTROY, WM_LBUTTONUP, WM_RBUTTONUP, WS_EX_TOOLWINDOW, WS_OVERLAPPED,
    };
    use winsafe::{self as w, co, prelude::*};

    /// 托盘回调消息号。
    ///
    /// 直接用 `WM_APP`（0x8000）而不是原来的 `WM_APP + 1`：winsafe 的
    /// `co::WM` 只提供已命名的安全常量，自定义消息号需要 `unsafe from_raw`。
    /// 这个隐藏窗口是本进程私有的，回调消息号取 `WM_APP` 不会冲突。
    const WM_TRAYICON: u32 = co::WM::APP.raw();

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
    static DEFAULT_ITEM: AtomicUsize = AtomicUsize::new(ID_PAUSE);

    /// 当前默认项 id。
    pub(super) fn default_item() -> usize {
        DEFAULT_ITEM.load(Ordering::SeqCst)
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

    /// 托盘窗口标题（含 PID，保证 `FindWindow` 只命中本进程的托盘窗口）。
    fn tray_title() -> String {
        format!("KeyFluxTray {}", std::process::id())
    }

    /// 取当前托盘隐藏窗口的 winsafe `HWND`。
    ///
    /// 隐藏窗口仍由 `kf-win` 的 Win32 封装创建（保持引擎现有窗口/DPI 行为），
    /// 而 winsafe 的菜单 / `Shell_NotifyIcon` 需要自己的 `HWND` 类型；
    /// winsafe 0.0.29 没有从裸指针安全构造 `HWND` 的入口，所以用带 PID 的
    /// 唯一标题经安全 API `FindWindow` 取回句柄。
    fn find_tray_hwnd() -> Option<w::HWND> {
        w::HWND::FindWindow(None, Some(&tray_title()))
            .ok()
            .flatten()
    }

    /// 找并加载托盘图标（winsafe `HINSTANCE::LoadImageIcon`）。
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
    fn load_icon(file: &str) -> Option<w::HICON> {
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
            let name = path.to_string_lossy();
            // `LR_LOADFROMFILE` 从文件读 .ico：hInst 必须是 NULL，所以用
            // `HINSTANCE::NULL`；`LoadImageIcon` 返回 RAII guard，正常情况
            // 作用域结束会自动 DestroyIcon，这里 leak 后交给 TrayState 持久持有。
            let loaded = w::HINSTANCE::NULL.LoadImageIcon(
                w::IdOicStr::from_str(&name),
                w::SIZE::with(0, 0),
                co::LR::LOADFROMFILE | co::LR::DEFAULTSIZE,
            );
            if let Ok(mut guard) = loaded {
                return Some(guard.leak());
            }
        }
        None
    }

    /// 托盘图标持有状态。
    ///
    /// `NOTIFYICONDATA.hIcon` 需要按值持有 `winsafe::HICON`，而 winsafe 0.0.29
    /// 的 `HICON` 不可 `Clone`，也没有安全的「把已有 HICON 重新包回
    /// `DestroyIconGuard`」入口（`DestroyIconGuard::new` 是 `unsafe`）。
    /// 因此两个图标各放进一个持久的 `NOTIFYICONDATA` 槽位：只在启动 /
    /// 首次暂停时从文件加载一次，之后复用槽位，不随暂停/恢复累积句柄；
    /// 进程退出时由系统回收这 1–2 个 USER 句柄（不引入 unsafe）。
    static STATE: Mutex<Option<TrayState>> = Mutex::new(None);

    struct TrayState {
        normal: w::NOTIFYICONDATA,
        /// 暂停态图标槽位；首次需要时惰性加载（`logo2.ico` 缺失则保持 `None`）。
        paused: Option<w::NOTIFYICONDATA>,
    }

    /// 构造一个 `NOTIFYICONDATA`（cbSize 由 winsafe `Default` 填好）。
    fn nid(hwnd: w::HWND, hicon: w::HICON) -> w::NOTIFYICONDATA {
        let mut n = w::NOTIFYICONDATA::default();
        n.hWnd = hwnd;
        n.uID = ICON_ID;
        n.uFlags = co::NIF::ICON | co::NIF::MESSAGE | co::NIF::TIP;
        n.uCallbackMessage = co::WM::APP;
        n.hIcon = hicon;
        n
    }

    /// 创建托盘状态并加入图标（托盘线程里调用一次）。
    fn init_state() -> Option<TrayState> {
        let hwnd = find_tray_hwnd()?;
        // 🔴 图标必须从**外部文件**加载，不能指望 exe 内嵌资源。
        //
        // 第一版写的是 `LoadIconW(hinst, PCWSTR(1))` —— 加载 exe 的资源 ID 1。
        // 但 `kf-engine.exe` 没有 .rc、没有内嵌图标，那个调用返回空，
        // 结果是**托盘里有个位置但图标是空白**（用户实测反馈）。
        //
        // AHK 版同样用外部文件（`KeyFlux.ahk:285`）：
        //   TraySetIcon("./bin/icons/logo.ico", , true)
        //
        // `LoadImage` + `LR_LOADFROMFILE` 才能读 .ico 文件；`LoadIcon` 只认
        // exe 内嵌资源。
        let icon = match load_icon("logo.ico") {
            Some(icon) => icon,
            None => {
                eprintln!("  ⚠ 找不到托盘图标文件，图标将为空白");
                w::HICON::NULL
            }
        };
        let mut normal = nid(hwnd, icon);
        normal.set_szTip("KeyFlux");
        Some(TrayState {
            normal,
            paused: None,
        })
    }

    /// 供模块级 `set_icon_by_file` 调用（HK-20）。
    pub(super) fn set_icon_by_file(file: &str) -> bool {
        let Ok(mut guard) = STATE.lock() else {
            return false;
        };
        let Some(state) = guard.as_mut() else {
            return false;
        };
        if file == "logo2.ico" {
            if state.paused.is_none() {
                let Some(icon) = load_icon(file) else {
                    return false;
                };
                let Some(hwnd) = find_tray_hwnd() else {
                    return false;
                };
                let mut paused = nid(hwnd, icon);
                paused.set_szTip(if PAUSED.load(Ordering::Relaxed) {
                    "KeyFlux（已暂停）"
                } else {
                    "KeyFlux"
                });
                state.paused = Some(paused);
            }
            let Some(paused) = state.paused.as_mut() else {
                return false;
            };
            paused.uFlags = co::NIF::ICON;
            w::Shell_NotifyIcon(co::NIM::MODIFY, paused).is_ok()
        } else {
            // 启动时 `logo.ico` 缺失会让 normal 槽位保持空图标；后续切换时
            // 再试一次加载（与原先惰性缓存语义一致），仍缺则返回 false。
            if state.normal.hIcon == w::HICON::NULL {
                let Some(icon) = load_icon(file) else {
                    return false;
                };
                let Some(hwnd) = find_tray_hwnd() else {
                    return false;
                };
                let mut normal = nid(hwnd, icon);
                normal.set_szTip(if PAUSED.load(Ordering::Relaxed) {
                    "KeyFlux（已暂停）"
                } else {
                    "KeyFlux"
                });
                state.normal = normal;
            }
            state.normal.uFlags = co::NIF::ICON;
            w::Shell_NotifyIcon(co::NIM::MODIFY, &state.normal).is_ok()
        }
    }

    fn tray_proc(_hwnd: HWND, msg: u32, wp: usize, lp: isize) -> Option<isize> {
        match msg {
            WM_TRAYICON => {
                let ev = lp as u32;
                if ev == WM_RBUTTONUP {
                    show_menu();
                } else if ev == WM_LBUTTONUP {
                    // 🔴 HK-19：左键执行**默认项**，不是硬编码暂停。
                    //
                    // AHK `KeyFlux.ahk:281-282` 用 `A_TrayMenu.Default` +
                    // `ClickCount := 1`：单击直接触发默认项，不弹菜单。
                    // 默认值当前就是「暂停」，与旧行为等价，但这里走同一张表 ——
                    // 将来加「设为默认项」不用再改这里。
                    match default_item() {
                        ID_RELOAD => send(TrayCommand::Reload),
                        ID_SETTINGS => send(TrayCommand::Settings),
                        ID_WINDOWSPY => send(TrayCommand::WindowSpy),
                        ID_EXIT => send(TrayCommand::Exit),
                        // 含 ID_PAUSE 与任何异常值：暂停是安全的兜底。
                        _ => send(TrayCommand::TogglePause),
                    }
                }
                Some(0)
            }
            WM_COMMAND => {
                dispatch(wp);
                Some(0)
            }
            WM_DESTROY => {
                winhost::quit_message();
                Some(0)
            }
            _ => None,
        }
    }

    /// 按菜单项 id 分发命令（`WM_COMMAND` 与 `TrackPopupMenu` 共用）。
    fn dispatch(id: usize) {
        match id {
            ID_PAUSE => send(TrayCommand::TogglePause),
            ID_RELOAD => send(TrayCommand::Reload),
            ID_SETTINGS => send(TrayCommand::Settings),
            ID_WINDOWSPY => send(TrayCommand::WindowSpy),
            ID_EXIT => send(TrayCommand::Exit),
            _ => {}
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

    /// 弹出右键菜单（winsafe `HMENU` 安全 API）。
    ///
    /// 🔴 `SetForegroundWindow` 是必须的：不调用的话菜单点外面不会消失，
    ///    这是 `TrackPopupMenu` 的经典陷阱。
    fn show_menu() {
        let Some(hwnd) = find_tray_hwnd() else {
            return;
        };
        let Ok(mut menu) = w::HMENU::CreatePopupMenu() else {
            return;
        };

        let pause_flags = if PAUSED.load(Ordering::Relaxed) {
            co::MF::STRING | co::MF::CHECKED
        } else {
            co::MF::STRING
        };
        let _ = menu.AppendMenu(
            pause_flags,
            w::IdMenu::Id(ID_PAUSE as u16),
            w::BmpPtrStr::from_str("暂停 / 恢复"),
        );
        let _ = menu.AppendMenu(
            co::MF::STRING,
            w::IdMenu::Id(ID_RELOAD as u16),
            w::BmpPtrStr::from_str("重新加载配置"),
        );
        let _ = menu.AppendMenu(
            co::MF::STRING,
            w::IdMenu::Id(ID_SETTINGS as u16),
            w::BmpPtrStr::from_str("设置"),
        );
        // 🔴 HK-18：窗口探测器放在「设置」之后、分隔线之前。
        //
        // 它和「设置」同属工具类，与下面「退出」这种终止操作分开。
        let _ = menu.AppendMenu(
            co::MF::STRING,
            w::IdMenu::Id(ID_WINDOWSPY as u16),
            w::BmpPtrStr::from_str("查看窗口标识符"),
        );
        let _ = menu.AppendMenu(co::MF::SEPARATOR, w::IdMenu::None, w::BmpPtrStr::None);
        let _ = menu.AppendMenu(
            co::MF::STRING,
            w::IdMenu::Id(ID_EXIT as u16),
            w::BmpPtrStr::from_str("退出"),
        );

        let pt = w::GetCursorPos().unwrap_or_default();
        let _ = hwnd.SetForegroundWindow();
        let cmd = menu.TrackPopupMenu(co::TPM::RETURNCMD | co::TPM::RIGHTBUTTON, pt, &hwnd);
        let _ = menu.DestroyMenu();

        if let Ok(Some(cmd)) = cmd {
            // 走和 WM_COMMAND 相同的分发
            if cmd > 0 {
                dispatch(cmd as usize);
            }
        }
    }

    /// 在独立线程上创建托盘图标。
    ///
    /// 返回后托盘窗口异步创建（托盘图标就绪后 `STATE` 才有值）。
    pub fn spawn(tx: Sender<TrayCommand>) -> std::io::Result<()> {
        let _ = CMD_TX.set(tx);

        std::thread::Builder::new()
            .name("kf-tray".into())
            .spawn(run)?;
        Ok(())
    }

    fn run() {
        const CLASS_NAME: &str = "KeyFluxTrayWindow";

        if winhost::register_class(CLASS_NAME, 0).is_err() {
            return;
        }

        let title = tray_title();
        let opts = WindowOpts {
            class_name: CLASS_NAME,
            title: &title,
            visible: false,
            style: WS_OVERLAPPED.0,
            ex_style: WS_EX_TOOLWINDOW.0,
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        };
        let Ok(hwnd) = winhost::create_window(opts, tray_proc) else {
            return;
        };

        // 加图标
        if let Some(state) = init_state() {
            let _ = w::Shell_NotifyIcon(co::NIM::ADD, &state.normal);
            if let Ok(mut slot) = STATE.lock() {
                *slot = Some(state);
            }
        }

        // 消息泵（阻塞等待消息，直到 WM_QUIT）。
        let _ = winhost::run_loop(|| false);

        // 退出前移除图标
        if let Ok(mut slot) = STATE.lock() {
            if let Some(state) = slot.take() {
                let _ = w::Shell_NotifyIcon(co::NIM::DELETE, &state.normal);
            }
        }
        let _ = winhost::destroy_window(hwnd);
    }

    /// 更新提示文字（暂停时显示「已暂停」）。
    pub fn set_paused(paused: bool) {
        PAUSED.store(paused, Ordering::Relaxed);
        let Ok(mut guard) = STATE.lock() else {
            return;
        };
        let Some(state) = guard.as_mut() else {
            return;
        };
        let tip = if paused {
            "KeyFlux（已暂停）"
        } else {
            "KeyFlux"
        };
        state.normal.set_szTip(tip);
        if let Some(paused_slot) = state.paused.as_mut() {
            paused_slot.set_szTip(tip);
        }
        state.normal.uFlags = co::NIF::TIP;
        let _ = w::Shell_NotifyIcon(co::NIM::MODIFY, &state.normal);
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
