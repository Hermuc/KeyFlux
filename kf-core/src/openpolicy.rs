//! 「打开某个目标」时的决策：**有窗口就激活，没有才启动**。
//!
//! # 为什么需要这一层
//!
//! 命令框（应用搜索）执行 `SuggestAction::Open` 时，旧实现直接 `ShellExecute`。
//! 对「已经在运行的程序」来说，这等于让系统再开一个实例 —— 用户看到的是
//! 「明明开着，为什么又打开一个」。
//!
//! 正确语义是两级：
//! 1. 目标能推导出可执行文件名，且该进程已在运行 ⇒ 激活它的窗口；
//! 2. 否则才真正启动。
//!
//! # 与 `runpolicy::activate_or_run` 的分工
//!
//! | 维度 | `runpolicy` | `openpolicy`（本模块） |
//! |---|---|---|
//! | 场景 | 配置动作（TypeID 1），带 `winTitle` 条件 | 命令框里「打开」一个已知路径 |
//! | 分支 | AHK 兼容的 5 层（标题/进程/等待/托盘/提示） | 2 层（激活 / 启动） |
//! | 输入 | `WinMatch` + target | 只有 target |
//!
//! 不合并：前者要为 AHK 兼容背包袱（托盘、等待、后台提示），后者要保持简单
//! 可预测。两者唯一的共同点是「能激活就别启动」，所以各自定义所需的最小
//! 平台查询接口。
//!
//! # 可移植性
//!
//! 决策只依赖三个查询（能否解析出进程名 / 进程在不在 / 能否激活），
//! 全部由 [`OpenEnv`] 抽象；本模块自身不引用任何 Win32 类型。

/// 「打开目标」需要的平台查询。
///
/// 实现方负责把所有平台细节（快捷方式解析、进程枚举、窗口激活）挡在外面。
pub trait OpenEnv {
    /// 把 target 解析成**可执行文件名**（含 `.exe`，大小写不敏感）。
    ///
    /// * `.exe` ⇒ 文件名本身；
    /// * `.lnk` ⇒ 解析快捷方式，拿真实目标的可执行文件名；
    /// * 其它（目录、URL、`shell:` 协议、无扩展名）⇒ `None`。
    ///
    /// 返回 `None` 表示「这不是一个程序目标」，调用方应直接启动/打开它。
    fn resolve_exe_name(&self, target: &str) -> Option<String>;

    /// 该进程是否在运行。
    fn process_exists(&self, exe: &str) -> bool;

    /// 激活该进程的任一可见顶层窗口；成功返回 `true`。
    fn activate_by_process(&mut self, exe: &str) -> bool;

    /// 启动之后把目标的窗口**带到前台**，`wait_ms` 内尽量完成。
    ///
    /// # 为什么「启动」还不够
    ///
    /// `ShellExecute` 只是**创建进程**，不保证它的窗口拿到前台。Windows 的
    /// 前台锁只豁免「持有最近输入事件」的进程 —— 引擎从命令框触发动作时常常不满足，
    /// 于是新窗口落在后台（用户实测：「se 打开的面板总在后台」）。
    ///
    /// # 语义约定
    ///
    /// * 返回 `true` = 已确认拿到前台；`false` = 超时没抢到 —— 但**窗口已经起来了**，
    ///   所以调用方不得把它当成「打开失败」。
    /// * 必须在 `launch` 之后调用：此时进程可能还没建好窗口，实现方应轮询。
    ///
    /// 默认实现返回 `false`，方便纯逻辑测试与不关心置前的环境。
    fn bring_to_front(&mut self, _exe: &str, _wait_ms: u64) -> bool {
        false
    }

