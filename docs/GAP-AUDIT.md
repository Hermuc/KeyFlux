# KeyFlux Rust 重构 —— 全项目缺口审计

> **历史文档（2026-12-01 起）：本文是 AHK 时代（2026-11-28）审计快照，只读留档，不作现行清单。**
> 现行未解决项见 `docs/TECH-DEBT.md`；AHK/Go/Lua 均已退场，文中旧路径与「待办」不再成立。

> 生成于 2026-11-28。方法：全仓 ripgrep 交叉核对每个模块的**生产调用方**，
> 逐项标注证据（文件:行号）。判据不是「有没有写」，而是「生产路径上有没有用到」。

## 当前状态（2026-11-29 更新）

**高危项全部清零。引擎运行时已不需要 `AutoHotkey64.exe`。**

| 项 | 状态 | 证据 |
|---|---|---|
| H1 两个动作依赖 AHK | ✅ 已消除 | 见下方「H1 已消除」 |
| H2 浮层未渲染 | ✅ 已消除 | 见下方「H2 已消除」 |

实测方式：把 `bin\AutoHotkey64.exe` 改名移走，然后——

1. 引擎正常启动，`logs\engine_error.log` 无新增；
2. `--exec-test Abbreviation:dq` → `plan = BuiltinCode { code: AlignComment }`；
3. `--exec-test Abbreviation:fz` → `plan = BuiltinCode { code: CollectText }`；
4. `--collect-text` 建窗、收集两行文本、按空格写回剪贴板，标题变
   「已把收集到的 2 行挪入剪切板」。

配置里**已无任何指向 `.ahk` 文件或 `AutoHotkey64.exe` 的动作**（AutoHotkey64 与 `.ahk`
字符串均为 0 次，用 JSON 递归遍历核实）。⚠️ 2026-12-19 复核：`semicolon/dq` 与
`semicolon/fz` 仍使用 `actionTypeID: 8` 的 `ahkCode` 字段（`"ahkCode":"AlignComment()"` /
`"ahkCode":"CollectText()"`），这是内建动作的兼容写法，由 `kf-core/src/actionplan.rs`
的 TypeID 8 分支经 `kf-core/src/builtincode.rs::parse_builtin_code` 识别为 `BuiltinCode`，
不会调用 AHK；其余 TypeID 8 的 `ahkCode`（窗口居中、进程存在则激活否则启动）同样由
`builtincode.rs` 识别（`expr.rs` 兼容 `ahk-expression:` 前缀与字段求值）。

`bin\*.ahk` 七个文件与 `bin\lib\**\*.ahk` 已于 2026-12-01 AHK 引擎退场时全部删除
（本节以下 H1/L2/L3 文字保留 2026-11-28 审计当时的记录）。

## 分级标准

| 级别 | 含义 |
|---|---|
| **高危** | 用户可见功能失效，或阻碍 C6「AHK 完全退场」 |
| **中危** | 行为与原版不符，但功能仍可用 |
| **低危** | 死代码、文档失真、命名误导 |

---

## 一、高危

### H1 两个动作仍依赖 AutoHotkey64.exe（阻碍 AHK 退场）

`data/config.json` 里 `AutoHotkey64.exe` 出现 **2 次**，两个动作都是
`actionTypeID: 1`（ActivateOrRun），即「启动外部程序跑 AHK 脚本」：

| 动作 | 配置位置 | 脚本 |
|---|---|---|
| `semicolon/dq` 对齐代码注释 | `data/config.json:2075-2076` | `bin/AlignComment.ahk`（45 行） |
| `semicolon/fz` 收集文本 | 见「H1 进展」 | 见「H1 进展」 |

只要这两个动作还在，删掉 `AutoHotkey64.exe` 就会让它们失效，
所以「退场步骤 2」无法执行。

**修法**：把两者实现为 Rust 内建动作，配置改为指向内建。

### H2 QuickSwitch 浮层未渲染

`quickswitchui.rs` 有锚点几何（`anchor_rect`）与轮询状态机（`PollState`），
但**没有窗口层**。当前 `poll_once` 返回 `ShowOverlay` 后不做任何渲染，
日志写「该显示浮层（渲染层未接）」。

用户可见后果：QuickSwitch 只能靠 `goto` 动作「跳第一条」，
看不到候选列表、无法挑选。

**修法**：按 `menusurface.rs` 的做法建 `WS_EX_NOACTIVATE` 分层窗口 + GDI 自绘。

---

## 二、中危

### M1 `month_day` 曾输出非法日期（已修）

`pluginhost.rs` 的 `month_day` 直接从 1970 起的总天数逐月扣，
12 个月扣完还剩两万多天，打印出 `13-20418`。

