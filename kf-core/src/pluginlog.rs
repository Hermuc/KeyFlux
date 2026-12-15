//! 插件独立日志（QS-08）。
//!
//! # 对应 AHK
//!
//! `QuickSwitch.ahk:36-43` 的 `QSLogWarn`：
//!
//! ```ahk
//! QSLogWarn(context, detail := "") {
//!   try {
//!     line := "[warn][quick_switch] " context
//!     if (detail != "")
//!       line .= " | " detail
//!     FileAppend(FormatTime(, "yyyy-MM-dd HH:mm:ss") " " line "`n", A_Temp "\kf_plugin_warn.log", "UTF-8")
//!   }
//! }
//! ```
//!
//! # 🔴 为什么插件日志要**独立**，不进 `engine_error.log`
//!
//! AHK 原文的论证（`QuickSwitch.ahk:29-31`）：
//!
//! > 与引擎 EngineLogWarn 的分工: 引擎错误进 `logs\engine_error.log`, 插件错误进
//! > `%TEMP%\kf_plugin_warn.log` —— 插件**不写引擎日志目录**, 保持插件与引擎解耦
//! > (删插件即删其全部痕迹; 探针单独 #Include 本文件时也无跨模块符号依赖)。
//!
//! 这条分工不只是洁癖：删掉插件目录后，引擎日志里不该留下指向不存在代码的行，
//! 否则排查时会追到一个已经不在的东西。
//!
//! # 2026-12-15：统一日志镜像
//!
//! `warn` 仍写 `%TEMP%\kf_plugin_warn.log` 兼容既有行为，同时镜像到 kf-log（target=`plugin`），
//! 让引擎主日志也能看到插件告警；独立文件与 API 保持不变。
//!
//! # 写失败不能变成新故障
//!
//! AHK 用 `try` 包住整个函数体，注释写「记录失败绝不能变成新的故障源」。
//! 这里同样：所有失败静默吞掉，返回 `bool` 让调用方可选地感知。

/// 日志文件名（放在 `%TEMP%` 下）。
pub const LOG_FILE: &str = "kf_plugin_warn.log";

/// 记一条插件警告。
///
/// `context` 是失败位置（建议写函数名），`detail` 是补充信息。
///
/// 返回 `true` 表示写成功。**调用方通常可以忽略返回值** ——
/// 记日志失败不该影响主流程，返回 bool 只是为了测试与诊断。
pub fn warn(plugin_id: &str, context: &str, detail: &str) -> bool {
    // 2026-12-15 起：同时镜像到统一日志（target=plugin），保留旧 %TEMP% 文件兼容。
    let mut unified = format!("[{plugin_id}] {context}");
    if !detail.is_empty() {
        unified.push_str(" | ");
        unified.push_str(detail);
    }
    kf_log::log_owned(kf_log::Level::Warn, "plugin", unified);
    let Some(dir) = temp_dir() else {
        return false;
    };
    warn_to(&dir.join(LOG_FILE), plugin_id, context, detail)
}

/// 同 [`warn`]，但写到指定路径。
///
/// # 为什么要拆出这一层
///
/// 测试需要写**各自的**临时文件，而不能靠改 `TEMP` 环境变量 ——
/// `std::env::set_var` 是进程级全局状态，cargo 并行跑测试时会互相覆盖，
/// 导致「同一份代码跑三次两次失败、失败项还不一样」。
/// 实测踩到过，所以这里把路径参数化，测试直接传自己的路径。
fn warn_to(path: &std::path::Path, plugin_id: &str, context: &str, detail: &str) -> bool {
    // 格式逐字对齐 AHK：`yyyy-MM-dd HH:mm:ss [warn][<plugin>] <context> | <detail>`
    // 时间戳用本地时间（AHK 的 `FormatTime` 默认本地）。
    let mut line = format!("{} [warn][{plugin_id}] {context}", local_stamp());
    if !detail.is_empty() {
        line.push_str(" | ");
        line.push_str(detail);
    }

    use std::io::Write;
    let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    else {
        return false;
    };
    // AHK 用 `"UTF-8"` 参数，不写 BOM。
    writeln!(f, "{line}").is_ok()
}

/// 本地时间戳，格式 `yyyy-MM-dd HH:mm:ss`。
///
/// # 为什么自己算而不用 Win32
///
/// `kf-core` 只依赖 `serde` + `windows`，但后者是**可选**的（非 Windows 构建也要能编译）。
/// 这个模块要跨平台可测，所以用 `SystemTime` + 时区偏移自己拼。
///
/// 时区偏移取 `GetTimeZoneInformation` 太重；这里用固定 +8 不诚实（用户可能不在东八区）。
/// 折中：**用 UTC 但在行首标注 `Z`**，让读日志的人知道这是 UTC。
/// 这与 AHK 的本地时间不同，但比「假装本地时间其实是 UTC」诚实。
/// 若将来需要严格本地时间，应在 `kf-engine` 侧传入偏移。
fn local_stamp() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_utc(secs)
}