    /// 真正启动目标（平台层的 ShellExecute 等价物）。
    ///
    /// `working_dir` 为 `None` 表示用平台默认（引擎自己的 cwd）。
    /// 之所以要贯通它：设置面板以**相对路径**找同目录的后端 `settings.exe`，
    /// 启动时不指定工作目录就会「面板打不开」或「改了设置不保存」。
    fn launch(
        &mut self,
        target: &str,
        args: Option<&str>,
        working_dir: Option<&str>,
    ) -> Result<(), String>;
}

/// 决策结果。
///
/// 区分「为什么启动」是有意的：排障时 `LaunchedBecauseActivationFailed`
/// 与 `LaunchedBecauseNotRunning` 的含义完全不同，混成一个 `Launched`
/// 会让「明明开着却又开一个」这类问题无法从日志定位。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenDecision {
    /// 目标不是程序（目录 / URL / 协议），直接打开。
    OpenedNonProgram,
    /// 程序没在运行，启动了。
    LaunchedBecauseNotRunning,
    /// 程序在运行但窗口唤不出来，退化为启动。
    LaunchedBecauseActivationFailed,
    /// 程序已在运行，激活了它的窗口。
    ActivatedExisting,
}

impl OpenDecision {
    /// 是否走上了「启动」这条路（供日志/测试判断）。
    pub fn launched(self) -> bool {
        matches!(
            self,
            OpenDecision::OpenedNonProgram
                | OpenDecision::LaunchedBecauseNotRunning
                | OpenDecision::LaunchedBecauseActivationFailed
        )
    }
}

/// 打开目标：**能激活就激活，不能才启动**。
///
/// # 健壮性约定
///
/// * 解析失败 / 进程不在 ⇒ 启动（退化为原行为，不会「什么都不做」）；
/// * 进程在但激活失败 ⇒ 仍然启动（宁可多开一个，也不让用户觉得按了没反应）。
///
/// 第二点是刻意的取舍：激活失败可能因为前台锁、窗口被销毁、进程正在退出。
/// 此时静默失败的用户体感比多开一个更差。
pub fn open_or_activate<E: OpenEnv>(
    env: &mut E,
    target: &str,
    args: Option<&str>,
    working_dir: Option<&str>,
) -> Result<OpenDecision, String> {
    // 与设置面板 TypeID 1 的 target 同一口径：允许用户粘贴资源管理器
    // 「复制文件地址」给出的带英文双引号路径。引号不是路径的一部分，
    // 不剥的话 `.exe` 扩展名会带尾引号，`resolve_exe_name` 直接判成非程序目标。
    let target = crate::programpath::strip_outer_quotes(target);
    let Some(exe) = env.resolve_exe_name(target) else {
        env.launch(target, args, working_dir)?;
        return Ok(OpenDecision::OpenedNonProgram);
    };
    if !env.process_exists(&exe) {
        env.launch(target, args, working_dir)?;
        // 🔴 启动 ≠ 出现在前台：ShellExecute 不保证前台，这里补一次「等窗口+置前」。
        //    失败不影响结论（窗口已经起来了）。
        env.bring_to_front(&exe, LAUNCH_FOCUS_WAIT_MS);
        return Ok(OpenDecision::LaunchedBecauseNotRunning);
    }
    if env.activate_by_process(&exe) {
        return Ok(OpenDecision::ActivatedExisting);
    }
    env.launch(target, args, working_dir)?;
    // 退化为启动时同样要置前 —— 这条路径的窗口是新起来的，最可能在后台。
    env.bring_to_front(&exe, LAUNCH_FOCUS_WAIT_MS);
    Ok(OpenDecision::LaunchedBecauseActivationFailed)
}

/// 启动后等待窗口出现并置前的预算（毫秒）。
///
/// 冷启动一个 WinUI 程序要拉起整套 App Runtime，实测首次约 1~3 秒；4 秒覆盖大多数情况，
/// 又不至于让命令框在异常时挂太久（超时只是没抢到前台，窗口仍在）。
pub const LAUNCH_FOCUS_WAIT_MS: u64 = 4000;

#[cfg(test)]
mod tests {
    use super::*;

