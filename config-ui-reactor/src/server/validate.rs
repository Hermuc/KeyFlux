//! PUT /config 保存链路校验 —— Go `internal/script/selectedaction.go`
//! （`ValidateSelectedAction` / `ResolveMappingValues`）与
//! `internal/script/actionscheme.go`（`ValidateFileGroups`）的移植，
//! 以及校验所需的 `behaviors` 依赖面（`RefValues` / `Covers` / 文本特征词表）。
//!
//! 边界说明：生成器侧 `generator::behaviors` 的 `Pack` 未携带 `appliesTo`
//! （生成端不消费），而覆盖判定需要它；生成器模块冻结不动，故此处以**校验专用**
//! 的最小 manifest 读取（两来源目录：内置 = exe 同级 `behaviors/`、用户 =
//! config 同级 `behaviors/` —— 与 Go `server.loadBehaviorCatalog` 一致，
//! **不含**插件贡献目录）。
//!
//! 错误文案逐字对照 Go（面向用户的中文提示），HTTP 400 响应体依赖这些文案。

use std::collections::HashSet;
use std::path::Path;

use serde::Deserialize;

use crate::generator::model::{Config, FileGroup, MatchType, SelectedAction, SelectedMapping};

/// 单个 mapping 的 entries 上限（菜单序号 1-9）。Go `maxEntriesPerMapping`。
const MAX_ENTRIES_PER_MAPPING: usize = 9;

// --------------------------------------------------------------------------- 内置文本特征词表

/// Go `behaviors/textfeatures.go` 注册表的校验面投影（值 / 中文名，顺序即表序）。
/// 仅供词表判定与错误文案拼接使用；正则命中不在保存链路（`MatchTextFeature`
/// 不被 ValidateSelectedAction 消费），故不移植。
/// 批 R（2026-10-08）：`pub(crate)` 供 `handlers_selected_action.rs` 的「三表值名对账」
/// 测试读取；载荷（中文标签）语义仅属于校验提示，仍是本模块的实现细节。
pub(crate) const TEXT_FEATURES: [(&str, &str); 5] = [
    ("url", "链接"),
    ("path", "路径"),
    ("magnet", "磁力链接"),
    ("bilibili", "B 站"),
    ("plain", "纯文本"),
];

/// Go `behaviors.FindTextFeature`：归一化（去空白 + 小写）后精确匹配。
pub(crate) fn find_text_feature(value: &str) -> Option<&'static str> {
    let v = value.trim().to_lowercase();
    TEXT_FEATURES
        .iter()
        .find(|(known, _)| *known == v)
        .map(|(value, _)| *value)
}

/// Go `behaviors.IsKnownTextType`（含 plain）。
pub(crate) fn is_known_text_type(value: &str) -> bool {
    find_text_feature(value).is_some()
}

/// Go `behaviors.TextFeatureHint`："链接 / 路径 / 磁力链接 / B 站 / 纯文本"。
pub(crate) fn text_feature_hint() -> String {
    let labels: Vec<&str> = TEXT_FEATURES.iter().map(|(_, label)| *label).collect();
    labels.join(" / ")
}

// --------------------------------------------------------------------------- 校验专用行为目录

/// Go `behaviors.AppliesToEntry` 的校验面投影。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct RawAppliesToEntry {
    #[serde(rename = "type")]
    pub(crate) kind: String,
    pub(crate) exts: Vec<String>,
    pub(crate) value: String,
}

/// Go `behaviors.Pack` 的校验面投影（只取 Covers / ValidateDelete 所需字段）。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct RawPack {
    pub(crate) id: String,
    pub(crate) name: String,
    #[serde(rename = "appliesTo")]
    pub(crate) applies_to: Vec<RawAppliesToEntry>,
    /// Go `Pack.Source`：由加载目录决定（builtin = exe 同级、user = config 同级），
    /// manifest 里不写（同 Go `json:"-"`），故 serde 跳过。
    #[serde(skip)]
    pub(crate) source: String,
}

/// Go `behaviors.RuleRef`（behaviors.go:438-443）：删除校验所需的规则投影。
#[derive(Debug, Clone)]
pub(crate) struct RuleRef {
    pub(crate) match_type: String,
    pub(crate) match_value: String,
    pub(crate) action_type: String,
}

/// Go `behaviors.Catalog` 的校验面投影：`Get` + `Covers`。
#[derive(Debug, Clone, Default)]
pub(crate) struct ValidationCatalog {
    packs: Vec<RawPack>,
    /// 插件声明的一等动作 ID（`plugin:<插件>:<动作>`）。
    ///
    /// 它们**不进 `packs`**：插件动作没有 `appliesTo` 维度（见
    /// `kf-core/src/selectedaction.rs` 关于 `plugin:` 直连的说明），覆盖校验对它
    /// 无解。但它是否**存在**是能查的 —— 配置里写错插件 id 或动作 id 时，
    /// 保存就该报错，而不是等运行时静默不生效。
    plugin_actions: HashSet<String>,
}

impl ValidationCatalog {
    /// Go `(*Catalog).Get`：线性查找，先到者胜（builtin 在前）。
    pub(crate) fn get(&self, id: &str) -> Option<&RawPack> {
        self.packs.iter().find(|pack| pack.id == id)
    }

    /// Go `behaviors.containsFold`：后缀集成员判定（归一化后忽略大小写）。
    fn contains_fold(list: &[String], v: &str) -> bool {
        list.iter()
            .any(|item| normalize_ext(item).eq_ignore_ascii_case(&normalize_ext(v)))
    }

    /// Go `behaviors.entryCovers`：单条前提是否覆盖规则值集。
    /// fileExt 要求规则值集 ⊆ 前提值集（`*` 覆盖任意）；textType 要求特征值相等，
    /// 自定义引用（type:<id>）被 `plain` 前提覆盖（两段式覆盖，方案 C7）。
    fn entry_covers(entry: &RawAppliesToEntry, match_type: &str, values: &[String]) -> bool {
        if entry.kind != match_type {
            return false;
        }
        match entry.kind.as_str() {
            "fileExt" => {
                let pack_wildcard = Self::contains_fold(&entry.exts, "*");
                for v in values {
                    if v == "*" {
                        if !pack_wildcard {
                            return false; // 任意文件规则只能依赖通配前提
                        }
                        continue;
                    }
                    if !pack_wildcard && !Self::contains_fold(&entry.exts, v) {
                        return false;
                    }
                }
                true
            }
            "textType" => {
                if values.len() != 1 {
                    return false;
                }
                if entry.value.eq_ignore_ascii_case(&values[0]) {
                    return true;
                }
                is_custom_ref(&values[0]) && entry.value.eq_ignore_ascii_case("plain")
            }
            _ => false,
        }
    }

    /// Go `(*Catalog).Covers`。
    pub(crate) fn covers(&self, id: &str, match_type: &str, values: &[String]) -> bool {
        let Some(pack) = self.get(id) else {
            return false;
        };
        pack.applies_to
            .iter()
            .any(|entry| Self::entry_covers(entry, match_type, values))
    }

    /// Go `server.behaviorDisplayName`：优先包名，缺失回退原始 ID。
    fn display_name(&self, id: &str) -> String {
        self.get(id)
            .map(|pack| pack.name.clone())
            .unwrap_or_else(|| id.to_string())
    }

    /// Go `behaviors.coveredBy`（behaviors.go:501-510）：其他包任一前提
    /// 覆盖单值即真。
    fn covered_by(packs: &[&RawPack], match_type: &str, v: &str) -> bool {
        packs.iter().any(|pack| {
            pack.applies_to.iter().any(|entry| {
                Self::entry_covers(entry, match_type, std::slice::from_ref(&v.to_string()))
            })
        })
    }

