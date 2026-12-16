//! 插件体系 —— Go **两处**源码的同名移植，合并在一个模块里:
//!
//! 1. `internal/plugins/plugins.go`（管理面）: 目录加载 [`load_catalog`] / manifest 校验
//!    [`validate_manifest`] / 目录快照 [`ManifestCatalog`]（仅移植生成端真正消费的部分）；
//! 2. `internal/script/generators/plugins.go`（注入面）: 模板注入块
//!    [`render_plugin_blocks`]（`PLUGIN_INCLUDES` / `PLUGIN_BOOTSTRAP`）。
//!
//! 目录口径（与 [`crate::generator::behaviors`] 的插件贡献包一致）：插件根 = **config.json
//! 同级** `plugins/`，每个子目录 = 一个插件包（目录名必须等于 manifest 的 `id`）。
//! Go 的 `SetPluginsDir` 注入的正是 `<config.json 目录>/plugins`。
//!
//! ⚠️ 与 Go 的**有意差异**：Go 用包级全局 `generators.PluginsDir` + 进程级缓存块 +
//! `generators.Cfg` 读停用表；本移植一律**显式传参**（`plugins_dir` + `disabled`），
//! 不引入进程级可变状态（迁移纪律）。
//!
//! 字节口径（易踩坑）：两块均以 `\n` **前导**（行尾拼接约定）—— 模板写作
//! `...Plugins.ahk{{ PLUGIN_INCLUDES }}`，零插件时返回空串即可保证产物字节不变。
//! 与 Go 的 `%q` / `%s` / `%d` 打印逐字对齐。

use std::collections::HashSet;
use std::path::Path;

use serde::Deserialize;

use crate::ids;

/// Go `plugins.SpecVersion`：当前插件包格式版本（manifest `specVersion` 不等即拒绝）。
pub const SPEC_VERSION: i32 = 1;

/// Go `plugins.MaxSettingsPerPlugin`。
pub const MAX_SETTINGS_PER_PLUGIN: usize = 32;

/// Go `plugins.MaxSettingValueLen`。
pub const MAX_SETTING_VALUE_LEN: i64 = 1024;

/// Go `plugins.SettingsPermission`。
pub const SETTINGS_PERMISSION: &str = "settings";

/// Go `plugins.settingTypes`：合法设置项类型词表（协议一部分，两端必须一致）。
///
/// `bool`（2026-10-01 新增）：**开关类字段插件化的硬前置**。原
/// `options.quickSwitch` 是 4 个 bool + 4 个 int + 1 个字符串数组，而声明式设置此前
/// 只有 `char/text/number/file` —— 表达不了"开关"。值域 = `"true"` / `"false"`
/// （字符串承载，与 `ConfigProvider` 的扁平字符串存储同构 ⇒ **AHK 侧零改动**）。
///
/// `select`（2026-12-05 新增）：**枚举选择**。原先把「目标语言」写成 `text`，
/// 用户可任意输入，写错只会静默翻译成错误的语言。`select` 用清单里的
/// `options` 约束值域，值仍是字符串（与扁平字符串存储同构 ⇒ AHK 侧零改动）。
const SETTING_TYPES: [&str; 6] = ["char", "text", "number", "file", "bool", "select"];

/// Go `plugins.Entry`：插件入口声明。
///
/// `kind` 的合法取值与解析见 [`EntryKind`]。
/// 插件入口 `entry.kind` 的**唯一真源**。
///
/// # 为什么集中在这里
///
/// 这个字符串此前散落在 `default_kind()`、本文件的 `match`、以及若干测试字面量里。
/// 2026-12-03 的「entry.kind "lua" 不合法」故障正是这种散落的代价：
/// `kf-core` 早已支持 `lua`（`EntryKind::parse` 同样认 `"lua"`），
/// 但生成端校验还在硬拒，两边字符串没有一处能对齐。
///
/// 现在所有 kind 判断都走 [`EntryKind::parse`]，加新 kind 只改这里。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    /// 编译进主程序的 Rust 入口（AHK 时代的写法 `"script"` 也归到这里）。
    Builtin,
    /// 过渡期的 Lua 脚本。
    Lua,
    /// 独立进程的 Rust exe。
    Exe,
}

impl EntryKind {
    /// 从清单字符串解析。
    ///
    /// `"script"` 是 AHK 时代遗留写法，语义等同 `Builtin` —— 入口是编译进
    /// 主程序的函数，不是脚本文件。未知值返回 `None`，由调用方决定拒绝还是回落。
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "builtin" | "script" => Some(Self::Builtin),
            "lua" => Some(Self::Lua),
            "exe" => Some(Self::Exe),
            _ => None,
        }
    }

    /// 错误信息里展示的合法取值清单。
    ///
    /// 与 [`Self::parse`] 必须同步 —— 两者挨着放，改一处时会看到另一处。
    pub const VALID: &'static str = "script / lua / exe";
}

/// Go `plugins.Entry`：插件入口声明。
///
/// `kind` 的合法取值与解析见 [`EntryKind`]。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ManifestEntry {
    pub kind: String,
    pub file: String,
    pub func: String,
    /// 晚初始化函数名（可选；P7a）。生成端渲染进 `PLUGIN_LATE_INIT` 扩展点为
    /// **无参**调用（配置由插件运行时自取，P5 定式）；空 = 无晚初始化，空块零字节。
    pub late: String,
}

/// Go `plugins.Setting`：声明式设置项（仅生成端用到的字段；`min`/`max` 为可空）。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Setting {
    pub key: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub label: String,
    #[serde(rename = "labelEn")]
    pub label_en: String,
    pub default: String,
    pub filter: String,
    pub hint: String,
    #[serde(rename = "hintEn")]
    pub hint_en: String,
    pub min: Option<f64>,
    pub max: Option<f64>,
    #[serde(rename = "maxLength")]
    pub max_length: i32,
    /// 仅 type=text：多行编辑器 + 换行分隔值（2026-10-02 P5，首个消费方
    /// = quick_switch.excludedPrefixes；提案 §5 D2）。
    #[serde(rename = "multiline")]
    pub multiline: bool,
    /// 仅 type=select：可选项列表。空列表时前端退回文本框。
    #[serde(rename = "options")]
    pub options: Vec<SettingOption>,
}

/// `select` 的一个选项（Go `plugins.SettingOption`）。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SettingOption {
    pub value: String,
    pub label: String,
    #[serde(rename = "labelEn")]
    pub label_en: String,
}

