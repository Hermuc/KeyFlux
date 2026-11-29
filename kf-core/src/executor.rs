//! 动作执行调度：把 [`ActionPlan`] 分派到平台执行器。
//!
//! # 为什么用 trait 抽象
//!
//! 执行器必须调用 Win32（SendInput / ShellExecute / SetForegroundWindow），
//! 那部分无法在 CI 上跑。把「**该调用什么**」与「**怎么调用**」分开之后：
//!
//! - 调度逻辑（本文件）100% 纯逻辑，可用 `MockExecutor` 单测
//! - 平台实现（[`crate::executor::Executor`] 的实现）只剩薄薄一层 Win32 胶水
//!
//! # 与 AHK 行为的对齐范围
//!
//! ⚠️ **诚实说明**：本机 KeyFlux 以管理员（`RunLevel: Highest`）运行，
//! 而自动化测试进程是普通权限，**无法可靠地自动化验证 AHK 的真实行为**
//! （注入按键不触发其热键已被实测确认）。因此：
//!
//! - **可自动验证**：绑定表与生成的 `bin/KeyFlux.ahk` 一致（见 `binding.rs`）
//! - **可自动验证**：调度逻辑对每个 ActionPlan 变体调用正确的 Executor 方法
//! - **需人工验证**：真实按键注入后的端到端效果

use crate::actionplan::ActionPlan;
use crate::config::migrate::WinMatch;
use crate::mouse::MouseAction;
use crate::winaction::WindowActionId;

/// 执行错误。
#[derive(Debug, PartialEq, Eq)]
pub enum ExecError {
    /// 目标窗口未找到（对应 AHK 的 `if WinExist(...)` 为假）
    WindowNotFound(String),
    /// 平台调用失败
    Platform(String),
    /// 该动作为「占位」——已知但尚未在 Rust 侧实现
    NotImplemented(&'static str),
}

impl std::fmt::Display for ExecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::WindowNotFound(w) => write!(f, "window not found: {w}"),
            Self::Platform(m) => write!(f, "platform: {m}"),
            Self::NotImplemented(what) => write!(f, "not implemented: {what}"),
        }
    }
}

impl std::error::Error for ExecError {}

/// 平台执行器。所有副作用都经此 trait。
pub trait Executor {
    /// 发送按键序列（AHK `Send` 语法）。
    fn send_keys(&mut self, keys: &str) -> Result<(), ExecError>;

    /// 激活匹配窗口。返回是否找到并激活。
    fn activate_window(&mut self, m: &WinMatch) -> Result<bool, ExecError>;

    /// 运行程序 / 打开路径 / URL。
    fn run(&mut self, target: &str, args: Option<&str>) -> Result<(), ExecError>;

    /// 执行完整的 `ActivateOrRun` 决策（5 层分支，见 [`crate::runpolicy`]）。
    ///
    /// 🔴 不能用「激活失败就 Run」的简化版：微信/QQ 关主窗后驻留托盘，
    /// 简化版会拉起第二个实例。
    /// 中英文之间插入空格（`type7_text_features.ahk:32-36`）。
    ///
    /// 需要读当前选区，见 [`crate::selection`]。
    fn insert_space_zh_en(&mut self) -> Result<(), ExecError>;

    /// 把鼠标移到文本插入点（`MouseAction::MoveToCaret`）。
    fn move_to_caret(&mut self) -> Result<(), ExecError>;

    /// 激活或运行程序（参数见 [`crate::runpolicy::ActivateOrRunArgs`]）。
    ///
    /// # 为什么是一个结构体而不是 8 个位置参数
    ///
    /// 8 个参数里有两个 `bool`（`run_in_background` / `run_as_admin`）
    /// 和两个可空的字符串，位置写反编译器不会报错 ——
    /// 「提权」被当成「后台运行」这类错误会静默生效。
    /// 结构体让调用点写字段名。
    fn activate_or_run(
        &mut self,
        a: crate::runpolicy::ActivateOrRunArgs<'_>,
    ) -> Result<crate::runpolicy::RunDecision, ExecError>;

    /// 居中并调整窗口大小（`CenterAndResizeWindow`）。
    fn center_resize(&mut self, width: i32, height: i32) -> Result<(), ExecError>;

    /// 窗口动作（TypeID 3）。
    fn window_action(&mut self, action: WindowActionId) -> Result<(), ExecError>;

    /// 鼠标动作（TypeID 4）。
    fn mouse_action(&mut self, action: MouseAction) -> Result<(), ExecError>;

    /// 系统动作（TypeID 2）。
    fn system_action(&mut self, action: crate::sysaction::SystemAction) -> Result<(), ExecError>;

    /// 按住修饰键直到当前热键释放（`HoldDownModifierKey`）。
    fn hold_modifier(&mut self, vk: u16) -> Result<(), ExecError>;

    /// 抬起 `hold_modifier` 按下的修饰键。
    ///
    /// 与 `hold_modifier` 成对：AHK 在**同一个** `HoldDownModifierKey` 里
    /// `send("{mod down}") -> keywait(热键) -> send("{mod up}")`；Rust 侧按下发生在
    /// 动作执行、抬起发生在钩子收到该热键 WM_KEYUP 时，所以拆成两个方法。
    ///
    /// 🔴 2026-11-29 审计 T6-01：没有这个方法时修饰键**永久按下**。
    ///
    /// 默认实现是空操作 —— 测试替身与 `--exec-test` 这类不注入输入的路径不必实现它；
    /// 真正注入的平台层（`WinExecutor`）必须覆盖，否则就是本条审计指出的缺陷。
    fn release_modifier(&mut self, _vk: u16) -> Result<(), ExecError> {
        Ok(())
    }

