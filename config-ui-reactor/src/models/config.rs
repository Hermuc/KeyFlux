//! `data/config.json` 的 DTO。
//!
//! **权威蓝本**：`data/config.json` 的字节契约由**本文件 + `generator/model.rs`** 定义
//! （旧 Go `config-server/internal/script/model/types.go` 与 C# `config-ui-avalonia/Models/ConfigModels.cs`
//! 为移植起点，均已退役 —— Go 后端 `36ccb83`、Avalonia 客户端 `1f3dc9f`；
//! 溯源 `git show 36ccb83^:config-server/internal/script/model/types.go`）。
//!
//! **孪生文件 + 同步检查清单**（多维度优化报告 #2）：
//! 同一份契约在 reactor 里有**三处独立定义**，改任何一处都要**同批**改另两处：
//!
//! | 位置 | 消费方 |
//! |---|---|
//! | 本文件 `models/config.rs` | 面板侧（`app` / `ui` / `services`） |
//! | `generator/model.rs` | 生成端（`generator` / `server`） |
//! | `server/dto.rs` | HTTP wire（`tools/api-parity` 的基线快照对象） |
//!
//! 新增 / 改名 / 调序字段时，三处的 **wire 名与顺序** 必须一致；确实有意的单边差异
//! 须登记进 `models/contract.rs` 的 `GENERATOR_ONLY_WIRE` / `NON_WIRE_ONLY` 白名单。
//! **门禁**：`models/contract.rs` 的对账测试会在任一处漂移时变红（漂移 = 静默丢字段）。
//!
//! 铁律：
//! 1. 字段顺序与 json 名**不得改动**；`*ID` 类键（`parentID` / `actionTypeID` /
//!    `actionValueID` / `windowGroupID`）与 camelCase 推导不同，必须显式 `rename`。
//! 2. 新增字段须在**上述三处 Rust 定义同批**添加（wire 名 / 顺序一致）。旧「Go / C# / Rust
//!    三端同批」的说法已失效：Go 后端与 Avalonia 客户端均已退役，现行真源只有这三份 Rust。
//! 3. `[JsonIgnore]` 的前端专用字段（`IsNew` / `IsEmpty`）在 Rust 用 `#[serde(skip)]`。
//! 4. C# 用「代理属性 + WhenWritingNull」实现 Go 的 `omitempty`：仅
//!    `SelectedEntry.actionValue` / `workingDir` 两处空串需**省略键**，用
//!    `skip_serializing_if = "String::is_empty"` 对齐。

use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;

/// 容忍显式 `null`：映射为 `T::default()`（对应 C# 的 `?? new()` 归一）。
fn de_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// 对应 Go `struct Config`；`GET/PUT /config` 的载荷。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    #[serde(default)]
    pub keymaps: Vec<Keymap>,

    #[serde(default)]
    pub options: Options,

    /// 选中动作单键分发（方案 D）：全链路恒对象。
    #[serde(default)]
    pub selected_action: SelectedAction,

    /// omitempty：文件分组快捷填充数据，缺失时为空列表。
    #[serde(default)]
    pub file_groups: Vec<FileGroup>,

    /// 自定义匹配类型（方案 C7），json tag 与 Go `MatchTypeDTO` 逐字一致。
    #[serde(default)]
    pub match_types: Vec<MatchType>,

    /// omitempty：自定义使用指南页 Markdown，缺失时为 `""`。
    #[serde(default)]
    pub overview_doc_md: String,
}