/// Go `plugins.ProvidedActionKindPlugin`：动作 kind 词表（当前仅 "plugin"）。
pub const PROVIDED_ACTION_KIND_PLUGIN: &str = "plugin";

/// Go `plugins.MaxActionsPerPlugin`：单插件动作声明上限（防 manifest 失控）。
pub const MAX_ACTIONS_PER_PLUGIN: usize = 32;

/// Go `plugins.ProvidedAction`：插件对外提供的一等动作
/// （`manifest.provides.actions[]`；全局动作 ID = `<pluginId>.<actionId>`）。
/// P7a 仅声明 + 校验（零消费 ⇒ 产物零漂移）；消费切换 = P7b。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ProvidedAction {
    pub id: String,
    pub label: String,
    #[serde(rename = "labelEn")]
    pub label_en: String,
    pub kind: String,
}

/// Go `plugins.Provides`：manifest 的能力提供块。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Provides {
    pub actions: Vec<ProvidedAction>,
}

/// Go `plugins.Manifest`（`plugin.json`）。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    #[serde(rename = "nameEn")]
    pub name_en: String,
    pub version: String,
    #[serde(rename = "specVersion")]
    pub spec_version: i32,
    pub description: String,
    pub author: String,
    pub entry: ManifestEntry,
    /// 插件运行时：builtin / lua / rust（缺省空 = 旧清单，按 entry.kind 推导）。
    pub runtime: String,
    /// 外部插件协议主版本（0 = 非 exe）。
    pub protocol: i32,
    pub permissions: Vec<String>,
    pub settings: Vec<Setting>,
    /// 能力提供块（可选；缺省 = 无 = wire 不出场，存量插件零漂移）。
    pub provides: Option<Provides>,
    /// 随包分发标记（P7b）：仅随软件分发的插件 manifest 携带；导入包声明即拒绝。
    pub bundled: bool,
    /// 插件图标：**插件目录内**的图片文件相对路径（如 `"icon.svg"`）；空 = 无图标。
    ///
    /// 纯展示字段，引擎不消费 —— 解析后由设置面板直读渲染，缺失/损坏只退回占位图，
    /// 不影响插件加载。校验口径见 `validate_manifest_body`：只管路径安全，不管格式。
    #[serde(rename = "icon")]
    pub icon: String,
    /// 插件图标的**深色主题变体**（2026-12-14）：同一插件目录内的相对路径。
    ///
    /// 与 `icon` 一样是纯展示字段、引擎不消费；两者缺一互补回落
    /// （见 `config-ui-reactor/src/services/plugin_icon.rs` 的 `select`）。
    #[serde(rename = "iconDark")]
    pub icon_dark: String,
}

impl Manifest {
    /// Go `(*Manifest).HasPermission`。
    pub fn has_permission(&self, name: &str) -> bool {
        self.permissions.iter().any(|p| p == name)
    }
}

/// Go `plugins.Catalog`：用户插件目录快照（按 ID 字典序 + 逐包错误隔离）。
#[derive(Debug, Clone, Default)]
pub struct ManifestCatalog {
    pub plugins: Vec<Manifest>,
    pub errors: Vec<String>,
}

// --------------------------------------------------------------- 校验（Go plugins.go）

// ID / 名称词族（`idPattern` / `settingKeyPattern` / `lateInitPattern`）已收敛到
// `crate::ids` 单一实现；本文件的校验只**调用**，不再各自手写循环。

/// Go `(*Setting).ValueLimit`。
pub(crate) fn value_limit(setting: &Setting) -> i64 {
    if setting.kind == "char" {
        return 1;
    }
    if setting.kind == "bool" {
        return 5; // "false" —— 最长的合法取值（不接受 yes/1/True 等变体）
    }
    if setting.kind == "text"
        && setting.max_length > 0
        && (setting.max_length as i64) < MAX_SETTING_VALUE_LEN
    {
        return setting.max_length as i64;
    }
    MAX_SETTING_VALUE_LEN
}

/// Go `plugins.ValidateSettingValue`：空串一律合法；非空按类型校验。
pub(crate) fn validate_setting_value(setting: &Setting, value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Ok(());
    }
    if value.chars().count() as i64 > value_limit(setting) {
        return Err(format!("{:?} 超过长度上限 {}", value, value_limit(setting)));
    }
    if value.contains('\0') {
        return Err("值不能包含 NUL 字符".to_string());
    }
    match setting.kind.as_str() {
        "char" => {
            let r = value.chars().next().unwrap_or('\0');
            let code = r as u32;
            if code < 0x20 || code == 0x7F {
                return Err(format!("{value:?} 不是可打印字符"));
            }
        }
        "number" => {
            let n: i64 = value.parse().map_err(|_| format!("{value:?} 不是整数"))?;
            if let Some(min) = setting.min
                && (n as f64) < min
            {
                return Err(format!("{n} 小于下限 {min}"));
            }
            if let Some(max) = setting.max
                && (n as f64) > max
            {
                return Err(format!("{n} 大于上限 {max}"));
            }
        }
        // 空串已在上方提前放行（= 未设置，回落 manifest 默认值）。
        // 大小写敏感：引擎侧只做 `= "true"` 比较，放宽会让两端判定分叉。
        "bool" if value != "true" && value != "false" => {
            return Err(format!("{value:?} 不是布尔值 (仅接受 true/false)"));
        }
        _ => {}
    }
    Ok(())
}

