# KeyFlux Rust 重构 —— 全项目缺口审计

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

配置里**已无任何指向 `.ahk` 或 `AutoHotkey64.exe` 的动作**（用 JSON 递归遍历核实）。

`bin\*.ahk` 七个文件仍在，按 G6 的定义「.ahk 可保留作参考，但引擎不再调用」——
它们现在确实是纯参考物，删除与否不影响功能。其中 `Launcher` / `MiscTools` /
`WindowSpy` 三个在配置里引用 **0 次**，也没有被其他 ahk 引用。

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

### L2 `bin/` 下仍有 7 个 AHK 脚本

| 脚本 | 行数 | Rust 对应 |
|---|---|---|
| `AlignComment.ahk` | 45 | 无（H1） |
| `ChangeBrightness.ahk` | 151 | `kf-engine/src/brightness.rs` |
| `CollectText.ahk` | 82 | 无（H1） |
| `KeyFlux.ahk` | 264 | 生成物，引擎接管后应退役 |
| `Launcher.ahk` | 88 | 无 |
| `MiscTools.ahk` | 100 | 无 |
| `WindowSpy.ahk` | 177 | 无（调试工具，可保留） |

### L3 插件目录仍是 AHK 实现

`data/plugins/quick_switch/` 与 `everything_search/` 的 `.ahk` 源仍在生产树。
`quick_switch` 的判别/历史/排序已移植到 Rust，但 `QuickSwitchUI.ahk`（236 行）
对应的浮层还没接（见 H2）。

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
可改写的东西。做法是让 `actionplan` 从既有配置里**识别**出这两个形态，
映射到 `BuiltinCode`（见 `actionplan.rs:recognize_ahk_script_action`）。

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

### 做了什么

| 步骤 | 动作 | 依据 |
|---|---|---|
| 1 | 运行时不再生成 `KeyFlux.ahk` / `abbr-hints.gen.txt` | 两者已无运行时消费者 |
| 2 | `CommandInputSkin.txt` 仍照常生成 | 命令框 `resources.rs:23` 运行时读 |
| 3 | `bin\AutoHotkey64.exe` 保留 | 见下方「为什么不能删」 |

### 为什么不能删 `bin\AutoHotkey64.exe`

部署树根有 `误报病毒时执行这个.bat`，内容是 `settings.exe UseOriginalAHK`。
该命令把 `bin\AutoHotkey64.exe` 复制成 `KeyFlux.exe`、`bin\Launcher.ahk` 复制成
`KeyFlux.ahk`，用途是**杀软误报时的应急恢复**。

它是发行版的一个自救入口，与「引擎是否调用 AHK」无关。删掉 `AutoHotkey64.exe`
会让这个 `.bat` 报 `file does not exist`，用户遇到误报时无路可走。

**结论：`AutoHotkey64.exe` 作为引擎依赖可以删，作为自救资源必须留。**
两者是同名文件，所以只能保留。这条是我第一次删它时没查全依赖造成的教训 ——
删之前先问「还有谁会读它」，而不是只问「引擎还调不调它」。

### 为什么保留 `render_keyflux_ahk` 那 900 行

`template.rs`（533 行生产代码）+ `actions.rs`（约 180 行）+ `plugins.rs`（约 200 行）
合起来生成 `KeyFlux.ahk`。AHK 引擎退场后它没有运行时消费者，看起来是纯死代码。

但它守护着 `tools/parity/reference/` 的 12 份逐字节基线（`factory.keyflux.ahk` 22413 B 等）。
Makefile 的 `parity` 目标写明这些基线是「Go vs Rust 的等价性闸门、迁移的切换许可证」。

删掉渲染代码 ⇒ 基线再也无法重新生成 ⇒ 「Rust 生成的 AHK 与 Go 一致」这个能力
永久消失。将来若有人要修 `keyflux.tmpl` 的渲染规则，就没有任何东西能告诉他改对了没有。

另外 `tools/parity/oracle.ps1:15` 直接读 `bin\KeyFlux.ahk`。

**结论：代码保留，但职责重新标注** —— 它是**等价性基线生成器**，不是产品代码。
`scripts.rs` 的 `generate_scripts` 因此增加 `include_ahk` 参数：

* `false`（运行时）：只写 `CommandInputSkin.txt`，生产树不再产生无消费者的文件；
* `true`（parity / 调试）：三份都写，保持与 Go 逐字节可比。

两条约束由 `scripts.rs` 的测试锁定，并做过负向对照（把 `false` 改成 `true`，
`runtime_path_does_not_include_ahk` 精确变红）。
