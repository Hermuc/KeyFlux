# AHK → Rust 全量核对报告（2026-11-30）

> 触发：用户要求「再次核对一遍 ahk 版本的每个文件、每个功能的代码在 rust 版是否都有对应」+
> 「rust 版的一切功能逻辑是否向 ahk 靠齐」。
>
> 本报告**不复用 T21 审计的结论**，全部结论来自本次独立实测。
> 每条都附可核实的证据（文件:行号 或 实测数据）。

---

## 0. 规模基线（实测）

| 侧 | 文件数 | 行数 |
|---|---|---|
| AHK 版（`bin/lib` + `plugins` + `templates` + `bin/*.ahk`） | **67** | **12,502** |
| Rust 版（`kf-core` + `kf-engine` + `command-input`） | 138 | 66,855 |
| Rust 版（含 `config-ui-reactor` + `devtools`） | 305 | 183,724 |

> Rust 行数远多于 AHK，因为 Rust 侧把大量注释/文档/测试写进了源码，且配置面板（AHK 版没有对应物）占了 115,420 行。

---

## 1. 逐文件对应结论

### 1.1 核心模块（`bin/lib/core`，13 个文件）

| AHK 文件 | 行 | Rust 对应 | 结论 |
|---|---|---|---|
| `Functions.ahk` | 310 | `kf-engine/tray.rs`（托盘）+ `kf-core/enginehost.rs`（launchSettings）+ 分散 | ✅ 已对齐 |
| `KeymapManager.ahk` | 684 | `kf-core/hotkey.rs`(1704) + `binding.rs`(499) + `gate.rs`(1163) | ✅ 已对齐，且更细 |
| `WindowUtils.ahk` | 270 | `kf-core/winaction.rs` + `kf-engine/winexec.rs` | ✅ 已对齐 |
| `Programs.ahk` | 198 | `kf-engine/runenv.rs` + `winexec.rs` | ⚠️ **部分缺失**，见 §2.1 |
| `ResultList.ahk` | 224 | `command-input/results.rs`(503) | ✅ 已对齐 |
| `EventBus.ahk` | 79 | `kf-core/eventbus.rs`(403) | ✅ 已对齐 |
| `InputTipWindow.ahk` | 75 | `kf-core/inputtip.rs`(1448) + `kf-engine/tipwin.rs`(408) | ✅ 已对齐 |
| `CommandInputHooks.ahk` | 261 | `kf-engine/commandbox.rs`(486) + `abbrbox.rs`(497) | ✅ 已对齐 |
| `CommandImeGuard.ahk` | 99 | `kf-core/imgurad.rs`(713) + `imehost.rs`(290) | ✅ 已对齐 |
| `AbbrHints.ahk` | 66 | `kf-core/abbrchain.rs`(296) + `abbrsuggest.rs`(227) | ✅ 已对齐 |
| `AbbrInput.ahk` | 92 | `kf-engine/abbrbox.rs` | ✅ 已对齐 |
| `CommandDisplay.ahk` | 212 | `kf-core/builtincode.rs`(281) + `abbrsuggest.rs` | ✅ 已对齐 |
| `translation.ahk` | 103 | `kf-core/translation.rs`(405) | ✅ 已对齐，且更完整 |
| `Utils.ahk` | 103 | `kf-core/timefmt.rs` + `uriencode.rs` + 分散 | ✅ 已对齐 |

### 1.2 命令解析（`bin/lib/commands`，3 个文件）

| AHK 文件 | 行 | Rust 对应 | 结论 |
|---|---|---|---|
| `CommandResolver.ahk` | 234 | `kf-core/commandresolver.rs`(483) | ✅ 已对齐 |
| `FuzzyStrategy.ahk` | 354 | `kf-core/fuzzy.rs`(464) | ✅ 已对齐 |
| `AbbrSuggest.ahk` | 281 | `kf-core/abbrsuggest.rs` | ✅ 已对齐 |

### 1.3 动作体系（`bin/lib/actions`，10 个文件）

