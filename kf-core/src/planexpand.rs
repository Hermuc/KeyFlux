//! 动作计划的模板展开：把 `ActionPlan` 里的 `{selected}` 等占位符换成真实值。
//!
//! # 为什么单独一个模块
//!
//! `ActionPlan::from_legacy` 做的是「配置 → 意图」，那时**还没有选中内容**
//! （选中内容是运行时才拿到的）。所以展开必须分两步：
//!
//! ```text
//! 配置 ──from_legacy──> ActionPlan（含未展开的 {selected}）
//!                           │
//!                   用户按快捷键，取选中内容
//!                           │
//!                           v
//!                       expand()  ← 本模块
//!                           │
//!                           v
//!                    可执行的 ActionPlan
//! ```
//!
//! 这样做的额外好处：`from_legacy` 保持纯函数，不依赖运行时状态。
//!
//! # 哪些字段需要展开
//!
//! | 变体 | 字段 | 理由 |
//! |---|---|---|
//! | `ActivateOrRun` | `target`, `args` | `code.exe {selected}` |
//! | `SendKeys` | `keys` | `{text}{selected}` |
//! | `RemapKey` | `target` | 极少用，但语法上允许 |
//!
//! 其余变体（`SystemAction`/`WindowAction`/`MouseAction`/`TextFeature`/
//! `BuiltinCode`/`Keyflux`）的参数是**枚举或固定值**，不含模板。
//!
//! # 与 AHK 的差异
//!
//! AHK 的 `SelectionContext.Normalize()`（`:43-45`）做纯字符串替换，
//! 未定义变量替换成空串。这里**返回错误** —— 见 `execctx` 模块文档的理由。

use crate::actionplan::ActionPlan;
use crate::execctx::{ExecContext, ExpandError};

/// 展开失败。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpandPlanError {
    /// 模板里有未定义的变量。
    Expand(ExpandError),
}

impl std::fmt::Display for ExpandPlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Expand(e) => write!(f, "{e:?}"),
        }
    }
}

impl std::error::Error for ExpandPlanError {}

/// 展开 `plan` 里的所有占位符。
///
/// # 参数
///
/// - `plan`：`from_legacy` 的产物，可能含 `{selected}` 等
/// - `ctx`：运行时变量表（至少要有 `selected`）
///
/// # 错误
///
/// 模板引用了未定义变量时返回 `Err`，**不静默替换成空串**。
/// 理由见 `execctx` 模块文档：静默替换会让用户看到「动作执行了但结果不对」，
/// 且无从排查。
///
/// # 为什么 `quote_if_space` 在这里而不是 `execctx`
///
/// 加引号是**命令行语义**（路径含空格要包起来），不是变量替换语义。
/// `SendKeys` 的按键序列不能加引号（`{text}C:\Program Files` 加引号会发出
/// 真的引号字符），所以只有 `ActivateOrRun` 的 `target`/`args` 走这条路径。
pub fn expand_plan(plan: &ActionPlan, ctx: &ExecContext) -> Result<ActionPlan, ExpandPlanError> {
    use ExpandPlanError::Expand;

    match plan {
        ActionPlan::ActivateOrRun {
            target,
            args,
            win_match,
            run_in_background,
            detect_hidden_window,
            working_dir,
            run_as_admin,
        } => {
            // 🔴 HK-08：先按 AHK `Functions.ahk:214-224` 的两级语义决定要不要 URL 编码。
            //
            // ① 短路：模板以 `https://` 开头**且**选中的内容本身就是 http 链接
            //    ⇒ 直接把链接当 target/args，**不编码**（跳转到该链接）。
            // ② 否则：模板含 `://` ⇒ 对选中内容做 URL 编码。
            //
            // 🔴 顺序不可调换。先编码的话，选中的链接会变成
            //    `https%3A%2F%2F...`，跳转必然失败。
            let selected = match ctx.get("selected") {
                Some(crate::execctx::Value::Text(t)) => t.as_str(),
                _ => "",
            };
            let args_str = args.as_deref().unwrap_or("");
            let encode = crate::uriencode::template_wants_url_encoding(target, args_str);
            let jump = crate::uriencode::should_jump_to_selected_url(target, args_str, selected);

            // 展开时按需编码。`jump` 优先于 `encode`（短路分支不编码）。
            let expand_one = |tpl: &str| -> Result<String, ExpandPlanError> {
                if encode && !jump {
                    ctx.expand_for_url(tpl).map_err(Expand)
                } else {
                    ctx.expand(tpl).map_err(Expand)
                }
            };

            // 🔴 target 展开后加引号：`code.exe {selected}` 选中带空格路径时，
            //    不加引号会被拆成两个参数（`Handlers.ahk:92-98` 的 QuoteIfSpace）。
            let t = crate::execctx::quote_if_space(&expand_one(target)?);
            let a = match args {
                Some(s) => Some(expand_one(s)?),
                None => None,
            };
            Ok(ActionPlan::ActivateOrRun {
                target: t,
                args: drop_if_empty_arg(a),
                win_match: win_match.clone(),
                // 展开不改变这些标志，原样透传。
                run_in_background: *run_in_background,
                detect_hidden_window: *detect_hidden_window,
                working_dir: working_dir.clone(),
                run_as_admin: *run_as_admin,
            })
        }
        ActionPlan::SendKeys { keys } => {
            // 🔴 按键序列**不加引号** —— 引号会被当成要发送的字符
            Ok(ActionPlan::SendKeys {
                keys: ctx.expand(keys).map_err(Expand)?,
            })
        }
        ActionPlan::RemapKey { target } => Ok(ActionPlan::RemapKey {
            target: ctx.expand(target).map_err(Expand)?,
        }),
        // 其余变体不含模板，原样返回
        other => Ok(other.clone()),
    }
}