    /// 进程是否在运行。
    fn process_exists(&mut self, name: &str) -> bool;

    /// 对齐代码注释（`AlignComment()`，原 `bin/AlignComment.ahk`）。
    ///
    /// # 语义（AHK 原实现）
    ///
    /// 1. 备份剪贴板 → 清空 → `Send("^c")` → 等 0.4s → 读回选中文本
    /// 2. 还原剪贴板（不污染用户内容）
    /// 3. 对文本做 UTF-8 百分号编码
    /// 4. `Run("msedge.exe --app=<dir>\\html\\AlignText.html?text=<encoded>")`
    ///
    /// 取不到选中文本时**不是错误**：原实现弹一个 Tip 就返回，
    /// 这里同样按成功处理（`Ok`），因为「没选中东西」是正常操作，不是故障。
    ///
    /// 🔴 为什么放进 trait 而不是在 `kf-core` 里直接调 `get_selection`：
    ///    `get_selection` 是平台相关自由函数，`executor` 必须保持可测
    ///    （`mock::MockExecutor` 不碰真实剪贴板）。
    fn align_comment(&mut self) -> Result<(), ExecError>;

    /// 启动连续复制收集器（`CollectText()`，原 `bin/CollectText.ahk`）。
    ///
    /// # 语义
    ///
    /// 启动一个**独立进程**（引擎自己带 `--collect-text`），它有窗口、
    /// 监听剪贴板、用户按 Esc/C 才退出。
    ///
    /// 🔴 不是「同步等它结束」：收集器是常驻的，用户可能收集十分钟。
    ///    阻塞会让引擎主循环停摆，键盘全哑。
    fn collect_text(&mut self) -> Result<(), ExecError>;

    /// KeyFlux 自身命令（TypeID 9）。
    fn keyflux(&mut self, action: crate::sysaction::KeyfluxAction) -> Result<(), ExecError>;
}

/// `remapToKey` 是否是**修饰键**（决定 remap 走「按住」还是「发送」）。
///
/// # 逐字对应 AHK
///
/// `KeymapManager.ahk:429` 的正则 `b ~= "i)control|ctrl|shift|alt|win"` ——
/// 注意它是**子串匹配**且大小写不敏感，所以 `LControl`、`RCtrl`、`LShift`、
/// `RAlt`、`LWin` 都命中；而 `F10`、`Volume_Up`、`Media_Play_Pause` 都不命中。
///
/// # 为什么不用 `key_name_to_vk_pub` 的结果判定
///
/// 那个函数对 `F10` 也返回 `Some(0x79)`。若只看「能解析出 VK」就按住，
/// `remap=F10` 会变成「按住 F10 不放」—— 与 AHK 的 `Send("{blind}{F10}")` 不符。
/// 所以必须按**名字**判定，与 AHK 的正则同口径。
fn is_modifier_key_name(target: &str) -> bool {
    let lower = target.to_ascii_lowercase();
    ["control", "ctrl", "shift", "alt", "win"]
        .iter()
        .any(|m| lower.contains(m))
}

