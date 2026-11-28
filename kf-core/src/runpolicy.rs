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
    fn activate_by_match(&mut self, m: &crate::WinMatch) -> bool;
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
    /// 运行程序。
    fn run(&mut self, target: &str, args: Option<&str>) -> Result<(), String>;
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

/// 执行 `ActivateOrRun` 的完整决策流程。
///
/// `win_match` 为空表示配置里没写窗口条件。
pub fn activate_or_run<E: RunEnv>(
    env: &mut E,
    win_match: &crate::WinMatch,
    target: &str,
    args: Option<&str>,
    background_hint: &str,
) -> Result<RunDecision, String> {
    // 1. 有窗口条件：先按条件激活
    if !win_match.is_empty() && env.activate_by_match(win_match) {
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
    env.run(target, args)?;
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
    }

    impl RunEnv for FakeEnv {
        fn activate_by_match(&mut self, _m: &WinMatch) -> bool {
            self.title_ok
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
        fn run(&mut self, t: &str, a: Option<&str>) -> Result<(), String> {
            self.ran.push((t.to_string(), a.map(|s| s.to_string())));
            Ok(())
        }
        fn tip(&mut self, m: &str) {
            self.tips.push(m.to_string());
        }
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
        let d = activate_or_run(&mut e, &m_title(), "notepad.exe", None, "bg").unwrap();
        assert_eq!(d, RunDecision::ActivatedByTitle);
        assert!(e.ran.is_empty(), "激活成功就不该 Run");
    }

    #[test]
    fn runs_when_no_window_condition() {
        let mut e = FakeEnv::default();
        let d = activate_or_run(&mut e, &WinMatch::default(), "calc.exe", None, "bg").unwrap();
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
        let d =
            activate_or_run(&mut e, &m_title(), "shortcuts/微信.lnk", None, "程序在后台").unwrap();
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
        let d = activate_or_run(&mut e, &m_title(), "x.exe", None, "bg").unwrap();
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
        let d = activate_or_run(&mut e, &m_title(), "a.exe", None, "bg").unwrap();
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
        let d = activate_or_run(&mut e, &m_title(), "a.exe", Some("-x"), "bg").unwrap();
        assert_eq!(d, RunDecision::Ran, "进程不在就正常启动");
        assert_eq!(e.ran, vec![("a.exe".to_string(), Some("-x".to_string()))]);
    }

    #[test]
    fn empty_target_is_noop() {
        let mut e = FakeEnv::default();
        let d = activate_or_run(&mut e, &WinMatch::default(), "", None, "bg").unwrap();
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
        let d = activate_or_run(&mut e, &m_title(), "shell:downloads", None, "bg").unwrap();
        assert_eq!(d, RunDecision::Ran);
    }
}
