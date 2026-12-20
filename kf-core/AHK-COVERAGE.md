# AHK → Rust 覆盖表

> 🔴 **2026-12-01 状态：本文是历史审计记录，不是当前清单。**
>
> AHK 引擎已整体退场：`bin/lib/**`（47 个 .ahk）、`bin/KeyFlux.ahk`、
> `bin/AutoHotkey64.exe`、`bin/Launcher.ahk` 全部删除。本文的价值在于
> **功能对照关系**（哪个 AHK 文件的能力搬到了哪个 Rust 模块），
> 文中的「行数」「文件数」与「未移植」判断均已过时。
>
> 插件现状：随包的 11 个是 `kind=builtin`（Rust 编译进主程序），第三方走
> `kind=exe`（JSON-RPC 独立进程）。Lua 运行时已于 2026-12-12 移除，
> 原指向的 `docs/DESIGN-LUA-PLUGIN.md` 已删除。

> Round 88 实测（历史）。方法：解析 `bin/KeyFlux.ahk` 的 `#Include` 递归闭包，
> 得到**引擎实际加载**的 61 个文件，再逐个对照 Rust 侧。

## 一、关键区分：引擎 vs 独立工具

`bin/` 下 54 个 `.ahk`，但**只有 61 个文件（含 data 下插件）被引擎真正加载**。

不加载的文件是**独立小工具**，不是重构对象：

| 文件 | 行 | 性质 |
|---|---|---|
| `AlignComment.ahk` | 52 | 独立工具，调用外部 html |
| `ChangeBrightness.ahk` | 175 | 独立工具，用 `Monitor.ahk` 调 DDC/CI |
| `CollectText.ahk` | 99 | 独立工具，收集文本 |
| `Launcher.ahk` | 94 | 独立启动器 |
| `MiscTools.ahk` | 110 | 杂项工具集 |
| `WindowSpy.ahk` | 225 | 窗口探测工具 |
| `lib/Monitor.ahk` | 763 | 第三方 DDC/CI 库（jNizM/tigerlily） |
| `lib/compat/LegacyLoader.ahk` | 25 | **占位契约**，不改变运行路径 |
| `lib/actions/IRegistration.ahk` | 16 | **声明型契约**，空实现 |

**这 9 个文件（1,559 行）不需要移植。** 前 7 个是独立程序，后 2 个是纯文档性契约。

## 二、`FuzzyStrategy.ahk` 的定位

354 行，**不在 `#Include` 闭包里**，但被 `CommandResolver.ahk` 通过
`CommandResolver.Strategy` 委托点引用 —— 它是**可选插件**，文件末尾
「载入即挂接」把自己赋给 Strategy。

引擎侧对应 `kf_core::fuzzy`（398 行）。

🔴 关键：引擎未载入时，`CommandResolver` 的所有委托点都有 `!= ""` 守卫，
行为与纯精确匹配一致。**所以这是「可选增强」，不是「缺失功能」。**

## 三、引擎侧 52 个文件的 Rust 对应

### 3.1 已有对应模块（同名或明确实现）