    /// 可编排的测试环境。
    #[derive(Default)]
    struct FakeEnv {
        exe: Option<String>,
        running: bool,
        activate_ok: bool,
        launches: Vec<(String, Option<String>, Option<String>)>,
        /// 记录 `bring_to_front` 调用（exe, wait_ms）—— 断言「启动后必须置前」。
        focused: Vec<(String, u64)>,
        /// `bring_to_front` 是否成功（默认 false，模拟抢不到前台的情形）。
        focus_ok: bool,
    }

    impl OpenEnv for FakeEnv {
        fn resolve_exe_name(&self, _target: &str) -> Option<String> {
            self.exe.clone()
        }
        fn process_exists(&self, _exe: &str) -> bool {
            self.running
        }
        fn activate_by_process(&mut self, _exe: &str) -> bool {
            self.activate_ok
        }
        fn bring_to_front(&mut self, exe: &str, wait_ms: u64) -> bool {
            self.focused.push((exe.to_string(), wait_ms));
            self.focus_ok
        }
        fn launch(
            &mut self,
            target: &str,
            args: Option<&str>,
            working_dir: Option<&str>,
        ) -> Result<(), String> {
            self.launches.push((
                target.to_string(),
                args.map(str::to_string),
                working_dir.map(str::to_string),
            ));
            Ok(())
        }
    }

    /// 🔴 本模块存在的理由：已经开着就**不许**再启动。
    #[test]
    fn running_program_is_activated_not_launched() {
        let mut env = FakeEnv {
            exe: Some("chrome.exe".into()),
            running: true,
            activate_ok: true,
            ..Default::default()
        };
        let d = open_or_activate(&mut env, r"C:\x\Chrome.lnk", None, None).unwrap();
        assert_eq!(d, OpenDecision::ActivatedExisting);
        assert!(
            env.launches.is_empty(),
            "已经激活了就不该再启动，实测: {:?}",
            env.launches
        );
    }

    /// 没在运行 ⇒ 必须启动，**且启动后必须尝试置前**。
    ///
    /// 🔴 这条断言是 2026-12-13 的 bug 回归防线：
    ///    此前只 `launch` 不置前，用户实测「se 打开的面板总在后台」。
    #[test]
    fn not_running_program_is_launched_then_brought_to_front() {
        let mut env = FakeEnv {
            exe: Some("chrome.exe".into()),
            running: false,
            ..Default::default()
        };
        let d = open_or_activate(&mut env, r"C:\x\Chrome.lnk", None, None).unwrap();
        assert_eq!(d, OpenDecision::LaunchedBecauseNotRunning);
        assert_eq!(env.launches.len(), 1);
        assert_eq!(
            env.focused.len(),
            1,
            "启动后必须调用一次 bring_to_front，否则新窗口会落在后台"
        );
        assert_eq!(env.focused[0].0, "chrome.exe");
        assert_eq!(
            env.focused[0].1, LAUNCH_FOCUS_WAIT_MS,
            "置前预算应是 LAUNCH_FOCUS_WAIT_MS"
        );
    }

    /// 进程在但激活失败 ⇒ 退化为启动，**同样要置前**。
    #[test]
    fn activation_failure_launches_then_brings_to_front() {
        let mut env = FakeEnv {
            exe: Some("foo.exe".into()),
            running: true,
            activate_ok: false,
            ..Default::default()
        };
        let d = open_or_activate(&mut env, r"C:\x\foo.exe", None, None).unwrap();
        assert_eq!(d, OpenDecision::LaunchedBecauseActivationFailed);
        assert_eq!(env.launches.len(), 1);
        assert_eq!(env.focused.len(), 1, "退化启动的窗口最可能在后台，必须置前");
    }