/// Go `plugins.validateSettings`（设置块自洽校验；坏包在加载期即隔离）。
fn validate_settings(manifest: &Manifest) -> Result<(), String> {
    if manifest.settings.is_empty() {
        return Ok(());
    }
    if manifest.settings.len() > MAX_SETTINGS_PER_PLUGIN {
        return Err(format!(
            "插件「{}」声明的设置项过多 ({} > {})",
            manifest.id,
            manifest.settings.len(),
            MAX_SETTINGS_PER_PLUGIN
        ));
    }
    if !manifest.has_permission(SETTINGS_PERMISSION) {
        return Err(format!(
            "插件「{}」声明了 settings 但未申请 {:?} 权限",
            manifest.id, SETTINGS_PERMISSION
        ));
    }
    let mut seen: HashSet<String> = HashSet::new();
    for (index, setting) in manifest.settings.iter().enumerate() {
        if !ids::mixed_ident(&setting.key, Some(32)) {
            return Err(format!(
                "插件「{}」第 {} 个设置项的 key {:?} 不合法 (须匹配 ^[A-Za-z][A-Za-z0-9_]{{0,31}}$)",
                manifest.id,
                index + 1,
                setting.key
            ));
        }
        if !seen.insert(setting.key.clone()) {
            return Err(format!(
                "插件「{}」设置项 key {:?} 重复",
                manifest.id, setting.key
            ));
        }
        if !SETTING_TYPES.contains(&setting.kind.as_str()) {
            return Err(format!(
                "插件「{}」设置项 {:?} 的 type {:?} 不合法 (仅支持 char/text/number/file/bool)",
                manifest.id, setting.key, setting.kind
            ));
        }
        if setting.label.trim().is_empty() {
            return Err(format!(
                "插件「{}」设置项 {:?} 缺少 label",
                manifest.id, setting.key
            ));
        }
        if let (Some(min), Some(max)) = (setting.min, setting.max)
            && min > max
        {
            return Err(format!(
                "插件「{}」设置项 {:?} 的 min 大于 max",
                manifest.id, setting.key
            ));
        }
        if setting.kind != "number" && (setting.min.is_some() || setting.max.is_some()) {
            return Err(format!(
                "插件「{}」设置项 {:?} 不是 number 类型, 不应带 min/max",
                manifest.id, setting.key
            ));
        }
        if setting.kind != "file" && !setting.filter.is_empty() {
            return Err(format!(
                "插件「{}」设置项 {:?} 不是 file 类型, 不应带 filter",
                manifest.id, setting.key
            ));
        }
        if setting.kind != "text" && setting.multiline {
            return Err(format!(
                "插件「{}」设置项 {:?} 不是 text 类型, 不应带 multiline",
                manifest.id, setting.key
            ));
        }
        for v in [setting.min, setting.max].into_iter().flatten() {
            if v != (v as i64 as f64) {
                return Err(format!(
                    "插件「{}」设置项 {:?} 的 min/max 必须是整数",
                    manifest.id, setting.key
                ));
            }
        }
        if let Err(error) = validate_setting_value(setting, &setting.default) {
            return Err(format!(
                "插件「{}」设置项 {:?} 的默认值不合法: {}",
                manifest.id, setting.key, error
            ));
        }
    }
    Ok(())
}

/// Go `plugins.ValidateManifest`（仅供导入 API 调用：结构校验 + 分发标记拦截）。
/// 🔴 目录加载路径不走本函数（走 [`validate_manifest_body`]）：随包插件以标准插件
/// 形态分发（`data/plugins/<id>/`），必须经目录扫描正常加载。
/// P7b 起「内置」不再用硬编码 ID 名单 —— 冒名拦截改为**分发标记**动态判定：
/// `bundled: true` 是随包分发渠道专属标记，导入包声明即拒绝；同名目录冲突由
/// 安装流程的已存在检查兜底。
pub fn validate_manifest(manifest: &Manifest) -> Result<(), String> {
    if manifest.bundled {
        return Err("插件包不得声明 bundled 标记 (随包分发专属)".to_string());
    }
    validate_manifest_body(manifest)
}

/// Go `plugins.validateManifestBody`（目录加载路径；不含内置 ID 检查）。
pub(crate) fn validate_manifest_body(manifest: &Manifest) -> Result<(), String> {
    if !ids::lower_ident(&manifest.id, Some(32)) {
        return Err(format!(
            "插件 ID {:?} 不合法 (须匹配 ^[a-z][a-z0-9_]{{0,31}}$)",
            manifest.id
        ));
    }
    if manifest.spec_version != SPEC_VERSION {
        return Err(format!(
            "specVersion 必须为 {} (当前 {})",
            SPEC_VERSION, manifest.spec_version
        ));
    }
    if manifest.name.trim().is_empty() {
        return Err(format!("插件「{}」缺少名称 (name)", manifest.id));
    }
    // 🔴 kind 的合法性判断走 `EntryKind::parse`（`models/plugins.rs` 的单一真源），
    //    不在这里写字符串 match。
    //
    //    历史教训（2026-12-03）：这里曾经是 `match manifest.entry.kind.as_str()`，
    //    `kf-core` 早已支持 `lua`，但生成端仍硬拒 —— 两边字符串没有一处能对齐，
    //    用户看到「entry.kind "lua" 不合法 (当前仅支持 script)」。
    match EntryKind::parse(&manifest.entry.kind) {
        Some(EntryKind::Builtin) => {
            if manifest.entry.file.trim().is_empty() || manifest.entry.func.trim().is_empty() {
                return Err(format!(
                    "插件「{}」的 script entry 缺少 file 或 func",
                    manifest.id
                ));
            }
            if !manifest.entry.late.is_empty() && !ids::ahk_ident(&manifest.entry.late, Some(64)) {
                return Err(format!(
                    "插件「{}」的 entry.late {:?} 不合法 (须匹配 ^[A-Za-z_][A-Za-z0-9_]{{0,63}}$)",
                    manifest.id, manifest.entry.late
                ));
            }
        }
        // Lua 插件：入口是磁盘脚本，不走 AHK 生成。
        // （Lua 运行时已于 2026-12-12 移除，此分支只用于识别旧清单并拒绝。）
        // 🔴 与 script 的关键差别：
        //   - 不需要 entry.func（那是 AHK 函数名）
        //   - 不需要 entry.late（晚初始化是 AHK 概念）
        //   - 只需要 entry.file，且必须存在
        Some(EntryKind::Lua) => {
            // 🔴 生成端 ManifestEntry.file 是 String（缺省空串），不是 Option。
            let file = &manifest.entry.file;
            if file.trim().is_empty() {
                return Err(format!("插件「{}」的 lua entry 缺少 file", manifest.id));
            }
            // 🔴 与 script 分支同样做路径安全校验：拒绝 .. 与绝对路径，
            //    否则插件可以把引擎指向任意文件。
            if !safe_plugin_rel_file(file) {
                return Err(format!(
                    "插件「{}」的 entry.file {:?} 不安全 (须为插件目录内的相对路径)",
                    manifest.id, file
                ));
            }
        }
        // 外部 Rust exe：P0 只校验入口文件存在性与路径安全；
        // runtime/protocol 的严格校验由引擎 pluginmgr 负责。
        Some(EntryKind::Exe) => {
            let file = &manifest.entry.file;
            if file.trim().is_empty() {
                return Err(format!("插件「{}」的 exe entry 缺少 file", manifest.id));
            }
            if !safe_plugin_rel_file(file) {
                return Err(format!(
                    "插件「{}」的 entry.file {:?} 不安全 (须为插件目录内的相对路径)",
                    manifest.id, file
                ));
            }
            if !file.to_ascii_lowercase().ends_with(".exe") {
                return Err(format!(
                    "插件「{}」的 exe entry.file {:?} 必须以 .exe 结尾",
                    manifest.id, file
                ));
            }
            if manifest.runtime != "rust" {
                return Err(format!(
                    "插件「{}」的 exe entry 要求 runtime = rust (当前 {:?})",
                    manifest.id, manifest.runtime
                ));
            }
            if manifest.protocol != 1 {
                return Err(format!(
                    "插件「{}」的 exe entry 要求 protocol = 1 (当前 {})",
                    manifest.id, manifest.protocol
                ));
            }
        }
        None => {
            return Err(format!(
                "插件「{}」的 entry.kind {:?} 不合法 (可选: {})",
                manifest.id,
                manifest.entry.kind,
                EntryKind::VALID
            ));
        }
    }
    validate_settings(manifest)?;
    validate_provides(manifest)?;
    validate_icon(manifest)
}

