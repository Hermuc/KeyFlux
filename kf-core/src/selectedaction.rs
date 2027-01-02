//! SelectedAction 的装配层：配置 → 分发 → 执行。
//!
//! # 这一层补的是什么
//!
//! 三个模块各自完整，但**没有把它们串起来的东西**：
//!
//! | 模块 | 负责 |
//! |---|---|
//! | [`crate::sadispatch`] | 按行序找匹配组，决定「直接执行 / 弹菜单 / 无匹配」 |
//! | [`crate::samenu`] | 菜单的序号选择、超时、取消 |
//! | [`crate::sahandlers`] | 磁力链 / 注册表 / 命令替换 / 脚本 |
//!
//! 本模块把配置里的 `mappings` 展开成 `sadispatch::Entry` 列表，拿到分发结果，
//! 再按 `entry.action` 分派到具体执行。
//!
//! # 对应 AHK
//!
//! `rules/SelectedAction.ahk`（门面）+ `SelectedAction/Dispatch.ahk`（Trigger）
//! + `SelectedAction/Execute.ahk`（`_Execute` 的 switch）。
//!
//! # 🔴 生产配置的实际形态（实测）
//!
//! `data/config.json` 的 `selectedAction` 有 4 个 mapping，**每个只有 1 条 entry**：
//!
//! | matchValue | behavior |
//! |---|---|
//! | `url` | `open_url` |
//! | `path` | `open_path` |
//! | `magnet` | `magnet_download` |
//! | `bilibili` | `open_bilibili` |
//!
//! ⇒ **菜单路径在默认配置下永远不会触发**（每组 1 条 = 直接执行）。
//! 这不是本模块可以简化掉菜单的理由：用户加第二条 entry 就会用到，
//! 而 `samenu` 已有 54 个测试覆盖它。

use crate::sadispatch::Dispatch;
// 🔴 必须 re-export：`Rule` 的 `entry` 字段是 `pub` 的 `Entry`，
//    但 `Entry` 若只 `use` 进来就是私有的 —— 外部能拿到 `Rule` 却**构造不出它**。
//    实测踩到：kf-engine 想写一条 `execute` 的端到端测试，卡在 `Entry is private`。
//    这不是测试的问题，是公开 API 缺了一块。
pub use crate::sadispatch::{Entry, MatchType};
use crate::selection::SelectionKind;
use std::collections::BTreeMap;

/// 一条可执行的规则（`Entry` + 执行所需的字段）。
///
/// # 为什么与 [`Entry`] 分开
///
/// `sadispatch::Entry` 只带**分发决策**需要的三个字段（`match_type` /
/// `match_value` / `key`）。执行还需要 `action` / `action_value` / `working_dir`。
/// 把它们塞进 `Entry` 会让分发模块知道执行细节，那是反向依赖。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    /// 分发用的三字段。
    pub entry: Entry,
    /// 展开后的基础动作（`open_url` / `open_path` / `open` / `run` / ...）。
    pub action: String,
    /// 动作模板（含 `%selected%` / `{selected}`）。空串 = 不用模板。
    pub action_value: String,
    /// 工作目录。空串 = 继承引擎 cwd。
    pub working_dir: String,
    /// 显示名（日志与菜单用）。
    pub name: String,
}

/// 配置里一个 mapping 的原始形态（对应 `config.json` 的 `selectedAction.mappings[i]`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mapping {
    /// `"textType"` 或 `"fileExt"`。
    pub match_type: String,
    /// 条件值。
    pub match_value: String,
    /// 该 mapping 展开出的 entries。
    pub entries: Vec<MappingEntry>,
}

/// mapping 内的一条 entry（**配置里的原始形态**）。
///
/// # 🔴 配置里没有 `action` 字段（Round 70 修）
///
/// 第一版假设 entry 带 `action`，实测 `config.json` 只有：
///
/// ```json
/// {"behavior": "open_url", "options": {...}}
/// {"behavior": "open_bilibili", "actionValue": "...", "options": {...}}
/// ```
///
/// `action` 是**生成端展开的产物**（`SelectedAction.ahk:28-36` 的 8 列契约里
/// 两者都有，但只有 `behavior` 来自配置）。
///
/// 展开规则（`config-ui-reactor/src/generator/behaviors.rs:151-187`）：
///
/// - 内置动作 ID → **直通**（`action == behavior`）
/// - 用户行为包 `kind == "builtin"` → 展开为包里的基础动作 + 包默认模板
/// - 找不到包 / 非 builtin → 直通
///
/// 目录扫描与 `behavior.json` 文件读取在调用方（引擎见 `kf-engine` 的 `selected_packs`，
/// 生成端见 `config-ui-reactor`），本 crate 不碰文件系统：
/// - [`expand_rules`] 无包表，采用**直通**语义，与「无行为包」时的生成端一致；
/// - [`expand_rules_with_packs`] 接收调用方注入的纯数据包默认表，对可执行基础动作闭集做展开。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MappingEntry {
    /// 行为库 ID（配置里的 `behavior` 字段）。
    ///
    /// 内置动作时它就是最终的基础动作名；用户行为包经 [`expand_rules_with_packs`]
    /// 或外部展开后转为基础动作名。
    pub behavior: String,
    /// 展开后的基础动作。缺省 = 直通（`action = behavior`）。
    ///
    /// 调用方若已在外部展开过，填这里（非 `None` 时优先于包表展开）；否则留 `None`。
    pub action: Option<String>,
    /// 动作模板，可缺省。
    pub action_value: Option<String>,
    /// 工作目录，可缺省。
    pub working_dir: Option<String>,
    /// 显示名，可缺省。
    pub name: Option<String>,
}

/// 把配置展开成扁平规则表。
///
/// # 展开规则（对应 `SelectedAction.ahk:33-38`）
///
/// - 数组顺序 = mappings 配置顺序 = **匹配优先级**
/// - 同一 mapping 的多条 entry **连续排列**，`key` 从 1 递增
/// - `matchType` 无法解析的 mapping **整组跳过**（不报错，静默忽略）
///
/// # 🔴 为什么 key 从 1 起而不是 0
///
/// 菜单上按 `1`-`9` 选。`key = 0` 意味着「第一项按 0 选」，而 0 键不存在。
/// `samenu` 会把 `key = 0` 丢弃（有测试钉住）。
///
/// # 🔴 为什么未知 matchType 静默跳过
///
/// 与 `sadispatch::MatchType::parse` 返回 `None` 一致：一个写错的 matchType
/// 只让该 mapping 失效，不该让整个 SelectedAction 系统崩掉。
pub fn expand_rules(mappings: &[Mapping]) -> Vec<Rule> {
    expand_rules_with_packs(mappings, &BTreeMap::new())
}

/// 引擎当前已能执行、且允许由行为包展开产出的基础动作闭集。
///
/// 为什么展开前必须查这张表：
/// - `bin/behaviors/open_bilibili/behavior.json` 的 `entry.action` 是 `"open"`，而 Rust 引擎把
///   `open_bilibili` 当作一等直通动作（带 PiliPlus 优先策略与 BV/AV 判定）执行；若把它展开成
///   `"open"` 既丢掉该策略，又会撞上尚未实现的 `"open"` 分支。
/// - 同理，包的基础动作若是 `send_keys` 等尚未接入的基础动作，提前展开只会把「包 ID 未知动作」
///   变成另一个未知动作；维持原直通行为可与旧配置逐字节兼容。
///
/// 后续补齐其余内置基础动作时，只需同步扩充这张表。
pub const EXPANDABLE_BASE_ACTIONS: [&str; 6] = [
    "open_url",
    "open_path",
    "open_bilibili",
    "magnet_download",
    "translate",
    "run",
];

/// 一个 `entry.kind == "builtin"` 行为包的可展开默认项（纯数据，不含路径与文件 IO）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RulePackDefaults {
    pub action: String,
    pub action_value: String,
    pub working_dir: String,
    pub name: String,
}

