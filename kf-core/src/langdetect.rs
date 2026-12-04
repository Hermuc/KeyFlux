//! 文本语种判定（只服务划词翻译）。
//!
//! # 为什么需要它
//!
//! 用户要求「选中的文本非中文才翻译，中文不弹窗」。所以选中动作的
//! translate 分支必须先回答一个问题：**这段字是不是中文**。
//!
//! # 为什么不用 lingua（Pot 用的那个）
//!
//! lingua 能识别 20+ 种语言，准确率高，但它的语言模型是**编译进二进制的**
//! **静态数据**（数 MB 级）。KeyFlux 的 kf-core 是纯逻辑层，引入它会：
//!
//! 1. 让 kf-core 的体积膨胀数倍；
//! 2. 为一个「只要区分中文/非中文」的判断付出 20 种语言的识别成本。
//!
//! 这里用字符集规则：**码点分类计数 + 比例阈值**。它对「中文 vs 非中文」
//! 这个二分类足够了，而且零依赖、微秒级、可逐条写测试。
//!
//! # 判定规则（按优先级）
//!
//! 1. 含**假名**（平假名/片假名）⇒ 日文 —— 即使同时含大量汉字。
//!    这是最容易踩的坑：日文里汉字占比可能超过 50%，只数汉字会误判成中文。
//! 2. 含**谚文**（韩文）⇒ 韩文。
//! 3. 汉字占**全部字母**的比例 ≥ CHINESE_RATIO ⇒ 中文。
//! 4. 其余有字母 ⇒ 其它文字（拉丁/西里尔/阿拉伯/泰文…）。
//! 5. 一个字母都没有 ⇒ Lang::Unknown（纯数字、符号、空白）。
//!
//! # 为什么阈值是 0.3
//!
//! 中文句子常夹英文术语：
//!
//! | 文本 | 汉字 | 拉丁 | 比例 | 判为 |
//! |---|---|---|---|---|
//! | 请用 Rust 写代码 | 6 | 4 | 0.60 | 中文 ✅ |
//! | 中文abc | 2 | 3 | 0.40 | 中文 ✅ |
//! | hello 世界 | 2 | 5 | 0.29 | 其它（翻译） |
//!
//! 0.3 不是理论值，是按上面三组边界定的：能容下「中文abc」（0.40），
//! 又能把「hello 世界」（0.29）挡在外面。

/// 汉字占全部字母的比例达到多少就判为中文。
///
/// 0.3 的依据见模块文档的表格：能容下「中文abc」（0.40），
/// 又能把「hello 世界」（0.29）挡在外面。
pub const CHINESE_RATIO: f32 = 0.3;

/// 可参与判定的字母总数下限。
///
/// 少于这个数（比如单个字母 a、单个汉字 中）不翻译：
/// 单字既没有翻译价值，也容易是快捷键提示/占位符。
pub const MIN_LETTERS: usize = 2;

/// 文本的主要语种（只做翻译需要的粗分类）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    /// 中文（汉字为主，且不含假名/谚文）。
    Chinese,
    /// 日文（含假名）。
    Japanese,
    /// 韩文（含谚文）。
    Korean,
    /// 其它有字母的文字（拉丁/西里尔/阿拉伯/泰文…）。
    Other,
    /// 没有可判定的字母（纯数字/符号/空白）。
    Unknown,
}

/// 字符集统计。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    /// 汉字（CJK 统一表意文字及扩展/兼容区）。
    pub han: usize,
    /// 假名（平假名 + 片假名 + 片假名扩展）。
    pub kana: usize,
    /// 谚文（韩文字母 + 音节）。
    pub hangul: usize,
    /// 拉丁字母（ASCII + 拉丁扩展）。
    pub latin: usize,
    /// 其它文字（西里尔/希腊/阿拉伯/泰文/希伯来/天城文等）。
    pub other: usize,
}

impl Stats {
    /// 参与判定的字母总数（不含数字、标点、空白）。
    pub fn letters(&self) -> usize {
        self.han + self.kana + self.hangul + self.latin + self.other
    }
}

/// 按码点统计各类字母数量。
pub fn stats(text: &str) -> Stats {
    let mut s = Stats::default();
    for c in text.chars() {
        let cp = c as u32;
        if is_han(cp) {
            s.han += 1;
        } else if is_kana(cp) {
            s.kana += 1;
        } else if is_hangul(cp) {
            s.hangul += 1;
        } else if is_latin(cp) {
            s.latin += 1;
        } else if is_other_letter(cp) {
            s.other += 1;
        }
    }
    s
}

/// 判定文本的主要语种。
pub fn detect(text: &str) -> Lang {
    let s = stats(text);
    if s.letters() == 0 {
        return Lang::Unknown;
    }
    // 假名优先：日文里的汉字再多，只要有假名就是日文
    if s.kana > 0 {
        return Lang::Japanese;
    }
    if s.hangul > 0 {
        return Lang::Korean;
    }
    let ratio = s.han as f32 / s.letters() as f32;
    if s.han > 0 && ratio >= CHINESE_RATIO {
        return Lang::Chinese;
    }
    Lang::Other
}