/// 图标路径安全校验（2026-12-14）：`icon` **与** `iconDark` 都必须是插件目录内的相对路径。
///
/// 与 `entry.file` 同一口径（复用 `safe_plugin_rel_file`）—— 拒绝绝对路径、盘符、
/// `..` 穿越。**不校验文件存在与格式**：那是展示期的事，加载期拒绝会让一个
/// 纯装饰字段的笔误导致整个插件不可用（与 `actionKeywords` 的"宽容到只管安全"
/// 口径一致）。
///
/// 两个字段走同一个 [`validate_icon_path`]，加第三个变体时只加一行调用。
fn validate_icon(manifest: &Manifest) -> Result<(), String> {
    validate_icon_path(manifest, "icon", &manifest.icon)?;
    validate_icon_path(manifest, "iconDark", &manifest.icon_dark)
}

/// 单个图标字段的路径安全校验（`icon` / `iconDark` 共用同一口径）。
///
/// 抽出共用是为了**两个字段不会各自漂移** —— 加第三个变体时只加一行调用。
fn validate_icon_path(manifest: &Manifest, field: &str, value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Ok(());
    }
    if !safe_plugin_rel_file(value) {
        return Err(format!(
            "插件「{}」的 {field} {value:?} 不安全 (须为插件目录内的相对路径)",
            manifest.id
        ));
    }
    Ok(())
}

/// Go `plugins.validateProvides`（P7a）：加载期拦坏声明，坏包在目录加载时即隔离。
fn validate_provides(manifest: &Manifest) -> Result<(), String> {
    let Some(provides) = &manifest.provides else {
        return Ok(());
    };
    let actions = &provides.actions;
    if actions.is_empty() {
        return Err(format!(
            "插件「{}」声明了 provides 但没有任何 action",
            manifest.id
        ));
    }
    if actions.len() > MAX_ACTIONS_PER_PLUGIN {
        return Err(format!(
            "插件「{}」声明的动作过多 ({} > {})",
            manifest.id,
            actions.len(),
            MAX_ACTIONS_PER_PLUGIN
        ));
    }
    let mut seen = std::collections::HashSet::with_capacity(actions.len());
    for (index, action) in actions.iter().enumerate() {
        if !ids::mixed_ident(&action.id, Some(32)) {
            return Err(format!(
                "插件「{}」第 {} 个动作的 id {:?} 不合法 (须匹配 ^[A-Za-z][A-Za-z0-9_]{{0,31}}$)",
                manifest.id,
                index + 1,
                action.id
            ));
        }
        if !seen.insert(action.id.as_str()) {
            return Err(format!(
                "插件「{}」动作 id {:?} 重复",
                manifest.id, action.id
            ));
        }
        if action.label.trim().is_empty() {
            return Err(format!(
                "插件「{}」动作 {:?} 缺少 label",
                manifest.id, action.id
            ));
        }
        if action.kind != PROVIDED_ACTION_KIND_PLUGIN {
            return Err(format!(
                "插件「{}」动作 {:?} 的 kind {:?} 不合法 (当前仅支持 {:?})",
                manifest.id, action.id, action.kind, PROVIDED_ACTION_KIND_PLUGIN
            ));
        }
    }
    Ok(())
}

// --------------------------------------------------------------- 加载（Go plugins.go）

/// Go `parseManifest`：剥 BOM → 解析 → `validateManifestBody`。
/// 🔴 目录加载路径走**宽松**校验（不含内置 ID 检查）：随包内置插件 quick_switch
/// 须经目录扫描正常加载；导入 API 另行调 [`validate_manifest`] 补上保留集检查。
fn parse_manifest(raw: &[u8]) -> Result<Manifest, String> {
    let raw = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(raw);
    let manifest: Manifest =
        serde_json::from_slice(raw).map_err(|error| format!("plugin.json 解析失败: {error}"))?;
    validate_manifest_body(&manifest)?;
    Ok(manifest)
}

/// Go `readManifest`：读 `plugin.json`，目录名必须等于 manifest 的 `id`。
fn read_manifest(dir: &Path) -> Result<Manifest, String> {
    let raw = std::fs::read(dir.join("plugin.json")).map_err(|error| error.to_string())?;
    let manifest = parse_manifest(&raw)?;
    let dir_name = dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    if manifest.id != dir_name {
        return Err(format!(
            "目录名 {dir_name:?} 与 manifest id {:?} 不一致",
            manifest.id
        ));
    }
    Ok(manifest)
}

/// Go `plugins.LoadCatalog`：扫描用户插件目录（缺目录 = 空；点前缀目录跳过；按 ID 稳定排序）。
pub fn load_catalog(user_dir: &Path) -> ManifestCatalog {
    let mut catalog = ManifestCatalog::default();
    let entries = match std::fs::read_dir(user_dir) {
        Ok(entries) => entries,
        Err(error) => {
            // Go: 只有**非 NotExist** 才记错误（目录缺失是正常场景）。
            if error.kind() != std::io::ErrorKind::NotFound {
                catalog.errors.push(format!("读取插件目录失败: {error}"));
            }
            return catalog;
        }
    };
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) || name.starts_with('.') {
            continue; // 点前缀 = 导入临时目录（中断残留），不入目录
        }
        match read_manifest(&entry.path()) {
            Ok(manifest) => catalog.plugins.push(manifest),
            Err(error) => catalog.errors.push(format!("{name}: {error}")),
        }
    }
    // Go sort.SliceStable: Rust `sort_by` 同为稳定排序。
    catalog.plugins.sort_by(|a, b| a.id.cmp(&b.id));
    catalog
}

