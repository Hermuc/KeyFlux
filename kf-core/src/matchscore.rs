//! 候选结果的匹配打分（纯函数，零 IO / 零 Win32）。
//!
//! # 为什么单独成模块，且**不**复用 [`crate::fuzzy`]
//!
//! `kf-core` 里的 [`crate::fuzzy`] 是**缩写命令的容错执行层**：用编辑距离猜
//! 用户打错的命令，前缀守卫 + 唯一候选才执行。它判错的代价是「系统替用户
//! 执行了没打算运行的命令」，所以默认关闭（`FuzzyOptions::enabled` 为 `false`）。
//!
//! 本模块解决的是另一个问题：**一批已经确定要展示的候选，谁排在前面**。
//! 判错的代价只是顺序不理想，用户继续打字就能修正 —— 不需要前缀守卫，
//! 也不该和「猜错就执行」共用一套参数。混在一处是危险的耦合。
//!
//! # 分级
//!
//! | 情形 | 分 | 例 |
//! |---|---|---|
//! | 完全相同 | 100 | `显示` 对 `显示` |
//! | 前缀 | 80 | `显示` 对 `显示设置` |
//! | 词首 | 70 | `code` 对 `Visual Studio Code` |
//! | 子串 | 60 | `code` 对 `barcode.txt` |
//! | 每个查询词都命中（取最低分） | 同单项 | `visual code` 对 `Visual Studio Code` |
//! | 缩写（各词首字符依次命中） | 40 | `vsc` 对 `Visual Studio Code` |
//! | 不命中 / 空查询 | 0 | |
//!
//! # 次要字段由调用方降权
//!
//! 一个候选往往有多个可比字段（应用名 + 路径、书签名 + URL、进程名 + 窗口标题）。
//! 「主字段命中」与「只在次要字段里出现」该差多少，是**业务判断**，不是通用
//! 规则。所以本模块只算单个字符串的分数，多字段加权交给调用方
//! （[`score_fields`] 是最常用的组合方式）。

/// 完全相同。
pub const EXACT: u32 = 100;
/// 以查询串开头。
pub const PREFIX: u32 = 80;
/// 命中某个词的开头。
pub const WORD_PREFIX: u32 = 70;
/// 命中任意位置。
pub const SUBSTRING: u32 = 60;
/// 首字母缩写命中（如 `vsc` 对 `Visual Studio Code`）。
pub const ACRONYM: u32 = 40;

/// 查询串与单个字段的匹配分。`0` 表示不命中。
///
/// 空查询一律返回 `0` —— 调用方要「只打前缀时列出全部」应自己处理空查询分支，
/// 而不是把空串当作万能命中（那会让所有排序逻辑都失去意义）。
pub fn score(needle: &str, haystack: &str) -> u32 {
    let needle = needle.trim();
    if needle.is_empty() || haystack.is_empty() {
        return 0;
    }
    score_normalised(&needle.to_lowercase(), &haystack.to_lowercase())
}

/// 主字段优先、次要字段命中减半。
///
/// 这是四处 provider 里最常用的一档口径：名字命中就该排在「只在路径 / URL
/// 里出现过」的前面。
pub fn score_fields(needle: &str, primary: &str, secondary: &str) -> u32 {
    let primary_score = score(needle, primary);
    if primary_score > 0 {
        return primary_score;
    }
    score(needle, secondary) / 2
}

/// 已做过小写化的打分，供一次查询里复用同一份小写结果。
///
/// 🔴 `needle` 与 `haystack` 都必须**已经**是 `to_lowercase()` 的结果；
/// 大小写敏感地传进来会得到「看起来能搜到、但大小写不同就搜不到」的结果。
pub fn score_normalised(needle: &str, haystack: &str) -> u32 {
    if needle.is_empty() || haystack.is_empty() {
        return 0;
    }
    let words: Vec<&str> = needle.split_whitespace().collect();
    if words.len() > 1 {
        // 多词查询不该被「整串恰好是子串」抢走：studio code 对
        // Visual Studio Code 逐词各命中词首（70），比整串 contains（60）更贴切。
        // 只有「整串相等 / 整串前缀」这种更强的关系才允许越过多词判定。
        if haystack == needle {
            return EXACT;
        }
        if haystack.starts_with(needle) {
            return PREFIX;
        }
        let mut worst = u32::MAX;
        for word in &words {
            let word_score = single(word, haystack);
            if word_score == 0 {
                return acronym(needle, haystack);
            }
            worst = worst.min(word_score);
        }
        return worst;
    }
    let whole = single(needle, haystack);
    if whole > 0 {
        return whole;
    }
    acronym(needle, haystack)
}

fn single(word: &str, haystack: &str) -> u32 {
    if haystack == word {
        EXACT
    } else if haystack.starts_with(word) {
        PREFIX
    } else if at_word_start(haystack, word) {
        WORD_PREFIX
    } else if haystack.contains(word) {
        SUBSTRING
    } else {
        0
    }
}

/// `needle` 是否出现在 `haystack` 中某个词的开头。
fn at_word_start(haystack: &str, needle: &str) -> bool {
    haystack.match_indices(needle).any(|(index, _)| {
        index == 0
            || !haystack[..index]
                .chars()
                .next_back()
                .is_some_and(char::is_alphanumeric)
    })
}