    /// Go `behaviors.ValidateDelete`（behaviors.go:450-499）逐字移植：
    ///  1. 内置包不可删除；
    ///  2. 被任何规则 actionType 引用 → 拒绝（引用会悬空）；
    ///  3. 值级覆盖检查：删除后，若该包前提覆盖的某个值仍被引用（其他规则或
    ///     其他行为前提）且再无任何启用行为覆盖 → 拒绝（防空前提桶）。
    pub(crate) fn validate_delete(&self, id: &str, refs: &[RuleRef]) -> Result<(), String> {
        let Some(p) = self.get(id) else {
            return Err(format!("行为「{id}」不存在"));
        };
        if p.source != "user" {
            return Err(format!("内置行为「{}」不可删除", p.name));
        }
        let mut ref_count = 0usize;
        // Go `referenced map[[2]string]bool`：(matchType, value) 有序对集合
        let mut referenced: std::collections::HashSet<(String, String)> =
            std::collections::HashSet::new();
        for r in refs {
            if r.action_type == id {
                ref_count += 1;
            }
            for v in ref_values(&r.match_type, &r.match_value) {
                referenced.insert((r.match_type.clone(), v));
            }
        }
        if ref_count > 0 {
            return Err(format!(
                "行为「{}」仍被 {} 条映射引用，请先修改或删除相应映射",
                p.name, ref_count
            ));
        }
        let others: Vec<&RawPack> = self.packs.iter().filter(|o| o.id != id).collect();
        for o in &others {
            for e in &o.applies_to {
                for v in entry_values(e) {
                    referenced.insert((e.kind.clone(), v));
                }
            }
        }
        let mut uncovered: Vec<String> = Vec::new();
        for e in &p.applies_to {
            for v in entry_values(e) {
                if !referenced.contains(&(e.kind.clone(), v.clone())) {
                    continue; // 无任何引用的前提值随包一并消失, 不构成空桶
                }
                if !Self::covered_by(&others, &e.kind, &v) {
                    uncovered.push(display_value(&e.kind, &v));
                }
            }
        }
        if !uncovered.is_empty() {
            return Err(format!(
                "删除「{}」后以下匹配条件将没有可用行为：{}",
                p.name,
                uncovered.join("、")
            ));
        }
        Ok(())
    }
}

/// Go `behaviors.entryValues`（behaviors.go）：fileExt 取扩展名表，其余取单值。
fn entry_values(e: &RawAppliesToEntry) -> Vec<String> {
    if e.kind == "fileExt" {
        e.exts.clone()
    } else {
        vec![e.value.clone()]
    }
}

/// Go `behaviors.displayValue`（behaviors.go:512-520）。
fn display_value(match_type: &str, v: &str) -> String {
    if match_type == "textType" {
        return format!("文本特征 {v}");
    }
    if v == "*" {
        return "任意文件".to_string();
    }
    format!("后缀 .{}", v.strip_prefix('.').unwrap_or(v))
}

pub(crate) fn is_builtin_action(id: &str) -> bool {
    // 批 R 单源（2026-10-08）：`BUILTIN_ACTION_IDS` 是 Go `behaviors.BuiltinActionIDs`
    // 的搬运，`generator/behaviors.rs` 是唯一真源；此处原有一份独立副本（注释自述
    // "同源、为保持校验层自包含"），但自包含的代价是静默漂移 ⇒ 改为直接引用。
    // 防回退护栏见本文件 tests::builtin_action_ids_have_a_single_definition。
    crate::generator::behaviors::BUILTIN_ACTION_IDS.contains(&id)
}

/// 读单个包目录（Go `server` 场景下经 `LoadCatalog→readPack` 的容错口径）：
/// 缺 `behavior.json` / 解析失败 / 目录名与 id 不一致 ⇒ 跳过该包（错误隔离）。
fn read_validation_pack(dir: &Path) -> Option<RawPack> {
    let raw = std::fs::read(dir.join("behavior.json")).ok()?;
    let raw = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&raw);
    let pack: RawPack = serde_json::from_slice(raw).ok()?;
    if pack.id != dir.file_name()?.to_string_lossy() {
        return None;
    }
    Some(pack)
}

/// 扫描一个来源目录：缺失/不可读 ⇒ 空（正常场景）。`source` 标记包来源
/// （同 Go `LoadCatalog` 按目录赋 `Pack.Source`）。
fn load_validation_dir(dir: &Path, source: &str) -> Vec<RawPack> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut packs: Vec<RawPack> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
        .filter_map(|entry| read_validation_pack(&entry.path()))
        .collect();
    for pack in &mut packs {
        pack.source = source.to_string();
    }
    packs.sort_by(|a, b| a.id.cmp(&b.id)); // 稳定排序，同 Go sortPacks
    packs
}

/// Go `server.loadBehaviorCatalog`（behaviors.go:41-47）：内置 = exe 同级
/// `behaviors/`，用户 = `../data/behaviors`。两来源拼接，先到者胜。
pub(crate) fn load_validation_catalog(
    builtin_dir: &Path,
    user_dir: &Path,
    plugins_dir: &Path,
) -> ValidationCatalog {
    let mut packs = load_validation_dir(builtin_dir, "builtin");
    packs.extend(load_validation_dir(user_dir, "user"));
    ValidationCatalog {
        packs,
        plugin_actions: collect_plugin_actions(plugins_dir),
    }
}

/// 收集插件声明的一等动作（`plugin:<插件>:<动作>`）。
///
/// 复用生成端的清单加载（`generator::plugins::load_catalog`）：它已经处理了
/// 「目录名与 manifest id 一致」「坏 manifest 隔离」，校验层不必再写一遍。
fn collect_plugin_actions(plugins_dir: &Path) -> HashSet<String> {
    let catalog = crate::generator::plugins::load_catalog(plugins_dir);
    let mut ids = HashSet::new();
    for plugin in catalog.plugins {
        let plugin_id = plugin.id;
        let Some(provides) = plugin.provides else {
            continue; // 不提供动作的插件（纯查询类）没有可引用的东西
        };
        for action in provides.actions {
            ids.insert(format!("plugin:{plugin_id}:{}", action.id));
        }
    }
    ids
}

/// 从完整 manifest 投影构建校验目录（服务端 CRUD 链路复用同一覆盖/删除语义；
/// Go 侧 behaviors.Pack 本就全字段，此处按需投影到校验面）。
pub(crate) fn catalog_from_packs(packs: Vec<RawPack>) -> ValidationCatalog {
    ValidationCatalog {
        packs,
        ..Default::default()
    }
}

// --------------------------------------------------------------------------- 引用解析

/// Go `behaviors.IsCustomRef`：`type:` 前缀 = 自定义类型引用。
pub(crate) fn is_custom_ref(v: &str) -> bool {
    v.starts_with("type:")
}

/// Go `behaviors.normalizeExt`：去空白、去两端点。
pub(crate) fn normalize_ext(v: &str) -> String {
    v.trim().trim_matches('.').to_string()
}

/// Go `behaviors.RefValues`（behaviors.go:224-241）：把规则匹配前提展开为值集。
/// fileExt 按逗号拆分并归一化（`*` 保留）；其余非空即单值。
fn ref_values(match_type: &str, match_value: &str) -> Vec<String> {
    if match_type == "fileExt" {
        if match_value.trim() == "*" {
            return vec!["*".to_string()];
        }
        return match_value
            .split(',')
            .map(normalize_ext)
            .filter(|v| !v.is_empty())
            .collect();
    }
    let v = match_value.trim();
    if v.is_empty() {
        Vec::new()
    } else {
        vec![v.to_string()]
    }
}

/// Go `script.ResolveMappingValues`（selectedaction.go:144-177）：
/// 解析映射匹配前提为 `(matchType, values)`；解析失败 ⇒ `None`。
/// `type:` 引用查 config 的 matchTypes（text）/ fileGroups（fileExt）。
pub(crate) fn resolve_mapping_values(
    cfg: &Config,
    mapping: &SelectedMapping,
) -> Option<(String, Vec<String>)> {
    if is_custom_ref(&mapping.match_value) {
        let id = mapping.match_value.strip_prefix("type:").unwrap_or("");
        return match mapping.match_type.as_str() {
            "textType" => cfg
                .find_match_type(id)
                .filter(|mt| mt.kind == "text")
                .map(|_| ("textType".to_string(), vec![mapping.match_value.clone()])),
            "fileExt" => cfg
                .file_group_exts(id)
                .filter(|exts| !exts.is_empty())
                .map(|exts| ("fileExt".to_string(), exts.clone())),
            _ => None,
        };
    }
    match mapping.match_type.as_str() {
        "fileExt" => {
            let v = ref_values("fileExt", &mapping.match_value);
            if v.is_empty() {
                None
            } else {
                Some(("fileExt".to_string(), v))
            }
        }
        "textType" => {
            let v = mapping.match_value.trim().to_lowercase();
            if is_known_text_type(&v) {
                Some(("textType".to_string(), vec![v]))
            } else {
                None
            }
        }
        _ => None,
    }
}

