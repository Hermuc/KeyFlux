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

use std::process::{Command, ExitCode};

/// 计划任务名。与 `schtasks` 里的 `/tn` 值一致。
const TASK_NAME: &str = "KeyFlux";

fn main() -> ExitCode {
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

    match cmd.status() {
        Ok(s) if s.success() => ExitCode::SUCCESS,
        Ok(s) => {
            eprintln!("启动失败：schtasks 退出码 {:?}", s.code());
            eprintln!("请检查计划任务 '{TASK_NAME}' 是否存在：");
            eprintln!("    schtasks /query /tn {TASK_NAME}");
            ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("启动失败：无法执行 schtasks（{e}）");
            ExitCode::FAILURE
        }
    }
}
