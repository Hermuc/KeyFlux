# KeyFlux Lua 插件系统设计文档

> 版本：v4 · 2026-11-30
> 状态：**已废弃（2026-12-12）** —— Lua 运行时已从引擎移除，`mlua` 依赖已删除，
> 随包插件全部改为 `kind=builtin`（Rust），第三方插件走 `kind=exe`（独立进程 + JSON-RPC）。
> 本文件保留为**历史决策记录**，解释当时为什么选 Lua、踩过哪些坑；不要据此实现新插件。
> 定位：本文件是 `docs/HANDOFF-LUA-PLUGIN.md` 的设计续篇。交接文档回答「为什么选 Lua」，本文件回答「怎么落地」。

---

## 0. 方向自检：Neovim 的精华在哪，我们学到了几条

设计过程中出现过三次方向性偏差，记在这里以免重犯：

| # | Neovim 精华 | 早期版本的错误 | 最终方案 |
|---|---|---|---|
| **E1** | **约定优于配置**：目录结构即 API，无需清单 | 强制每个插件都写 `plugin.json` | 单文件插件零清单；清单只在申请危险权限时才需要 |
| **E2** | **零成本起步**：3 行代码可跑 | 要求 3 个文件 | `plugins/hello.lua` 一个文件即可 |
| **E3** | **可组合**：插件能互相 require | 每插件独立 Lua 实例，阻断组合 | 单实例 + 每插件独立 `_ENV` |
| **E4** | **惰性内建于语言**：require 缓存 + 薄入口 | 启动时即建实例、加载入口 | 首次触发才 require |
| **E5** | **用户可覆盖**：`after/` 不改源码改行为 | 未设计 | 用户目录优先于内置 |

### 0.1 一处关键澄清：安全边界到底在哪

早期版本用「每插件独立 Lua 实例」当隔离手段。这是**解决错问题**：

| 隔离手段 | 能防住 | 防不住 | 是真边界吗 |
|---|---|---|---|
| Lua 实例隔离 | 插件 A 篡改插件 B 的 Lua 状态 | 插件 A 调 `kf.send.keys` 注入按键 | ❌ |
| **Rust 侧 `ApiView::check`** | **越权调用危险能力** | 无 | ✅ **是真边界** |

危险能力全是 Rust 函数，调用必经能力入口。**权限检查在那里，Lua 层怎么隔离都只是纵深防御**。用实例隔离换掉可组合性，代价大而收益小。

---

## 1. 幻觉审计（本项目累计，全部已核实）

> 本节记录设计过程中被证伪的断言。保留它们，是为了让后来者知道哪些「看起来合理」的话是错的。

### 1.1 已证伪并撤回

| # | 曾写下的断言 | 证据 | 修正后的事实 |
|---|---|---|---|
| H1 | 「现有 12 个 `pluginmgr` 测试」 | grep `#[test]` | `pluginmgr.rs` **29 个**、`pluginload.rs` **8 个** |
| H2 | `LuaPlugin { lua: Rc<Lua> }` | docs.rs mlua 0.12.3 auto traits | `mlua::Lua` 是 `Send + Sync`，直接持有即可 |
| H3 | 沙箱「移除 os/io/package/debug」 | `StdLib` 文档：仅 `DEBUG` / `FFI` / `ALL` 标 **(unsafe)** | `debug` 与 `ffi` **默认未加载**；`os` / `io` / `package` **默认已加载**，须显式移除 |
| H4 | 新增 `api` 字段做版本约束 | `CONTRACTS.md:1058` | `specVersion` 管**清单格式**、`api` 管**插件能力**，二者正交 |
| H5 | `entry.kind: "lua"` 可直接用 | `generator/plugins.rs:331-352`、`:518` | 生成端**硬拒**非 script；且渲染时**静默跳过** |
| H6 | 能力面 11 个方法 | `CONTRACTS.md:258-266` | **7 命名空间 / 23 方法** |
| H7 | 能力层无争议 | `CONTRACTS.md:1177` 已否决「加 `PluginApi` trait」 | 必须论证「前提已变」，且明确只服务 Lua 插件 |
| H8 | 动作绑定是开放问题 | `pluginaction.rs`、`actionplan.rs:385-401` | **已实现**：`plugin:<id>:<action>`，生成端点号自动转冒号 |
| H9 | 「20 插件约 440KB」 | 22KB 乘 20 推算 | 标「推算，未实测」 |
| H10 | 「指令数 200 万每次」 | 无依据 | 标「初始值，M2 实测标定」 |
| H11 | mlua 的 0.53MB / 3.14µs / 22KB | 转引交接文档，**未复现** | 标注来源，M0 复现 |

### 1.2 仓库级硬约束（这些不是通用插件系统会遇到的）

| # | 约束 | 证据 | 对设计的影响 |
|---|---|---|---|
| **H-1** | 钩子回调体与主循环体被**静态禁止**出现 `tap_vk` / `SendInput` / `keybd_event` | `main.rs:5101` 测试 `hook_and_main_loop_never_inject_input_inline` | `send.keys` 与 `send.text` 必须走异步执行通道，否则该测试变红 |
| **H-2** | 主循环每轮 `sleep(5ms)`，且钩子与主循环**同线程** | `main.rs:3687`；`:5158` 注释 | 执行预算是**正确性要求**，不是优化项 |
| **H-3** | `deny.toml` 的许可 allow 表 | `deny.toml:19-35` | M0 须核 vendored Lua 源码的许可是否在表内 |
| **H-4** | `deps-audit` 只覆盖 config-ui-reactor / command-input / devtools | `deps-watch.yml:52` | `kf-core` 与 `kf-engine` **不在供应链审计内** |
| **H-5** | 两个内置插件均 `bundled: true`，配置项 3 / 9 个，依赖命令框会话与对话框轮询 | `data/plugins/*/plugin.json` | 佐证「内置插件留 builtin」，不要迁移 |

---

## 2. 现状：交接文档要点

**一句话**：插件框架完整，但加载器是死的。

`plugin.json` 里的 `entry.file` 被完全忽略；`pluginhost.rs:147` 用硬编码 `match` 分派到两个 Rust 函数：

```rust
// kf-engine/src/pluginhost.rs:147（M1 前的签名）
fn run_entry(&mut self, entry_func: &str, api: &ApiView) -> Result<Vec<PendingAction>, String> {
    match entry_func {
        "EverythingSearchMain" => everything_search_main(...),
        "QuickSwitchMain"     => quick_switch_main(...),
        other => Err(format!("未知插件入口: {other}")),
    }
}
```

**所谓插件，就是编译进主程序的普通 Rust 函数**——不是 dll，不是 exe。

### 2.1 待实现三项（交接文档给出的量级）

| 项 | 内容 | 估算 |
|---|---|---|
| ① | `ApiView` 加能力方法 | 约 130 行 |
| ② | `run_entry` 支持脚本入口 | 约 50 行 |
| ③ | 沙箱与防护 | 约 40 行 |

### 2.2 四条红线