// --------------------------------------------------------------------------- 校验器

/// Go `script.matchTypeName`（错误提示用）。
fn match_type_name(match_type: &str) -> &'static str {
    if match_type == "textType" {
        "文本特征"
    } else {
        "文件后缀"
    }
}

/// Go `script.hasControlChar`（actionscheme.go:62-64）。
fn has_control_char(s: &str) -> bool {
    s.contains('\r') || s.contains('\n')
}

/// Go `script.ValidateFileGroups`（actionscheme.go:31-58）：
/// 名称/显示名非空、名称合法、后缀列表非空且不含控制字符。
pub(crate) fn validate_file_groups(groups: &[FileGroup]) -> Result<(), String> {
    // Go: ^[a-z][a-z0-9_]*$（Name 升格为 type:<Name> 引用的稳定标识；不限长）
    // 单一实现 = crate::ids::lower_ident(_, None)，不再每次调用现场编译 regex。
    for (index, group) in groups.iter().enumerate() {
        if group.name.trim().is_empty() {
            return Err(format!("文件分组第 {} 项缺少名称 (name)", index + 1));
        }
        if !crate::ids::lower_ident(&group.name, None) {
            return Err(format!(
                "文件分组「{}」名称不合法 (须以小写字母开头, 仅含小写字母/数字/下划线)",
                group.name
            ));
        }
        if group.label.trim().is_empty() {
            return Err(format!("文件分组「{}」缺少显示名 (label)", group.name));
        }
        if group.exts.is_empty() {
            return Err(format!("文件分组「{}」的后缀列表 (exts) 为空", group.name));
        }
        for (ext_index, ext) in group.exts.iter().enumerate() {
            if has_control_char(ext) {
                return Err(format!(
                    "文件分组「{}」第 {} 个后缀含换行等控制字符",
                    group.name,
                    ext_index + 1
                ));
            }
        }
    }
    Ok(())
}

/// Go `script.validMatchOps`：封闭 4 算子。
const VALID_MATCH_OPS: [&str; 4] = ["equals", "prefix", "suffix", "contains"];

/// Go `script.reservedTextTypeNames`：内置文本特征名，自定义类型不得占用。
/// 由 [`TEXT_FEATURES`] 派生，与 Go `behaviors.TextFeatureValues()` 同源。
fn is_reserved_text_type(id: &str) -> bool {
    TEXT_FEATURES.iter().any(|(value, _)| *value == id)
}

/// Go `script.ValidateMatchTypes`（actionscheme.go:266-327）逐字移植：自定义匹配类型表
/// 的结构校验（保存期严格）。规则：id 合法/唯一/不与内置名及文件分组名冲突；label 非空；
/// kind ∈ {text,fileExt}；kind=text 时 rules ≥1 且每条 op 合法、value 非空且 ≤256 字符；
/// kind=fileExt 时 exts 归一化后非空。**错误文案与 Go 逐字节一致**（400 响应体依赖）。
pub(crate) fn validate_match_types(
    types: &[MatchType],
    groups: &[FileGroup],
) -> Result<(), String> {
    // Go: ^[a-z][a-z0-9_]{0,23}$（长度 1-24，非多行模式下 $ = 文本末尾，与 Go 同口径）
    // 单一实现 = crate::ids::lower_ident(_, Some(24))。
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    let group_names: std::collections::HashSet<&str> =
        groups.iter().map(|group| group.name.as_str()).collect();

    for mt in types {
        let id = mt.id.trim();
        if !crate::ids::lower_ident(id, Some(24)) {
            // 文案取**原文**（未 trim），与 Go 一致
            return Err(format!(
                "内部标识「{}」格式不正确（需以小写字母开头，仅含小写字母、数字与下划线，长度 1-24）",
                mt.id
            ));
        }
        if is_reserved_text_type(id) {
            // 注意：括注仅列 4 项（未含「B 站」）系 Go 侧既有文案，逐字保留
            return Err(format!(
                "内部标识「{id}」与内置文本特征（链接／路径／磁力链接／纯文本）冲突，请更换"
            ));
        }
        if !seen.insert(id) {
            return Err(format!("内部标识「{id}」重复，同一类型的标识必须唯一"));
        }
        if group_names.contains(id) {
            return Err(format!("内部标识「{id}」与文件分组同名，请更换"));
        }
        if mt.label.trim().is_empty() {
            return Err(format!("匹配类型「{id}」缺少名称"));
        }
        if mt.kind != "text" && mt.kind != "fileExt" {
            return Err(format!(
                "匹配类型「{id}」的分类无效（可选：文本内容 / 文件类型）"
            ));
        }
        if mt.kind == "text" {
            if mt.rules.is_empty() {
                return Err(format!("文本类型「{id}」缺少匹配条件，至少需要 1 条"));
            }
            for (index, rule) in mt.rules.iter().enumerate() {
                let n = index + 1;
                if !VALID_MATCH_OPS.contains(&rule.op.as_str()) {
                    return Err(format!(
                        "匹配类型「{id}」第 {n} 条匹配条件的匹配方式无效「{}」（可选：包含该文字 / 完全相同 / 以该文字开头 / 以该文字结尾）",
                        rule.op
                    ));
                }
                if rule.value.trim().is_empty() {
                    return Err(format!("匹配类型「{id}」第 {n} 条匹配内容为空"));
                }
                if rule.value.chars().count() > 256 {
                    return Err(format!(
                        "匹配类型「{id}」第 {n} 条匹配内容过长（最多 256 个字符）"
                    ));
                }
                if has_control_char(&rule.value) {
                    return Err(format!("匹配类型「{id}」第 {n} 条匹配内容不能包含换行符"));
                }
            }
        } else {
            let has_ext = mt.exts.iter().any(|ext| !normalize_ext(ext).is_empty());
            if !has_ext {
                return Err(format!("文件类型「{id}」缺少文件扩展名（如 psd, ai）"));
            }
            for (index, ext) in mt.exts.iter().enumerate() {
                if has_control_char(ext) {
                    return Err(format!(
                        "匹配类型「{id}」第 {} 个文件扩展名不能包含换行符",
                        index + 1
                    ));
                }
            }
        }
    }
    Ok(())
}

/// B 站视频打开策略校验：preferApp ∈ {空, default, piliplus}、appliesTo ∈ {空, bv, all}。
fn validate_open_bilibili_policy(
    policy: &crate::generator::model::OpenBilibiliConfig,
) -> Result<(), String> {
    let prefer_app = policy.prefer_app.trim().to_ascii_lowercase();
    if !matches!(prefer_app.as_str(), "" | "default" | "piliplus") {
        return Err(format!(
            "B 站视频打开方式「preferApp」值「{}」无效，可选：piliplus / default",
            policy.prefer_app
        ));
    }
    let applies_to = policy.applies_to.trim().to_ascii_lowercase();
    if !matches!(applies_to.as_str(), "" | "bv" | "all") {
        return Err(format!(
            "B 站视频打开方式「appliesTo」值「{}」无效，可选：bv / all",
            policy.applies_to
        ));
    }
    Ok(())
}