已修（`fdd8067` 前的 `b76d95f`），并加回归测试断言月份在 1..=12。

### M2 历史路径曾与 AHK 分叉（已修）

AHK 写 `data\quickswitch\history.tsv`（实测 854 B 真数据），
Rust 写 `data\plugins\quick_switch\history.tsv`（0 B，从未写入）。
迁移后用户历史会全部丢失。已修（`b76d95f`），两个路径现在同源。

### M3 `goto` 曾打开新窗口而非在对话框内跳转（已修）

旧实现 `open_folder` → `ShellExecute` → 桌面弹出资源管理器窗口。
AHK 原实现是 `DlgJumpTo(hwnd, path)`，在对话框内跳转。
而 `dialoginspector::jump_to` 早已完整移植却零调用方。
已修（`57a651a`），`open_folder` 删除。

---

## 三、低危

### L1 `scripthost.rs` 零调用 —— **不是缺口**

`kf-core/src/scripthost.rs`（78 行）只有文档，没有可执行代码。
它存在是为了记录「ScriptHost 不移植，能力已在 executor/execctx 里」这一结论，
避免下一个人重新评估。**保留**。

### L2（历史·已删除）`bin/` 下曾有 7 个 AHK 脚本

> 2026-12-01 AHK 退场时全部删除；下表为当时清单。

| 脚本 | 行数 | Rust 对应 |
|---|---|---|
| `AlignComment.ahk` | 45 | 无（H1） |
| `ChangeBrightness.ahk` | 151 | `kf-engine/src/brightness.rs` |
| `CollectText.ahk` | 82 | 无（H1） |
| `KeyFlux.ahk` | 264 | 生成物，引擎接管后应退役 |
| `Launcher.ahk` | 88 | 无 |
| `MiscTools.ahk` | 100 | 无 |
| `WindowSpy.ahk` | 177 | 无（调试工具，可保留） |

### L3（历史·已迁移）插件目录曾是 AHK 实现

审计当时 `data/plugins/quick_switch/` 与 `everything_search/` 的 `.ahk` 源仍在生产树。
2026-12-19 复核：随包插件已全部迁为 Rust——`plugins/examples/*/plugin.json` 中除
`hello_rust`（`entry.kind="exe"`，`bundled:false` 的 Rust 插件示例）外均为
`entry.kind="builtin"`，`plugins/examples/`、`data/plugins/` 与全仓已无 `.ahk` 文件；
`quick_switch` 浮层已在 `kf-engine/src/quickswitchoverlay.rs` 实现（见 H2）。

---

## 四、已核实**不是**缺口的项

| 模块 | 判断依据 |
|---|---|
| `scripthost` | 刻意保留的决策文档，无代码 |
| `planexpand` | 有生产调用方 `main.rs:2890` |
| `imeguard` | 有生产调用方 `main.rs:918,1556` |
| `session` | 有生产调用方 `main.rs:1550,2069` |
| `sadispatch` | 有生产调用方 `selectedaction.rs:186` |
| `pluginload` | 有生产调用方 `pluginhost.rs:674` |
| `textmatch` | 有生产调用方 `sadispatch.rs:53` |
| `translation` | 仅文档引用，属注释 |

---

## 五、审计方法的教训

第一版统计用 `Select-String '\bmod\b'` 数引用，得出「`pluginload` 零调用」
等结论，**全是错的** —— 它漏掉了 `kf_core::pluginload::parse_manifest` 这种
跨 crate 全限定路径。

第二版用 `(crate|kf_core|super)::mod\b|::mod::` 双模式，才和实际一致。

**结论**：数引用必须匹配**真实调用形态**（`::mod::`），不能只匹配标识符。
否则会把「有调用」误判成「死代码」，进而误删可用代码。
### H1 已消除

| 动作 | 状态 | 提交 |
|---|---|---|
| `semicolon/dq` 对齐代码注释 | ✅ 已内建化 | `58faf50` |
| `semicolon/fz` 收集文本 | ✅ 已内建化 | `41ea2de` |

两者都**没有改配置**：生产树的 `data/config.json` 是活真源，不属于本仓库
可改写的东西。现行配置里两者均为 `actionTypeID: 8` 的 `ahkCode`
（`"ahkCode":"AlignComment()"` / `"ahkCode":"CollectText()"`），由
`kf-core/src/actionplan.rs` 的 TypeID 8 分支经 `kf-core/src/builtincode.rs::parse_builtin_code`
识别为 `BuiltinCode`；旧的 TypeID 1「`AutoHotkey64.exe` + `*.ahk`」形态仍由
`actionplan.rs::recognize_ahk_script_action` 兼容识别（防旧配置失效），但现行出厂配置已不出现。

CollectText 的实现要点（`kf-engine/src/collecttext.rs`）：