impl ActionPlan {
    /// 按计划执行。
    ///
    /// # 语义对应（AHK 生成器）
    ///
    /// | ActionPlan | AHK 侧 |
    /// |---|---|
    /// | `ActivateOrRun` | 有 `winTitle` 时先 `WinActivate`，再 `Run` |
    /// | `SendKeys` | `Send(keys)` |
    /// | `RemapKey` | `Send("{blind}{target}")` |
    /// | `MouseAction` | `MouseMove` / `Click` / `Scroll` |
    /// | `WindowAction` | `WinMinimize` 等 |
    pub fn execute<E: Executor>(&self, ex: &mut E) -> Result<(), ExecError> {
        match self {
            ActionPlan::ActivateOrRun {
                target,
                args,
                win_match,
                // HK-15：后台运行时不让出焦点（AHK `Programs.ahk:146-148`）。
                run_in_background,
                // HK-17：找不到窗口时是否再找隐藏窗口。
                detect_hidden_window,
                // T1-01：工作目录与提权。
                working_dir,
                run_as_admin,
            } => {
                // 走完整的 5 层决策（runpolicy），而不是「激活失败就 Run」。
                // 后者会把驻留托盘的微信/QQ 再启动一次。
                ex.activate_or_run(crate::runpolicy::ActivateOrRunArgs {
                    win_match,
                    target,
                    args: args.as_deref(),
                    background_hint: "程序在后台运行，请从托盘打开",
                    run_in_background: *run_in_background,
                    detect_hidden_window: *detect_hidden_window,
                    working_dir: working_dir.as_deref(),
                    run_as_admin: *run_as_admin,
                })
                .map(|_| ())
            }
            ActionPlan::SendKeys { keys } => ex.send_keys(keys),
            // 🔴 T5-01（2026-11-29 审计）：remap 到**修饰键**必须走「按住」，不是「点一下」。
            //
            // AHK `KeymapManager.ahk:428-435`：
            //   if b ~= "i)control|ctrl|shift|alt|win" { downHandler -> HoldDownModifierKey(b) }
            // 用户按住 `RAlt` 当 Ctrl 用（Ctrl+C 等组合键）时，AHK 会**持续按住** Ctrl，
            // 直到热键松开；先前这里一律 `send_keys("{blind}{LControl}")` —— 那只是
            // **点一下** Ctrl，组合键完全失效。
            //
            // 抬起由钩子的 WM_KEYUP 调 `release_modifier` 完成（T6-01 已接通）。
            // 这也解释了为什么这条必须**在 T6-01 之后**修：抬起通道没接好时改这里，
            // 会让 Ctrl 永久卡住，比原来的「点一下」更糟。
            ActionPlan::RemapKey { target } => {
                match crate::chord::key_name_to_vk_pub(target) {
                    // 只有**纯修饰键**才走按住分支。`key_name_to_vk_pub` 对 `F10`、
                    // `Volume_Up` 这类也返回 Some，所以还要按名字判定一次 ——
                    // 否则 `remap=F10` 会变成「按住 F10 不放」。
                    Some(vk) if is_modifier_key_name(target) => ex.hold_modifier(vk),
                    _ => ex.send_keys(&format!("{{blind}}{{{target}}}")),
                }
            }
            // 🔴 T5-04（2026-11-29 审计）：`remapInHotIf` 的重映射。
            //
            // # 与 `RemapKey` 的唯一实质差异
            //
            // AHK `KeymapManager.ahk:453-458`：
            //
            // ```ahk
            // RemapInHotIf(a, b, winTitle := "", conditionType := 0) {
            //   h := "handled_in_hot_if"
            //   ; 跳过这两个特殊玩意, 因为无法引用他们的 handler
            //   if b = "AltTab" || b = "ShiftAltTab" {
            //     return
            //   }
            //   ...
            // }
            // ```
            //
            // `AltTab` 与 `ShiftAltTab` 是 AHK 的**内建伪键**（不是真实按键，
            // 由 `Send` 特殊处理成「切换窗口」）。在 HotIf 上下文里无法引用它们的
            // handler，所以 AHK 干脆**不注册这个热键** —— 按下原键时行为不变。
            //
            // 若照 `RemapKey` 那样发 `{blind}{AltTab}`，会真的触发 Alt+Tab
            // （或在非 AHK 实现里变成一个无效键名），与「什么都不做」差很远。
            //
            // # 其余目标与 `RemapKey` 相同
            //
            // 修饰键按住、普通键盲发 —— 这两条与 `RemapKey` 一致，共用同一段逻辑。
            ActionPlan::RemapInHotIf { target } => {
                if target.eq_ignore_ascii_case("AltTab")
                    || target.eq_ignore_ascii_case("ShiftAltTab")
                {
                    // 不注册、不发送：与 AHK 的 `return` 等价。
                    Ok(())
                } else {
                    match crate::chord::key_name_to_vk_pub(target) {
                        Some(vk) if is_modifier_key_name(target) => ex.hold_modifier(vk),
                        _ => ex.send_keys(&format!("{{blind}}{{{target}}}")),
                    }
                }
            }
            ActionPlan::MouseAction { action } => ex.mouse_action(*action),
            ActionPlan::WindowAction { action } => ex.window_action(*action),
            ActionPlan::SystemAction { action } => ex.system_action(*action),
            ActionPlan::Keyflux { action } => ex.keyflux(*action),
            // 插件动作（T9-01）：执行体在 `kf-engine` 的插件宿主里，`Executor` 拿不到。
            //
            // 这里**必须报错而不是静默 Ok**：静默会让「插件没装」看起来像「按键生效了
            // 但什么也没发生」，用户无法判断是配置问题还是插件问题。
            // 生产路径不经这里 —— `kf-engine/src/main.rs` 的 `run_action_by_id` 在
            // 构造 plan 之前就先按 `plugin:` 前缀分流到插件宿主。
            ActionPlan::PluginAction {
                plugin_id,
                action_id,
            } => Err(ExecError::Platform(format!(
                "插件动作需由插件宿主执行，Executor 无法直接运行: {plugin_id}.{action_id}"
            ))),
            ActionPlan::TextFeature { func } => {
                use crate::textfeature::TextFeatureFunc;
                match func {
                    // 按住修饰键：不需要选中文本
                    TextFeatureFunc::HoldShift
                    | TextFeatureFunc::HoldCtrl
                    | TextFeatureFunc::HoldAlt
                    | TextFeatureFunc::HoldWin => ex.hold_modifier(
                        func.modifier_vk()
                            .ok_or(ExecError::NotImplemented("hold_modifier vk"))?,
                    ),
                    // 唯一真正需要选中文本的：读选区 → 插空格 → 写回
                    TextFeatureFunc::InsertSpaceZhEn => ex.insert_space_zh_en(),
                }
            }
            ActionPlan::BuiltinCode { code } => match code {
                // `CenterAndResizeWindow(w, h)` —— 复用窗口居中
                crate::builtincode::BuiltinCode::CenterAndResize { width, height } => {
                    ex.center_resize(*width, *height)
                }
                // `ProcessExistSendKeyOrRun(pname, key, target)`：进程在就发键，
                // 不在就启动。**只按进程名判断**，不做窗口匹配
                // （type1_activate_or_run.ahk:139-145）。
                crate::builtincode::BuiltinCode::ProcessExistSendKeyOrRun {
                    process,
                    keys,
                    target,
                } => {
                    if ex.process_exists(process) {
                        ex.send_keys(keys)
                    } else {
                        ex.run(target, None)
                    }
                }
                // `AlignComment()` —— 取选中文本 → URI 编码 → 打开本地 HTML。
                crate::builtincode::BuiltinCode::AlignComment => ex.align_comment(),
                // `CollectText()` —— 启动独立的收集器进程。
                crate::builtincode::BuiltinCode::CollectText => ex.collect_text(),
                // 🔴 HK-24（2026-11-29 审计）：点明「未移植」而不是只说「不认识」。
                //
                // `SetWindowPositionAndSize` 这类 AHK 内建函数 Rust 侧没有实现。
                // 用户看到 `unrecognized builtin code` 会以为是配置写错了，
                // 实际是这个函数还没移植 —— 两件事该说清楚，否则他会去改配置、
                // 改完还是不行，然后来报「配置无效」。
                //
                // 当前只识别 `CenterAndResize` / `ProcessExistSendKeyOrRun` /
                // `AlignComment` / `CollectText` 四种（见 `builtincode.rs`）。
                // 生产配置没有用到其余函数的动作，所以这是提前把话说清楚。
                crate::builtincode::BuiltinCode::Unrecognized(src) => {
                    Err(ExecError::Platform(format!(
                        "该 ahkCode 未移植到 Rust 引擎: {src}\n\
                         （这不是配置错误。AHK 版支持它，Rust 版还没实现。）"
                    )))
                }
            },
        }
    }
}

