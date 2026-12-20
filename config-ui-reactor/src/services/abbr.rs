//! 缩写命令页的**纯逻辑**（零 UI 依赖）——本 crate 内缩写逻辑的**唯一实现**：
//! chips 构造、`formatSpace` 空格外显、`del `/`rn ` 命令解析、备注汇总（键文本走
//! `formatSpace`），以及按显示字符数分组的 chip 格宽（[`grouped_chip_widths`]）。
//!
//! 页面构成：缩写 chips（**无绿色绑定态**，选中=accent / 其余=control）+ 命令框 + 动作编辑面板 + 备注汇总。

use std::collections::{HashMap, HashSet};

use crate::models::{Config, Keymap};
use crate::services::keymap::{self, CommentEntry};

/// 尾部空格的可见替代符。
///
/// ⚠️ 旧版用 `◻️`（U+25FD + VS16）；该字符在系统字体下会走 **emoji 回退**渲染成彩色圆角方块
/// （Avalonia 侧同样踩过 emoji 回退坑，见迁移知识库）⇒ 改用单色 `□`（U+25A1）。
pub const SPACE_MARK: char = '\u{25a1}';

/// 缩写 chip 的格宽下限（DIP）。
pub const CHIP_MIN_WIDTH: f64 = 48.0;
/// 缩写 chip 的左右内边距（DIP）。
pub const CHIP_PADDING_X: f64 = 12.0;
/// 缩写 chip 的左右边框宽度（DIP）。
pub const CHIP_BORDER_X: f64 = 1.0;
/// 缩写 chip 的固定高度（DIP）。
pub const CHIP_HEIGHT: f64 = 38.0;
/// 缩写 chip 的字号（DIP）。
pub const CHIP_TEXT_SIZE: f64 = 14.0;
/// 固定格宽相对实测文本宽的安全余量（DIP），避免亚像素/字形边界导致折行。
const CHIP_WIDTH_SLACK: f64 = 1.0;

/// 复刻 `formatSpace`：尾部**逐个空格**显式为 [`SPACE_MARK`]（缩写键常以空格结尾，否则不可见）。
pub fn format_space(hotkey: &str) -> String {
    let trimmed = hotkey.trim_end_matches(' ');
    let spaces = hotkey.len() - trimmed.len();
    format!("{trimmed}{}", SPACE_MARK.to_string().repeat(spaces))
}

/// 按显示字符数分组，计算每个缩写 chip 的统一格宽（DIP）。
///
/// 组键为 [`str::chars`] 的字符数（数字、符号与 `□` 各计 1）；组宽取组内最宽标签的
/// `measure` 值向上取整，加上左右内边距、左右边框与 1 DIP 余量，以
/// [`CHIP_MIN_WIDTH`] 兜底、不设上限。返回值与 `labels` 一一对应。
pub fn grouped_chip_widths<'a, I, F>(labels: I, mut measure: F) -> Vec<f64>
where
    I: IntoIterator<Item = &'a str>,
    F: FnMut(&str) -> f64,
{
    let labels: Vec<&str> = labels.into_iter().collect();
    let mut widest_by_char_count: HashMap<usize, f64> = HashMap::new();
    for label in &labels {
        let char_count = label.chars().count();
        let width = measure(label);
        widest_by_char_count
            .entry(char_count)
            .and_modify(|widest| *widest = widest.max(width))
            .or_insert(width);
    }
    labels
        .iter()
        .map(|label| {
            let widest = widest_by_char_count
                .get(&label.chars().count())
                .copied()
                .unwrap_or(0.0);
            (widest.ceil() + 2.0 * CHIP_PADDING_X + 2.0 * CHIP_BORDER_X + CHIP_WIDTH_SLACK)
                .max(CHIP_MIN_WIDTH)
        })
        .collect()
}

