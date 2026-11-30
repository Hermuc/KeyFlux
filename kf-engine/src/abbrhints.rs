//! 缩写备注侧车（`abbr-hints.gen.txt`）的读取。
//!
//! # 为什么需要这个模块
//!
//! 备注由设置面板写进侧车（`config-ui-reactor/src/generator/hints.rs`），
//! 但引擎一直**没有读它** —— `build_abbr_tables` 里写死 `note: String::new()`，
//! 于是候选列表右侧永远空白。用户实测「下方匹配词右侧要有对应的备注」缺失。
//!
//! # 格式（与生成端约定）
//!
//! 每行 `scope⇥abbr⇥中文⇥English`，UTF-8 无 BOM，制表符分隔。
//!
//! 中英两列都写，是因为生成时的界面语言不一定是用户以后用的语言
//! （切语言不会触发重新生成）。运行时按系统语言挑一列。
//!
//! # 缺文件不报错
//!
//! 侧车是派生物：文件丢了最坏只是「候选没有备注」。
//! 所以读不到就返回空表，不阻断引擎启动、不记错误日志。

use std::collections::HashMap;
use std::path::Path;

/// 侧车文件名（与引擎 exe 同目录）。
pub const FILE_NAME: &str = "abbr-hints.gen.txt";

/// 备注表：`(scope, abbr) -> 备注文本`。
pub type HintTable = HashMap<(String, String), String>;

/// 从 `dir` 读侧车。
///
/// 文件不存在、读失败、行格式不对都**静默跳过** —— 备注是锦上添花。
///
/// `prefer_chinese` 决定取第 3 列还是第 4 列。
pub fn load(dir: &Path, prefer_chinese: bool) -> HintTable {
    let path = dir.join(FILE_NAME);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return HintTable::new();
    };
    parse(&text, prefer_chinese)
}

/// 解析侧车内容。
///
/// 拆出来是为了能单测 —— `load` 依赖文件系统，`parse` 不依赖。
pub fn parse(text: &str, prefer_chinese: bool) -> HintTable {
    let mut out = HintTable::new();
    for line in text.lines() {
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            continue;
        }
        // scope \t abbr \t 中文 \t English
        let mut parts = line.split('\t');
        let (Some(scope), Some(abbr)) = (parts.next(), parts.next()) else {
            continue;
        };
        let zh = parts.next().unwrap_or("");
        let en = parts.next().unwrap_or("");

        // 按偏好挑一列；选中的那列空就退到另一列。
        let (first, second) = if prefer_chinese { (zh, en) } else { (en, zh) };
        let note = if !first.trim().is_empty() {
            first.trim()
        } else {
            second.trim()
        };
        if note.is_empty() {
            continue;
        }
        out.insert((scope.to_string(), abbr.to_string()), note.to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str =
        "capslock\tcw\t关闭窗口\tClose\ncapslock\tet\t打开 Everything\tOpen Everything\n";

    #[test]
    fn reads_chinese_column_when_preferred() {
        let t = parse(SAMPLE, true);
        assert_eq!(
            t.get(&("capslock".to_string(), "cw".to_string())),
            Some(&"关闭窗口".to_string())
        );
    }

    #[test]
    fn reads_english_column_when_not_preferred() {
        let t = parse(SAMPLE, false);
        assert_eq!(
            t.get(&("capslock".to_string(), "cw".to_string())),
            Some(&"Close".to_string())
        );
    }

    /// 选中列为空时退到另一列 —— 生成端中英可能只有一边有值。
    #[test]
    fn falls_back_to_the_other_column() {
        let text = "capslock\tdl\t\tDownload\n";
        let t = parse(text, true);
        assert_eq!(
            t.get(&("capslock".to_string(), "dl".to_string())),
            Some(&"Download".to_string())
        );
    }

    /// 两列都空的行直接跳过，不产生空备注。
    #[test]
    fn skips_lines_with_no_note_at_all() {
        let t = parse("capslock\tzc\t\t\n", true);
        assert!(t.is_empty());
    }

    /// 格式不对的行（列数不足）跳过，不 panic。
    #[test]
    fn malformed_lines_are_skipped() {
        let t = parse("garbage\ncapslock\n\n", true);
        assert!(t.is_empty());
    }

    /// 不同 scope 互不覆盖。
    #[test]
    fn scopes_do_not_collide() {
        let text = "capslock\tcw\t甲\tA\nsemicolon\tcw\t乙\tB\n";
        let t = parse(text, true);
        assert_eq!(t.len(), 2);
        assert_eq!(t[&("capslock".to_string(), "cw".to_string())], "甲");
        assert_eq!(t[&("semicolon".to_string(), "cw".to_string())], "乙");
    }
}
