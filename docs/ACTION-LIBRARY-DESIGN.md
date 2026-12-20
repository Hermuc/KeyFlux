# KeyFlux 内置动作库设计方案

> **历史设计文档（2026-11-28）**：本文是动作库/变量系统的设计草案，「现状盘点 / 未移植 /
> 待确认」只反映设计当时的状态（AHK 引擎尚在）。AHK 引擎、`bin/lib/**`、`tools/oracle.ps1`
> 已于 2026-12-01 退场删除；`data/config.json` 现为活配置，`custom_functions.ahk` 已不在仓库。
> 下文 AHK 源文件引用仅作历史溯源，**现行 Rust 实现位置见 §2.1 与文末「现行实现对照」**。
>
> 目标：用 Rust 内置动作库替代 `data/custom_functions.ahk` 的任意脚本能力，
> 并借鉴 Quicker 的动作组合模型。
>
> 本文只做设计，不含实现。所有事实标注来源，未确认的标〔待确认〕。

---

## 一、先纠正我上一轮的一个判断

我上一轮说「`SelectedAction` 在生产配置里几乎没被使用（只有 1 处含『选中』字样）」。

**这个判断是错的。** 我用「注释里含『选中』字样」去数，数的是注释不是功能。

实际查 `config.json` 的 `selectedAction` 字段：

```json
{
  "hotkey": "RShift",
  "enable": true,
  "mappings": [
    { "matchType": "textType", "matchValue": "url",      "entries": [{"behavior": "open_url"}] },
    { "matchType": "textType", "matchValue": "path",     "entries": [{"behavior": "open_path"}] },
    { "matchType": "textType", "matchValue": "magnet",   "entries": [{"behavior": "magnet_download"}] },
    { "matchType": "textType", "matchValue": "bilibili", "entries": [{"behavior": "open_bilibili"}] }
  ]
}
```

**这是启用状态，绑在 RShift 上，4 条规则。** 选中一段 URL 按 RShift 会打开它，
选中磁力链接会调下载，选中 B 站链接会打开 B 站。

所以：**KeyFlux 已经有一套「根据选中内容类型决定行为」的机制**，它就是 Quicker
那套「取数据 → 判断 → 执行」的雏形。这不是要从零造，是要移植。

---

## 二、现状盘点（实测）

### 2.1 能力现状（2026-12-19 核对；设计时原列「未移植」已全部落地）

| 能力 | 原 AHK 位置（已删） | 现行 Rust 实现 |
|---|---|---|
| 步骤列表 + 窗口守卫 | — | `kf-core/src/commandresolver.rs` |
| 动作数据化（9 类） | — | `kf-core/src/actionplan.rs`（TypeID 1–9；TypeID 8 见 `kf-core/src/builtincode.rs`） |
| 选中文本获取 | `bin/lib/context/SelectionContext.ahk` | `kf-core/src/selection.rs` + `selection_get.rs` + `selection_capture.rs` + `selection_platform.rs`（剪贴板全格式快照 `clipboard.rs` / `clipboard_win.rs`） |
| 选中内容类型匹配 | `bin/lib/rules/SelectedAction/Matching.ahk` | `kf-core/src/textmatch.rs`（`match_text_type`）+ `textfeature.rs` + `sadispatch.rs` |
| 选中动作菜单 | `bin/lib/rules/SelectedAction/Menu.ahk` | `kf-core/src/samenu.rs`（纯逻辑）+ `kf-engine/src/menusurface.rs` / `actionhost.rs`（Win32 宿主） |
| 占位符替换 `{selected}` | `SelectionContext.ahk:43-55` | `kf-core/src/execctx.rs` 的 `ExecContext::expand` |

> 设计当时（2026-11-28）的盘点原文：选中文本获取、类型匹配、菜单与 `{selected}` 替换列为
> 「❌ 未移植」。2026-12-19 复核已按上表位置全部实现；AHK 源文件均已删除。

### 2.2 `SelectionContext.Get()` 的历史实现（19 行，`SelectionContext.ahk:16-35`，AHK 已删）

```ahk
static Get(silent := true) {
  saved := ClipboardAll()      ; 完整快照（含文件类剪贴板）
  A_Clipboard := ""
  Send("^c")                    ; 模拟 Ctrl+C
  if not (ClipWait(0.4)) {      ; 等 400ms
    A_Clipboard := saved
    return {type: "", content: ""}
  }
  isFile := DllCall("IsClipboardFormatAvailable", "UInt", 15)   ; CF_HDROP
  content := A_Clipboard
  A_Clipboard := saved          ; 恢复原剪贴板
  return {type: isFile ? "file" : "text", content: RTrim(content, "`r`n")}
}
```

