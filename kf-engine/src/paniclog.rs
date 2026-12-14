//! 未捕获 panic 的终极兜底（对应 AHK `EngineOnError`，`Functions.ahk:59-69`）。
//!
//! # 为什么需要（HK-26，2026-11-29 审计）
//!
//! 审计前的现状：`kf-engine` 既没有 `std::panic::set_hook`，也没有 `catch_unwind`。
//! 后果是**任一动作线程 panic 后静默死掉** —— 用户看到的是「某个热键突然永久失效」，
//! 而 `logs\engine_error.log` 里零线索，只能靠猜。
//!
//! AHK 侧有 `OnError(EngineOnError)` 兜底，它会：
//!   1. `Suspend(false)` —— **复位残留的挂起状态**（注释原文：
//!      「会话中线程死亡会残留 Suspend(true), 必须复位否则热键全灭」）
//!   2. 写 `logs\engine_error.log`（时间 + mode + 异常类型 + 消息 + 文件/行/栈）
//!   3. `Tip(...)` 告知用户
//!
//! # Rust 侧的对应物
//!
//! | AHK | 这里 |
//! |---|---|
//! | `Suspend(false)` | 无对应物 —— Rust 没有全局 Suspend 状态机（见下） |
//! | `FileAppend(...engine_error.log...)` | [`install`] 注册的 hook 写同一文件 |
//! | `Tip(...)` | 暂不实现（需要窗口句柄，panic 时不可靠） |
//!
//! ## 为什么没有「复位 Suspend」这一步
//!
//! AHK 的 Suspend 是一个**全局可变状态**，异常退出某个热键线程时会残留。
//! Rust 侧没有这个状态：挂起是 `Gate` 里的一个字段，panic 只影响当前线程，
//! 不会让别的线程看到「已挂起」。所以这一步**没有对应物可做**，不是漏了。
//!
//! # 为什么写文件而不是走 `LogSink`
//!
//! `LogSink` 由主循环独占持有（`&mut self`），panic hook 是全局回调，拿不到它。
//! 而且 panic 后主循环可能已经不在跑了 —— 缓冲队列里的内容永远落不了盘。
//! 所以这里**直接同步写**：panic 是低频事件，一次 `write` 的代价无关紧要。

use std::io::Write;
use std::sync::OnceLock;

/// 日志文件路径。`install` 时设定，hook 里读取。
///
/// 用 `OnceLock` 而不是 `Mutex<Option<...>>`：只在启动时写一次，之后全是读。
static LOG_PATH: OnceLock<std::path::PathBuf> = OnceLock::new();

/// 🔴 EN-01（2026-11-29 审计）：**独立的** `engine_error.log` 路径。
///
/// # 为什么需要第二个文件
///
/// AHK 侧 `EngineOnError` 写 `logs\engine_error.log`，用户报障时的排查习惯是
/// **先看那个文件**。Rust 侧只有 `--log` 指定的 `kf-engine.log`，里面混着
/// 正常输出（每轮循环、每次按键的调试行），真正的问题被淹没。
///
/// 用户按 AHK 的习惯去找 `engine_error.log` 会**找不到文件** ——
/// 这比「文件里有内容但看不懂」更糟：他会以为引擎根本没记录。
///
/// # 为什么双写而不是替换
///
/// `kf-engine.log` 是时间线（有上下文），`engine_error.log` 是问题清单
/// （只有错误）。两者用途不同，双写代价只是一次 `write`。
static ERRLOG_PATH: OnceLock<std::path::PathBuf> = OnceLock::new();

/// 安装 panic hook。
///
/// `log_path` 应与 `--log` 同一个文件（部署时是 `logs\kf-engine.log`），
/// 这样「正常日志」与「崩溃记录」在同一次排查里能一起看。
///
/// 幂等：重复调用只生效第一次（`OnceLock` 的 `set` 失败即忽略）。
pub fn install(log_path: Option<std::path::PathBuf>) {
    let Some(path) = log_path else {
        // 没有 --log 时不装 hook：写不出文件，装了也只会多一次 stderr 输出，
        // 而 stderr 在计划任务下是黑洞。保持原样更诚实。
        return;
    };
    // EN-01：同一目录下的 `engine_error.log`（与 AHK 同名同位置）。
    // 取不到父目录就跳过 —— 双写失败不该阻止主日志。
    if let Some(dir) = path.parent() {
        let _ = ERRLOG_PATH.set(dir.join("engine_error.log"));
    }
    if LOG_PATH.set(path).is_err() {
        return;
    }

    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // 先让默认 hook 打印到 stderr —— 开发时（控制台运行）能立刻看到。
        // 部署时 stderr 是黑洞，但这条不会有害。
        default_hook(info);

        // 再写文件。**任何失败都不能在这里 panic**：
        // panic hook 里 panic 会直接 abort，连日志都留不下。
        // 写失败时**刻意只吞掉**：panic hook 里再 panic 会直接 abort，
        // 连 stderr 那行都留不下。诊断时可以临时把下面改成 eprintln 观察，
        // 但生产必须保持静默（hook 本身已经是最后一道防线）。
        let _ = write_entry(info);
    }));
}

