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

    /// 按窗口条件找窗口并激活（HK-17 起支持隐藏窗口）。
    ///
    /// # 命中隐藏窗口后的两步
    ///
    /// 对应 AHK `WindowUtils.ahk:61-65`：
    /// ```ahk
    /// WinShow(hwnds.Get(1))
    /// WinActivate(hwnds.Get(1))
    /// ```
    ///
    /// **`ShowWindow` 不能省**：隐藏窗口直接 `SetForegroundWindow`
    /// 不会显示出来，用户看到的是「按了热键什么都没发生」。
    /// 先 `SW_SHOW` 让它可见，再激活。
    fn activate_by_match_hidden(&mut self, m: &WinMatch, include_hidden: bool) -> bool {
        if self.dry_run {
            println!("    [dry-run] activate_by_match_hidden(include_hidden={include_hidden})");
            return false;
        }
        super::winexec::try_activate_window_by_match(m, include_hidden)
    }

    fn restore_from_tray(&mut self, _process: &str, _m: &WinMatch) -> bool {
        // 见模块文档：Windows 没有通用的托盘枚举 API。
        // 返回 false 让策略层走到「提示用户」，而不是猜一个热键乱发。
        false
    }

    /// 把焦点让给 `ForegroundStaging` 窗口（HK-15）。
    ///
    /// # 对应 AHK `WindowUtils.ahk:34-44`
    /// ```ahk
    /// ActivateDesktop() {
    ///   tmp := A_DetectHiddenWindows
    ///   try {
    ///     DetectHiddenWindows true
    ///     if WinExist("ahk_class ForegroundStaging") {
    ///       WinActivate
    ///     }
    ///   } finally {
    ///     DetectHiddenWindows tmp
    ///   }
    /// }
    /// ```
    ///
    /// # 🔴 三个必须照抄的细节
    ///
    /// 1. **要开 `DetectHiddenWindows`**：`ForegroundStaging` 是隐藏窗口
    ///    （本机实测 2 个，都是 `visible=false`）。不临时打开检测就找不到。
    /// 2. **找不到就静默跳过**：不是所有系统版本都有这个类。
    ///    报错会让「让焦点失败」变成用户可见故障，而它的后果只是
    ///    「新程序可能不获焦点」，比动作整体失败轻得多。
    /// 3. **`WinActivate` 失败也不报错**：AHK 用的是 `try/finally` 只保护
    ///    状态还原，`WinActivate` 本身的失败被静默吞掉。
    ///
    /// # dry-run 时不动作
    ///
    /// 让焦点会改变用户屏幕，属于「有副作用」的操作，dry-run 下跳过。
    fn yield_focus(&mut self) {
        if self.dry_run {
            println!("    [dry-run] yield_focus (ForegroundStaging)");
            return;
        }
        super::winexec::activate_foreground_staging();
    }

    fn run(
        &mut self,
        target: &str,
        args: Option<&str>,
        workdir: Option<&str>,
        run_as_admin: bool,
        hidden: bool,
    ) -> Result<(), String> {
        // 设置面板允许 target 带外层英文双引号（`"D:\...\app.exe"`）。
        // 先剥掉再补全与记日志，否则 `resolved.path != target` 会把「去引号」
        // 误报成「程序路径补全」，日志与实际执行路径不一致。
        let target = kf_core::programpath::strip_outer_quotes(target);
        if self.dry_run {
            println!(
                "    [dry-run] run {target} {args:?} workdir={workdir:?} admin={run_as_admin} hidden={hidden}"
            );
            return Ok(());
        }
        // 🔴 路径补全（对应 AHK `Programs.CompleteProgramPath`，`Programs.ahk:45-75`）。
        //
        // # 为什么必须有
        //
        // 生产配置 45 个 type1 target 的形态分布（实测）：
        //
        // | 形态 | 数量 | 依赖哪一级 |
        // |---|---|---|
        // | 相对路径（`shortcuts\x.lnk`、`bin\x.exe`） | 26 | 工作目录 |
        // | 绝对路径（`D:\...`） | 13 | 无需补全 |
        // | 协议（`shell:` / `ms-settings:` / `steam://`） | 5 | 无需补全 |
        // | 裸文件名（`wt.exe`） | 1 | **PATH 搜索** |
        //
        // 此前**没有**这一层，靠 `ShellExecuteW` 自己按调用进程 cwd 解析相对路径
        // 侥幸工作 —— 计划任务的 `WorkDir` 恰好是部署根，`shortcuts\` 就在它下面。
        // 那个巧合一旦破了（改 WorkDir、或从别处手动启动），26 个动作会一起坏掉，
        // 报错只有「ShellExecute 失败 code 2」。
        //
        // 四级顺序照抄 AHK（`programpath.rs` 顶部有完整说明）：
        // ① 工作目录 ② 绝对路径 ③ PATH ④ App Paths 注册表。
        let resolved =
            kf_core::programpath::resolve_with(target, &super::pathresolve::WinPathResolver::new());
        if resolved.is_resolved() && resolved.path != target {
            println!(
                "    · 程序路径补全: {} -> {}（来源: {}）",
                target,
                resolved.path,
                resolved.source.name()
            );
        } else if !resolved.is_resolved() {
            // 四级都没命中：仍然交给 ShellExecute 试最后一次（协议、URL 等）。
            // 留痕是为了「某个快捷方式打不开」时能立刻看出是补全失败。
            println!("    · 程序路径未补全（四级均未命中），原样尝试: {target}");
        }

        // `None` ⇒ 空串 ⇒ `shell_execute_full` 传 NULL，ShellExecute 用调用方 cwd
        // （AHK 的 `A_WorkingDir`）。
        super::winexec::shell_execute_full(
            &resolved.path,
            args,
            workdir.unwrap_or(""),
            run_as_admin,
            !hidden,
        )
    }

    /// 向用户显示一条提示。
    ///
    /// # 🔴 HK-26：这里原本是 `println!`，用户永远看不到
    ///
    /// `println!` 的内容在计划任务启动的引擎里**没有去处**（stdout 未重定向），
    /// 等于静默丢弃。策略层调用本函数的唯一场景是
    /// 「托盘程序唤不出来，需要告诉用户手动打开」（`runpolicy.rs:225`）——
    /// 用户等了几秒、什么都没发生、也没看到任何说明，只能以为程序坏了。
    ///
    /// # 为什么投递而不是直接画
    ///
    /// `RunEnv` 由 `runpolicy` 的策略层持有，拿不到主循环的
    /// `tip`/`tip_renderer`（那两个实例被主循环独占）。
    /// `tiptqueue` 就是为这种「回调里拿不到 UI 句柄」设计的通道，
    /// Lua 插件的 `kf.ui.tip` 走的是同一条路（见 `main.rs:3503` 注释）。
    ///
    /// 主循环每轮取走并显示，5 秒后自动隐藏。
    fn tip(&mut self, msg: &str) {
        // 同时留一行日志：提示窗是给用户看的，日志是给排查用的。
        kf_log::try_log_owned(
            kf_log::Level::Info,
            module_path!(),
            format!("    · [tip] {msg}"),
        );
        crate::tiptqueue::push(msg.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kf_core::runpolicy::RunEnv;

    /// 🔴 HK-26：`tip` 必须把文本送进提示队列，不能只 `println!`。
    ///
    /// # 这条守护什么
    ///
    /// `RunEnv::tip` 原本是 `println!("    ⚠ {msg}")`。引擎由计划任务启动，
    /// stdout 没有去处 —— 用户**永远看不到**这条提示。
    ///
    /// 而它的唯一调用场景是「托盘程序唤不出来，需要告诉用户手动打开」
    /// （`runpolicy.rs:225`）：用户按了热键、等了几秒、什么都没发生、
    /// 也没有任何说明，只能以为程序坏了。
    ///
    /// # 为什么三件事写在同一个测试里
    ///
    /// `tiptqueue` 是**全局单例**（主循环和这里共用）。拆成多个测试会让它们
    /// 并行跑、互相清空队列 —— 实测拆开时 `take` 拿到 0 条而假红。
    /// 一个测试内顺序验证「投递 → 取走 → 再取为空」，既无竞态，
    /// 又把 `take` 的清空语义一并钉住。
    ///
    /// `take` 必须清空：若改成「读而不清」，同一条提示会在主循环每轮（5ms）
    /// 重复推送，去重逻辑（`LAST_LUA_TIP`）虽能挡住重绘，但队列会无限增长。
    #[test]
    fn tip_goes_to_the_visible_queue_and_is_drained() {
        // 清掉可能残留的条目（同进程其它测试可能推过）
        let _ = crate::tiptqueue::take();

        let mut env = RealRunEnv::new(false);
        env.tip("托盘程序唤不出来，请手动打开");

        let first = crate::tiptqueue::take();
        assert!(
            first.iter().any(|s| s.contains("托盘程序唤不出来")),
            "🔴 tip 必须投递到提示队列（用户能看到的通道），实际队列: {first:?}"
        );
        assert_eq!(first.len(), 1, "一次 tip 只该产生一条，实际: {first:?}");

        let second = crate::tiptqueue::take();
        assert!(second.is_empty(), "取过之后应清空，实际: {second:?}");
    }
}
