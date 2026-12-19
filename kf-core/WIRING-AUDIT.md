# 接线审计（Round 48）

> 历史文档（Round 48）：记录 AHK 时代的接线扫描结果，文中路径、脚本与旧实现引用已失效；当前实现见 Rust crate。

> 方法：剥离所有 `#[cfg(test)]` 块后，统计每个 `pub` 项在**生产代码**里的引用数。
> `kf-core` 内跨文件引用 + `kf-engine` + `examples` 三处都为 0 才算「生产代码零调用」。
> 脚本：`%TEMP%\kf_wire48b.py`（一次性，不提交）。

## 一、结论摘要

| 分类 | 数量 | 处置 |
|---|---|---|
| **真死代码**（设计上不该存在） | 0 | — |
| **库 API 待接**（设计上该等调用方） | 18 | 保留，记录调用方 |
| **仅探针调用**（需真机验证） | 2 | 保留 |

**没有需要删除的死代码。** 但「等待调用方」这个状态必须写清楚，否则半年后
没人知道这些 API 是故意留着还是忘了接。

## 二、逐项清单

### 2.1 `execctx`（变量系统）—— 整个模块零生产调用

| 项 | kf-core | kf-engine | 说明 |
|---|---|---|---|
| `ExecContext` | 0 | 0 | 🔴 零调用 |
| `expand` | 0 | 0 | 🔴 零调用 |
| `ExpandError` | 0 | 0 | 🔴 零调用 |
| `set_text` | 0 | 0 | 🔴 零调用 |
| `quote_if_space` | 0 | 0 | 🔴 零调用 |
| `Value::render` | 0 | 0 | 🔴 零调用 |

**注**：`kf-engine/main.rs:45` 的 `Value` 是 `kf_core::expr::Value`（表达式引擎），
与本模块的 `execctx::Value` 无关。审计脚本按名字匹配时会误算，已核实。

**为什么留着**：它是动作库 L2 的执行基础。调用方是「执行 `CommandStep` 时展开
模板」，而那条路径（`StepAction` 执行）目前只走 `SendKeys`/`Run` 的固定字符串，
没有模板展开。**接它的前提是先有 `StepAction` 的模板字段**，那是下一步的工作。

### 2.2 `actionlib`（动作目录）—— 整个模块零生产调用

| 项 | kf-core | kf-engine | 说明 |
|---|---|---|---|
| `ActionSpec` / `ParamShape` | 0 | 0 | 🔴 零调用 |
| `spec_for` / `label_for` | 0 | 0 | 🔴 零调用 |
| `needs_value` / `shape_needs_value` | 0 | 0 | 🔴 零调用 |

**为什么留着**：调用方是 **UI 设置面板**（`config-ui-reactor`），不是引擎。
引擎按 `actionTypeID` 分派执行，不需要「这个类型叫什么名字」。

🔴 **但这里有个真实问题**：`config-ui-reactor` 是独立 crate，它没有依赖
`kf-core`。所以 `actionlib` 现在**没有任何可能的调用方**。

### 2.3 `selection_get` —— 部分零调用

| 项 | kf-core | kf-engine | examples | 说明 |
|---|---|---|---|---|
| `get_selection` | 7 | 2 | 2 | ✅ 已接线 |
| `extract` | 0 | 0 | 0 | 🔴 零调用 |
| `parse_hdrop` | 0 | 0 | 0 | 🔴 零调用 |
| `poll_until` | 0 | 0 | 0 | 🔴 零调用 |
| `POLL_INTERVAL_MS` | 0 | 0 | 0 | 🔴 零调用 |
| `TIMEOUT_MS` | 0 | 0 | 3 | ⚠ 仅探针 |

**注意**：`extract` / `parse_hdrop` / `poll_until` 是 `get_selection` 的**内部
实现步骤**，但被声明为 `pub`。它们零调用是因为调用方用的是 `get_selection`
这个入口。**这是 `pub` 范围过宽，不是死代码。**

### 2.4 `textmatch` —— 部分零调用

| 项 | kf-core | kf-engine | examples | 说明 |
|---|---|---|---|---|
| `hit` | 1 | 3 | 0 | ✅ 已接线 |
| `match_text_type` | 0 | 0 | 1 | ⚠ 仅探针 |
| `FeatureSpec` | 0 | 0 | 0 | 公开类型，`SPECS` 的元素 |
| `ascii_lower` | 0 | 0 | 0 | 🔴 零调用（内部辅助，被 `hit` 用） |

