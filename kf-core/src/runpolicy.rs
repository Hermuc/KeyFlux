//! `ActivateOrRun` 的决策逻辑。
//!
//! # 为什么单独抽出来
//!
//! AHK 的 `ActivateOrRun`（`type1_activate_or_run.ahk:16-75`）有 5 层分支，
//! 其中最容易出错的是「进程在但窗口没出现」这一支：**绝不能重启新实例**。
//! 微信 / QQ 关闭主窗口后驻留托盘，直接 Run 会弹「登录新账号」——用户体感是
//! 「点一下变成两个程序」。
//!
//! 这段判断纯靠状态，不需要 Win32，所以抽成纯逻辑逐条测。
//!
//! # AHK 原始流程（逐行对应）
//!
//! ```text
//! 1. target/args 含 {selected} → 先替换选中文本，取不到就返回      (:18-22)
//! 2. winTitle 非空 且 activateWindow(winTitle) 成功 → 返回         (:25-27)
//! 3. winTitle 非空：
//!    a. 能推出进程名 且 进程存在：
//!       - 按进程名再匹配一次窗口，成功 → 返回                      (:40-41)
//!       - WinWait(winTitle, 0.3s) 出现 → 激活并返回                 (:45-48)
//!       - 托盘导航唤起，成功 → 返回                                 (:54-55)
//!       - WinWait(进程名, 2s) 出现 → 激活并返回                     (:59-62)
//!       - 都失败 → Tip「程序在后台运行」，**不重启**                (:64-65)
//! 4. target 为空 → 返回                                            (:70-72)
//! 5. 运行程序                                                      (:74)
//! ```

/// 执行 `ActivateOrRun` 需要的环境查询（由平台层提供）。
pub trait RunEnv {
    /// 按窗口条件找窗口并激活。返回是否成功。
    ///
    /// `include_hidden == false` 时只看可见窗口（AHK 的默认行为）；
    /// `true` 时**包括隐藏窗口**，并在命中后先 `ShowWindow(SW_SHOW)` 再激活。
    ///
    /// # 对应 AHK `WindowUtils.ahk:58-66`
    /// ```ahk
    /// hwnds := FindWindows(winTitle, ...)          ; 可见窗口
    /// if ((!hwnds.Length) && isHide) {
    ///   hwnds := FindHiddenWindows(winTitle)       ; 隐藏窗口
    ///   if hwnds.Length {
    ///     WinShow(hwnds.Get(1))                    ; 先显示
    ///     WinActivate(hwnds.Get(1))                ; 再激活
    ///     return true
    ///   }
    /// }
    /// ```
    fn activate_by_match_hidden(&mut self, m: &crate::WinMatch, include_hidden: bool) -> bool;

    /// 按窗口条件找窗口并激活（只看可见窗口）。
    ///
    /// 等价于 `activate_by_match_hidden(m, false)`。保留是为了让
    /// 不关心隐藏窗口的调用点与测试不用改。
    fn activate_by_match(&mut self, m: &crate::WinMatch) -> bool {
        self.activate_by_match_hidden(m, false)
    }
    /// 按进程名找窗口并激活。
    fn activate_by_process(&mut self, process: &str) -> bool;
    /// 从 target 推出进程名（如 `shortcuts/微信.lnk` → `Weixin.exe`）。
    fn infer_process_name(&self, target: &str) -> Option<String>;
    /// 进程是否在运行。
    fn process_exists(&self, process: &str) -> bool;
    /// 短暂等待窗口出现（毫秒），返回是否出现。
    fn wait_window(&mut self, m: &crate::WinMatch, ms: u64) -> bool;
    /// 托盘导航唤起，返回是否成功。
    fn restore_from_tray(&mut self, process: &str, m: &crate::WinMatch) -> bool;
    /// 把焦点让给桌面壳窗口（AHK `ActivateDesktop`，`WindowUtils.ahk:34-44`）。
    ///
    /// # 为什么需要
    ///
    /// 从**管理员权限**的引擎进程 ShellExecute 一个普通程序时，
    /// 新程序可能因为前台锁（foreground lock）拿不到焦点 ——
    /// 用户按完热键要手动点任务栏。
    ///
    /// AHK 的做法（`Programs.ahk:134-135` 注释「用于解决打开的程序无法
    /// 获取焦点的问题」）：先把焦点让给 `ForegroundStaging` 窗口，
    /// 新程序启动时就有「一个空位」可占。
    ///
    /// # 🔴 找不到时必须静默跳过
    ///
    /// `ForegroundStaging` 不是所有系统版本都有（本机实测有 2 个）。
    /// AHK 也是 `if WinExist(...)` 才动 —— 找不到就不做，不报错。
    /// 报错会让「让出焦点失败」变成一个用户可见的故障，
    /// 而它的后果只是「新程序可能不获焦点」，比动作整体失败轻得多。
    fn yield_focus(&mut self);