**关键事实**：它靠「发 Ctrl+C + 读剪贴板 + 恢复剪贴板」实现。现行 Rust 移植见
`kf-core/src/selection_get.rs` / `selection_platform.rs`（剪贴板完整快照与恢复在
`kf-core/src/clipboard.rs` / `clipboard_win.rs`）。

这意味着移植它需要：
1. `ClipboardAll` 的等价物 —— 保存**全部**剪贴板格式，不只是文本
2. 发 Ctrl+C（已有 `send_keys`）
3. `ClipWait` 轮询（`IsClipboardFormatAvailable` + 超时）
4. `IsClipboardFormatAvailable(15)` = `CF_HDROP`（文件列表）

这些在 `kf-engine/src/winexec.rs` 里**已经有一部分**：剪贴板写入（`CF_UNICODETEXT`）已实现。
缺的是**读取全部格式并恢复**。

---

## 三、Quicker 的模型拆解

根据官方文档与介绍（来源见文末），Quicker 的动作由这些要素构成：

| 要素 | 说明 | KeyFlux 对应 |
|---|---|---|
| 基础模块 | 获取选中文本、模拟按键、发文本、开网址、操作文件 | 部分有（SendKeys / ActivateOrRun） |
| **变量** | 步骤间传数据，如 `{选中}` | ❌ **没有** |
| **条件判断** | 按变量值走不同分支 | ❌ 只有窗口守卫 |
| **循环** | 重复执行 | ❌ 没有 |
| 动作库 | 可分享的动作集合 | ❌ 没有 |
| 可视化编辑 | 拖拽组合 | ❌ 没有（KeyFlux 用 JSON 配置） |

**核心差别是「变量」。** 没有变量，「多个步骤」就只是「按顺序执行几个固定动作」；
有了变量，才是「流程」。

---

## 四、三层设计

### L1：内置动作库（把已有的整理好）

**做什么**：把 TypeID 1-9 的 9 类动作整理成一份**带元数据的注册表**，供设置面板
渲染成可选项，替代当时「用户手写 AHK 函数」的方式。

> 落地状态：未按本文草案名新建 `kf-core/src/actioncatalog.rs`；现行动作计划与执行在
> `kf-core/src/actionplan.rs` / `builtincode.rs` / `action.rs` / `executor.rs`（详见 §2.1）。

```rust
// kf-core/src/actioncatalog.rs（新增）

/// 一个可选动作的元数据。用于设置面板渲染与校验。
pub struct ActionSpec {
    /// 稳定的字符串 ID，写进配置。改名会破坏已有配置，故不复用。
    pub id: &'static str,
    /// 显示名（中文）
    pub label: &'static str,
    /// 分组，用于面板分类
    pub group: ActionGroup,
    /// 参数定义
    pub params: &'static [ParamSpec],
    /// 产出什么类型的值（None = 无产出）
    pub output: Option<ValueKind>,
}

pub struct ParamSpec {
    pub name: &'static str,
    pub label: &'static str,
    pub kind: ParamKind,
    pub required: bool,
}

pub enum ParamKind {
    Text,          // 任意字符串，可含占位符
    Path,          // 文件/文件夹路径
    Url,
    KeySequence,   // AHK 风格按键序列
    Enum(&'static [&'static str]),
    Number,
}
```

**为什么先做这个**：

1. 它不改变任何执行路径 —— 纯增量，零回归风险
2. 它让「内置动作」变得**可发现**：用户从列表里选，而不是查文档
3. 它是 L2 的前提：变量系统需要知道每个动作产出什么类型

**工作量估计**：约 300-400 行（注册表 + 参数校验 + 测试）。

---

### L2：变量系统（质变点）

**做什么**：让步骤能产出值，后续步骤能引用。

```rust
/// 执行上下文：步骤间传递数据。
pub struct ExecContext {
    /// 命名变量。键是用户起的名字（如 "选中"、"路径"）。
    vars: BTreeMap<String, Value>,
    /// 内置变量，不可覆盖。
    /// - `{selected}` 当前选中文本/文件路径
    /// - `{clipboard}` 剪贴板文本
    /// - `{date}` / `{time}` 当前日期时间
    builtins: BuiltinVars,
}

pub enum Value {
    Text(String),
    Path(String),
    Files(Vec<String>),   // CF_HDROP 多文件
    Number(i64),
}

/// 占位符替换：把 "搜索 {选中}" 变成 "搜索 实际内容"。
///
/// 🔴 与 AHK 的 `{selected}` 兼容（SelectionContext.ahk:43-45 已定义该占位符），
///    所以 L2 不是发明新语法，是把已有的单占位符扩展成多变量。
pub fn expand(template: &str, ctx: &ExecContext) -> Result<String, ExpandError>;
```

