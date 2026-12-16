//! 旧版 `config.json` 的解析模型。
//!
//! 字段名一律用 `snake_case`，通过 `#[serde(rename = ...)]` 映射到 JSON 的 camelCase。
//! 所有可选字段带 `#[serde(default)]` —— 缺失即默认，永不失败。

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// 一份完整的旧版配置。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LegacyConfig {
    /// 模式列表（实测生产配置 16 个）
    #[serde(default)]
    pub keymaps: Vec<LegacyKeymap>,
    /// 全局选项
    #[serde(default)]
    pub options: Options,
    /// 文件分组（`KeyFlux-compiled` 版独有，仓库版无）
    #[serde(default, rename = "fileGroups")]
    pub file_groups: Vec<FileGroup>,
    /// 选中动作配置（结构未完全确认，原样保留）〔待确认〕
    #[serde(default, rename = "selectedAction")]
    pub selected_action: serde_json::Value,
    /// 原始 JSON —— 保留所有未建模字段，保证零信息丢失
    #[serde(skip)]
    pub raw: serde_json::Value,
}

/// 一个模式（对应 AHK `Keymap`）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LegacyKeymap {
    /// 模式 ID
    #[serde(default)]
    pub id: Option<i64>,
    /// 模式名（如 `CapsLock`、`J 模式`）
    #[serde(default)]
    pub name: String,
    /// 是否启用
    #[serde(default = "default_true")]
    pub enable: bool,
    /// 引导键（如 `*CapsLock`）；特殊值 `customHotkeys`/`capslockAbbr`/`semicolonAbbr`/`settings`
    #[serde(default)]
    pub hotkey: String,
    /// 父模式 ID
    #[serde(default, rename = "parentID")]
    pub parent_id: Option<i64>,
    /// 延迟（毫秒）。实测 JSON 类型为 int。
    #[serde(default)]
    pub delay: Option<i64>,
    /// 在哪些窗口禁用
    #[serde(default, rename = "disableAt")]
    pub disable_at: Option<String>,
    /// 子热键表：键名 → 动作列表（同名键可有多个条件分支）
    #[serde(default)]
    pub hotkeys: BTreeMap<String, Vec<LegacyAction>>,
}

fn default_true() -> bool {
    true
}

/// 一个动作配置项（对应 AHK 的 `actionTypeID` 分派）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LegacyAction {
    /// 窗口组 ID（实测全为 0 = 不使用窗口组）
    #[serde(default, rename = "windowGroupID")]
    pub window_group_id: i32,
    /// 动作类型 1..=9，见 `config-ui-reactor/src/generator/actions.rs`
    #[serde(default, rename = "actionTypeID")]
    pub action_type_id: i64,
    /// 动作子类型（TypeID 4 的鼠标方向、TypeID 2 的系统动作等）
    #[serde(default, rename = "actionValueID")]
    pub action_value_id: Option<i64>,
    /// 注释（常为 `label:N` 占位）
    #[serde(default)]
    pub comment: Option<String>,
    /// 窗口匹配条件（AHK winTitle 语法）
    #[serde(default, rename = "winTitle")]
    pub win_title: Option<String>,
    /// TypeID 1：目标程序/路径（可能是 `ahk-expression:` 前缀）
    #[serde(default)]
    pub target: Option<String>,
    /// TypeID 1：命令行参数
    #[serde(default)]
    pub args: Option<String>,
    /// TypeID 6：要发送的按键序列（可能是 `ahk-expression:` 前缀）
    #[serde(default, rename = "keysToSend")]
    pub keys_to_send: Option<String>,
    /// TypeID 5：重映射目标键
    #[serde(default, rename = "remapToKey")]
    pub remap_to_key: Option<String>,
    /// TypeID 5：是否在 HotIf 上下文内重映射（`remapInHotIf`）。
    ///
    /// # 🔴 这个字段曾经缺失（2026-11-29 审计 T5-04）
    ///
    /// 生成端 `model.rs:110` 与 `actions.rs:262-266` 用它二选一：
    ///
    /// ```text
    /// let func = if action.remap_in_hot_if { "RemapInHotIf" } else { "RemapKey" };
    /// ```
    ///
    /// 字段缺失的后果：用户在面板里勾了「在 HotIf 内重映射」，
    /// 生成端会写出 `km.RemapInHotIf(...)`，但 Rust 引擎解析配置时**丢掉了这个标志**，
    /// 于是按普通 remap 执行 —— 勾选**静默无效**。
    ///
    /// 与 `conditionType`（HK-07）是同一类坑：字段没建模，配置里的值到不了执行层。
    ///
    /// 实测 `data/config.json`：248 个动作**全部没有**这个字段，所以当前无影响。
    /// 补齐是为了让面板勾选真的生效，不是因为有人在用。
    #[serde(default, rename = "remapInHotIf")]
    pub remap_in_hot_if: bool,
    /// TypeID 8：内联 AHK 代码
    #[serde(default, rename = "ahkCode")]
    pub ahk_code: Option<String>,
    /// TypeID 9：插件动作 ID，格式 `<pluginId>.<actionId>`（P7b 双字段过渡）。
    ///
    /// # 🔴 这个字段曾经缺失（2026-11-29 审计 T9-01）
    ///
    /// 生成端 `model.rs:90-91` 与 `actions.rs:407-417` 明确以它为**首选**判据：
    /// 非空时渲染成 `PluginAction("<pluginId>", "<actionId>")`，`valueID` 只是
    /// 「这是插件动作」的旧式标记。
    ///
    /// 缺字段的后果是 **serde 静默丢弃** ⇒ `actionplan` 只看 `valueID` ⇒ 落到
    /// `KeyfluxAction::from_value_id(9)` ⇒ 返回 `None` ⇒ `PlanError::InvalidValue`
    /// ⇒ 用户配的插件动作热键**完全没反应**，且日志只写「invalid valueID 9」，
    /// 看不出真因。
    ///
    /// 空串不出场（生成端 `skip_serializing_if`），所以 `#[serde(default)]` 足够。
    #[serde(default, rename = "actionId")]
    pub action_id: String,
    /// TypeID 1：工作目录。
    ///
    /// # 对应 AHK `type1_activate_or_run.ahk:73-74`
    /// ```ahk
    /// workingDir := workingDir ? workingDir : A_WorkingDir
    /// RunPrograms(target, args, workingDir, admin, runInBackground)
    /// ```
    ///
    /// 空串时回退到 `A_WorkingDir`（引擎自己的工作目录）——
    /// 这个回退在 `actionplan` 里做，不在这里：本结构只忠实记录配置值，
    /// 让「配置里没写」与「配置里写了空串」保持可区分。
    #[serde(default, rename = "workingDir")]
    pub working_dir: Option<String>,
    /// TypeID 1：是否以管理员身份启动。
    ///
    /// 对应 AHK `Programs.ahk:163-164` 的 `if (admin) runAsAdmin(...)`，
    /// 底层是 `Run("*RunAs " target)` ⇒ `ShellExecuteW` 的 verb 传 `runas`。
    #[serde(default, rename = "runAsAdmin")]
    pub run_as_admin: bool,
    /// TypeID 1：是否检测隐藏窗口
    #[serde(default, rename = "detectHiddenWindow")]
    pub detect_hidden_window: bool,
    /// TypeID 1：是否后台运行
    #[serde(default, rename = "runInBackground")]
    pub run_in_background: bool,
    /// 触发条件类型（0 = 无守卫；1..=5 语义同 `MatchWinTitleCondition`）。
    ///
    /// 对应 AHK `KeymapManager.ahk:31` 的 `conditionType := winTitle ? 3 : 0`
    /// 与 `CommandResolver.ahk:14` 的注释：「0 = 无守卫; 1-5 语义同
    /// MatchWinTitleCondition」。
    ///
    /// # 🔴 这个字段曾经缺失，后果是「错误生效」而非「不生效」
    ///
    /// 实测生产配置：259 个动作的 `windowGroupID` 全是 0，`conditionType` 只出现在
    /// `options.windowGroups` 里，**当前没有任何动作依赖守卫**，所以缺它无害。
    ///
    /// 但用户一旦在设置面板给某动作设了窗口条件：
    ///   - 缺字段 → serde 静默丢弃 → 动作在**所有**窗口触发
    ///   - 用户看到「我只设了 Chrome 生效，结果哪儿都生效」
    ///
    /// 这类「多做」比「不做」更难发现，所以即使当前不触发也要建模。
    #[serde(default, rename = "conditionType")]
    pub condition_type: i64,
}