/// 缩写条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbbrChip {
    /// 热键原文（含尾部空格）。
    pub hotkey: String,
    /// 显示文本（`format_space`）。
    pub label: String,
    /// 是否可点（触发键自身禁用；复刻 `IsEnabled = !IsDisabledKey`）。
    pub enabled: bool,
    /// 是否选中（选中 ⇒ Sand 底，其余 Ivory 底；**无绑定态**）。
    pub selected: bool,
}

/// 命令解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AbbrCommand {
    /// 什么都不做（空输入）。
    None,
    /// `del <键>`：删除该条目。
    Delete { hotkey: String },
    /// `rn <新键>`：把当前选中项改名。
    Rename { from: String, to: String },
    /// 其余输入：选中该键（不存在时由编辑核心惰性创建）。
    Select { hotkey: String },
}

/// 命令执行后对页面状态的指示（复刻 `RunCmd` 的收尾：清空输入框 + 更新选中）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbbrCommandOutcome {
    pub command: AbbrCommand,
    /// 执行后应设置的选中热键（`None` = 不改动）。
    pub next_selection: Option<String>,
    /// 是否清空命令输入框。
    pub clear_input: bool,
}

/// 复刻 `runCmd`：整体**转小写**后按前缀分发；非空输入总是清空命令框。
///
/// ⚠️ 前置空白**不**触发前缀分支（旧版 `StartsWith("del ")` 语义），已被测试固化。
pub fn parse_command(input: &str, selected_hotkey: &str) -> AbbrCommandOutcome {
    if input.trim().is_empty() {
        return AbbrCommandOutcome {
            command: AbbrCommand::None,
            next_selection: None,
            clear_input: false,
        };
    }

    let lowered = input.to_lowercase();

    if let Some(rest) = lowered.strip_prefix("del ") {
        return AbbrCommandOutcome {
            command: AbbrCommand::Delete {
                hotkey: rest.to_string(),
            },
            next_selection: Some(String::new()),
            clear_input: true,
        };
    }

    if let Some(rest) = lowered.strip_prefix("rn ") {
        return AbbrCommandOutcome {
            command: AbbrCommand::Rename {
                from: selected_hotkey.to_string(),
                to: rest.to_string(),
            },
            next_selection: Some(rest.to_string()),
            clear_input: true,
        };
    }

    AbbrCommandOutcome {
        command: AbbrCommand::Select {
            hotkey: lowered.clone(),
        },
        next_selection: Some(lowered),
        clear_input: true,
    }
}

/// 构造缩写 chips（复刻 `RefreshChips`）：按 `hotkeys` 顺序，标签走 `format_space`。
pub fn build_chips(
    keymap: &Keymap,
    disabled: &HashMap<i32, HashSet<String>>,
    selected_hotkey: Option<&str>,
) -> Vec<AbbrChip> {
    keymap
        .hotkeys
        .keys()
        .map(|hotkey| AbbrChip {
            hotkey: hotkey.clone(),
            label: format_space(hotkey),
            enabled: !keymap::is_disabled(disabled, keymap.id, hotkey),
            selected: selected_hotkey == Some(hotkey.as_str()),
        })
        .collect()
}