1. **选中文字采集必须异步**——要发 `Ctrl+C` 等剪贴板，耗时 0.4 到 0.6 秒；同步做在钩子回调里会被系统卸载钩子。
2. **采集期间必须吞键**，否则用户按的键会混进剪贴板。
3. **错误信息必须 `set_name`**，否则报错会混入宿主行号，AI 无法定位。
4. **主循环 `sleep(5ms)`**，Lua 跑在主循环内，单脚本超时拖慢所有热键。

### 2.3 四个开放问题

清单格式、AHK 兼容、内置插件是否迁移、动作绑定方式。
> 其中**动作绑定已有答案**（见 H8），不再是开放问题。

---

## 3. Neovim 插件系统调研

> 来源：本机 Neovim 0.12.6 的 `share/nvim/runtime/doc/`。以下为**归纳与再表述**，非原文摘录。

### 3.1 九种机制：精华、代价、是否适用

| 机制 | 精华在哪 | 代价 | KeyFlux |
|---|---|---|---|
| **目录约定即 API** | 无清单、无注册步骤，放对位置就是插件 | 无法前置声明权限 | 🟢 **分层借鉴**（见 5.1） |
| **plugin/ 薄入口** | 启动只挂命令与键位，业务延迟加载 | 入口写错则不工作 | 🟢 借鉴 |
| **require 与缓存** | 首次执行后缓存，二次零成本；模块级状态合法 | 缓存全局共享 | 🟢 借鉴加命名空间前缀 |
| **`_G` 共享** | 插件间传状态的唯一通道 | 可被污染 | 🟢 借鉴为 `kf.shared` |
| **runtimepath 顺序与 after/** | 用户不改源码即可覆盖行为 | 路径多则查找变慢 | 🟢 借鉴为「用户目录优先」 |
| **autoload** | 弥补 Vimscript 无模块系统 | 命名必须严格匹配 | 🔴 不适用（Lua 有 require） |
| **ftplugin** | 按 filetype 复用初始化 | 需要 filetype 概念 | 🔴 不适用 |
| **pack start 与 opt** | 区分自动加载与按需启用 | 多一层目录 | 🟢 借为 `enabled` |
| **health 约定发现** | 按路径自动发现检查项 | 无 | 🟢 直接借鉴 |
| **SemVer 与 deprecate** | 破坏性变更可预告、可追踪 | 需要纪律 | 🟢 直接借鉴 |

### 3.2 三条值得记住的原则

1. **薄入口**：启动加载的文件只挂命令与键位，**不要** eager `require` 业务模块；真正的 `require` 放进回调里。
2. **防重入**：用 `loaded_<name>` 标记，避免重复初始化，同时允许用户阻止加载。
3. **配置与初始化分离**：`setup(opts)` 只覆盖默认值，不含初始化逻辑。

### 3.3 Neovim 缺的四件事

无权限模型、无执行预算、无异步强制、无强制清单。
**前三个 KeyFlux 必须补；第四个恰恰不该补成强制**——这正是第 0 节 E1 与 E2 的由来。

---

## 4. 差异分析

### 4.1 本质差异

```
Neovim:  输入 -> 事件循环 -> 插件（可慢、可信、全能力）
KeyFlux: 低级钩子 -> 决策(<1ms) -> 主循环(5ms/轮) -> 插件（必须快、不可信、受限）
```

| 维度 | Neovim | KeyFlux | 后果 |
|---|---|---|---|
| 插件可信度 | 可信 | **不可信** | 必须有权限模型 |
| 时间预算 | 无 | 钩子 <1ms，主循环 5ms 每轮 | 必须有执行预算 |
| 失败后果 | 某命令报错 | **整个键盘失灵** | 必须隔离加超时中断 |
| 慢操作 | 用户等待 | 拖慢所有热键 | 必须强制异步 |

### 4.2 逐条借鉴决策与照抄风险

| # | 机制 | 决策 | 照抄的风险 |
|---|---|---|---|
| N1 | 目录约定 | **分层**：单文件零清单 / 目录需清单 | 🟡 一刀切照抄「无清单」会让危险能力无从前置声明 |
| N2 | 薄入口 | 借加首次触发才 require | 🔴 全量加载会推迟钩子安装，用户感知为「键盘有延迟」 |
| N3 | require 缓存 | 借加命名空间前缀 | 🟡 完全隔离会杀死可组合性 |
| N4 | `_G` 共享 | 借为 `kf.shared` | 🟡 无限制共享可被污染，需命名空间化 |
| N5 | runtimepath 顺序 | 借为「用户目录优先于内置」 | 🟢 低 |
| N6 | autoload | **不采用** | 🟡 是 Vimscript 语言缺陷的补丁，Lua 已有 require |
| N7 | ftplugin | **不采用** | 🔴 无 filetype 概念，硬套属概念污染 |
| N8 | 事件与 autocmd | 借词表，引擎侧分发 | 🔴 直连 `EventBus`：其回调要求 `Send`，Lua 闭包不满足，**编译不过** |
| N9 | pack start 与 opt | 借为 `enabled` | 🟢 低 |
| N10 | health 与 deprecate | 直接借 | 🟢 低 |

### 4.3 与既有契约的两处冲突（必须正面回答）

#### 冲突一：能力层 vs `CONTRACTS.md:1177`

契约否决「给插件加 `PluginApi` trait」的理由是：Rust 插件直调同进程函数，加层是纯转发、无收益。

**那个结论的前提是**：插件是编译进主程序的 Rust 函数。

**Lua 让这个前提失效**：Lua 无法直接调 Rust 函数，能力层**不是可选抽象，而是唯一通道**。

> **处理方式**：不推翻契约，而是补一条适用条件——
> 「第 3.7 节的否决针对 **Rust 内建插件**仍然有效；本设计新增的 `kf` 能力层**只服务 Lua 插件**，Rust 内建插件继续直调函数，两者不共用。」

#### 冲突二：Lua 同进程 vs 已冻结的 L2 JSON-RPC 协议

`CONTRACTS.md:248-256` 已冻结 L2 协议：stdio、一行一消息、JSON-RPC 2.0、method 名与 APIBridge 同名、`-32001` 表示权限拒绝、宿主为「未来 Rust 守护进程」。

| 方案 | 描述 | 优点 | 缺点 |
|---|---|---|---|
| **R1 并存分工** | Lua 同进程跑轻量插件；L2 跑重型或需崩溃隔离的插件 | 各取所长；冻结协议不浪费 | 两套能力实现，维护翻倍 |
| R2 Lua 全面取代 | 只有 Lua，L2 标记废弃 | 实现最少 | 放弃崩溃隔离；与冻结契约冲突 |
| R3 Lua 作为 L2 宿主 | Lua 插件仍跑子进程 | 隔离最好，复用冻结协议 | **每插件一进程，IPC 延迟必然超出 5ms 预算** |

**推荐 R1**，但**须用户拍板**（Q1）。R3 在安全上更强，R2 在实现上最省。

### 4.4 KeyFlux 独有的三条设计约束

| 约束 | 来源 | 设计要求 |
|---|---|---|
| **C-a 注入必须出主循环** | H-1 静态测试 | `send.*` 不能同步调用，必须投递到执行通道 |
| **C-b 预算即正确性** | H-2 同线程 5ms | 单动作预算按「主循环可接受延迟」反推，而非拍脑袋 |
| **C-c 能力面须覆盖会话内交互** | H-5 内置插件形态 | 若不提供会话内拦截与轮询，Lua 插件只能做无状态动作 |

---
## 5. 设计

### 5.1 两种插件形态（核心）

```
<插件根>/                              # 默认 <config 目录>/plugins
├── hello.lua                          # ① 单文件插件：零清单
├── timer.lua
└── my_plugin/                         # ② 目录插件：需清单
    ├── plugin.json
    ├── main.lua
    └── lua/my_plugin/impl.lua
```

| | ① 单文件 | ② 目录 |
|---|---|---|
| 元数据来源 | **文件名推导** id | `plugin.json` |
| 权限 | **基础能力集**（无需声明） | 可申请全部 6 种 |
| 入口 | 整个文件即入口 | `entry.file` |
| 适用 | 用户随手写的小工具 | 需要注入按键 / 读剪贴板 / 操作窗口 |
| 起步成本 | **3 行** | 2 个文件 |

**基础能力集**（单文件插件自动获得）：
`kf.action`、`kf.on`、`kf.log`、`kf.tip`、`kf.config`（自己作用域）、`kf.shared`。

**不含**：`selection`、`run`、`window`、`send`——这些必须写清单声明。

> 🔴 **这解决了「权限前置悖论」**：不是靠「先执行后问」，而是靠「**基础能力不需要权限，危险能力必须声明**」。单文件插件根本碰不到危险能力，所以零清单是安全的。

### 5.2 架构分层

```mermaid
flowchart TD
    subgraph L0["L0 平台层 kf-engine"]
        HOOK["键盘钩子线程 禁止注入 H-1 守护"]
        LOOP["主循环 sleep 5ms 禁止注入 H-1 守护"]
        EXEC["执行通道 SendInput 只能在此"]
    end
    subgraph L1["L1 桥接 pluginhost"]
        DISP["入口分派"]
        CAP["23 个能力实现 权限检查在此"]
        EVB["事件桥"]
    end
    subgraph L2["L2 宿主 kf-core"]
        MGR["PluginManager"]
        API["ApiView 真安全边界"]
        BUS["EventBus"]
    end
    subgraph L3["L3 运行时 kf-lua"]
        VM["单 Lua 实例"]
        ENV["每插件独立 _ENV"]
        BUDGET["执行预算"]
    end
    subgraph L4["L4 插件 磁盘"]
        SINGLE["单文件 .lua"]
        DIR["id 目录 plugin.json"]
    end
    HOOK -->|"只投递"| LOOP
    LOOP --> DISP
    SINGLE --> DISP
    DIR --> DISP
    DISP --> VM
    VM --> ENV
    VM --> BUDGET
    VM -->|"kf.action"| MGR
    VM -->|"能力调用"| CAP
    CAP --> API
    CAP -->|"注入类"| EXEC
    BUS --> EVB
    EVB -->|"主循环分发"| VM
```

**关键**：Lua **永不进入钩子线程**；注入类能力经 `EXEC` 通道，满足 H-1。

### 5.3 分层与模块边界（模块职责表）

| 模块 | 位置 | 职责 | 明确不做 |
|---|---|---|---|
| `kf-lua`（新增 crate） | `kf-lua/` | 单 Lua 实例、`_ENV` 隔离、预算、值转换 | 不碰 Win32、不判权限 |
| `pluginhost.rs` | `kf-engine` | 入口分派、23 个能力实现、事件桥、执行通道 | 不实现 Lua 语义 |
| `pluginmgr.rs` | `kf-core` | 注册、动作表、错误累积（**改动最小**） | 不知道 Lua 存在 |
| `apibridge.rs` | `kf-core` | 权限到命名空间映射（**不动**） | 不做能力实现 |
| `pluginload.rs` | `kf-core` | 清单解析（扩展 `kind`） | 不执行脚本 |

**分层硬约束**：`kf-core` 保持零 `mlua` 依赖，继续能在 Linux CI 跑纯逻辑测试。

### 5.4 加载顺序与隔离

**加载顺序**（确定性）：
1. 扫插件根，按 **id 字典序**排序（沿用现有 `load_all` 的 `dirs.sort()`）。
2. 分类：单文件直接登记；目录读清单。
3. 校验 `id` / `entry` / 权限词表。
4. **拓扑排序** `dependencies`，检测环，环上插件全拒并报错。
5. 跳过 `enabled: false`。
6. 登记「动作名到插件 id」映射（**不建 Lua 实例**）。

**隔离（v4 修正）**：

| 隔离面 | 早期方案 | 最终方案 |
|---|---|---|
| Lua 实例 | 每插件一个 | **全局一个** |
| 全局变量 | 天然隔离 | 每插件独立 `_ENV`，`_G` 只读白名单 |
| require 范围 | 每插件独立 `package.path` | 单 `package.path`，但只允许 require 自己的 `<id>.*` 或已声明依赖的 |
| 模块缓存 | 每实例独立 | 单缓存（与 Neovim 一致，模块级状态合法） |
| 权限边界 | 实例隔离（伪边界） | **Rust 能力入口**（真边界） |
| 内存 | 22KB 乘 N | **22KB 乘 1** |

**实例粒度备选**：

| 方案 | 隔离强度 | 内存 | 结论 |
|---|---|---|---|
| **A 单实例加每插件独立 `_ENV`** | 中（`_ENV` 可逃逸，但真边界在 Rust） | 最省 | ✅ **推荐** |
| B 每插件一实例 | 强（`_G` 天然隔离） | 22KB 乘 N | 🟡 备选；牺牲可组合性 |
| C 每插件一 OS 线程 | 强 | 线程栈开销大；违背单线程模型（`ActionFn` 无 `Send`） | ❌ |

### 5.5 惰性加载

```
启动:        扫目录 -> 只登记「动作名 -> 插件id」（零 Lua 执行）
首次触发:     建 _ENV -> require 插件 -> 缓存 RegistryKey -> 执行
后续触发:     直接调缓存的 RegistryKey
```

**代价**：首次触发的延迟（建 `_ENV` 与 require）落在主循环内。
**缓解**：启动时对**单文件插件**预热（它们小），目录插件保持惰性。

### 5.6 清单格式

**决策：保留 `plugin.json`，仅目录插件需要。**

| 方案 | 优点 | 缺点 | 结论 |
|---|---|---|---|
| A 全脚本自声明 | 零配置，AI 只产一个文件 | 危险能力无从前置声明 | ❌ |
| B 全改 TOML | 人类友好、有注释 | 需重写解析器加生成端 11 字段校验 | 🟡 |
| **C 分层（单文件零清单加目录 JSON）** | 兼顾零成本与安全；解析器已有 | 两种形态需文档讲清 | ✅ **推荐** |

#### `specVersion` 与 `api` 的分工

| 字段 | 管什么 | 谁校验 | 现状 |
|---|---|---|---|
| `specVersion` | **清单格式**版本 | 生成端强制等于 1（`plugins.rs:322`） | 已存在 |
| `api`（新增） | **插件能力**版本 | 运行时 | 新增 |

**理由**：二者正交。清单格式稳定不代表 API 稳定。
**备选**：复用 `specVersion` 并在每次 API 变更时递增——否决，因为会让所有旧清单在 API 变更时被迫失效。

#### 目录插件清单示例

```json
{
  "id": "my_plugin",
  "name": "我的插件",
  "version": "1.0.0",
  "specVersion": 1,
  "api": ">=1, <2",
  "entry": { "kind": "lua", "file": "main.lua" },
  "permissions": ["selection", "run"],
  "provides": { "actions": [{ "id": "search", "label": "搜索", "kind": "plugin" }] }
}
```

> `provides.actions` 不是新发明——`quick_switch/plugin.json:11-16` 已在用；动作全局键为 `plugin:<id>:<action>`（`pluginaction.rs:26`）。

#### 字段语义

| 字段 | 必需 | 缺失行为 | 说明 |
|---|---|---|---|
| `id` | 是 | 拒绝（现有） | 词表冻结为小写字母加下划线；同时是 require 命名空间与配置作用域 |
| `entry.kind` | 是 | 拒绝 | `"lua"` 或 `"script"`（后者保留兼容既有清单） |
| `entry.file` | `kind=lua` 必需 | 拒绝 | 相对插件目录 |
| `permissions` | 是（可空数组） | 视为空 | 词表外则拒绝整个插件（现有行为） |
| `api` | 否 | 星号，记警告 | 见上表 |
| `version` | 否 | `"0.0.0"` | SemVer |
| `enabled` | 否 | `true` | 对应 Neovim start 与 opt |
| `dependencies` | 否 | 无依赖 | 见 5.8 |

#### 🔴 必须同批修改生成端

`generator/plugins.rs:331-352` 对非 `script` **直接报错**；`:518` 渲染时**静默跳过**。
不同批改这两处，面板保存 Lua 清单会被拒，或插件被无声忽略。**列入 M1.5 前置任务**。

### 5.7 生命周期与事件钩子

**阶段**：
```
discover -> classify(单文件/目录) -> parse -> validate -> 登记动作名
        -> [首次触发: create_env -> require -> 执行] -> shutdown
```

| 阶段失败 | 处理 |
|---|---|
| parse / validate | 记 `plugin_error`，跳过该插件 |
| 首次 require / 执行 | 记错误，动作标记为不可用（**不重复尝试**） |
| shutdown | 清缓存 |

**Lua 侧钩子**：

| 钩子 | 时机 | 必需 |
|---|---|---|
| `kf.action(name, fn)` | 首次触发期 | 至少一个 |
| `kf.on(event, fn)` | 首次触发期登记 | 否 |
| `kf.on_start(fn)` | 全部插件首次触发完成后 | 否 |
| `kf.on_stop(fn)` | 引擎退出前 | 否 |

> 刻意避开 `setup`：Neovim 的 `setup` 混用「配置加初始化」，其文档自承有争议。此处拆为 `on_start`（初始化）与 `kf.config`（配置）。

**事件桥备选对比**：

| 方案 | 可行性 | 结论 |
|---|---|---|
| A 直接 `EventBus::subscribe` | ❌ 回调要求 `Send`，Lua 闭包不满足 | 编译不过 |
| B 另建事件队列轮询 | 🟡 可行，但与现有 `publish` 同步模型不符 | 备选 |
| **C 引擎侧登记表加主循环分发** | ✅ 与 `invoke_action` 同层，复用每轮上限 | ✅ **推荐** |

```rust
/// Lua 事件登记表。刻意不进 EventBus：其回调要求 Send，Lua 闭包不满足。
pub struct LuaEventHub {
    /// (事件类型, 插件 id) -> Lua 函数在 registry 中的引用
    handlers: Vec<(EventType, String, mlua::RegistryKey)>,
}

impl LuaEventHub {
    /// 由主循环在 invoke_action 之后调用 —— 不在钩子内，也不在主循环函数体里直接注入。
    pub fn dispatch(&mut self, ev: EventType, data: &EventData, lua: &mlua::Lua);
}
```

### 5.8 依赖与版本约束

- `api`：简单区间语法。**不引入 `semver` crate**（为一个字段加依赖不划算），手写解析。
- `version`：插件自身 SemVer，用于展示与依赖解析。
- `dependencies`：只影响**加载顺序**与**可 require 范围**，**不自动授予权限**（依赖不等于信任）。成环则全部拒绝。

### 5.9 错误处理与沙箱边界

| 失败模式 | 防线 | 用户可见后果 |
|---|---|---|
| 语法或运行时错误 | `set_name` 带文件名和行号 | `myplugin.lua:3: attempt to call a nil value` |
| 死循环 | `set_hook` 每 N 条指令检查 | 动作失败并记日志，引擎存活 |
| 内存爆炸 | `set_memory_limit` | 分配失败抛 Lua 错误，引擎存活 |
| 权限越界 | `ApiView::check` 在**每个能力入口** | 记 `plugin_error`，返回空值，**不抛出** |

```rust
// mlua 0.12.3：Lua::new() 只装 StdLib::ALL_SAFE
//   => debug / ffi 默认【未加载】
//   => os / io / package 默认【已加载】，必须显式移除
let lua = mlua::Lua::new();
for name in ["os", "io", "package"] {
    lua.globals().set(name, mlua::Value::Nil)?;
}
```

> 🔴 移除 `package` 会连带失去 `require`。须在移除后**自行注入受限 `require`**（只查插件根 `lua/`，带缓存，按 `dependencies` 校验）。这是 5.4「可组合但受控」的实现前提。

### 5.10 可移植性（不绑定编辑器或平台路径）

| 绑定风险 | 对策 |
|---|---|
| Windows 路径分隔符 | 全用 `std::path::PathBuf`，**禁止字符串拼接路径** |
| 盘符与分号 | 不用分号拼接 path 列表（Neovim 的 `package.path` 正是分号拼接，其文档自警告过） |
| 平台特定能力 | `kf-lua` 无任何 `cfg(windows)`；能力全在 `kf-engine` |
| 编辑器概念泄漏 | 命名用 KeyFlux 领域词（action / mode / selection），**不出现 buffer、window、filetype** |
| 测试可移植 | `kf-lua` 单测可在 Linux CI 跑；能力测试标 `#[cfg(windows)]` |

插件根通过 `PluginPaths { root: PathBuf }` 注入，`kf-lua` 不猜默认值。

### 5.11 易维护性

**三条纪律**：
1. Lua API **只增不删**，删除走 `kf.deprecated` 加两个大版本周期。
2. `PluginHost` trait 变更需同步 **2 个实现**（`EnginePluginHost`、测试内 `FakeHost`，已核实 `pluginhost.rs:undefined`）。
3. `kf-core` 不依赖 `mlua`（硬约束）。

**测试四层**：

| 层 | 测什么 | 在哪跑 | 现有基数 |
|---|---|---|---|
| L1 单元 | 沙箱 / 预算 / 值转换 | 任意平台 | 新增 |
| L2 契约 | 清单解析、权限映射 | 任意平台 | **29 加 8 个（已核实）** |
| L3 集成 | `FakeHost` 跑完整加载，不启真 Lua | 任意平台 | 复用 |
| L4 端到端 | 真 Lua 加真插件目录 | Windows | 新增 |

**文档规范**：每个公开 Lua 函数配一个可直接运行的示例；示例本身进 CI 的语法校验（本设计的 5 个示例已用 nvim 的 LuaJIT 校验通过）。

---
### 5.12 关键接口签名

#### ① 扩展 `PluginEntry`

```rust
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginEntry {
    /// 入口类型。新增。
    pub kind: EntryKind,
    /// builtin 用：函数名（保留）。
    pub func: String,
    /// lua 用：相对插件目录的文件名（新增）。
    pub file: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum EntryKind {
    #[default]
    Builtin,   // 缺省 = 现有行为，两个内置插件不受影响
    Lua,
}
```

> **兼容性（已核实）**：`PluginEntry` 的唯一结构体字面量构造在 `pluginload.rs:128`（`PluginEntry { func }`），需同批改为带 `..Default::default()`。其余均走 `PluginEntry::default()` 或 `::named()`。

#### ② 改 `run_entry` 签名

```rust
// 旧：fn run_entry(&mut self, entry_func: &str, api: &ApiView) -> Result<Vec<PendingAction>, String>;
// 新：把整个 entry 传下去 —— 否则 kind / file 永远到不了宿主
fn run_entry(&mut self, entry: &PluginEntry, api: &ApiView) -> Result<Vec<PendingAction>, String>;
```

> **受影响实现（已核实 2 处）**：`kf-engine/src/pluginhost.rs:136`、`kf-core/src/pluginmgr.rs:739`（`FakeHost`）。
> 注：全仓唯一 `entry: &Entry` 出现在**交接文档第 127 行**（建议片段），不在源码中。

#### ③ `kf-lua` 公开面

```rust
pub struct LuaHost {
    lua: mlua::Lua,                              // 全局单实例；mlua 的 Lua 是 Send+Sync
    modules: HashMap<String, mlua::RegistryKey>, // 已 require 的插件模块
    budget: Budget,
}

impl LuaHost {
    /// 创建实例并装好沙箱与预算。
    /// # Errors
    /// Lua 创建失败或预算设置失败。
    pub fn new(budget: Budget) -> Result<Self, LuaHostError>;

    /// 为一个插件建立独立 _ENV 并执行其入口。
    /// # Errors
    /// 语法错误 / 运行时错误 / 超出预算 —— 均带插件文件名与行号。
    pub fn load_plugin(&mut self, spec: &PluginSpec) -> Result<Vec<LuaAction>, LuaHostError>;

    /// 调用一个已登记的动作。
    pub fn call_action(&mut self, key: &mlua::RegistryKey) -> Result<(), String>;
}

pub struct Budget {
    /// 单次调用的指令数上限。初始 200 万，M2 实测标定。
    pub max_instructions: u64,
    /// 单实例内存上限。初始 16MB，M2 实测标定。
    pub max_memory_bytes: usize,
}
```

#### ④ Lua 能力表（23 方法，对照 `CONTRACTS.md:258-266`）

| 命名空间 | 方法 | 权限 | 单文件可用 | 注入类 |
|---|---|---|---|---|
| `selection` | `get_text` / `get_files` | `selection` | ❌ | **必须异步** |
| `window` | `activate` / `smart_close` / `loop_related` / `goto_last` / `minimize` / `maximize` / `center_resize` / `toggle_topmost` / `move_next_monitor` | `window` | ❌ | 否 |
| `send` | `text` / `keys` | `run`（授 send） | ❌ | 🔴 **是，走 EXEC 通道** |
| `run` | `program` / `script` / `activate_or_run` | `run` | ❌ | 否 |
| `ui` | `tip` / `confirm` | **不门控** | ✅ | 否 |
| `events` | `subscribe` / `unsubscribe` | `events` | ✅ | 不适用 |
| `config` | `get` / `set` | `settings` | ✅（自己作用域） | 否 |
| `shared` | `get` / `set`（全局 KV） | 不门控 | ✅ | 否 |

> 🔴 **`run` 权限 = 完全信任 = 任意代码执行**（2026-12-02 实测）
>
> `kf.run.program(target, args)` 直接调 `ShellExecuteW`，**不校验 target**。
> 实测持 `run` 权限的脚本用 `kf.run.program("powershell.exe", "-Command ...")`
> 成功写入了插件目录外的任意路径。
>
> 后果（这是**能力事实**，不是缺陷）：
>
> | 其他沙箱措施 | 在持 `run` 的插件面前 |
> |---|---|
> | `kf.paths` 只读白名单 | **失效** —— 起 powershell 可读任何文件 |
> | `kf.fs` 限制在数据目录 | **失效** —— 可写任意路径 |
> | 内存 / 指令预算 | **可绕过** —— 子进程不受 Lua 限制 |
> | `dofile`/`loadfile`/`coroutine` 移除 | 无关 —— 有更直接的路径 |
>
> **所以权限系统的真正边界是「是否授予 `run`」**，
> 而不是 `paths` / `selection` 那些细粒度白名单。
>
> 授予 `run` 就等于声明「完全信任此插件」。
> 当前 `everything_search` 持有 `run`（用于启动 Everything 与打开文件），
> `quick_switch` 没有。
>
> 守护测试：`run_permission_grants_arbitrary_execution`

> 🔴 `config.set` 与 `CONTRACTS.md:1194`「`plugin-settings.json` 唯一写入者是后端 API」冲突。
> **处理**：改为只读加写插件私有 `<plugin>/data/settings.json`（Q3）。

#### 示例 1：单文件插件（3 行起步，零清单）

```lua
-- plugins/hello.lua —— 这就是一个完整插件
local kf = require("kf")
kf.action("hello", function(ctx) ctx.ui:tip("你好") end)
```

#### 示例 2：目录插件薄入口

```lua
-- my_plugin/main.lua —— 极薄：只登记，不 require 业务
local kf = require("kf")
kf.action("search", function(ctx)
    local impl = require("my_plugin.impl")   -- 首次触发才 require
    impl.run(ctx)
end)
```

#### 示例 3：异步采集选中文字（红线）

```lua
-- lua/my_plugin/impl.lua
local M = {}

function M.run(ctx)
    -- 🔴 必须异步：同步采集要发 Ctrl+C 等剪贴板，耗时 0.4 到 0.6 秒
    ctx.selection:get_text(function(text, err)
        if err then ctx.ui:tip("读取失败: " .. tostring(err)); return end
        if not text or text == "" then ctx.ui:tip("没有选中文字"); return end
        ctx.run:program("Everything.exe", '-s "' .. text .. '"')
    end)
end

return M
```

#### 示例 4：健康检查（约定式）

```lua
-- lua/my_plugin/health.lua —— 放在这个路径会被自动发现
local M = {}

function M.check(report)
    local ok, kf = pcall(require, "kf")
    if ok then report.ok("kf 运行时可用") else report.error("kf 运行时缺失") end
end

return M
```

#### 示例 5：跨插件共享（`kf.shared`）

```lua
local kf = require("kf")
kf.action("share", function(ctx)
    kf.shared:set("last_query", "abc")
    local v = kf.shared:get("last_query")
    ctx.ui:tip(tostring(v))
end)
```

### 5.13 分阶段里程碑

| 阶段 | 内容 | 验收（可判定） | 估算 |
|---|---|---|---|
| **M0** 依赖落地 | `mlua 0.12`（`lua54` 加 `vendored`）；核 `deny.toml` 许可（H-3）；评估是否扩 `deps-audit` 覆盖（H-4） | `cargo build` 通过；**复现交接文档的体积和延迟指标**；记录 exe 体积变化 | 0.5 天 |
| **M1** 签名扩展 | `PluginEntry{kind,file}` 加 `run_entry(&PluginEntry)` | **29 加 8** 个测试全绿；`FakeHost` 编译通过 | 0.5 天 |
| **M1.5** 生成端对齐 | 改 `validate_manifest_body`（`:346`）加渲染跳过（`:518`） | 面板保存 Lua 清单不被拒；渲染不再静默跳过 | 0.5 天 |
| **M2** 最小闭环 | `kf-lua` 加沙箱加预算加 `kf.action`；**单文件插件**支持 | `plugins/hello.lua` 3 行可跑；死循环被拦截且引擎存活；`hook_and_main_loop_never_inject_input_inline` 保持绿 | 2 天 |
| **M3** 分层与隔离 | 目录插件加独立 `_ENV` 加受限 require | 单文件与目录插件并存；插件可 require 自己模块 | 1.5 天 |
| **M4** 能力层 | 23 方法按命名空间分批 | 每能力有权限门禁测试（无权限则记日志加返回空，不抛出）；单文件插件调危险能力被拒 | 3 天 |
| **M5** 惰性加事件 | 首次触发才 require；事件桥 | 启动零 Lua 执行；事件在钩子外分发 | 1 天 |
| **M6** 健康检查与文档 | `health.lua` 发现加示例插件加 API 参考 | `kf.health` 列出全部插件检查结果 | 1 天 |

**M0 到 M2 为最小可用闭环（约 3 天）**，届时「放一个 `.lua` 就能跑」已成立。

### 5.14 开放问题清单

| # | 问题 | 现状 | 推荐 | 影响面 |
|---|---|---|---|---|
| **Q1** | Lua 同进程与已冻结 L2 JSON-RPC 的关系（R1 并存 / R2 取代 / R3 作为宿主） | 未定 | R1 并存 | **架构级，须拍板** |
| **Q2** | 单文件插件之间是否默认允许互相 require | 未定 | 允许（同为基础集，无越权风险） | M3 |
| **Q3** | `config.set` 与「后端是唯一写入者」冲突 | 未定 | 改只读加私有 data 文件 | M4 |
| **Q4** | 是否保留 AHK 插件兼容（206KB 现有代码） | 未定 | 不保留（AHK 运行时已退役） | M3 |
| **Q5** | 两个内置插件是否迁移 Lua | 未定 | 留 `builtin`（H-5 佐证：依赖会话轮询与命令框拦截） | M1 之后 |
| **Q6** | 预算默认值（指令数、内存） | 凭空给数 | M2 实测标定 | M2 |

---

## 6. 验证记录

| 验证项 | 方法 | 结果 |
|---|---|---|
| 5 个 Lua 示例语法 | `nvim --headless` 加 LuaJIT `loadstring` 编译 | **5/5 通过** |
| `ApiView` 方法数 | 读 `apibridge.rs:154-228` | 7 个，全为权限查询 ✅ |
| `run_entry` 签名 | `pluginmgr.rs:134` | 只收 `&str` ✅ |
| `PluginHost` 实现数 | grep `impl PluginHost for` | **2 个**：`EnginePluginHost`（kf-engine/src/pluginhost.rs:136）、`FakeHost`（kf-core/src/pluginmgr.rs:739） |
| `PluginEntry` 字面量构造 | grep `PluginEntry {` | **1 处**：`pluginload.rs:128` |
| 测试基数 | grep `#[test]` | `pluginmgr` **29**、`pluginload` **8** |
| `StdLib` 危险库标注 | docs.rs mlua 0.12.3 | 仅 `DEBUG` / `FFI` / `ALL` 标 unsafe ✅ |
| `Lua` 的 Send 与 Sync | docs.rs auto traits | `Send` 加 `Sync` ✅ |
| `mlua` 依赖 | 读两个 `Cargo.toml` | **均无** ✅ |
| `specVersion` 契约 | `CONTRACTS.md:1058` | 强制等于 1 ✅ |
| `entry.kind` 校验 | `CONTRACTS.md:1141`、`plugins.rs:331-352` | 生成端强制 script ✅ |
| 能力面规模 | `CONTRACTS.md:258-266` | 7 命名空间 / 23 方法 ✅ |
| L2 协议 | `CONTRACTS.md:248-256` | 已冻结 ✅ |
| **钩子与主循环禁注入** | `main.rs:5101` 测试断言 | ✅ H-1 |
| **主循环 5ms 同线程** | `main.rs:3687` | ✅ H-2 |
| **deny.toml 许可表** | `deny.toml:19-35` | ✅ H-3 |
| **deps-audit 覆盖 3 工程** | `deps-watch.yml:52` | ✅ H-4 |
| **真实清单形态** | `data/plugins/*/plugin.json` | ✅ H-5 |
| 动作 id 双命名空间转换 | `actionplan.rs:385-401` | ✅ H8 |

---

*本文档基于 2026-11-30 的源码核实与 Neovim 0.12.6 官方文档。凡标注「未实测」者，均未在本机复现。*
---

## 7. 实施记录（M0–M2 已完成）

> 本节记录实施过程中与设计不符或设计未预见的事实。**实测优于设计推测**。

### 7.1 M0 实测：mlua 体积增量

| 项 | 值 |
|---|---|
| 基线 `kf-engine.exe`（release） | **1,798,144 B** |
| 加入 `mlua 0.12.3`（`lua54` + `vendored`）后 | **2,239,488 B** |
| **增量** | **441,344 B ≈ 0.42 MB** |

交接文档称「0.53 MB」，实测 **0.42 MB**，比预期小。
（该 0.53 值来自交接文档的实验，本仓未复现其测量方法，故以本表为准。）

`cargo tree` 显示依赖里同时有 `lua-src` 与 `luajit-src`，但只编译 `lua54` 一套 ——
两者都是可选依赖，未被启用的不会进二进制。

### 7.2 与设计文档的三处偏离（均为「先可运行再优化」）

| # | 设计写的 | 实际做的 | 理由 |
|---|---|---|---|
| D-1 | 「首次触发才 require」的惰性加载 | **eager 加载**：`run_entry` 里直接执行脚本 | `ActionFn` 是 `'static` 闭包，惰性需要闭包持有实例并延迟初始化；插件数是个位数，启动执行空脚本是微秒级。**这是过度设计** |
| D-2 | 独立 crate `kf-lua` | 放进 `kf-engine/src/luahost.rs` | `kf-engine` 已依赖 `windows`；`kf-core` 仍零 `mlua`（硬约束守住）。拆 crate 的收益是 Linux 可测，但 Lua 语义测试本就不依赖平台，等有真实需要再拆 |
| D-3 | `kf.shared` / `config` / `tip` 等能力 | M2 只实现 `kf.action` 与 `kf.log` | 危险能力要权限校验与执行通道（M4）；M2 只做**无注入能力**，避免碰 H-1 那条红线 |