/// 展开后只剩一个空引号参数时，丢掉整个参数。
///
/// # 这是实测发现的行为缺陷，不是推测
///
/// 生产用例是 `wt.exe` 的 `args: "-d \"{selected}\""`。用户没选中任何东西时，
/// 展开结果是 `-d ""`。
///
/// **实测**（2026-11-28，本机）：
///
/// ```text
/// Start-Process wt.exe -ArgumentList '-d','""'
/// → 立即退出，exit code 0
/// ```
///
/// 也就是说：用户按下 `CapsLock+W`，**终端不打开，也没有任何提示**。
/// 用户会以为快捷键坏了。
///
/// 而 `wt.exe` 不带 `-d` 时的默认行为是在当前目录打开 —— 那才是用户想要的。
///
/// # 判定口径
///
/// 判定口径（实测确定，不是猜的）：
///
/// 生产用例的 `args` 模板是 `-d "{selected}"`，展开后是 `-d ""`。
/// 所以要处理的是**形如 `<开关> ""` 的参数**，而不是整个 `args` 恰好是 `""`。
///
/// 🔴 我第一版写的就是「整个 args == \"\"」才丢，测试立刻失败：
///    实际值是 `-d ""`，判不出来。
///
/// # 为什么只处理「开关 + 空引号」这一种形态
///
/// 不通用地解析命令行（那要引号规则、转义规则，且各程序不同）。
/// 只认实测到的这一种：`<不含空格的开关> ""`。
///
/// - `--title=""` 不匹配（`=` 后跟引号，不是空格分隔），保持原样
/// - `-d "a b"` 不匹配（引号内非空），保持原样
fn drop_if_empty_arg(args: Option<String>) -> Option<String> {
    let Some(a) = args.as_deref() else {
        return args;
    };
    // 整个参数就是空引号对
    if a == "\"\"" || a == "''" {
        return None;
    }
    // 形如 `-d ""`：开关 + 空格 + 空引号对，且只有一段
    if let Some(switch) = a.strip_suffix(" \"\"").or_else(|| a.strip_suffix(" ''")) {
        if !switch.is_empty() && !switch.contains(' ') {
            return None;
        }
    }
    args
}