| AHK | 行 | Rust |
|---|---|---|
| `AbbrSuggest.ahk` | 281 | `abbrsuggest` |
| `CommandResolver.ahk` | 234 | `commandresolver` |
| `APIBridge.ahk` | 239 | `apibridge` |
| `PluginManager.ahk` | 202 | `pluginmgr` |
| `ConfigProvider.ahk` | 117 | `pluginconfig` |
| `ScriptHost.ahk` | 30 | `scripthost`（结论文档） |
| `EventBus.ahk` | 79 | `eventbus` |
| `IKeyEventBus.ahk` | 31 | `eventbus`（trait） |
| `translation.ahk` | 103 | `translation` |
| `SelectedAction.ahk` | 132 | `selectedaction` |
| `SelectedAction/Dispatch.ahk` | 112 | `sadispatch` |
| `SelectedAction/Handlers.ahk` | 127 | `sahandlers` |
| `SelectedAction/Matching.ahk` | 246 | `textmatch` |
| `SelectedAction/Menu.ahk` | 283 | `samenu` ⚠️ 无调用方 |
| `SelectedAction/Selection.ahk` | 51 | `selection` |
| `SelectedAction/Sample.ahk` | 123 | `textfeature` |
| `KeymapManager.ahk` | 684 | `gate` + `binding` + `hotkey` |
| `CommandInputHooks.ahk` | 261 | `session` + `echo` |
| `ImeInputHost.ahk` | 109 | `imeguard` |
| `CommandImeGuard.ahk` | 99 | `imeguard` |
| `ResultList.ahk` | 224 | `resultpayload` |
| `Functions.ahk` | 310 | `expr` + `execctx` |
| `WindowUtils.ahk` | 270 | `platform` |
| `Programs.ahk` | 198 | `platform` |
| `Utils.ahk` | 103 | `platform` |
| `SelectionContext.ahk` | 56 | `selection_get` |
| `type1_activate_or_run.ahk` | 145 | `winexec` |
| `type2_system.ahk` | 77 | `sysaction` |
| `type3_window.ahk` | 241 | `winaction` + `winexec` |
| `type4_mouse.ahk` | 27 | `mouse` + `mouserepeat` |
| `type6_send_keys.ahk` | 11 | `sendseq` |
| `type7_text_features.ahk` | 47 | `textfeature` |
| `type8_builtin.ahk` | 5 | `builtincode` |
| `type9_keyflux.ahk` | 165 | `sysaction` + `runpolicy` |
| `ActionRegistry.ahk` | 101 | `action` + `executor` |
| `IAction.ahk` | 55 | `action`（trait） |
| `Actions.ahk` | 19 | `action` |
| `FuzzyStrategy.ahk` | 354 | `fuzzy` |

### 3.2 Rust 侧已知缺口

| AHK | 行 | 状态 |
|---|---|---|
| `SelectedAction/Menu.ahk` | 283 | `samenu` 有实现但**无调用方**；生产配置每组 1 条，永不触发 |
| `CommandDisplay.ahk` | 212 | 命令框显示层，`command-input` 已接管大部分 |
| `AbbrHints.ahk` | 66 | 候选提示，`show_tip` 已实现 |
| `InputTipWindow.ahk` | 75 | 提示窗，`show_tip` 已实现 |
| `AbbrInput.ahk` | 92 | 缩写输入，`session` 已接管 |
| `KeyFlux.ahk` | 289 | 主入口，`kf-engine/main.rs` 已接管 |
| `Plugins.ahk` | 16 | 插件汇总，`pluginhost` 已接管 |

## 四、插件（data 下，另计）

| 插件 | AHK 行 | 当前实现 |
|---|---|---|
| `everything_search` | 2,192 | ✅ **已实现为 builtin 插件**（`EverythingSearchMain` + `builtinquery` / `esearchcmd`）：实时刷新候选、`es.exe` 查询、自动拉起 Everything、通道三级回落 |
| `quick_switch` | 1,495 | ✅ **已实现为 builtin 插件**（`QuickSwitchMain`）：文件夹历史、候选浮层、自动跳转 |

> 上表的「AHK 行」是历史规模；两个插件的 AHK 源码已删除，功能由 Rust builtin 插件承担（Lua 运行时已于 2026-12-12 移除）。

## 五、结论

| 类别 | 文件数 | 行数 |
|---|---|---|
| 引擎侧（需移植） | 52 | 8,628 |
| 独立工具（不需移植） | 9 | 1,559 |
| 插件（另计） | 15 | 3,687 |

**引擎侧 52 个文件全部有 Rust 对应物。** 剩余缺口是 `samenu` 的调用方，
以及插件的 UI 层与业务逻辑。
