//! 启动期致命错误的用户提示。
//!
//! # 为什么需要它
//!
//! 引擎由计划任务拉起，release 版是 `windows_subsystem = "windows"`：
//! 没有控制台，`eprintln!` 的输出被系统直接丢弃。启动失败（配置读不出、
//! 配置解析失败、键盘钩子装不上）时，用户看到的现象只是「双击后什么都没发生」
//! 或「所有热键都没反应」，而日志里也可能一个字都没有 —— 无从排查。
//!
//! 这里提供统一的出口：把原因写进 `--log` 指定的日志文件（尽力而为），
//! 再弹一个错误框让用户当场看到，最后按原退出码退出。
//!
//! # 为什么不在主循环里用
//!
//! 运行期的普通错误（命令执行失败、设置面板打不开等）不该打断用户，
//! 用 `tiptqueue` 显示一条提示即可。`fatal_startup` 只用于「程序无法继续」
//! 的场景。

use std::io::Write;

/// 读取命令行里 `flag` 后面那个参数（与 `main.rs` 的 `arg_value` 同语义）。
fn arg_value(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

/// 把一行错误追加到 `--log` 指定的文件（尽力而为，失败不报）。
///
/// 此时 `LogSink` 还没建立（或已经不可用），所以直接写文件。
fn append_log(line: &str) {
    let args: Vec<String> = std::env::args().collect();
    let Some(path) = arg_value(&args, "--log") else {
        return;
    };
    if let Some(dir) = std::path::Path::new(&path).parent() {
        if !dir.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(dir);
        }
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(f, "[fatal] {line}");
    }
}

/// 启动期致命错误：写日志 → 弹错误框 → 退出。
///
/// `code` 与原来各分支的 `process::exit` 保持一致的退出码。
pub fn fatal_startup(title: &str, message: &str, code: i32) -> ! {
    eprintln!("{title}: {message}");
    append_log(&format!("{title}: {}", message.replace('\n', " ")));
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