#[cfg(test)]
pub mod mock {
    //! 测试用执行器：记录所有调用，不产生副作用。

    use super::*;

    /// 一次执行器调用。
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum Call {
        /// 发送按键
        SendKeys(String),
        /// 激活窗口（记录匹配条件）
        ActivateWindow(WinMatch),
        /// 运行程序
        Run(String, Option<String>),
        /// 窗口动作
        WindowAction(WindowActionId),
        /// 居中并调整大小
        CenterResize(i32, i32),
        /// 查询进程是否存在
        ProcessExists(String),
        AlignComment,
        CollectText,
        /// 按住修饰键
        HoldModifier(u16),
        /// 抬起修饰键（T6-01：与 `HoldModifier` 成对，缺它就是「永久卡住」）
        ReleaseModifier(u16),
        /// 鼠标动作
        MouseAction(MouseAction),
        /// 系统动作
        SystemAction(crate::sysaction::SystemAction),
        /// KeyFlux 命令
        Keyflux(crate::sysaction::KeyfluxAction),
    }

    /// 记录型执行器。
    #[derive(Default)]
    pub struct MockExecutor {
        /// 已发生的调用
        pub calls: Vec<Call>,
        /// 下一次 `activate_window` 是否返回「找到」
        pub window_found: bool,
        /// `process_exists` 是否返回 true
        pub process_alive: bool,
    }

    impl MockExecutor {
        /// 新建，默认窗口找不到。
        pub fn new() -> Self {
            Self::default()
        }
    }

    impl Executor for MockExecutor {
        fn send_keys(&mut self, keys: &str) -> Result<(), ExecError> {
            self.calls.push(Call::SendKeys(keys.to_string()));
            Ok(())
        }
        fn activate_window(&mut self, m: &WinMatch) -> Result<bool, ExecError> {
            self.calls.push(Call::ActivateWindow(m.clone()));
            Ok(self.window_found)
        }
        fn run(&mut self, target: &str, args: Option<&str>) -> Result<(), ExecError> {
            self.calls
                .push(Call::Run(target.to_string(), args.map(|s| s.to_string())));
            Ok(())
        }
        fn insert_space_zh_en(&mut self) -> Result<(), ExecError> {
            self.calls
                .push(Call::SendKeys("<insert_space_zh_en>".into()));
            Ok(())
        }

        fn move_to_caret(&mut self) -> Result<(), ExecError> {
            self.calls.push(Call::SendKeys("<move_to_caret>".into()));
            Ok(())
        }

        fn activate_or_run(
            &mut self,
            a: crate::runpolicy::ActivateOrRunArgs<'_>,
        ) -> Result<crate::runpolicy::RunDecision, ExecError> {
            let win_match = a.win_match;
            // 简化 mock：只记录「有窗口条件且窗口找到 → 激活」，
            // 完整 5 层分支由 runpolicy 自己的单测覆盖（16 条）。
            if !win_match.is_empty() && self.window_found {
                self.calls.push(Call::ActivateWindow(win_match.clone()));
                return Ok(crate::runpolicy::RunDecision::ActivatedByTitle);
            }
            self.calls.push(Call::Run(
                a.target.to_string(),
                a.args.map(|s| s.to_string()),
            ));
            Ok(crate::runpolicy::RunDecision::Ran)
        }

