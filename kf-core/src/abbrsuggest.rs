//! 缩写命令的建议层（对应 `bin/lib/commands/AbbrSuggest.ahk`）。
//!
//! # 三层职责（互不越界，见 `AbbrSuggest.ahk:8-15`）
//!
//! | 层 | 作用 | 命中行为 |
//! |---|---|---|
//! | ① 精确层 | `EndKeys`/`MatchList` + 最长后缀查表 | **立即执行**，最高优先级 |
//! | ② 建议层（本模块） | 前缀 / 包含匹配 | **只显示候选**，用户 ↑↓ 选、回车才执行 |
//! | ③ 容错层 | `FuzzyStrategy`（打错字） | 仅在 ① 未命中且 ② 零候选时咨询 |
//!
//! 本模块只做 ② 的**纯计算部分**：给定注册表与输入，算出候选列表。
//! 显示、键盘交互、执行都不在这里。
//!
//! # 排序规则（`AbbrSuggest.ahk:87-102`）
//!
//! 按 `(tier, 长度, 字典序)` 升序：
//!
//! - `tier 1` = 以输入为**前缀**（用户正在打的命令）
//! - `tier 2` = **包含**输入（用户记得中间某段）
//! - 同 tier 内**短命令优先** —— 2 字母命令是绝大多数人的习惯
//! - 长度相同按字典序，保证结果稳定可测

/// 一条候选：命令文本 + 备注。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// 缩写命令本身，如 `"cw"`
    pub command: String,
    /// 备注（动作描述）。空串 = 无备注。
    ///
    /// 取自配置里该动作的 `comment`（设置面板在 `PUT /config` 落盘前会把历史的
    /// `label:N` 占位符消解成文案）。历史上它来自侧车 `abbr-hints.gen.txt`，
    /// 那个文件的生成端已不存在、已于 2026-12-13 整体删除。
    pub note: String,
}

/// 建议层参数。
///
/// 默认值逐条对齐 `AbbrSuggest.ahk:35-37`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SuggestOptions {
    /// 候选条数上限。AHK 取 6（命令框可视上限 12，按「扫一眼」取 6）。
    pub max_items: usize,
    /// 建议层生效的最短输入长度。AHK 取 1 —— 用户要的是「输入 m 就列」。
    pub min_len: usize,
    /// 只列**以输入开头**的命令，不要「包含」匹配（tier 2）。
    ///
    /// # 为什么有这个开关（2026-11-30 用户要求）
    ///
    /// AHK 原版是两层：前缀（tier 1）+ 包含（tier 2）。输入 `m` 时
    /// `DM`/`HM`/`TM` 也会进候选 —— 它们含 `m` 但不以 `m` 开头。
    ///
    /// 用户实测觉得这样列表太杂：「命令框下方的列表应该只匹配前缀才对」。
    /// 这偏离 AHK 行为，所以做成显式开关而不是直接改默认值 ——
    /// 想对齐原版就把这一项设回 `false`。
    ///
    /// 默认 `true`（2026-11-30 用户确认的期望行为）。
    pub prefix_only: bool,
}

impl Default for SuggestOptions {
    fn default() -> Self {
        Self {
            max_items: 6,
            min_len: 1,
            prefix_only: true,
        }
    }
}

/// 一条已注册的缩写命令。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredCommand {
    /// 作用域：`"capslock"` | `"semicolon"`
    pub scope: String,
    /// 命令文本
    pub command: String,
    /// 备注（可为空）
    pub note: String,
}