## 三、处置决定

| 项 | 决定 | 理由 |
|---|---|---|
| `selection_get` 的 `extract`/`parse_hdrop`/`poll_until` | **降为 `pub(crate)`** | 它们是内部步骤，`pub` 是范围过宽 |
| `execctx` 整个模块 | **保留，等 `StepAction` 模板字段** | 有明确的、下一步就要做的调用方 |
| `actionlib` 整个模块 | **保留，但记录风险** | 见下 |
| `textmatch::ascii_lower` | 保留 `pub` | 它是 `SPECS` 语义的一部分，探针可能要用 |

### 3.0 决策落地（Round 98）：**删除 `actionlib`**，不接线

原方案 A（让 `config-ui-reactor` 依赖 `kf-core`）经核实**不可行**，理由有二：

**① `kf-core` 不是零依赖。** 它依赖 `windows = "=0.62.2"`（6 个 feature，
含 COM / Shell / DataExchange / Memory / Input），还有 `serde` + `serde_json`。
面板为了用一份 255 行的纯数据表，要拖进整个 `windows` crate —— 而面板自己已经用了
`windows-sys`，两套 Win32 绑定并存。

**② 面板的实现更强，不是等价物。** `config-ui-reactor/src/services/action_editor.rs:57` 的
`ACTION_TYPES` 是 `(id, label_key, hide_in_abbr)` 三元组：

```rust
(0, "200", false), (1, "201", false), ..., (4, "204", true), (5, "205", true), ...
```

- `label_key` 是**本地化键**，支持中英文切换；`actionlib` 是硬编码中文 `label`
- 第三位 `hide_in_abbr` 让缩写语境过滤掉 4/5；`actionlib` 没有这个概念

所以两者**不可互换**，`actionlib` 是一份更弱的重复定义。

**结论：删除。** `kf-core` 少 255 行 + 10 个自测（832 → 822）。
引擎按 ID 分派执行，从来不需要「这个类型叫什么名字」；面板需要，且已经有了更好的。

### 3.1 `actionlib` 的真实风险（已核实，不是推测）

实测的 crate 依赖关系（`Cargo.toml` 逐个查）：

| crate | 依赖 kf-* |
|---|---|
| `kf-core` | 无 |
| `kf-engine` | `kf-core` |
| `command-input` | 无 |
| `config-ui-reactor` | **无** |
| `devtools` | 无 |

而 `config-ui-reactor` 确实在处理动作配置：`src/server/dto.rs:152` 有
`#[serde(rename = "actionTypeID")]`，`src/app/messages.rs:131` 有「切换动作类型」
的消息。**但它只把 `actionTypeID` 当数字透传，没有类型目录。**

所以 `actionlib` 目前**没有任何可能的调用方**：

- `kf-engine` 按 ID 分派执行，不需要「这个类型叫什么名字」
- `config-ui-reactor` 是唯一需要标签和参数形态的地方，但它不依赖 `kf-core`

**结论：`actionlib` 是一个「位置正确、但依赖链没打通」的模块。**

两条路，**需要决策**：

| 方案 | 做法 | 代价 |
|---|---|---|
| A | `config-ui-reactor` 加依赖 `kf-core` | 引入一个 path 依赖，但 `kf-core` 无外部依赖，代价小 |
| B | `actionlib` 移到 `config-ui-reactor` | 引擎失去这份目录（如果将来引擎要做「按名字查类型」） |

**我倾向 A**：`kf-core` 是纯逻辑零依赖，`config-ui-reactor` 依赖它不会带来
版本冲突；而 `actionlib` 属于「配置语义」，引擎和 UI 都该看到同一份定义。

🔴 **这是本轮发现的真实架构问题，不是我编的。在决策前 `actionlib` 保持现状**
（有测试、无调用方），不删也不假装已接线。

## 四、复现方法

```
# 剥离测试块后统计生产引用
python %TEMP%\kf_wire48b.py
```

判据：`kf-core`（排除定义文件）+ `kf-engine` + `examples` 三处引用数都为 0
才标记为「生产代码零调用」。