impl LegacyAction {
    /// 可直接展示给用户看的一句动作描述（候选列表右侧的备注）。
    ///
    /// `comment` 是配置里唯一的自由文本描述字段。历史配置里它可能是
    /// `label:N` 占位符（设置面板保存时会消解成文案，见
    /// `config-ui-reactor/src/server/comment_resolve.rs`）。**未消解的占位符
    /// 不显示** —— 候选右侧出现 `label:19` 比空白更糟。
    pub fn display_note(&self) -> Option<&str> {
        let comment = self.comment.as_deref()?.trim();
        if comment.is_empty() || comment.starts_with("label:") {
            return None;
        }
        Some(comment)
    }
}

/// 全局选项。只建模重构需要的部分。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Options {
    /// 窗口组定义（实测 4 个，但 `windowGroupID` 引用全为 0）
    #[serde(default, rename = "windowGroups")]
    pub window_groups: Vec<WindowGroup>,
    /// 鼠标速度参数
    #[serde(default)]
    pub mouse: MouseOptions,
    /// 滚轮参数
    #[serde(default)]
    pub scroll: ScrollOptions,
    /// 语言
    #[serde(default)]
    pub language: String,
    /// 配置版本
    #[serde(default, rename = "keyfluxVersion")]
    pub version: String,
    /// 自定义匹配类型表（SA-12）：`id` → 定义。
    ///
    /// # 🔴 这个字段曾经缺失（2026-11-29 审计 SA-12）
    ///
    /// 用户在设置面板建一个「自定义文本类型」（比如「网盘链接」），
    /// 再把映射条件写成 `type:netdisk`。生成端会把它渲染进配置；
    /// 但 Rust 引擎没有这个字段 ⇒ 表为空 ⇒ `type:netdisk` 解析不到
    /// ⇒ **该映射永远不命中**。
    ///
    /// 表现是「配了却不生效」，用户无从判断是自己写错了还是程序不支持。
    ///
    /// 实测 `data/config.json` 当前没有这个键，所以是潜伏缺陷。
    /// 用 `BTreeMap` 保持顺序稳定（日志与测试可复现）。
    #[serde(default, rename = "customMatchTypes")]
    pub custom_match_types: std::collections::BTreeMap<String, CustomMatchTypeDef>,
    /// 插件开关表（`options.plugins`）。
    ///
    /// 面板的插件页把「停用」的插件 id 写进 `plugins.disabled`；
    /// 引擎据此跳过加载与自动轮询。配置里该字段可能是 `null`，
    /// 用 `Option` 建模以免反序列化失败。
    #[serde(default)]
    pub plugins: PluginsOptions,
}

