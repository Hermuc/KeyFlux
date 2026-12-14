//! 缩写命令的解析表（对应 `bin/lib/commands/CommandResolver.ahk`）。
//!
//! # 守卫语义是这份契约的核心
//!
//! 一个命令由若干**步骤**组成，步骤分两类（`CommandResolver.ahk:81-90`）：
//!
//! ```text
//! 无守卫步骤（conditionType == 0）：执行，然后**继续**下一步
//! 带守卫步骤（conditionType != 0）：条件命中 → 执行并**立即返回**
//!                                 条件未命中 → **跳过**，继续下一步
//! ```
//!
//! 这个「继续 vs 返回」的差异是整个契约的核心：它让同一个缩写可以按
//! 「当前在哪个程序里」走不同分支，并且**只执行第一个命中的分支**。
//!
//! 例：`capslock:kp` 可以写成
//!
//! ```text
//! [无守卫] 发 Esc
//! [守卫1 WinActive("ahk_exe code.exe")]  执行 VS Code 关闭
//! [守卫2 WinActive("ahk_exe chrome.exe")] 执行浏览器关闭
//! ```
//!
//! 无守卫的步骤**总是**执行；两个守卫步骤里只有第一个命中的会执行并终止。
//!
//! # 与 AHK 的差异
//!
//! AHK 的 `CommandStep.call` 是无参闭包（`() => <语句>`），可以在闭包里写任意
//! 代码。Rust 没有等价物，所以这里改为**数据化**：`StepAction` 枚举列出所有
//! 可能的动作，由调用方解释执行。
//!
//! 这是有意的设计差异：闭包无法序列化、无法测试、无法跨进程，而数据可以。

/// 窗口条件类型（`KeymapManager.ahk:661-675`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConditionType {
    /// 0 —— 无守卫，总是执行
    None,
    /// 1 —— `WinActive(winTitle)`
    Active,
    /// 2 —— `WinExist(winTitle)`
    Exists,
    /// 3 —— `!WinActive(winTitle)`
    NotActive,
    /// 4 —— `!WinExist(winTitle)`
    NotExists,
    /// 5 —— `winTitle` 本身作为布尔值（AHK 的 `return winTitle`）
    ///
    /// 🔴 这是 AHK 的真值语义：非空非零字符串为真。实际配置里几乎不用，
    /// 但契约允许，所以必须支持，不能静默当成 `None`。
    Truthy,
}

impl ConditionType {
    /// 从 AHK 的整数值转换。未知值返回 `None`（调用方应视为未命中）。
    ///
    /// 对应 `MatchWinTitleCondition` 的 `return false` 兜底分支。
    pub fn from_id(id: i32) -> Option<Self> {
        Some(match id {
            0 => Self::None,
            1 => Self::Active,
            2 => Self::Exists,
            3 => Self::NotActive,
            4 => Self::NotExists,
            5 => Self::Truthy,
            _ => return None,
        })
    }

    /// 是否是无守卫步骤。
    pub fn is_unguarded(&self) -> bool {
        matches!(self, Self::None)
    }
}

/// 一个步骤要执行的动作。
///
/// 替代 AHK 的闭包，见模块文档的「与 AHK 的差异」。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepAction {
    /// 发送按键序列（AHK 的 `Send(...)`）
    SendKeys(String),
    /// 运行程序或打开路径（AHK 的 `Run(...)`）
    Run {
        target: String,
        args: Option<String>,
    },
    /// 激活或运行（复用 `runpolicy` 的语义）
    ActivateOrRun {
        target: String,
        args: Option<String>,
    },
    /// 其它尚未归类、需要调用方按名字解释的动作
    Custom(String),
}

/// 一个命令步骤。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandStep {
    /// 要执行的动作
    pub action: StepAction,
    /// 守卫的窗口匹配串（`conditionType == None` 时忽略）
    pub win_title: String,
    /// 守卫类型
    pub condition: ConditionType,
}

/// 窗口条件的判定结果。
///
/// 调用方实现这个 trait 提供真实的窗口查询；测试用假实现。
pub trait WindowProbe {
    /// 给定窗口匹配串，当前是否有**活动**窗口匹配
    fn is_active(&self, win_title: &str) -> bool;
    /// 给定窗口匹配串，是否存在**任意**匹配窗口
    fn exists(&self, win_title: &str) -> bool;
}