### 7.3 实施中发现的两个真实隐患

| # | 隐患 | 现状 |
|---|---|---|
| **X-1** | `plugins_dir` 有**两个来源**：`load_all` 的扫描参数与宿主的字段。脚本路径用后者拼，不一致时脚本找不到 | 生产路径由 `main.rs` 同一处赋值，一致；已在 `run_entry` 注明，测试里踩到过 |
| **X-2** | `ActionFn: 'static` 与「闭包要访问 Lua 实例」冲突 | 用 `thread_local` 登记 `Rc<RefCell<LuaHost>>`。比改 `ActionFn` 加生命周期参数侵入小（后者波及 29 个既有测试） |

### 7.4 M2 验收结果

| 验收项 | 方法 | 结果 |
|---|---|---|
| 三行脚本可加载并注册动作 | `three_line_plugin_loads_and_registers` | ✅ |
| 死循环被拦截且引擎存活 | `infinite_loop_plugin_is_contained` | ✅ |
| 坏脚本不影响其他插件 | `broken_script_does_not_affect_others` | ✅ |
| Lua 动作可经 `invoke_action` 执行 | `lua_action_is_invocable_through_manager` | ✅ |
| 沙箱移除 os/io/package、debug 默认不存在 | `luahost::tests` 前三个 | ✅ |
| 错误信息带脚本名 | `syntax_error_carries_script_name` | ✅ |
| `hook_and_main_loop_never_inject_input_inline` 保持绿 | 全量测试 | ✅ |
| kf-core 门禁 | `cargo-gates.ps1 -Project kf-core` | ✅ |
| kf-engine 门禁 | `cargo-gates.ps1 -Project kf-engine` | ✅ **220 passed / 0 failed / 1 ignored** |