/// `options.plugins` 的模型。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PluginsOptions {
    /// 已停用的插件 id（`null` = 未停用任何插件）。
    #[serde(default)]
    pub disabled: Option<Vec<String>>,
}

impl PluginsOptions {
    /// 已停用的插件 id 列表（`null` 视为空）。
    pub fn disabled_ids(&self) -> &[String] {
        self.disabled.as_deref().unwrap_or(&[])
    }

    /// 某插件是否被停用（大小写不敏感）。
    pub fn is_disabled(&self, id: &str) -> bool {
        self.disabled_ids()
            .iter()
            .any(|x| x.eq_ignore_ascii_case(id))
    }
}

/// 自定义匹配类型定义（配置里的 `options.customMatchTypes.<id>`）。
///
/// 字段名与生成端 `model.rs` 对齐：`kind` / `rules` / `exts`。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CustomMatchTypeDef {
    /// `"text"` 或 `"file"`。
    #[serde(default)]
    pub kind: String,
    /// 文本规则（`kind == "text"` 时使用）。
    #[serde(default)]
    pub rules: Vec<CustomMatchRuleDef>,
    /// 后缀列表（`kind == "file"` 时使用）。
    #[serde(default)]
    pub exts: Vec<String>,
}

/// 一条自定义匹配规则。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CustomMatchRuleDef {
    /// 算子：`equals` / `prefix` / `suffix` / `contains`。
    #[serde(default)]
    pub op: String,
    /// 比较值。
    #[serde(default)]
    pub value: String,
}

/// 窗口组定义。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WindowGroup {
    /// 组 ID（-1 = 排除组）
    #[serde(default)]
    pub id: i32,
    /// 显示名
    #[serde(default)]
    pub name: String,
    /// 匹配规则（多行，每行一个 winTitle）
    #[serde(default)]
    pub value: Option<String>,
}

/// 鼠标参数（实测 `options.mouse`）。
///
/// 🔴 **注意**：配置里所有数值字段都是**字符串**（如 `"fastSingle": "110"`），
/// 因为它们是设置面板输入框的原始文本。用 `i32` 接会导致整份配置解析失败。
/// 用 `MouseOptions::fast_speed` 等便捷方法取数值。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MouseOptions {
    /// 执行后是否保持鼠标模式（bool）
    #[serde(default, rename = "keepMouseMode")]
    pub keep_mouse_mode: bool,
    /// 是否在鼠标模式里显示跟随提示窗（`showTip`）。
    ///
    /// # 对应 AHK `templates/keyflux.tmpl:66`
    /// ```ahk
    /// mouseTip := {{ if .Options.Mouse.ShowTip }}InputTipWindow("..."){{ else }}false{{ end }}
    /// ```
    ///
    /// 🔴 **生产配置实测为 `false`** —— 用户从未开启这个提示。
    /// 实现它是为了覆盖配置能力，不是因为有用户在用。
    #[serde(default, rename = "showTip")]
    pub show_tip: bool,
    /// 提示窗里显示的符号（`tipSymbol`，生产配置是 `🐶`）。
    ///
    /// 注意：AHK 的 `mouseTip.Show()` **不带参数**（`KeymapManager.ahk:504,511`），
    /// 所以提示窗始终显示这个符号，**不显示当前档位**。
    /// 审计说的「显示当前档位」是误读。
    #[serde(default = "d_tip_symbol", rename = "tipSymbol")]
    pub tip_symbol: String,
    /// 快速档单次移动像素（**字符串**）
    #[serde(default = "d_fast_single", rename = "fastSingle")]
    pub fast_single: String,
    /// 快速档重复移动像素（**字符串**）
    #[serde(default = "d_fast_repeat", rename = "fastRepeat")]
    pub fast_repeat: String,
    /// 慢速档单次移动像素（**字符串**）
    #[serde(default = "d_slow_single", rename = "slowSingle")]
    pub slow_single: String,
    /// 慢速档重复移动像素（**字符串**）
    #[serde(default = "d_slow_repeat", rename = "slowRepeat")]
    pub slow_repeat: String,
    /// 首次重复前等待（秒，**字符串**）
    #[serde(default = "d_delay1", rename = "delay1")]
    pub delay1: String,
    /// 后续重复间隔（秒，**字符串**）
    #[serde(default = "d_delay2", rename = "delay2")]
    pub delay2: String,
}

impl Default for MouseOptions {
    fn default() -> Self {
        Self {
            keep_mouse_mode: false,
            show_tip: false,
            tip_symbol: d_tip_symbol(),
            fast_single: d_fast_single(),
            fast_repeat: d_fast_repeat(),
            slow_single: d_slow_single(),
            slow_repeat: d_slow_repeat(),
            delay1: d_delay1(),
            delay2: d_delay2(),
        }
    }
}

/// 鼠标单步位移的合法范围（像素）。
///
/// 下界 1：0 等于「按键没反应」，用户会以为坏了。
/// 上界 1000：超过任何屏幕的单边像素数，再大只会让光标飞出边界。
pub const MIN_STEP_PX: i32 = 1;
/// 见 [`MIN_STEP_PX`]。
pub const MAX_STEP_PX: i32 = 1000;

/// 重复延迟的合法范围（秒）。
///
/// 下界 1ms：0 会让重复循环空转（`sleep(0)` 不真正让出）。
/// 上界 5s：再长用户会以为热键卡死。
pub const MIN_DELAY_S: f64 = 0.001;
/// 见 [`MIN_DELAY_S`]。
pub const MAX_DELAY_S: f64 = 5.0;