/// 判定一个守卫是否命中。
///
/// 对应 `KeymapManager.ahk:661-675` 的 `MatchWinTitleCondition`。
///
/// 未知的 `conditionType` 一律返回 `false` —— 与 AHK 的 `return false` 兜底一致。
pub fn condition_matches<P: WindowProbe>(probe: &P, win_title: &str, cond: ConditionType) -> bool {
    match cond {
        ConditionType::None => true,
        ConditionType::Active => probe.is_active(win_title),
        ConditionType::Exists => probe.exists(win_title),
        ConditionType::NotActive => !probe.is_active(win_title),
        ConditionType::NotExists => !probe.exists(win_title),
        // AHK 的 `return winTitle`：非空字符串为真
        ConditionType::Truthy => !win_title.is_empty(),
    }
}

/// 一个步骤的执行决定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepOutcome {
    /// 执行这个步骤，然后**终止**整个命令（带守卫且命中）
    ExecuteAndStop,
    /// 执行这个步骤，然后**继续**下一个（无守卫）
    ExecuteAndContinue,
    /// 跳过这个步骤，继续下一个（带守卫但未命中）
    Skip,
}

/// 决定第 `step` 步该怎么做。
///
/// 这是 `CommandResolver.ahk:81-90` 的逐行等价实现：
///
/// ```ahk
/// for step in this.Table[key] {
///   if (step.conditionType != 0) {
///     if (MatchWinTitleCondition(step.winTitle, step.conditionType)) {
///       step.call.Call()
///       return                    ; ← 命中即终止
///     }
///     continue                    ; ← 未命中则跳过
///   }
///   step.call.Call()              ; ← 无守卫，执行后继续
/// }
/// ```
pub fn decide_step<P: WindowProbe>(probe: &P, step: &CommandStep) -> StepOutcome {
    if step.condition.is_unguarded() {
        return StepOutcome::ExecuteAndContinue;
    }
    if condition_matches(probe, &step.win_title, step.condition) {
        StepOutcome::ExecuteAndStop
    } else {
        StepOutcome::Skip
    }
}

/// 缩写命令注册表。
///
/// 键为 `"scope:command"`（`CommandResolver.ahk:24`）。
#[derive(Debug, Default)]
pub struct CommandTable {
    entries: Vec<(String, Vec<CommandStep>)>,
}

impl CommandTable {
    pub fn new() -> Self {
        Self::default()
    }

    fn key(scope: &str, command: &str) -> String {
        format!("{scope}:{command}")
    }

    /// 注册一个命令。
    ///
    /// 🔴 **重复注册被拒绝，先到者获胜**（`CommandResolver.ahk:47-50`）。
    /// 这不是随便定的：生成端可能因为配置重复而注册两次，
    /// 后到者覆盖先到者会让「配置里写的第一条」失效，行为不可预测。
    ///
    /// 返回 `true` = 注册成功；`false` = 已存在，本次被忽略。
    pub fn register(&mut self, scope: &str, command: &str, steps: Vec<CommandStep>) -> bool {
        let k = Self::key(scope, command);
        if self.entries.iter().any(|(key, _)| *key == k) {
            return false;
        }
        self.entries.push((k, steps));
        true
    }

    /// 查表。未命中返回 `None`。
    pub fn get(&self, scope: &str, command: &str) -> Option<&[CommandStep]> {
        let k = Self::key(scope, command);
        self.entries
            .iter()
            .find(|(key, _)| *key == k)
            .map(|(_, steps)| steps.as_slice())
    }

    /// 已注册的命令数（供测试与 DumpAbbr 用）。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 按 `(scope, command)` 字典序输出，供 `DumpAbbr` 对比用。
    ///
    /// `CommandResolver.ahk:100-132` 的 `DumpAbbr` 要求输出**确定性**：
    /// 同一配置多次调用结果一致，否则生成端 diff 会假红。
    pub fn sorted_entries(&self) -> Vec<(String, usize)> {
        let mut v: Vec<(String, usize)> = self
            .entries
            .iter()
            .map(|(k, steps)| (k.clone(), steps.len()))
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }

    /// 按 scope 列出命令（不含 scope 前缀）。
    pub fn commands_in_scope(&self, scope: &str) -> Vec<String> {
        let prefix = format!("{scope}:");
        let mut v: Vec<String> = self
            .entries
            .iter()
            .filter_map(|(k, _)| k.strip_prefix(&prefix).map(|s| s.to_string()))
            .collect();
        v.sort();
        v
    }
}

