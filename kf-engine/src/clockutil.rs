//! 时间戳与诊断输出的小工具。
//!
//! 从 `main.rs` 拆出（P1 模块化，2026-12-01）。原先这些函数混在 5199 行的
//! `main.rs` 里，与启动编排、事件循环共处一文件，改动风险高。

/// UTC+8 的 `HH:MM:SS` 时间戳，用于启动横幅与日志行前缀。
///
/// 用 `unwrap_or(0)` 而不是 `unwrap()`：系统时间早于 UNIX_EPOCH（时钟未同步的
/// 裸机或虚拟机）时不应 panic —— 打印 `00:00:00` 就够，崩溃反而掩盖真正的问题。
pub(crate) fn now_stamp() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    kf_core::timefmt::hms_utc8(secs)
}