/// 带行为包默认表展开规则（供已装载包目录的运行时调用，如引擎）。
///
/// 展开优先级：
/// - 内置可执行动作、`plugin:` 动作、调用方已填 `e.action` 的条目 → 直通（不查包）；
/// - `behavior` 命中 `packs` 且包基础动作在 [`EXPANDABLE_BASE_ACTIONS`] 内 →
///   `action` 取包基础动作，`action_value` / `working_dir` 按「条目非空覆盖，空则用包默认」回落；
/// - 其余 → 直通（与无行为包表时完全一致）。
pub fn expand_rules_with_packs(
    mappings: &[Mapping],
    packs: &BTreeMap<String, RulePackDefaults>,
) -> Vec<Rule> {
    let mut out = Vec::new();
    for m in mappings {
        let Some(mt) = MatchType::parse(&m.match_type) else {
            continue;
        };
        for (i, e) in m.entries.iter().enumerate() {
            // key 从 1 起；超过 9 的项菜单按不出来，但仍然保留（与 AHK 一致：
            // AHK 的 key 列是生成端算好的，这里按顺序推）。
            let key = (i + 1).min(255) as u8;
            let entry = Entry {
                match_type: mt,
                match_value: m.match_value.clone(),
                key,
            };
            let expanded = if e.action.is_none()
                && !EXPANDABLE_BASE_ACTIONS.contains(&e.behavior.as_str())
                && !crate::pluginaction::is_plugin_action(&e.behavior)
            {
                packs
                    .get(&e.behavior)
                    .filter(|pack| EXPANDABLE_BASE_ACTIONS.contains(&pack.action.as_str()))
            } else {
                None
            };
            let rule = match expanded {
                Some(pack) => Rule {
                    entry,
                    action: pack.action.clone(),
                    action_value: e
                        .action_value
                        .as_deref()
                        .and_then(non_blank)
                        .unwrap_or(&pack.action_value)
                        .to_string(),
                    working_dir: e
                        .working_dir
                        .as_deref()
                        .and_then(non_blank)
                        .unwrap_or(&pack.working_dir)
                        .to_string(),
                    name: e
                        .name
                        .as_deref()
                        .and_then(non_blank)
                        .or_else(|| non_blank(&pack.name))
                        .unwrap_or(&e.behavior)
                        .to_string(),
                },
                None => Rule {
                    entry,
                    action: e.action.clone().unwrap_or_else(|| e.behavior.clone()),
                    action_value: e.action_value.clone().unwrap_or_default(),
                    working_dir: e.working_dir.clone().unwrap_or_default(),
                    name: e.name.clone().unwrap_or_else(|| e.behavior.clone()),
                },
            };
            out.push(rule);
        }
    }
    out
}

fn non_blank(value: &str) -> Option<&str> {
    (!value.trim().is_empty()).then_some(value)
}

/// 分发结果（执行层视角）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// 没有任何组匹配 —— 应提示「未识别的类型」。
    NoMatch,
    /// 一条规则，直接执行。
    Run(Rule),
    /// 多条规则，应弹菜单让用户按序号选。
    Menu(Vec<Rule>),
}

/// 按选中内容决定该做什么。
///
/// # 参数
///
/// - `rules`：[`expand_rules`] 的产物
/// - `kind`：选中是文本还是文件
/// - `content`：选中内容
///
/// # 与 `sadispatch::dispatch` 的关系
///
/// 后者返回 `Dispatch`（带 `Entry`），本函数把它映射回 `Rule`。
/// 多一层转换是为了让调用方拿到完整规则而不是裸 `Entry` —— 执行需要 `action`。
pub fn decide(rules: &[Rule], kind: SelectionKind, content: &str) -> Decision {
    decide_with_custom(
        rules,
        kind,
        content,
        &crate::custommatch::CustomMatchTable::new(),
    )
}

/// 同 [`decide`]，但带自定义匹配类型表（SA-12）。
///
/// # 为什么单独一个函数而不是给 `decide` 加参数
///
/// `decide` 有既有调用点与测试。加参数会让它们都要写空表，
/// 而绝大多数与自定义类型无关。
///
/// 生产路径（`kf-engine`）走本函数，把从配置装载的表传进来。
pub fn decide_with_custom(
    rules: &[Rule],
    kind: SelectionKind,
    content: &str,
    custom: &crate::custommatch::CustomMatchTable,
) -> Decision {
    let entries: Vec<Entry> = rules.iter().map(|r| r.entry.clone()).collect();
    match crate::sadispatch::dispatch_with_custom(&entries, kind, content, custom) {
        Dispatch::NoMatch => Decision::NoMatch,
        Dispatch::Single(e) => match find_rule(rules, &e) {
            Some(r) => Decision::Run(r.clone()),
            // 理论不可达：dispatch 返回的 Entry 必然来自 rules。
            // 但宁可在运行时退化成 NoMatch，也不 unwrap 让引擎崩。
            None => Decision::NoMatch,
        },
        Dispatch::Menu(es) => {
            let group: Vec<Rule> = es
                .iter()
                .filter_map(|e| find_rule(rules, e))
                .cloned()
                .collect();
            if group.is_empty() {
                Decision::NoMatch
            } else {
                Decision::Menu(group)
            }
        }
    }
}

/// 按 `Entry` 找回对应的 `Rule`。
///
/// # 🔴 为什么按「三字段全等」而不是按 `key`
///
/// `key` 只在组内唯一。两个不同 mapping 都可以有 `key = 1`。
/// 只比 `key` 会取到第一个匹配的规则，可能是完全不同的行为。
fn find_rule<'a>(rules: &'a [Rule], e: &Entry) -> Option<&'a Rule> {
    rules.iter().find(|r| {
        r.entry.match_type == e.match_type
            && r.entry.match_value == e.match_value
            && r.entry.key == e.key
    })
}

/// 从 `config.json` 的 `selectedAction` 值解析出 mapping 列表。
///
/// # 实测的生产配置形态（Round 72 核对）
///
/// ```json
/// {
///   "hotkey": "RShift",
///   "enable": true,
///   "mappings": [
///     {"matchType": "textType", "matchValue": "url",
///      "entries": [{"behavior": "open_url", "options": {...}}]},
///     ...
///   ]
/// }
/// ```
///
/// `entries` 里实际出现过的字段只有三个：
///
/// | 字段 | 出现 | 说明 |
/// |---|---|---|
/// | `behavior` | 4/4 | 必有 |
/// | `actionValue` | 1/4 | 仅 bilibili |
/// | `options` | 4/4 | **本 crate 不使用**（见下） |
///
/// 没有 `name` / `workingDir` / `action` —— 那三个是生成端补的。
///
/// # 🔴 `options` 为什么被忽略
///
/// `SelectedAction.ahk:46-48` 明确记录：
///
/// > 决策记录 (2026-09-05): 本版引擎不做 confirm/copyToClipboard/clearSelection
/// > 选项 —— 方案 D 菜单语义下这三个选项的行为未定义, 生成端 (任务 #29) 也
/// > 未把 entry.options 写进数据数组
///
/// 也就是说 **AHK 引擎从不读 `options`**，它只是 UI 端存着。本 crate 同样不读。
///
/// # 缺字段的处理
///
/// - `mappings` 缺失 / 不是数组 → 空表（不报错，等同未配置）
/// - 单个 mapping 缺 `matchType`/`matchValue` → 跳过该 mapping
/// - 单个 entry 缺 `behavior` → 跳过该 entry
///
/// 与 [`expand_rules`] 的「未知 matchType 静默跳过」同策略：一条坏数据不该让
/// 整个系统停摆。
pub fn parse_mappings(value: &serde_json::Value) -> Vec<Mapping> {
    let Some(list) = value.get("mappings").and_then(|m| m.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for m in list {
        let Some(mt) = m.get("matchType").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(mv) = m.get("matchValue").and_then(|v| v.as_str()) else {
            continue;
        };
        let mut entries = Vec::new();
        if let Some(es) = m.get("entries").and_then(|e| e.as_array()) {
            for e in es {
                let Some(behavior) = e.get("behavior").and_then(|v| v.as_str()) else {
                    continue;
                };
                entries.push(MappingEntry {
                    behavior: behavior.to_string(),
                    // 生成端才做行为包展开；配置里没有 action 字段。
                    action: None,
                    action_value: e
                        .get("actionValue")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    working_dir: e
                        .get("workingDir")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    name: e
                        .get("name")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                });
            }
        }
        out.push(Mapping {
            match_type: mt.to_string(),
            match_value: mv.to_string(),
            entries,
        });
    }
    out
}

/// 从 `selectedAction` 值取出主热键。
///
/// 返回 `None` 表示未配置或已禁用 —— 调用方不应注册任何触发键。
///
/// # 🔴 为什么 `enable == false` 也返回 `None`
///
/// `SelectedAction.ahk:68` 的守卫是 `hotkeyName == "" || entries.Length == 0`，
/// 不含 `enable`。但 `enable` 是**生成端**决定要不要调用 `SelectedActionInit` 的开关
/// （`SelectedAction.ahk:63` 「禁用/空热键时生成端输出空串不调用本函数」）。
///
/// 所以「`enable = false` ⇒ 不注册」是生成端语义，在这里落实。
pub fn parse_hotkey(value: &serde_json::Value) -> Option<String> {
    let enabled = value
        .get("enable")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !enabled {
        return None;
    }
    let hk = value.get("hotkey").and_then(|v| v.as_str())?;
    if hk.is_empty() {
        return None;
    }
    Some(hk.to_string())
}

/// `selectedAction.openBilibili` 的解析结果，控制 `open_bilibili` 的打开策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenBilibiliPolicy {
    /// 是否优先交给本机 PiliPlus（对应 `preferApp`，缺省为 `true`）。
    pub prefer_app: bool,
    /// 是否把 AV 号也视为优先应用可处理（对应 `appliesTo == "all"`，缺省为 `false`）。
    pub include_av: bool,
}

