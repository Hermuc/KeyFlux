//! 动作计划：把配置里的 `LegacyAction` 转成强类型、可执行、可测试的计划。
//!
//! # 为什么多这一层
//!
//! 配置里 9 类动作共用 `LegacyAction` 一个结构（只有 `actionTypeID` + `actionValueID`
//! 区分），字段含义随 TypeID 变化。直接在执行器里 match 会有两个问题：
//! 1. **不可测**：执行器依赖 Win32，跑不了单测
//! 2. **易错**：字段缺失/类型不符只能在运行时发现
//!
//! `ActionPlan` 把「配置 → 意图」这一步变成纯数据转换，可以在任何平台单测；
//! 执行器只负责「意图 → Win32 调用」，逻辑单一。
//!
//! # 覆盖范围（实测生产配置的 actionTypeID 分布）
//!
//! | TypeID | 名称 | 生产配置使用次数 |
//! |---|---|---|
//! | 1 | activateOrRun | 37 |
//! | 2 | systemActions | 9 |
//! | 3 | windowActions | 17 |
//! | 4 | mouseActions | 13 |
//! | 5 | remapKey | 25 |
//! | 6 | sendKeys | 51 |
//! | 7 | textFeatures | 85 |
//! | 8 | builtin | 3 |
//! | 9 | keyflux | 8 |

use crate::config::legacy::LegacyAction;
use crate::config::migrate::{resolve_field, WinMatch};
use crate::expr::Host;
use crate::mouse::MouseAction;