/// 首字母缩写：查询串的字符按顺序出现在 haystack 的**词首**位置。
///
/// 单字符查询不走这条 —— 那种情况已由精确 / 前缀 / 词首 / 子串覆盖，
/// 再算缩写只会让任意单个字母都匹配上「以它为词首」的长串。
fn acronym(needle: &str, haystack: &str) -> u32 {
    let needle_chars: Vec<char> = needle.chars().filter(|c| !c.is_whitespace()).collect();
    if needle_chars.len() < 2 {
        return 0;
    }
    let hay_chars: Vec<char> = haystack.chars().collect();
    let mut next = 0;
    for (index, ch) in hay_chars.iter().enumerate() {
        if next >= needle_chars.len() {
            break;
        }
        if is_word_start(&hay_chars, index) && *ch == needle_chars[next] {
            next += 1;
        }
    }
    if next == needle_chars.len() {
        ACRONYM
    } else {
        0
    }
}

fn is_word_start(chars: &[char], index: usize) -> bool {
    index == 0 || !chars[index - 1].is_alphanumeric()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_beats_everything() {
        assert_eq!(score("显示", "显示"), EXACT);
        assert_eq!(score("chrome", "Chrome"), EXACT);
    }

    #[test]
    fn prefix_scores_below_exact() {
        assert_eq!(score("显示", "显示设置"), PREFIX);
        assert_eq!(score("ch", "chrome"), PREFIX);
    }

    #[test]
    fn word_start_scores_above_substring() {
        assert_eq!(score("code", "Visual Studio Code"), WORD_PREFIX);
        assert_eq!(score("code", "barcode.txt"), SUBSTRING);
        assert!(score("code", "Visual Studio Code") > score("code", "barcode.txt"));
    }

    #[test]
    fn substring_matches_chinese() {
        assert_eq!(score("设置", "系统设置"), SUBSTRING);
        assert_eq!(score("wifi", "wifi wlan wangluo"), PREFIX);
    }

    #[test]
    fn multi_word_takes_the_weakest_hit() {
        assert_eq!(score("visual code", "Visual Studio Code"), WORD_PREFIX);
        assert_eq!(score("visual rust", "Visual Studio Code"), 0);
    }

    #[test]
    fn multi_word_is_not_overshadowed_by_whole_substring() {
        // 整串恰是子串（60）时，逐词词首（70）应当胜出
        assert_eq!(score("studio code", "Visual Studio Code"), WORD_PREFIX);
        // 整串恰好是前缀时仍算更强的关系
        assert_eq!(score("visual studio", "Visual Studio Code"), PREFIX);
    }

    #[test]
    fn acronym_matches_initial_letters() {
        assert_eq!(score("vsc", "Visual Studio Code"), ACRONYM);
        assert_eq!(score("vs", "Visual Studio"), ACRONYM);
        assert_eq!(score("vsc", "Vim"), 0);
    }

    #[test]
    fn single_letter_never_counts_as_acronym() {
        assert_eq!(score("z", "Visual Studio Code"), 0);
        assert_eq!(score("v", "Visual Studio Code"), PREFIX);
    }

    #[test]
    fn empty_input_scores_zero() {
        assert_eq!(score("", "anything"), 0);
        assert_eq!(score("   ", "anything"), 0);
        assert_eq!(score("anything", ""), 0);
    }

    #[test]
    fn case_is_ignored_in_both_directions() {
        assert_eq!(score("CHROME", "chrome"), EXACT);
        assert_eq!(score("chrome", "CHROME"), EXACT);
        assert_eq!(score("CoDe", "vscode"), SUBSTRING);
    }

    #[test]
    fn score_fields_halves_secondary_hits() {
        assert_eq!(
            score_fields("chrom", "Chrome", "C:/Program Files/Chrome/chrome.exe"),
            PREFIX
        );
        // 路径里的 chrome 紧跟分隔符，属词首档（70）而非子串档（60）
        assert_eq!(
            score_fields(
                "chrome",
                "Google 浏览器",
                "C:/Program Files/Chrome/chrome.exe"
            ),
            WORD_PREFIX / 2
        );
        // 真的不在词首时才落到子串档
        assert_eq!(
            score_fields("chrome", "Google 浏览器", "C:/xchrome/x.exe"),
            SUBSTRING / 2
        );
        assert_eq!(score_fields("firefox", "Chrome", "C:/chrome.exe"), 0);
    }

    #[test]
    fn normalised_entry_reuses_caller_lowercasing() {
        assert_eq!(score_normalised("chrome", "chrome.exe"), PREFIX);
        assert_eq!(score_normalised("", "chrome"), 0);
        assert_eq!(score_normalised("x", ""), 0);
    }

    #[test]
    fn word_start_requires_a_real_boundary() {
        assert_eq!(score("ode", "code"), SUBSTRING);
        assert_eq!(score("ode", "c ode"), WORD_PREFIX);
        assert_eq!(score("studio", "visual-studio"), WORD_PREFIX);
    }
}