    /// 运行程序。
    ///
    /// # 参数来源（T1-01）
    ///
    /// | 参数 | AHK |
    /// |---|---|
    /// | `workdir` | `RunPrograms(..., workingDir, ...)`；`None` = 引擎自己的 cwd（`A_WorkingDir`） |
    /// | `run_as_admin` | `Run("*RunAs " target)` ⇒ `ShellExecuteW` verb = `runas` |
    /// | `hidden` | `runInBackground` ⇒ `nShowCmd = SW_HIDE`（T1-07） |
    ///
    /// # 🔴 三个参数必须一起传
    ///
    /// AHK 的 `RunPrograms` 一次接收全部五个参数（`Programs.ahk:142`），
    /// 分三次传递会让「工作目录给了但提权丢了」这类组合错误无法在类型上排除。
    fn run(
        &mut self,
        target: &str,
        args: Option<&str>,
        workdir: Option<&str>,
        run_as_admin: bool,
        hidden: bool,
    ) -> Result<(), String>;
    /// 提示用户「程序在后台运行」。
    fn tip(&mut self, msg: &str);
}

/// 决策结果（便于测试断言，不必真的执行）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunDecision {
    /// 已激活现有窗口
    ActivatedByTitle,
    /// 按进程名激活
    ActivatedByProcess,
    /// 等待窗口出现后激活
    ActivatedAfterWait,
    /// 托盘导航唤起成功
    RestoredFromTray,
    /// 进程在后台但唤不出窗口 —— **不重启**，只提示
    ToldUserBackground,
    /// 真的运行了程序
    Ran,
    /// 无事可做（target 为空等）
    Noop,
}

/// `ActivateOrRun` 的输入参数。
///
/// # 为什么打包成结构体
///
/// AHK 的 `ActivateOrRun` 是 7 参函数（`type1_activate_or_run.ahk:16`）。
/// 逐个平铺到 Rust 函数签名上会触发 clippy 的 `too_many_arguments`（9/7），
/// 而且**调用点全是位置参数**，把 `working_dir` 与 `run_as_admin` 写反了
/// 编译器也不会报错（都是 `Option<&str>` / `bool` 混不了的先不说，
/// 但 `run_in_background` 与 `run_as_admin` 都是 `bool`，写反完全静默）。
///
/// 打包之后调用点写字段名，写反了编译器直接报。
pub struct ActivateOrRunArgs<'a> {
    /// 窗口匹配条件。为空表示配置里没写窗口条件。
    pub win_match: &'a crate::WinMatch,
    /// 目标程序/路径。
    pub target: &'a str,
    /// 命令行参数。
    pub args: Option<&'a str>,
    /// 「程序在后台运行」的提示文案。
    pub background_hint: &'a str,
    /// 是否后台运行（`runInBackground`）。决定让不让焦点、隐藏不隐藏窗口。
    pub run_in_background: bool,
    /// 是否检测隐藏窗口（`detectHiddenWindow`）。
    pub detect_hidden_window: bool,
    /// 工作目录（`workingDir`）。`None` = 引擎自己的 cwd。
    pub working_dir: Option<&'a str>,
    /// 是否以管理员身份启动（`runAsAdmin`）。
    pub run_as_admin: bool,
}