/// 动作执行计划。每个变体对应 `config-ui-reactor/src/generator/actions.rs` 的一个
/// `typeN_*.rs` 渲染函数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionPlan {
    /// TypeID 1：激活或运行程序/路径。
    ActivateOrRun {
        /// 目标（程序名 / 路径 / URL / shell: 协议）。`ahk-expression:` 会在构造时求值。
        target: String,
        /// 命令行参数
        args: Option<String>,
        /// 窗口匹配条件（为空表示无条件）
        win_match: WinMatch,
        /// 工作目录（配置字段 `workingDir`）。
        ///
        /// `None` 表示配置里没写 ⇒ 回退到引擎自己的工作目录
        /// （AHK `A_WorkingDir`，见 `type1_activate_or_run.ahk:73`）。
        ///
        /// # 为什么是 `Option` 而不是空串
        ///
        /// 「没写」与「写了空串」在 AHK 里都回退到 `A_WorkingDir`，
        /// 但保留 `Option` 让这一层不做决定 —— 回退发生在执行层
        /// （`winexec`），那里才知道真实的 cwd 是什么。
        working_dir: Option<String>,

        /// 是否以管理员身份启动（配置字段 `runAsAdmin`）。
        ///
        /// 对应 AHK `Programs.ahk:163-164`：`if (admin) runAsAdmin(...)`，
        /// 底层 `Run("*RunAs " target)` ⇒ `ShellExecuteW` verb = `runas`。
        ///
        /// 🔴 会触发 UAC。引擎本身由计划任务以最高权限启动，
        /// 再对目标 exe 发 `runas` 不会复用当前进程，而是新起一个高权限实例 ——
        /// 与 AHK 行为一致。
        run_as_admin: bool,

        /// 是否在找不到窗口时**再找一次隐藏窗口**（配置字段 `detectHiddenWindow`）。
        ///
        /// # 对应 AHK `WindowUtils.ahk:52-66`
        ///
        /// ```ahk
        /// hwnds := FindWindows(winTitle, ...)
        /// if ((!hwnds.Length) && isHide) {
        ///   hwnds := FindHiddenWindows(winTitle)
        ///   if hwnds.Length {
        ///     WinShow(hwnds.Get(1))
        ///     WinActivate(hwnds.Get(1))
        ///     return true
        ///   }
        /// }
        /// ```
        ///
        /// # 用户可见后果
        ///
        /// 动作指向「已隐藏 / 最小化到托盘的窗口」时：
        /// - AHK：能找到并 `WinShow` 出来
        /// - 修复前的 Rust：只看可见窗口 ⇒ 永远找不到 ⇒ 走「进程在但唤不出」
        ///   分支 ⇒ 提示「程序在后台运行」
        ///
        /// 用户体感是「有些程序按热键唤不出来」。
        detect_hidden_window: bool,

        /// 是否后台运行（配置字段 `runInBackground`）。
        ///
        /// # 对应 AHK `Programs.ahk:146-148`
        ///
        /// ```ahk
        /// if !runInBackground {
        ///   ActivateDesktop()
        /// }
        /// ```
        ///
        /// 后台运行时**不**让出焦点 —— 用户要的就是「在后台悄悄起来」，
        /// 让焦点反而会把他正在用的窗口切走。
        ///
        /// # 为什么先只加这一个字段（T1-01 的一部分）
        ///
        /// 审计的 T1-01 列了 4 个被丢弃的参数（workingDir / runAsAdmin /
        /// detectHiddenWindow / runInBackground）。HK-15 只需要这一个，
        /// 其余三个各自有独立的落地条件（尤其 `runAsAdmin` 涉及提权），
        /// 一次全加会让本轮的验证面失控。
        run_in_background: bool,
    },
    /// TypeID 2：系统动作。
    SystemAction {
        /// 强类型动作（见 [`crate::sysaction::SystemAction`]）
        action: crate::sysaction::SystemAction,
    },
    /// TypeID 3：窗口动作。
    WindowAction {
        /// 强类型动作（valueID 1..=16 全映射，见 [`crate::winaction::WindowActionId`]）
        action: crate::winaction::WindowActionId,
    },
    /// TypeID 4：鼠标动作。
    MouseAction { action: MouseAction },
    /// TypeID 5：按键重映射。
    RemapKey { target: String },
    /// TypeID 5：在 HotIf 上下文内重映射（`remapInHotIf = true`）。
    ///
    /// # 与 [`ActionPlan::RemapKey`] 的区别
    ///
    /// 生成端 `actions.rs:262-266` 二选一：
    ///
    /// ```text
    /// let func = if action.remap_in_hot_if { "RemapInHotIf" } else { "RemapKey" };
    /// ```
    ///
    /// AHK 的 `RemapInHotIf`（`KeymapManager.ahk:453-466`）与 `RemapKey` 有三处不同：
    ///
    /// | | `RemapKey` | `RemapInHotIf` |
    /// |---|---|---|
    /// | 处理函数 | `Send("{blind}{b}")` | `"handled_in_hot_if"`（由 HotIf 机制接管） |
    /// | `AltTab`/`ShiftAltTab` | 正常发送 | **直接 return，不注册** |
    /// | 注册行数 | 一行 | 目标键是键名时注册 `*a` 与 `*a up` **两行** |
    ///
    /// # 为什么单列变体而不是加一个 bool 字段
    ///
    /// `AltTab` 那一条是**行为差异**：`RemapKey` 会真的发出 Alt+Tab，
    /// 而 `RemapInHotIf` 什么都不做。用 bool 字段表达会让执行层里出现
    /// 「`if remap_in_hot_if { if target == "AltTab" { return } }`」这种嵌套，
    /// 而变体让「两种重映射」在类型层面就是两件事。
    RemapInHotIf { target: String },
    /// TypeID 6：发送按键序列。
    SendKeys { keys: String },
    /// TypeID 7 的 `remap` 子类（45/85 处）：本质是按键重映射。
    ///
    /// 生成器 `actions.rs:312-316` 的做法是「改写 `remapToKey` 后转交
    /// `remap_key5`」，所以这里直接落成 [`ActionPlan::RemapKey`]，不单列变体。
    /// TypeID 7 的 `send` 子类（35/85 处）同理落成 [`ActionPlan::SendKeys`]。
    /// 只有真正的函数（5/85 处）保留为下面的 `TextFeature`。
    TextFeature {
        /// 强类型函数
        func: crate::textfeature::TextFeatureFunc,
    },
    /// TypeID 8：内联 AHK 代码（已识别为强类型）。
    ///
    /// 实测配置只出现 3 种形态，见 [`crate::builtincode`]。识别不了的保留原文，
    /// 执行时显式报错。
    BuiltinCode {
        /// 识别结果
        code: crate::builtincode::BuiltinCode,
    },
    /// TypeID 9：KeyFlux 自身命令。
    Keyflux {
        /// 强类型动作（见 [`crate::sysaction::KeyfluxAction`]）
        action: crate::sysaction::KeyfluxAction,
    },
    /// TypeID 9 的插件动作分支（`actionId` 非空）。
    ///
    /// 生成端 `actions.rs:411` 渲染 `PluginAction("<pluginId>", "<actionId>")`；
    /// 运行时由 `kf-engine` 的动作注册表寻址。
    ///
    /// 🔴 T9-01（2026-11-29 审计）：此前没有这个变体，`actionId` 字段也不存在 ⇒
    /// 插件动作在解析期就被判成 `invalid valueID 9`，用户按键毫无反应。
    PluginAction {
        /// 插件 id（`plugin.json` 的 `id`）
        plugin_id: String,
        /// 插件内动作 id（`provides.actions[].id`）
        action_id: String,
    },
}