### 7.5 下一步（M3 起）

- **M1.5 生成端对齐**：`config-ui-reactor` 的 `validate_manifest_body` 仍硬拒非 `script` 的 `entry.kind`，
  面板保存 Lua 清单会被拒。**这是 M3 的前置，不做的话插件只能手工放盘。**
- **M3**：单文件插件（零清单）+ 受限 `require`
- **M4**：危险能力（`selection`/`run`/`window`/`send`）—— 必须走异步执行通道，
  否则会把 `hook_and_main_loop_never_inject_input_inline` 搞红


---

## 8. M1.5 / M4 实施记录（2026-11-30）

### 8.1 M1.5 生成端对齐

**问题**：`config-ui-reactor` 的 `validate_manifest_body` 硬拒非 `script` 的 `entry.kind`，
面板保存 Lua 清单会被拒 —— 插件只能手工放盘。

**改动**（`config-ui-reactor/src/generator/plugins.rs`）：

| 位置 | 改动 |
|---|---|
| `:346-366` | 新增 `"lua"` 分支：只要求 `entry.file`，不需要 `func`/`late`；同样过 `safe_plugin_rel_file` 路径安全校验 |
| `:369-372` | 错误文案改为「可选: script / lua」 |
| `:617-620` | Lua 插件**静默跳过** AHK 生成，不再误报「仅支持 script 入口」 |
| `:518` | `render_late_init` 跳过 lua（晚初始化是 AHK 概念），加注释说明不是遗漏 |