impl MouseOptions {
    /// 解析为 [`crate::mouse::MouseSpeed`]。
    ///
    /// # 🔴 解析失败**和**越界值都回落到默认值（2026-12-02 自查补）
    ///
    /// 第一版只处理「解析失败」（`unwrap_or`），实测发现越界值会被直接接受：
    ///
    /// ```text
    /// fastSingle="-999"   => fast=(single_px=-999, repeat_px=-1)
    /// fastSingle="999999" => fast=(single_px=999999, repeat_px=999999)
    /// ```
    ///
    /// 这些值直接进 `SetCursorPos` 的位移量（`winexec.rs:3094`）——
    /// 负位移让鼠标往反方向跳，999999 让光标飞出屏幕。
    /// 设置面板也只是原样存字符串（`state.rs:507`），不做范围校验。
    ///
    /// 所以钳制必须在这里做。上下界取「能正常用」的宽范围，
    /// 不是「常见值」——避免误伤用户刻意的慢速/快速设置。
    pub fn speed(&self, fast: bool) -> crate::mouse::MouseSpeed {
        let (s, r) = if fast {
            (&self.fast_single, &self.fast_repeat)
        } else {
            (&self.slow_single, &self.slow_repeat)
        };
        // 像素位移：1..=1000。0 等于「按键没反应」，>1000 会飞出任何屏幕。
        let clamp_px = |raw: &str, dflt: i32| -> i32 {
            raw.parse::<i32>()
                .map(|v| v.clamp(MIN_STEP_PX, MAX_STEP_PX))
                .unwrap_or(dflt)
        };
        // 延迟：0.001..=5.0 秒。0 会让重复循环空转，>5 用户以为卡死。
        let clamp_delay = |raw: &str, dflt: f64| -> f64 {
            raw.parse::<f64>()
                .map(|v| {
                    if v.is_finite() {
                        v.clamp(MIN_DELAY_S, MAX_DELAY_S)
                    } else {
                        dflt
                    }
                })
                .unwrap_or(dflt)
        };
        crate::mouse::MouseSpeed {
            single_px: clamp_px(s, if fast { 110 } else { 10 }),
            repeat_px: clamp_px(r, if fast { 70 } else { 13 }),
            delay1_s: clamp_delay(&self.delay1, 0.13),
            delay2_s: clamp_delay(&self.delay2, 0.01),
        }
    }
}

/// `tipSymbol` 的默认值。
///
/// 用 `🐶` 而不是空串：生产配置就是它（`options.mouse.tipSymbol`）。
/// 空串会让提示窗显示成一个空白小方块，看起来像窗口没画好。
fn d_tip_symbol() -> String {
    "🐶".into()
}
fn d_fast_single() -> String {
    "110".into()
}
fn d_fast_repeat() -> String {
    "70".into()
}
fn d_slow_single() -> String {
    "10".into()
}
fn d_slow_repeat() -> String {
    "13".into()
}
fn d_delay1() -> String {
    "0.13".into()
}
fn d_delay2() -> String {
    "0.01".into()
}

/// 滚轮参数。数值同样是**字符串**。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScrollOptions {
    /// 首次重复前等待（**字符串**）
    #[serde(default = "d_scroll_delay1", rename = "delay1")]
    pub delay1: String,
    /// 后续重复间隔（**字符串**）
    #[serde(default = "d_scroll_delay2", rename = "delay2")]
    pub delay2: String,
    /// 每格滚动行数（**字符串**）
    #[serde(default = "d_once_line", rename = "onceLineCount")]
    pub once_line_count: String,
}

impl Default for ScrollOptions {
    fn default() -> Self {
        Self {
            delay1: d_scroll_delay1(),
            delay2: d_scroll_delay2(),
            once_line_count: d_once_line(),
        }
    }
}

impl ScrollOptions {
    /// 首次重复前等待毫秒（`"0.2"` → 200）。
    ///
    /// 🔴 AHK 里是 `"T0.2"`，单位**秒**；`KeyWait` 的 T 选项按秒解释。
    ///
    /// # 🔴 越界值必须钳制（2026-12-02 自查补，与 MouseOptions 同批）
    ///
    /// 第一版只处理解析失败。实测 `delay1="-5.0"` 会得到
    /// `(-5.0 * 1000.0).round() as u64` —— **负数转 u64 会回绕成巨大值**，
    /// 等于「滚轮卡死几分钟」。
    ///
    /// 用 `f64` 钳制再转整数，避免回绕。
    pub fn delay1_ms(&self) -> u64 {
        clamp_delay_ms(&self.delay1, 0.2)
    }

    /// 后续重复间隔毫秒（`"0.03"` → 30）。
    ///
    /// 见 [`Self::delay1_ms`] 的越界说明。
    pub fn delay2_ms(&self) -> u64 {
        clamp_delay_ms(&self.delay2, 0.03)
    }

    /// 每格滚动行数（解析失败回落 1）。
    ///
    /// 越界钳到 1..=100：0 会让滚轮「滚了没反应」，>100 一格跳过一个屏幕。
    pub fn once_line_count_value(&self) -> i32 {
        self.once_line_count
            .parse::<i32>()
            .map(|v| v.clamp(1, 100))
            .unwrap_or(1)
    }
}