/// 对应 Go `struct Keymap`。单个键盘映射（一页按键矩阵）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Keymap {
    #[serde(default)]
    pub id: i32,

    #[serde(default)]
    pub name: String,

    #[serde(default)]
    pub enable: bool,

    #[serde(default)]
    pub hotkey: String,

    /// json tag 为 `parentID`（非 `parentId`）。
    #[serde(default, rename = "parentID")]
    pub parent_id: i32,

    #[serde(default)]
    pub delay: i32,

    #[serde(default)]
    pub disable_at: String,

    /// 前端专用标记（对应 Vue `Keymap.isNew`，不参与序列化）。
    #[serde(skip)]
    pub is_new: bool,

    /// 按键 -> 动作列表（键如 `"a"`、`"*1"`）。
    ///
    /// ⚠️ Rust 侧用 `BTreeMap`（有序）而非 C# 的哈希表：Go 侧反序列化到 `map`、
    /// 生成期迭代顺序本就随机，故语义等价，但能让我们产出的 JSON **逐字节可复现**。
    #[serde(default)]
    pub hotkeys: BTreeMap<String, Vec<Action>>,
}

/// 对应 Go `struct SelectedAction`。选中动作单键分发（方案 D）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectedAction {
    #[serde(default)]
    pub hotkey: String,

    #[serde(default)]
    pub enable: bool,

    /// 划词翻译配置。None = 未配置（旧配置无此节点；保存时省略，保持字节不变）。
    ///
    /// 🔴 这个字段必须进模型：`PUT /config` 是**整对象**落盘，模型没有的字段
    /// 会被静默丢弃 —— 少了它，用户在设置面板点一次保存，翻译密钥就没了。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translate: Option<TranslateConfig>,

    /// B 站视频打开方式策略。None = 未配置（缺省 = BV 号优先 PiliPlus，AV 号走系统默认）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_bilibili: Option<OpenBilibiliConfig>,

    /// 有序映射列表（行序 = 匹配优先级）。
    #[serde(default)]
    pub mappings: Vec<SelectedMapping>,
}

/// B 站视频打开方式策略（对应选中动作 `open_bilibili` 的优先应用配置）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenBilibiliConfig {
    /// `"piliplus"` | `"default"`（缺省 = piliplus）。
    #[serde(default)]
    pub prefer_app: String,

    /// `"bv"` | `"all"`（缺省 = bv）。
    #[serde(default)]
    pub applies_to: String,
}
/// 划词翻译配置（对应引擎 `kf_core::translate::TranslateConfig`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranslateConfig {
    /// `"baidu"` | `"caiyun"` | `"youdao"`。
    #[serde(default)]
    pub provider: String,

    /// 单次最大字符数。
    #[serde(default)]
    pub max_chars: u32,

    /// 网络超时（毫秒）。
    #[serde(default)]
    pub timeout_ms: u32,

    /// 百度凭据。
    #[serde(default)]
    pub baidu: TranslateBaidu,

    /// 彩云凭据。
    #[serde(default)]
    pub caiyun: TranslateCaiyun,

    /// 有道凭据。
    #[serde(default)]
    pub youdao: TranslateYoudao,

    /// OpenAI 兼容 AI 配置。
    #[serde(default)]
    pub openai: TranslateOpenAi,
}

/// 百度翻译凭据。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranslateBaidu {
    #[serde(default)]
    pub appid: String,
    #[serde(default)]
    pub key: String,
}

/// 彩云小译凭据。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranslateCaiyun {
    #[serde(default)]
    pub token: String,
}

/// 有道智云凭据。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranslateYoudao {
    #[serde(default)]
    pub app_key: String,
    #[serde(default)]
    pub app_secret: String,
}

/// OpenAI 兼容 AI 配置。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranslateOpenAi {
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub model: String,
}

/// 对应 Go `struct SelectedMapping`。一个匹配前提桶。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectedMapping {
    /// `"fileExt"` | `"textType"`。
    #[serde(default)]
    pub match_type: String,

    #[serde(default)]
    pub match_value: String,

    /// 1..9 项，顺序即菜单序号。
    #[serde(default)]
    pub entries: Vec<SelectedEntry>,
}

/// 对应 Go `struct SelectedEntry`。菜单项。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectedEntry {
    /// 行为库 ID（内置 11 个基础动作 ID 或用户行为包 ID）。
    #[serde(default)]
    pub behavior: String,

    /// 命令模板 / 目标值；空串 = 用行为包默认（**空串时省略该键**，对齐 Go omitempty）。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub action_value: String,

    /// 工作目录；空串 = 不设置（**空串时省略该键**）。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub working_dir: String,

    #[serde(default)]
    pub options: RuleOptions,
}