**验收**：新增 3 个测试 `accepts_lua_entry_kind` / `rejects_lua_entry_without_file` /
`rejects_lua_entry_with_unsafe_file`，`generator::plugins` 15 个测试全绿。

### 8.2 M4 能力层

**能力表**（`kf-engine/src/luahost.rs`）：

| 表 | 方法 | 所需权限 | 实现 |
|---|---|---|---|
| `kf.action` | — | 无 | 登记动作 |
| `kf.log` | — | 无 | 打日志 |
| `kf.now` | — | 无 | 当前 unix 秒 |
| `kf.ui` | `tip` | 无 | 基础反馈，不门控（`APIBridge.ahk:12`） |
| `kf.suggest` | `show` / `clear` / `on_query` | 无 | 通用候选词投递 + 输入变化回调 |
| `kf.selection` | `get_text` | `selection` | 读剪贴板文本（语义 = 「选中的内容」） |
| `kf.clipboard` | `write` | `selection`（`clipboard` 权限） | 写剪贴板（读请用 `selection.get_text`） |
| `kf.run` | `program` | `run` | 启动程序 |
| `kf.send` | `keys` | `run`（授 send） | 🔴 **只入队，不注入** |
| `kf.config` | `get` | `settings` | 读插件配置 |
| `kf.window` | `is_file_dialog` / `jump_to` / `list` | `window` | 文件对话框检测与跳转；`list(limit?)` 枚举可见顶层窗口 `{title, class, exe}` |
| `kf.fs` | `read_text` / `write_text` / `exists` | 无（限插件私有目录） | 插件数据目录读写 |
| `kf.everything` | `query` / `ensure_running` | `run` | Everything 查询与拉起 |
| `kf.paths` | `read_text` | `paths` | 只读白名单文件访问（书签等），路径按环境变量展开 |

