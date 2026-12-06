//! 剪贴板内容去重指纹。
//!
//! # 为什么是 FNV-1a 而不是 blake3
//!
//! KeyFlux 的依赖里没有哈希库。为一个「判断这串文字是不是已经存过」的功能
//! 引入 blake3（含 SIMD 汇编）不划算；FNV-1a 32 行就能写完，且对本场景
//! （几百到几千条、非对抗性输入）碰撞概率足够低。
//!
//! # 为什么带 kind 前缀
//!
//! 照 EcoPaste `db/items.rs:50-56` 的做法：`hash("<kind>:<content>")`。
//! 不加前缀的话，文本 "a" 与未来某个 files 类型的同串内容会撞在一起。

use super::model::ClipKind;

/// FNV-1a 64 位偏移基数。
const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
/// FNV-1a 64 位质数。
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// 计算一个字节串的 FNV-1a 64 位哈希。
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = FNV_OFFSET_BASIS;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

/// 计算去重指纹：`fnv1a64("<kind>:<content>")`。
pub fn content_hash(kind: ClipKind, content: &str) -> u64 {
    let tag = match kind {
        ClipKind::Text => "text",
        // 🔴 未知类型**必须用自己的 tag**，不能并到 "text"。
        //
        // 若并到 "text"：一条 `kind=image` 的文本 "abc" 与一条 `kind=text` 的
        // "abc" 会算出同一个指纹，去重时**互相覆盖**（后写的那条把前者吃掉）。
        // 用独立 tag 保证不同 kind 永不碰撞。
        //
        // 这个 match 是穷尽的（没有 `_`），所以将来新增变体时编译器会强制
        // 在这里做出显式选择 —— 这正是我们想要的。
        ClipKind::Unknown => "unknown",
    };
    let mut buf = Vec::with_capacity(tag.len() + 1 + content.len());
    buf.extend_from_slice(tag.as_bytes());
    buf.push(b':');
    buf.extend_from_slice(content.as_bytes());
    fnv1a64(&buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv1a64_known_vectors() {
        // FNV-1a 64 的标准测试向量。
        assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a64(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a64(b"foobar"), 0x85944171f73967e8);
    }

    #[test]
    fn same_content_same_hash() {
        assert_eq!(
            content_hash(ClipKind::Text, "hello"),
            content_hash(ClipKind::Text, "hello")
        );
    }

    #[test]
    fn different_content_different_hash() {
        assert_ne!(
            content_hash(ClipKind::Text, "hello"),
            content_hash(ClipKind::Text, "hello!")
        );
    }

    #[test]
    fn kind_prefix_separates_namespaces() {
        // "text:a" 与 "a" 不该相同（前缀确实参与了哈希）。
        assert_ne!(content_hash(ClipKind::Text, "a"), fnv1a64(b"a"));
    }

    #[test]
    fn utf8_content_hashes_stably() {
        let a = content_hash(ClipKind::Text, "中文");
        let b = content_hash(ClipKind::Text, "中文");
        assert_eq!(a, b);
        assert_ne!(a, content_hash(ClipKind::Text, "中"));
    }
}