/// 把秒字符串钳到 `[MIN_DELAY_S, MAX_DELAY_S]` 再转毫秒。
///
/// 抽成函数是因为 `MouseOptions` 与 `ScrollOptions` 有同一类坑：
/// **先钳制、再转整数**。反过来（先转再钳）在负数上会回绕。
fn clamp_delay_ms(raw: &str, dflt_s: f64) -> u64 {
    let secs = raw
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .unwrap_or(dflt_s);
    let clamped = secs.clamp(MIN_DELAY_S, MAX_DELAY_S);
    (clamped * 1000.0).round() as u64
}

fn d_scroll_delay1() -> String {
    "0.2".into()
}
fn d_scroll_delay2() -> String {
    "0.03".into()
}
fn d_once_line() -> String {
    "1".into()
}
/// 文件分组（`KeyFlux-compiled` 版独有）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FileGroup {
    /// 内部名
    #[serde(default)]
    pub name: String,
    /// 显示名
    #[serde(default)]
    pub label: String,
    /// 扩展名列表（不含点）
    #[serde(default)]
    pub exts: Vec<String>,
}

impl LegacyConfig {
    /// 取出「缩写命令」表：`Command` 模式的 hotkeys。
    ///
    /// # 为什么按模式名而不是 id
    ///
    /// 实测生产配置里 `Command` 的 id 是 13，但 id 是配置里的可变字段
    /// （用户可以在设置面板里删改模式）。模式名是生成器写进
    /// `CommandResolver.Register` 的语义标识，更稳定。
    ///
    /// 若存在多个同名模式，取第一个启用的 —— 与 `KeymapManager` 的
    /// 单实例语义一致。
    ///
    /// # 与 `Abbreviation` 模式的区分
    ///
    /// 🔴 `Abbreviation` 模式**不是**命令框缩写：它是普通热键表
    /// （`dk`→插入 `{}`、`i love nia`→文本替换），走的是热键路径而非
    /// 命令框路径。混淆这两个会让命令框误拦截普通打字。
    /// 两个缩写模式的命令表，带作用域：`(scope, command, actions)`。
    ///
    /// # 为什么需要它
    ///
    /// 缩写有两个入口，引导键不同、作用域也不同：
    ///
    /// | 模式名 | `hotkey` | 作用域 | 进入动作 |
    /// |---|---|---|---|
    /// | `Command` | `capslockAbbr` | `capslock` | `EnterCapslockAbbr` |
    /// | `Abbreviation` | `semicolonAbbr` | `semicolon` | `EnterSemicolonAbbr` |
    ///
    /// 只读 `Command` 会让分号缩写全部丢失 —— 生产配置里那是 18 条。
    /// 作用域名与 `CommandResolver.ahk:24` 的 `scope` 取值一致。
    pub fn abbr_mode_hotkeys(&self) -> Vec<(&'static str, String, Vec<LegacyAction>)> {
        const ABBR_MODES: &[(&str, &str)] =
            &[("Command", "capslock"), ("Abbreviation", "semicolon")];
        let mut out = Vec::new();
        for (mode_name, scope) in ABBR_MODES {
            if let Some(k) = self
                .keymaps
                .iter()
                .find(|k| k.enable && k.name == *mode_name)
            {
                for (cmd, acts) in &k.hotkeys {
                    out.push((*scope, cmd.clone(), acts.clone()));
                }
            }
        }
        out
    }