    /// 已激活的分支**不该**再调置前：那条路径窗口本来就已经在前台。
    #[test]
    fn already_activated_does_not_touch_focus() {
        let mut env = FakeEnv {
            exe: Some("chrome.exe".into()),
            running: true,
            activate_ok: true,
            focus_ok: true,
            ..Default::default()
        };
        let d = open_or_activate(&mut env, r"C:\x\Chrome.lnk", None, None).unwrap();
        assert_eq!(d, OpenDecision::ActivatedExisting);
        assert!(env.launches.is_empty());
        assert!(env.focused.is_empty(), "已激活就不要再抢前台（会打断用户）");
    }

    /// 拿不到进程名（目录 / URL / 协议）⇒ 直接打开，且**不**做进程查询。
    #[test]
    fn non_program_target_is_opened_directly() {
        let mut env = FakeEnv {
            exe: None,
            running: true,
            activate_ok: true,
            ..Default::default()
        };
        let d = open_or_activate(&mut env, "https://example.com", None, None).unwrap();
        assert_eq!(d, OpenDecision::OpenedNonProgram);
        assert_eq!(env.launches.len(), 1);
    }

    /// 进程在但唤不出窗口 ⇒ 退化为启动（宁可多开，也不让用户觉得按了没反应）。
    #[test]
    fn activation_failure_falls_back_to_launch() {
        let mut env = FakeEnv {
            exe: Some("foo.exe".into()),
            running: true,
            activate_ok: false,
            ..Default::default()
        };
        let d = open_or_activate(&mut env, r"C:\x\foo.exe", None, None).unwrap();
        assert_eq!(d, OpenDecision::LaunchedBecauseActivationFailed);
        assert_eq!(env.launches.len(), 1);
    }

    /// 启动失败要把错误抛出去，不能静默吞掉。
    #[test]
    fn launch_error_propagates() {
        struct ErrEnv;
        impl OpenEnv for ErrEnv {
            fn resolve_exe_name(&self, _t: &str) -> Option<String> {
                None
            }
            fn process_exists(&self, _e: &str) -> bool {
                false
            }
            fn activate_by_process(&mut self, _e: &str) -> bool {
                false
            }
            fn launch(
                &mut self,
                _t: &str,
                _a: Option<&str>,
                _w: Option<&str>,
            ) -> Result<(), String> {
                Err("shell execute failed".into())
            }
        }
        let mut env = ErrEnv;
        assert!(open_or_activate(&mut env, "x", None, None).is_err());
    }

    /// 参数要原样透传给启动（`/IM xxx /F` 这类靠它）。
    #[test]
    fn args_are_passed_through() {
        let mut env = FakeEnv::default();
        let _ = open_or_activate(&mut env, "x.exe", Some("/IM foo /F"), None);
        assert_eq!(env.launches[0].1.as_deref(), Some("/IM foo /F"));
        assert!(env.launches[0].2.is_none(), "没给工作目录时不该凭空造一个");
    }

    /// 带英文双引号的程序路径要先剥引号，再解析进程名与启动。
    #[test]
    fn quoted_program_target_is_unwrapped_before_resolve_and_launch() {
        struct QuotedEnv;
        impl OpenEnv for QuotedEnv {
            fn resolve_exe_name(&self, target: &str) -> Option<String> {
                assert_eq!(target, r"C:\Program Files\App\app.exe");
                Some("app.exe".into())
            }
            fn process_exists(&self, _exe: &str) -> bool {
                false
            }
            fn activate_by_process(&mut self, _exe: &str) -> bool {
                false
            }
            fn launch(
                &mut self,
                target: &str,
                _args: Option<&str>,
                _working_dir: Option<&str>,
            ) -> Result<(), String> {
                assert_eq!(target, r"C:\Program Files\App\app.exe");
                Ok(())
            }
        }
        let mut env = QuotedEnv;
        let d =
            open_or_activate(&mut env, r#""C:\Program Files\App\app.exe""#, None, None).unwrap();
        assert_eq!(d, OpenDecision::LaunchedBecauseNotRunning);
    }
}