- **独立进程**：引擎启动自己（`--collect-text`）。它是常驻窗口，内联跑会
  阻塞主循环、让键盘钩子停摆。原实现也是独立进程，形态保持不变。
- **剪贴板监听**用 `AddClipboardFormatListener` + `WM_CLIPBOARDUPDATE`，
  不轮询。
- **剪贴板读写复用 `winexec`**：`windows` crate 不导出 `CF_UNICODETEXT`，
  手抄常量 13 是「永远读不到文本」的静默故障。
- **子命令放在横幅与配置加载之前**：放配置之后会让它去找 exe 旁的
  `data/config.json` 并以 os error 3 退出；放横幅之后会打印
  「kf-engine —— 影子记录器」，对收集器窗口是误导。

### H2 已消除

`kf-engine/src/quickswitchoverlay.rs`（512 行）实现了窗口层：
`WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST`，
`SW_SHOWNOACTIVATE` 显示，GDI 自绘。`poll_once` 的 `ShowOverlay` 现在
带候选；点击经窗口自己的 `wndproc` 收回行号，主循环 `take_click` 取走，
成功跳转即隐藏。

实测（真实 `OpenFileDialog`）：`EnumWindows` 找到
`KeyFlux_QuickSwitchOverlay` 于 `(784,31) 420x220`，截图显示八条候选，
路径左对齐、次数右对齐灰字。

两个只在真机暴露的坑，记在这里防复发：

1. **窗口可见、矩形正确，内容是错的**。`WM_PAINT` 投递到线程消息队列，
   自检路径没有消息泵 ⇒ `paint` 从未被调用，读回的是背后终端的像素。
   主循环本来有泵，所以只有自检中招。
2. **颜色常量按 RGB 写，Windows 要 COLORREF**（`0x00BBGGRR`）。
   自检拿 RGB 比 BGR 像素，永远「背景色未命中」，而绘制一直是对的。

---

## 六、AHK 退场决策（2026-11-29）

> **历史决策记录**：下列退场步骤已于 2026-12-01 执行完成——`bin\lib\**\*.ahk`、
> `bin\AutoHotkey64.exe`、`tools/oracle.ps1` 均已删除，`make check` 现由
> `kf-core/src/abbrreconcile.rs` 的 `abbr_reconcile` 对账。以下保留当时的审计原文。

### 做了什么

| 步骤 | 动作 | 依据 |
|---|---|---|
| 1 | 运行时不再生成 `KeyFlux.ahk` / `abbr-hints.gen.txt`；后者于 2026-12-13 **连读取一并删除**（备注改由动作 `comment` 提供） | 两者已无运行时消费者 |
| 2 | `CommandInputSkin.txt` 仍照常生成 | 命令框 `resources.rs:23` 运行时读 |
| 3 | `bin\AutoHotkey64.exe` 已移除 | 引擎与旧自救入口均不再需要 |

### 为什么保留 `render_keyflux_ahk` 那 900 行

`template.rs`（533 行生产代码）+ `actions.rs`（约 180 行）+ `plugins.rs`（约 200 行）
合起来生成 `KeyFlux.ahk`。AHK 引擎退场后它没有运行时消费者，看起来是纯死代码。

但它守护着 `tools/parity/reference/` 的 12 份逐字节基线（`factory.keyflux.ahk` 22413 B 等）。
Makefile 的 `parity` 目标写明这些基线是「Go vs Rust 的等价性闸门、迁移的切换许可证」。

删掉渲染代码 ⇒ 基线再也无法重新生成 ⇒ 「Rust 生成的 AHK 与 Go 一致」这个能力
永久消失。将来若有人要修 `keyflux.tmpl` 的渲染规则，就没有任何东西能告诉他改对了没有。

另外 `tools/parity/oracle.ps1:15` 直接读 `bin\KeyFlux.ahk`（历史：这两个文件均已随 AHK 退场删除）。

**结论：代码保留，但职责重新标注** —— 它是**等价性基线生成器**，不是产品代码。
`scripts.rs` 的 `generate_scripts` 因此增加 `include_ahk` 参数：

* `false`（运行时）：只写 `CommandInputSkin.txt`，生产树不再产生无消费者的文件；
* `true`（parity / 调试）：三份都写，保持与 Go 逐字节可比。

两条约束由 `scripts.rs` 的测试锁定，并做过负向对照（把 `false` 改成 `true`，
`runtime_path_does_not_include_ahk` 精确变红）。

### `bin\lib\**\*.ahk` 为什么曾经还在（46 个文件；历史·已删除）

> 2026-12-01 AHK 退场时已全部删除。以下为当时审计原文。

它们是最后一个真正的 AHK 依赖，但**不是**死文件。