impl Default for OpenBilibiliPolicy {
    fn default() -> Self {
        Self {
            prefer_app: true,
            include_av: false,
        }
    }
}

/// 从 `selectedAction` 值解析 `openBilibili` 策略。
///
/// 读取 `value["openBilibili"]` 对象：
/// - `preferApp` 字符串 trim 后 ASCII 忽略大小写为 `"default"` → `prefer_app = false`；
///   其余（缺失/空/`"piliplus"`/未知/非字符串）→ `true`
/// - `appliesTo` 字符串 trim 后 ASCII 忽略大小写为 `"all"` → `include_av = true`；
///   其余 → `false`
/// - `openBilibili` 缺失或不是对象 → 整体返回默认策略
pub fn parse_open_bilibili_policy(value: &serde_json::Value) -> OpenBilibiliPolicy {
    let Some(obj) = value.get("openBilibili").and_then(|v| v.as_object()) else {
        return OpenBilibiliPolicy::default();
    };
    let prefer_app = !matches!(
        obj.get("preferApp").and_then(|v| v.as_str()),
        Some(s) if s.trim().eq_ignore_ascii_case("default")
    );
    let include_av = obj
        .get("appliesTo")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().eq_ignore_ascii_case("all"))
        .unwrap_or(false);
    OpenBilibiliPolicy {
        prefer_app,
        include_av,
    }
}

/// 执行一条规则时需要的宿主能力。
///
/// # 为什么是 trait 而不是直接调 Win32
///
/// `kf-core` 的红线是「纯逻辑模块可在任何平台单测」。执行要 `ShellExecute`、
/// 读写注册表、杀进程 —— 全是 Win32。抽成 trait 后，本模块的**分派决策**可以
/// 用假宿主测，Win32 实现留在 `kf-engine`。
///
/// # 与 [`crate::sahandlers::HandlerHost`] 的关系
///
/// 本 trait **继承** `HandlerHost`：分派层要用到它提供的注册表、进程、run 能力，
/// 再补上 `open_url` / `open_bilibili` 需要的「打开 URL」语义。
///
/// 实际实现里两者都是 `ShellExecute`，但**语义不同**：`run` 带工作目录（启动程序），
/// `open_url` 不带（打开链接）。分开命名是为了让调用点的意图可读。
pub trait ActionHost: crate::sahandlers::HandlerHost {
    /// 用系统默认程序打开一个 URL。
    ///
    /// 对应 AHK 的 `Run(Trim(content))` —— AHK 的 `Run` 对 `http(s)/ftp` 会自动
    /// 调用默认浏览器（`Execute.ahk:22-23` 的注释明确记录了这一点）。
    fn open_url(&mut self, url: &str) -> Result<(), String>;

    /// 读取当前 `open_bilibili` 策略（生产路径由宿主按配置注入）。
    fn open_bilibili_policy(&self) -> OpenBilibiliPolicy {
        OpenBilibiliPolicy::default()
    }

    /// 用优先应用（本机 PiliPlus）打开一个已经展开好的视频 URL（由 `actionValue` 模板生成）。
    ///
    /// - `url`：`actionValue` 模板展开后的 URL
    ///
    /// 返回 `Ok(true)` 表示已交给优先应用；`Ok(false)` 或错误表示未安装/不可用，
    /// 调用方回退到同一个 URL 交给默认浏览器。默认实现恒 `Ok(false)`（测试假宿主）。
    fn open_preferred_app(&mut self, _url: &str) -> Result<bool, String> {
        Ok(false)
    }

    /// 发起一次翻译（**异步语义**：宿主负责在后台完成后把译文显示给用户）。
    ///
    /// # 为什么返回 () 而不是译文
    ///
    /// 翻译要走网络（数百毫秒到数秒），而本函数在**主循环**里被调用 ——
    /// 同步等译文会卡住键盘。宿主实现应 spawn 线程并立即返回 Ok；
    /// 译文由宿主投递到提示队列（tiptqueue），主循环下一轮显示。
    ///
    /// 默认实现返回错误：不是所有宿主都能翻译（测试里的假宿主）。
    fn translate_selection(&mut self, _text: &str) -> Result<(), String> {
        Err("当前宿主不支持翻译".to_string())
    }

    /// 转发一个**插件动作**（`plugin:<插件>:<动作>`）。
    ///
    /// # 为什么需要它
    ///
    /// 选中动作的 `execute` 是一张**内置行为表**（open_url / open_path /
    /// magnet_download / open_bilibili / translate），它**不经过**
    /// `run_action_by_id` —— 而后者才有 `plugin:` 分支。
    /// 结果就是：热键能调插件，选中动作不能。
    ///
    /// 加这个方法把两条路接上：behavior 写 `plugin:xxx:yyy` 时，
    /// 由宿主把它转发给插件执行器。
    ///
    /// 默认实现返回错误：测试里的假宿主没有插件系统。
    fn run_plugin_action(&mut self, _plugin_id: &str, _action_id: &str) -> Result<(), String> {
        Err("当前宿主不支持插件动作".to_string())
    }
}

/// 一次执行的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Executed {
    /// 动作已执行。
    Done,
    /// 动作名不认识 —— 调用方应提示用户（AHK 是 `Tip("未知动作: " entry.action)`）。
    UnknownAction(String),
    /// 执行失败（含宿主返回的错误）。
    Failed(String),
}

/// 把 `%selected%` / `{selected}` 替换成选中内容。
///
/// # 🔴 两种占位符都要支持
///
/// `SelectedAction.ahk:54-55` 明确记录：
///
/// > `{selected}` 为规范形, `%selected%` 为兼容形（由 context/SelectionContext.ahk
/// > 归一处理）
///
/// 生产配置的 bilibili 用的是 `%selected%`（兼容形）。只支持规范形会让它失效。
pub fn substitute_selected(template: &str, selected: &str) -> String {
    template
        .replace("%selected%", selected)
        .replace("{selected}", selected)
}

/// 判断一段内容是否是注册表路径（`Execute.ahk:26-28` 的正则）。
///
/// # 规则
///
/// 取**首行**、去首尾空白，匹配：
///
/// ```text
/// ^(HKEY_CLASSES_ROOT|HKEY_CURRENT_USER|HKEY_LOCAL_MACHINE|HKEY_USERS|
///   HKEY_CURRENT_CONFIG|HKCR|HKCU|HKLM|HKU|HKCC)(\|$)
/// ```
///
/// 大小写不敏感（AHK 的 `i)` 前缀）。
///
/// # 🔴 必须检查分隔符
///
/// 只比前缀会让 `HKEY_FAKE\x` 或 `HKCRX` 误判。AHK 的 `(\|$)` 正是为此：
/// 前缀后必须是反斜杠或行尾。
pub fn is_registry_path(content: &str) -> bool {
    let first = crate::sahandlers::first_line_trimmed(content);
    const ROOTS: [&str; 10] = [
        "HKEY_CLASSES_ROOT",
        "HKEY_CURRENT_USER",
        "HKEY_LOCAL_MACHINE",
        "HKEY_USERS",
        "HKEY_CURRENT_CONFIG",
        "HKCR",
        "HKCU",
        "HKLM",
        "HKU",
        "HKCC",
    ];
    for root in ROOTS {
        if first.len() < root.len() {
            continue;
        }
        // 前缀比较必须大小写不敏感（AHK 的 `i)`）
        if !first[..root.len()].eq_ignore_ascii_case(root) {
            continue;
        }
        // 前缀之后必须是反斜杠或行尾
        let rest = &first[root.len()..];
        if rest.is_empty() || rest.starts_with('\\') {
            return true;
        }
    }
    false
}