    pub fn command_mode_hotkeys(&self) -> Vec<(String, Vec<LegacyAction>)> {
        self.keymaps
            .iter()
            .find(|k| k.enable && k.name == "Command")
            .map(|k| {
                k.hotkeys
                    .iter()
                    .map(|(a, b)| (a.clone(), b.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }
}

impl LegacyConfig {
    /// 从 JSON 字符串解析。**永不 panic**：解析失败返回 `Err`，字段缺失取默认值。
    pub fn from_json(s: &str) -> Result<Self, serde_json::Error> {
        let raw: serde_json::Value = serde_json::from_str(s)?;
        let mut cfg: LegacyConfig = serde_json::from_value(raw.clone())?;
        cfg.raw = raw;
        Ok(cfg)
    }

    /// 找出配置里「引擎不认识」的字段名。
    ///
    /// # 为什么需要这个
    ///
    /// 结构体**没有** `#[serde(deny_unknown_fields)]`（因为 `options` 里有一批
    /// 只被设置面板使用的字段，引擎不该因它们报错）。代价是：
    ///
    /// 用户手改 `config.json` 时若把 `"mouse"` 写成 `"Mouse"` 或 `"mous"`，
    /// serde 会当作「字段缺失」→ 用 `#[serde(default)]` 的默认值 →
    /// **改动静默失效，零报错**。
    ///
    /// 实测（2026-12-02）：
    /// ```text
    /// {"options":{"Mouse":{...}}}  =>  Ok, fastSingle=110（默认值，用户改的被丢了）
    /// {"options":{"mous":{...}}}   =>  Ok, fastSingle=110
    /// ```
    ///
    /// 本函数把这类字段名收集起来，由调用方决定「警告」还是「忽略」。
    /// 只检查**顶层**与 `options` 这一层 —— 深层（每个 keymap / 每个动作）
    /// 的字段数量太多，逐个列出收益低、噪音大。
    pub fn unknown_top_level_fields(&self) -> Vec<String> {
        // 已知字段（与结构体定义保持同步；改动结构体时须同步这里）
        const KNOWN_TOP: &[&str] = &["keymaps", "options", "fileGroups", "selectedAction"];
        const KNOWN_OPTIONS: &[&str] = &[
            "windowGroups",
            "mouse",
            "scroll",
            "language",
            "version",
            "customMatchTypes",
            // 以下只被设置面板使用，引擎不读但**合法**，不算未知
            "hideMatrix",
            "keyfluxVersion",
            "commandInputSkin",
            "startup",
            "keyMapping",
            "keyboardLayout",
            "plugins",
            "commandFont",
        ];

        let mut out = Vec::new();
        let Some(obj) = self.raw.as_object() else {
            return out;
        };
        for k in obj.keys() {
            if !KNOWN_TOP.contains(&k.as_str()) {
                out.push(k.clone());
            }
        }
        if let Some(opts) = obj.get("options").and_then(|v| v.as_object()) {
            for k in opts.keys() {
                if !KNOWN_OPTIONS.contains(&k.as_str()) {
                    out.push(format!("options.{k}"));
                }
            }
        }
        out.sort();
        out
    }

    /// 统计叶子字段总数（用于验收「613 字段」）。
    pub fn count_leaves(&self) -> usize {
        fn walk(v: &serde_json::Value) -> usize {
            match v {
                serde_json::Value::Object(m) => m.values().map(walk).sum(),
                serde_json::Value::Array(a) => a.iter().map(walk).sum(),
                _ => 1,
            }
        }
        walk(&self.raw)
    }

    /// 所有动作的迭代器。
    pub fn all_actions(&self) -> impl Iterator<Item = (&LegacyKeymap, &String, &LegacyAction)> {
        self.keymaps.iter().flat_map(|km| {
            km.hotkeys
                .iter()
                .flat_map(move |(key, acts)| acts.iter().map(move |a| (km, key, a)))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── display_note：候选列表右侧的备注 ──

    fn action_with_comment(comment: Option<&str>) -> LegacyAction {
        LegacyAction {
            comment: comment.map(str::to_string),
            ..Default::default()
        }
    }

    /// 真文案原样返回。
    #[test]
    fn display_note_returns_handwritten_text() {
        assert_eq!(
            action_with_comment(Some("打开 steam")).display_note(),
            Some("打开 steam")
        );
    }

    /// 未消解的 `label:N` 占位符**不显示** —— 候选右侧出现内部记号比空白更糟。
    #[test]
    fn display_note_hides_unresolved_label() {
        assert_eq!(action_with_comment(Some("label:19")).display_note(), None);
    }

    /// 缺字段、空串、纯空白都不算备注。
    #[test]
    fn display_note_is_none_for_blank() {
        assert_eq!(action_with_comment(None).display_note(), None);
        assert_eq!(action_with_comment(Some("")).display_note(), None);
        assert_eq!(action_with_comment(Some("   ")).display_note(), None);
    }

    /// 前后空白会被裁掉（配置里手写的多半带缩进）。
    #[test]
    fn display_note_trims_surrounding_space() {
        assert_eq!(
            action_with_comment(Some("  打开微信  ")).display_note(),
            Some("打开微信")
        );
    }
    #[test]
    fn parses_minimal_config() {
        let cfg = LegacyConfig::from_json(r#"{"keymaps":[],"options":{}}"#).unwrap();
        assert!(cfg.keymaps.is_empty());
    }

    #[test]
    fn missing_fields_use_defaults_not_error() {
        // 只有 keymaps，没有 options / fileGroups / selectedAction
        let cfg = LegacyConfig::from_json(r#"{"keymaps":[{"name":"X","hotkey":"*x"}]}"#).unwrap();
        assert_eq!(cfg.keymaps.len(), 1);
        assert_eq!(cfg.keymaps[0].name, "X");
        assert!(cfg.keymaps[0].enable, "enable 默认应为 true");
        assert_eq!(
            cfg.options.mouse.fast_single, "110",
            "鼠标默认值应来自实测配置（字符串）"
        );
    }

    #[test]
    fn unknown_fields_are_preserved_in_raw() {
        let cfg = LegacyConfig::from_json(r#"{"keymaps":[],"options":{},"futureField":{"a":1}}"#)
            .unwrap();
        assert!(cfg.raw.get("futureField").is_some(), "未知字段必须保留");
    }

    #[test]
    fn numeric_fields_written_as_strings_parse_correctly() {
        // 🔴 这是真实配置的形态：所有数值都是字符串
        // 曾经因为把 fastSingle 声明为 i32 导致整份 61KB 配置解析失败
        let cfg = LegacyConfig::from_json(
            r#"{"keymaps":[],"options":{"mouse":{"fastSingle":"110","fastRepeat":"70","slowSingle":"10","slowRepeat":"13"},"scroll":{"onceLineCount":"1"}}}"#,
        )
        .unwrap();
        assert_eq!(cfg.options.mouse.fast_single, "110");
        assert_eq!(cfg.options.mouse.speed(true).single_px, 110);
        assert_eq!(cfg.options.mouse.speed(false).single_px, 10);
        assert_eq!(cfg.options.scroll.once_line_count_value(), 1);
    }

    #[test]
    fn count_leaves_works() {
        let cfg = LegacyConfig::from_json(r#"{"a":1,"b":{"c":2}}"#).unwrap();
        assert_eq!(cfg.count_leaves(), 2);
    }

    #[test]
    fn invalid_json_returns_err_not_panic() {
        assert!(LegacyConfig::from_json("not json").is_err());
        assert!(LegacyConfig::from_json("{").is_err());
    }
    #[test]
    fn scroll_delays_are_parsed_as_seconds() {
        // 🔴 AHK 里是 `"T0.2"`，KeyWait 的 T 选项按**秒**解释。
        //    直接把 "0.2" 当毫秒会得到 0ms —— 长按会变成无间隔狂发。
        let o = ScrollOptions {
            delay1: "0.2".into(),
            delay2: "0.03".into(),
            once_line_count: "1".into(),
        };
        assert_eq!(o.delay1_ms(), 200);
        assert_eq!(o.delay2_ms(), 30);
    }

    #[test]
    fn scroll_delay1_and_delay2_are_distinct() {
        // 两者若被写成同一个字段，长按节奏会变成等间隔
        let o = ScrollOptions {
            delay1: "0.2".into(),
            delay2: "0.03".into(),
            once_line_count: "1".into(),
        };
        assert_ne!(o.delay1_ms(), o.delay2_ms());
    }

    #[test]
    fn scroll_delays_fall_back_on_garbage() {
        let o = ScrollOptions {
            delay1: "abc".into(),
            delay2: "".into(),
            once_line_count: "x".into(),
        };
        assert_eq!(o.delay1_ms(), 200, "脏数据回落默认 0.2s");
        assert_eq!(o.delay2_ms(), 30, "脏数据回落默认 0.03s");
        assert_eq!(o.once_line_count_value(), 1);
    }

    // ---- abbr_mode_hotkeys：双作用域 ----

    /// 两个缩写模式分别映射到自己的作用域。
    #[test]
    fn abbr_modes_map_to_their_own_scopes() {
        let json = r#"{
            "keymaps": [
                {"id": 1, "name": "Command", "enable": true, "hotkey": "capslockAbbr",
                 "hotkeys": {"cw": [{"actionTypeID": 6, "actionValueID": 0}]}},
                {"id": 2, "name": "Abbreviation", "enable": true, "hotkey": "semicolonAbbr",
                 "hotkeys": {"dq": [{"actionTypeID": 6, "actionValueID": 0}]}}
            ]
        }"#;
        let cfg = LegacyConfig::from_json(json).unwrap();
        let v = cfg.abbr_mode_hotkeys();
        assert!(v.iter().any(|(s, c, _)| *s == "capslock" && c == "cw"));
        assert!(v.iter().any(|(s, c, _)| *s == "semicolon" && c == "dq"));
    }

    /// 🔴 禁用的模式不进表 —— 与 `command_mode_hotkeys` 同口径。
    ///
    /// 生产配置里 `Abbreviation` 就是 `enable=false`（用户关掉了分号缩写），
    /// 所以那 18 条不该被注册。若哪天用户在面板里打开它，这条测试会继续成立。
    #[test]
    fn disabled_abbr_mode_is_excluded() {
        let json = r#"{
            "keymaps": [
                {"id": 2, "name": "Abbreviation", "enable": false, "hotkey": "semicolonAbbr",
                 "hotkeys": {"dq": [{"actionTypeID": 6, "actionValueID": 0}]}}
            ]
        }"#;
        let cfg = LegacyConfig::from_json(json).unwrap();
        assert!(
            cfg.abbr_mode_hotkeys().is_empty(),
            "enable=false 的模式不应产出任何命令"
        );
    }

    /// 🔴 拼错的字段名必须能被检测出来 —— 否则用户改动静默失效。
    ///
    /// # 这条守护什么
    ///
    /// 结构体没有 `deny_unknown_fields`（`options` 里有设置面板专用字段，
    /// 引擎不该因它们报错）。代价是拼写错误会被 serde 当作「字段缺失」，
    /// 用默认值填充，**零报错**。
    ///
    /// 实测（2026-12-02）：
    /// ```text
    /// {"options":{"Mouse":{...}}}  =>  Ok, fastSingle=110（用户改的丢了）
    /// {"options":{"mous":{...}}}   =>  Ok, fastSingle=110
    /// ```
    ///
    /// `unknown_top_level_fields()` 把这些名字收集出来供调用方告警。
    #[test]
    fn misspelled_field_names_are_detected() {
        // 大小写错
        let bad_case = r#"{"keymaps":[],"options":{"Mouse":{"fastSingle":"110"}}}"#;
        let cfg = LegacyConfig::from_json(bad_case).expect("大小写错不应导致解析失败");
        let unknown = cfg.unknown_top_level_fields();
        assert!(
            unknown.contains(&"options.Mouse".to_string()),
            "🔴 大小写错误的字段名必须被报告，实际: {unknown:?}"
        );

        // 拼写错
        let typo = r#"{"keymaps":[],"options":{"mous":{"fastSingle":"110"}}}"#;
        let cfg = LegacyConfig::from_json(typo).expect("拼写错不应导致解析失败");
        let unknown = cfg.unknown_top_level_fields();
        assert!(
            unknown.contains(&"options.mous".to_string()),
            "🔴 拼写错误的字段名必须被报告，实际: {unknown:?}"
        );

        // 正确的配置不应有误报
        let good = r#"{"keymaps":[],"options":{"mouse":{"fastSingle":"110"},"startup":true}}"#;
        let cfg = LegacyConfig::from_json(good).expect("正确配置应解析成功");
        assert!(
            cfg.unknown_top_level_fields().is_empty(),
            "✅ 正确配置不应报未知字段，实际: {:?}",
            cfg.unknown_top_level_fields()
        );
    }

    /// 🔴 越界的鼠标参数必须被钳制 —— 否则光标会反跳或飞出屏幕。
    ///
    /// # 这条守护什么
    ///
    /// 配置里所有数值都是字符串（设置面板输入框原文）。第一版只处理
    /// 「解析失败」（`unwrap_or`），越界值被**直接接受**：
    ///
    /// ```text
    /// fastSingle="-999"   => single_px=-999   （鼠标往反方向跳）
    /// fastSingle="999999" => single_px=999999 （光标飞出屏幕）
    /// ```
    ///
    /// 这些值直接进 `SetCursorPos` 的位移量（`winexec.rs:3094`）。
    /// 设置面板也只存字符串（`state.rs:507`），不做校验 —— 钳制只能在这里。
    #[test]
    fn out_of_range_mouse_values_are_clamped() {
        // (输入, 期望的 single_px, 期望的 repeat_px)
        // 两个字段用**同一个输入**，但各自的默认值不同（110 / 70），
        // 所以解析失败时它们会回落到不同的默认值 —— 这正是要断言的。
        let cases = vec![
            ("110", 110, 110),
            ("-999", MIN_STEP_PX, MIN_STEP_PX),
            ("999999", MAX_STEP_PX, MAX_STEP_PX),
            ("0", MIN_STEP_PX, MIN_STEP_PX),
            ("abc", 110, 70), // 解析失败 -> 各自的默认值
            ("", 110, 70),
        ];
        for (raw, want_single, want_repeat) in cases {
            let json = format!(
                r#"{{"keymaps":[],"options":{{"mouse":{{"fastSingle":"{raw}","fastRepeat":"{raw}"}}}}}}"#
            );
            let cfg = LegacyConfig::from_json(&json).expect("应能解析");
            let sp = cfg.options.mouse.speed(true);
            assert_eq!(
                sp.single_px, want_single,
                "🔴 fastSingle={raw:?} 应钳制到 {want_single}，实际 {}",
                sp.single_px
            );
            assert_eq!(
                sp.repeat_px, want_repeat,
                "🔴 fastRepeat={raw:?} 应钳制到 {want_repeat}，实际 {}",
                sp.repeat_px
            );
        }
    }

    /// 🔴 延迟同理：0 会让重复循环空转，NaN/inf 会让 sleep 行为未定义。
    #[test]
    fn out_of_range_delays_are_clamped() {
        let cases = vec![
            ("0.13", 0.13),
            ("0", MIN_DELAY_S),
            ("-5.0", MIN_DELAY_S),
            ("9999.0", MAX_DELAY_S),
            ("abc", 0.13),
        ];
        for (raw, want) in cases {
            let json = format!(r#"{{"keymaps":[],"options":{{"mouse":{{"delay1":"{raw}"}}}}}}"#);
            let cfg = LegacyConfig::from_json(&json).expect("应能解析");
            let sp = cfg.options.mouse.speed(true);
            assert!(
                (sp.delay1_s - want).abs() < 1e-9,
                "🔴 delay1={raw:?} 应钳制到 {want}，实际 {}",
                sp.delay1_s
            );
        }

        // NaN 必须回落默认值，不能透传（clamp 对 NaN 会 panic）
        let json = r#"{"keymaps":[],"options":{"mouse":{"delay1":"NaN"}}}"#;
        let cfg = LegacyConfig::from_json(json).expect("应能解析");
        let sp = cfg.options.mouse.speed(true);
        assert!(
            sp.delay1_s.is_finite(),
            "🔴 NaN 必须回落默认值，实际 {}",
            sp.delay1_s
        );
    }

    /// 🔴 滚动参数越界必须钳制 —— 负秒数转 u64 会回绕成巨大值。
    ///
    /// # 这条守护什么
    ///
    /// `delay1_ms()` 第一版是 `(s.parse().unwrap_or(0.2) * 1000.0).round() as u64`。
    /// 实测 `delay1="-5.0"` 会算成 `-5000.0`，再 `as u64` ——
    /// **Rust 的 float→int 转换在越界时饱和，负值变 0**，但 `-0.5` 这类
    /// 会变成 0 而不是报错；更糟的是超大正值直接饱和到 u64::MAX。
    ///
    /// 无论哪种，结果都是「滚轮行为完全不对且没有任何报错」。
    /// 正确做法：先在 f64 域钳制，再转整数。
    #[test]
    fn out_of_range_scroll_values_are_clamped() {
        // (输入, 期望 ms)
        let cases = vec![
            ("0.2", 200),
            ("0.03", 30),
            ("-5.0", 1),      // 钳到 MIN_DELAY_S(0.001s) = 1ms
            ("9999.0", 5000), // 钳到 MAX_DELAY_S(5.0s) = 5000ms
            ("abc", 200),     // 解析失败 -> 默认 0.2s
        ];
        for (raw, want) in cases {
            let json = format!(r#"{{"keymaps":[],"options":{{"scroll":{{"delay1":"{raw}"}}}}}}"#);
            let cfg = LegacyConfig::from_json(&json).expect("应能解析");
            let got = cfg.options.scroll.delay1_ms();
            assert_eq!(
                got, want,
                "🔴 scroll.delay1={raw:?} 应钳制到 {want}ms，实际 {got}ms"
            );
        }

        // onceLineCount：0 与负数都会让滚轮「滚了没反应」
        for (raw, want) in [("1", 1), ("0", 1), ("-5", 1), ("999", 100), ("abc", 1)] {
            let json =
                format!(r#"{{"keymaps":[],"options":{{"scroll":{{"onceLineCount":"{raw}"}}}}}}"#);
            let cfg = LegacyConfig::from_json(&json).expect("应能解析");
            let got = cfg.options.scroll.once_line_count_value();
            assert_eq!(
                got, want,
                "🔴 scroll.onceLineCount={raw:?} 应钳制到 {want}，实际 {got}"
            );
        }
    }
}