/// 按 `(scope, command)` 取出**全部**动作 id，按动作序号升序。
///
/// # 为什么需要这个函数
///
/// `build_abbr_tables` 把每个动作存成 `("{scope}:{cmd}:{idx}", "Command:{scope}:{cmd}:{idx}")`，
/// 键**带着 scope 和序号**。执行侧如果拿裸命令（`"cw"`）去查，永远查不到 ——
/// 用户实测「输入命令后只关闭命令框、不执行」（2026-11-29）。
///
/// # 为什么要取多个
///
/// AHK 的 `CommandResolver.Register("capslock", "cw", [...])` 收的是**数组**，
/// `Resolve` 会按顺序跑完全部 step。只取第一个 = 丢掉配置里的后续动作。
pub fn action_ids_for(actions: &[(String, String)], scope: &str, command: &str) -> Vec<String> {
    let prefix = format!("{scope}:{command}:");
    let mut found: Vec<(usize, String)> = actions
        .iter()
        .filter_map(|(key, id)| {
            let rest = key.strip_prefix(&prefix)?;
            // 序号必须是纯数字：`capslock:cw2:0` 不能匹配 `capslock:cw`。
            let idx: usize = rest.parse().ok()?;
            Some((idx, id.clone()))
        })
        .collect();
    found.sort_by_key(|(idx, _)| *idx);
    found.into_iter().map(|(_, id)| id).collect()
}
#[cfg(test)]
mod tests {
    use super::*;

    struct FakeProbe {
        active: Vec<&'static str>,
        existing: Vec<&'static str>,
    }

    impl WindowProbe for FakeProbe {
        fn is_active(&self, w: &str) -> bool {
            self.active.contains(&w)
        }
        fn exists(&self, w: &str) -> bool {
            self.existing.contains(&w)
        }
    }

    fn step(cond: ConditionType, win: &str, act: &str) -> CommandStep {
        CommandStep {
            action: StepAction::SendKeys(act.into()),
            win_title: win.into(),
            condition: cond,
        }
    }

    fn empty_probe() -> FakeProbe {
        FakeProbe {
            active: vec![],
            existing: vec![],
        }
    }

    #[test]
    fn unguarded_step_always_executes_and_continues() {
        let p = empty_probe();
        let s = step(ConditionType::None, "", "Esc");
        assert_eq!(decide_step(&p, &s), StepOutcome::ExecuteAndContinue);
    }

    #[test]
    fn guarded_step_executes_and_stops_when_matched() {
        let p = FakeProbe {
            active: vec!["code"],
            existing: vec!["code"],
        };
        let s = step(ConditionType::Active, "code", "^w");
        assert_eq!(decide_step(&p, &s), StepOutcome::ExecuteAndStop);
    }

    #[test]
    fn guarded_step_skips_when_not_matched() {
        let p = empty_probe();
        let s = step(ConditionType::Active, "code", "^w");
        assert_eq!(decide_step(&p, &s), StepOutcome::Skip);
    }

    #[test]
    fn all_five_condition_types_behave_per_ahk() {
        let p = FakeProbe {
            active: vec!["A"],
            existing: vec!["A", "B"],
        };
        // 1 WinActive
        assert!(condition_matches(&p, "A", ConditionType::Active));
        assert!(!condition_matches(&p, "B", ConditionType::Active));
        // 2 WinExist
        assert!(condition_matches(&p, "B", ConditionType::Exists));
        assert!(!condition_matches(&p, "C", ConditionType::Exists));
        // 3 !WinActive
        assert!(condition_matches(&p, "B", ConditionType::NotActive));
        assert!(!condition_matches(&p, "A", ConditionType::NotActive));
        // 4 !WinExist
        assert!(condition_matches(&p, "C", ConditionType::NotExists));
        assert!(!condition_matches(&p, "A", ConditionType::NotExists));
        // 5 真值
        assert!(condition_matches(&p, "anything", ConditionType::Truthy));
        assert!(!condition_matches(&p, "", ConditionType::Truthy));
    }

    #[test]
    fn duplicate_registration_is_rejected_first_wins() {
        let mut t = CommandTable::new();
        let first = vec![step(ConditionType::None, "", "first")];
        let second = vec![step(ConditionType::None, "", "second")];
        assert!(t.register("capslock", "cw", first));
        assert!(!t.register("capslock", "cw", second), "重复注册应被拒绝");
        let got = t.get("capslock", "cw").unwrap();
        assert_eq!(got[0].action, StepAction::SendKeys("first".into()));
    }