/// 执行 `ActivateOrRun` 的完整决策流程。
pub fn activate_or_run<E: RunEnv>(
    env: &mut E,
    a: ActivateOrRunArgs<'_>,
) -> Result<RunDecision, String> {
    let ActivateOrRunArgs {
        win_match,
        target,
        args,
        background_hint,
        run_in_background,
        detect_hidden_window,
        working_dir,
        run_as_admin,
    } = a;
    // 1. 有窗口条件：先按条件激活（只看可见窗口）
    if !win_match.is_empty() && env.activate_by_match(win_match) {
        return Ok(RunDecision::ActivatedByTitle);
    }

    // 1b. 🔴 HK-17：可见窗口没找到，且配置要求检测隐藏窗口 ⇒ 再找一次。
    //
    // 对应 AHK `WindowUtils.ahk:59-66`：`if ((!hwnds.Length) && isHide)`。
    //
    // # 顺序不能提前
    //
    // AHK 是**先找可见、失败才找隐藏**，不是「一起找」。
    // 一起找会让「同名的隐藏窗口」抢在可见窗口前面 —— 用户按热键
    // 期望激活眼前那个窗口，结果激活了一个后台隐藏的旧实例。
    //
    // # 命中后要先 Show 再激活
    //
    // 隐藏窗口直接 `SetForegroundWindow` 不会显示出来。
    // AHK 是 `WinShow` + `WinActivate` 两步，`activate_by_match_hidden`
    // 的实现里也是这两步。
    if !win_match.is_empty()
        && detect_hidden_window
        && env.activate_by_match_hidden(win_match, true)
    {
        return Ok(RunDecision::ActivatedByTitle);
    }

    // 2. 有窗口条件但没激活成功：检查进程是否还在（托盘驻留）
    if !win_match.is_empty() {
        if let Some(proc) = env.infer_process_name(target) {
            if env.process_exists(&proc) {
                // 2a. 标题常与真实窗口标题不一致（微信主窗标题是用户昵称），
                //     按进程名再匹配一次。
                if env.activate_by_process(&proc) {
                    return Ok(RunDecision::ActivatedByProcess);
                }
                // 2b. 短暂等待（启动中）
                if env.wait_window(win_match, 300) {
                    return Ok(RunDecision::ActivatedAfterWait);
                }
                // 2c. 托盘导航唤起
                if env.restore_from_tray(&proc, win_match) {
                    return Ok(RunDecision::RestoredFromTray);
                }
                // 2d. 按进程名最后等一次
                if env.wait_window(win_match, 2000) {
                    return Ok(RunDecision::ActivatedAfterWait);
                }
                // 2e. 🔴 全部失败：**绝不重启**，只提示
                env.tip(background_hint);
                return Ok(RunDecision::ToldUserBackground);
            }
        }
    }

    // 3. 程序没在运行（或没有窗口条件）：运行
    if target.is_empty() {
        return Ok(RunDecision::Noop);
    }
    // 🔴 HK-15：非后台运行时先让出焦点。
    //
    // 对应 AHK `Programs.ahk:146-148`：
    // ```ahk
    // if !runInBackground {
    //   ActivateDesktop()
    // }
    // ```
    //
    // 后台运行**不**让出焦点 —— 用户要的是「在后台悄悄起来」，
    // 让焦点反而会把他正在用的窗口切走。
    if !run_in_background {
        env.yield_focus();
    }
    // T1-07：后台运行时隐藏窗口（AHK `Programs.ahk:164,168` 的 `"Hide"` / `0`）。
    env.run(target, args, working_dir, run_as_admin, run_in_background)?;
    Ok(RunDecision::Ran)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WinMatch;

    /// 可编排的测试环境。
    #[derive(Default)]
    struct FakeEnv {
        title_ok: bool,
        process_name: Option<String>,
        process_alive: bool,
        by_process_ok: bool,
        wait_ok: bool,
        tray_ok: bool,
        ran: Vec<(String, Option<String>)>,
        tips: Vec<String>,
        /// 隐藏窗口查找是否命中（HK-17）。
        hidden_ok: bool,
        /// 最近一次 `run` 的（工作目录, 提权, 隐藏）—— T1-01/T1-07 的断言依据。
        last_run_flags: Option<(Option<String>, bool, bool)>,
        /// 被调用过几次 `yield_focus`（HK-15 的断言依据）。
        yielded: usize,
    }

    impl RunEnv for FakeEnv {
        fn activate_by_match_hidden(&mut self, _m: &WinMatch, include_hidden: bool) -> bool {
            if include_hidden {
                // 隐藏窗口查找：由 `hidden_ok` 单独控制，便于测「只有隐藏窗口时才命中」。
                self.hidden_ok
            } else {
                self.title_ok
            }
        }
        fn activate_by_process(&mut self, _p: &str) -> bool {
            self.by_process_ok
        }
        fn infer_process_name(&self, _t: &str) -> Option<String> {
            self.process_name.clone()
        }
        fn process_exists(&self, _p: &str) -> bool {
            self.process_alive
        }
        fn wait_window(&mut self, _m: &WinMatch, _ms: u64) -> bool {
            self.wait_ok
        }
        fn restore_from_tray(&mut self, _p: &str, _m: &WinMatch) -> bool {
            self.tray_ok
        }
        fn yield_focus(&mut self) {
            self.yielded += 1;
        }
        fn run(
            &mut self,
            t: &str,
            a: Option<&str>,
            workdir: Option<&str>,
            admin: bool,
            hidden: bool,
        ) -> Result<(), String> {
            // 记下后三个参数，供 T1-01/T1-07 的测试断言。
            self.ran.push((t.to_string(), a.map(|s| s.to_string())));
            self.last_run_flags = Some((workdir.map(|s| s.to_string()), admin, hidden));
            Ok(())
        }
        fn tip(&mut self, m: &str) {
            self.tips.push(m.to_string());
        }
    }

    /// 🔴 HK-15：非后台运行要先让出焦点，后台运行不让。
    ///
    /// # 对应 AHK `Programs.ahk:146-148`
    /// ```ahk
    /// if !runInBackground {
    ///   ActivateDesktop()
    /// }
    /// ```
    ///
    /// # 两个方向都要测
    ///
    /// 只测「非后台时调用」会漏掉「后台时不该调用」——
    /// 而后者的后果更明显：用户选了后台启动，结果焦点被抢走，
    /// 他正在编辑的文档失去焦点。
    #[test]
    fn foreground_run_yields_focus_before_running() {
        let mut e = FakeEnv::default();
        let r = activate_or_run(
            &mut e,
            ActivateOrRunArgs {
                win_match: &WinMatch::default(),
                target: "calc.exe",
                args: None,
                background_hint: "bg",
                run_in_background: false,    // 非后台
                detect_hidden_window: false, // 不找隐藏窗口
                working_dir: None,           // 工作目录用引擎 cwd
                run_as_admin: false,         // 不提权
            },
        )
        .unwrap();
        assert_eq!(r, RunDecision::Ran);
        assert_eq!(e.yielded, 1, "非后台运行必须让出焦点一次");
        assert_eq!(e.ran.len(), 1, "程序照常启动");
    }

    /// 后台运行**不**让出焦点。
    #[test]
    fn background_run_does_not_yield_focus() {
        let mut e = FakeEnv::default();
        let r = activate_or_run(
            &mut e,
            ActivateOrRunArgs {
                win_match: &WinMatch::default(),
                target: "calc.exe",
                args: None,
                background_hint: "bg",
                run_in_background: true,     // 后台
                detect_hidden_window: false, // 不找隐藏窗口
                working_dir: None,           // 工作目录用引擎 cwd
                run_as_admin: false,         // 不提权
            },
        )
        .unwrap();
        assert_eq!(r, RunDecision::Ran);
        assert_eq!(e.yielded, 0, "后台运行不该抢焦点");
        assert_eq!(e.ran.len(), 1);
    }

    /// 走「激活已有窗口」路径时**不**让出焦点。
    ///
    /// 这条守的是「让焦点只发生在真的要 Run 之前」。
    /// 如果放在函数开头，那么「窗口已存在、只需激活」的场景也会让焦点，
    /// 而那条路径根本没有新程序要启动 —— 让焦点纯属多余，还会闪一下。
    #[test]
    fn activation_path_does_not_yield_focus() {
        let mut e = FakeEnv {
            title_ok: true,
            ..Default::default()
        };
        let r = activate_or_run(
            &mut e,
            ActivateOrRunArgs {
                win_match: &m_title(),
                target: "notepad.exe",
                args: None,
                background_hint: "bg",
                run_in_background: false,
                detect_hidden_window: false,
                working_dir: None,
                run_as_admin: false,
            },
        )
        .unwrap();
        assert_eq!(r, RunDecision::ActivatedByTitle);
        assert_eq!(e.yielded, 0, "只激活不运行，不该让焦点");
        assert!(e.ran.is_empty(), "不该 Run");
    }

    /// 🔴 T1-01：工作目录与提权要透传到 `run`。
    ///
    /// # 对应 AHK `type1_activate_or_run.ahk:73-74`
    /// ```ahk
    /// workingDir := workingDir ? workingDir : A_WorkingDir
    /// RunPrograms(target, args, workingDir, admin, runInBackground)
    /// ```
    #[test]
    fn workdir_and_admin_reach_run() {
        let mut e = FakeEnv::default();
        let r = activate_or_run(
            &mut e,
            ActivateOrRunArgs {
                win_match: &WinMatch::default(),
                target: "tool.exe",
                args: None,
                background_hint: "bg",
                run_in_background: false,
                detect_hidden_window: false,
                working_dir: Some("D:\\tools"),
                run_as_admin: true, // 提权
            },
        )
        .unwrap();
        assert_eq!(r, RunDecision::Ran);
        let (wd, admin, hidden) = e.last_run_flags.clone().expect("run 应被调用");
        assert_eq!(wd.as_deref(), Some("D:\\tools"), "工作目录必须透传");
        assert!(admin, "提权标志必须透传");
        assert!(!hidden, "非后台运行不隐藏窗口");
    }

    /// 🔴 T1-07：后台运行时 `hidden = true`（AHK `SW_HIDE`）。
    ///
    /// # 对应 AHK `Programs.ahk:164,168`
    /// ```ahk
    /// runAsAdmin(..., runInBackground ? "Hide" : "")
    /// ShellRun(..., runInBackground ? 0 : unset)   ; 0 = SW_HIDE
    /// ```
    ///
    /// 这条与 T1-01 分开测：`run_in_background` 在两个地方起作用 ——
    /// ① 决定要不要让出焦点（HK-15）② 决定启动时隐藏窗口（T1-07）。
    /// 只测前者会让后者的回归无人发现。
    #[test]
    fn background_run_hides_window() {
        let mut e = FakeEnv::default();
        activate_or_run(
            &mut e,
            ActivateOrRunArgs {
                win_match: &WinMatch::default(),
                target: "tool.exe",
                args: None,
                background_hint: "bg",
                run_in_background: true, // 后台
                detect_hidden_window: false,
                working_dir: None,
                run_as_admin: false,
            },
        )
        .unwrap();
        let (wd, admin, hidden) = e.last_run_flags.clone().expect("run 应被调用");
        assert!(hidden, "后台运行必须隐藏窗口（SW_HIDE）");
        assert_eq!(wd, None, "没给工作目录就该是 None");
        assert!(!admin);
    }

    /// 🔴 HK-17：可见窗口找不到时，若配置要求检测隐藏窗口，再找一次。
    ///
    /// # 对应 AHK `WindowUtils.ahk:59-66`
    /// ```ahk
    /// if ((!hwnds.Length) && isHide) {
    ///   hwnds := FindHiddenWindows(winTitle)
    ///   if hwnds.Length { WinShow(...); WinActivate(...); return true }
    /// }
    /// ```
    #[test]
    fn hidden_window_retry_when_configured() {
        let mut e = FakeEnv {
            title_ok: false, // 可见窗口找不到
            hidden_ok: true, // 隐藏窗口找得到
            ..Default::default()
        };
        let r = activate_or_run(
            &mut e,
            ActivateOrRunArgs {
                win_match: &m_title(),
                target: "wechat.exe",
                args: None,
                background_hint: "bg",
                run_in_background: false,
                detect_hidden_window: true, // detect_hidden_window = true
                working_dir: None,
                run_as_admin: false,
            },
        )
        .unwrap();
        assert_eq!(r, RunDecision::ActivatedByTitle, "应该靠隐藏窗口激活成功");
        assert!(e.ran.is_empty(), "激活成功就不该 Run");
    }

    /// 🔴 配置没开 `detectHiddenWindow` 时**不**去找隐藏窗口。
    ///
    /// 这条守的是「不越权」：用户没开这个选项，就不该去翻隐藏窗口。
    /// 翻了会带来误激活（某个后台辅助窗被当成目标）。
    #[test]
    fn hidden_window_not_searched_when_not_configured() {
        let mut e = FakeEnv {
            title_ok: false,
            hidden_ok: true, // 即使找得到也不该去找
            // 🔴 `process_name` 必须给：`infer_process_name` 返回 `None` 时
            //    整个「进程存活」分支会被跳过，直接走到 `run` ——
            //    那样就测不到「进程在但唤不出」这条路径了。
            process_name: Some("wechat.exe".to_string()),
            process_alive: true,
            ..Default::default()
        };
        let r = activate_or_run(
            &mut e,
            ActivateOrRunArgs {
                win_match: &m_title(),
                target: "wechat.exe",
                args: None,
                background_hint: "bg",
                run_in_background: false,
                detect_hidden_window: false, // detect_hidden_window = false
                working_dir: None,
                run_as_admin: false,
            },
        )
        .unwrap();
        // 走到「进程在但唤不出」分支
        assert_eq!(r, RunDecision::ToldUserBackground);
        assert!(e.ran.is_empty());
    }

    /// 可见窗口能找到时**不**去翻隐藏窗口（顺序不可颠倒）。
    ///
    /// AHK 是「先可见、失败才隐藏」，不是「一起找」。
    /// 一起找会让同名的隐藏窗口抢在可见窗口前面 ——
    /// 用户按热键期望激活眼前那个，结果激活了后台隐藏的旧实例。
    #[test]
    fn visible_window_wins_over_hidden() {
        let mut e = FakeEnv {
            title_ok: true, // 可见窗口找得到
            hidden_ok: true,
            ..Default::default()
        };
        let r = activate_or_run(
            &mut e,
            ActivateOrRunArgs {
                win_match: &m_title(),
                target: "wechat.exe",
                args: None,
                background_hint: "bg",
                run_in_background: false,
                detect_hidden_window: true, // 即使开了隐藏窗口检测
                working_dir: None,
                run_as_admin: false,
            },
        )
        .unwrap();
        assert_eq!(r, RunDecision::ActivatedByTitle);
        // 关键：一次激活成功即返回，不会再走隐藏分支
        assert!(e.ran.is_empty());
    }

    fn m_title() -> WinMatch {
        WinMatch::parse("ahk_exe notepad.exe")
    }

    #[test]
    fn activates_by_title_when_found() {
        let mut e = FakeEnv {
            title_ok: true,
            ..Default::default()
        };
        let d = activate_or_run(
            &mut e,
            ActivateOrRunArgs {
                win_match: &m_title(),
                target: "notepad.exe",
                args: None,
                background_hint: "bg",
                run_in_background: false,
                detect_hidden_window: false,
                working_dir: None,
                run_as_admin: false,
            },
        )
        .unwrap();
        assert_eq!(d, RunDecision::ActivatedByTitle);
        assert!(e.ran.is_empty(), "激活成功就不该 Run");
    }

    #[test]
    fn runs_when_no_window_condition() {
        let mut e = FakeEnv::default();
        let d = activate_or_run(
            &mut e,
            ActivateOrRunArgs {
                win_match: &WinMatch::default(),
                target: "calc.exe",
                args: None,
                background_hint: "bg",
                run_in_background: false,
                detect_hidden_window: false,
                working_dir: None,
                run_as_admin: false,
            },
        )
        .unwrap();
        assert_eq!(d, RunDecision::Ran);
        assert_eq!(e.ran, vec![("calc.exe".to_string(), None)]);
    }

    #[test]
    fn never_restarts_when_process_alive_but_unreachable() {
        // 🔴 最重要的一条：微信/QQ 驻留托盘时，所有唤起手段都失败也**不能重启**。
        //    否则用户会看到第二个实例 / 弹出「登录新账号」。
        let mut e = FakeEnv {
            process_name: Some("Weixin.exe".into()),
            process_alive: true,
            title_ok: false,
            by_process_ok: false,
            wait_ok: false,
            tray_ok: false,
            ..Default::default()
        };
        let d = activate_or_run(
            &mut e,
            ActivateOrRunArgs {
                win_match: &m_title(),
                target: "shortcuts/微信.lnk",
                args: None,
                background_hint: "程序在后台",
                run_in_background: false,
                detect_hidden_window: false, // 不找隐藏窗口 ⇒ 才会走到「提示后台运行」
                working_dir: None,
                run_as_admin: false,
            },
        )
        .unwrap();
        assert_eq!(d, RunDecision::ToldUserBackground);
        assert!(e.ran.is_empty(), "绝不能 Run");
        assert_eq!(e.tips, vec!["程序在后台".to_string()]);
    }

    #[test]
    fn activates_by_process_when_title_mismatch() {
        // 微信主窗标题是用户昵称，配置里的 winTitle 匹配不上 → 按进程名兜底
        let mut e = FakeEnv {
            process_name: Some("Weixin.exe".into()),
            process_alive: true,
            title_ok: false,
            by_process_ok: true,
            ..Default::default()
        };
        let d = activate_or_run(
            &mut e,
            ActivateOrRunArgs {
                win_match: &m_title(),
                target: "x.exe",
                args: None,
                background_hint: "bg",
                run_in_background: false,
                detect_hidden_window: false,
                working_dir: None,
                run_as_admin: false,
            },
        )
        .unwrap();
        assert_eq!(d, RunDecision::ActivatedByProcess);
        assert!(e.ran.is_empty());
    }

    #[test]
    fn falls_back_through_wait_then_tray() {
        let mut e = FakeEnv {
            process_name: Some("a.exe".into()),
            process_alive: true,
            title_ok: false,
            by_process_ok: false,
            wait_ok: false,
            tray_ok: true,
            ..Default::default()
        };
        let d = activate_or_run(
            &mut e,
            ActivateOrRunArgs {
                win_match: &m_title(),
                target: "a.exe",
                args: None,
                background_hint: "bg",
                run_in_background: false,
                detect_hidden_window: false,
                working_dir: None,
                run_as_admin: false,
            },
        )
        .unwrap();
        assert_eq!(d, RunDecision::RestoredFromTray);
    }

    #[test]
    fn runs_when_process_not_alive() {
        let mut e = FakeEnv {
            process_name: Some("a.exe".into()),
            process_alive: false,
            title_ok: false,
            ..Default::default()
        };
        let d = activate_or_run(
            &mut e,
            ActivateOrRunArgs {
                win_match: &m_title(),
                target: "a.exe",
                args: Some("-x"),
                background_hint: "bg",
                run_in_background: false,
                detect_hidden_window: false,
                working_dir: None,
                run_as_admin: false,
            },
        )
        .unwrap();
        assert_eq!(d, RunDecision::Ran, "进程不在就正常启动");
        assert_eq!(e.ran, vec![("a.exe".to_string(), Some("-x".to_string()))]);
    }

    #[test]
    fn empty_target_is_noop() {
        let mut e = FakeEnv::default();
        let d = activate_or_run(
            &mut e,
            ActivateOrRunArgs {
                win_match: &WinMatch::default(),
                target: "",
                args: None,
                background_hint: "bg",
                run_in_background: false,
                detect_hidden_window: false,
                working_dir: None,
                run_as_admin: false,
            },
        )
        .unwrap();
        assert_eq!(d, RunDecision::Noop);
        assert!(e.ran.is_empty());
    }

    #[test]
    fn cannot_infer_process_means_run() {
        // 推不出进程名（如 shell:downloads 这类协议）→ 直接 Run
        let mut e = FakeEnv {
            process_name: None,
            title_ok: false,
            ..Default::default()
        };
        let d = activate_or_run(
            &mut e,
            ActivateOrRunArgs {
                win_match: &m_title(),
                target: "shell:downloads",
                args: None,
                background_hint: "bg",
                run_in_background: false,
                detect_hidden_window: false,
                working_dir: None,
                run_as_admin: false,
            },
        )
        .unwrap();
        assert_eq!(d, RunDecision::Ran);
    }
}
