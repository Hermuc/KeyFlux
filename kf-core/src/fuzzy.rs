//! 缩写命令的容错层（对应 `bin/lib/commands/FuzzyStrategy.ahk`）。
//!
//! # 这一层是危险的，所以条件很严
//!
//! 容错层会在用户**打错字**时猜他想执行什么。猜错就等于系统替他执行了一个
//! 他没打算运行的命令 —— 这类错误用户很难察觉原因。
//!
//! 因此 AHK 版定了**四个条件，缺一不可**（`FuzzyStrategy.ahk:17-22`）：
//!
//! ```text
//! ① Enabled 且输入长度 ≥ MinInputLen (2)
//!     1 个字符不做容错 —— 首键误触面太大
//! ② 精确层零命中 (由调用点保证，本模块不管)
//! ③ 前缀守卫：本 scope 不存在以输入为真前缀的已注册命令
//!     输入仍可能长成精确命令时完全静默
//!     —— 防止打 "swap" 的过程中在 "sw" 处被 "se" 抢先执行
//! ④ 候选集恰为 1
//!     多候选 = 歧义 = 只提示，不执行
//! ```
//!
//! 条件 ③ 是最关键的一条，也是最容易被误以为多余的一条：没有它，
//! 任何「前缀更长的命令」都会在打字中途被容错层劫持。
//!
//! # 编辑距离的语义
//!
//! 比较**大小写不敏感**（AHK 的 `=` 语义，与 `InputHook MatchList` 一致）。
//! Rust 侧显式 `to_lowercase()` 后比较，把这个隐含行为写明白。

/// 容错层参数。
///
/// 默认值逐条对齐 `FuzzyStrategy.ahk:44-48`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FuzzyOptions {
    /// 🔴 模糊层总开关。**默认关闭** —— 对齐 AHK 的部署形态。
    ///
    /// # 为什么默认关
    ///
    /// 旧 AHK 的 `FuzzyStrategy.ahk:354` 有一行「载入即挂接」：
    /// `CommandResolver.Strategy := FuzzyStrategy`，但**旧部署用的 `KeyFlux.ahk`（已删）
    /// 从来没有 `#Include FuzzyStrategy.ahk`** —— 于是 `CommandResolver.Strategy`
    /// 一直是 `""`（未挂接），模糊层**完全不跑**。
    ///
    /// Rust 版把模糊层接上了，结果是实测缺陷（2026-11-29）：
    /// 在命令框里打 `a` → `aa`（例如长按 a），`aa` 与命令 `ka` 编辑距离 1
    /// ⇒ 唯一候选 ⇒ **静默执行「酷安」**，会话当场结束，后续按键全部无声。
    ///
    /// 关掉之后逐字符只剩「精确后缀 + 建议候选」，与 AHK 部署版一致：
    /// 长按任意字母都只是累积输入，不会误触发命令。
    pub enabled: bool,
    /// 编辑距离阈值。冻结契约口径是「编辑距离 ≤ 1」。
    pub threshold: usize,
    /// 候选提示最多条数，按 `(距离, 字典序)` 升序截断。
    pub max_candidates: usize,
    /// 容错层生效的最短输入长度。1 字符不做容错。
    pub min_input_len: usize,
}

impl Default for FuzzyOptions {
    fn default() -> Self {
        Self {
            // 见字段文档：AHK 部署版未挂接 FuzzyStrategy，这里同口径。
            enabled: false,
            threshold: 1,
            max_candidates: 5,
            min_input_len: 2,
        }
    }
}