/// 对应 Go `struct RuleOptions`。行为执行三开关。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleOptions {
    #[serde(default)]
    pub copy_to_clipboard: bool,

    #[serde(default)]
    pub clear_selection: bool,

    #[serde(default)]
    pub confirm: bool,
}

/// 对应 Go `struct FileGroup`。文件分组（前端快捷填充数据，引擎不感知）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileGroup {
    /// 分组标识（英文，如 `image`）。
    #[serde(default)]
    pub name: String,

    /// 中文显示名（如 `图片`）。
    #[serde(default)]
    pub label: String,

    /// 后缀列表（不含点，如 `["jpg","jpeg"]`）。
    #[serde(default)]
    pub exts: Vec<String>,
}

/// 对应 Go `struct MatchRule`：自定义文本类型的判定谓词。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchRule {
    /// 算子 `equals`/`prefix`/`suffix`/`contains`（仅 ASCII 大小写不敏感）。
    #[serde(default)]
    pub op: String,

    /// 算子右值（Trim 非空，长度 ≤ 256）。
    #[serde(default)]
    pub value: String,
}

/// 对应 Go `struct MatchType`：自定义匹配类型（`kind = text | fileExt`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchType {
    /// 稳定标识 `^[a-z][a-z0-9_]{0,23}$`；引用命名空间 `type:<id>`。
    #[serde(default)]
    pub id: String,

    /// 用户数据（不进 i18n）；缺省回退显示 id。
    #[serde(default)]
    pub label: String,

    /// 可选英文显示名（面板仅中文，不再显示）。
    #[serde(default)]
    pub label_en: String,

    /// `"text"` | `"fileExt"`。
    #[serde(default)]
    pub kind: String,

    /// `kind = text` 必填：判定谓词清单（≥1 条，OR 语义）。
    #[serde(default)]
    pub rules: Vec<MatchRule>,

    /// `kind = fileExt` 时使用。
    #[serde(default)]
    pub exts: Vec<String>,

    /// 展示序。
    #[serde(default)]
    pub order: i32,
}

/// 对应 Go `struct Action`。按键绑定的单个动作。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Action {
    /// json tag 为 `windowGroupID`。
    #[serde(default, rename = "windowGroupID")]
    pub window_group_id: i32,

    /// json tag 为 `actionTypeID`（C# 属性名为 TypeId）。
    #[serde(default, rename = "actionTypeID")]
    pub type_id: i32,

    #[serde(default)]
    pub comment: String,

    #[serde(default)]
    pub hotkey: String,

    #[serde(default)]
    pub keys_to_send: String,

    #[serde(default)]
    pub remap_to_key: String,

    /// json tag 为 `actionValueID`。
    #[serde(default, rename = "actionValueID")]
    pub value_id: i32,

    /// 插件动作 ID `<pluginId>.<actionId>`（P7b；仅 typeID 9 有意义）。
    /// 双字段过渡：新保存同时写 `value_id=9`（子类型标记）与本字段，渲染时本字段优先。
    #[serde(default, rename = "actionId")]
    pub action_id: String,

    #[serde(default)]
    pub win_title: String,

    #[serde(default)]
    pub target: String,

    #[serde(default)]
    pub args: String,

    #[serde(default)]
    pub working_dir: String,

    #[serde(default)]
    pub run_as_admin: bool,

    #[serde(default)]
    pub run_in_background: bool,

    #[serde(default)]
    pub detect_hidden_window: bool,

    #[serde(default)]
    pub ahk_code: String,

    /// 前端专用「未配置」哨兵（对应 Vue `Action.isEmpty`，Go 无此字段）。
    #[serde(skip)]
    pub is_empty: bool,
}