        fn window_action(&mut self, action: WindowActionId) -> Result<(), ExecError> {
            self.calls.push(Call::WindowAction(action));
            Ok(())
        }
        fn center_resize(&mut self, w: i32, h: i32) -> Result<(), ExecError> {
            self.calls.push(Call::CenterResize(w, h));
            Ok(())
        }
        fn process_exists(&mut self, name: &str) -> bool {
            self.calls.push(Call::ProcessExists(name.to_string()));
            self.process_alive
        }
        fn align_comment(&mut self) -> Result<(), ExecError> {
            self.calls.push(Call::AlignComment);
            Ok(())
        }
        fn collect_text(&mut self) -> Result<(), ExecError> {
            self.calls.push(Call::CollectText);
            Ok(())
        }
        fn hold_modifier(&mut self, vk: u16) -> Result<(), ExecError> {
            self.calls.push(Call::HoldModifier(vk));
            Ok(())
        }
        fn release_modifier(&mut self, vk: u16) -> Result<(), ExecError> {
            self.calls.push(Call::ReleaseModifier(vk));
            Ok(())
        }
        fn mouse_action(&mut self, action: MouseAction) -> Result<(), ExecError> {
            self.calls.push(Call::MouseAction(action));
            Ok(())
        }
        fn system_action(
            &mut self,
            action: crate::sysaction::SystemAction,
        ) -> Result<(), ExecError> {
            self.calls.push(Call::SystemAction(action));
            Ok(())
        }
        fn keyflux(&mut self, action: crate::sysaction::KeyfluxAction) -> Result<(), ExecError> {
            self.calls.push(Call::Keyflux(action));
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::mock::{Call, MockExecutor};
    use super::*;

    fn run_plan(p: &ActionPlan, window_found: bool) -> (Vec<Call>, Result<(), ExecError>) {
        let mut ex = MockExecutor::new();
        ex.window_found = window_found;
        let r = p.execute(&mut ex);
        (ex.calls.clone(), r)
    }

    #[test]
    fn activate_or_run_with_window_prefers_activation() {
        // AHK `activateOrRun1`：窗口存在 -> 激活，不 Run
        let p = ActionPlan::ActivateOrRun {
            target: "notepad.exe".into(),
            args: None,
            win_match: WinMatch::parse("ahk_exe notepad.exe"),
            run_in_background: false,
            detect_hidden_window: false,
            working_dir: None,
            run_as_admin: false,
        };
        let (calls, r) = run_plan(&p, true);
        assert!(r.is_ok());
        assert_eq!(calls.len(), 1, "只应激活，不应 Run");
        assert!(matches!(calls[0], Call::ActivateWindow(_)));
    }

    #[test]
    fn activate_or_run_without_window_runs_target() {
        // 🔴 行为已改：走 runpolicy 的完整 5 层决策后，**激活失败不产生调用记录**
        //    （旧实现是先记一次 ActivateWindow 再 Run，那是简化版的痕迹）。
        //    这里只断言「没有激活成功、最终执行了 Run」。
        let p = ActionPlan::ActivateOrRun {
            target: "notepad.exe".into(),
            args: Some("-n".into()),
            win_match: WinMatch::parse("ahk_exe notepad.exe"),
            run_in_background: false,
            detect_hidden_window: false,
            working_dir: None,
            run_as_admin: false,
        };
        let (calls, r) = run_plan(&p, false);
        assert!(r.is_ok());
        assert_eq!(calls.len(), 1, "激活失败不应留下记录: {calls:?}");
        assert_eq!(calls[0], Call::Run("notepad.exe".into(), Some("-n".into())));
    }

    #[test]
    fn activate_or_run_without_condition_skips_activation() {
        let p = ActionPlan::ActivateOrRun {
            target: "calc.exe".into(),
            args: None,
            win_match: WinMatch::default(),
            run_in_background: false,
            detect_hidden_window: false,
            working_dir: None,
            run_as_admin: false,
        };
        let (calls, r) = run_plan(&p, true);
        assert!(r.is_ok());
        assert_eq!(calls.len(), 1);
        assert!(matches!(calls[0], Call::Run(_, _)), "无条件时直接 Run");
    }

    #[test]
    fn send_keys_dispatches_literal() {
        let p = ActionPlan::SendKeys {
            keys: "{blind}{tab}".into(),
        };
        let (calls, _) = run_plan(&p, false);
        assert_eq!(calls, vec![Call::SendKeys("{blind}{tab}".into())]);
    }

    #[test]
    fn remap_key_becomes_blind_send() {
        // AHK `RemapKey` 最终是 `Send("{blind}{target}")`
        let p = ActionPlan::RemapKey {
            target: "F10".into(),
        };
        let (calls, _) = run_plan(&p, false);
        assert_eq!(calls, vec![Call::SendKeys("{blind}{F10}".into())]);
    }

    #[test]
    fn mouse_action_dispatches() {
        let p = ActionPlan::MouseAction {
            action: MouseAction::MoveUp,
        };
        let (calls, _) = run_plan(&p, false);
        assert_eq!(calls, vec![Call::MouseAction(MouseAction::MoveUp)]);
    }

    #[test]
    fn window_action_dispatches_typed_id() {
        let p = ActionPlan::WindowAction {
            action: WindowActionId::Center1370x930,
        };
        let (calls, _) = run_plan(&p, false);
        assert_eq!(
            calls,
            vec![Call::WindowAction(WindowActionId::Center1370x930)]
        );
    }

    #[test]
    fn system_and_keyflux_dispatch() {
        use crate::sysaction::{KeyfluxAction, SystemAction};
        let (c1, _) = run_plan(
            &ActionPlan::SystemAction {
                action: SystemAction::RestartExplorer,
            },
            false,
        );
        assert_eq!(c1, vec![Call::SystemAction(SystemAction::RestartExplorer)]);
        let (c2, _) = run_plan(
            &ActionPlan::Keyflux {
                action: KeyfluxAction::Reload,
            },
            false,
        );
        assert_eq!(c2, vec![Call::Keyflux(KeyfluxAction::Reload)]);
    }

    #[test]
    fn builtin_center_and_resize_dispatches() {
        let p = ActionPlan::BuiltinCode {
            code: crate::builtincode::BuiltinCode::CenterAndResize {
                width: 1740,
                height: 1000,
            },
        };
        let (calls, _) = run_plan(&p, false);
        assert_eq!(calls, vec![Call::CenterResize(1740, 1000)]);
    }

    #[test]
    fn builtin_process_exist_sends_keys_when_running() {
        // ProcessExistSendKeyOrRun：进程在 → Send(key)，不启动
        let p = ActionPlan::BuiltinCode {
            code: crate::builtincode::BuiltinCode::ProcessExistSendKeyOrRun {
                process: "Weixin.exe".into(),
                keys: "^!w".into(),
                target: "shortcuts/微信.lnk".into(),
            },
        };
        let mut ex = MockExecutor::new();
        ex.process_alive = true;
        p.execute(&mut ex).unwrap();
        assert_eq!(
            ex.calls,
            vec![
                Call::ProcessExists("Weixin.exe".into()),
                Call::SendKeys("^!w".into()),
            ],
            "进程在就发键，绝不 Run"
        );
    }

    #[test]
    fn builtin_process_exist_runs_when_absent() {
        let p = ActionPlan::BuiltinCode {
            code: crate::builtincode::BuiltinCode::ProcessExistSendKeyOrRun {
                process: "Weixin.exe".into(),
                keys: "^!w".into(),
                target: "shortcuts/微信.lnk".into(),
            },
        };
        let mut ex = MockExecutor::new();
        ex.process_alive = false;
        p.execute(&mut ex).unwrap();
        assert_eq!(
            ex.calls,
            vec![
                Call::ProcessExists("Weixin.exe".into()),
                Call::Run("shortcuts/微信.lnk".into(), None),
            ],
            "进程不在就 Run，不发键"
        );
    }

    #[test]
    fn builtin_unrecognized_reports_error() {
        let p = ActionPlan::BuiltinCode {
            code: crate::builtincode::BuiltinCode::Unrecognized("Foo()".into()),
        };
        let (_, r) = run_plan(&p, false);
        assert!(matches!(r, Err(ExecError::Platform(_))));
    }

    #[test]
    fn hold_shift_dispatches_modifier_vk() {
        let p = ActionPlan::TextFeature {
            func: crate::textfeature::TextFeatureFunc::HoldShift,
        };
        let (calls, _) = run_plan(&p, false);
        assert_eq!(calls, vec![Call::HoldModifier(0xA0)]);
    }

    #[test]
    fn all_four_hold_variants_dispatch() {
        use crate::textfeature::TextFeatureFunc as F;
        for (f, vk) in [
            (F::HoldShift, 0xA0u16),
            (F::HoldCtrl, 0xA2),
            (F::HoldAlt, 0xA4),
            (F::HoldWin, 0x5B),
        ] {
            let (calls, r) = run_plan(&ActionPlan::TextFeature { func: f }, false);
            assert!(r.is_ok(), "{f:?} 应成功");
            assert_eq!(calls, vec![Call::HoldModifier(vk)], "{f:?}");
        }
    }

    /// 🔴 T6-01（2026-11-29 审计）：`hold_modifier` 与 `release_modifier` 必须成对存在。
    ///
    /// 这条测试锁的是**接口契约**：trait 上必须有 `release_modifier`，且能独立于
    /// `hold_modifier` 被调用。历史缺陷是只有按下没有抬起 —— 生产配置的 4 条按住类
    /// 动作执行后修饰键永久按下，用户之后所有按键都带 Shift/Ctrl/Alt。
    ///
    /// 为什么不能用「跑一遍 ActionPlan」来测：动作只负责按下，抬起发生在钩子的
    /// WM_KEYUP（`kf-engine/src/main.rs` 的拦截分支），kf-core 侧拿不到那个时刻。
    /// 所以这里测的是「抬起这个能力存在且被正确转发」。
    /// 🔴 T5-01（2026-11-29 审计）：remap 到修饰键必须走**按住**，不是「点一下」。
    ///
    /// AHK `KeymapManager.ahk:428-435`：目标匹配 `control|ctrl|shift|alt|win` 时走
    /// `HoldDownModifierKey`（持续按住到热键松开）；其余走 `Send("{blind}{target}")`。
    ///
    /// 生产后果（仓库 `data/config.json` 的 `Custom Hotkeys/RAlt` → `LControl`）：
    /// 用户按住 RAlt 想当 Ctrl 用，AHK 会持续按住 Ctrl（Ctrl+C 可用），
    /// 而先前 Rust 只「点一下」Ctrl —— 组合键完全失效。
    #[test]
    fn remap_to_modifier_holds_instead_of_tapping() {
        for (target, vk) in [
            ("LControl", 0xA2u16),
            ("LCtrl", 0xA2),
            ("RControl", 0xA3),
            ("LShift", 0xA0),
            ("RAlt", 0xA5),
            ("LWin", 0x5B),
        ] {
            let mut ex = MockExecutor::default();
            ActionPlan::RemapKey {
                target: target.into(),
            }
            .execute(&mut ex)
            .unwrap();
            assert_eq!(
                ex.calls,
                vec![Call::HoldModifier(vk)],
                "remap={target} 应走按住（HoldModifier），不是发送按键"
            );
        }
    }

    /// 对照：非修饰键的 remap **仍走发送**，不能被按住分支劫持。
    ///
    /// 生产配置里有 24 个 typeID=5 的 remap，目标全是 `F1`-`F12` / `Volume_*` /
    /// `Media_*`。若把它们也判成修饰键，会变成「按住 F10 不放」。
    #[test]
    fn remap_to_plain_key_still_sends() {
        for target in ["F10", "Volume_Up", "Media_Play_Pause", "a", "1"] {
            let mut ex = MockExecutor::default();
            ActionPlan::RemapKey {
                target: target.into(),
            }
            .execute(&mut ex)
            .unwrap();
            assert_eq!(
                ex.calls,
                vec![Call::SendKeys(format!("{{blind}}{{{target}}}"))],
                "remap={target} 不是修饰键，应走 Send"
            );
        }
    }

    // ── T5-04：`remapInHotIf`

    /// 🔴 `AltTab` 必须**什么都不做**（AHK `KeymapManager.ahk:456-458`）。
    ///
    /// AHK 原文：
    /// ```ahk
    /// ; 跳过这两个特殊玩意, 因为无法引用他们的 handler
    /// if b = "AltTab" || b = "ShiftAltTab" {
    ///   return
    /// }
    /// ```
    ///
    /// 若照 `RemapKey` 发 `{blind}{AltTab}`，会真的切窗口 —— 与 AHK 相反。
    #[test]
    fn remap_in_hot_if_skips_alt_tab_targets() {
        for target in ["AltTab", "ShiftAltTab"] {
            let mut ex = MockExecutor::default();
            ActionPlan::RemapInHotIf {
                target: target.into(),
            }
            .execute(&mut ex)
            .unwrap();
            assert!(
                ex.calls.is_empty(),
                "remapInHotIf={target} 应什么都不做，实际调了 {:?}",
                ex.calls
            );
        }
    }

    /// `AltTab` 的匹配大小写不敏感（AHK 的 `=` 在字符串上区分大小写，
    /// 但配置里可能写成 `alttab`；这里放宽以容忍手工配置）。
    #[test]
    fn alt_tab_matching_is_case_insensitive() {
        for target in ["alttab", "ALTTAB", "shiftalttab", "ShiftAltTab"] {
            let mut ex = MockExecutor::default();
            ActionPlan::RemapInHotIf {
                target: target.into(),
            }
            .execute(&mut ex)
            .unwrap();
            assert!(ex.calls.is_empty(), "{target} 应被跳过");
        }
    }

    /// 非 `AltTab` 的目标，`RemapInHotIf` 与 `RemapKey` 行为相同（普通键）。
    #[test]
    fn remap_in_hot_if_sends_plain_keys_like_remap_key() {
        for target in ["F10", "Volume_Up", "a", "1"] {
            let mut a = MockExecutor::default();
            ActionPlan::RemapKey {
                target: target.into(),
            }
            .execute(&mut a)
            .unwrap();

            let mut b = MockExecutor::default();
            ActionPlan::RemapInHotIf {
                target: target.into(),
            }
            .execute(&mut b)
            .unwrap();

            assert_eq!(a.calls, b.calls, "{target}: 两种重映射对普通键应一致");
        }
    }

    /// 修饰键目标仍走「按住」（与 T5-01 一致）。
    #[test]
    fn remap_in_hot_if_holds_modifiers() {
        for target in ["LControl", "RShift", "LAlt"] {
            let mut ex = MockExecutor::default();
            ActionPlan::RemapInHotIf {
                target: target.into(),
            }
            .execute(&mut ex)
            .unwrap();
            assert!(
                matches!(ex.calls.first(), Some(Call::HoldModifier(_))),
                "remapInHotIf={target} 应走按住，实际 {:?}",
                ex.calls
            );
        }
    }
    /// 逐字对齐 AHK 正则 `i)control|ctrl|shift|alt|win` 的**子串**语义。
    ///
    /// 这条锁的是判定方式本身：不是「精确等于某个键名」，而是「包含这几个词之一」。
    /// AHK 用 `~=` 而不是 `=`，所以 `LControl` / `RControl` / `Ctrl` 都命中。
    #[test]
    fn modifier_detection_matches_ahk_regex_semantics() {
        for s in [
            "control", "Control", "LControl", "ctrl", "LCtrl", "shift", "LShift", "alt", "RAlt",
            "win", "LWin",
        ] {
            assert!(is_modifier_key_name(s), "{s} 应判定为修饰键");
        }
        for s in ["F10", "Volume_Up", "Media_Play_Pause", "a", "1", "Space"] {
            assert!(!is_modifier_key_name(s), "{s} 不应判定为修饰键");
        }
    }
    #[test]
    fn release_modifier_is_available_and_forwards_the_vk() {
        let mut ex = MockExecutor::default();
        ex.hold_modifier(0xA0).unwrap();
        ex.release_modifier(0xA0).unwrap();
        assert_eq!(
            ex.calls,
            vec![Call::HoldModifier(0xA0), Call::ReleaseModifier(0xA0)],
            "按下与抬起必须都到达执行器，缺抬起就是修饰键永久卡住"
        );
    }

    /// `release_modifier` 对**从未按下过**的 vk 必须是幂等无害的。
    ///
    /// 为什么重要：抬起点挂在钩子的 WM_KEYUP 上，而那个回调对**每一个**按键抬起都会跑。
    /// 若实现对任意 vk 都发 KeyUp，用户手按着 Shift 的同时某条动作收尾，就会把用户
    /// 正在按的 Shift 意外释放。真实实现（`WinExecutor`）用 `held_modifiers` 记账来挡，
    /// 这里锁的是 trait 层面「多调几次不会出错」。
    #[test]
    fn release_modifier_is_idempotent_on_the_trait() {
        let mut ex = MockExecutor::default();
        // 从未按下就抬起：不得 panic
        assert!(ex.release_modifier(0xA0).is_ok());
        // 连抬两次也不得出错
        ex.hold_modifier(0xA0).unwrap();
        assert!(ex.release_modifier(0xA0).is_ok());
        assert!(ex.release_modifier(0xA0).is_ok());
    }
    #[test]
    fn insert_space_dispatches_to_executor() {
        // 行为已改：InsertSpaceZhEn 现在走 Executor::insert_space_zh_en，
        // 不再报 NotImplemented。真实实现见 kf-engine 的 winexec.rs。
        let p = ActionPlan::TextFeature {
            func: crate::textfeature::TextFeatureFunc::InsertSpaceZhEn,
        };
        let (calls, r) = run_plan(&p, false);
        assert!(r.is_ok(), "{r:?}");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0], Call::SendKeys("<insert_space_zh_en>".into()));
    }