/// 这个计划里是否含任何占位符（`{name}` 或 `%name%`）。
///
/// # 为什么需要它
///
/// 展开的**前置代价**很高：要动剪贴板取选中内容（快照 → 清空 → Ctrl+C →
/// 等待 → 读回 → 还原）。实测 5MB 往返 266ms，而且会覆盖用户的剪贴板。
///
/// 生产配置里只有一处热键动作带占位符（`keymaps[13].hotkeys.wt[0]`，
/// `args: "-d \"{selected}\""`）。其余几十个动作（发送按键、窗口操作、
/// 鼠标移动）完全不需要剪贴板。
///
/// 所以先扫一遍，没占位符就直接跳过。
///
/// # 判定口径
///
/// 只看**会被展开的字段**（与 [`expand_plan`] 的处理范围一致）。
/// `SystemAction` 之类的枚举参数即使字符串里含 `{`，也不会被展开，
/// 所以不算。
///
/// 🔴 `{text}`（AHK Send 字面量前缀）**也算占位符** —— 它虽然原样透传，
/// 但 `expand_plan` 仍需走一遍才能正确处理 `{{` 转义。更重要的是：
/// 含 `{text}` 的动作多半同时也含 `{selected}`，提前返回反而更省。
pub fn plan_has_placeholder(plan: &ActionPlan) -> bool {
    fn has(s: &str) -> bool {
        s.contains('{') || s.contains('%')
    }
    match plan {
        ActionPlan::ActivateOrRun { target, args, .. } => {
            has(target) || args.as_deref().is_some_and(has)
        }
        ActionPlan::SendKeys { keys } => has(keys),
        ActionPlan::RemapKey { target } => has(target),
        // 其余变体的参数是枚举/固定值，不含模板
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::migrate::WinMatch;
    use crate::execctx::Value;

    fn ctx() -> ExecContext {
        let mut c = ExecContext::new();
        c.set_text("selected", "hello world");
        c
    }

    fn activate(target: &str, args: Option<&str>) -> ActionPlan {
        ActionPlan::ActivateOrRun {
            target: target.to_string(),
            args: args.map(|s| s.to_string()),
            win_match: WinMatch::default(),
            run_in_background: false,
            detect_hidden_window: false,
            working_dir: None,
            run_as_admin: false,
        }
    }

    /// 🔴 HK-08 ①：搜索模板要对选中内容做 URL 编码。
    #[test]
    fn url_template_encodes_selected() {
        let p = activate("https://bing.com/search?q={selected}", None);
        let out = expand_plan(&p, &ctx()).unwrap();
        match out {
            ActionPlan::ActivateOrRun { target, .. } => {
                // `hello world` → `hello%20world`（空格编码后不再含空格，不加引号）
                assert_eq!(target, "https://bing.com/search?q=hello%20world");
            }
            _ => panic!("变体变了"),
        }
    }

    /// 🔴 HK-08 ②：`https://` 短路 —— 选中的就是链接时**不编码**。
    ///
    /// 如果这里编码，链接会变成 `https%3A%2F%2F...`，跳转必然失败。
    #[test]
    fn selected_url_is_not_encoded_when_template_starts_with_https() {
        let mut c = ExecContext::new();
        c.set_text("selected", "https://example.com/a b");
        let p = activate("https://{selected}", None);
        let out = expand_plan(&p, &c).unwrap();
        match out {
            ActionPlan::ActivateOrRun { target, .. } => {
                // 不编码：冒号与斜杠原样保留
                assert!(
                    target.contains("https://example.com"),
                    "选中的链接不该被编码，实际: {target}"
                );
                assert!(!target.contains("%3A"), "不该出现 %3A");
            }
            _ => panic!("变体变了"),
        }
    }

    /// 普通动作（无 `://`）**绝不编码** —— 否则路径里的空格变成 `%20`。
    #[test]
    fn plain_action_does_not_encode() {
        let p = activate("code.exe", Some("{selected}"));
        let out = expand_plan(&p, &ctx()).unwrap();
        match out {
            ActionPlan::ActivateOrRun { args, .. } => {
                assert_eq!(args.as_deref(), Some("hello world"), "普通参数不该编码");
            }
            _ => panic!("变体变了"),
        }
    }

    #[test]
    fn expands_target_and_quotes_when_spaces() {
        let p = activate("{selected}", None);
        let out = expand_plan(&p, &ctx()).unwrap();
        match out {
            ActionPlan::ActivateOrRun { target, .. } => {
                // 含空格 → 加引号
                assert_eq!(target, "\"hello world\"");
            }
            _ => panic!("变体变了"),
        }
    }

    #[test]
    fn expands_target_without_quotes_when_no_spaces() {
        let mut c = ExecContext::new();
        c.set_text("selected", "C:\\a.txt");
        let out = expand_plan(&activate("{selected}", None), &c).unwrap();
        match out {
            ActionPlan::ActivateOrRun { target, .. } => assert_eq!(target, "C:\\a.txt"),
            _ => panic!(),
        }
    }

    #[test]
    fn expands_args() {
        let out = expand_plan(&activate("code.exe", Some("-g {selected}")), &ctx()).unwrap();
        match out {
            ActionPlan::ActivateOrRun { args, .. } => {
                assert_eq!(args.as_deref(), Some("-g hello world"));
            }
            _ => panic!(),
        }
    }

    #[test]
    fn send_keys_are_not_quoted() {
        // 🔴 按键序列加引号会发出真的引号字符
        let p = ActionPlan::SendKeys {
            keys: "{text}{selected}".into(),
        };
        let out = expand_plan(&p, &ctx()).unwrap();
        match out {
            ActionPlan::SendKeys { keys } => assert_eq!(keys, "{text}hello world"),
            _ => panic!(),
        }
    }

    #[test]
    fn remap_key_expands() {
        let p = ActionPlan::RemapKey {
            target: "{selected}".into(),
        };
        let out = expand_plan(&p, &ctx()).unwrap();
        match out {
            ActionPlan::RemapKey { target } => assert_eq!(target, "hello world"),
            _ => panic!(),
        }
    }

    #[test]
    fn unknown_variable_is_an_error() {
        let p = ActionPlan::SendKeys {
            keys: "{nope}".into(),
        };
        assert!(matches!(
            expand_plan(&p, &ctx()),
            Err(ExpandPlanError::Expand(ExpandError::UnknownVariable(_)))
        ));
    }

    #[test]
    fn plans_without_templates_pass_through() {
        // SystemAction / WindowAction / MouseAction 等不含模板，原样返回
        let p = ActionPlan::SystemAction {
            action: crate::sysaction::SystemAction::LockScreen,
        };
        assert_eq!(expand_plan(&p, &ctx()).unwrap(), p);
    }

    #[test]
    fn empty_quoted_arg_is_dropped() {
        // 🔴 实测：wt.exe -d "" 立即退出 code 0，终端根本不打开。
        //    生产用例正是 -d "{selected}"，没选中时必须丢掉整个参数。
        let mut c = ExecContext::new();
        c.set_text("selected", "");
        let out = expand_plan(&activate("wt.exe", Some("-d \"{selected}\"")), &c).unwrap();
        match out {
            ActionPlan::ActivateOrRun { args, .. } => {
                assert_eq!(args, None, "空选中时必须丢掉 -d \"\" 整个参数");
            }
            _ => panic!(),
        }
    }

    #[test]
    fn non_empty_quoted_arg_is_kept() {
        let mut c = ExecContext::new();
        c.set_text("selected", "C:\\dir");
        let out = expand_plan(&activate("wt.exe", Some("-d \"{selected}\"")), &c).unwrap();
        match out {
            ActionPlan::ActivateOrRun { args, .. } => {
                assert_eq!(args.as_deref(), Some("-d \"C:\\dir\""));
            }
            _ => panic!(),
        }
    }

    #[test]
    fn multi_word_prefix_is_not_dropped() {
        // 🔴 放宽「开关不含空格」的判定时这条会变红。
        //    理由：`--foo bar ""` 里的 `""` 可能是某个开关的合法值，
        //    整个参数不该丢。只有**单段开关 + 空引号**才确定是占位符展开的产物。
        assert_eq!(
            drop_if_empty_arg(Some("--foo bar \"\"".into())),
            Some("--foo bar \"\"".into())
        );
    }

    #[test]
    fn other_empty_args_are_not_dropped() {
        // 🔴 --title="" 是合法的（设空标题），不能丢
        let mut c = ExecContext::new();
        c.set_text("selected", "");
        let out = expand_plan(&activate("app.exe", Some("--title=\"{selected}\"")), &c).unwrap();
        match out {
            ActionPlan::ActivateOrRun { args, .. } => {
                assert_eq!(
                    args.as_deref(),
                    Some("--title=\"\""),
                    "不能丢掉含其他内容的参数"
                );
            }
            _ => panic!(),
        }
    }

    #[test]
    fn detects_placeholder_in_target() {
        assert!(plan_has_placeholder(&activate("{selected}", None)));
        assert!(plan_has_placeholder(&activate("%selected%", None)));
    }

    #[test]
    fn detects_placeholder_in_args() {
        // 生产配置的唯一形态：target 无占位符，args 有
        assert!(plan_has_placeholder(&activate(
            "wt.exe",
            Some("-d \"{selected}\"")
        )));
    }

    #[test]
    fn plain_plans_have_no_placeholder() {
        assert!(!plan_has_placeholder(&activate("notepad.exe", None)));
        assert!(!plan_has_placeholder(&ActionPlan::SendKeys {
            keys: "^c".into()
        }));
        assert!(!plan_has_placeholder(&ActionPlan::SystemAction {
            action: crate::sysaction::SystemAction::LockScreen,
        }));
    }

    #[test]
    fn detects_placeholder_in_send_keys() {
        assert!(plan_has_placeholder(&ActionPlan::SendKeys {
            keys: "{text}{selected}".into()
        }));
    }

    #[test]
    fn detects_placeholder_in_remap_key() {
        // 🔴 这条是补的：忽略 RemapKey 的变异最初**存活**过
        assert!(plan_has_placeholder(&ActionPlan::RemapKey {
            target: "{selected}".into()
        }));
        assert!(!plan_has_placeholder(&ActionPlan::RemapKey {
            target: "a".into()
        }));
    }

    #[test]
    fn files_render_into_target() {
        let mut c = ExecContext::new();
        c.set(
            "selected",
            Value::Files(vec!["a.txt".into(), "b.txt".into()]),
        );
        let out = expand_plan(&activate("{selected}", None), &c).unwrap();
        match out {
            ActionPlan::ActivateOrRun { target, .. } => {
                // 多文件换行拼接，含空格？没有 → 不加引号
                assert_eq!(target, "a.txt\nb.txt");
            }
            _ => panic!(),
        }
    }
}
