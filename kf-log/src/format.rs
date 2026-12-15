//! 日志行格式化与截断。

use std::fmt::Arguments;

use crate::level::Level;
use crate::time;

/// 单条日志消息正文的最大字符数；超出截断并追加标记。
pub const DEFAULT_MAX_LINE_CHARS: usize = 2000;

/// 把 `fmt::Arguments` 转成拥有所有权的字符串。
pub fn message_from_args(args: Arguments<'_>) -> String {
    std::fmt::format(args)
}

/// 截断消息正文到 `max_chars` 个字符（按 Unicode 标量，不切坏 UTF-8）。
/// `max_chars == 0` 表示不截断。
pub fn truncate_chars(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return text.to_string();
    }
    for (total, (idx, _)) in text.char_indices().enumerate() {
        if total == max_chars {
            let dropped = text[idx..].chars().count();
            return format!("{}…(+{dropped} chars)", &text[..idx]);
        }
    }
    text.to_string()
}

/// 格式化为一行日志：`<UTC 时间> [LEVEL] [target] message`。
pub fn format_line(
    component: &str,
    level: Level,
    target: &str,
    message: &str,
    max_chars: usize,
) -> String {
    format_line_at(
        &time::now_stamp(),
        component,
        level,
        target,
        message,
        max_chars,
    )
}

/// 注入时间戳版本（单测用，避免读真实时钟）。
pub fn format_line_at(
    stamp: &str,
    component: &str,
    level: Level,
    target: &str,
    message: &str,
    max_chars: usize,
) -> String {
    let who = if target.is_empty() { component } else { target };
    let msg = truncate_chars(message, max_chars);
    format!("{stamp} [{:<5}] [{who}] {msg}", level.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_line_has_timestamp_level_and_target() {
        let line = format_line_at(
            "2026-01-01 00:00:00.000Z",
            "engine",
            Level::Info,
            "kf_engine::main",
            "hello",
            100,
        );
        assert_eq!(
            line,
            "2026-01-01 00:00:00.000Z [INFO ] [kf_engine::main] hello"
        );
    }

    #[test]
    fn empty_target_falls_back_to_component() {
        let line = format_line_at("S", "engine", Level::Warn, "", "msg", 100);
        assert_eq!(line, "S [WARN ] [engine] msg");
    }

    #[test]
    fn truncation_keeps_utf8_and_reports_dropped_chars() {
        assert_eq!(truncate_chars("你好世界", 2), "你好…(+2 chars)");
        assert_eq!(truncate_chars("hello", 5), "hello");
        assert_eq!(truncate_chars("hello", 0), "hello");
    }
}