**关键设计决策**：

| 决策 | 选择 | 理由 |
|---|---|---|
| 占位符语法 | `{name}`，与现有 `{selected}` 一致 | 已有约定，不另造一套 |
| 未定义变量 | **报错**，不替换成空串 | 静默替换成空会让用户以为动作成功 |
| 转义 | `{{` → `{` | 与 KFR3 载荷的转义思路一致 |
| 变量作用域 | 单次动作执行内 | 跨动作共享需要持久化，不在本轮 |

**必须先做的前置**：移植 `SelectionContext::Get()`（现已落地，见 `kf-core/src/selection_get.rs` 等）。

```rust
// kf-core/src/selection.rs（设计时已存在 139 行；现行选中获取实现见 selection_get.rs）

/// 获取当前选中内容。
///
/// # 实现要点（对应 SelectionContext.ahk:16-35）
///
/// 1. **保存全部剪贴板格式** —— 不只是文本。用户剪贴板里可能是文件列表，
///    只保存文本会在恢复时把文件列表弄丢。
/// 2. 发 Ctrl+C，轮询 400ms
/// 3. 用 `IsClipboardFormatAvailable(CF_HDROP=15)` 判断是文件还是文本
/// 4. **恢复原剪贴板** —— 无论成功失败都要恢复
pub fn get_selection() -> Result<Selection, SelectionError>;
```

**工作量估计**：

| 子项 | 行数 |
|---|---|
| 剪贴板完整保存/恢复 | 150-200 |
| `get_selection()` | 60-80 |
| 变量系统 + `expand()` | 200-250 |
| 测试 | 200+ |
| **合计** | **约 600-700 行** |

---

### L3：流程控制（可选）

**做什么**：条件分支、循环。

```rust
pub enum Step {
    /// 执行一个动作
    Action { spec_id: String, params: BTreeMap<String, String> },
    /// 条件分支
    If { condition: Condition, then: Vec<Step>, else_: Vec<Step> },
    /// 循环
    Loop { count: LoopCount, body: Vec<Step> },
}

pub enum Condition {
    /// 变量等于某值
    VarEquals { name: String, value: String },
    /// 变量非空
    VarNotEmpty { name: String },
    /// 窗口条件（复用现有 ConditionType）
    Window(ConditionType, String),
}
```

**为什么放最后**：

1. 它有**无限循环**风险 —— 需要步数上限、超时中断，否则会锁死引擎
2. 真实使用频率低：Quicker 9000+ 动作里，大部分是 3-5 步线性流程
3. 它让配置格式变复杂，而配置格式一旦发布就难改

**工作量估计**：约 400-500 行（含步数上限与超时保护）。

---

## 五、与现有架构的衔接

### 5.1 复用而非重建

| 现有 | 复用方式 |
|---|---|
| `CommandStep` 的守卫语义 | 直接复用，`Step` 是它的超集 |
| `ConditionType` | L3 的条件判断直接用它 |
| `ActionPlan` | L1 的注册表指向它，不新建执行路径 |
| `{selected}` 占位符 | L2 扩展它，不换语法 |
| `selection.rs` | L2 扩展它，不新建模块 |

### 5.2 配置格式演进

现有：
```json
"hotkeys": {
  "cw": [{"actionTypeID": 3, "actionValueID": 1}]
}
```

L2 之后：
```json
"hotkeys": {
  "cw": [{
    "actionTypeID": 3,
    "actionValueID": 1,
    "bindOutput": "窗口ID"        // 新增：把产出存到这个变量
  }],
  "cx": [{
    "actionTypeID": 6,
    "keysToSend": "{text}搜索 {窗口ID}"   // 引用前面的变量
  }]
}
```

**兼容性**：新字段可选，旧配置不写就行为不变。符合 C8（不需要读旧配置兼容，
但也不要无谓破坏）。

---

## 六、需要你决策的点

