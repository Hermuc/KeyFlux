# KeyFlux Rust 重构 —— 全项目缺口审计

> 生成于 2026-11-28。方法：全仓 ripgrep 交叉核对每个模块的**生产调用方**，
> 逐项标注证据（文件:行号）。判据不是「有没有写」，而是「生产路径上有没有用到」。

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
### H1 进展

| 动作 | 状态 |
|---|---|
| `semicolon/dq` 对齐代码注释 | ✅ 已内建化（`58faf50`），不再需要 AHK |
| `semicolon/fz` 收集文本 | ⏸ 本轮不做，理由见下 |

**为什么 CollectText 不在本轮范围**：

它不是「一条动作」，而是一个**独立常驻 GUI 程序**：
`OnClipboardChange` 监听剪贴板、`WM_KEYDOWN` 处理空格/C/Esc、
动态增删文本行、退出时把收集结果写回剪贴板。

把它内建化需要一个新的窗口类 + 剪贴板监听线程 + 生命周期管理，
与「审计并修高危」的目标不同量级。留作独立任务。

⚠️ 在它内建化之前，`AutoHotkey64.exe` **不能删**（C7 的退场步骤 2 仍受阻）。