### 🔴 两个新能力的实际使用状态

`kf.clipboard` 与 `kf.paths` 是**为后续插件准备的前置能力**，当前状态：

| 能力 | 实现 | 测试 | 插件使用 |
|---|---|---|---|
| `kf.clipboard.write` | ✅ | 2 个 | **0 个** |
| `kf.paths.read_text` | ✅ | 9 个 | **0 个** |

也就是说，**它们没有经过真实使用验证**，只有单元测试。
用它们之前请先跑一遍端到端，别假定「有测试就等于能用」——
`kf.paths` 就曾经因为 `canonicalize` 返回 `\\?\` 前缀而**拒绝一切路径**，
而当时的测试全绿（只测负向、没测正向，见 `pitfalls.md` A2 节附近）。

**未实现**：`kf.window.activate`。原因：`activate_window_by_match` 需要
`kf_core::WinMatch` 结构（含匹配模式、大小写策略等 4 个字段），
Lua 侧的构造约定还没定 —— 这是**已知缺口，不是遗漏**。

### 8.3 单实例多插件下的权限重建（实施中发现的真问题）

**问题**：Lua 实例是单例，但每个插件权限不同。若能力表只在构造期建一次，
**先加载的插件会决定后加载插件的权限** —— 静默越权。

**修复**：`install_kf_api(api)` 改为在每次 `run_script` 前按当前插件权限**重建**
（幂等覆盖 `kf` 表）。代价是一次表构造，收益是权限隔离正确。

**守护测试**：`permissions_do_not_leak_between_plugins` —— 先跑有 `run` 权限的插件，
再跑无权限的，断言后者仍被拒。

### 8.4 H-1 的落地方式

`kf.send.keys` **只把按键写进队列**，绝不就地注入：

```
Lua 动作（主循环内执行）
  → kf.send.keys("Ctrl+C")
  → pending_sends 队列
  → 主循环 take_lua_send()（MAX_LUA_SENDS = 8 限流）
  → 交给执行通道