/// Levenshtein 编辑距离（大小写不敏感）。
///
/// 对应 `FuzzyStrategy.ahk:62-` 的 `EditDistance`：单行滚动 DP，
/// `O(la*lb)` 时间 / `O(lb)` 空间。空串边界 = 对方长度。
///
/// 🔴 大小写不敏感是**语义要求**而非优化：AHK 的 `=` 比较大小写不敏感，
/// 与 `InputHook MatchList` 一致。写成敏感会让 `CW` 匹配不到 `cw`。
pub fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.to_lowercase().chars().collect();
    let b: Vec<char> = b.to_lowercase().chars().collect();
    let la = a.len();
    let lb = b.len();
    if la == 0 {
        return lb;
    }
    if lb == 0 {
        return la;
    }

    // prev[j] = dp[i-1][j]
    let mut prev: Vec<usize> = (0..=lb).collect();
    let mut curr: Vec<usize> = vec![0; lb + 1];

    for i in 1..=la {
        curr[0] = i;
        let ca = a[i - 1];
        for j in 1..=lb {
            let cost = if ca == b[j - 1] { 0 } else { 1 };
            let del = prev[j] + 1;
            let ins = curr[j - 1] + 1;
            let sub = prev[j - 1] + cost;
            curr[j] = del.min(ins).min(sub);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[lb]
}

/// `input` 是否是 `cmd` 的**子序列**（顺序保留，可跳过字符）。
///
/// 对应 `FuzzyStrategy.ahk:100-116`。用于「用户打了几个字母的缩写」场景。
pub fn is_subsequence(input: &str, cmd: &str) -> bool {
    let input: Vec<char> = input.to_lowercase().chars().collect();
    let cmd: Vec<char> = cmd.to_lowercase().chars().collect();
    if input.is_empty() {
        return true;
    }
    let mut pos = 0;
    for c in &cmd {
        if pos < input.len() && *c == input[pos] {
            pos += 1;
            if pos == input.len() {
                return true;
            }
        }
    }
    false
}

/// 算候选集。
///
/// 对应 `FuzzyStrategy.ahk:126-152` 的 `Candidates`。
///
/// 规则：
///
/// 1. 只考虑同 scope
/// 2. **精确等值排除** —— 那是精确层的活
/// 3. 编辑距离在 `[1, threshold]`，或（`include_subsequence` 时）是子序列
/// 4. 长度带预筛：`|长度差| > threshold` 且非子序列 → 跳过 DP
/// 5. 按 `(距离, 字典序)` 升序，截断到 `max_candidates`
pub fn candidates(
    registry: &[(&str, &str)], // (scope, command)
    scope: &str,
    input: &str,
    opts: FuzzyOptions,
    include_subsequence: bool,
) -> Vec<String> {
    if input.is_empty() {
        return Vec::new();
    }
    let li = input.chars().count();
    let mut scored: Vec<(usize, String)> = Vec::new();

    for (sc, cmd) in registry {
        if *sc != scope {
            continue;
        }
        if *cmd == input {
            continue;
        }
        let clen = cmd.chars().count();
        let is_sub = include_subsequence && is_subsequence(input, cmd);

        // 长度带预筛：编辑距离 ≥ 长度差，差太多就不用跑 DP
        if !is_sub && clen.abs_diff(li) > opts.threshold {
            continue;
        }

        let d = edit_distance(input, cmd);
        if (d >= 1 && d <= opts.threshold) || is_sub {
            scored.push((d, (*cmd).to_string()));
        }
    }

    // (距离, 字典序) 升序
    scored.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    scored
        .into_iter()
        .take(opts.max_candidates)
        .map(|(_, c)| c)
        .collect()
}

/// 前缀守卫：本 scope 是否存在「以 input 为真前缀」的已注册命令。
///
/// 对应 `FuzzyStrategy.ahk:172-186` 的 `HasPrefixCommand`。
///
/// 🔴 **「真前缀」= 严格长于 input**。等值不算（那是精确层的事）。
///
/// 返回 `true` 表示「输入还可能长成精确命令」→ 容错层必须**完全静默**。
/// 没有这条，打 `swap` 的过程中会在 `sw` 处被 `se` 抢先执行。
pub fn has_prefix_command(registry: &[(&str, &str)], scope: &str, input: &str) -> bool {
    if input.is_empty() {
        return false;
    }
    let li = input.chars().count();
    registry
        .iter()
        .any(|(sc, cmd)| *sc == scope && cmd.chars().count() > li && cmd.starts_with(input))
}

/// 容错层的决策结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FuzzyDecision {
    /// 条件不满足，容错层不管（调用方继续走自己的兜底）
    Silent,
    /// 唯一候选 → **静默执行**
    Execute(String),
    /// 多候选 → 只提示，不执行
    HintOnly(Vec<String>),
}