    #[test]
    fn unrecognized_builtin_reports_platform_error() {
        // 宁可显式报错，也不要静默什么都不做。
        // BuiltinCode 已全部可执行，只有 Unrecognized 会报错（Platform，带原文）。
        let (_, r1) = run_plan(
            &ActionPlan::BuiltinCode {
                code: crate::builtincode::BuiltinCode::Unrecognized("NoSuchFn()".into()),
            },
            false,
        );
        assert!(matches!(r1, Err(ExecError::Platform(_))), "{r1:?}");
    }

    /// 🔴 HK-24（2026-11-29 审计）：未移植的 `ahkCode` 要**说清是未移植**，
    /// 不能只说「不认识」。
    ///
    /// `SetWindowPositionAndSize` 这类 AHK 内建函数 Rust 侧没有实现。用户看到
    /// `unrecognized builtin code` 会以为是配置写错了，于是去改配置、改完还是
    /// 不行，最后来报「配置无效」。错误信息必须区分这两件事。
    #[test]
    fn unrecognized_builtin_says_not_ported_not_config_error() {
        let (_, r) = run_plan(
            &ActionPlan::BuiltinCode {
                code: crate::builtincode::BuiltinCode::Unrecognized(
                    "SetWindowPositionAndSize(1, 2, \"default\", \"default\")".into(),
                ),
            },
            false,
        );
        let msg = match r {
            Err(ExecError::Platform(m)) => m,
            other => panic!("应为 Platform 错误，实际 {other:?}"),
        };
        assert!(
            msg.contains("未移植"),
            "错误信息应点明「未移植」，实际: {msg}"
        );
        assert!(
            msg.contains("不是配置错误"),
            "错误信息应排除「配置写错」这个误判，实际: {msg}"
        );
        assert!(
            msg.contains("SetWindowPositionAndSize"),
            "错误信息应回显原始 ahkCode，实际: {msg}"
        );
    }

    #[test]
    fn execute_never_panics_on_any_plan() {
        let plans = vec![
            ActionPlan::ActivateOrRun {
                target: "x".into(),
                args: None,
                win_match: WinMatch::default(),
                run_in_background: false,
                detect_hidden_window: false,
                working_dir: None,
                run_as_admin: false,
            },
            ActionPlan::SystemAction {
                action: crate::sysaction::SystemAction::LockScreen,
            },
            ActionPlan::WindowAction {
                action: WindowActionId::Minimize,
            },
            ActionPlan::MouseAction {
                action: MouseAction::LeftClick,
            },
            ActionPlan::RemapKey { target: "a".into() },
            ActionPlan::SendKeys { keys: "a".into() },
            ActionPlan::TextFeature {
                func: crate::textfeature::TextFeatureFunc::HoldShift,
            },
            ActionPlan::BuiltinCode {
                code: crate::builtincode::BuiltinCode::Unrecognized("x".into()),
            },
            ActionPlan::Keyflux {
                action: crate::sysaction::KeyfluxAction::ToggleCapslock,
            },
        ];
        for p in plans {
            let _ = run_plan(&p, false); // 不 panic 即通过
        }
    }
}