/// 计算建议候选。
///
/// 对应 `AbbrSuggest.ahk:56-84` 的 `Match`。
///
/// 规则：
///
/// 1. 只考虑**同 scope** 的命令
/// 2. **完全等于**输入的命令排除 —— 那是精确层的语义，建议层不重复介绍
/// 3. 命令**短于**输入长度的排除（不可能包含）
/// 4. 前缀命中 → tier 1；包含命中 → tier 2；都不命中 → 跳过
/// 5. 按 `(tier, 长度, 字典序)` 排序，截断到 `max_items`
pub fn suggest(
    registry: &[RegisteredCommand],
    scope: &str,
    input: &str,
    opts: SuggestOptions,
) -> Vec<Candidate> {
    // AHK 的空输入直接返回空 —— 不打字就不出候选
    if input.is_empty() || input.chars().count() < opts.min_len {
        return Vec::new();
    }

    let ilen = input.chars().count();
    let mut scored: Vec<(u8, usize, &RegisteredCommand)> = Vec::new();

    for cmd in registry {
        if cmd.scope != scope {
            continue;
        }
        let name = cmd.command.as_str();
        let clen = name.chars().count();

        // 完全等值 = 精确层的活，建议层不重复
        if name == input {
            continue;
        }
        // 比输入还短，不可能包含输入。
        //
        // 注：这一条是**冗余**的 —— clen < ilen 时 starts_with/contains
        // 必然都为 false，去掉它结果不变（变异测试确认过）。
        // 保留是因为它显式表达了意图，且将来若加模糊匹配，这条边界仍成立。
        if clen < ilen {
            continue;
        }

        let tier = if name.starts_with(input) {
            1
        } else if !opts.prefix_only && name.contains(input) {
            // tier 2 只在允许「包含」匹配时才有意义。
            //
            // `prefix_only` 为真时直接跳过，列表里就只剩以输入开头的命令
            // （用户 2026-11-30 的明确要求：`m` 不该列出 `DM`/`HM`/`TM`）。
            2
        } else {
            continue;
        };
        scored.push((tier, clen, cmd));
    }

    // (tier, 长度, 字典序) 升序
    scored.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then(a.1.cmp(&b.1))
            .then(a.2.command.cmp(&b.2.command))
    });

    scored
        .into_iter()
        .take(opts.max_items)
        .map(|(_, _, c)| Candidate {
            command: c.command.clone(),
            note: c.note.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reg(scope: &str, cmd: &str) -> RegisteredCommand {
        RegisteredCommand {
            scope: scope.into(),
            command: cmd.into(),
            note: String::new(),
        }
    }

    fn names(v: &[Candidate]) -> Vec<&str> {
        v.iter().map(|c| c.command.as_str()).collect()
    }

    /// 前缀命中排在包含命中之前（AHK `AbbrSuggest.ahk:70-73` 的两层排序）。
    ///
    /// 🔴 必须显式关掉 `prefix_only`：默认只列前缀，`xcw` 根本不会出现，
    ///    这条测试就退化成「只有一个元素」，测不到排序。
    #[test]
    fn prefix_beats_contains() {
        let r = vec![reg("capslock", "xcw"), reg("capslock", "cwx")];
        let opts = SuggestOptions {
            prefix_only: false,
            ..SuggestOptions::default()
        };
        let out = suggest(&r, "capslock", "cw", opts);
        // cwx 是前缀命中(tier1)，xcw 是包含命中(tier2)
        assert_eq!(names(&out), vec!["cwx", "xcw"]);
    }

    #[test]
    fn shorter_command_wins_within_same_tier() {
        // 🔴 必须两个**同 tier 不同长度**的命令，否则测不到长度比较。
        //    早先这里用了 ["cwlong", "cw"]，但 "cw" 完全等值被排除，
        //    只剩一个元素 —— 排序无意义，变异测试因此漏检。
        let r = vec![reg("capslock", "cwlong"), reg("capslock", "cwx")];
        let out = suggest(&r, "capslock", "cw", SuggestOptions::default());
        assert_eq!(
            names(&out),
            vec!["cwx", "cwlong"],
            "同为 tier1 时短命令在前"
        );
    }

    #[test]
    fn exact_match_is_excluded() {
        let r = vec![reg("capslock", "cw")];
        let out = suggest(&r, "capslock", "cw", SuggestOptions::default());
        assert!(out.is_empty(), "完全等值属于精确层，建议层不应重复");
    }

    #[test]
    fn other_scopes_are_ignored() {
        let r = vec![reg("capslock", "cwx"), reg("semicolon", "cwy")];
        let out = suggest(&r, "capslock", "cw", SuggestOptions::default());
        assert_eq!(names(&out), vec!["cwx"]);
    }

    #[test]
    fn empty_input_yields_nothing() {
        let r = vec![reg("capslock", "cwx")];
        assert!(suggest(&r, "capslock", "", SuggestOptions::default()).is_empty());
    }

    #[test]
    fn max_items_truncates() {
        let r: Vec<_> = (0..10)
            .map(|i| reg("capslock", &format!("cw{i}")))
            .collect();
        let out = suggest(&r, "capslock", "cw", SuggestOptions::default());
        assert_eq!(out.len(), 6, "默认上限 6");
    }

    #[test]
    fn shorter_than_input_is_skipped() {
        // 输入 3 字符，命令 2 字符：不可能包含
        let r = vec![reg("capslock", "cw")];
        let out = suggest(&r, "capslock", "cwx", SuggestOptions::default());
        assert!(out.is_empty());
    }

    #[test]
    fn same_length_same_tier_sorts_lexicographically() {
        let r = vec![reg("capslock", "cwz"), reg("capslock", "cwa")];
        let out = suggest(&r, "capslock", "cw", SuggestOptions::default());
        assert_eq!(names(&out), vec!["cwa", "cwz"], "同长度按字典序");
    }

    #[test]
    fn note_is_carried_through() {
        let r = vec![RegisteredCommand {
            scope: "capslock".into(),
            command: "cwx".into(),
            note: "关闭窗口".into(),
        }];
        let out = suggest(&r, "capslock", "cw", SuggestOptions::default());
        assert_eq!(out[0].note, "关闭窗口");
    }

    /// 默认只列前缀匹配：`m` 不该带出 `dm`/`hm`/`tm`。
    ///
    /// 2026-11-30 用户要求：「命令框下方的列表应该只匹配前缀才对」。
    /// AHK 原版有 tier 2 包含匹配，这里是**有意的偏离**，由 `prefix_only` 控制。
    #[test]
    fn prefix_only_excludes_commands_that_merely_contain_the_input() {
        let r = vec![
            reg("capslock", "mb"),
            reg("capslock", "me"),
            reg("capslock", "mm"),
            reg("capslock", "dm"),
            reg("capslock", "hm"),
            reg("capslock", "tm"),
        ];
        let out = suggest(&r, "capslock", "m", SuggestOptions::default());
        let names: Vec<&str> = out.iter().map(|c| c.command.as_str()).collect();
        assert_eq!(names, vec!["mb", "me", "mm"], "只应剩下以 m 开头的");
    }

    /// 关掉 `prefix_only` 就回到 AHK 原版的两层行为。
    #[test]
    fn contains_matching_returns_when_prefix_only_is_off() {
        let r = vec![
            reg("capslock", "mb"),
            reg("capslock", "dm"),
            reg("capslock", "tm"),
        ];
        let opts = SuggestOptions {
            prefix_only: false,
            ..SuggestOptions::default()
        };
        let out = suggest(&r, "capslock", "m", opts);
        let names: Vec<&str> = out.iter().map(|c| c.command.as_str()).collect();
        assert_eq!(names, vec!["mb", "dm", "tm"], "前缀优先，包含的排后面");
    }
}