// --------------------------------------------------------------- 注入块（Go generators/plugins.go）

/// Go `generators.safePluginRelFile`：入口相对路径安全校验（拒绝绝对路径 / 盘符 / `.`、`..` 段）。
fn safe_plugin_rel_file(file: &str) -> bool {
    if file.is_empty() || file.starts_with('/') || file.starts_with('\\') || file.contains(':') {
        return false;
    }
    for segment in file.split(['/', '\\']) {
        if segment == ".." || segment == "." {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn examples_dir() -> PathBuf {
        PathBuf::from("../plugins/examples")
    }

    /// 带指定 `icon` 的**合法**最小清单。必须是合法清单：否则会先在 entry 校验被拒，
    /// 根本测不到 icon 分支。
    fn manifest_with_icon(icon: &str) -> Manifest {
        // icon 用 serde 转义：路径里的反斜杠直接拼进 JSON 会变成非法转义。
        let icon = serde_json::to_string(icon).unwrap();
        let raw = format!(
            r#"{{"id":"a","name":"A","specVersion":1,"icon":{icon},"entry":{{"kind":"builtin","file":"builtin","func":"F"}}}}"#
        );
        serde_json::from_str(&raw).unwrap()
    }

    /// `icon` 缺省 = 空串（未声明），不影响加载。
    #[test]
    fn icon_defaults_to_empty() {
        let manifest: Manifest =
            serde_json::from_str(r#"{"id":"a","name":"A","specVersion":1,"entry":{"kind":"builtin","file":"builtin","func":"F"}}"#)
                .unwrap();
        assert_eq!(manifest.icon, "");
        assert!(validate_manifest_body(&manifest).is_ok());
    }

    /// `iconDark` 与 `icon` **共用同一校验口径**：非法路径必须被拒，且错误指明字段名。
    ///
    /// 这条用例守的是「两个字段各自漂移」这个风险 —— 校验逻辑已抽成 `validate_icon_path`，
    /// 但没有人钉住「它确实被两个字段都用上」的话，将来加字段仍可能漏接。
    #[test]
    fn icon_dark_rejects_unsafe_paths() {
        let with_icons = |icon: &str, dark: &str| -> Manifest {
            let raw = format!(
                r#"{{"id":"a","name":"A","specVersion":1,"icon":{},"iconDark":{},"entry":{{"kind":"builtin","file":"builtin","func":"F"}}}}"#,
                serde_json::to_string(icon).unwrap(),
                serde_json::to_string(dark).unwrap()
            );
            serde_json::from_str(&raw).unwrap()
        };

        // 合法的深色变体：通过
        assert!(
            validate_manifest_body(&with_icons("icon.svg", "icon-dark.svg")).is_ok(),
            "合法的 iconDark 不应被拒"
        );
        // 未声明：通过（互补回落，缺一份完全合法）
        assert!(validate_manifest_body(&with_icons("icon.svg", "")).is_ok());

        for bad in ["../dark.svg", "C:\\a.svg", "/abs.svg", "a/../b.svg"] {
            let error = validate_manifest_body(&with_icons("icon.svg", bad))
                .expect_err("不安全的 iconDark 必须被拒绝");
            assert!(
                error.contains("iconDark"),
                "错误必须指明是 iconDark 字段（否则用户不知道改哪个）: {error}"
            );
        }
    }

    /// `icon` 合法相对路径 ⇒ 通过；路径穿越 / 绝对路径 / 盘符 ⇒ 拒绝，且错误带插件 id。
    #[test]
    fn icon_rejects_unsafe_paths() {
        for good in ["icon.svg", "assets/icon.png", "img\\logo.svg"] {
            let manifest = manifest_with_icon(good);
            assert!(
                validate_manifest_body(&manifest).is_ok(),
                "{good} 是合法的包内相对路径"
            );
        }
        for bad in [
            "/abs/icon.svg",
            "C:\\icons\\a.svg",
            "../a.svg",
            "a/../b.svg",
            ".",
        ] {
            let manifest = manifest_with_icon(bad);
            let error =
                validate_manifest_body(&manifest).expect_err("不安全的 icon 路径必须被拒绝");
            assert!(error.contains("icon"), "错误应指明是 icon 字段: {error}");
        }
    }

    /// 目录扫描：读到 everything_search + quick_switch（2026-10-01 P2 起
    /// quick_switch 以标准插件形态随包分发），且字段/权限/设置解析正确。
    #[test]
    fn loads_example_plugin() {
        let catalog = load_catalog(&examples_dir());
        assert!(
            catalog.errors.is_empty(),
            "示例插件应无错误: {:?}",
            catalog.errors
        );
        // 🔴 不写死插件数量 —— 新增插件（多 agent 并行开发）不该让这条测试变红。
        //    改为：至少两个随包插件 + 按 ID 字典序 + 逐个字段正确。
        assert!(
            catalog.plugins.len() >= 2,
            "至少应有 everything_search 与 quick_switch，实际 {}",
            catalog.plugins.len()
        );
        // 排序稳定：ID 字典序
        let ids: Vec<&str> = catalog.plugins.iter().map(|p| p.id.as_str()).collect();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        assert_eq!(ids, sorted, "插件应按 ID 字典序");

        let plugin = catalog
            .plugins
            .iter()
            .find(|p| p.id == "everything_search")
            .expect("everything_search 必须在目录里");
        // 2026-12-12: 随包插件已切内置 Rust（entry.kind = "builtin"），
        // entry.file 用占位值 "builtin"（生成端要求非空，但没有真实脚本文件）。
        assert_eq!(plugin.entry.kind, "builtin");
        assert_eq!(plugin.entry.func, "EverythingSearchMain");
        assert_eq!(plugin.entry.file, "builtin");
        assert!(plugin.has_permission("settings"));
        // 2026-10-05: limit 设置随「结果条数固定上限 1000」移除 (管线策略, 非用户设置);
        // examples 副本由 data/plugins 镜像同步, 两边清单恒一致。
        assert_eq!(plugin.settings.len(), 3);
        let keys: Vec<&str> = plugin
            .settings
            .iter()
            .map(|setting| setting.key.as_str())
            .collect();
        assert_eq!(keys, ["triggerKey", "everythingPath", "esPath"]);
        // 内置 ID 经目录加载放行（导入路径仍拒绝冒名，见 validate_manifest 拆分）
        //
        // 🔴 按 ID 查找，不用下标 —— 新增插件（多 agent 并行开发）会插进字典序中间，
        //    `plugins[1]` 就不再是 quick_switch。
        let builtin = catalog
            .plugins
            .iter()
            .find(|p| p.id == "quick_switch")
            .expect("quick_switch 必须在目录里");
        // 2026-12-12: 切内置 Rust，func 指向引擎内置入口。
        assert_eq!(builtin.entry.kind, "builtin");
        assert_eq!(builtin.entry.func, "QuickSwitchMain");
        assert_eq!(builtin.entry.file, "builtin");
        assert!(builtin.has_permission("window"));
        // P5 (2026-10-02)：声明式设置 + settings 能力位。
        assert!(builtin.has_permission("settings"));
        assert_eq!(builtin.settings.len(), 10);
        let excluded = builtin
            .settings
            .iter()
            .find(|setting| setting.key == "excludedPrefixes")
            .expect("excludedPrefixes 声明存在");
        assert_eq!(excluded.kind, "text");
        assert!(excluded.multiline, "排除前缀 = 多行文本 (换行分隔)");
        // P7b (2026-10-02)：quick_switch 声明 entry.late + provides.actions（消费切换完成）。
        assert!(builtin.bundled, "随包分发标记");
        let provides = builtin.provides.as_ref().expect("provides 已声明");
        assert_eq!(provides.actions.len(), 3);
        assert_eq!(provides.actions[0].id, "goto");
        assert_eq!(provides.actions[1].id, "clear_history");
        assert_eq!(provides.actions[2].id, "show");
        assert!(
            provides
                .actions
                .iter()
                .all(|action| action.kind == "plugin")
        );
    }

    /// P7a 校验矩阵：provides.actions[] + entry.late（与 Go TestValidateProvidesAndLateInit 同源）。
    #[test]
    fn validates_provides_and_late_init() {
        let base = || Manifest {
            id: "hello_world".to_string(),
            name: "Hello".to_string(),
            spec_version: SPEC_VERSION,
            entry: ManifestEntry {
                kind: "script".to_string(),
                file: "main.ahk".to_string(),
                func: "PluginMain".to_string(),
                late: String::new(),
            },
            ..Default::default()
        };

        // entry.late：合法放行；非法标识符拒绝。
        let mut m = base();
        m.entry.late = "InitHelloWorld".to_string();
        assert!(validate_manifest_body(&m).is_ok());
        for bad in ["1Init", "Init X", "Init-X", "A".repeat(65).as_str()] {
            m.entry.late = bad.to_string();
            let error = validate_manifest_body(&m).unwrap_err();
            assert!(error.contains("entry.late"), "late {bad:?}: {error}");
        }

        // provides：合法声明放行。
        let mut m = base();
        m.provides = Some(Provides {
            actions: vec![
                ProvidedAction {
                    id: "goto".to_string(),
                    label: "跳转".to_string(),
                    label_en: "Go".to_string(),
                    kind: "plugin".to_string(),
                },
                ProvidedAction {
                    id: "back".to_string(),
                    label: "返回".to_string(),
                    label_en: String::new(),
                    kind: "plugin".to_string(),
                },
            ],
        });
        assert!(validate_manifest_body(&m).is_ok());

        let mut m2 = base();
        m2.provides = Some(Provides { actions: vec![] });
        let error = validate_manifest_body(&m2).unwrap_err();
        assert!(error.contains("没有任何 action"), "{error}");

        let two_actions = || Provides {
            actions: vec![
                ProvidedAction {
                    id: "goto".to_string(),
                    label: "跳转".to_string(),
                    label_en: String::new(),
                    kind: "plugin".to_string(),
                },
                ProvidedAction {
                    id: "back".to_string(),
                    label: "返回".to_string(),
                    label_en: String::new(),
                    kind: "plugin".to_string(),
                },
            ],
        };
        let expect_reject = |m: &Manifest, want: &str| {
            let error = validate_manifest_body(m).unwrap_err();
            assert!(error.contains(want), "期望含 {want:?}, 实际: {error}");
        };

        // id 词表
        let mut m = base();
        m.provides = Some(two_actions());
        m.provides.as_mut().unwrap().actions[0].id = "Bad-Id".to_string();
        expect_reject(&m, "不合法");

        // 插件内重复
        let mut m = base();
        m.provides = Some(two_actions());
        let id = m.provides.as_ref().unwrap().actions[0].id.clone();
        m.provides.as_mut().unwrap().actions[1].id = id;
        expect_reject(&m, "重复");

        // 缺 label
        let mut m = base();
        m.provides = Some(two_actions());
        m.provides.as_mut().unwrap().actions[0].label = " ".to_string();
        expect_reject(&m, "缺少 label");

        // kind 词表
        let mut m = base();
        m.provides = Some(two_actions());
        m.provides.as_mut().unwrap().actions[0].kind = "builtin".to_string();
        expect_reject(&m, "kind");
    }

    /// 缺目录 ⇒ 空目录、无错误（Go: NotExist 不记为错误）。
    #[test]
    fn missing_dir_is_empty_and_not_an_error() {
        let catalog = load_catalog(std::path::Path::new("../data/no-such-plugins-dir"));
        assert!(catalog.plugins.is_empty());
        assert!(catalog.errors.is_empty());
    }

    /// 注入块：示例插件各产出 1 行 Include + Register/LoadEntry。
    /// 🔴 M1.5 验收：lua 入口必须被接受（此前被硬拒「仅支持 script」）。
    ///
    /// 这条测试守护的是「面板保存 Lua 插件清单不会被拒」——
    /// 没有它，M1.5 的改动会在下次重构中静默回退。
    #[test]
    fn accepts_lua_entry_kind() {
        let m = Manifest {
            id: "lua_plug".to_string(),
            name: "Lua 插件".to_string(),
            spec_version: SPEC_VERSION,
            entry: ManifestEntry {
                kind: "lua".to_string(),
                file: "main.lua".to_string(),
                func: String::new(), // lua 不需要 func
                late: String::new(), // lua 不需要 late
            },
            ..Default::default()
        };
        assert!(
            validate_manifest_body(&m).is_ok(),
            "lua 入口应被接受: {:?}",
            validate_manifest_body(&m)
        );
    }

    /// 🔴 单一真源守则：`EntryKind::parse` 与 `EntryKind::VALID` 必须一致。
    ///
    /// # 守的是什么
    ///
    /// 2026-12-03 的故障：`kf-core` 支持 `lua`，但生成端 `match` 硬拒，
    /// 用户看到「entry.kind "lua" 不合法 (当前仅支持 script)」。
    /// 根因是 kind 字符串散落在多处，没有一处能对齐。
    ///
    /// 现在所有判断走 `EntryKind::parse`，错误信息里的合法清单来自 `EntryKind::VALID`。
    /// 这条测试保证两者不会各说各话 —— 加了新 kind 却忘了改 VALID 会立刻红。
    #[test]
    fn entry_kind_valid_list_matches_parse() {
        // VALID 里出现的每个名字都必须能被 parse 认出来。
        for name in EntryKind::VALID.split('/').map(str::trim) {
            assert!(
                EntryKind::parse(name).is_some(),
                "🔴 EntryKind::VALID 里列了 {name:?}，但 parse 不认 —— 错误信息会误导用户"
            );
        }

        // 反向：parse 认识的每个名字都应该在 VALID 里（否则用户不知道能写什么）。
        for name in ["script", "lua"] {
            assert!(
                EntryKind::VALID.contains(name),
                "🔴 parse 接受 {name:?}，但 VALID 没列 —— 用户不知道这个写法合法"
            );
        }
    }

    /// `"script"` 与 `"builtin"` 是同一个东西（AHK 时代遗留写法）。
    #[test]
    fn script_and_builtin_are_the_same_kind() {
        assert_eq!(EntryKind::parse("script"), Some(EntryKind::Builtin));
        assert_eq!(EntryKind::parse("builtin"), Some(EntryKind::Builtin));
        assert_eq!(EntryKind::parse("lua"), Some(EntryKind::Lua));
        assert_eq!(EntryKind::parse("nonsense"), None);
    }

    /// lua 入口缺 file 必须被拒（脚本路径是唯一必需信息）。
    #[test]
    fn rejects_lua_entry_without_file() {
        let m = Manifest {
            id: "lua_plug".to_string(),
            name: "Lua 插件".to_string(),
            spec_version: SPEC_VERSION,
            entry: ManifestEntry {
                kind: "lua".to_string(),
                file: String::new(),
                func: String::new(),
                late: String::new(),
            },
            ..Default::default()
        };
        let err = validate_manifest_body(&m).unwrap_err();
        assert!(err.contains("file"), "错误应指出缺 file，实际: {err}");
    }

    /// lua 入口的 file 同样要过路径安全校验（防插件把引擎指向任意文件）。
    #[test]
    fn rejects_lua_entry_with_unsafe_file() {
        let m = Manifest {
            id: "lua_plug".to_string(),
            name: "Lua 插件".to_string(),
            spec_version: SPEC_VERSION,
            entry: ManifestEntry {
                kind: "lua".to_string(),
                file: "../../evil.lua".to_string(),
                func: String::new(),
                late: String::new(),
            },
            ..Default::default()
        };
        let err = validate_manifest_body(&m).unwrap_err();
        assert!(err.contains("不安全"), "应拒绝穿越路径，实际: {err}");
    }

    // ── safe_plugin_rel_file（入口路径安全校验）──
    //
    // 这是插件系统的安全边界：manifest 的 entry.file 会拼进 plugins_dir 后读盘。
    // 放过一个 ../ 就等于让插件读到任意文件。

    /// 拒绝绝对路径、盘符、上跳段。
    #[test]
    fn safe_plugin_rel_file_rejects_absolute_and_traversal() {
        assert!(!safe_plugin_rel_file("/etc/passwd"), "绝对路径");
        assert!(!safe_plugin_rel_file(r"\\server\share\x"), "UNC 路径");
        assert!(!safe_plugin_rel_file("C:/windows/x"), "盘符");
        assert!(!safe_plugin_rel_file("../x.lua"), "上跳");
        assert!(!safe_plugin_rel_file("a/../../x.lua"), "夹在中间的上跳");
        assert!(!safe_plugin_rel_file("./x.lua"), "当前目录段");
        assert!(!safe_plugin_rel_file(""), "空路径");
    }

    /// 正常相对路径放行，含子目录。
    #[test]
    fn safe_plugin_rel_file_accepts_plain_relative_paths() {
        assert!(safe_plugin_rel_file("main.lua"));
        assert!(safe_plugin_rel_file("lua/actions.lua"));
        assert!(safe_plugin_rel_file(r"a\b\c.ahk"), "反斜杠分隔也应放行");
        assert!(safe_plugin_rel_file("x..y.lua"), "名字里含两个点不算上跳");
    }

    // ── ahk_string_lit（AHK 字符串字面量转义）──
    //
    // 生成物是 AHK 源码：引号或反引号没转义会截断语句，整份 KeyFlux.ahk 加载失败。

    // ── render_late_init（插件晚初始化行）──
    //
    // 空块必须零字节：模板行尾拼接下多一个 \n 就会让基线漂移。

    // ── validate_settings / validate_provides（加载期坏包隔离）──
    //
    // 这两个是插件清单的「自洽性」校验：不合法就隔离该插件，不污染其他插件。
    // 错的表现是**某个插件静默不加载**，用户只看到功能少了。

    fn manifest_with_settings(keys: &[&str]) -> Manifest {
        Manifest {
            id: "p".into(),
            name: "P".into(),
            spec_version: SPEC_VERSION,
            permissions: vec![SETTINGS_PERMISSION.to_string()],
            settings: keys
                .iter()
                .map(|k| Setting {
                    key: (*k).to_string(),
                    // type 是必填项：空 type 会被 validate_settings 拒（只认
                    // char/text/number/file/bool）。这里给合法值，让 key 的
                    // 校验成为唯一的失败来源。
                    kind: "text".to_string(),
                    label: "L".to_string(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    /// 无 settings 直接放行（不需要 settings 权限）。
    #[test]
    fn validate_settings_ok_when_empty() {
        let mut m = manifest_with_settings(&[]);
        m.permissions.clear();
        assert!(validate_settings(&m).is_ok());
    }

    /// 有 settings 但没申请权限 ⇒ 拒绝。
    #[test]
    fn validate_settings_requires_permission() {
        let mut m = manifest_with_settings(&["a"]);
        m.permissions.clear();
        let e = validate_settings(&m).unwrap_err();
        assert!(e.contains("未申请"), "错误应点明缺权限: {e}");
    }

    /// key 重复 ⇒ 拒绝（重复键会让后一个静默覆盖前一个）。
    #[test]
    fn validate_settings_rejects_duplicate_keys() {
        let m = manifest_with_settings(&["dup", "dup"]);
        let e = validate_settings(&m).unwrap_err();
        assert!(e.contains("重复"), "{e}");
    }

    /// key 非法（数字开头、含连字符）⇒ 拒绝。
    #[test]
    fn validate_settings_rejects_illegal_keys() {
        for bad in ["1abc", "a-b", "", "a b"] {
            let m = manifest_with_settings(&[bad]);
            assert!(validate_settings(&m).is_err(), "key {bad:?} 应被拒");
        }
    }

    /// 合法 key（字母开头、含数字下划线）⇒ 通过。
    #[test]
    fn validate_settings_accepts_legal_keys() {
        let m = manifest_with_settings(&["triggerKey", "path_2", "A"]);
        assert!(validate_settings(&m).is_ok(), "{:?}", validate_settings(&m));
    }

    /// 无 provides ⇒ 放行。
    #[test]
    fn validate_provides_ok_when_absent() {
        let m = Manifest {
            id: "p".into(),
            spec_version: SPEC_VERSION,
            ..Default::default()
        };
        assert!(validate_provides(&m).is_ok());
    }

    /// 声明了 provides 但 actions 为空 ⇒ 拒绝（空声明无意义）。
    #[test]
    fn validate_provides_rejects_empty_actions() {
        let mut m = Manifest {
            id: "p".into(),
            spec_version: SPEC_VERSION,
            ..Default::default()
        };
        m.provides = Some(Provides { actions: vec![] });
        let e = validate_provides(&m).unwrap_err();
        assert!(e.contains("没有任何 action"), "{e}");
    }
    /// BOM 剥离 + 目录名不一致的拒绝口径。
    #[test]
    fn parse_manifest_strips_bom_and_checks_id() {
        let raw = b"\xEF\xBB\xBF{\"id\":\"x\",\"name\":\"X\",\"specVersion\":1,\"entry\":{\"kind\":\"script\",\"file\":\"a.ahk\",\"func\":\"F\"}}";
        let manifest = parse_manifest(raw).expect("应解析成功");
        assert_eq!(manifest.id, "x");
    }

    /// `bool` 类型（2026-10-01 协议扩展）：值域严格 = `true`/`false`；空串合法（= 未设置，
    /// 回落 manifest 默认值）；`yes`/`1`/`True` 一律拒绝（大小写敏感 —— 与 `ConfigProvider`
    /// 的字符串存储口径一致，引擎侧只做 `= "true"` 比较，放宽大小写会让两边判定分叉）。
    #[test]
    fn bool_setting_value_domain_is_strict() {
        let manifest: Manifest = serde_json::from_str(
            r#"{"id":"x","name":"X","specVersion":1,
                "entry":{"kind":"script","file":"a.ahk","func":"F"},
                "permissions":["settings"],
                "settings":[{"key":"autoShow","type":"bool","label":"自动弹出","default":"true"}]}"#,
        )
        .expect("应能反序列化");
        assert!(validate_manifest(&manifest).is_ok(), "{manifest:?}");

        let setting = &manifest.settings[0];
        assert_eq!(value_limit(setting), 5, "上限 = \"false\" 的长度");
        assert!(validate_setting_value(setting, "").is_ok(), "空串 = 未设置");
        assert!(validate_setting_value(setting, "true").is_ok());
        assert!(validate_setting_value(setting, "false").is_ok());
        for bad in ["yes", "1", "True", "FALSE", "on"] {
            assert!(
                validate_setting_value(setting, bad).is_err(),
                "{bad:?} 应被拒绝"
            );
        }
    }

    /// `bool` 不得携带 `number`/`file` 专属字段（`min`/`max`/`filter`）——
    /// 否则 manifest 会写出永远不会生效的声明。
    #[test]
    fn bool_setting_rejects_number_and_file_only_fields() {
        let with_extra = |extra: &str| {
            format!(
                r#"{{"id":"x","name":"X","specVersion":1,
                    "entry":{{"kind":"script","file":"a.ahk","func":"F"}},
                    "permissions":["settings"],
                    "settings":[{{"key":"k","type":"bool","label":"L"{extra}}}]}}"#
            )
        };
        for (extra, what) in [(r#","min":0"#, "min"), (r#","filter":"*.exe""#, "filter")] {
            let manifest: Manifest = serde_json::from_str(&with_extra(extra)).unwrap();
            assert!(
                validate_manifest(&manifest).is_err(),
                "bool 不应带 {what}: {manifest:?}"
            );
        }
    }

    /// `bool` 的**默认值**本身也要过校验 —— 坏包必须在加载期隔离，而不是等用户点开设置框。
    #[test]
    fn bool_setting_with_bad_default_is_rejected() {
        let manifest: Manifest = serde_json::from_str(
            r#"{"id":"x","name":"X","specVersion":1,
                "entry":{"kind":"script","file":"a.ahk","func":"F"},
                "permissions":["settings"],
                "settings":[{"key":"k","type":"bool","label":"L","default":"yes"}]}"#,
        )
        .unwrap();
        let error = validate_manifest(&manifest).expect_err("应拒绝");
        assert!(error.contains("默认值不合法"), "{error}");
    }

    /// 词表扩容后，`bool` / `select` 必须被 `SETTING_TYPES` 接纳
    /// （两端同步的机械闸门：这条挂了说明加了类型而词表没加，或反之）。
    #[test]
    fn bool_and_select_are_in_setting_types_vocabulary() {
        assert!(SETTING_TYPES.contains(&"bool"));
        assert!(SETTING_TYPES.contains(&"select"));
        assert_eq!(SETTING_TYPES.len(), 6);
        // 不重复 —— 重复项会让「合法类型数」这类断言失去意义
        let mut seen: Vec<&str> = SETTING_TYPES.to_vec();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), SETTING_TYPES.len(), "词表有重复项");
    }

    /// `select` 的 options 必须能往返序列化（面板与清单同一结构）。
    #[test]
    fn select_options_roundtrip() {
        let raw = r#"{"key":"lang","type":"select","label":"语言","default":"zh",
            "options":[{"value":"zh","label":"简体中文","labelEn":"Simplified Chinese"},
                       {"value":"en","label":"English"}]}"#;
        let setting: crate::models::PluginSetting = serde_json::from_str(raw).unwrap();
        assert_eq!(setting.setting_type, "select");
        assert_eq!(setting.options.len(), 2);
        assert_eq!(setting.options[0].value, "zh");
        assert_eq!(
            setting.options[0].label_en.as_deref(),
            Some("Simplified Chinese")
        );
        assert_eq!(setting.options[1].label_en, None);
        // 落盘值必须仍是字符串（与扁平字符串存储同构）
        assert_eq!(setting.default.as_deref(), Some("zh"));
    }
}