依赖链：`make check`（Makefile:304-309）→ `tools/oracle.ps1` →
`Get-KfIncludeList` 从 `templates/keyflux.tmpl` 推导 include 列表 → 生成
`tmp_oracle_harness.ahk` → `bin\AutoHotkey64.exe` 跑它 → 导出
`resolver_dump.json` → 与 `DumpPlan` 的 `plan.json` 比对。

`oracle.ps1` 验证的是：**AHK 解释 `CommandResolver.Register` 行的结果，与
`DumpPlan` 的投影一致**。

### 这道门禁现在还有意义吗

需要分开看两件事：

| 它保护的 | 现状 |
|---|---|
| 生成器仍能产出**合法的 AHK** | 已被 `make parity` 覆盖（12 份逐字节基线） |
| AHK **解释**这些行的结果与 DumpPlan 一致 | AHK 已不在运行链路里 |

关键事实：**Rust 引擎不读任何 `.ahk` 文件**。它从 `config.json` 直接构建
`CommandResolver`（`kf-core/src/commandresolver.rs`）。所以「AHK 如何解释
register 行」已经不影响产品行为。

### 结论：可以退，但要先补等价保障

删 `bin\lib\**\*.ahk` 的前提是把 `oracle.ps1` 从 `make check` 里摘掉。
摘之前必须先回答：**摘掉之后，什么东西能发现「resolver 注册表与 config 不一致」？**

现在没有替代品。`parity` 只对账生成器产物字节，不对账「注册表内容是否等于
config 声明的缩写集合」。

所以退场路径是三步，**不能跳步**：

1. 先写一个 Rust 侧的对账（读 `config.json` 建 resolver，与 `DumpPlan`
   的 `abbr` 段比对），替代 `oracle.ps1` 的第 3-4 步；
2. 用它在 `make check` 里替换 `oracle.ps1`，确认能红能绿；
3. 再删 `bin\lib\**\*.ahk`、`bin\AutoHotkey64.exe` 的 oracle 用途、
   `tmp_oracle_harness.ahk` 相关代码。

### 第 1 步已落地：`kf-core/src/abbrreconcile.rs`

它用**与引擎完全相同的代码路径**（`LegacyConfig::command_mode_hotkeys` →
`CommandTable::register`）建注册表，与 `DumpPlan` 的 `abbr.capslock` 比对命令集合。

🔴 不另写一份「读 config 取 hotkeys」的逻辑：那会引入第二份真相，
两边都用同一份错误逻辑时永远绿，对账就失去意义。

`Makefile` 的 `check` 已把 `tools/oracle.ps1` 换成它：

```make
bin/settings.exe DumpPlan "$(CHECK_CONFIG)" "$(DEPLOY_DIR)/data/_abbr_plan.json"
cargo run --quiet --offline --manifest-path kf-core/Cargo.toml --bin abbr_reconcile -- \
	"$(CHECK_CONFIG)" "$(DEPLOY_DIR)/data/_abbr_plan.json"
```

实测（真实部署配置）：引擎侧 42 条 = 声明侧 42 条，PASS。
负向对照：从 plan 里删掉一条后，精确报出「引擎注册了但没声明：`cw`」，退出码 1。

**与 oracle 的差别（诚实记录）**：oracle 还能发现「生成器写出的 AHK 有语法错误」
和「AHK 解释器与 DumpPlan 的语义差异」。`abbr_reconcile` **不能** —— 它不涉及 AHK。
前者已被 `make parity` 覆盖（产物不同即红）；后者在 AHK 退场后不再影响产品。

### 还差什么才能删 `bin\lib\**\*.ahk`

`make check` 第 308 行仍有 `bin/AutoHotkey64.exe /ErrorStdOut /Validate`，
它校验生成出来的 `KeyFlux.ahk` 语法。这一步也依赖 `bin\lib`（`#Include` 链）。

要彻底摘掉，得先接受「不再校验生成产物的 AHK 语法」。这在 AHK 引擎退场后是合理的
—— 但 `make parity` 只对账字节，不对账语法有效性，所以摘掉后**生成器可能产出
语法非法的 AHK 而不自知**。

判断：这件事的收益（删 46 个文件）与代价（失去语法校验）不成比例。
`bin\lib` 保留，等将来真要清理发布包体积时再处理。

**后续结果（2026-12-01）**：AHK 引擎退场完成——`bin\lib\**\*.ahk`、
`bin\AutoHotkey64.exe`、`tools/oracle.ps1` 与 `make check` 里的 `/Validate` 步均已删除；
生成端字节守卫由 `make parity` 承担，缩写注册表对账由 `kf-core/src/abbrreconcile.rs`
（`make check` 内 `abbr_reconcile`）承担。