/// 备注汇总（键文本 = **原始热键**经 `format_space`，复刻 `RefreshComments`）。
///
/// ⚠️ 与键位图页不同：此处**不做** `key_text` 的去 `*` 与首字母大写
/// （旧版为 `FormatSpace(e.Hotkey)`，`Hotkey` 是原文）。
pub fn build_comment_entries(keymap: &Keymap, config: &Config) -> Vec<CommentEntry> {
    keymap::build_comment_entries(keymap, config)
        .into_iter()
        .map(|entry| CommentEntry {
            key_text: format_space(&entry.hotkey),
            ..entry
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{Action, Options, WindowGroup};

    fn keymap_with(entries: &[(&str, i32)]) -> Keymap {
        let mut keymap = Keymap {
            id: 3,
            name: "Abbr".to_string(),
            hotkey: "Abbr".to_string(),
            enable: true,
            ..Default::default()
        };
        for (hotkey, type_id) in entries {
            keymap.hotkeys.insert(
                (*hotkey).to_string(),
                vec![Action {
                    type_id: *type_id,
                    comment: format!("c{type_id}"),
                    ..Default::default()
                }],
            );
        }
        keymap
    }

    #[test]
    fn format_space_reveals_trailing_spaces() {
        // 与 keymap 侧合并后的唯一断言集（原两处测试合并）
        assert_eq!(format_space("addr"), "addr");
        assert_eq!(format_space("addr "), format!("addr{SPACE_MARK}"));
        assert_eq!(format_space("a  "), format!("a{SPACE_MARK}{SPACE_MARK}"));
        assert_eq!(format_space(""), "");
        assert_eq!(format_space("   "), SPACE_MARK.to_string().repeat(3));
        assert_eq!(format_space("a b"), "a b", "中间空格不动");
        assert_eq!(
            SPACE_MARK, '\u{25a1}',
            "必须用单色 □ 而非 ◻️（后者走 emoji 回退）"
        );
    }

    #[test]
    fn grouped_chip_widths_are_equal_within_char_count_groups() {
        let labels = ["cw", "qq", "302", "jsq", "edge", "中文"];
        let widths = grouped_chip_widths(labels, |label| label.chars().count() as f64 * 8.0);
        let base = 2.0 * CHIP_PADDING_X + 2.0 * CHIP_BORDER_X + CHIP_WIDTH_SLACK;

        assert_eq!(widths[0], widths[1], "同为 2 字符 ⇒ 等宽");
        assert_eq!(widths[0], CHIP_MIN_WIDTH, "2 字符组由下限兜底");
        assert_eq!(widths[2], widths[3], "同为 3 字符 ⇒ 等宽");
        assert_eq!(widths[2], 3.0 * 8.0 + base, "3 字符组按组内最宽文本撑开");
        assert_eq!(widths[4], 4.0 * 8.0 + base, "4 字符组按组内最宽文本撑开");
        assert_eq!(widths[5], widths[0], "中文按 2 字符分组，与 ASCII 同组等宽");
        assert!(widths[2] > widths[0], "组间允许不同");
        assert!(widths[4] > widths[2]);
    }

    #[test]
    fn grouped_chip_widths_group_by_chars_not_bytes() {
        let widths = grouped_chip_widths(["中文", "ab"], |label| label.len() as f64 * 8.0);
        assert_eq!(widths[0], widths[1], "中文与 ab 同为 2 字符组");
        assert!(widths[0] > CHIP_MIN_WIDTH, "组宽按组内最宽的字节测量值撑开");
    }

    #[test]
    fn grouped_chip_widths_have_no_upper_bound_and_allow_empty() {
        let long = "x".repeat(120);
        let widths =
            grouped_chip_widths([long.as_str()], |label| label.chars().count() as f64 * 8.0);
        assert_eq!(
            widths[0],
            120.0 * 8.0 + 2.0 * CHIP_PADDING_X + 2.0 * CHIP_BORDER_X + CHIP_WIDTH_SLACK,
            "不设上限"
        );
        assert!(
            grouped_chip_widths(std::iter::empty::<&str>(), |_| 0.0).is_empty(),
            "空输入返回空"
        );
    }

    #[test]
    fn empty_or_blank_command_does_nothing() {
        for input in ["", "   ", "\t"] {
            let outcome = parse_command(input, "ab");
            assert_eq!(outcome.command, AbbrCommand::None);
            assert_eq!(outcome.next_selection, None);
            assert!(!outcome.clear_input, "空输入不清空命令框");
        }
    }

    #[test]
    fn del_command_targets_lowercased_remainder() {
        let outcome = parse_command("DEL AbC", "x");
        assert_eq!(
            outcome.command,
            AbbrCommand::Delete {
                hotkey: "abc".to_string()
            }
        );
        assert_eq!(
            outcome.next_selection,
            Some(String::new()),
            "删除后清空选中"
        );
        assert!(outcome.clear_input);
    }

    #[test]
    fn rn_command_renames_from_current_selection() {
        let outcome = parse_command("rn New AB", "old ab");
        assert_eq!(
            outcome.command,
            AbbrCommand::Rename {
                from: "old ab".to_string(),
                to: "new ab".to_string(),
            }
        );
        assert_eq!(outcome.next_selection, Some("new ab".to_string()));
        assert!(outcome.clear_input);
    }

    #[test]
    fn other_input_selects_lowercased_text() {
        let outcome = parse_command("Hello World", "");
        assert_eq!(
            outcome.command,
            AbbrCommand::Select {
                hotkey: "hello world".to_string()
            }
        );
        assert_eq!(outcome.next_selection, Some("hello world".to_string()));
    }

    #[test]
    fn prefix_without_space_or_after_blank_is_treated_as_selection() {
        // "del" 后无空格 ⇒ 不构成删除命令
        assert_eq!(
            parse_command("del", "x").command,
            AbbrCommand::Select {
                hotkey: "del".to_string()
            }
        );
        // 前置空白 ⇒ 不触发前缀分支（与 C# 一致）
        assert_eq!(
            parse_command(" del x", "").command,
            AbbrCommand::Select {
                hotkey: " del x".to_string()
            }
        );
    }

    #[test]
    fn chips_follow_hotkey_order_with_no_bound_state() {
        let keymap = keymap_with(&[("*b", 1), ("a ", 1), ("*a", 6)]);
        let mut disabled = HashMap::new();
        disabled.insert(3, HashSet::from(["a ".to_string()]));

        let chips = build_chips(&keymap, &disabled, Some("*b"));
        let hotkeys: Vec<&str> = chips.iter().map(|chip| chip.hotkey.as_str()).collect();
        assert_eq!(hotkeys, vec!["*a", "*b", "a "], "BTreeMap 有序 ⇒ 稳定顺序");

        let star_a = chips.iter().find(|chip| chip.hotkey == "*a").unwrap();
        assert!(!star_a.selected, "选中项唯一：*b 才是选中");
        let star_b = chips.iter().find(|chip| chip.hotkey == "*b").unwrap();
        assert!(star_b.selected, "选中项标记");
        assert!(star_b.enabled);

        let a_space = chips.iter().find(|chip| chip.hotkey == "a ").unwrap();
        assert_eq!(a_space.label, format!("a{SPACE_MARK}"));
        assert!(!a_space.enabled, "禁用键不可点");
    }

    #[test]
    fn chips_mark_trigger_key_disabled() {
        let mut keymap = keymap_with(&[("abbr", 1)]);
        keymap.hotkey = "Abbr".to_string();
        let config = Config {
            keymaps: vec![keymap.clone()],
            ..Default::default()
        };
        let chips = build_chips(&keymap, &keymap::disabled_keys(&config), None);
        assert!(!chips[0].enabled, "触发键自身不可点");
    }

    #[test]
    fn comment_entries_use_raw_hotkey_with_format_space() {
        let keymap = keymap_with(&[("btw ", 1)]);
        let config = Config {
            options: Options {
                window_groups: vec![WindowGroup {
                    id: 0,
                    name: "g".to_string(),
                    ..Default::default()
                }],
                ..Default::default()
            },
            ..Default::default()
        };

        let entries = build_comment_entries(&keymap, &config);
        assert_eq!(entries[0].key_text, format!("btw{SPACE_MARK}"));

        // 对照：键位图页口径走 key_text（去 * + 首字母大写，保留尾部空格）
        let matrix = keymap::build_comment_entries(&keymap, &config);
        assert_eq!(matrix[0].key_text, "Btw ", "矩阵页走 key_text");
    }
}