| # | 问题 | 选项 | 我的建议 |
|---|---|---|---|
| 1 | 做哪几层 | L1 / L1+L2 / 全部 | **L1+L2** |
| 2 | `SelectedAction` 菜单要移植吗 | 是 / 否 / 只移植匹配不移植菜单 | 见下 |
| 3 | 循环要不要 | 要 / 不要 | **先不要** |

### 关于第 2 点：`SelectedAction` 的菜单

`Menu.ahk`（283 行）实现的是「选中文字 → 按 RShift → 弹出序号菜单 → 按数字选择」。

**移植它意味着要做一套新的 UI**（AHK 用的是自绘 `InputTipWindow`）。

三个选项：

| 方案 | 说明 | 代价 |
|---|---|---|
| A. 全移植 | 菜单 + 匹配 + 执行 | 需要新 UI，约 600 行 |
| B. **只移植匹配** | 保留「按类型自动执行」，不做菜单 | 你现在配置的 4 条规则**都是单 entry**，不需要菜单 |
| C. 不移植 | 完全放弃 | RShift 功能消失 |

**我建议 B**，理由是实测：你的 4 条映射每条都只有 1 个 entry，
「匹配到就直接执行」完全够用。菜单是为「一条规则多个候选」设计的，你没用到。

---

## 七、实施顺序（若采纳 L1+L2 + 方案 B）

| 阶段 | 内容 | 可验证性 |
|---|---|---|
| 1 | 剪贴板完整保存/恢复 | ✅ 可测（读写剪贴板） |
| 2 | `get_selection()` | ✅ 可测（发 Ctrl+C 读结果） |
| 3 | 文本类型匹配（url/path/magnet/bilibili） | ✅ 纯逻辑，可测 |
| 4 | 变量系统 + `expand()` | ✅ 纯逻辑，可测 |
| 5 | 动作库注册表（L1） | ✅ 纯数据，可测 |
| 6 | 接进引擎 | ⚠️ 需真实运行 |

**前 5 步全部可测**，只有最后一步需要切换验证。

---

## 八、我不确定的地方（设计当时；下方为历史记录）

> 2026-12-19 核对：AHK 源文件（`Matching.ahk` 等）已随 AHK 退场删除，下表待确认项已由
> 现行 Rust 实现回答，位置见 §2.1 与 §十。

| # | 项 | 状态 |
|---|---|---|
| 1 | `ClipboardAll` 在 Rust 里怎么等价实现 | 〔待确认〕需要实测 Win32 剪贴板格式枚举 |
| 2 | 你的 4 条 `textType` 规则的具体匹配算法 | 〔待确认〕需读 `Matching.ahk:1-246` 全部 |
| 3 | `open_bilibili` 等 behavior 的完整清单 | 〔待确认〕可能还有更多没在配置里出现的 |
| 4 | 设置面板要不要同步改 | 〔待确认〕L1 注册表要不要渲染进 UI |

---

## 九、来源

- Quicker 官方介绍：https://getquicker.net/
- Quicker 组合动作开发文档：https://docs.getquicker.net/v2/
- 异次元软件介绍（模块清单）：https://www.iplaysoft.com/quicker.html
- 本地代码（现行）：`kf-core/src/selection.rs`、`selection_get.rs`、`textmatch.rs`、`sadispatch.rs`、
  `samenu.rs`、`execctx.rs`、`commandresolver.rs`、`actionplan.rs`、`builtincode.rs`；
  `kf-engine/src/actionhost.rs`、`menusurface.rs`
- 历史 AHK 代码（已随 2026-12-01 AHK 退场删除）：`bin/lib/context/SelectionContext.ahk`、
  `bin/lib/rules/SelectedAction/*.ahk`
- 本地配置：`D:\PortableApps\KeyFlux-compiled\data\config.json`

## 十、现行实现对照（2026-12-19 核对）

- 剪贴板全格式快照/恢复：`kf-core/src/clipboard.rs`、`clipboard_win.rs`
- 选中文本获取：`kf-core/src/selection.rs`、`selection_get.rs`、`selection_capture.rs`、`selection_platform.rs`
- 选中内容类型匹配：`kf-core/src/textmatch.rs`、`textfeature.rs`、`sadispatch.rs`、`sahandlers.rs`
- 选中动作菜单 / 链式等待：`kf-core/src/samenu.rs`（纯逻辑）、`kf-engine/src/menusurface.rs` + `actionhost.rs`（宿主）
- 占位符展开（`{selected}` / `%selected%`）：`kf-core/src/execctx.rs`
- 动作计划与执行：`kf-core/src/actionplan.rs`、`builtincode.rs`、`action.rs`、`executor.rs`