/// 动作计划构造错误。
#[derive(Debug, PartialEq, Eq)]
pub enum PlanError {
    /// 未知的 actionTypeID（生成器会静默跳过，这里显式报错）
    UnknownTypeId(i64),
    /// 缺少必填字段
    MissingField(&'static str),
    /// 字段值非法
    InvalidValue(String),
    /// 表达式求值失败
    EvalFailed(String),
}

impl std::fmt::Display for PlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownTypeId(id) => write!(f, "unknown actionTypeID: {id}"),
            Self::MissingField(name) => write!(f, "missing required field: {name}"),
            Self::InvalidValue(msg) => write!(f, "invalid value: {msg}"),
            Self::EvalFailed(msg) => write!(f, "expression failed: {msg}"),
        }
    }
}

impl std::error::Error for PlanError {}

/// 识别「借 AutoHotkey64.exe 跑内置脚本」的 TypeID 1 动作。
///
/// # 为什么要识别
///
/// 配置里有些动作是这样写的：
///
/// ```json
/// { "actionTypeID": 1, "target": "bin\\AutoHotkey64.exe",
///   "args": "bin\\AlignComment.ahk" }
/// ```
///
/// 语义上它**不是**「启动一个程序」，而是「执行 AlignComment 这个能力」。
/// 只要它还长这样，删掉 `AutoHotkey64.exe` 就会让功能失效 ——
/// 这是 C6「AHK 完全退场」的实际阻塞点。
///
/// 认出来转成 [`ActionPlan::BuiltinCode`]，引擎就不再需要 AHK。
///
/// # 为什么按脚本名匹配而不是按 target
///
/// `target` 可能是 `bin\\AutoHotkey64.exe`、`AutoHotkey64.exe`，
/// 也可能带绝对路径。真正决定行为的是**脚本名**，所以只看 `args`。
///
/// 返回 `None` 表示「不是已知的内置脚本」，调用方按普通 `ActivateOrRun` 处理 ——
/// 未知脚本不能猜，猜错会让用户看到完全不相干的行为。
fn recognize_ahk_script_action(target: &str, args: Option<&str>) -> Option<crate::BuiltinCode> {
    // 只对 AutoHotkey 可执行文件做识别，避免误伤同名的普通程序。
    let t = target.to_ascii_lowercase();
    if !t.contains("autohotkey") {
        return None;
    }
    let a = args?.to_ascii_lowercase();
    // 只取文件名部分比较：`bin\\AlignComment.ahk` 与 `AlignComment.ahk` 等价。
    let name = a.rsplit(['\\', '/']).next().unwrap_or(&a);
    match name {
        "aligncomment.ahk" => Some(crate::BuiltinCode::AlignComment),
        "collecttext.ahk" => Some(crate::BuiltinCode::CollectText),
        // 未移植的脚本：显式不识别，走原路径（仍会启动 AHK）。
        // 🔴 这里**不能**返回 Unrecognized —— 那会让原本能用的动作报错。
        _ => None,
    }
}