```

原因：`main.rs:5101` 的 `hook_and_main_loop_never_inject_input_inline` 静态禁止
钩子体与主循环体出现 `SendInput` / `tap_vk`。Lua 动作在主循环里跑，
所以发键必须出主循环。

**验收**：该测试单独跑通过；`send_keys_only_queues_never_injects` 断言队列非空且取走后为空。

### 8.5 最终门禁

| crate | 结果 |
|---|---|
| `kf-core` | 1112 passed / 0 failed |
| `kf-engine` | **225 passed / 0 failed / 1 ignored** |
| `config-ui-reactor` | 全绿（含 3 个新增 lua 测试） |

`luahost.rs` 642 行，含 12 个单元测试 + 4 个端到端测试。


---

## 9. 两个随包插件的 Lua 版（G8）

### 9.1 交付范围与「1:1」的实际含义

**必须先说清楚一件事**：两个插件的**入口**只有几行胶水代码，
真正的功能在 Rust 引擎里（`esearch` / `esession` / `dialoginspector` /
`quickswitchoverlay` / `commandbox` 桥，合计 2000+ 行）。

按用户确认的路线（「先给 Lua 补齐能力，再逐步迁移核心逻辑」），
本轮交付的是**纯逻辑层的完整 Lua 实现** + **能力层的前置补强**：

| 模块 | 行数 | 状态 |
|---|---|---|
| `quick_switch/main.lua` | 26 | ✅ 加载并注册 2 个动作 |
| `quick_switch/lua/config.lua` | 93 | ✅ 完整（读设置 + 默认值） |
| `quick_switch/lua/history.lua` | 172 | ✅ 格式/裁剪完整；I/O 待 `kf.fs` |
| `quick_switch/lua/rank.lua` | 118 | ✅ 完整（评分、相对时间、排除前缀） |
| `quick_switch/lua/actions.lua` | 76 | ✅ 编排完整；jump 走 `kf.window.jump_to` |
| `everything_search/main.lua` | 19 | ✅ 加载并注册 2 个动作 |
| `everything_search/lua/channel.lua` | 57 | ✅ 完整（三级回落判定） |
| `everything_search/lua/results.lua` | 56 | ✅ 完整（es.exe 输出解析） |
| `everything_search/lua/actions.lua` | 59 | ⚠️ 编排完整；查询待 `kf.everything` |

### 9.2 新增的能力（M4 扩展）

| 能力 | 权限 | 说明 |
|---|---|---|
| `kf.config.get` | `settings` | 只读。写路径唯一所有者仍是后端 API（CONTRACTS.md:1194） |
| `kf.window.is_file_dialog` | `window` | 当前前台是否文件对话框 |
| `kf.window.jump_to` | `window` | 在对话框里跳到指定目录 |
| `require` | — | **受限**：只解析 `<插件目录>/lua/`，拒绝 `..`、绝对路径、盘符 |

### 9.3 实测中发现的两个真问题

**① `goto` 是 Lua 5.2+ 保留字**

`function M.goto()` 在 5.4 下报 `syntax error: <name> expected near 'goto'`。

🔴 **这个错误 LuaJIT（5.1）检查不出来** —— 我最初用 nvim 的 LuaJIT 做语法检查，
全部通过；直到在真实引擎（mlua + lua54）里加载才暴露。

**教训**：语法检查必须用**目标运行时**（lua54），不能用「手边有的 Lua」。

**② 单实例多插件下 `require` 的解析基准必须跟着插件走**

`plugin_root` 若只在构造期设置一次，A 插件会 require 到 B 插件的模块。
改为每次 `run_script` 更新（`Rc<RefCell<PathBuf>>`，因为 require 闭包要求 `'static`）。