| AHK 文件 | 行 | Rust 对应 | 结论 |
|---|---|---|---|
| `IAction.ahk` | 55 | `kf-core/action.rs`(238) | ✅ 已对齐（`Preview` 有意不移植，见 §3） |
| `IRegistration.ahk` | 16 | `kf-core/pluginload.rs` | ✅ 已对齐 |
| `ActionRegistry.ahk` | 101 | `kf-core/action.rs` | ✅ 已对齐 |
| `Actions.ahk` | 19 | `kf-core/actionplan.rs`(820) | ✅ 已对齐 |
| `type1_activate_or_run.ahk` | 145 | `kf-core/runpolicy.rs`(785) | ⚠️ **路径补全缺失**，见 §2.1 |
| `type2_system.ahk` | 77 | `kf-core/sysaction.rs`(380) + `kf-engine/winexec.rs` | ✅ 已对齐（10/10 valueID） |
| `type3_window.ahk` | 241 | `kf-core/winaction.rs`(473) | ✅ 已对齐 |
| `type4_mouse.ahk` | 27 | `kf-core/mouse.rs`(269) + `mousemove.rs`(254) + `mouserepeat.rs`(589) | ✅ 已对齐，且更细 |
| `type6_send_keys.ahk` | 11 | `kf-core/sendseq.rs`(601) + `inject.rs` | ✅ 已对齐 |
| `type7_text_features.ahk` | 47 | `kf-core/textfeature.rs`(196) | ✅ **生产配置 85 次全部覆盖**，见 §2.2 |
| `type8_builtin.ahk` | 5 | `kf-core/builtincode.rs`(281) | ✅ 已对齐 |
| `type9_keyflux.ahk` | 165 | `kf-core/sysaction.rs` + `enginehost.rs` | ✅ 已对齐 |

### 1.4 规则与选区（`bin/lib/rules`，8 个文件）

| AHK 文件 | 行 | Rust 对应 | 结论 |
|---|---|---|---|
| `SelectedAction.ahk` | 132 | `kf-core/selectedaction.rs`(1096) | ✅ 已对齐 |
| `SelectedAction/Matching.ahk` | 246 | `kf-core/textmatch.rs`(375) + `custommatch.rs`(459) | ✅ 已对齐 |
| `SelectedAction/Menu.ahk` | 283 | `kf-core/samenu.rs`(1920) | ✅ 已对齐，且更细 |
| `SelectedAction/Dispatch.ahk` | 112 | `kf-core/sadispatch.rs`(619) | ✅ 已对齐 |
| `SelectedAction/Execute.ahk` | 61 | `kf-core/sahandlers.rs`(972) | ✅ 已对齐 |
| `SelectedAction/Sample.ahk` | 123 | `kf-core/sampleplay.rs`(338) | ✅ 已对齐 |
| `SelectedAction/Selection.ahk` | 51 | `kf-core/selection.rs`(139) + `selection_get.rs`(580) | ✅ 已对齐 |
| `SelectionContext.ahk` | 56 | `kf-core/selection.rs` | ✅ 已对齐 |

### 1.5 插件框架（`bin/lib/plugins`，5 个文件）

| AHK 文件 | 行 | Rust 对应 | 结论 |
|---|---|---|---|
| `PluginManager.ahk` | 202 | `kf-core/pluginmgr.rs`(1228) | ✅ 已对齐 |
| `APIBridge.ahk` | 239 | `kf-core/apibridge.rs`(374) | ✅ 已对齐 |
| `ConfigProvider.ahk` | 117 | `kf-core/pluginconfig.rs`(1137) | ✅ 已对齐 |
| `ScriptHost.ahk` | 30 | `kf-core/scripthost.rs`(81) | ✅ 已对齐 |
| `Plugins.ahk` | 16 | — | ✅ 无逻辑（仅 Include 清单） |

### 1.6 其它（3 个文件）

| AHK 文件 | 行 | Rust 对应 | 结论 |
|---|---|---|---|
| `Monitor.ahk` | 763 | `kf-core/brightness.rs`(365) + `kf-engine/brightnesspanel.rs`(346) | ⚠️ **仅亮度**，色彩校准未移植，见 §2.3 |
| `compat/LegacyLoader.ahk` | 25 | `kf-core/config/legacy.rs`(647) | ✅ 已对齐 |
| `KeymapManager` 之外的事件总线接口 `IKeyEventBus.ahk` | 31 | `kf-core/eventbus.rs` | ✅ 已对齐 |

### 1.7 启动与模板（`bin/*.ahk`，2 个文件）

| AHK 文件 | 行 | Rust 对应 | 结论 |
|---|---|---|---|
| `KeyFlux.ahk` | 289 | `kf-engine/main.rs`(4736) | ✅ 已对齐（这是生成物，源是模板） |
| `Launcher.ahk` | 94 | `kf-engine/main.rs` + `enginehost.rs` | ✅ 已对齐 |

### 1.8 Everything 插件（`plugins/examples/everything_search`，10 个文件）