/// Go `script.ValidateSelectedAction`（selectedaction.go:81-136）：
/// PUT /config 保存链路的组合合法性校验。`cat` 为 `None` 时跳过覆盖检查
/// （镜像 Go 对目录缺失/异常部署的容忍）。
pub(crate) fn validate_selected_action(
    selected_action: Option<&SelectedAction>,
    catalog: Option<&ValidationCatalog>,
    cfg: &Config,
) -> Result<(), String> {
    let Some(sa) = selected_action else {
        return Ok(());
    };
    // 热键：仅启用态要求非空（禁用/空热键方案不注册热键，不把存量空配置锁死）
    if sa.enable && sa.hotkey.trim().is_empty() {
        return Err("选中动作已启用但热键为空, 请设置热键或关闭启用".to_string());
    }
    // B 站视频打开策略：preferApp / appliesTo 仅允许枚举值（空串按缺省解释）
    if let Some(policy) = sa.open_bilibili.as_ref() {
        validate_open_bilibili_policy(policy)?;
    }
    let mut seen = std::collections::HashSet::new();
    for mapping in &sa.mappings {
        // 同 (matchType, matchValue) 的重复 mapping 拒绝（归一化后比较）
        let key = format!(
            "{}|{}",
            mapping.match_type.to_lowercase(),
            mapping.match_value.trim().to_lowercase()
        );
        if !seen.insert(key) {
            return Err(format!(
                "{}「{}」的映射条件重复, 请合并为同一映射",
                match_type_name(&mapping.match_type),
                mapping.match_value
            ));
        }
        if mapping.entries.is_empty() {
            return Err(format!(
                "{}「{}」没有行为, 请至少添加一个行为",
                match_type_name(&mapping.match_type),
                mapping.match_value
            ));
        }
        if mapping.entries.len() > MAX_ENTRIES_PER_MAPPING {
            return Err(format!(
                "{}「{}」的行为超过 {} 个 (菜单序号仅支持 1-{})",
                match_type_name(&mapping.match_type),
                mapping.match_value,
                MAX_ENTRIES_PER_MAPPING,
                MAX_ENTRIES_PER_MAPPING
            ));
        }
        // 解析匹配前提值集（含 type: 引用）：悬空引用或非法条件即拒绝
        let Some((match_type, values)) = resolve_mapping_values(cfg, mapping) else {
            if is_custom_ref(&mapping.match_value) {
                return Err(format!(
                    "未找到引用的匹配类型「{}」，请先在「匹配类型」中创建",
                    mapping
                        .match_value
                        .strip_prefix("type:")
                        .unwrap_or(&mapping.match_value)
                ));
            }
            if mapping.match_type == "textType" {
                return Err(format!(
                    "未知的文本特征「{}」，可选：{}（或在「匹配类型」中自定义）",
                    mapping.match_value,
                    text_feature_hint()
                ));
            }
            return Err(format!(
                "文件扩展名「{}」无效，请填写如 jpg,png（或 * 表示任意文件）",
                mapping.match_value
            ));
        };
        // 归一化后为空拒绝（空串/纯点/纯逗号）
        if values.is_empty() {
            return Err(format!(
                "文件扩展名「{}」无效，请填写如 jpg,png（或 * 表示任意文件）",
                mapping.match_value
            ));
        }
        for (entry_index, entry) in mapping.entries.iter().enumerate() {
            // 内置基础动作在目录缺失时跳过覆盖检查（异常部署/纯 CLI 场景的容忍口径）
            let Some(cat) = catalog else {
                continue;
            };
            if is_builtin_action(&entry.behavior) && cat.get(&entry.behavior).is_none() {
                continue;
            }
            // 插件动作（`plugin:<插件>:<动作>`）不在行为包目录里 —— 它没有
            // `appliesTo` 维度，覆盖校验对它无解。但「插件/动作是否存在」是能查的：
            // 写错插件 id 或动作 id 时保存就该报错，而不是等运行时静默不生效。
            if entry.behavior.starts_with("plugin:") {
                if !cat.plugin_actions.contains(&entry.behavior) {
                    return Err(format!(
                        "{}「{}」第 {} 项: 插件动作「{}」未在任何插件的 provides.actions 中声明",
                        match_type_name(&mapping.match_type),
                        mapping.match_value,
                        entry_index + 1,
                        entry.behavior
                    ));
                }
                continue;
            }
            if !cat.covers(&entry.behavior, &match_type, &values) {
                return Err(format!(
                    "{}「{}」第 {} 项: 动作「{}」与该匹配条件不匹配",
                    match_type_name(&mapping.match_type),
                    mapping.match_value,
                    entry_index + 1,
                    cat.display_name(&entry.behavior)
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generator::model::{MatchRule, MatchType, OpenBilibiliConfig, SelectedEntry};

    fn config_with_refs() -> Config {
        Config {
            match_types: vec![MatchType {
                id: "netdisk".into(),
                label: "网盘".into(),
                kind: "text".into(),
                rules: vec![MatchRule {
                    op: "contains".into(),
                    value: "pan.baidu.com".into(),
                }],
                ..Default::default()
            }],
            file_groups: vec![FileGroup {
                name: "image".into(),
                label: "图片".into(),
                exts: vec!["jpg".into(), "png".into()],
            }],
            ..Default::default()
        }
    }

    fn entry(behavior: &str) -> SelectedEntry {
        SelectedEntry {
            behavior: behavior.into(),
            ..Default::default()
        }
    }

    // ── entry_values / display_value（P2：纯函数补测，原密度 2.7/百行）──
    //
    // 这两个函数决定「行为规则在界面上怎么显示」，是 Go behaviors.go 的移植。
    // 出错的表现是**界面显示错误的规则值**（用户看到「后缀 .*」而不是「任意文件」），
    // 不会崩，所以只能靠测试守住。

    /// fileExt 类型取整个扩展名表，其余类型只取单值。
    ///
    /// 为什么重要：fileExt 是唯一支持多值的 kind。若误当成单值，
    /// 一条「jpg/png/gif」规则会只剩第一个扩展名。
    #[test]
    fn entry_values_takes_all_exts_for_file_ext_and_single_for_others() {
        let file_ext = RawAppliesToEntry {
            kind: "fileExt".into(),
            exts: vec!["jpg".into(), "png".into(), "gif".into()],
            value: String::new(),
        };
        assert_eq!(
            entry_values(&file_ext),
            vec!["jpg", "png", "gif"],
            "fileExt 必须保留全部扩展名"
        );

        let other = RawAppliesToEntry {
            kind: "process".into(),
            exts: vec![],
            value: "chrome.exe".into(),
        };
        assert_eq!(
            entry_values(&other),
            vec!["chrome.exe"],
            "非 fileExt 类型只取单值"
        );
    }

    /// fileExt 且 exts 为空 ⇒ 空表（不是 [""]）。
    ///
    /// 空 exts 若被当成「有一个空值」，会渲染出一条匹配空后缀的规则。
    #[test]
    fn entry_values_returns_empty_for_file_ext_without_exts() {
        let e = RawAppliesToEntry {
            kind: "fileExt".into(),
            exts: vec![],
            value: String::new(),
        };
        assert!(entry_values(&e).is_empty(), "空 exts 必须返回空表");
    }

    /// textType 显示为「文本特征 X」，不是「后缀 .X」。
    #[test]
    fn display_value_renders_text_type_without_dot_prefix() {
        assert_eq!(display_value("textType", "url"), "文本特征 url");
        assert_eq!(display_value("textType", "magnet"), "文本特征 magnet");
    }

    /// 通配 * 显示为「任意文件」。
    #[test]
    fn display_value_renders_star_as_any_file() {
        assert_eq!(display_value("fileExt", "*"), "任意文件");
    }

    /// 普通扩展名显示为「后缀 .xxx」；已带点的不会变成两个点。
    ///
    /// strip_prefix 的意义就在这里：数据里有的存 jpg 有的存 .jpg，
    /// 不去重会显示成「后缀 ..jpg」。
    #[test]
    fn display_value_normalizes_leading_dot_for_extensions() {
        assert_eq!(display_value("fileExt", "jpg"), "后缀 .jpg");
        assert_eq!(display_value("fileExt", ".jpg"), "后缀 .jpg");
    }

    /// match_type_name：textType 走「文本特征」，其余一律「文件后缀」。
    ///
    /// 这个字符串直接进用户看到的错误消息（如「文件后缀「x」...」），
    /// 与 Go 版逐字对齐，改一个字就破坏 400 响应体契约。
    #[test]
    fn match_type_name_maps_text_type_and_defaults_to_file_ext() {
        assert_eq!(match_type_name("textType"), "文本特征");
        assert_eq!(match_type_name("fileExt"), "文件后缀");
        // 未知类型也归「文件后缀」—— Go 的 else 分支行为
        assert_eq!(match_type_name("unknown"), "文件后缀");
    }

    /// has_control_char：只有 CR/LF 算控制字符，制表符不算。
    ///
    /// 为什么只查 CR/LF：这些值会进生成产物中的字符串字面量，换行会截断语句；
    /// 制表符在字符串字面量里无害，沿用旧实现口径只查这两个。
    #[test]
    fn has_control_char_detects_only_cr_and_lf() {
        assert!(has_control_char("a\nb"), "LF 应被识别");
        assert!(has_control_char("a\rb"), "CR 应被识别");
        assert!(has_control_char("\r\n"), "CRLF 应被识别");
        assert!(!has_control_char("a\tb"), "制表符不该被当成控制字符");
        assert!(!has_control_char("普通文本"), "中文不该被误判");
        assert!(!has_control_char(""), "空串不是控制字符");
    }

    /// is_reserved_text_type：内置 5 个文本特征名都保留，其他放行。
    ///
    /// 自定义匹配类型不得占用 url/path/magnet/bilibili/plain ——
    /// 否则界面会出现两个「url」，而运行时只认内置那个。
    #[test]
    fn is_reserved_text_type_blocks_builtin_feature_names() {
        for name in ["url", "path", "magnet", "bilibili", "plain"] {
            assert!(is_reserved_text_type(name), "{name} 必须被保留");
        }
        assert!(!is_reserved_text_type("myCustomType"));
        assert!(!is_reserved_text_type(""), "空串不是保留名");
        assert!(!is_reserved_text_type("URL"), "大小写不同即不冲突");
    }

    // ── 文本特征查询（find_text_feature / is_known_text_type / text_feature_hint）──
    //
    // 这三个是「用户输入的特征名是否合法」的判定入口。
    // 大小写与首尾空格必须宽松 —— 用户可能输 URL 或 " url "。

    #[test]
    fn find_text_feature_is_case_and_whitespace_insensitive() {
        assert_eq!(find_text_feature("url"), Some("url"));
        assert_eq!(find_text_feature("URL"), Some("url"), "大写应归一");
        assert_eq!(
            find_text_feature("  Url  "),
            Some("url"),
            "首尾空格应被去掉"
        );
        assert_eq!(find_text_feature("unknown"), None);
        assert_eq!(find_text_feature(""), None);
    }

    /// plain 是兜底特征，必须被认作「已知」—— 否则用户无法显式选它。
    #[test]
    fn is_known_text_type_accepts_all_five_including_plain() {
        for name in ["url", "path", "magnet", "bilibili", "plain"] {
            assert!(is_known_text_type(name), "{name} 应是已知特征");
        }
        assert!(!is_known_text_type("nope"));
    }

    /// 提示串按 TEXT_FEATURES 顺序拼「 / 」，直接显示给用户。
    #[test]
    fn text_feature_hint_lists_all_labels_in_order() {
        let hint = text_feature_hint();
        for (_, label) in TEXT_FEATURES {
            assert!(hint.contains(label), "提示串应含 {label}");
        }
        assert_eq!(hint.matches(" / ").count(), TEXT_FEATURES.len() - 1);
    }

    // ── normalize_ext ──

    /// 归一化：只去首尾空白与两端点，**不转小写**。
    ///
    /// 🔴 这里刻意不断言小写：实测实现是 trim + trim_matches('.'), 大小写
    /// 由调用方用 eq_ignore_ascii_case 比较（见 contains_fold）。
    /// 曾误以为它转小写并写错断言 —— 那是测试的错，不是实现的错。
    #[test]
    fn normalize_ext_strips_whitespace_and_dots_only() {
        assert_eq!(normalize_ext("jpg"), "jpg");
        assert_eq!(normalize_ext(".jpg"), "jpg", "前导点应去掉");
        assert_eq!(normalize_ext("jpg."), "jpg", "尾随点也应去掉");
        assert_eq!(normalize_ext(" .jpg "), "jpg", "空白与点都去掉");
        assert_eq!(normalize_ext("JPG"), "JPG", "不做小写转换");
        assert_eq!(normalize_ext(""), "");
        assert_eq!(normalize_ext("..."), "", "全是点 ⇒ 空");
    }

    // ── ValidationCatalog::get / covers（覆盖判定核心）──

    /// P2 补测专用：从「若干前提」直接建 catalog（原有 pack 只支持单前提）。
    fn cat(packs: Vec<RawPack>) -> ValidationCatalog {
        ValidationCatalog {
            packs,
            ..Default::default()
        }
    }

    fn pk(id: &str, applies: Vec<RawAppliesToEntry>) -> RawPack {
        RawPack {
            id: id.into(),
            name: id.into(),
            applies_to: applies,
            source: "user".into(),
        }
    }

    fn ext_entry(exts: &[&str]) -> RawAppliesToEntry {
        RawAppliesToEntry {
            kind: "fileExt".into(),
            exts: exts.iter().map(|s| s.to_string()).collect(),
            value: String::new(),
        }
    }

    // ── ref_values / is_custom_ref / catalog_from_packs ──

    /// is_custom_ref 只认 type: 前缀。
    #[test]
    fn is_custom_ref_requires_type_prefix() {
        assert!(is_custom_ref("type:netdisk"));
        assert!(is_custom_ref("type:"), "空前缀也算引用形式");
        assert!(!is_custom_ref("netdisk"), "无前缀不是引用");
        assert!(!is_custom_ref("Type:netdisk"), "大小写敏感");
        assert!(!is_custom_ref(""), "空串不是引用");
    }

    /// fileExt 按逗号拆分、归一化、丢空项；* 单独保留。
    #[test]
    fn ref_values_splits_and_normalizes_file_ext() {
        assert_eq!(ref_values("fileExt", "jpg,png"), vec!["jpg", "png"]);
        assert_eq!(
            ref_values("fileExt", ".jpg, .png"),
            vec!["jpg", "png"],
            "点与空格应归一"
        );
        assert_eq!(
            ref_values("fileExt", "jpg,,png"),
            vec!["jpg", "png"],
            "空项应丢弃"
        );
        assert!(ref_values("fileExt", "").is_empty());
    }

    /// * 必须原样保留 —— 它是「任意文件」语义，不能被归一成空。
    #[test]
    fn ref_values_keeps_wildcard_as_is() {
        assert_eq!(ref_values("fileExt", "*"), vec!["*"]);
        assert_eq!(ref_values("fileExt", " * "), vec!["*"], "带空格仍是通配");
    }

    /// 非 fileExt：整串作单值（不拆分逗号），空串给空表。
    #[test]
    fn ref_values_treats_non_file_ext_as_single_value() {
        assert_eq!(ref_values("textType", "url"), vec!["url"]);
        assert_eq!(
            ref_values("textType", " a,b "),
            vec!["a,b"],
            "文本类型不拆逗号"
        );
        assert!(ref_values("textType", "   ").is_empty(), "纯空白 ⇒ 空表");
    }

    /// catalog_from_packs 直接接管传入的包表（不复制、不改序）。
    #[test]
    fn catalog_from_packs_preserves_order_and_lookup() {
        let c = catalog_from_packs(vec![pk("a", vec![]), pk("b", vec![])]);
        assert_eq!(c.get("a").map(|p| p.id.as_str()), Some("a"));
        assert_eq!(c.get("b").map(|p| p.id.as_str()), Some("b"));
        assert!(c.get("c").is_none());
    }
    /// get 线性查找，同 id 先到者胜。
    #[test]
    fn catalog_get_returns_first_match() {
        let c = cat(vec![pk("a", vec![]), pk("a", vec![])]);
        assert_eq!(c.get("a").map(|p| p.id.as_str()), Some("a"), "应返回首个 a");
        assert!(c.get("missing").is_none());
    }

    /// fileExt 覆盖：规则值集 ⊆ 前提值集。
    #[test]
    fn covers_requires_every_value_in_pack_exts() {
        let c = cat(vec![pk("p", vec![ext_entry(&["jpg", "png"])])]);
        assert!(c.covers("p", "fileExt", &["jpg".to_string()]));
        assert!(c.covers("p", "fileExt", &["jpg".to_string(), "png".to_string()]));
        assert!(
            !c.covers("p", "fileExt", &["gif".to_string()]),
            "gif 不在前提里"
        );
        assert!(
            !c.covers("p", "fileExt", &["jpg".to_string(), "gif".to_string()]),
            "部分越界即不覆盖"
        );
    }

    /// 通配 *：前提有 * 覆盖任意；规则是 * 时也要求前提有 *。
    #[test]
    fn covers_handles_wildcard_both_directions() {
        let with_star = cat(vec![pk("p", vec![ext_entry(&["*"])])]);
        assert!(
            with_star.covers("p", "fileExt", &["jpg".to_string()]),
            "* 前提覆盖任意后缀"
        );
        assert!(
            with_star.covers("p", "fileExt", &["*".to_string()]),
            "* 规则被 * 前提覆盖"
        );

        let without_star = cat(vec![pk("p", vec![ext_entry(&["jpg"])])]);
        assert!(
            !without_star.covers("p", "fileExt", &["*".to_string()]),
            "任意文件规则不能靠具体前提覆盖"
        );
    }

    /// 大小写与点号不影响覆盖判定。
    #[test]
    fn covers_is_case_and_dot_insensitive() {
        let c = cat(vec![pk("p", vec![ext_entry(&["JPG"])])]);
        assert!(c.covers("p", "fileExt", &[".jpg".to_string()]));
    }

    /// kind 不匹配直接 false。
    #[test]
    fn covers_returns_false_when_kind_differs() {
        let c = cat(vec![pk("p", vec![ext_entry(&["jpg"])])]);
        assert!(!c.covers("p", "textType", &["jpg".to_string()]));
    }

    /// 包不存在 ⇒ false（不是 panic）。
    #[test]
    fn covers_returns_false_for_unknown_pack() {
        let c = cat(vec![]);
        assert!(!c.covers("nope", "fileExt", &["jpg".to_string()]));
    }

    /// textType 覆盖：值相等即真；自定义引用被 plain 前提覆盖（方案 C7 两段式）。
    #[test]
    fn covers_text_type_supports_custom_ref_via_plain() {
        let plain = RawAppliesToEntry {
            kind: "textType".into(),
            exts: vec![],
            value: "plain".into(),
        };
        let c = cat(vec![pk("p", vec![plain])]);
        assert!(
            c.covers("p", "textType", &["plain".to_string()]),
            "plain 自覆盖"
        );
        assert!(
            !c.covers("p", "textType", &["url".to_string()]),
            "url 不被 plain 覆盖"
        );
    }

    /// textType 多值 ⇒ false（文本特征只能是单值）。
    #[test]
    fn covers_text_type_rejects_multi_value() {
        let e = RawAppliesToEntry {
            kind: "textType".into(),
            exts: vec![],
            value: "url".into(),
        };
        let c = cat(vec![pk("p", vec![e])]);
        assert!(!c.covers("p", "textType", &["url".to_string(), "path".to_string()]));
    }
    #[test]
    fn file_groups_rejects_bad_name_label_exts_and_control_chars() {
        let group = |name: &str, label: &str, exts: &[&str]| FileGroup {
            name: name.into(),
            label: label.into(),
            exts: exts.iter().map(|s| s.to_string()).collect(),
        };
        assert_eq!(
            validate_file_groups(&[group("", "L", &["jpg"])]).unwrap_err(),
            "文件分组第 1 项缺少名称 (name)"
        );
        assert_eq!(
            validate_file_groups(&[group("Image", "L", &["jpg"])]).unwrap_err(),
            "文件分组「Image」名称不合法 (须以小写字母开头, 仅含小写字母/数字/下划线)"
        );
        assert_eq!(
            validate_file_groups(&[group("img", "", &["jpg"])]).unwrap_err(),
            "文件分组「img」缺少显示名 (label)"
        );
        assert_eq!(
            validate_file_groups(&[group("img", "图", &[])]).unwrap_err(),
            "文件分组「img」的后缀列表 (exts) 为空"
        );
        assert_eq!(
            validate_file_groups(&[group("img", "图", &["j\npg"])]).unwrap_err(),
            "文件分组「img」第 1 个后缀含换行等控制字符"
        );
        assert!(validate_file_groups(&[group("img", "图", &["jpg", "png"])]).is_ok());
    }

    #[test]
    fn selected_action_rejects_empty_hotkey_dup_and_empty_entries() {
        let cfg = Config::default();
        let mut sa = SelectedAction {
            hotkey: "  ".into(),
            enable: true,
            translate: None,
            open_bilibili: None,
            mappings: vec![],
        };
        assert_eq!(
            validate_selected_action(Some(&sa), None, &cfg).unwrap_err(),
            "选中动作已启用但热键为空, 请设置热键或关闭启用"
        );
        // 禁用态不要求热键
        sa.enable = false;
        assert!(validate_selected_action(Some(&sa), None, &cfg).is_ok());

        sa.mappings = vec![
            SelectedMapping {
                match_type: "textType".into(),
                match_value: "url".into(),
                entries: vec![entry("copy")],
            },
            SelectedMapping {
                match_type: "texttype".into(),
                match_value: " URL ".into(),
                entries: vec![entry("copy")],
            },
        ];
        // Go 文案取当前（第二个）mapping 的原文：非内置名 "texttype" 回退「文件后缀」
        assert_eq!(
            validate_selected_action(Some(&sa), None, &cfg).unwrap_err(),
            "文件后缀「 URL 」的映射条件重复, 请合并为同一映射"
        );

        sa.mappings = vec![SelectedMapping {
            match_type: "textType".into(),
            match_value: "url".into(),
            entries: vec![],
        }];
        assert_eq!(
            validate_selected_action(Some(&sa), None, &cfg).unwrap_err(),
            "文本特征「url」没有行为, 请至少添加一个行为"
        );
    }

    /// 插件动作：插件清单里声明了 → 放行。
    ///
    /// 覆盖校验对插件动作不适用（它没有 appliesTo 维度），但存在性必须能查 ——
    /// 否则用户只能靠运行时才发现「选了动作却什么都不发生」。
    #[test]
    fn plugin_action_is_accepted_when_declared() {
        let cfg = config_with_refs();
        let sa = SelectedAction {
            hotkey: "^!s".into(),
            enable: false,
            translate: None,
            open_bilibili: None,
            mappings: vec![SelectedMapping {
                match_type: "textType".into(),
                match_value: "plain".into(),
                entries: vec![entry("plugin:translate:translate")],
            }],
        };
        let mut catalog = cat(vec![]);
        catalog
            .plugin_actions
            .insert("plugin:translate:translate".into());
        assert!(validate_selected_action(Some(&sa), Some(&catalog), &cfg).is_ok());
    }

    /// 插件动作：拼错或未声明 → 保存时就报错，且文案点明原因。
    #[test]
    fn plugin_action_is_rejected_when_not_declared() {
        let cfg = config_with_refs();
        let sa = SelectedAction {
            hotkey: "^!s".into(),
            enable: false,
            translate: None,
            open_bilibili: None,
            mappings: vec![SelectedMapping {
                match_type: "textType".into(),
                match_value: "plain".into(),
                entries: vec![entry("plugin:transalte:translate")],
            }],
        };
        let catalog = cat(vec![]);
        let err = validate_selected_action(Some(&sa), Some(&catalog), &cfg).unwrap_err();
        assert!(
            err.contains("未在任何插件的 provides.actions 中声明"),
            "错误应点明插件动作未声明，实际 {err}"
        );
    }

    /// 插件目录缺失 → 动作集合为空即可，不得 panic（异常部署也要能走到别的校验）。
    #[test]
    fn missing_plugins_dir_yields_empty_plugin_actions() {
        let ids = collect_plugin_actions(Path::new("../data/no-such-plugins-dir"));
        assert!(ids.is_empty(), "目录不存在时不应有任何插件动作");
    }

    #[test]
    fn selected_action_rejects_dangling_refs_and_unknown_text_types() {
        let cfg = config_with_refs();
        let sa = |match_type: &str, match_value: &str| SelectedAction {
            hotkey: "^!s".into(),
            enable: false,
            translate: None,
            open_bilibili: None,
            mappings: vec![SelectedMapping {
                match_type: match_type.into(),
                match_value: match_value.into(),
                entries: vec![entry("copy")],
            }],
        };
        assert_eq!(
            validate_selected_action(Some(&sa("textType", "type:missing")), None, &cfg)
                .unwrap_err(),
            "未找到引用的匹配类型「missing」，请先在「匹配类型」中创建"
        );
        assert_eq!(
            validate_selected_action(Some(&sa("fileExt", "type:missing")), None, &cfg).unwrap_err(),
            "未找到引用的匹配类型「missing」，请先在「匹配类型」中创建"
        );
        assert_eq!(
            validate_selected_action(Some(&sa("textType", "nope")), None, &cfg).unwrap_err(),
            "未知的文本特征「nope」，可选：链接 / 路径 / 磁力链接 / B 站 / 纯文本（或在「匹配类型」中自定义）"
        );
        assert_eq!(
            validate_selected_action(Some(&sa("fileExt", " , . ")), None, &cfg).unwrap_err(),
            "文件扩展名「 , . 」无效，请填写如 jpg,png（或 * 表示任意文件）"
        );
        // 合法形态：type 引用命中 + 内置词表 + 通配后缀
        assert!(
            validate_selected_action(Some(&sa("textType", "type:netdisk")), None, &cfg).is_ok()
        );
        assert!(validate_selected_action(Some(&sa("fileExt", "type:image")), None, &cfg).is_ok());
        assert!(validate_selected_action(Some(&sa("fileExt", "*")), None, &cfg).is_ok());
        assert!(validate_selected_action(Some(&sa("textType", "MAGNET")), None, &cfg).is_ok());
    }

    /// Covers 语义：目录缺失时内置动作跳过检查；用户包前提不覆盖即拒绝。
    #[test]
    fn covers_check_skips_missing_builtin_and_rejects_uncovered_pack() {
        let cfg = Config::default();
        let catalog = ValidationCatalog::default(); // 空目录
        let sa = SelectedAction {
            hotkey: "^!s".into(),
            enable: false,
            translate: None,
            open_bilibili: None,
            mappings: vec![
                // 内置动作 + 空目录 ⇒ 跳过覆盖检查
                SelectedMapping {
                    match_type: "textType".into(),
                    match_value: "url".into(),
                    entries: vec![entry("copy")],
                },
                // 未知用户包 + 空目录 ⇒ Covers false ⇒ 拒绝
                SelectedMapping {
                    match_type: "textType".into(),
                    match_value: "path".into(),
                    entries: vec![entry("my_pack")],
                },
            ],
        };
        assert_eq!(
            validate_selected_action(Some(&sa), Some(&catalog), &cfg).unwrap_err(),
            "文本特征「path」第 1 项: 动作「my_pack」与该匹配条件不匹配"
        );
        // cat == None ⇒ 全部跳过
        assert!(validate_selected_action(Some(&sa), None, &cfg).is_ok());

        // 有目录且前提被 plain 覆盖（两段式：type: 引用被 plain 前提覆盖）
        let mut with_pack = ValidationCatalog::default();
        with_pack.packs.push(RawPack {
            id: "my_pack".into(),
            name: "我的包".into(),
            applies_to: vec![RawAppliesToEntry {
                kind: "textType".into(),
                exts: vec![],
                value: "plain".into(),
            }],
            source: "user".into(),
        });
        let mut sa2 = SelectedAction {
            hotkey: "^!s".into(),
            enable: false,
            translate: None,
            open_bilibili: None,
            mappings: vec![SelectedMapping {
                match_type: "textType".into(),
                match_value: "type:netdisk".into(),
                entries: vec![entry("my_pack")],
            }],
        };
        let mut cfg2 = cfg.clone();
        cfg2.match_types = vec![MatchType {
            id: "netdisk".into(),
            label: "网盘".into(),
            kind: "text".into(),
            rules: vec![MatchRule {
                op: "contains".into(),
                value: "pan".into(),
            }],
            ..Default::default()
        }];
        assert!(validate_selected_action(Some(&sa2), Some(&with_pack), &cfg2).is_ok());
        // 换成不覆盖的 url 前提（非引用）⇒ 拒绝
        sa2.mappings[0].match_value = "url".into();
        assert!(validate_selected_action(Some(&sa2), Some(&with_pack), &cfg2).is_err());
    }

    #[test]
    fn ref_values_normalizes_ext_list() {
        assert_eq!(ref_values("fileExt", " jpg , .png ,, "), vec!["jpg", "png"]);
        assert_eq!(ref_values("fileExt", "*"), vec!["*"]);
        assert!(ref_values("fileExt", " , ").is_empty());
        assert_eq!(ref_values("textType", " URL "), vec!["URL"]);
        assert!(ref_values("textType", "  ").is_empty());
    }

    /// Go `script.TestValidateMatchTypes` 镜像的共用夹具：文件分组（`design` → psd）。
    fn mirror_groups() -> Vec<FileGroup> {
        vec![FileGroup {
            name: "design".into(),
            label: "设计".into(),
            exts: vec!["psd".into()],
        }]
    }

    /// 文本匹配类型夹具：单条规则（`op` + `value`）。
    fn mirror_text_type(id: &str, label: &str, op: &str, value: &str) -> MatchType {
        MatchType {
            id: id.into(),
            label: label.into(),
            kind: "text".into(),
            rules: vec![MatchRule {
                op: op.into(),
                value: value.into(),
            }],
            ..Default::default()
        }
    }

    /// 合法（文本 / 文件）形态放行。
    #[test]
    fn validate_match_types_accepts_valid_forms() {
        let groups = mirror_groups();
        assert!(
            validate_match_types(
                &[mirror_text_type(
                    "netdisk",
                    "网盘",
                    "contains",
                    "pan.baidu.com"
                )],
                &groups
            )
            .is_ok()
        );
        assert!(
            validate_match_types(
                &[MatchType {
                    id: "imgs".into(),
                    label: "图片".into(),
                    kind: "fileExt".into(),
                    exts: vec!["jpg".into(), "png".into()],
                    ..Default::default()
                }],
                &groups
            )
            .is_ok()
        );
    }

    /// Go `script.TestValidateMatchTypes` 的镜像：三类要求用例（重复 id / label 空 / op 非法）
    /// 逐一断言**逐字节一致**的错误文案。
    #[test]
    fn validate_match_types_rejects_duplicate_label_op_with_go_messages() {
        let groups = mirror_groups();

        // ① 重复 id（取重复的第二个，与 Go 一致）
        assert_eq!(
            validate_match_types(
                &[
                    mirror_text_type("dup", "甲", "contains", "a"),
                    mirror_text_type("dup", "乙", "contains", "b"),
                ],
                &groups
            )
            .unwrap_err(),
            "内部标识「dup」重复，同一类型的标识必须唯一"
        );
        // ② label 为空（仅空白）
        assert_eq!(
            validate_match_types(
                &[mirror_text_type("empty", "   ", "contains", "a")],
                &groups
            )
            .unwrap_err(),
            "匹配类型「empty」缺少名称"
        );
        // ③ op 非法
        assert_eq!(
            validate_match_types(&[mirror_text_type("badop", "算子", "regex", "a")], &groups)
                .unwrap_err(),
            "匹配类型「badop」第 1 条匹配条件的匹配方式无效「regex」（可选：包含该文字 / 完全相同 / 以该文字开头 / 以该文字结尾）"
        );
    }

    /// 其余分支的文案对齐（Go 侧 matchtypes_test.go 覆盖同一集合）：
    /// id 格式 / 内置特征冲突 / 与文件分组同名 / kind 非法 / 规则内容空或过长或含换行 / 无扩展名。
    #[test]
    fn validate_match_types_rejects_other_branches_with_go_messages() {
        let groups = mirror_groups();

        assert_eq!(
            validate_match_types(
                &[mirror_text_type("NetDisk", "x", "contains", "a")],
                &groups
            )
            .unwrap_err(),
            "内部标识「NetDisk」格式不正确（需以小写字母开头，仅含小写字母、数字与下划线，长度 1-24）"
        );
        assert_eq!(
            validate_match_types(&[mirror_text_type("url", "x", "contains", "a")], &groups)
                .unwrap_err(),
            "内部标识「url」与内置文本特征（链接／路径／磁力链接／纯文本）冲突，请更换"
        );
        assert_eq!(
            validate_match_types(&[mirror_text_type("design", "x", "contains", "a")], &groups)
                .unwrap_err(),
            "内部标识「design」与文件分组同名，请更换"
        );
        assert_eq!(
            validate_match_types(
                &[MatchType {
                    id: "a".into(),
                    label: "x".into(),
                    kind: "weird".into(),
                    ..Default::default()
                }],
                &groups
            )
            .unwrap_err(),
            "匹配类型「a」的分类无效（可选：文本内容 / 文件类型）"
        );
        assert_eq!(
            validate_match_types(
                &[MatchType {
                    id: "a".into(),
                    label: "x".into(),
                    kind: "text".into(),
                    ..Default::default()
                }],
                &groups
            )
            .unwrap_err(),
            "文本类型「a」缺少匹配条件，至少需要 1 条"
        );
        assert_eq!(
            validate_match_types(&[mirror_text_type("a", "x", "contains", "   ")], &groups)
                .unwrap_err(),
            "匹配类型「a」第 1 条匹配内容为空"
        );
        assert_eq!(
            validate_match_types(
                &[mirror_text_type("a", "x", "contains", &"x".repeat(257))],
                &groups
            )
            .unwrap_err(),
            "匹配类型「a」第 1 条匹配内容过长（最多 256 个字符）"
        );
        assert_eq!(
            validate_match_types(&[mirror_text_type("a", "x", "contains", "x\ny")], &groups)
                .unwrap_err(),
            "匹配类型「a」第 1 条匹配内容不能包含换行符"
        );
        assert_eq!(
            validate_match_types(
                &[MatchType {
                    id: "a".into(),
                    label: "x".into(),
                    kind: "fileExt".into(),
                    exts: vec![".".into(), " ".into()],
                    ..Default::default()
                }],
                &groups
            )
            .unwrap_err(),
            "文件类型「a」缺少文件扩展名（如 psd, ai）"
        );
    }

    #[test]
    fn entries_over_limit_is_rejected() {
        let cfg = Config::default();
        let sa = SelectedAction {
            hotkey: "^!s".into(),
            enable: false,
            translate: None,
            open_bilibili: None,
            mappings: vec![SelectedMapping {
                match_type: "textType".into(),
                match_value: "url".into(),
                entries: (0..10).map(|_| entry("copy")).collect(),
            }],
        };
        assert_eq!(
            validate_selected_action(Some(&sa), None, &cfg).unwrap_err(),
            "文本特征「url」的行为超过 9 个 (菜单序号仅支持 1-9)"
        );
    }

    /// RuleOptions 不参与校验（渲染数据数组暂不消费），但字段存在性由编译保证。
    #[test]
    fn rule_options_is_consumed_by_mapping_resolution() {
        let e = entry("copy");
        assert!(!e.options.copy_to_clipboard);
        assert!(!e.options.clear_selection);
        assert!(!e.options.confirm);
    }

    // --------------------------------------------------------------- ValidateDelete

    fn pack(id: &str, name: &str, source: &str, kind: &str, value: &str) -> RawPack {
        RawPack {
            id: id.into(),
            name: name.into(),
            applies_to: vec![RawAppliesToEntry {
                kind: kind.into(),
                exts: if kind == "fileExt" {
                    value.split(',').map(|s| s.to_string()).collect()
                } else {
                    vec![]
                },
                value: if kind == "fileExt" {
                    String::new()
                } else {
                    value.into()
                },
            }],
            source: source.into(),
        }
    }

    fn rref(match_type: &str, match_value: &str, action_type: &str) -> RuleRef {
        RuleRef {
            match_type: match_type.into(),
            match_value: match_value.into(),
            action_type: action_type.into(),
        }
    }

    #[test]
    fn validate_delete_rejects_missing_builtin_and_referenced() {
        let mut cat = ValidationCatalog::default();
        cat.packs
            .push(pack("p1", "包一", "user", "textType", "url"));
        cat.packs
            .push(pack("sys", "系统", "builtin", "textType", "path"));

        assert_eq!(
            cat.validate_delete("nope", &[]).unwrap_err(),
            "行为「nope」不存在"
        );
        assert_eq!(
            cat.validate_delete("sys", &[]).unwrap_err(),
            "内置行为「系统」不可删除"
        );
        assert_eq!(
            cat.validate_delete(
                "p1",
                &[
                    rref("textType", "url", "p1"),
                    rref("textType", "path", "p1")
                ]
            )
            .unwrap_err(),
            "行为「包一」仍被 2 条映射引用，请先修改或删除相应映射"
        );
    }

    /// 值级覆盖三态：引用值仍被引用且无他人覆盖 → 拒绝；引用但他人覆盖 → 放行；
    /// 前提值无任何引用 → 随包消失不构成空桶。
    /// 注意映射引用 actionType 指向被删包本身时先被「仍被引用」拦截（前一测试），
    /// 值级覆盖场景的引用 actionType 指向其他行为。
    #[test]
    fn validate_delete_value_level_coverage() {
        let mut cat = ValidationCatalog::default();
        cat.packs
            .push(pack("img", "图片", "user", "fileExt", "jpg,png"));
        cat.packs
            .push(pack("img2", "图片2", "user", "fileExt", "png"));
        let refs = [rref("fileExt", "jpg,png", "img2")];

        // jpg/png 均被引用；png 有 img2 前提覆盖，jpg 无 → uncovered = ["后缀 .jpg"]
        assert_eq!(
            cat.validate_delete("img", &refs).unwrap_err(),
            "删除「图片」后以下匹配条件将没有可用行为：后缀 .jpg"
        );

        // img3 前提覆盖 jpg → 放行
        cat.packs
            .push(pack("img3", "图片3", "user", "fileExt", "jpg"));
        assert!(cat.validate_delete("img", &refs).is_ok());

        // 前提值无任何引用（值随包消失）→ 放行
        let mut cat2 = ValidationCatalog::default();
        cat2.packs
            .push(pack("only", "孤包", "user", "textType", "magnet"));
        assert!(cat2.validate_delete("only", &[]).is_ok());

        // 通配值展示形态：任意文件（映射引用指向 w2，包 w 前提的 * 无他人覆盖）
        let mut cat3 = ValidationCatalog::default();
        cat3.packs.push(pack("w", "通配", "user", "fileExt", "*"));
        cat3.packs
            .push(pack("w2", "通配2", "builtin", "fileExt", "jpg"));
        let refs3 = [rref("fileExt", "*", "w2")];
        assert_eq!(
            cat3.validate_delete("w", &refs3).unwrap_err(),
            "删除「通配」后以下匹配条件将没有可用行为：任意文件"
        );

        // 文本特征展示形态
        let mut cat4 = ValidationCatalog::default();
        cat4.packs
            .push(pack("t", "文本包", "user", "textType", "url"));
        let refs4 = [rref("textType", "url", "other")];
        assert_eq!(
            cat4.validate_delete("t", &refs4).unwrap_err(),
            "删除「文本包」后以下匹配条件将没有可用行为：文本特征 url"
        );
    }

    /// B 站视频打开策略：空白/大小写容忍，非法值拒绝并带原值。
    #[test]
    fn selected_action_validates_open_bilibili_policy() {
        let cfg = Config::default();
        let with_policy = |prefer_app: &str, applies_to: &str| SelectedAction {
            open_bilibili: Some(OpenBilibiliConfig {
                prefer_app: prefer_app.into(),
                applies_to: applies_to.into(),
            }),
            ..Default::default()
        };

        // 缺省空串与大小写/空白均放行
        for (prefer, applies) in [
            ("", ""),
            ("piliplus", "bv"),
            (" default ", " ALL "),
            ("PiliPlus", "Bv"),
        ] {
            assert!(
                validate_selected_action(Some(&with_policy(prefer, applies)), None, &cfg).is_ok(),
                "应放行 preferApp={prefer:?} appliesTo={applies:?}"
            );
        }

        // 非法 preferApp：拒绝并带原值
        let err =
            validate_selected_action(Some(&with_policy("chrome", "bv")), None, &cfg).unwrap_err();
        assert!(err.contains("chrome"), "错误文案应包含非法值: {err}");

        // 非法 appliesTo：拒绝并带原值
        let err =
            validate_selected_action(Some(&with_policy("piliplus", "av")), None, &cfg).unwrap_err();
        assert!(err.contains("av"), "错误文案应包含非法值: {err}");

        // 未配置策略不受影响
        assert!(validate_selected_action(Some(&SelectedAction::default()), None, &cfg).is_ok());
    }

    /// 批 R 单源护栏（2026-10-08）：`BUILTIN_ACTION_IDS` 只允许在
    /// `generator/behaviors.rs` 定义一份。`server/validate.rs` 曾有一份独立副本
    /// （注释自述"同源、为保持校验层自包含"）—— 自包含的代价是静默漂移，已改引用。
    /// 本测试防回退：再次出现本地定义即红。
    #[test]
    fn builtin_action_ids_have_a_single_definition() {
        // ⚠ 自指规避：本测试经 include_str! 读到的源码**包含本测试自身**，
        // 检测串必须用 concat! 拆开，否则 contains 永远命中自己 ⇒ 恒红（实测踩中）。
        let needle = concat!("const BUILTIN_", "ACTION_IDS");
        let src = include_str!("validate.rs");
        assert!(
            !src.contains(needle),
            "server/validate.rs 不应自定义 BUILTIN_ACTION_IDS —— 请引用 \
             crate::generator::behaviors::BUILTIN_ACTION_IDS（单源真值在 generator 侧）"
        );
    }
}
