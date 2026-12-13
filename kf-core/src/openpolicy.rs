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
    let Some(exe) = env.resolve_exe_name(target) else {
        env.launch(target, args, working_dir)?;
        return Ok(OpenDecision::OpenedNonProgram);
    };
    if !env.process_exists(&exe) {
        env.launch(target, args, working_dir)?;
        return Ok(OpenDecision::LaunchedBecauseNotRunning);
    }
    if env.activate_by_process(&exe) {
        return Ok(OpenDecision::ActivatedExisting);
    }
    env.launch(target, args, working_dir)?;
    Ok(OpenDecision::LaunchedBecauseActivationFailed)
}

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

    /// 没在运行 ⇒ 必须启动。
    #[test]
    fn not_running_program_is_launched() {
        let mut env = FakeEnv {
            exe: Some("chrome.exe".into()),
            running: false,
            ..Default::default()
        };
        let d = open_or_activate(&mut env, r"C:\x\Chrome.lnk", None, None).unwrap();
        assert_eq!(d, OpenDecision::LaunchedBecauseNotRunning);
        assert_eq!(env.launches.len(), 1);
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
}