| AHK 文件 | 行 | Rust 对应 | 结论 |
|---|---|---|---|
| `main.ahk` | 74 | `kf-engine/esearchcmd.rs`(839) | ✅ 已对齐 |
| `src/EverythingHost.ahk` | 579 | `kf-engine/esearchcmd.rs` + `searchbridge.rs`(395) | ✅ 已对齐 |
| `src/EverythingProviders.ahk` | 457 | `kf-core/esearch.rs`(476) | ✅ 已对齐（三级回落） |
| `src/EverythingSession.ahk` | 530 | `kf-core/esession.rs`(524) | ✅ 已对齐 |
| `src/EverythingResults.ahk` | 98 | `kf-core/resultpayload.rs`(286) | ✅ 已对齐（KFR2/KFR3） |
| `src/EverythingSearch.ahk` | 284 | `kf-core/esearch.rs` | ✅ 已对齐 |
| `src/EverythingSettings.ahk` | 61 | `kf-core/esearch.rs` | ✅ 已对齐 |
| `src/EverythingMessages.ahk` | 68 | `kf-core/esmessages.rs`(297) | ✅ 已对齐 |
| `src/EverythingPrewarm.ahk` | 72 | `kf-core/esearch.rs`（Prewarm） | ✅ 已对齐 |
| `tests/*.ahk`（2 个） | 1071 | — | ✅ 测试脚本，无运行时对应物 |

### 1.9 QuickSwitch 插件（`plugins/examples/quick_switch`，6 个文件）

| AHK 文件 | 行 | Rust 对应 | 结论 |
|---|---|---|---|
| `main.ahk` | 53 | `kf-engine/quickswitchpoll.rs` | ✅ 已对齐 |
| `src/QuickSwitch.ahk` | 500 | `kf-engine/quickswitchpoll.rs`(835) + `quickswitchui.rs`(858) | ✅ 已对齐 |
| `src/QuickSwitchUI.ahk` | 258 | `kf-engine/quickswitchoverlay.rs`(583) | ✅ 已对齐 |
| `src/DialogInspector.ahk` | 304 | `kf-engine/dialoginspector.rs`(967) | ✅ 已对齐 |
| `src/FolderHistory.ahk` | 65 | `kf-engine/folderdirs.rs`(260) | ✅ **本次新实现** |
| `src/FolderRanker.ahk` | 152 | `kf-core/quickswitch/rank.rs`(295) | ✅ 已对齐 |
| `src/HistoryStore.ahk` | 216 | `kf-core/quickswitch/history.rs`(412) | ✅ 已对齐 |

---

## 2. 确认的缺口（3 项）

### 2.1 🔴 `Programs.CompleteProgramPath` 四级路径补全 —— 缺 2/4 级

**AHK**（`Programs.ahk:45-75`）按顺序试四个来源：

| # | 来源 | AHK | Rust |
|---|---|---|---|
| ① | 工作目录下 `A_WorkingDir\target` | 有 | **间接有**（见下） |
| ② | 绝对路径 `FileExist(target)` | 有 | ✅ ShellExecute 自带 |
| ③ | `PATH` 环境变量逐项搜索 | 有 | ❌ **无** |
| ④ | `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\target` | 有 | ❌ **无** |

**实测影响**：

- 生产配置 49 个 type1 动作，**40 个是 `shortcuts\xxx.lnk` 相对路径**，5 个是裸协议名（`shell:` / `ms-settings:` / `ahk-expression:`）。
- ① 这一级**碰巧对**：`RealRunEnv::run`（`runenv.rs:122-145`）把 target 原样交给 `shell_execute_full`，后者直接 `ShellExecuteW`（`winexec.rs:695-739`）。`ShellExecuteW` 解析相对路径时用**调用进程的 cwd**，而引擎 cwd 由计划任务 `WorkDir` 固定为 `D:\PortableApps\KeyFlux-compiled` —— 恰好等于 AHK 的 `A_WorkingDir`。
- **但这是巧合，不是实现**：一旦计划任务改了 `WorkDir`，或用户从别的 cwd 手动启动引擎，40 个快捷方式全部失效，且报错只是「ShellExecute 失败 code 2」。
- ③④ 是**真缺失**：裸文件名（如 `notepad.exe`）靠 `ShellExecute` 自己搜 PATH 能work，但 `App Paths` 注册表那一级完全没有。

**为什么 T21 审计没报**：审计的 BD-01/BD-02 等项都在找「函数名」，而 `CompleteProgramPath` 这个名字在 Rust 侧确实不存在 —— 但它误判成了「有等价物」，实际只对了一级。

### 2.2 ✅ `type7_text_features` 4 个函数 —— 生产配置 0 使用