impl ActionPlan {
    /// 从配置动作构造执行计划。
    ///
    /// 需要 `host` 是因为带 `ahk-expression:` 前缀的字段必须在这里求值
    /// （实测 6 处，集中在 TypeID 1 的 `target` 与 TypeID 6 的 `keysToSend`）。
    pub fn from_legacy(action: &LegacyAction, host: &dyn Host) -> Result<Self, PlanError> {
        let win_match = action
            .win_title
            .as_deref()
            .map(WinMatch::parse)
            .unwrap_or_default();

        match action.action_type_id {
            1 => {
                let raw = action
                    .target
                    .as_deref()
                    .ok_or(PlanError::MissingField("target"))?;
                let evaluated = resolve_field(raw, host).map_err(PlanError::EvalFailed)?;
                // 设置面板的「当窗口不存在时要启动的」允许输入带英文双引号
                // 包裹的地址（`"D:\...\app.exe"`）：先剥掉外层引号再进入
                // 识别与执行链，否则 `infer_process_name` 与 `ShellExecuteW`
                // 会把引号算进文件名。
                let target = crate::programpath::strip_outer_quotes(&evaluated).to_string();
                // 🔴 有些「TypeID 1」其实是在借 `AutoHotkey64.exe` 跑一个内置脚本。
                //    那类动作本质是内建能力，转成 `BuiltinCode` 才能让 AHK 退场。
                //
                //    实测配置里这样的只有一条：`semicolon/dq` 对齐代码注释
                //    （`data/config.json:2075-2076`）。
                if let Some(code) = recognize_ahk_script_action(&target, action.args.as_deref()) {
                    return Ok(ActionPlan::BuiltinCode { code });
                }
                Ok(ActionPlan::ActivateOrRun {
                    target,
                    args: action.args.clone(),
                    win_match,
                    // HK-15：配置的 `runInBackground` 决定要不要先让出焦点。
                    run_in_background: action.run_in_background,
                    // HK-17：配置的 `detectHiddenWindow` 决定要不要再找隐藏窗口。
                    detect_hidden_window: action.detect_hidden_window,
                    // T1-01：工作目录与提权。
                    working_dir: action.working_dir.clone(),
                    run_as_admin: action.run_as_admin,
                })
            }
            2 => {
                let vid = action
                    .action_value_id
                    .ok_or(PlanError::MissingField("actionValueID"))?;
                let a = crate::sysaction::SystemAction::from_value_id(vid)
                    .ok_or_else(|| PlanError::InvalidValue(format!("system valueID {vid}")))?;
                Ok(ActionPlan::SystemAction { action: a })
            }
            3 => {
                let vid = action
                    .action_value_id
                    .ok_or(PlanError::MissingField("actionValueID"))?;
                let action_id = crate::winaction::WindowActionId::from_value_id(vid)
                    .ok_or_else(|| PlanError::InvalidValue(format!("window valueID {vid}")))?;
                Ok(ActionPlan::WindowAction { action: action_id })
            }
            4 => {
                let vid = action
                    .action_value_id
                    .ok_or(PlanError::MissingField("actionValueID"))?;
                let parsed = MouseAction::from_value_id(vid)
                    .ok_or_else(|| PlanError::InvalidValue(format!("mouse valueID {vid}")))?;
                Ok(ActionPlan::MouseAction { action: parsed })
            }
            5 => {
                let target = action
                    .remap_to_key
                    .clone()
                    .ok_or(PlanError::MissingField("remapToKey"))?;
                // 🔴 T5-04（2026-11-29 审计）：`remapInHotIf` 决定走哪个变体。
                //
                // 生成端 `actions.rs:262-266` 就是这么分的：为真写
                // `km.RemapInHotIf(...)`，否则 `km.RemapKey(...)`。
                // 字段曾经完全没建模 ⇒ 勾选后静默按 RemapKey 执行。
                if action.remap_in_hot_if {
                    Ok(ActionPlan::RemapInHotIf { target })
                } else {
                    Ok(ActionPlan::RemapKey { target })
                }
            }
            6 => {
                let raw = action
                    .keys_to_send
                    .as_deref()
                    .ok_or(PlanError::MissingField("keysToSend"))?;
                let keys = resolve_field(raw, host).map_err(PlanError::EvalFailed)?;
                Ok(ActionPlan::SendKeys { keys })
            }
            7 => {
                let vid = action
                    .action_value_id
                    .ok_or(PlanError::MissingField("actionValueID"))?;
                // 生成器优先级（actions.rs:312-322）：先 remap，再 send，最后 func
                if let Some(target) = crate::textfeature::remap_value(vid) {
                    return Ok(ActionPlan::RemapKey {
                        target: target.to_string(),
                    });
                }
                if let Some(keys) = crate::textfeature::send_value(vid) {
                    return Ok(ActionPlan::SendKeys {
                        keys: keys.to_string(),
                    });
                }
                let func = crate::textfeature::TextFeatureFunc::from_value_id(vid)
                    .ok_or_else(|| PlanError::InvalidValue(format!("textFeature valueID {vid}")))?;
                Ok(ActionPlan::TextFeature { func })
            }
            8 => {
                let code = action
                    .ahk_code
                    .as_deref()
                    .ok_or(PlanError::MissingField("ahkCode"))?;
                Ok(ActionPlan::BuiltinCode {
                    code: crate::builtincode::parse_builtin_code(code),
                })
            }
            9 => {
                // 🔴 T9-01（2026-11-29 审计）：`actionId` 是 type9 的**首选**判据。
                //
                // 生成端 `actions.rs:407-417` 的逻辑是：`actionId` 非空 ⇒ 渲染
                // `PluginAction("<pluginId>", "<actionId>")`；只有它为空时才回落到
                // `valueID` 查 `KeyFluxToggleSuspend()` 这类内置动作。
                //
                // 这里必须同序：先前缺字段 ⇒ 只能看 valueID ⇒ 插件动作的 valueID 是 9
                // ⇒ `from_value_id(9)` 返回 None ⇒ 报「invalid valueID 9」⇒ 热键没反应。
                if !action.action_id.is_empty() {
                    // 生成端格式是 `<pluginId>.<actionId>`，而 `pluginaction` 用冒号分段
                    // （`plugin:<plugin_id>:<action_id>`）。这里做一次转换再复用同一个解析器，
                    // 不另写一份拆分逻辑 —— 两份拆分必然漂移。
                    let normalized = format!(
                        "{}{}",
                        crate::pluginaction::PREFIX,
                        action.action_id.replace('.', ":")
                    );
                    let parsed = crate::pluginaction::parse(&normalized).ok_or_else(|| {
                        PlanError::InvalidValue(format!("plugin actionId {}", action.action_id))
                    })?;
                    return Ok(ActionPlan::PluginAction {
                        plugin_id: parsed.plugin_id.to_string(),
                        action_id: parsed.action_id.to_string(),
                    });
                }
                let vid = action
                    .action_value_id
                    .ok_or(PlanError::MissingField("actionValueID"))?;
                let a = crate::sysaction::KeyfluxAction::from_value_id(vid)
                    .ok_or_else(|| PlanError::InvalidValue(format!("keyflux valueID {vid}")))?;
                Ok(ActionPlan::Keyflux { action: a })
            }
            other => Err(PlanError::UnknownTypeId(other)),
        }
    }

