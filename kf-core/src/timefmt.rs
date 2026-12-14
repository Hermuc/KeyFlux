//! 日志时间戳的格式化。
//!
//! # 为什么在 core
//!
//! 纯计算：输入 Unix 秒数，输出 `HH:MM:SS`。原先住在
//! `kf-engine/src/main.rs` 的 `now_stamp()` 里，与 `SystemTime::now()`
//! 绑在一起 —— 取值有时效性，格式化没有，拆开后后者可测。
//!
//! # 时区
//!
//! 固定东八区。硬编码偏移是**有意的简化**：日志时间只用于对齐
//! 「哪次启动」，精确到秒足够，不值得为此引入时区库。

/// 把 Unix 秒数格式化成东八区的 `HH:MM:SS`。
///
/// # 🔴 为什么先取模再偏移
///
/// 原实现是 `(secs + 8 * 3600) % 86400`。`secs` 接近 `u64::MAX` 时
/// 加法会**溢出**（debug 构建 panic，release 回绕），得到一个错得离谱的时间。
///
/// 改成 `(secs % 86400 + 8 * 3600) % 86400`：因为 `(a + b) % m ==
/// ((a % m) + b) % m`（`b < m` 时成立，此处 8*3600 < 86400），
/// 结果完全等价，但加法不可能溢出。
///
/// 现实中 `SystemTime` 的秒数约 `1.7e9`，离 `u64::MAX` 极远 ——
/// 所以这是**理论缺陷**，不是线上故障。修它是因为成本为零。
pub fn hms_utc8(secs: u64) -> String {
    const DAY: u64 = 86_400;
    const OFFSET: u64 = 8 * 3600;
    let local = (secs % DAY + OFFSET) % DAY;
    format!(
        "{:02}:{:02}:{:02}",
        local / 3600,
        (local % 3600) / 60,
        local % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 纪元 0 秒 = 东八区 08:00:00。
    #[test]
    fn epoch_is_eight_am() {
        assert_eq!(hms_utc8(0), "08:00:00");
    }

    /// 加一小时，小时位 +1。
    #[test]
    fn one_hour_later() {
        assert_eq!(hms_utc8(3600), "09:00:00");
    }

    /// 跨日：86400 秒后又回到 08:00:00。
    #[test]
    fn next_day_wraps_to_the_same_wall_clock() {
        assert_eq!(hms_utc8(86_400), "08:00:00");
    }

    /// 东八区的午夜：UTC 16:00。
    #[test]
    fn utc_16_is_local_midnight() {
        assert_eq!(hms_utc8(16 * 3600), "00:00:00");
    }

    /// 🔴 回归：`secs` 接近 `u64::MAX` 时不得 panic。
    ///
    /// 原实现 `(secs + 8*3600) % 86400` 在这里溢出。
    #[test]
    fn does_not_overflow_near_u64_max() {
        let s = hms_utc8(u64::MAX);
        assert_eq!(s.len(), 8, "应仍是 HH:MM:SS 形状，实际 {s:?}");
        assert!(s.chars().nth(2) == Some(':') && s.chars().nth(5) == Some(':'));
    }
}
