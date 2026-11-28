//! `RunEnv` 的真实 Win32 实现。
//!
//! # 为什么这一层单独存在
//!
//! `kf_core::runpolicy` 里的 5 层决策是**纯逻辑**（可单测，已覆盖 8 条路径），
//! 但它的每一步都要问平台：「窗口在不在」「进程活不活」「能不能从托盘唤起」。
//!
//! 把这些查询隔离在这里，是为了让策略层保持可测，同时让平台层的
//! 限制（UIPI、托盘导航的脆弱性）集中在一处说明。
//!
//! # 托盘导航为什么是启发式
//!
//! AHK 的 `activateOrRun` 对托盘程序做的是「发一个全局热键让程序自己冒出来」
//! （`type1_activate_or_run.ahk` 的注释区）。这依赖目标程序**恰好**注册了那个热键。
//! 我们无法通用地枚举托盘图标并点击 —— Windows 没有稳定 API。
//! 所以这里返回 false，让策略层走到「提示用户」这一支。
//!
//! **这意味着：微信/QQ 这类关主窗驻留托盘的程序，Rust 版唤不出来时会提示
//! 用户手动打开，而不是悄悄启动第二个实例。** 这是有意的取舍。

use kf_core::runpolicy::RunEnv;
use kf_core::WinMatch;

/// 真实环境。
pub struct RealRunEnv {
    /// dry-run 时不真的运行程序，只打印
    pub dry_run: bool,
}

impl RealRunEnv {
    pub fn new(dry_run: bool) -> Self {
        Self { dry_run }
    }
}

impl RunEnv for RealRunEnv {
    fn activate_by_match(&mut self, m: &WinMatch) -> bool {
        super::winexec::activate_window_by_match(m).is_ok()
    }

    fn activate_by_process(&mut self, process: &str) -> bool {
        super::winexec::activate_window_by_process(process).is_ok()
    }

    fn infer_process_name(&self, target: &str) -> Option<String> {
        super::winexec::infer_process_name(target)
    }

    fn process_exists(&self, process: &str) -> bool {
        super::winexec::process_exists_by_name(process)
    }

    fn wait_window(&mut self, m: &WinMatch, ms: u64) -> bool {
        super::winexec::wait_for_window(m, ms)
    }

    fn restore_from_tray(&mut self, _process: &str, _m: &WinMatch) -> bool {
        // 见模块文档：Windows 没有通用的托盘枚举 API。
        // 返回 false 让策略层走到「提示用户」，而不是猜一个热键乱发。
        false
    }

    fn run(&mut self, target: &str, args: Option<&str>) -> Result<(), String> {
        if self.dry_run {
            println!("    [dry-run] run {target} {args:?}");
            return Ok(());
        }
        super::winexec::shell_execute(target, args)
    }

    fn tip(&mut self, msg: &str) {
        println!("    ⚠ {msg}");
    }
}
