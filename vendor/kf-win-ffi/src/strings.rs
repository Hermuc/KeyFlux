//! 宽字符串工具：NUL 结尾的 UTF-16 缓冲，供 `PCWSTR` 参数使用。

/// 把字符串转成 NUL 结尾的 UTF-16 缓冲。
///
/// 调用方把返回值的 `as_ptr()` 交给 `PCWSTR`，缓冲必须活到调用结束。
pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