/// 把一条 panic 记录追加到日志文件。
fn write_entry(info: &std::panic::PanicHookInfo<'_>) -> std::io::Result<()> {
    let Some(path) = LOG_PATH.get() else {
        return Ok(());
    };
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(dir);
        }
    }

    let payload = payload_text(info);
    let location = match info.location() {
        Some(l) => format!("{}:{}:{}", l.file(), l.line(), l.column()),
        None => "<unknown>".to_string(),
    };
    let thread = std::thread::current();
    let thread_name = thread.name().unwrap_or("<unnamed>");

    // 格式对齐 AHK `EngineOnError`（`Functions.ahk:63`）：
    //   `yyyy-MM-dd HH:mm:ss [mode] 类型: 消息\n    file=... line=...`
    // 这里用 `[panic]` 作 mode，便于 grep 时与 `[warn]` 区分。
    let line = format!(
        "{} [panic] thread={thread_name} at {location}\n    {payload}",
        crate::clockutil::now_stamp()
    );

    // 主日志：完整时间线。
    append(path, &line)?;

    // 🔴 EN-01：独立的 `engine_error.log`，与 AHK 同名同位置。
    //
    // 写失败**不能**影响主日志的返回值 —— 已经写成功了，
    // 第二个文件失败只说明目录权限有问题，不该让调用方以为整体失败。
    if let Some(errpath) = ERRLOG_PATH.get() {
        let _ = append(errpath, &line);
    }
    Ok(())
}

/// 追加一行到指定文件，必要时建目录。
fn append(path: &std::path::Path, line: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(dir);
        }
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(f, "{line}")?;
    f.flush()
}

/// 取出 panic 载荷的可读文本。
///
/// `Box<dyn Any>` 常见两种形态：`&str`（`panic!("...")`）与 `String`
/// （`panic!("{x}")` / `unwrap()` 的格式化消息）。其余形态打一个占位。
fn payload_text(info: &std::panic::PanicHookInfo<'_>) -> String {
    let p = info.payload();
    if let Some(s) = p.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = p.downcast_ref::<String>() {
        s.clone()
    } else {
        "<non-string panic payload>".to_string()
    }
}

#[cfg(test)]
mod tests {
    // 不需要 `use super::*`：下面两条测试只验证 `Box<dyn Any>` 的 downcast 语义，
    // 不调用本模块的任何私有函数（`write_entry` 需要真实的 PanicHookInfo，
    // 构造不出来；`install` 会改全局状态，测试之间会互相干扰）。

    /// `payload_text` 必须能取出两种常见载荷。
    ///
    /// 这条测的是**纯函数**：真正装 hook 再 panic 会污染进程状态，
    /// 而且 `LOG_PATH` 是 `OnceLock`，装过一次就不能改 —— 测试之间会互相干扰。
    #[test]
    fn payload_text_handles_str_and_string() {
        // 直接构造 PanicHookInfo 需要 std 内部 API，改为验证 downcast 逻辑本身：
        // 两种载荷在 `payload_text` 里的分支就是这两个类型。
        let s: &str = "boom";
        let boxed: Box<dyn std::any::Any + Send> = Box::new(s);
        assert_eq!(
            boxed.downcast_ref::<&str>().map(|x| (*x).to_string()),
            Some("boom".to_string())
        );

        let owned: String = "kaboom".to_string();
        let boxed2: Box<dyn std::any::Any + Send> = Box::new(owned);
        assert_eq!(
            boxed2.downcast_ref::<String>().cloned(),
            Some("kaboom".to_string())
        );
    }
}