/// 这段文本是否需要翻译成中文。
///
/// - 中文 ⇒ false
/// - 无法判定（纯数字/符号）⇒ false
/// - 字母太少（MIN_LETTERS 以下）⇒ false
/// - 其余（日/韩/其它文字）⇒ true
pub fn needs_translation_to_zh(text: &str) -> bool {
    let s = stats(text);
    if s.letters() < MIN_LETTERS {
        return false;
    }
    match detect(text) {
        Lang::Chinese | Lang::Unknown => false,
        Lang::Japanese | Lang::Korean | Lang::Other => true,
    }
}

/// CJK 统一表意文字：基本区 + 扩展 A + 兼容区。
fn is_han(cp: u32) -> bool {
    matches!(cp, 0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0xF900..=0xFAFF)
}

/// 假名：平假名 + 片假名 + 片假名扩展。
fn is_kana(cp: u32) -> bool {
    matches!(cp, 0x3040..=0x309F | 0x30A0..=0x30FF | 0x31F0..=0x31FF)
}

/// 谚文：字母区 + 音节区。
fn is_hangul(cp: u32) -> bool {
    matches!(cp, 0x1100..=0x11FF | 0xAC00..=0xD7AF)
}

/// 拉丁字母：ASCII A-Z/a-z + 拉丁扩展 A/B。
fn is_latin(cp: u32) -> bool {
    matches!(cp, 0x41..=0x5A | 0x61..=0x7A | 0x00C0..=0x024F)
}

/// 其它有字母的文字：西里尔、希腊、阿拉伯、希伯来、泰、天城文、越南扩展。
///
/// 只用来回答「有没有字母」，不细分语种。
fn is_other_letter(cp: u32) -> bool {
    matches!(
        cp,
        0x0370..=0x03FF // 希腊
        | 0x0400..=0x04FF // 西里尔
        | 0x0530..=0x058F // 亚美尼亚
        | 0x0590..=0x05FF // 希伯来
        | 0x0600..=0x06FF // 阿拉伯
        | 0x0900..=0x097F // 天城文
        | 0x0E00..=0x0E7F // 泰文
        | 0x1E00..=0x1EFF // 拉丁扩展附加（越南语等）
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pure_chinese_is_chinese() {
        assert_eq!(detect("你好世界"), Lang::Chinese);
        assert!(!needs_translation_to_zh("你好世界"));
    }

    #[test]
    fn chinese_with_english_terms_stays_chinese() {
        // 6 汉字 / 4 拉丁 = 0.60
        assert_eq!(detect("请用 Rust 写代码"), Lang::Chinese);
        // 2 汉字 / 3 拉丁 = 0.40 ≥ 0.30
        assert_eq!(detect("中文abc"), Lang::Chinese);
    }

    #[test]
    fn english_with_a_few_chinese_chars_is_other() {
        // 2 汉字 / 7 字母 = 0.29 < 0.30
        assert_eq!(detect("hello 世界"), Lang::Other);
        assert!(needs_translation_to_zh("hello 世界"));
    }

    #[test]
    fn japanese_with_kanji_is_not_chinese() {
        // 日文最容易误判：汉字 + 假名
        assert_eq!(detect("こんにちは世界"), Lang::Japanese);
        assert_eq!(detect("東京へ行きます"), Lang::Japanese);
        assert!(needs_translation_to_zh("こんにちは世界"));
    }

    #[test]
    fn korean_is_not_chinese() {
        assert_eq!(detect("안녕하세요"), Lang::Korean);
        assert!(needs_translation_to_zh("안녕하세요"));
    }

    #[test]
    fn other_scripts_are_translatable() {
        assert_eq!(detect("Привет мир"), Lang::Other);
        assert_eq!(detect("مرحبا بالعالم"), Lang::Other);
        assert!(needs_translation_to_zh("Привет мир"));
    }

    #[test]
    fn pure_numbers_and_symbols_are_unknown_and_not_translated() {
        assert_eq!(detect("12345 !!! ***"), Lang::Unknown);
        assert_eq!(detect(""), Lang::Unknown);
        assert!(!needs_translation_to_zh("12345"));
        assert!(!needs_translation_to_zh(""));
    }

    #[test]
    fn single_letter_is_not_translated() {
        // 单个字母没有翻译价值，也常是快捷键提示
        assert!(!needs_translation_to_zh("a"));
        assert!(!needs_translation_to_zh("中"));
    }

    #[test]
    fn chinese_with_digits_is_chinese() {
        // 数字不计入字母
        assert_eq!(detect("第1章"), Lang::Chinese);
    }

    #[test]
    fn stats_counts_each_class() {
        let s = stats("中aあア한П");
        assert_eq!(s.han, 1);
        assert_eq!(s.latin, 1);
        assert_eq!(s.kana, 2);
        assert_eq!(s.hangul, 1);
        assert_eq!(s.other, 1);
        assert_eq!(s.letters(), 6);
    }
}