/// 判定容错层该做什么。
///
/// 这是 `FuzzyStrategy.ahk:200-` 的 `OnInputChanged` 的纯逻辑部分。
///
/// 四条件缺一不可，顺序也重要（短路求值让常见情况最快返回）。
pub fn decide(
    registry: &[(&str, &str)],
    scope: &str,
    input: &str,
    opts: FuzzyOptions,
) -> FuzzyDecision {
    // ⓪ 总开关：AHK 部署版未挂接 FuzzyStrategy，默认不跑这一层。
    if !opts.enabled {
        return FuzzyDecision::Silent;
    }

    // ① 长度门槛
    //
    // 注：这一条在某些输入下是**冗余**的 —— 例如 1 字符输入且存在以其
    // 为前缀的命令时，② 的前缀守卫也会返回 Silent。变异测试确认过。
    // 但它不是等价冗余：当 1 字符输入**没有**前缀命令、却有距离 1 的
    // 候选时（如输入 "c"、命令 "x"），只有这条能挡住 —— 否则首键
    // 误触就会执行命令。见 short_input_is_silent_without_prefix_guard。
    if input.chars().count() < opts.min_input_len {
        return FuzzyDecision::Silent;
    }

    // ③ 前缀守卫 —— 必须**先于**算候选：
    //    输入还可能长成精确命令时，连候选都不该算（也省一次扫描）。
    if has_prefix_command(registry, scope, input) {
        return FuzzyDecision::Silent;
    }

    let cands = candidates(registry, scope, input, opts, false);
    match cands.len() {
        0 => FuzzyDecision::Silent,
        // ④ 唯一候选 → 执行
        1 => FuzzyDecision::Execute(cands.into_iter().next().unwrap()),
        // 多候选 → 歧义，只提示
        _ => FuzzyDecision::HintOnly(cands),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_distance_basics() {
        assert_eq!(edit_distance("", ""), 0);
        assert_eq!(edit_distance("abc", ""), 3);
        assert_eq!(edit_distance("", "abc"), 3);
        assert_eq!(edit_distance("abc", "abc"), 0);
        assert_eq!(edit_distance("abc", "abd"), 1);
        assert_eq!(edit_distance("abc", "ab"), 1);
        assert_eq!(edit_distance("abc", "xbc"), 1);
    }

    #[test]
    fn edit_distance_is_case_insensitive() {
        // AHK 的 `=` 比较大小写不敏感，与 InputHook MatchList 一致
        assert_eq!(edit_distance("CW", "cw"), 0, "大小写差异不算编辑");
        assert_eq!(edit_distance("Cw", "cX"), 1);
    }

    #[test]
    fn is_subsequence_basics() {
        assert!(is_subsequence("cw", "cwx"));
        assert!(is_subsequence("cw", "closewin"));
        assert!(!is_subsequence("cx", "cw"));
        assert!(is_subsequence("", "anything"), "空串是任何串的子序列");
    }

    #[test]
    fn is_subsequence_is_case_insensitive() {
        assert!(is_subsequence("CW", "closewin"));
    }

    fn reg() -> Vec<(&'static str, &'static str)> {
        vec![
            ("capslock", "cw"),
            ("capslock", "cx"),
            ("capslock", "cy"),
            ("semicolon", "zz"),
        ]
    }

    #[test]
    fn candidates_excludes_exact_match() {
        let c = candidates(&reg(), "capslock", "cw", FuzzyOptions::default(), false);
        assert!(!c.contains(&"cw".to_string()), "等值属于精确层");
    }

    #[test]
    fn candidates_respects_threshold() {
        // "cw" vs "cx" 距离 1，vs "cy" 距离 1
        let c = candidates(&reg(), "capslock", "cw", FuzzyOptions::default(), false);
        assert_eq!(c, vec!["cx", "cy"]);
    }

    #[test]
    fn candidates_ignores_other_scopes() {
        // 🔴 必须用**同距离范围**的跨 scope 命令才能测到 scope 过滤：
        //    早先这里用 "zz"（距离 2 > 阈值 1），它是被**阈值**挡掉的，
        //    不是被 scope 挡掉的 —— 去掉 scope 检查测试仍绿。
        let r = vec![("capslock", "cw"), ("semicolon", "cx")];
        let c = candidates(&r, "capslock", "cw", FuzzyOptions::default(), false);
        assert!(c.is_empty(), "cx 距离 1 但属于别的 scope，不该出现");
    }

    #[test]
    fn candidates_rejects_distance_above_threshold() {
        // 距离 2 的命令必须被挡住（阈值 1）
        let r = vec![("capslock", "abc")];
        let c = candidates(&r, "capslock", "xyz", FuzzyOptions::default(), false);
        assert!(c.is_empty(), "距离 3 远超阈值，不该出现");
        // 距离恰好 1 的应该出现
        let r2 = vec![("capslock", "abc")];
        let c2 = candidates(&r2, "capslock", "abd", FuzzyOptions::default(), false);
        assert_eq!(c2, vec!["abc"]);
    }

    #[test]
    fn candidates_sorted_by_distance_then_lexicographic() {
        let r = vec![
            ("capslock", "cwa"), // 距离 1
            ("capslock", "cwb"), // 距离 1
        ];
        let c = candidates(&r, "capslock", "cw", FuzzyOptions::default(), false);
        assert_eq!(c, vec!["cwa", "cwb"], "同距离按字典序");
    }

    #[test]
    fn has_prefix_command_requires_strictly_longer() {
        let r = vec![("capslock", "cwx")];
        assert!(has_prefix_command(&r, "capslock", "cw"));
        // 等值不算前缀
        let r2 = vec![("capslock", "cw")];
        assert!(!has_prefix_command(&r2, "capslock", "cw"), "等值不是真前缀");
    }

    #[test]
    fn has_prefix_command_ignores_other_scopes() {
        let r = vec![("semicolon", "cwx")];
        assert!(!has_prefix_command(&r, "capslock", "cw"));
    }

    #[test]
    fn short_input_is_silent() {
        // 1 字符不做容错 —— 首键误触面太大
        let r = vec![("capslock", "cw")];
        assert_eq!(
            decide(&r, "capslock", "c", FuzzyOptions::default()),
            FuzzyDecision::Silent
        );
    }

    #[test]
    fn short_input_is_silent_without_prefix_guard() {
        // 🔴 这个用例专门把「长度门槛」单独暴露出来：
        //    输入 "c"（1 字符），注册表里只有一个 "x"（距离 1），
        //    不存在以 "c" 为前缀的命令 ⇒ 前缀守卫不管。
        //    此时唯一能挡住的就是长度门槛。去掉它，decide 会返回 Execute。
        let r = vec![("capslock", "x")];
        assert_eq!(
            decide(&r, "capslock", "c", FuzzyOptions::default()),
            FuzzyDecision::Silent,
            "1 字符必须静默，否则首键误触会执行命令"
        );
    }

    #[test]
    fn prefix_guard_blocks_execution() {
        // 存在 cwx 以 cw 为前缀 → 输入可能长成 cwx，容错层必须静默
        let r = vec![("capslock", "cwx"), ("capslock", "cx")];
        assert_eq!(
            decide(&r, "capslock", "cw", FuzzyOptions::default()),
            FuzzyDecision::Silent,
            "前缀守卫必须挡住，否则打 cwx 的过程中会被 cx 抢先"
        );
    }

    /// 测试用：显式启用模糊层。
    ///
    /// 默认是**关**的（`FuzzyOptions::enabled`，对齐 AHK 部署版未挂接
    /// FuzzyStrategy）；这些测试验的是「开启后」的行为，所以显式打开。
    fn enabled() -> FuzzyOptions {
        FuzzyOptions {
            enabled: true,
            ..FuzzyOptions::default()
        }
    }

    #[test]
    fn unique_candidate_executes_silently() {
        // 没有前缀命令，只有一个距离 1 的候选
        let r = vec![("capslock", "cw")];
        assert_eq!(
            decide(&r, "capslock", "cx", enabled()),
            FuzzyDecision::Execute("cw".into())
        );
    }

    #[test]
    fn multiple_candidates_only_hint() {
        let r = vec![("capslock", "cw"), ("capslock", "cv")];
        match decide(&r, "capslock", "cx", enabled()) {
            FuzzyDecision::HintOnly(v) => assert_eq!(v, vec!["cv", "cw"]),
            other => panic!("应为 HintOnly，实际 {other:?}"),
        }
    }

    #[test]
    fn no_candidate_is_silent() {
        let r = vec![("capslock", "zzzz")];
        assert_eq!(
            decide(&r, "capslock", "cw", FuzzyOptions::default()),
            FuzzyDecision::Silent
        );
    }

    /// 🔴 模糊层默认关闭（对齐 AHK 部署形态：FuzzyStrategy 未 #Include）。
    ///
    /// 回归 2026-11-29：命令框里打 `a`→`aa` 被编辑距离匹配到命令 `ka`
    /// 并静默执行，会话当场结束、后续按键全部无声（用户实测「长按只有
    /// 第一个字母有音效」）。
    #[test]
    fn fuzzy_layer_is_off_by_default() {
        let registry: Vec<(&str, &str)> = vec![("capslock", "ka"), ("capslock", "cw")];
        let opts = FuzzyOptions::default();
        assert!(!opts.enabled, "默认必须关闭");
        assert_eq!(
            decide(&registry, "capslock", "aa", opts),
            FuzzyDecision::Silent,
            "默认配置下 aa 绝不能匹配到 ka"
        );
    }

    /// 显式打开后行为保持原样（开关不是把功能删掉，而是默认不启用）。
    #[test]
    fn enabling_fuzzy_restores_previous_behaviour() {
        let registry: Vec<(&str, &str)> = vec![("capslock", "ka")];
        let opts = FuzzyOptions {
            enabled: true,
            ..FuzzyOptions::default()
        };
        assert_eq!(
            decide(&registry, "capslock", "aa", opts),
            FuzzyDecision::Execute("ka".to_string()),
            "显式开启后 aa 仍按编辑距离匹配 ka"
        );
    }
}
