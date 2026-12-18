//! 宽字符串工具：NUL 结尾的 UTF-16 缓冲，供 `PCWSTR` 参数使用。

/// 把字符串转成 NUL 结尾的 UTF-16 缓冲。
///
/// 调用方把返回值的 `as_ptr()` 交给 `PCWSTR`，缓冲必须活到调用结束。
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_appends_nul() {
        assert_eq!(wide("ab"), vec![0x61, 0x62, 0]);
        assert_eq!(wide(""), vec![0]);
        // 非 BMP 字符编码成代理对后再补 NUL。
        let w = wide("😀");
        assert_eq!(w.len(), 3);
        assert_eq!(*w.last().unwrap(), 0);
    }
}
