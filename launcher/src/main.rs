//! KeyFlux 启动器 —— 用户双击的入口。
//!
//! # 为什么需要它
//!
//! 引擎 `kf-engine.exe` 要装 `WH_KEYBOARD_LL`，必须管理员权限才能拿到高完整性
//! 令牌。用户不可能每次都去翻「任务计划程序」，所以这里给一个双击入口。
//!
//! # 为什么是触发计划任务，不是直接 spawn 引擎
//!
//! 普通进程 `CreateProcess` 出来的子进程**继承父进程令牌**。即使以管理员身份
//! 运行本启动器，直接 spawn 也有两个问题：
//!
//! 1. UAC 弹窗由本进程触发，用户取消就什么都不会发生，体验割裂；
//! 2. 计划任务还负责「单实例」「工作目录」「日志路径」这些配置，
//!    直接 spawn 要把它们抄一遍，抄错就出现「两个实例抢钩子」这类问题。
//!
//! # 为什么不再调 `schtasks.exe`
//!
//! 2026-12-30 实测：本机 `schtasks.exe` 自身损坏 —— 对任何参数（含 `/?`）都立即
//! 退出 -1、零输出；计划任务本身健康。改走计划任务 COM API
//! （`kf_win::api::task::task_connect` + `task_run`），不依赖外部进程，也不再
//! 受 `schtasks` 退出码误导。
//!
//! # 实测确认（2026-11-30）
//!
//! 计划任务配的是 `RunLevel=HighestAvailable` + `LogonType=InteractiveToken`，
//! 普通权限会话触发该任务即可拉起引擎（COM `IRegisteredTask::Run` 同样验证）。

// release 版是窗口子系统：双击时不闪控制台窗口。
// 控制台输出仅调试构建保留；失败信息仍用 MessageBox 展示，同时写入 logs/launcher.log。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::process::ExitCode;

/// 计划任务名。与安装/设置面板 / api-parity 同一真源。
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

/// 通过 kf-win 的安全封装弹错误框（不再在本 crate 内声明 FFI）。
#[cfg(windows)]
fn show_error(text: &str) {
    kf_win::api::message_box_error(text, "KeyFlux 启动失败");
}

#[cfg(not(windows))]
fn show_error(text: &str) {
    eprintln!("{text}");
}

/// 触发计划任务。返回 `Ok(())` = 已发出运行请求（任务状态交给 Task Scheduler
/// 管理）；`Err(原因)` = 任务不存在 / 计划任务服务不可用。
#[cfg(windows)]
fn run_scheduled_task() -> Result<(), String> {
    let handle = kf_win::api::task::task_connect()
        .ok_or_else(|| "无法连接计划任务服务（Schedule）".to_string())?;
    if kf_win::api::task::task_run(&handle, TASK_NAME) {
        Ok(())
    } else {
        Err(format!("计划任务「{TASK_NAME}」不存在或无法启动"))
    }
}

#[cfg(not(windows))]
fn run_scheduled_task() -> Result<(), String> {
    Err("仅支持 Windows".to_string())
}

fn main() -> ExitCode {
    init_logging();
    kf_log::log_info!(target: "launcher", "启动计划任务: {TASK_NAME}（COM IRegisteredTask::Run）");

    let code = match run_scheduled_task() {
        Ok(()) => {
            kf_log::log_info!(target: "launcher", "计划任务已触发");
            ExitCode::SUCCESS
        }
        Err(reason) => {
            let msg = format!(
                "启动失败：{reason}\n\n请确认计划任务「{TASK_NAME}」存在且未被禁用。\n\n可在终端执行：\n    schtasks /query /tn {TASK_NAME}\n\n若任务缺失，请重新运行安装脚本。"
            );
            kf_log::log_error!(target: "launcher", "{reason}");
            show_error(&msg);
            ExitCode::FAILURE
        }
    };
    kf_log::flush();
    code
}