/// 把 Unix 秒数格式化成 `yyyy-MM-dd HH:mm:ssZ`。
///
/// 纯函数，可单测（不依赖系统时钟）。
pub fn format_utc(secs: u64) -> String {
    // 日期换算用「civil from days」算法（Howard Hinnant），
    // 避免引 chrono 这类依赖 —— 只需要一个格式化的字符串。
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (h, mi, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);

    // 1970-01-01 是第 0 天。
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };

    format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02}Z")
}

/// `%TEMP%` 目录。
fn temp_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("TEMP")
        .or_else(|| std::env::var_os("TMP"))
        .map(std::path::PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 🔴 日期换算必须准 —— 这是手写算法，最容易错。
    ///
    /// 用几个已知时间点交叉验证：纪元、闰年 2 月 29、年末跨年。
    #[test]
    fn format_utc_matches_known_timestamps() {
        // 1970-01-01 00:00:00 UTC
        assert_eq!(format_utc(0), "1970-01-01 00:00:00Z");
        // 2000-01-01 00:00:00 UTC（纪元秒 946684800）
        assert_eq!(format_utc(946_684_800), "2000-01-01 00:00:00Z");
        // 2024-02-29 12:34:56 UTC（闰日）
        assert_eq!(format_utc(1_709_210_096), "2024-02-29 12:34:56Z");
        // 2026-12-31 23:59:59 UTC（年末）
        assert_eq!(format_utc(1_798_761_599), "2026-12-31 23:59:59Z");
    }

    /// 时间部分的分秒换算。
    #[test]
    fn format_utc_handles_time_of_day() {
        // 1970-01-02 00:00:00
        assert_eq!(format_utc(86_400), "1970-01-02 00:00:00Z");
        // 1970-01-01 01:02:03
        assert_eq!(format_utc(3_723), "1970-01-01 01:02:03Z");
    }

    /// 日志文件名与 AHK 一致。
    #[test]
    fn log_file_name_matches_ahk() {
        assert_eq!(LOG_FILE, "kf_plugin_warn.log");
    }

    /// 🔴 写失败不能 panic —— AHK 用 try 包住整个函数体，注释写
    /// 「记录失败绝不能变成新的故障源」。
    #[test]
    fn warn_never_panics() {
        // 正常路径：写进真实 %TEMP%。
        let _ = warn("quick_switch", "test", "detail");
        // 空参数也不该崩。
        let _ = warn("", "", "");
    }

    /// 🔴 测试隔离：每条测试用**独立的文件路径**。
    ///
    /// # 踩过的两个坑（都真踩了）
    ///
    /// 1. 第一版让所有测试写同一个 `%TEMP%\kf_plugin_warn.log`，用
    ///    `after[before.len()..]` 截出本次新增。cargo 并行跑时别的测试会插进来，
    ///    `before.len()` 失效 ⇒ 假红。
    /// 2. 第二版改成 `std::env::set_var("TEMP", 各自目录)`。**仍然 flaky**：
    ///    `set_var` 是**进程级全局状态**，多个测试线程同时改同一个变量，
    ///    后写的覆盖先写的。实测连跑三次：两次失败、失败项还不一样。
    ///
    /// 正确做法是**不碰全局状态**：`warn_to` 接受路径参数，测试直接传自己的。
    fn unique_path(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "kf-pluginlog-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        dir.join(LOG_FILE)
    }

    /// 写入的格式与 AHK 对齐。
    ///
    /// 只验证「能写出一行、含关键字段」，不验证时间戳具体值（依赖当前时钟）。
    #[test]
    fn warn_writes_expected_format() {
        let path = unique_path("format");
        assert!(
            warn_to(&path, "quick_switch", "some_fn", "path=/x"),
            "写入应成功"
        );

        let content = std::fs::read_to_string(&path).expect("应已写入");
        assert!(
            content.contains("[warn][quick_switch]"),
            "应有插件前缀: {content}"
        );
        assert!(content.contains("some_fn"), "应有 context: {content}");
        assert!(content.contains("| path=/x"), "应有 detail: {content}");
        assert!(content.ends_with('\n'), "应以换行结尾: {content:?}");

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// detail 为空时**不**追加分隔符（AHK 的 `if (detail != "")`）。
    #[test]
    fn empty_detail_adds_no_separator() {
        let path = unique_path("nodetail");
        assert!(warn_to(&path, "p", "ctx", ""));

        let content = std::fs::read_to_string(&path).expect("应已写入");
        assert!(
            !content.contains(" | "),
            "空 detail 不该有分隔符: {content:?}"
        );

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