/// 对应 Go `struct Options`。全局选项。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Options {
    #[serde(default)]
    pub hide_matrix: bool,

    #[serde(default)]
    pub keyflux_version: String,

    #[serde(default)]
    pub window_groups: Vec<WindowGroup>,

    #[serde(default)]
    pub mouse: Mouse,

    #[serde(default)]
    pub scroll: Scroll,

    #[serde(default)]
    pub command_input_skin: CommandInputSkin,

    #[serde(default)]
    pub startup: bool,

    /// 兼容字段（旧版界面语言码）：面板已固定中文、不再读写，原样透传以保 Go 字节契约。
    #[serde(default)]
    pub language: String,

    #[serde(default)]
    pub key_mapping: String,

    #[serde(default)]
    pub keyboard_layout: String,

    /// Go 侧为指针 + omitempty ⇒ 容忍缺失与显式 `null`。
    #[serde(default, deserialize_with = "de_null_default")]
    pub plugins: PluginsOption,

    /// 同上。
    #[serde(default, deserialize_with = "de_null_default")]
    pub command_font: CommandFontOption,
}

/// 对应 Go `struct CommandFontOption`。命令输入框字体配置段。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandFontOption {
    /// 用户选择的字体文件绝对路径（空 = 未自定义）。
    #[serde(default)]
    pub source_path: String,

    /// 字重档位 `thin`/`light`/`regular`/`semibold`/`bold`。
    #[serde(default)]
    pub weight: String,
}

/// 对应 Go `struct PluginsOption`。插件注册表（只记「已停用」+ 内置墓碑）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginsOption {
    #[serde(default)]
    pub disabled: Vec<String>,
    /// 用户主动删除的**随包内置**插件 ID 墓碑（2026-10-02 P4）。
    /// 🔴 `skip_serializing_if` 与 Go `omitempty` 同构：空（常态）时字段消失，
    /// GET /config 产物对旧基线逐字节等价（裸字段会产生 null vs [] 分歧）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
}

/// 对应 Go `struct WindowGroup`。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowGroup {
    #[serde(default)]
    pub id: i32,

    #[serde(default)]
    pub name: String,

    #[serde(default)]
    pub value: String,

    #[serde(default)]
    pub condition_type: i32,
}

/// 对应 Go `struct Mouse`。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mouse {
    #[serde(default)]
    pub keep_mouse_mode: bool,

    #[serde(default)]
    pub show_tip: bool,

    #[serde(default)]
    pub tip_symbol: String,

    #[serde(default)]
    pub delay1: String,

    #[serde(default)]
    pub delay2: String,

    #[serde(default)]
    pub fast_single: String,

    #[serde(default)]
    pub fast_repeat: String,

    #[serde(default)]
    pub slow_single: String,

    #[serde(default)]
    pub slow_repeat: String,
}

/// 对应 Go `struct Scroll`。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Scroll {
    #[serde(default)]
    pub delay1: String,

    #[serde(default)]
    pub delay2: String,

    #[serde(default)]
    pub once_line_count: String,
}

/// 对应 Go `struct CommandInputSkin`（18 个字段均为字符串）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandInputSkin {
    #[serde(default)]
    pub background_color: String,
    #[serde(default)]
    pub background_opacity: String,
    #[serde(default)]
    pub border_width: String,
    #[serde(default)]
    pub border_color: String,
    #[serde(default)]
    pub border_opacity: String,
    #[serde(default)]
    pub border_radius: String,
    #[serde(default)]
    pub corner_color: String,
    #[serde(default)]
    pub corner_opacity: String,
    #[serde(default)]
    pub gridline_color: String,
    #[serde(default)]
    pub gridline_opacity: String,
    #[serde(default)]
    pub key_color: String,
    #[serde(default)]
    pub key_opacity: String,
    #[serde(default)]
    pub hide_animation_duration: String,
    #[serde(default)]
    pub window_y_pos: String,
    #[serde(default)]
    pub window_width: String,
    #[serde(default)]
    pub window_shadow_color: String,
    #[serde(default)]
    pub window_shadow_opacity: String,
    #[serde(default)]
    pub window_shadow_size: String,
}
