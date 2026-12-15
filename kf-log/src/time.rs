//! UTC 时间戳（无第三方依赖，跨平台可测）。

/// 把 Unix 秒 + 毫秒格式化为 `YYYY-MM-DD HH:MM:SS.mmmZ`。
pub fn stamp_from_unix(secs: u64, millis: u32) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (hour, minute, second) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}.{:03}Z",
        millis.min(999)
    )
}

/// 文件名安全的紧凑 UTC 戳 `YYYYMMDD-HHMMSS-mmm`。
pub fn compact_from_unix(secs: u64, millis: u32) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (hour, minute, second) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}-{:03}",
        millis.min(999)
    )
}

/// 当前 UTC 时间戳。
pub fn now_stamp() -> String {
    let now = unix_now();
    stamp_from_unix(now.as_secs(), now.subsec_millis())
}

/// 当前时间对应的紧凑归档戳。
pub fn archive_stamp() -> String {
    let now = unix_now();
    compact_from_unix(now.as_secs(), now.subsec_millis())
}

fn unix_now() -> std::time::Duration {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
}

/// Howard Hinnant 的 civil_from_days：days 为 1970-01-01 起的天数。
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    (year, month as u32, day as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_known_unix_times() {
        assert_eq!(stamp_from_unix(0, 0), "1970-01-01 00:00:00.000Z");
        assert_eq!(stamp_from_unix(86_399, 999), "1970-01-01 23:59:59.999Z");
        assert_eq!(stamp_from_unix(31_536_000, 123), "1971-01-01 00:00:00.123Z");
    }

    #[test]
    fn clamps_millis() {
        assert_eq!(stamp_from_unix(0, 12_345), "1970-01-01 00:00:00.999Z");
    }

    #[test]
    fn compact_format_is_filename_safe() {
        assert_eq!(compact_from_unix(0, 0), "19700101-000000-000");
        assert_eq!(compact_from_unix(31_536_000, 7), "19710101-000000-007");
    }
}
