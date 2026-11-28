//! 选中文本上下文（对应 `bin/lib/context/SelectionContext.ahk`）。
//!
//! # 为什么这样实现
//!
//! Windows **没有**通用的「取当前选区」API。每个应用（记事本、VS Code、
//! Chrome、Word）都有自己的实现，且不通过任何统一接口暴露。
//!
//! AHK 的做法是绕道剪贴板（`SelectionContext.ahk:16-35`）：
//!
//! ```text
//! 1. 快照整个剪贴板（ClipboardAll，保住文件类内容）
//! 2. 清空剪贴板
//! 3. 发 Ctrl+C
//! 4. 等最多 0.4 秒（ClipWait）
//! 5. 读回文本；同时检测 CF_HDROP 判断是「文件」还是「文本」
//! 6. 还原剪贴板
//! ```
//!
//! 这不是偷懒，是唯一可行路径。代价：会短暂覆盖剪贴板（已还原），
//! 且需要目标程序响应 `Ctrl+C`。

/// 选中内容的类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionKind {
    /// 剪贴板里是文件列表（CF_HDROP）
    File,
    /// 普通文本
    Text,
}

/// 选中内容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    pub kind: SelectionKind,
    /// 文本内容（已去掉尾部换行，与 AHK 的 `RTrim(content, "`r`n")` 一致）
    pub content: String,
}

impl Selection {
    /// 是否为空（AHK 的 `if not (sel.content)`）。
    pub fn is_empty(&self) -> bool {
        self.content.is_empty()
    }
}

/// 中英文之间插空格的正则语义。
///
/// 对应 `type7_text_features.ahk:34`：
///
/// ```ahk
/// RegExReplace(text, "([\x{4e00}-\x{9fa5}])(?=[a-zA-Z0-9])|([a-zA-Z0-9])(?=[\x{4e00}-\x{9fa5}])", "$0 ")
/// ```
///
/// 语义：**汉字后面紧跟字母/数字**，或**字母/数字后面紧跟汉字**时，
/// 在两者之间插入一个空格。已存在的空格不会被重复插入（因为空格既不是
/// 汉字也不是字母数字，两侧都不匹配）。
///
/// 这里手写扫描而不用正则库：规则只有两条，手写更快也更好测。
pub fn insert_space_between_zh_and_en(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() + chars.len() / 4);
    for (i, &c) in chars.iter().enumerate() {
        out.push(c);
        let Some(&next) = chars.get(i + 1) else {
            continue;
        };
        // 汉字 ↔ 字母数字 之间补空格
        let need = (is_han(c) && is_ascii_alnum(next)) || (is_ascii_alnum(c) && is_han(next));
        if need {
            out.push(' ');
        }
    }
    out
}

/// CJK 统一表意文字基本区（U+4E00–U+9FA5），与 AHK 正则的 `[\x{4e00}-\x{9fa5}]` 完全一致。
fn is_han(c: char) -> bool {
    ('\u{4e00}'..='\u{9fa5}').contains(&c)
}

fn is_ascii_alnum(c: char) -> bool {
    c.is_ascii_alphanumeric()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inserts_between_han_and_latin() {
        assert_eq!(insert_space_between_zh_and_en("中文abc"), "中文 abc");
        assert_eq!(insert_space_between_zh_and_en("abc中文"), "abc 中文");
    }

    #[test]
    fn inserts_between_han_and_digit() {
        assert_eq!(insert_space_between_zh_and_en("第1章"), "第 1 章");
    }

    #[test]
    fn does_not_double_space() {
        // 已有空格时两侧都不匹配，不应再加
        assert_eq!(insert_space_between_zh_and_en("中文 abc"), "中文 abc");
    }

    #[test]
    fn leaves_pure_chinese_alone() {
        assert_eq!(insert_space_between_zh_and_en("中文测试"), "中文测试");
    }

    #[test]
    fn leaves_pure_latin_alone() {
        assert_eq!(
            insert_space_between_zh_and_en("hello world 123"),
            "hello world 123"
        );
    }

    #[test]
    fn handles_empty_and_single() {
        assert_eq!(insert_space_between_zh_and_en(""), "");
        assert_eq!(insert_space_between_zh_and_en("中"), "中");
        assert_eq!(insert_space_between_zh_and_en("a"), "a");
    }

    #[test]
    fn multiple_boundaries_in_one_string() {
        assert_eq!(
            insert_space_between_zh_and_en("中文abc中文123"),
            "中文 abc 中文 123"
        );
    }

    #[test]
    fn punctuation_does_not_trigger() {
        // 标点不是汉字也不是字母数字，不插空格
        assert_eq!(insert_space_between_zh_and_en("中文，abc"), "中文，abc");
    }
}