/// 执行一条已决定要跑的规则。
///
/// # 覆盖范围
///
/// 只实现**生产配置实际用到的 4 种**（实测 `config.json` 的 4 个 mapping）：
///
/// | action | 来源 mapping | 实现 |
/// |---|---|---|
/// | `open_url` | `url` | `host.open_url(trim(content))` |
/// | `open_path` | `path` | 注册表路径 → `open_registry_key`，否则 `run` |
/// | `magnet_download` | `magnet` | [`crate::sahandlers::download_magnet`] |
/// | `open_bilibili` | `bilibili` | 先展开模板 URL；按 `openBilibili` 策略决定 BV（`appliesTo=all` 时含 AV）是否优先交给本机优先应用（`open_preferred_app`），未装/失败则同一 URL 走 `open_url` |
/// | `run` | `behavior = run` 或展开到 `run` 的行为包 | `actionValue`（空则 `%selected%`）逐行替换后启动进程，`workingDir` 非空时作为工作目录 |
///
/// `workingDir` 只对启动进程的分支（`open_path` / `run`）生效；`open_url` 等不启动本地进程的动作忽略它。
///
/// 其余动作（`open_folder`/`open`/`search`/`send_keys`/`script`/`copy`）
/// 返回 [`Executed::UnknownAction`] —— 尚未接入执行器的基础动作。
///
/// # 🔴 `open_path` 的注册表分支
///
/// `Execute.ahk:24-31`：`open_path` 不总是打开文件 —— 选中内容是注册表路径时
/// 转给 `OpenRegistryKey` 定位。这是 2026-09-10 并入的行为。
///
/// 少了这个分支，用户复制一个 `HKCU\Control Panel` 按 RShift 会得到
/// 「找不到文件」，而不是注册表编辑器跳到那个位置。
pub fn execute<H: ActionHost>(rule: &Rule, content: &str, host: &mut H) -> Executed {
    let trimmed = content.trim();
    match rule.action.as_str() {
        "open_url" => match host.open_url(trimmed) {
            Ok(()) => Executed::Done,
            Err(e) => Executed::Failed(e),
        },
        "open_path" => {
            if is_registry_path(content) {
                match crate::sahandlers::open_registry_key(host, content) {
                    Ok(_) => Executed::Done,
                    Err(e) => Executed::Failed(format!("{e:?}")),
                }
            } else {
                // 多文件用换行分隔（SelectedAction.ahk:55），逐个打开。
                //
                // 🔴 SA-02（2026-11-29 审计）：路径必须先过 `quote_if_space`。
                // AHK `Selection.ahk:27` 是 `Run(QuoteIfSpace(line))` —— 含空格的路径
                // （`C:\Program Files\...`）不加引号会被 ShellExecute 按空格截断，
                // 表现为「双击没反应」或打开了错误的东西。
                //
                // `execctx::quote_if_space` 早已存在且逐字节等价（`sahandlers.rs:429`
                // 的 run 分支就在用），只是 open_path 这一支漏了接线。
                let mut last_err = None;
                let wd = non_blank(&rule.working_dir);
                for line in crate::sahandlers::split_selection_lines(content) {
                    let quoted = crate::execctx::quote_if_space(line);
                    if let Err(e) = host.run(&quoted, wd) {
                        last_err = Some(e);
                    }
                }
                match last_err {
                    None => Executed::Done,
                    Some(e) => Executed::Failed(e),
                }
            }
        }
        "run" => {
            let template = if rule.action_value.trim().is_empty() {
                "%selected%"
            } else {
                rule.action_value.as_str()
            };
            let wd = non_blank(&rule.working_dir);
            match crate::sahandlers::run_replaced(host, template, content, wd) {
                Ok(_) => Executed::Done,
                Err(e) => Executed::Failed(e.to_string()),
            }
        }
        "magnet_download" => match crate::sahandlers::download_magnet(host, content) {
            Ok(_) => Executed::Done,
            Err(e) => Executed::Failed(format!("{e:?}")),
        },
        // bilibili：按策略（selectedAction.openBilibili）决定是否优先交给本机
        // 优先应用；未安装 / 启动失败则回退 actionValue 模板拼出的 URL（交给系统默认浏览器）。
        "open_bilibili" => {
            if rule.action_value.is_empty() {
                return Executed::Failed("open_bilibili 缺少 actionValue".to_string());
            }
            let url = substitute_selected(&rule.action_value, trimmed);
            let policy = host.open_bilibili_policy();
            let qualifies = crate::textmatch::is_bv_number(trimmed)
                || (policy.include_av && crate::textmatch::is_av_number(trimmed));
            if policy.prefer_app && qualifies && matches!(host.open_preferred_app(&url), Ok(true)) {
                return Executed::Done;
            }
            match host.open_url(&url) {
                Ok(()) => Executed::Done,
                Err(e) => Executed::Failed(e),
            }
        }
        // 划词翻译：只翻「非中文」。
        //
        // 中文 / 纯数字符号 ⇒ 静默返回 Done（用户要求：中文不弹窗）。
        // 判定的细节见 langdetect 模块（假名优先，避免日文被误判成中文）。
        "translate" => {
            if !crate::langdetect::needs_translation_to_zh(trimmed) {
                return Executed::Done;
            }
            match host.translate_selection(trimmed) {
                Ok(()) => Executed::Done,
                Err(e) => Executed::Failed(e),
            }
        }
        // 插件动作：`plugin:<插件>:<动作>`
        //
        // 🔴 必须在 `other` 之前：否则会被当成未知动作。
        //    解析失败要报**格式错**而不是「未知动作」—— 两者对用户的意义不同
        //    （前者是配置写错，后者是插件没加载），与 run_action_by_id 的取舍一致。
        other if crate::pluginaction::is_plugin_action(other) => {
            match crate::pluginaction::parse(other) {
                Some(p) => match host.run_plugin_action(p.plugin_id, p.action_id) {
                    Ok(()) => Executed::Done,
                    Err(e) => Executed::Failed(e),
                },
                None => Executed::Failed(format!(
                    "插件动作 id 格式错: {other}（应为 plugin:<插件>:<动作>）"
                )),
            }
        }
        other => Executed::UnknownAction(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mapping(mt: &str, mv: &str, behaviors: &[&str]) -> Mapping {
        Mapping {
            match_type: mt.to_string(),
            match_value: mv.to_string(),
            entries: behaviors
                .iter()
                .map(|b| MappingEntry {
                    behavior: b.to_string(),
                    action: None,
                    action_value: None,
                    working_dir: None,
                    name: None,
                })
                .collect(),
        }
    }

    // ---- 执行分派（用假宿主，不碰真实系统）----

    /// 🔴 选中动作必须能调插件动作（`plugin:<插件>:<动作>`）。
    ///
    /// 这是「划词翻译做成插件」的入口判据：选中动作走本模块的 execute，
    /// 不走 main.rs 的 run_action_by_id —— 后者才有 plugin: 分支。
    #[test]
    fn plugin_behavior_is_forwarded_to_host() {
        let m = mapping("textType", "text", &["plugin:translate:translate"]);
        let rules = expand_rules(&[m]);
        let mut host = FakeHost::default();
        let out = execute(&rules[0], "hello", &mut host);
        assert_eq!(out, Executed::Done, "插件动作应被转发并成功");
        assert_eq!(
            host.plugin_calls,
            vec![("translate".to_string(), "translate".to_string())],
            "应原样转发 plugin_id 与 action_id"
        );
    }

    /// 格式错要报「格式错」，不能报「未知动作」——
    /// 前者是配置写错，后者是插件没加载，对用户意义完全不同。
    #[test]
    fn malformed_plugin_behavior_reports_format_error() {
        let m = mapping("textType", "text", &["plugin::translate"]);
        let rules = expand_rules(&[m]);
        let mut host = FakeHost::default();
        let out = execute(&rules[0], "hello", &mut host);
        match out {
            Executed::Failed(e) => assert!(e.contains("格式错"), "应报格式错，实际: {e}"),
            other => panic!("应 Failed，实际 {other:?}"),
        }
    }

    /// 宿主不支持插件（默认实现）时要如实失败，不能谎报 Done。
    #[test]
    fn plugin_behavior_fails_when_host_has_no_plugins() {
        let m = mapping("textType", "text", &["plugin:x:y"]);
        let rules = expand_rules(&[m]);
        let mut host = NoPluginHost::default();
        let out = execute(&rules[0], "hello", &mut host);
        assert!(matches!(out, Executed::Failed(_)), "不支持时应 Failed");
    }

    /// 假宿主：记录被调用的动作，不真的执行。
    #[derive(Default)]
    struct FakeHost {
        plugin_calls: Vec<(String, String)>,
        urls: Vec<String>,
        runs: Vec<(String, Option<String>)>,
        reg_writes: Vec<(String, String, String)>,
        policy: OpenBilibiliPolicy,
        preferred_calls: Vec<String>,
        preferred_available: bool,
        preferred_error: bool,
        fail_on_run: bool,
    }

    impl crate::sahandlers::HandlerHost for FakeHost {
        fn read_registry_string(&mut self, _k: &str, _v: Option<&str>) -> Option<String> {
            // 报告「已注册 magnet 处理器」，让 download_magnet 走正常路径
            Some("C:\\x\\magnet.exe \"%1\"".to_string())
        }
        fn write_registry_string(&mut self, k: &str, v: &str, val: &str) -> Result<(), String> {
            self.reg_writes
                .push((k.to_string(), v.to_string(), val.to_string()));
            Ok(())
        }
        fn process_exists(&mut self, _n: &str) -> bool {
            false
        }
        fn close_process_and_wait(&mut self, _n: &str, _ms: u64) -> bool {
            true
        }
        fn run(&mut self, target: &str, wd: Option<&str>) -> Result<(), String> {
            if self.fail_on_run {
                return Err("模拟失败".to_string());
            }
            self.runs
                .push((target.to_string(), wd.map(|s| s.to_string())));
            Ok(())
        }
    }

    impl ActionHost for FakeHost {
        fn open_url(&mut self, url: &str) -> Result<(), String> {
            self.urls.push(url.to_string());
            Ok(())
        }
        fn open_bilibili_policy(&self) -> OpenBilibiliPolicy {
            self.policy
        }
        fn open_preferred_app(&mut self, url: &str) -> Result<bool, String> {
            self.preferred_calls.push(url.to_string());
            if self.preferred_error {
                return Err("模拟 PiliPlus 启动失败".to_string());
            }
            Ok(self.preferred_available)
        }
        fn run_plugin_action(&mut self, plugin_id: &str, action_id: &str) -> Result<(), String> {
            self.plugin_calls
                .push((plugin_id.to_string(), action_id.to_string()));
            Ok(())
        }
    }

    /// 不覆盖 run_plugin_action 的宿主 —— 用默认实现（返回错误）。
    #[derive(Default)]
    struct NoPluginHost(FakeHost);

    impl crate::sahandlers::HandlerHost for NoPluginHost {
        fn read_registry_string(&mut self, k: &str, v: Option<&str>) -> Option<String> {
            self.0.read_registry_string(k, v)
        }
        fn write_registry_string(&mut self, k: &str, v: &str, val: &str) -> Result<(), String> {
            self.0.write_registry_string(k, v, val)
        }
        fn process_exists(&mut self, n: &str) -> bool {
            self.0.process_exists(n)
        }
        fn close_process_and_wait(&mut self, n: &str, ms: u64) -> bool {
            self.0.close_process_and_wait(n, ms)
        }
        fn run(&mut self, cmd: &str, wd: Option<&str>) -> Result<(), String> {
            self.0.run(cmd, wd)
        }
    }

    impl ActionHost for NoPluginHost {
        fn open_url(&mut self, url: &str) -> Result<(), String> {
            self.0.open_url(url)
        }
        // 刻意不实现 run_plugin_action —— 用默认的错误实现
    }

    #[test]
    fn expand_with_packs_keeps_builtin_actions_passthrough() {
        // open_bilibili 在包目录里声明 entry.action="open"，但必须保持直通以保留 PiliPlus 策略。
        let mappings = vec![Mapping {
            match_type: "textType".to_string(),
            match_value: "bilibili".to_string(),
            entries: vec![MappingEntry {
                behavior: "open_bilibili".to_string(),
                action: None,
                action_value: Some("https://custom/%selected%".to_string()),
                working_dir: None,
                name: None,
            }],
        }];
        let mut packs = BTreeMap::new();
        packs.insert(
            "open_bilibili".to_string(),
            RulePackDefaults {
                action: "open".to_string(),
                action_value: "https://www.bilibili.com/video/%selected%".to_string(),
                working_dir: String::new(),
                name: "B站".to_string(),
            },
        );
        let rules = expand_rules_with_packs(&mappings, &packs);
        assert_eq!(rules[0].action, "open_bilibili");
        assert_eq!(rules[0].action_value, "https://custom/%selected%");
        // 空表委托与直接 expand_rules 结果一致
        assert_eq!(
            expand_rules(&mappings),
            expand_rules_with_packs(&mappings, &BTreeMap::new())
        );
    }

    #[test]
    fn expand_with_packs_resolves_defaults_and_entry_overrides() {
        let mappings = vec![Mapping {
            match_type: "textType".to_string(),
            match_value: "plain".to_string(),
            entries: vec![
                MappingEntry {
                    behavior: "my_runner".to_string(),
                    action: None,
                    action_value: None,
                    working_dir: None,
                    name: None,
                },
                MappingEntry {
                    behavior: "my_runner".to_string(),
                    action: None,
                    action_value: Some("custom %selected%".to_string()),
                    working_dir: Some("D:\\item_wd".to_string()),
                    name: Some("自定义".to_string()),
                },
            ],
        }];
        let mut packs = BTreeMap::new();
        packs.insert(
            "my_runner".to_string(),
            RulePackDefaults {
                action: "run".to_string(),
                action_value: "default %selected%".to_string(),
                working_dir: "D:\\pack_wd".to_string(),
                name: "包默认名".to_string(),
            },
        );
        let rules = expand_rules_with_packs(&mappings, &packs);
        assert_eq!(rules[0].action, "run");
        assert_eq!(rules[0].action_value, "default %selected%");
        assert_eq!(rules[0].working_dir, "D:\\pack_wd");
        assert_eq!(rules[0].name, "包默认名");
        assert_eq!(rules[1].action, "run");
        assert_eq!(rules[1].action_value, "custom %selected%");
        assert_eq!(rules[1].working_dir, "D:\\item_wd");
        assert_eq!(rules[1].name, "自定义");
    }

    #[test]
    fn expand_with_packs_leaves_unsupported_or_missing_packs_passthrough() {
        let mappings = vec![Mapping {
            match_type: "textType".to_string(),
            match_value: "plain".to_string(),
            entries: vec![
                MappingEntry {
                    behavior: "keys_pack".to_string(),
                    action: None,
                    action_value: None,
                    working_dir: None,
                    name: None,
                },
                MappingEntry {
                    behavior: "missing_pack".to_string(),
                    action: None,
                    action_value: None,
                    working_dir: Some("D:\\wd".to_string()),
                    name: None,
                },
            ],
        }];
        let mut packs = BTreeMap::new();
        packs.insert(
            "keys_pack".to_string(),
            RulePackDefaults {
                action: "send_keys".to_string(),
                action_value: String::new(),
                working_dir: "D:\\pack_wd".to_string(),
                name: "按键包".to_string(),
            },
        );
        let rules = expand_rules_with_packs(&mappings, &packs);
        assert_eq!(rules[0].action, "keys_pack");
        assert_eq!(rules[1].action, "missing_pack");
        assert_eq!(rules[1].working_dir, "D:\\wd");
    }

    #[test]
    fn execute_open_path_and_run_forward_working_dir() {
        let mut r = rule("open_path", "");
        r.working_dir = "D:\\wd".to_string();
        let mut host = FakeHost::default();
        assert_eq!(execute(&r, "C:\\dir\\file.txt", &mut host), Executed::Done);
        assert_eq!(host.runs.len(), 1);
        assert_eq!(host.runs[0].1.as_deref(), Some("D:\\wd"));

        // 空工作目录传 None（继承引擎 cwd）
        let r_empty = rule("open_path", "");
        let mut host2 = FakeHost::default();
        assert_eq!(
            execute(&r_empty, "C:\\dir\\file.txt", &mut host2),
            Executed::Done
        );
        assert_eq!(host2.runs[0].1, None);

        let mut rr = rule("run", "tool.exe %selected%");
        rr.working_dir = "D:\\run_wd".to_string();
        let mut host3 = FakeHost::default();
        assert_eq!(execute(&rr, "hello", &mut host3), Executed::Done);
        assert_eq!(host3.runs.len(), 1);
        assert!(host3.runs[0].0.contains("hello"));
        assert_eq!(host3.runs[0].1.as_deref(), Some("D:\\run_wd"));

        // action_value 为空时回退默认模板 %selected%
        let mut rr_default = rule("run", "");
        rr_default.working_dir = "D:\\run_wd".to_string();
        let mut host4 = FakeHost::default();
        assert_eq!(
            execute(&rr_default, "plain-text", &mut host4),
            Executed::Done
        );
        assert_eq!(host4.runs[0].0, "plain-text");
        assert_eq!(host4.runs[0].1.as_deref(), Some("D:\\run_wd"));
    }

    fn rule(action: &str, action_value: &str) -> Rule {
        Rule {
            entry: Entry {
                match_type: MatchType::TextType,
                match_value: "x".to_string(),
                key: 1,
            },
            action: action.to_string(),
            action_value: action_value.to_string(),
            working_dir: String::new(),
            name: action.to_string(),
        }
    }

    /// 用**真实生产配置的形态**解析，逐项核对。
    #[test]
    fn open_url_passes_the_trimmed_content() {
        let mut h = FakeHost::default();
        let r = execute(&rule("open_url", ""), "  https://a.com/x  ", &mut h);
        assert_eq!(r, Executed::Done);
        assert_eq!(h.urls, vec!["https://a.com/x"]);
    }

    #[test]
    fn open_path_runs_each_line_for_multi_file_selection() {
        // 多文件用换行分隔（SelectedAction.ahk:55）
        let mut h = FakeHost::default();
        let r = execute(&rule("open_path", ""), "D:\\a.txt\nD:\\b.txt", &mut h);
        assert_eq!(r, Executed::Done);
        assert_eq!(h.runs.len(), 2, "两个文件都要打开");
    }

    /// 🔴 SA-02（2026-11-29 审计）：含空格的路径必须加引号。
    ///
    /// AHK `Selection.ahk:27` 是 `Run(QuoteIfSpace(line))`。不加引号时
    /// ShellExecute 会按空格截断 —— `C:\Program Files\App\a.exe` 变成打开
    /// `C:\Program`，用户看到的是「双击没反应」。
    ///
    /// 这条测试断言的是**传给 host 的实际字符串**，不是「调用了几次」——
    /// 原测试只数次数，所以漏掉了引号问题。
    #[test]
    fn open_path_quotes_paths_containing_spaces() {
        let mut h = FakeHost::default();
        let r = execute(
            &rule("open_path", ""),
            r"C:\Program Files\App\a.exe",
            &mut h,
        );
        assert_eq!(r, Executed::Done);
        assert_eq!(h.runs.len(), 1);
        assert_eq!(
            h.runs[0].0, r#""C:\Program Files\App\a.exe""#,
            "含空格的路径必须被双引号包住，否则 ShellExecute 按空格截断"
        );
    }

    /// 对照：不含空格的路径**不加**引号（`quote_if_space` 的语义是「按需」）。
    ///
    /// 恒加引号会让某些程序把引号当路径的一部分，所以两个方向都要锁。
    #[test]
    fn open_path_leaves_paths_without_spaces_bare() {
        let mut h = FakeHost::default();
        let r = execute(&rule("open_path", ""), r"D:\a.txt", &mut h);
        assert_eq!(r, Executed::Done);
        assert_eq!(h.runs[0].0, r"D:\a.txt", "无空格时不加引号");
    }

    /// 🔴 注册表路径必须转给 open_registry_key，不能当文件打开。
    #[test]
    fn open_path_routes_registry_paths_to_the_registry_opener() {
        let mut h = FakeHost::default();
        let r = execute(&rule("open_path", ""), r"HKCU\\Control Panel", &mut h);
        assert_eq!(r, Executed::Done);
        // 🔴 注册表分支**也会调 run**，但跑的是 regedit.exe 而不是那个路径。
        //    第一版断言「runs 必须为空」是错的 —— 我误以为 open_registry_key
        //    不用 run。实际 sahandlers.rs:418 就是 `host.run(REGEDIT_PROCESS)`。
        assert_eq!(h.runs.len(), 1, "应启动一次 regedit");
        assert_eq!(
            h.runs[0].0, "regedit.exe",
            "跑的必须是 regedit，不是那个路径"
        );
        // 且必须写过 LastKey（让 regedit 打开时定位到该键）
        assert!(!h.reg_writes.is_empty(), "应记录 LastKey");
    }

    #[test]
    fn open_bilibili_substitutes_the_template() {
        let mut h = FakeHost::default();
        let r = execute(
            &rule("open_bilibili", "https://www.bilibili.com/video/%selected%"),
            "BV1xx",
            &mut h,
        );
        assert_eq!(r, Executed::Done);
        assert_eq!(h.urls, vec!["https://www.bilibili.com/video/BV1xx"]);
    }

    #[test]
    fn open_bilibili_prefers_piliplus_for_bv_number() {
        let mut h = FakeHost {
            preferred_available: true,
            ..Default::default()
        };
        let r = execute(
            &rule("open_bilibili", "https://www.bilibili.com/video/%selected%"),
            "BV1xx411c7mD",
            &mut h,
        );
        assert_eq!(r, Executed::Done);
        assert_eq!(
            h.preferred_calls,
            vec!["https://www.bilibili.com/video/BV1xx411c7mD".to_string()],
            "优先应用应收到模板展开后的 URL"
        );
        assert!(h.urls.is_empty(), "交给优先应用后不应再开浏览器");
    }

    #[test]
    fn open_bilibili_piliplus_uses_the_custom_template_url() {
        let mut h = FakeHost {
            preferred_available: true,
            ..Default::default()
        };
        let r = execute(
            &rule(
                "open_bilibili",
                "https://mirror.example/play?bvid=%selected%&from=keyflux",
            ),
            "BV1xx411c7mD",
            &mut h,
        );
        assert_eq!(r, Executed::Done);
        assert_eq!(
            h.preferred_calls,
            vec!["https://mirror.example/play?bvid=BV1xx411c7mD&from=keyflux".to_string()],
            "优先应用路径必须复用 actionValue 模板，不另拼 URL"
        );
        assert!(h.urls.is_empty());
    }

    #[test]
    fn open_bilibili_piliplus_error_falls_back_to_the_same_url() {
        let mut h = FakeHost {
            preferred_available: true,
            preferred_error: true,
            ..Default::default()
        };
        let r = execute(
            &rule("open_bilibili", "https://www.bilibili.com/video/%selected%"),
            "BV1xx411c7mD",
            &mut h,
        );
        assert_eq!(r, Executed::Done);
        assert_eq!(
            h.preferred_calls,
            vec!["https://www.bilibili.com/video/BV1xx411c7mD".to_string()]
        );
        assert_eq!(h.urls, vec!["https://www.bilibili.com/video/BV1xx411c7mD"]);
    }

    #[test]
    fn open_bilibili_falls_back_to_browser_without_piliplus() {
        let mut h = FakeHost::default();
        let r = execute(
            &rule("open_bilibili", "https://www.bilibili.com/video/%selected%"),
            "BV1xx411c7mD",
            &mut h,
        );
        assert_eq!(r, Executed::Done);
        assert_eq!(
            h.preferred_calls,
            vec!["https://www.bilibili.com/video/BV1xx411c7mD".to_string()]
        );
        assert_eq!(h.urls, vec!["https://www.bilibili.com/video/BV1xx411c7mD"]);
    }

    #[test]
    fn open_bilibili_keeps_av_on_browser_even_with_piliplus() {
        let mut h = FakeHost {
            preferred_available: true,
            ..Default::default()
        };
        let r = execute(
            &rule("open_bilibili", "https://www.bilibili.com/video/%selected%"),
            "av170001",
            &mut h,
        );
        assert_eq!(r, Executed::Done);
        assert!(h.preferred_calls.is_empty(), "默认策略下 AV 号不走优先应用");
        assert_eq!(h.urls, vec!["https://www.bilibili.com/video/av170001"]);
    }

    #[test]
    fn open_bilibili_prefer_app_false_skips_preferred_app() {
        let mut h = FakeHost {
            preferred_available: true,
            policy: OpenBilibiliPolicy {
                prefer_app: false,
                include_av: false,
            },
            ..Default::default()
        };
        let r = execute(
            &rule("open_bilibili", "https://www.bilibili.com/video/%selected%"),
            "BV1xx411c7mD",
            &mut h,
        );
        assert_eq!(r, Executed::Done);
        assert!(
            h.preferred_calls.is_empty(),
            "prefer_app=false 时不调用优先应用"
        );
        assert_eq!(h.urls, vec!["https://www.bilibili.com/video/BV1xx411c7mD"]);
    }

    #[test]
    fn open_bilibili_av_uses_preferred_app_when_policy_allows() {
        let mut h = FakeHost {
            preferred_available: true,
            policy: OpenBilibiliPolicy {
                prefer_app: true,
                include_av: true,
            },
            ..Default::default()
        };
        let r = execute(
            &rule("open_bilibili", "https://www.bilibili.com/video/%selected%"),
            "av170001",
            &mut h,
        );
        assert_eq!(r, Executed::Done);
        assert_eq!(
            h.preferred_calls,
            vec!["https://www.bilibili.com/video/av170001".to_string()]
        );
        assert!(h.urls.is_empty(), "交给优先应用后不应再开浏览器");
    }

    #[test]
    fn parse_open_bilibili_policy_defaults_and_overrides() {
        let parse = |s: &str| {
            let v: serde_json::Value = serde_json::from_str(s).unwrap();
            parse_open_bilibili_policy(&v)
        };
        assert_eq!(
            parse(r#"{}"#),
            OpenBilibiliPolicy {
                prefer_app: true,
                include_av: false
            }
        );
        assert_eq!(
            parse(r#"{"openBilibili": {}}"#),
            OpenBilibiliPolicy {
                prefer_app: true,
                include_av: false
            }
        );
        assert_eq!(
            parse(r#"{"openBilibili": {"preferApp": "default"}}"#),
            OpenBilibiliPolicy {
                prefer_app: false,
                include_av: false
            }
        );
        assert_eq!(
            parse(r#"{"openBilibili": {"preferApp": "piliplus", "appliesTo": "all"}}"#),
            OpenBilibiliPolicy {
                prefer_app: true,
                include_av: true
            }
        );
        assert_eq!(
            parse(r#"{"openBilibili": {"preferApp": "  DEFAULT ", "appliesTo": " ALL "}}"#),
            OpenBilibiliPolicy {
                prefer_app: false,
                include_av: true
            }
        );
        assert_eq!(
            parse(r#"{"openBilibili": "default"}"#),
            OpenBilibiliPolicy {
                prefer_app: true,
                include_av: false
            }
        );
        assert_eq!(
            parse(r#"{"openBilibili": 123}"#),
            OpenBilibiliPolicy {
                prefer_app: true,
                include_av: false
            }
        );
        assert_eq!(
            parse(r#"{"openBilibili": {"preferApp": 1, "appliesTo": false}}"#),
            OpenBilibiliPolicy {
                prefer_app: true,
                include_av: false
            }
        );
        assert_eq!(
            parse(r#"{"openBilibili": {"preferApp": "unknown", "appliesTo": "bv"}}"#),
            OpenBilibiliPolicy {
                prefer_app: true,
                include_av: false
            }
        );
    }

    #[test]
    fn open_bilibili_without_template_fails_loudly() {
        // 缺 actionValue 时不能拼出空 URL 然后「成功」
        let mut h = FakeHost::default();
        match execute(&rule("open_bilibili", ""), "BV1xx", &mut h) {
            Executed::Failed(msg) => assert!(msg.contains("actionValue"), "{msg}"),
            other => panic!("应为失败，实际 {other:?}"),
        }
    }

    #[test]
    fn unimplemented_actions_report_unknown_instead_of_doing_nothing() {
        // 生产配置不用这些，但不能静默「成功」
        for a in ["open_folder", "search", "send_keys", "script", "copy"] {
            let mut h = FakeHost::default();
            match execute(&rule(a, ""), "x", &mut h) {
                Executed::UnknownAction(name) => assert_eq!(name, a),
                other => panic!("{a} 应报 UnknownAction，实际 {other:?}"),
            }
            assert!(h.urls.is_empty() && h.runs.is_empty(), "不该有任何副作用");
        }
    }

    #[test]
    fn run_failure_is_reported_not_swallowed() {
        let mut h = FakeHost {
            fail_on_run: true,
            ..Default::default()
        };
        match execute(&rule("open_path", ""), "D:\\a.txt", &mut h) {
            Executed::Failed(msg) => assert!(msg.contains("模拟失败"), "{msg}"),
            other => panic!("应为失败，实际 {other:?}"),
        }
    }

    /// 🔴 两种占位符都要替换。
    ///
    /// 生产配置的 bilibili 用 `%selected%`（兼容形），只支持 `{selected}`
    /// 会让它变成一个字面量 URL，打开 404。
    #[test]
    fn substitutes_both_placeholder_forms() {
        assert_eq!(
            substitute_selected("https://a/%selected%", "BV1xx"),
            "https://a/BV1xx"
        );
        assert_eq!(
            substitute_selected("https://a/{selected}", "BV1xx"),
            "https://a/BV1xx"
        );
    }

    #[test]
    fn substitute_leaves_templates_without_placeholders_alone() {
        assert_eq!(substitute_selected("https://a/b", "ignored"), "https://a/b");
    }

    // ---- 注册表路径判定 ----

    #[test]
    fn recognises_registry_roots() {
        for p in [
            r"HKEY_CURRENT_USER\Control Panel",
            r"HKEY_LOCAL_MACHINE\SOFTWARE",
            r"HKCR\magnet",
            r"HKCU\x",
            r"HKLM\x",
            r"HKU\x",
            r"HKCC\x",
            r"HKEY_CLASSES_ROOT\x",
            r"HKEY_USERS\x",
            r"HKEY_CURRENT_CONFIG\x",
        ] {
            assert!(is_registry_path(p), "{p} 应识别为注册表路径");
        }
    }

    #[test]
    fn registry_root_alone_is_a_path() {
        // AHK 的 (\\|$) 允许行尾
        assert!(is_registry_path("HKCU"));
    }

    /// 🔴 前缀相同但不是注册表路径 —— 必须靠分隔符排除。
    #[test]
    fn prefix_without_separator_is_not_a_registry_path() {
        for p in ["HKCUX", "HKLMfoo", "HKEY_CURRENT_USERX", "HKEY_FAKE\\x"] {
            assert!(!is_registry_path(p), "{p} 不是注册表路径");
        }
    }

    #[test]
    fn registry_check_is_case_insensitive() {
        // AHK 的正则有 i) 前缀
        assert!(is_registry_path(r"hkcu\x"));
        assert!(is_registry_path(r"Hkey_Current_User\x"));
    }

    #[test]
    fn registry_check_uses_first_line_only() {
        // Execute.ahk:26 取 StrSplit(content, "`n")[1]
        assert!(is_registry_path(
            r"HKCU\x
D:\other.txt"
        ));
        assert!(!is_registry_path(
            r"D:\file.txt
HKCU\x"
        ));
    }

    #[test]
    fn plain_path_is_not_registry() {
        assert!(!is_registry_path(r"D:\a.txt"));
        assert!(!is_registry_path("https://example.com"));
    }

    // ---- 配置解析（Round 72）----

    /// 用**真实生产配置的形态**解析，逐项核对。
    #[test]
    fn parses_the_production_config_shape() {
        let v: serde_json::Value = serde_json::from_str(
            r#"
        {
          "hotkey": "RShift",
          "enable": true,
          "mappings": [
            {"matchType": "textType", "matchValue": "url",
             "entries": [{"behavior": "open_url", "options": {}}]},
            {"matchType": "textType", "matchValue": "path",
             "entries": [{"behavior": "open_path", "options": {}}]},
            {"matchType": "textType", "matchValue": "magnet",
             "entries": [{"behavior": "magnet_download", "options": {}}]},
            {"matchType": "textType", "matchValue": "bilibili",
             "entries": [{"behavior": "open_bilibili",
                            "actionValue": "https://www.bilibili.com/video/%selected%",
                            "options": {}}]}
          ]
        }
        "#,
        )
        .expect("JSON 应能解析");

        let ms = parse_mappings(&v);
        assert_eq!(ms.len(), 4);
        assert_eq!(ms[0].match_value, "url");
        assert_eq!(ms[0].entries[0].behavior, "open_url");
        assert_eq!(ms[3].match_value, "bilibili");
        assert_eq!(
            ms[3].entries[0].action_value.as_deref(),
            Some("https://www.bilibili.com/video/%selected%")
        );

        // 端到端：解析 → 展开 → 分发
        let rules = expand_rules(&ms);
        assert_eq!(rules.len(), 4);
        match decide(&rules, SelectionKind::Text, "https://example.com") {
            Decision::Run(r) => assert_eq!(r.action, "open_url"),
            other => panic!("应为直接执行，实际 {other:?}"),
        }
    }

    /// `options` 被忽略 —— AHK 引擎从不读它（SelectedAction.ahk:46-48）。
    #[test]
    fn options_field_is_ignored() {
        let v: serde_json::Value = serde_json::from_str(
            r#"
        {"mappings": [{"matchType": "textType", "matchValue": "url",
          "entries": [{"behavior": "open_url",
                         "options": {"confirm": true, "copyToClipboard": true}}]}]}
        "#,
        )
        .unwrap();
        let ms = parse_mappings(&v);
        assert_eq!(ms.len(), 1);
        assert_eq!(ms[0].entries[0].behavior, "open_url");
        // 解析结果里没有任何 options 的痕迹
        let rules = expand_rules(&ms);
        assert_eq!(rules[0].action, "open_url");
    }

    #[test]
    fn missing_mappings_yields_empty() {
        let v: serde_json::Value = serde_json::from_str(r#"{"hotkey": "RShift"}"#).unwrap();
        assert!(parse_mappings(&v).is_empty());
    }

    #[test]
    fn non_array_mappings_yields_empty() {
        let v: serde_json::Value = serde_json::from_str(r#"{"mappings": "oops"}"#).unwrap();
        assert!(parse_mappings(&v).is_empty());
    }

    #[test]
    fn mapping_without_match_type_is_skipped() {
        let v: serde_json::Value = serde_json::from_str(
            r#"
        {"mappings": [
          {"matchValue": "url", "entries": [{"behavior": "open_url"}]},
          {"matchType": "textType", "matchValue": "path",
           "entries": [{"behavior": "open_path"}]}
        ]}
        "#,
        )
        .unwrap();
        let ms = parse_mappings(&v);
        assert_eq!(ms.len(), 1, "缺 matchType 的那条应被跳过");
        assert_eq!(ms[0].match_value, "path");
    }

    #[test]
    fn entry_without_behavior_is_skipped() {
        let v: serde_json::Value = serde_json::from_str(
            r#"
        {"mappings": [{"matchType": "textType", "matchValue": "url",
          "entries": [{"actionValue": "x"}, {"behavior": "open_url"}]}]}
        "#,
        )
        .unwrap();
        let ms = parse_mappings(&v);
        assert_eq!(ms[0].entries.len(), 1, "缺 behavior 的那条应被跳过");
        assert_eq!(ms[0].entries[0].behavior, "open_url");
    }

    // ---- 主热键 ----

    #[test]
    fn hotkey_requires_enable_and_nonempty() {
        let mk = |enable: bool, hk: &str| {
            serde_json::from_str::<serde_json::Value>(&format!(
                r#"{{"enable": {enable}, "hotkey": "{hk}"}}"#
            ))
            .unwrap()
        };
        assert_eq!(
            parse_hotkey(&mk(true, "RShift")),
            Some("RShift".to_string())
        );
        assert_eq!(parse_hotkey(&mk(false, "RShift")), None, "禁用时不该注册");
        assert_eq!(parse_hotkey(&mk(true, "")), None, "空热键不该注册");
    }

    #[test]
    fn hotkey_defaults_to_disabled_when_enable_missing() {
        // 缺 enable 字段 = 未启用，不能当成 true
        let v: serde_json::Value = serde_json::from_str(r#"{"hotkey": "RShift"}"#).unwrap();
        assert_eq!(parse_hotkey(&v), None);
    }

    /// 🔴 未提供展开结果时，`action` 直通为 `behavior`。
    ///
    /// 与「无行为包」时的生成端一致（`behaviors.rs:157-163` 的 passthrough）。
    #[test]
    fn action_passes_through_to_behavior_when_not_expanded() {
        let ms = vec![mapping("textType", "url", &["open_url"])];
        let rules = expand_rules(&ms);
        assert_eq!(rules[0].action, "open_url");
    }

    /// 提供了展开结果时，`action` 用展开值，`behavior` 保留原值。
    ///
    /// 用户行为包场景：`behavior` 是包 ID，`action` 是包里的基础动作。
    #[test]
    fn expanded_action_overrides_behavior_but_behavior_is_kept() {
        let mut m = mapping("textType", "url", &["my_pack"]);
        m.entries[0].action = Some("open_url".to_string());
        let rules = expand_rules(&[m]);
        assert_eq!(rules[0].action, "open_url", "应用展开值");
        assert_eq!(rules[0].name, "my_pack", "name 回退用 behavior 而非 action");
    }

    #[test]
    fn expands_entries_in_config_order() {
        // 数组顺序 = 匹配优先级，不能被重排
        let ms = vec![
            mapping("textType", "url", &["open_url"]),
            mapping("textType", "path", &["open_path"]),
        ];
        let rules = expand_rules(&ms);
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[0].entry.match_value, "url");
        assert_eq!(rules[1].entry.match_value, "path");
    }

    #[test]
    fn keys_start_at_one_and_increment_within_a_mapping() {
        // 菜单按 1-9 选，key=0 按不出来
        let ms = vec![mapping(
            "textType",
            "url",
            &["open_url", "copy", "send_keys"],
        )];
        let rules = expand_rules(&ms);
        assert_eq!(rules[0].entry.key, 1);
        assert_eq!(rules[1].entry.key, 2);
        assert_eq!(rules[2].entry.key, 3);
    }

    #[test]
    fn unknown_match_type_drops_the_whole_mapping() {
        // 写错的 matchType 只让该 mapping 失效，不崩
        let ms = vec![
            mapping("nonsense", "x", &["a", "b"]),
            mapping("textType", "url", &["open_url"]),
        ];
        let rules = expand_rules(&ms);
        assert_eq!(rules.len(), 1, "未知类型的两条都不该进表");
        assert_eq!(rules[0].entry.match_value, "url");
    }

    #[test]
    fn missing_name_falls_back_to_action() {
        let ms = vec![mapping("textType", "url", &["open_url"])];
        let rules = expand_rules(&ms);
        assert_eq!(rules[0].name, "open_url");
    }

    #[test]
    fn production_config_shape_yields_four_rules() {
        // 实测的生产配置：4 个 mapping，每个 1 条
        let ms = vec![
            mapping("textType", "url", &["open_url"]),
            mapping("textType", "path", &["open_path"]),
            mapping("textType", "magnet", &["magnet_download"]),
            mapping("textType", "bilibili", &["open_bilibili"]),
        ];
        let rules = expand_rules(&ms);
        assert_eq!(rules.len(), 4);
        for r in &rules {
            assert_eq!(r.entry.key, 1, "每组只有一条，key 都是 1");
        }
    }

    #[test]
    fn production_config_decides_run_not_menu() {
        // 🔴 生产配置每组 1 条 ⇒ 永不弹菜单
        let ms = vec![mapping("textType", "url", &["open_url"])];
        let rules = expand_rules(&ms);
        match decide(&rules, SelectionKind::Text, "https://example.com") {
            Decision::Run(r) => assert_eq!(r.action, "open_url"),
            other => panic!("应为直接执行，实际 {other:?}"),
        }
    }

    #[test]
    fn two_entries_in_one_mapping_decides_menu() {
        // 用户加第二条就会走菜单
        let ms = vec![mapping("textType", "url", &["open_url", "copy"])];
        let rules = expand_rules(&ms);
        match decide(&rules, SelectionKind::Text, "https://example.com") {
            Decision::Menu(g) => {
                assert_eq!(g.len(), 2);
                assert_eq!(g[0].entry.key, 1);
                assert_eq!(g[1].entry.key, 2);
            }
            other => panic!("应为菜单，实际 {other:?}"),
        }
    }

    #[test]
    fn no_matching_rule_decides_no_match() {
        let ms = vec![mapping("textType", "bilibili", &["open_bilibili"])];
        let rules = expand_rules(&ms);
        assert_eq!(
            decide(&rules, SelectionKind::Text, "https://example.com"),
            Decision::NoMatch
        );
    }

    #[test]
    fn empty_config_decides_no_match() {
        assert_eq!(
            decide(&[], SelectionKind::Text, "anything"),
            Decision::NoMatch
        );
    }

    #[test]
    fn find_rule_compares_all_three_fields_not_just_key() {
        // 🔴 只比 key 会取到另一个 mapping 的规则
        let ms = vec![
            mapping("textType", "url", &["open_url"]),
            mapping("textType", "path", &["open_path"]),
        ];
        let rules = expand_rules(&ms);
        // 两个规则 key 都是 1，但 match_value 不同
        let path_entry = rules[1].entry.clone();
        let found = find_rule(&rules, &path_entry).unwrap();
        assert_eq!(
            found.action, "open_path",
            "不能因为 key 都是 1 就取到 open_url"
        );
    }
}