    #[test]
    fn same_command_in_different_scopes_coexist() {
        let mut t = CommandTable::new();
        assert!(t.register("capslock", "cw", vec![]));
        assert!(t.register("semicolon", "cw", vec![]));
        assert_eq!(t.len(), 2);
    }

    #[test]
    fn unknown_condition_id_is_none() {
        assert_eq!(ConditionType::from_id(0), Some(ConditionType::None));
        assert_eq!(ConditionType::from_id(5), Some(ConditionType::Truthy));
        assert_eq!(ConditionType::from_id(6), None, "未知值应返回 None");
        assert_eq!(ConditionType::from_id(-1), None);
    }

    #[test]
    fn sorted_entries_are_deterministic() {
        let mut t = CommandTable::new();
        t.register("semicolon", "b", vec![]);
        t.register("capslock", "z", vec![]);
        t.register("capslock", "a", vec![]);
        let v1 = t.sorted_entries();
        let v2 = t.sorted_entries();
        assert_eq!(v1, v2, "多次调用结果必须一致");
        assert_eq!(
            v1.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(),
            vec!["capslock:a", "capslock:z", "semicolon:b"]
        );
    }

    #[test]
    fn commands_in_scope_strips_prefix_and_sorts() {
        let mut t = CommandTable::new();
        t.register("capslock", "zz", vec![]);
        t.register("capslock", "aa", vec![]);
        t.register("semicolon", "mm", vec![]);
        assert_eq!(t.commands_in_scope("capslock"), vec!["aa", "zz"]);
    }

    #[test]
    fn full_sequence_first_matching_guard_wins() {
        // 无守卫执行 → 守卫1未命中跳过 → 守卫2命中执行并终止 → 守卫3永不执行
        let p = FakeProbe {
            active: vec!["chrome"],
            existing: vec!["chrome"],
        };
        let steps = vec![
            step(ConditionType::None, "", "always"),
            step(ConditionType::Active, "code", "vscode"),
            step(ConditionType::Active, "chrome", "browser"),
            step(ConditionType::None, "", "never"),
        ];
        let mut executed = Vec::new();
        for s in &steps {
            match decide_step(&p, s) {
                StepOutcome::ExecuteAndContinue => executed.push(s.action.clone()),
                StepOutcome::ExecuteAndStop => {
                    executed.push(s.action.clone());
                    break;
                }
                StepOutcome::Skip => {}
            }
        }
        assert_eq!(
            executed,
            vec![
                StepAction::SendKeys("always".into()),
                StepAction::SendKeys("browser".into()),
            ],
            "守卫命中即终止，后面的步骤不再执行"
        );
    }

    /// 🔴 按 scope + command 取动作 id，且返回**全部**（按序号）。
    ///
    /// 回归 2026-11-29 的缺陷：执行侧拿裸命令去比 `scope:cmd:idx` 形式的键，
    /// 永远查不到 ⇒ 输入命令后只关命令框、不执行。
    #[test]
    fn action_ids_for_matches_scope_and_command_and_keeps_order() {
        let actions = vec![
            (
                "capslock:cw:0".to_string(),
                "Command:capslock:cw:0".to_string(),
            ),
            (
                "capslock:cw:1".to_string(),
                "Command:capslock:cw:1".to_string(),
            ),
            (
                "capslock:dl:0".to_string(),
                "Command:capslock:dl:0".to_string(),
            ),
            (
                "semicolon:cw:0".to_string(),
                "Command:semicolon:cw:0".to_string(),
            ),
        ];

        assert_eq!(
            action_ids_for(&actions, "capslock", "cw"),
            vec![
                "Command:capslock:cw:0".to_string(),
                "Command:capslock:cw:1".to_string(),
            ]
        );
        assert_eq!(
            action_ids_for(&actions, "capslock", "dl"),
            vec!["Command:capslock:dl:0".to_string()]
        );
        // 前缀相同的更短命令不能误命中（cw vs cw2）。
        let with_cw2 = vec![("capslock:cw2:0".to_string(), "X".to_string())];
        assert!(action_ids_for(&with_cw2, "capslock", "cw").is_empty());
        assert!(action_ids_for(&actions, "capslock", "zzz").is_empty());
    }
}