    /// 是否需要真实的按键注入（用于影子模式下判断「会不会碰键盘」）。
    pub fn injects_input(&self) -> bool {
        matches!(
            self,
            ActionPlan::SendKeys { .. }
                | ActionPlan::RemapKey { .. }
                | ActionPlan::MouseAction { .. }
                | ActionPlan::BuiltinCode { .. }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::expr::{EvalError, Value};
    use std::collections::HashMap;

    /// 🔴 借 AutoHotkey 跑内置脚本的 TypeID 1 必须识别成内建动作。
    ///
    /// 否则删掉 `AutoHotkey64.exe` 时「对齐代码注释」会静默失效，
    /// 而配置看起来完全正常。
    #[test]
    fn ahk_script_action_becomes_builtin() {
        let host = TestHost(HashMap::new());
        let a = LegacyAction {
            action_type_id: 1,
            target: Some(r"bin\AutoHotkey64.exe".into()),
            args: Some(r"bin\AlignComment.ahk".into()),
            ..Default::default()
        };
        let p = ActionPlan::from_legacy(&a, &host).unwrap();
        assert_eq!(
            p,
            ActionPlan::BuiltinCode {
                code: crate::BuiltinCode::AlignComment
            },
            "必须转成内建，不能继续 ActivateOrRun"
        );
    }

    /// `CollectText.ahk` 也必须识别成内建 —— 它是 AHK 退场的最后一道坎。
    #[test]
    fn collect_text_ahk_becomes_builtin() {
        let host = TestHost(HashMap::new());
        let a = LegacyAction {
            action_type_id: 1,
            target: Some(r"bin\AutoHotkey64.exe".into()),
            args: Some(r"bin\CollectText.ahk".into()),
            ..Default::default()
        };
        let p = ActionPlan::from_legacy(&a, &host).unwrap();
        assert_eq!(
            p,
            ActionPlan::BuiltinCode {
                code: crate::BuiltinCode::CollectText
            },
            "CollectText 必须转内建，否则 AutoHotkey64.exe 删不掉"
        );
    }

    /// 🔴 未移植的 `AutoHotkey64.exe` 动作**不能**被误识别。
    ///
    /// 误识别会让它们从「能跑」变成「报错」，比不识别更糟。
    ///
    /// 🔴 这里用 `SomeUnknown.ahk` 而不是 `CollectText.ahk` ——
    ///    后者已经移植成内建了。拿它当「未移植」的例子会让测试
    ///    在移植完成后莫名其妙地红，而不是在行为真出问题时红。
    #[test]
    fn unknown_ahk_script_stays_activate_or_run() {
        let host = TestHost(HashMap::new());
        let a = LegacyAction {
            action_type_id: 1,
            target: Some(r"bin\AutoHotkey64.exe".into()),
            args: Some(r"bin\SomeUnknown.ahk".into()),
            ..Default::default()
        };
        let p = ActionPlan::from_legacy(&a, &host).unwrap();
        assert!(
            matches!(p, ActionPlan::ActivateOrRun { .. }),
            "未移植的脚本必须保持原路径，实际 {p:?}"
        );
    }

    /// 非 AutoHotkey 的程序即使 args 叫 `AlignComment.ahk` 也不识别。
    #[test]
    fn non_ahk_target_is_never_recognized() {
        let host = TestHost(HashMap::new());
        let a = LegacyAction {
            action_type_id: 1,
            target: Some("notepad.exe".into()),
            args: Some("AlignComment.ahk".into()),
            ..Default::default()
        };
        let p = ActionPlan::from_legacy(&a, &host).unwrap();
        assert!(matches!(p, ActionPlan::ActivateOrRun { .. }));
    }

    struct TestHost(HashMap<&'static str, &'static str>);
    impl TestHost {
        fn new() -> Self {
            let mut m = HashMap::new();
            m.insert("A_WorkingDir", r"D:\PortableApps\KeyFlux");
            m.insert("A_Desktop", r"D:\UserData\Desktop");
            m.insert("A_YYYY", "2026");
            m.insert("A_MM", "11");
            m.insert("A_DD", "28");
            m.insert("A_Hour", "09");
            m.insert("A_Min", "05");
            Self(m)
        }
    }
    impl Host for TestHost {
        fn builtin_var(&self, n: &str) -> Option<String> {
            self.0.get(n).map(|s| s.to_string())
        }
        fn call(&self, _n: &str, _a: &[Value]) -> Result<Value, EvalError> {
            Ok(Value::Str(String::new()))
        }
    }

    fn act(type_id: i64, value_id: Option<i64>) -> LegacyAction {
        LegacyAction {
            action_type_id: type_id,
            action_value_id: value_id,
            ..Default::default()
        }
    }

    /// 🔴 T9-01（2026-11-29 审计）：`actionId` 是 type9 的**首选**判据。
    ///
    /// 生成端 `actions.rs:407-417` 的逻辑：`actionId` 非空 ⇒ 渲染
    /// `PluginAction("<pluginId>", "<actionId>")`，`valueID` 只是旧式标记。
    ///
    /// 历史缺陷：`LegacyAction` 没有 `actionId` 字段 ⇒ serde 静默丢弃 ⇒ 只剩 valueID 9
    /// ⇒ `from_value_id(9)` 返回 None ⇒ 报「invalid valueID 9」⇒ 用户配的插件动作
    /// 热键**完全没反应**，而日志看不出真因。
    #[test]
    fn type9_action_id_takes_priority_over_value_id() {
        let h = TestHost::new();
        let mut a = act(9, Some(9)); // 旧式标记 valueID=9 也在场
        a.action_id = "quick_switch.goto".into();
        let p = ActionPlan::from_legacy(&a, &h).expect("插件动作应能解析");
        match p {
            ActionPlan::PluginAction {
                plugin_id,
                action_id,
            } => {
                assert_eq!(plugin_id, "quick_switch");
                assert_eq!(action_id, "goto");
            }
            other => panic!("期望 PluginAction，得到 {other:?}"),
        }
    }

    /// 回归护栏：`actionId` 为空时**仍走内置动作**，不能被插件分支劫持。
    ///
    /// 出厂配置里 type9 的 8 个内置动作（暂停/重载/退出/设置/进缩写/大写锁定/锁定）
    /// 都没有 `actionId`，一旦这里误判成插件动作，全部内置 KeyFlux 动作会失效。
    #[test]
    fn type9_without_action_id_still_maps_to_builtin() {
        let h = TestHost::new();
        let a = act(9, Some(2)); // valueID 2 = Reload
        let p = ActionPlan::from_legacy(&a, &h).expect("内置动作应能解析");
        assert_eq!(
            p,
            ActionPlan::Keyflux {
                action: crate::sysaction::KeyfluxAction::Reload
            }
        );
    }

    /// 格式非法的 `actionId` 必须**显式报错**，不能静默当成内置动作。
    ///
    /// 没有 `.` 分隔符就无法定位插件动作；静默回落会让「配置写错」表现为
    /// 「按了没反应」—— 正是 T9-01 那类最难查的症状。
    #[test]
    fn type9_malformed_action_id_is_an_error() {
        let h = TestHost::new();
        let mut a = act(9, Some(9));
        a.action_id = "no_dot_here".into();
        let r = ActionPlan::from_legacy(&a, &h);
        assert!(r.is_err(), "无分隔符的 actionId 应报错，实际: {r:?}");
    }

    #[test]
    fn type1_activate_or_run_with_plain_target() {
        let h = TestHost::new();
        let mut a = act(1, None);
        a.target = Some(r"D:\install\FoxitReader.exe".into());
        a.win_title = Some("ahk_exe FoxitReader.exe".into());
        let p = ActionPlan::from_legacy(&a, &h).unwrap();
        match p {
            ActionPlan::ActivateOrRun {
                target, win_match, ..
            } => {
                assert_eq!(target, r"D:\install\FoxitReader.exe");
                assert_eq!(win_match.exe.as_deref(), Some("FoxitReader.exe"));
            }
            other => panic!("期望 ActivateOrRun，得到 {other:?}"),
        }
    }

    /// 设置面板允许在 target 里输入带英文双引号包裹的地址（资源管理器
    /// 「复制文件地址」的形态）。解析计划时必须剥掉外层引号，否则后续
    /// 进程名推断与 ShellExecute 都会把引号算进文件名。
    #[test]
    fn type1_quoted_target_is_unwrapped() {
        let h = TestHost::new();
        let mut a = act(1, None);
        a.target = Some(r#""D:\InstalledApps\xyz\ETAlien Booster\etalien.exe""#.into());
        let p = ActionPlan::from_legacy(&a, &h).unwrap();
        match p {
            ActionPlan::ActivateOrRun { target, .. } => {
                assert_eq!(target, r"D:\InstalledApps\xyz\ETAlien Booster\etalien.exe");
            }
            other => panic!("期望 ActivateOrRun，得到 {other:?}"),
        }
    }

    /// 带引号的占位符模板在解析期剥掉外层引号，展开期仍由
    /// `quote_if_space` 按需加引号 —— 两个阶段的职责不混。
    #[test]
    fn type1_quoted_template_target_is_unwrapped() {
        let h = TestHost::new();
        let mut a = act(1, None);
        a.target = Some("\"{selected}\"".into());
        let p = ActionPlan::from_legacy(&a, &h).unwrap();
        match p {
            ActionPlan::ActivateOrRun { target, .. } => assert_eq!(target, "{selected}"),
            other => panic!("期望 ActivateOrRun，得到 {other:?}"),
        }
    }

    #[test]
    fn type1_resolves_ahk_expression_target() {
        // 实测配置：target = "ahk-expression: A_WorkingDir"
        let h = TestHost::new();
        let mut a = act(1, None);
        a.target = Some("ahk-expression: A_WorkingDir".into());
        let p = ActionPlan::from_legacy(&a, &h).unwrap();
        assert!(
            matches!(p, ActionPlan::ActivateOrRun { ref target, .. } if target == r"D:\PortableApps\KeyFlux")
        );
    }

    #[test]
    fn type1_missing_target_is_error() {
        let h = TestHost::new();
        let a = act(1, None);
        assert_eq!(
            ActionPlan::from_legacy(&a, &h),
            Err(PlanError::MissingField("target"))
        );
    }

    #[test]
    fn type4_mouse_action_maps() {
        let h = TestHost::new();
        // 实测：CapsLock / *m -> valueID 10 -> RightClick
        let p = ActionPlan::from_legacy(&act(4, Some(10)), &h).unwrap();
        assert_eq!(
            p,
            ActionPlan::MouseAction {
                action: MouseAction::RightClick
            }
        );
    }

    #[test]
    fn type4_bad_value_id_is_error() {
        let h = TestHost::new();
        let r = ActionPlan::from_legacy(&act(4, Some(99)), &h);
        assert!(matches!(r, Err(PlanError::InvalidValue(_))));
    }

    #[test]
    fn type6_send_keys_literal() {
        let h = TestHost::new();
        let mut a = act(6, None);
        a.keys_to_send = Some("{blind}{tab}".into());
        let p = ActionPlan::from_legacy(&a, &h).unwrap();
        assert_eq!(
            p,
            ActionPlan::SendKeys {
                keys: "{blind}{tab}".into()
            }
        );
    }

    #[test]
    fn type6_resolves_format_expression() {
        // 实测：keysToSend = "ahk-expression: Format(\"{}-{}-{}\", A_YYYY, A_MM, A_DD)"
        let h = TestHost::new();
        let mut a = act(6, None);
        a.keys_to_send = Some(r#"ahk-expression: Format("{}-{}-{}", A_YYYY, A_MM, A_DD)"#.into());
        let p = ActionPlan::from_legacy(&a, &h).unwrap();
        assert_eq!(
            p,
            ActionPlan::SendKeys {
                keys: "2026-11-28".into()
            }
        );
    }

    #[test]
    fn type8_builtin_code_is_preserved() {
        let h = TestHost::new();
        let mut a = act(8, None);
        a.ahk_code = Some("CenterAndResizeWindow(1740, 1000)".into());
        let p = ActionPlan::from_legacy(&a, &h).unwrap();
        assert_eq!(
            p,
            ActionPlan::BuiltinCode {
                code: crate::builtincode::BuiltinCode::CenterAndResize {
                    width: 1740,
                    height: 1000
                }
            }
        );
    }

    #[test]
    fn unknown_type_id_is_error() {
        let h = TestHost::new();
        assert_eq!(
            ActionPlan::from_legacy(&act(42, None), &h),
            Err(PlanError::UnknownTypeId(42))
        );
    }

    #[test]
    fn all_nine_type_ids_construct() {
        let h = TestHost::new();
        let cases: Vec<LegacyAction> = vec![
            LegacyAction {
                target: Some("x".into()),
                ..act(1, None)
            },
            act(2, Some(1)),
            act(3, Some(1)),
            act(4, Some(9)),
            LegacyAction {
                remap_to_key: Some("F10".into()),
                ..act(5, None)
            },
            LegacyAction {
                keys_to_send: Some("a".into()),
                ..act(6, None)
            },
            act(7, Some(1)),
            LegacyAction {
                ahk_code: Some("Foo()".into()),
                ..act(8, None)
            },
            act(9, Some(1)),
        ];
        for a in cases {
            let t = a.action_type_id;
            assert!(
                ActionPlan::from_legacy(&a, &h).is_ok(),
                "TypeID {t} 应能构造计划"
            );
        }
    }

    #[test]
    fn injects_input_classification() {
        assert!(ActionPlan::SendKeys { keys: "a".into() }.injects_input());
        assert!(ActionPlan::RemapKey { target: "b".into() }.injects_input());
        assert!(!ActionPlan::ActivateOrRun {
            target: "x".into(),
            args: None,
            win_match: WinMatch::default(),
            run_in_background: false,
            detect_hidden_window: false,
            working_dir: None,
            run_as_admin: false,
        }
        .injects_input());
    }

    #[test]
    fn type2_maps_each_value_id_to_its_own_action() {
        // 🔴 端到端：配置 valueID → 计划里的具体变体。
        // 早期只测了 SystemAction::from_value_id 本身，没有测
        // ActionPlan::from_legacy 的分派 —— 把 TypeID 2 全映射成 LockScreen
        // 测试仍然绿。是变异测试发现的。
        use crate::sysaction::SystemAction;
        let h = TestHost::new();
        let want = [
            (1, SystemAction::LockScreen),
            (2, SystemAction::Sleep),
            (3, SystemAction::Shutdown),
            (4, SystemAction::Reboot),
            (5, SystemAction::SoundControl),
            (6, SystemAction::BrightnessControl),
            (7, SystemAction::RestartExplorer),
            (8, SystemAction::CopySelectedAsPlainText),
            (9, SystemAction::MuteActiveApp),
            (10, SystemAction::ShowActiveProcessInFolder),
        ];
        for (vid, a) in want {
            let p = ActionPlan::from_legacy(&act(2, Some(vid)), &h).unwrap();
            assert_eq!(
                p,
                ActionPlan::SystemAction { action: a },
                "valueID {vid} 应映射到 {a:?}"
            );
        }
    }

    #[test]
    fn type9_maps_each_value_id_to_its_own_action() {
        use crate::sysaction::KeyfluxAction;
        let h = TestHost::new();
        let want = [
            (1, KeyfluxAction::ToggleSuspend),
            (2, KeyfluxAction::Reload),
            (3, KeyfluxAction::Exit),
            (4, KeyfluxAction::OpenSettings),
            (5, KeyfluxAction::EnterSemicolonAbbr),
            (6, KeyfluxAction::EnterCapslockAbbr),
            (7, KeyfluxAction::ToggleCapslock),
            (8, KeyfluxAction::ToggleLock),
        ];
        for (vid, a) in want {
            let p = ActionPlan::from_legacy(&act(9, Some(vid)), &h).unwrap();
            assert_eq!(p, ActionPlan::Keyflux { action: a }, "valueID {vid}");
        }
    }

    #[test]
    fn type2_and_9_unknown_value_ids_are_errors() {
        let h = TestHost::new();
        assert!(ActionPlan::from_legacy(&act(2, Some(11)), &h).is_err());
        assert!(ActionPlan::from_legacy(&act(9, Some(9)), &h).is_err());
    }
}
