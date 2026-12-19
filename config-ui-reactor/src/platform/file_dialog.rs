//! 文件选择对话框的过滤器编码与安全封装入口。
//!
//! 实际 Win32 调用（`GetOpenFileNameW`）集中在 [`kf_win::api::pick_open_file`]。

use std::path::PathBuf;

/// 弹出「打开文件」对话框，返回所选路径（用户取消时为 `None`）。
///
/// `filter` 采用 Win32 双零结尾格式，例如 `"插件包 (*.zip)\0*.zip\0所有文件 (*.*)\0*.*\0\0"`。
pub fn pick_open_file(title: &str, filter: &str) -> Option<PathBuf> {
    kf_win::api::pick_open_file(title, filter)
}

/// `&str` → 以 `\0` 结尾的宽字符串（**保留内部 `\0`**，过滤器依赖该特性）。
#[cfg(test)]
fn wide_null(value: &str) -> Vec<u16> {
    let mut wide: Vec<u16> = value.encode_utf16().collect();
    wide.push(0);
    wide
}

/// 组装**单条目**过滤器串：`"标签\0模式\0\0"`。
pub fn single_filter(label: &str, patterns: &str) -> String {
    format!("{label}\0{patterns}\0\0")
}

/// 插件包（`.zip`）的过滤器串。
pub const ZIP_FILTER: &str = "插件包 (*.zip)\0*.zip\0所有文件 (*.*)\0*.*\0\0";

/// 不限类型的过滤器串（插件设置项未声明 `filter` 时兜底）。
pub const ALL_FILES_FILTER: &str = "所有文件 (*.*)\0*.*\0\0";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_null_appends_terminator() {
        let wide = wide_null("ab");
        assert_eq!(wide, vec![b'a' as u16, b'b' as u16, 0]);
    }

    #[test]
    fn zip_filter_keeps_embedded_separators() {
        let wide = wide_null(ZIP_FILTER);
        assert_eq!(*wide.last().unwrap(), 0);
        assert_eq!(wide[wide.len() - 2], 0, "必须以双零结尾");
        assert!(wide.contains(&0), "内部含分隔零");
    }

    #[test]
    fn single_filter_matches_const_encoding() {
        let built = single_filter("KeyFlux 插件包", "*.zip");
        assert_eq!(built, "KeyFlux 插件包\0*.zip\0\0");
        assert!(built.ends_with("*.zip\0\0"), "模式后紧跟双零收口");
        let wide = wide_null(&built);
        assert_eq!(&wide[wide.len() - 3..], &[0, 0, 0], "必须以三个宽零收尾");
    }
}
