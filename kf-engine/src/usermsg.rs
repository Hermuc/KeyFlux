//! 启动期致命错误的用户提示。
//!
//! # 为什么需要它
//!
//! 引擎由计划任务拉起，release 版是 `windows_subsystem = "windows"`：
//! 没有控制台，`eprintln!` 的输出被系统直接丢弃。启动失败（配置读不出、
//! 配置解析失败、键盘钩子装不上）时，用户看到的现象只是「双击后什么都没发生」
//! 或「所有热键都没反应」，而日志里也可能一个字都没有 —— 无从排查。
//!
//! 这里提供统一的出口：把原因写进日志（主日志 + `engine_error.log`），
//! 再弹一个错误框让用户当场看到，最后按原退出码退出。
//!
//! # 为什么不在主循环里用
//!
//! 运行期的普通错误（命令执行失败、设置面板打不开等）不该打断用户，
//! 用 `tiptqueue` 显示一条提示即可。`fatal_startup` 只用于「程序无法继续」
//! 的场景。

/// 读取命令行里 `flag` 后面那个参数（与 `main.rs` 的 `arg_value` 同语义）。
fn arg_value(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

/// 把启动期致命错误写入日志。
///
/// 优先走已初始化的 kf-log（同时进入主日志与 `engine_error.log`）；
/// 若此时日志器尚未初始化（极早期失败），按 `--log` 推导路径直写兜底。
fn log_fatal(line: &str) {
    if kf_log::is_initialized() {
        kf_log::log_owned(kf_log::Level::Error, "fatal", line.to_string());
        kf_log::flush();
        return;
    }
    let args: Vec<String> = std::env::args().collect();
    let Some(path) = arg_value(&args, "--log") else {
        return;
    };
    let main = std::path::PathBuf::from(&path);
    let error = main.parent().map(|dir| dir.join("engine_error.log"));
    kf_log::write_early_error(Some(&main), error.as_deref(), "engine", "fatal", line);
}

/// 启动期致命错误：写日志 → 弹错误框 → 退出。
///
/// `code` 与原来各分支的 `process::exit` 保持一致的退出码。
pub fn fatal_startup(title: &str, message: &str, code: i32) -> ! {
    eprintln!("{title}: {message}");
    log_fatal(&format!("{title}: {}", message.replace('\n', " ")));
    show_error(title, message);
    std::process::exit(code);
}

/// 只弹一个错误框（不退出）。供启动警告类场景使用。
#[cfg(windows)]
pub fn show_error(title: &str, message: &str) {
    use windows::core::HSTRING;
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK, MB_TOPMOST};
    // SAFETY: 两个 HSTRING 在本栈帧内有效；MessageBoxW 同步返回。
    unsafe {
        let _ = MessageBoxW(
            None,
            &HSTRING::from(message),
            &HSTRING::from(title),
            MB_OK | MB_ICONERROR | MB_TOPMOST,
        );
    }
}

/// 非 Windows 构建：没有弹窗，退回 stderr。
#[cfg(not(windows))]
pub fn show_error(_title: &str, message: &str) {
    eprintln!("{message}");
}
