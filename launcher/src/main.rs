//! KeyFlux 启动器 —— 用户双击的入口。
//!
//! # 为什么需要它
//!
//! 引擎 `kf-engine.exe` 要装 `WH_KEYBOARD_LL`，必须管理员权限才能拿到高完整性
//! 令牌。用户不可能每次都去翻「任务计划程序」，所以这里给一个双击入口。
//!
//! # 为什么是调计划任务，不是直接 spawn 引擎
//!
//! 普通进程 `CreateProcess` 出来的子进程**继承父进程令牌**。即使以管理员身份
//! 运行本启动器，直接 spawn 也有两个问题：
//!
//! 1. UAC 弹窗由本进程触发，用户取消就什么都不会发生，体验割裂；
//! 2. 计划任务还负责「单实例」「工作目录」「日志路径」这些配置，
//!    直接 spawn 要把它们抄一遍，抄错就出现「两个实例抢钩子」这类问题。
//!
//! 调 `schtasks /run` 则完全复用已有配置 —— 计划任务是唯一权威。
//!
//! # 实测确认（2026-11-30）
//!
//! 计划任务配的是 `RunLevel=HighestAvailable` + `LogonType=InteractiveToken`，
//! 普通权限会话执行 `schtasks /run /tn KeyFlux` 返回 SUCCESS，引擎正常拉起。
//! 所以本启动器**不需要**自己提权。

// release 版是窗口子系统：双击时不闪控制台窗口。
// 控制台输出仅调试构建保留；失败信息仍用 MessageBox 展示，同时写入 logs/launcher.log。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::process::{Command, ExitCode};

/// 计划任务名。与 `schtasks` 里的 `/tn` 值一致。
const TASK_NAME: &str = "KeyFlux";

/// 初始化本地日志：`<exe 所在目录>/logs/launcher.log`（kf-log；级别/轮转由其管理）。
fn init_logging() {
    let main = std::env::current_exe().ok().and_then(|exe| {
        exe.parent()
            .map(|dir| dir.join("logs").join("launcher.log"))
    });
    let mut cfg = match main {
        Some(path) => {
            let mut cfg = kf_log::LogConfig::new("launcher", path);
            cfg.mirror_console = cfg!(debug_assertions);
            cfg
        }
        None => kf_log::LogConfig::console_only("launcher"),
    };
    cfg.auto_flush = true;
    let _ = kf_log::init(cfg);
    kf_log::install_panic_hook();
}

/// 用原始 FFI 弹一个错误框。
///
/// # 为什么不引入 windows crate
///
/// 启动器只依赖标准库。为一个错误框拉进整个 windows crate 不划算 ——
/// user32.dll 的 MessageBoxW 是稳定 ABI，直接声明即可。
#[cfg(windows)]
fn show_error(text: &str) {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(
            hwnd: *mut core::ffi::c_void,
            text: *const u16,
            caption: *const u16,
            flags: u32,
        ) -> i32;
    }

    const MB_OK: u32 = 0x0000_0000;
    const MB_ICONERROR: u32 = 0x0000_0010;
    const MB_TOPMOST: u32 = 0x0004_0000;

    let text_w: Vec<u16> = OsStr::new(text).encode_wide().chain(Some(0)).collect();
    let cap_w: Vec<u16> = OsStr::new("KeyFlux 启动失败")
        .encode_wide()
        .chain(Some(0))
        .collect();
    // SAFETY: 两个缓冲都以 0 结尾且在本调用期间存活；MessageBoxW 同步返回。
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text_w.as_ptr(),
            cap_w.as_ptr(),
            MB_OK | MB_ICONERROR | MB_TOPMOST,
        );
    }
}

#[cfg(not(windows))]
fn show_error(text: &str) {
    eprintln!("{text}");
}

fn main() -> ExitCode {
    init_logging();
    kf_log::log_info!(target: "launcher", "启动计划任务: schtasks /run /tn {TASK_NAME}");

    // `schtasks` 是系统自带，不依赖任何第三方。
    //
    // 🔴 用 `creation_flags(CREATE_NO_WINDOW)` 而不是 `Command::new("cmd")`：
    //    后者会闪一个黑框。`schtasks.exe` 是控制台程序，直接调也会闪，
    //    所以两个都要加标志。
    let mut cmd = Command::new("schtasks");
    cmd.args(["/run", "/tn", TASK_NAME]);

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let code = match cmd.status() {
        Ok(s) if s.success() => {
            kf_log::log_info!(target: "launcher", "schtasks 启动成功");
            ExitCode::SUCCESS
        }
        Ok(s) => {
            let msg = format!(
                "启动失败：schtasks 退出码 {:?}\n\n请检查计划任务「{TASK_NAME}」是否存在、是否被禁用。\n\n可在终端执行：\n    schtasks /query /tn {TASK_NAME}\n\n若任务缺失，请重新运行安装脚本。",
                s.code()
            );
            eprintln!("{msg}");
            kf_log::log_error!(target: "launcher", "schtasks 退出码 {:?}", s.code());
            show_error(&msg);
            ExitCode::FAILURE
        }
        Err(e) => {
            let msg = format!("启动失败：无法执行 schtasks（{e}）");
            eprintln!("{msg}");
            kf_log::log_error!(target: "launcher", "无法执行 schtasks: {e}");
            show_error(&msg);
            ExitCode::FAILURE
        }
    };
    kf_log::flush();
    code
}