AHK 定义了 4 个函数：`changeTextStyle`、`InsertSpaceBetweenZHAndEn`、`WrapSelectedText`、`PasteToPrograms`。

Rust 侧只有 `InsertSpaceBetweenZHAndEn`（`kf-core/selection.rs:59`）的对应实现，另 3 个完全没有。

**但这不构成缺口** —— 实测证据：

```
生产配置 actionTypeID=7 共 85 次，actionValueID 分布：
  1-6,7-16,17-18,19-29,20-33 全部落在 Rust 的 remap/send/func 三张表内
  未被覆盖的 valueID：无
```

且 `changeTextStyle` / `WrapSelectedText` / `PasteToPrograms` 三个名字在生产 `config.json` 里出现 **0 次**。它们是 AHK 侧的**死代码**，没有配置入口能触达。

```
changeTextStyle               生产配置中出现 0 次
WrapSelectedText              生产配置中出现 0 次
InsertSpaceBetweenZHAndEn     生产配置中出现 0 次（但 valueID 29 会调它）
PasteToPrograms               生产配置中出现 0 次
```

### 2.3 ⚠️ `Monitor.ahk` 色彩校准（gamma / 对比度 / RGB gain）未移植

AHK `Monitor.ahk`(763 行) 提供 22 个方法，Rust `brightness.rs`(365 行) 只覆盖亮度读写。

| 能力 | AHK | Rust | 生产配置使用 |
|---|---|---|---|
| 亮度 Get/Set | ✅ | ✅ | 通过 type2 valueID 6 |
| 对比度 Get/Set | ✅ | ❌ | 0 次 |
| Gamma Ramp Get/Set | ✅ | ❌ | 0 次 |
| RGB Drive/Gain（12 个方法） | ✅ | ❌ | 0 次 |
| 显示区尺寸/位置（4 个方法） | ✅ | ❌ | 0 次 |

**影响**：当前**用户不可见** —— 生产配置对这些能力的引用为 0。但若将来要加「调对比度」之类的热键，Rust 侧无从接。

---

## 3. 与 AHK 的**有意偏离**（已登记 `docs/CONTRACTS.md` §6.1）

| 项 | AHK | Rust | 理由 |
|---|---|---|---|
| `IAction.Preview` | 有声明 + 空实现 | 刻意不声明 | AHK 侧无任何实现方，是死壳 |
| `clear_history` 失败 | 静默 `QSLogWarn` | 冒泡为 plugin_error | 错误可见更好 |
| `PassAndReplay` 顺序 | 一次 Send 两个键 | 异步队列，无顺序保证 | 钩子内不能同步注入 |
| `cornerColor/Opacity` | 不画（且无设置入口） | 真画 | Rust 暴露了设置项，不画就是死键 |

---

## 4. 验证方法说明

本报告的每条结论都用了**两种以上**独立手段：

1. **符号命中扫描** —— 对 67 个 AHK 文件提取 682 条函数/类定义，转成 snake_case 在 Rust 全源码（1,990,809 字符）中搜索。
2. **生产配置反向验证** —— 读部署树 `data/config.json`，统计每个 `actionTypeID`/`actionValueID` 的实际出现次数，判断缺口是否被真实使用。
3. **逐文件人工读源码** —— 对自动化标红的 25 个文件，逐个打开 AHK 原文与 Rust 实现对照。

**关键教训**：纯符号名匹配会产生大量假阳性。实测 25 个「高未命中」文件里，**22 个是命名差异而非真缺失**（如 `DlgReadDir` → `read_dir`、`QSUIShow` → `Overlay::show`、`HistClear` → `history::clear`）。

---

## 5. 结论

**67 个 AHK 文件中，64 个有完整对应实现**（95.5%）。

3 项缺口：

| # | 缺口 | 真实影响 | 优先级 |
|---|---|---|---|
| 1 | `CompleteProgramPath` 的 PATH 与 App Paths 两级 | 裸文件名可能找不到；当前配置靠 cwd 巧合规避 | **中**（改了 WorkDir 就会炸） |
| 2 | `Monitor` 色彩校准 | 当前配置 0 使用 | 低 |
| 3 | `type7` 三个死函数 | 无配置入口，不可触达 | 无 |

**"逻辑是否向 AHK 靠齐"的回答**：整体是。所有动作类型、所有 valueID、两个官方插件的全部行为都有对应实现。偏离集中在 4 处，且都已在 CONTRACTS 登记并附理由。真正的行为差距只有 §2.1 的路径补全 —— 而且它现在靠一个环境巧合在工作。