### 9.4 验收

| 项 | 方法 | 结果 |
|---|---|---|
| 两个 Lua 插件在真实引擎加载 | `lua_port_tests`（读仓库真实目录） | ✅ |
| quick_switch 注册 goto + clear_history | 同上 | ✅ |
| everything_search 注册 search + open_path | 同上 | ✅ |
| require 拒绝路径穿越 | `require_rejects_path_traversal` | ✅ |
| 纯逻辑模块（44 项断言） | nvim LuaJIT 跑单元测试 | ✅ 23 + 21 |
| kf-engine 门禁 | `cargo-gates.ps1` | ✅ **228 passed / 0 failed / 1 ignored** |

### 9.5 仍缺的能力（下一步）

| 能力 | 阻塞的功能 |
|---|---|
| `kf.fs.read_text` / `write_text` | quick_switch 的历史落盘 |
| `kf.now` | 排序的时间基准（现降级为纯频率） |
| `kf.everything.query` | everything_search 的真实查询 |
| `kf.commandbox.*` | 命令框内的搜索会话（主路径） |
| `kf.overlay.*` | quick_switch 的候选浮层 |

**双轨已就位**：`plugin.json` 的 `entry.kind` 决定走 Rust 还是 Lua，
Rust 版保持可用，出问题能立刻切回。

---

## 10. 执行记录（2026-12-12：P0 三项）

> 本节记录本轮新增，补充 §5.1 的「单文件零清单」与开发体验缺口。

### 10.1 单文件插件（§5.1 的「3 行插件」）

| 位置 | 改动 |
|---|---|
| `kf-engine/src/pluginhost.rs` `load_all` | 扫描 `<plugins>/*.lua`：文件名去 `.lua` 即 id（要求 `^[a-z][a-z0-9_]{0,31}$`），构造零权限 manifest |
| `kf-engine/src/pluginhost.rs` `run_entry` | 目录插件优先（`<plugins>/<id>/<file>`），不存在再回落单文件（`<plugins>/<file>`）；单文件只接受纯文件名 |
| `config-ui-reactor/src/server/handlers_plugins.rs` | 面板列表显示单文件插件（虚拟 manifest）；删除时删 `.lua` 而不是找目录 |

**限制（有意）**：单文件插件没有 `provides.actions`，动作不会出现在面板动作下拉；
需要下拉可选时用目录插件 + `plugin.json`。单文件插件适合 `kf.action` 热键绑定
（`plugin:<id>:<action>`）或 `kf.suggest.on_query` 命令框建议。

### 10.2 插件热重载

- 新增 `kf-engine/src/pluginwatch.rs`：每 2 秒扫描插件目录下 `*.lua` / `plugin.json`
  的 (mtime, len) 指纹；
- 主循环检测到变化后重建 `PluginManager`、丢弃 Lua 实例（`EnginePluginHost::reset_lua`）、
  重新 `load_all`；
- 必须丢实例：`package.loaded` 会缓存 `lua/` 子模块旧代码，只重跑入口会「假重载」。

### 10.3 开发体验

- ~~`tools/lua-stubs/kf.d.lua`~~：LuaLS/EmmyLua 类型提示（随 Lua 运行时一并移除）；
- `plugins/templates/hello.lua` + `README.md`：单文件/目录两种形态的最小模板与安装说明。

### 10.4 门禁

- `kf-engine`：fmt / clippy -D warnings / 510 项（508 passed / 2 ignored，新增单文件 2 个测试 + 热重载 1 个测试）；
- `config-ui-reactor`：fmt / clippy / tests 全绿（新增单文件列表/删除 2 个测试）。
