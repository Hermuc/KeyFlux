# Rust 重构完成度评估（Round 89 末）

> 历史文档（Round 89 末，AHK 退场前）：文中「未完成/未退场」判断、路径与旧实现引用均已过时；当前状态见 `docs/CHANGELOG.md` 与仓库实际。

> 依据：源码实测 + 生产配置实测 + 进程实测。不含推测。

## 结论：**没有彻底完成**

引擎主体已可用（能接管键盘、弹命令框、执行动作、出托盘），但距离「AHK 完全退场」
还有三处明确缺口，以及一批「当前不触发但一改设置就坏」的埋雷。

## 一、已完成（有实测证据）

| 项 | 证据 |
|---|---|
| 计划任务指向 Rust 引擎 | `<Arguments>` 里是 `kf-engine.exe` |
| 引擎接管键盘 | 日志有 `DOWN/UP vk=0x..` + 模式进出 |
| CapsLock 弹/关命令框 | 实测 `可见=True` → `可见=False` |
| 弹出/关闭音效 | `[sound] key=Show ok=true` / `key=Cancel ok=true` |
| 托盘图标 | `KeyFluxTrayWindow` 存在，图标文件加载成功 |
| 热键动作执行 | `f` 字母 `▶ 执行 [F 模式:singlePress] 完成` |
| 配置字段覆盖 | `CONFIG-COVERAGE.md`，12 个动作字段全建模 |
| 规模 | kf-core 53 模块 + kf-engine 12 模块 = 29,409 行 |
| 测试 | kf-core 818 单元 + 27 集成，kf-engine 52 |
| 提交 | 95 个提交，clippy/fmt 全清 |

## 二、明确缺口（必须补，否则不算彻底）

### ~~2.1 `samenu` 没有调用方~~ ✅ 已接线（Round 90）

已接线。三个部分：

| 文件 | 职责 |
|---|---|
| `kf-engine/src/menusurface.rs` | 分层无焦点窗口（GDI 绘制） |
| `kf-engine/src/actionhost.rs` | `run_menu`：建窗、淡入淡出、接管键盘 |
| `kf-engine/src/main.rs` | `run_selected_action_menu`：规则 → 条目 → 执行 |

实测（`--menu-test`）：

```
菜单文本:
1. 第一项 alpha
2. 第二项 beta
3. 第三项 gamma
✓ 选中下标 1（期望 1 = 第二项）
```

键盘接管方式与 AHK 不同：AHK 阻塞在 `ih.Wait()` + `Suspend(true)`；
Rust 版在钩子回调里查 `MENU_ACTIVE`，命中就吞键并投进通道（在 `gate.decide` **之前**，
否则数字会被判成「模式内未命中 ⇒ Pass」漏进前台窗口）。

### 2.2 `actionlib`（255 行）没有调用方 —— 动作库元数据层未接

把 `actionTypeID` 数字整理成带元数据的可选项，供 UI 用。
当前设置面板走自己的 `generator/actions.rs`，所以不影响现有功能，
但属于「写了没接」的悬空模块。

### 2.3 `scripthost`（78 行）—— 已明确记录不移植

文件头写明：「本模块不移植，能力已在别处」。这是**结论记录**，不是缺口。

### 2.4 Everything 搜索 —— 代码已落地，但本机无法验证

已完成（Round 91）：

| 文件 | 内容 | 测试 |
|---|---|---|
| `kf-core/src/esession.rs` | 会话状态机（触发键 / 检索词 / 导航 / 守卫链） | 11 |
| `kf-core/src/esearch.rs` | 编排（通道探测 / `es.exe` 回落） | 3 |
| `kf-engine/src/searchbridge.rs` | 0x40C 查询桥引擎侧（载荷编码 / 镜像解析） | 11 |
| `kf-engine/src/pluginhost.rs` | 入口从空壳改为读设置 + 探测通道 | — |
| `kf-engine/src/main.rs` | 会话驱动（轮询命令框文本 / 推结果 / 按键） | — |

🔴 **本机没有安装 Everything**，所以端到端无法验证：

```text
es.exe -version      → 1.1.0.38（可用）
es.exe -n 3 "*.txt"  → Error 8: Everything IPC not found
常见安装位置          → 均不存在
```

连 `find_files` 工具都报「Everything is not running」。

因此以下路径**未经真机验证**：

- 0x40C 桥的实际往返（命令框内嵌 Everything 客户端是否响应）
- `es.exe` 回落的实际查询
- 结果列表在命令框里的渲染
- 回车打开文件

已验证的是：协议编码/解码（22 个单元测试，含畸形输入不 panic）、
状态机全部转移、守卫链（空路径不打开 / 300ms 去重）。

### 2.4.1 Round 92 审查修掉的 7 个 bug

上一轮提交的代码**能编译、测试全绿**，但审查出 7 个真问题：

| # | 问题 | 后果 |
|---|---|---|
| 1 | 主循环每 5ms 调 `find_command_box()`（`FindWindowW` 系统调用） | 每秒 200 次无谓系统调用 |
| 2 | 查询在主循环同步执行 | **键盘钩子停摆**：桥超时 3.5s / `es.exe` 130ms，用户感觉打字卡住 |
| 3 | `read_box_text` 在持锁时跨进程 `SendMessageW` | 锁被占几百毫秒，主循环跟着堵 |
| 4 | `push_results` 锁 HITS→SESSION，`open_selected` 锁 SESSION→HITS | **经典死锁** |
| 5 | 桥失败原因被静默吞掉 | 「搜索没结果」无从排查 |
| 6 | 搜索模式吞掉物理键 | 命令框收不到字符，检索词永远为空 |
| 7 | 放行后又转发一份字符 | 双份输入（打 `a` 出现 `aa`） |

第 2 条最严重：Windows 的 `WH_KEYBOARD_LL` 回调跑在**安装钩子的线程**上，
而主循环靠 `pump_once()` 泵消息才能收到回调（`main.rs:1529` 的注释）。
在主循环里同步查 = 钩子停摆。已改为后台线程 + 结果通道。

第 6/7 条是一对矛盾：AHK 靠 `UnlockForSearch(ih)` 让物理键透传，
Rust 版若不放行则命令框收不到字符；放行后主循环又转发一份就双份。
两处必须同时改对，只改一处都是错的。

### 2.4.2 搜索模式的真机验证受阻于**前台锁**，不是权限

Round 93 更正了 Round 92 的判断：不是 UIPI 权限问题，是 `SetForegroundWindow` 的**前台锁**。

规则：只有**当前前台进程**调用 `SetForegroundWindow` 才生效。

实测证据链：

```text
引擎自检 --box-test：
  find_command_box -> hwnd=0x150c56      ← 引擎自己能找到，不是权限问题
  read_box_text    -> ""                  ← 读回通道正常

命令框状态：
  IsWindowVisible -> True                ← 可见，0x401 生效
  前台窗口是命令框 -> False               ← 但没焦点
```

为什么探针测不出来：探针用 `keybd_event` 注入按键，真实前台是别的窗口，
引擎收到钩子回调时本进程**不持有前台锁**，`SetForegroundWindow` 静默失败。
真人在键盘上按键时，前台就是用户正在用的窗口，行为不同。

因此 `activate_search()` 放在哪里都有这个问题 —— 已改为在**钩子回调里**
（`ESEARCH_NEEDS_FOCUS` + `swap`）调用，这是能拿到前台锁的最早时刻，
与 AHK 版（`EverythingHost.ahk:448-451` 直接在钩子里调 `SetForegroundWindow`）一致。

🔴 **该路径在自动化探针下无法验证，必须由用户手动按 CapsLock 实测。**

### 2.4.3 Round 93 修的第 8 个 bug：抢前台在放行之后

Round 92 把抢前台写在字符放行**之后**：

```rust
if ESEARCH_ACTIVE { if !is_nav { return CallNextHookEx(...); } }  // ← 字符键在这里就 return 了
if ESEARCH_ACTIVE { if NEEDS_FOCUS.swap(false) { activate_search(); } }  // ← 永远走不到
```

字符键永远不会到达抢前台那段。已重排为：先抢前台，再放行。

### 2.4.4 旧结论的更正

Round 92 写的「UIPI 拦截」是**错误判断**，已作废：

- 探针与引擎同为普通权限（`管理员: False` 对两边都成立）
- 引擎自检 `--box-test` 能正常拿到句柄与读回文本
- 真正原因是前台锁 + 探针无法模拟真人前台状态

### 2.4.6 Round 94 修的第 9、10 个 bug

**#9 黑名单漏键（用户实际踩到）**

Round 93 的搜索模式放行用了黑名单：

```rust
let is_nav = matches!(vk, 0x0D | 0x1B | 0x26 | 0x28 | 0x08);
if !is_nav { return CallNextHookEx(...); }
```

漏了 CapsLock —— **搜索模式下按 CapsLock 关不掉命令框**。
已改白名单：`if keychar::vk_to_char(vk).is_some() { 放行 }`。
黑名单天然会漏，白名单才是对的。

**#10 Esc 是死键**

`esession.rs` 原注释：「Esc 交给引擎（EndKey 会让整个会话结束）」。
那是 **AHK 的假设** —— AHK 用 `InputHook` 的 EndKeys，Esc 让 `ih.Wait()` 返回。

实测：`kf-engine` / `kf-core` 里**没有 EndKey 机制**；生产配置的 CapsLock 模式
31 个子热键里**也没有 Escape**（`*, *. */ *0 *; *a..*z singlePress`）。

所以「交给引擎」= Esc 变成死键。已改为 `Intent::Cancel`，搜索层自己收：
结束会话 + `commandbox::cancel()`（带音效）+ 置 `ABBR_CLOSE_REQUESTED`。

### 2.4.7 Round 95 修的第 11 个 bug：抢前台用的是异步消息

`activate_search()` 走 `post()` = `PostMessageW` —— **异步**。

```rust
pub fn activate_search() -> Result<(), String> {
    post(APP_SEARCH_ACTIVATE, 0, 0)   // PostMessageW：投完就返回
}
```

0x404 在命令框侧要做 `SetForegroundWindow` + `SetFocus`（`wndproc.rs:385`）。
而 `PostMessageW` 投递完立即返回，命令框在**稍后某个时刻**才处理 ——
那时钩子回调早已结束，前台锁已不在引擎手上，`SetForegroundWindow` 静默失败。

这解释了 Round 92-94 一直观察到的现象：命令框 `IsWindowVisible=True` 但没有焦点。

新增 `activate_search_sync()`：`SendMessageTimeoutW` + 300ms 上限 +
`SMTO_ABORTIFHUNG`。同步调用让命令框**在钩子回调内**完成抢前台，
超时保护保证命令框卡住时不会拖死钩子线程。

### 2.4.8 Round 96 修的三个状态管理 bug

搜索路径有 4 个全局状态量（`SESSION` / `HITS` / `BUSY` / `NEEDS_FOCUS`），
本轮逐个核对它们的复位路径，修了 3 处。

**#12 `ESEARCH_BUSY` panic 后永久卡死**

```rust
std::thread::spawn(move || {
    let hits = esearch_run_query(...);   // ← 里面有跨进程 SendMessageW
    let _ = tx.send(hits);
    ESEARCH_BUSY.store(false, ...);      // ← panic 时这行不执行
});
```

`esearch_run_query` panic 后 `BUSY` 永远 `true`，此后 `esearch_spawn_query`
每次都提前 return —— **搜索永久失效且无任何报错**。日志干净、代码看着对、就是没结果。
改用 RAII 守卫（`BusyGuard`），`Drop` 保证展开时也复位。

**#13 `drain_results` 三把锁嵌套 + 跨进程等待**

原实现持着通道锁 `rx.lock()` 调用 `esearch_push_results()`，
而后者要拿 `SESSION` + `HITS`，还会做跨进程 `post_results`（WM_COPYDATA 同步阻塞）。
锁顺序变成 `RX → SESSION → HITS`，且中间夹一段跨进程等待。
改为先把结果全部取出、释放锁，再逐个处理。

**#14 `ESEARCH_NEEDS_FOCUS` 未在会话结束复位**

只在钩子回调里 `swap(false)` 消费。用户进搜索后没打字就关命令框，
标志残留 `true`，下次进搜索会白抢一次前台。`esearch_end()` 里补上清除。

### 2.4.9 Round 97 修的第 15 个 bug：抢前台用错了进程

这是搜索焦点问题的**真正根因**，前四轮（92-96）全在错的层面打转。

`SetForegroundWindow` 的前台锁只豁免**持有最近输入事件的进程**。

我一直把 `SetForegroundWindow` 放在**命令框进程**的 0x404 处理里
（`command-input/src/wndproc.rs:385`）。命令框进程从未收到键盘输入，
它自己调必然被前台锁拒绝 —— **与同步/异步无关，是调用者用错了进程**。

AHK 版的注释把这条记录得很清楚（`EverythingHost.ahk:440-445`）：

> 引擎的输入钩子收到了最近输入事件 ⇒ 引擎调 `SetForegroundWindow` 有权成功；
> 而命令框自身进程从未收到输入 ⇒ 它自己的 `SetForegroundWindow` 会被前台锁拒绝。
> （2026-10-04 用户实测「输入不了文字」的根因）

## 修法：引擎侧三层兜底

新增 `commandbox::bring_to_foreground()`，对应 `CommandDisplay.ahk:172-206`：

1. `SetForegroundWindow` —— 引擎在钩子回调里调用，有前台锁豁免
2. `AttachThreadInput` + `SetFocus` —— 不受前台激活锁限制，跨线程强制焦点
3. `GetForegroundWindow` 回读确认 —— 不假设成功，失败会打印日志

🔴 `AttachThreadInput` 用完必须 detach，否则两个线程共享输入队列、键鼠事件会串。

## 我在这件事上浪费了四轮

| 轮次 | 我以为的根因 | 实际 |
|---|---|---|
| 92 | UIPI 权限 | 探针权限不足（误判） |
| 93 | 黑名单漏键 | 真 bug，但不是焦点问题 |
| 94 | 抢前台在 return 之后 | 真 bug，但不是焦点问题 |
| 95 | PostMessage 异步 | 真 bug，但不是焦点问题 |
| 96 | 状态量复位 | 真 bug，但不是焦点问题 |
| **97** | **调用者进程错了** | **真根因** |

教训：连续多次「修了但症状不变」时，说明找错了层。应该去读**原实现是怎么做的**，
而不是继续在自己的实现里找。AHK 的注释里写着答案，我从第一轮就该去读它。

### 2.4.10 Round 100-101：抢前台的阻塞预算 + 一个前置自检清单

Round 99 新增的 `bring_to_foreground` 在**钩子回调里同步阻塞**：

```rust
if wait_foreground(box_hwnd, 20, 20) { return true; }   // 最坏 400ms
...
wait_foreground(box_hwnd, 10, 20)                        // 再 200ms
```

失败路径要等满 **600ms**。而 `WH_KEYBOARD_LL` 回调跑在安装钩子的线程上，
在这里阻塞 = 键盘卡住 —— 这正是 Round 92 修过的同一类 bug，我自己又犯了一次。

改为 `12×10 + 6×10 = 180ms`。

## 前置自检清单（写任何 Win32 调用前必答）

我在 6 轮里对同一段代码修了 5 次：黑名单→白名单、位置→顺序、异步→同步、
进程→引擎、600ms→180ms。每次修的都是真 bug，但每次只修一层就以为通了。

根本原因：**没有在写的时候就问清运行环境**。这四条应该前置：

| 问题 | 答不上来的后果 |
|---|---|
| 这段代码在**哪个线程**跑？ | 在钩子回调里阻塞 = 键盘卡住 |
| 它能**阻塞多久**？ | 跨进程 `SendMessage` 无超时 = 死等 |
| 阻塞的**代价**是什么？ | 键盘停摆、主循环停转 |
| **谁持有**前台锁 / 锁顺序如何？ | `SetForegroundWindow` 静默失败、死锁 |

### 2.6 QuickSwitch 移植状态与验证边界（Round 101-105）

## 已完成

| 层 | AHK | Rust | 单元测试 | 真机验证 |
|---|---|---|---|---|
| 历史存储 | `HistoryStore.ahk` 201 行 | `kf-core/quickswitch/history.rs` 352 行 | 有 | 未做 |
| 排序 | `FolderRanker.ahk` 142 行 | `kf-core/quickswitch/rank.rs` 269 行 | 有 | 未做 |
| 对话框判别 | `DialogInspector.ahk:39-110` | `kf-engine/dialoginspector.rs` | 13 | **失败** |
| 目录读取 | `DialogInspector.ahk:112-150` | 同上 | 6 | **失败** |
| 目录跳转 | `DialogInspector.ahk:152-200` | 同上 | 0 | 未做 |
| 浮层几何 | `QuickSwitchUI.ahk:84-153` | `kf-engine/quickswitchui.rs` | 11 | 未做 |
| 浮层渲染 | `QuickSwitchUI.ahk:60-70` | **未写** | — | — |
| 编排 | `QuickSwitch.ahk` 457 行 | 部分（`pluginhost`） | — | — |

## 🔴 真机验证失败：环境无法创建 `#32770` 窗口

`--qs-test` 入口已加（枚举所有 `#32770` 并判别），但**三个场景全部返回「没找到」**：

```text
场景 A：资源管理器窗口        → 没找到（正确，CabinetWClass 不是 #32770）
场景 B：记事本 Ctrl+S 另存为   → 没找到
场景 C：rundll32 控制面板属性页 → 没找到
```

### 排查结论：不是代码 bug，是环境限制

独立探针（PowerShell + EnumWindows）**同样看不到任何 `#32770`**，所以不是
`dialoginspector` 的枚举逻辑问题。

进一步排查前台激活：

```text
SetForegroundWindow  → 调用后前台仍是 piliplus (PID 27200)
WScript.Shell.AppActivate → 返回 True，但前台仍是 FLUTTER_RUNNER_WIN32_WINDOW
```

**探针无法让任何窗口获得前台**，因此 `Ctrl+S` 之类的按键全部落到别处，
对话框根本没能被创建。

### 因此：判别层与读目录层**只有单元测试覆盖，没有真机验证**

单元测试用构造的 `ChildStats`（13 个）和构造的路径字符串（6 个），
覆盖了判别顺序、签名匹配、边界情况，但**没有验证过真实的 Win32 枚举**。

### Round 106 修正：撤掉我自己加的可见性过滤

Round 101 我在 `EnumChildWindows` 回调里加了 `WS_VISIBLE` 过滤，
理由是「收紧更安全」。**这是错的，已撤掉。**

错在哪里：文件对话框里有**故意隐藏**的签名控件 ——
保存框会带一个隐藏的 `Edit id=1152`（文件夹选择器的显示框）。
过滤后 1152 就看不到了，`FolderPicker` 判别会失效。

更根本的问题：**我无法在当前环境验证哪种行为正确**，
所以必须跟原实现（`DialogInspector.ahk:54-77`）一致，
而不是凭「收紧更安全」的直觉改。

这条教训值得单独记：**在没有验证手段时，「我认为更安全」不是改动的理由。**
原实现的行为是别人在真机上跑出来的，我的直觉不是。

## 自检入口（可复现）

```text
kf-engine --config <config.json> --qs-test
```

打开任意文件对话框后运行，会列出每个 `#32770` 的标题、分类、目录。
在有真实桌面的环境下应该能看到 `file_open` / `file_save` 等分类。

### 2.7 AHK 退场评估（Round 109-110，只读）

**核心事实：计划任务启动的已经是 `kf-engine.exe`，不是 AHK。**

```text
Execute: cmd.exe
Args: /c ... start "" "D:\Repos\KeyFlux-source\kf-engine\target\release\kf-engine.exe"
      --config "D:\PortableApps\KeyFlux-compiled\data\config.json" --intercept
```

当前运行进程：`kf-engine` PID 6372 + `KeyFlux-CommandInput` PID 12148。
**没有任何 AutoHotkey 进程。** 用户现在用的就是 Rust 版。

## 功能覆盖：全部有对应 Rust 模块

| AHK 组 | 文件数 | 功能 | Rust 模块 |
|---|---|---|---|
| `core/` | 16 | KeymapManager / InputHook / 缩略 / IME | `gate` `hotkey` `session` `imehost` `imeguard` `inject` |
| `rules/` | 8 | SelectedAction 规则匹配与分发 | `sadispatch` `textmatch` `textfeature` `selectedaction` `sahandlers` |
| `commands/` | 3 | 缩写解析 / 模糊匹配 / 建议 | `commandresolver` `fuzzy` `abbrchain` `abbrsuggest` `builtincode` |
| `actions/` | 12 | 内建动作 type1..type9 | `winaction` `sysaction` `execctx` `actionplan` `executor` `sendseq` |
| `plugins/` | 5 | 插件宿主 / API 桥 / 脚本 | `pluginmgr` `pluginload` `apibridge` `pluginaction` `scripthost` |
| `lib/Monitor.ahk` | 1 | 显示器枚举与工作区 | `winexec.rs:852` `MonitorFromWindow` + `GetMonitorInfoW` |
| `context/` | 1 | 选中内容采集 | `selection` `selection_get` `selection_platform` |

## 生产配置的 ahkCode：3 处，已全部由 Rust 实现

`data/config.json` 里 `actionTypeID: 8` 的 `ahkCode` 共 3 条：

```text
CenterAndResizeWindow(1740, 1000)
ProcessExistSendKeyOrRun("TIM.exe", "^!z", "shortcuts\\TIM.lnk")
ProcessExistSendKeyOrRun("Weixin.exe", "^!w", "shortcuts\\微信.lnk")
```

这三条**不需要 AHK**：
- `builtincode.rs` 解析成 `BuiltinCode::{CenterAndResize, ProcessExistSendKeyOrRun}`
- `executor.rs:152-171` 有完整执行分支
- 测试覆盖全部三种形态 + `Unrecognized`

## 唯一残留：run_script_with_selected 零生产调用

`sahandlers.rs:532` 的 `run_script_with_selected` 会拼出
`"<root>\bin\AutoHotkey64.exe" "<root>\data\selected_action_cache.ahk"`。

**但没有任何生产代码调用它** —— 只有定义（532 行）和三处测试（1118 / 1133 / 1155）。
`ScriptLayout::under_root` 同理。

这是 C6（零 AHK 运行时依赖）的**唯一真实缺口**：不是「用了 AHK」，而是
「留了一条能用 AHK 的路，但没有调用方」。

生产树里 `bin\AutoHotkey64.exe`（1,279,488 B）仍然存在，因为没人删。

## 退场清单（按风险从低到高）

| 步骤 | 风险 | 说明 |
|---|---|---|
| 1. 删除 `run_script_with_selected` + `ScriptLayout` | 低 | 零调用方，删掉不影响任何行为 |
| 2. 从生产树删除 `AutoHotkey64.exe` | 低 | 无调用方，删掉不改变行为 |
| 3. 停掉 `GenerateAHK` 生成 `bin\KeyFlux.ahk` | 中 | 该文件当前不被执行（引擎不读），但面板保存时会重新生成 |
| 4. 删除 `bin\` 下 54 个 `.ahk` | 中 | 需确认没有工具脚本依赖 |
| 5. 删除 `templates\keyflux.tmpl` 与生成链路 | 高 | 涉及 `settings.exe GenerateAHK`，需同步改面板 |

**步骤 1-2 可以立即做**，风险接近零。步骤 3 之后需要用户确认。

### 2.8 引擎验证方法（Round 111）

## `--log` 只记按键，不是运行日志

排查时踩到的坑：`kf-engine.log` 里**只有** `DOWN/UP vk=...` 和模式进出，
看不到 `▶ 执行 [...]`、插件加载、Everything 就绪。

这不是 bug。`main.rs` 里 `pending` 缓冲只在**按键事件处** push（行 2181 / 2200 / 2236 / 2243 / 2250 / 2271），
动作执行的 `println!` 走 stdout，不写入日志文件。

启动横幅、配置加载、插件加载同样只走 stdout —— 计划任务用 `start ""` 启动，
那个控制台窗口用户看不到。

**结论：日志只能用来判断「钩子收到哪些键、模式怎么变」，不能用来判断「动作有没有执行」。**

## 用 `--exec-test` 验证动作执行

```text
kf-engine --config <config.json> --dry-run --exec-test "CapsLock:*q"
```

实测输出（Round 111）：

```text
已加载: 16 个模式, 1347 个叶子字段
全局热键 3 条，模式 2 个，合计绑定 55 条（含引导键）
  [1] CapsLock: 30 个子热键
  [2] F 模式: 20 个子热键
exec-test CapsLock:*q  (allow_input=false dry_run=true)
plan = WindowAction { action: Maximize }
  [dry-run] window_action Maximize
exec-test 完成
```

`CapsLock:singlePress` → `Keyflux { EnterCapslockAbbr }`，同样正确。

## 单实例保护会挡住自检

引擎在跑时 `--exec-test` 直接拒绝：

```text
错误: 已有 kf-engine 实例在运行。
```

必须先 `Stop-Process -Name kf-engine`，跑完再 `Start-ScheduledTask -TaskName KeyFlux`。

### 2.5 自动拉起 Everything 未实现

`ChannelInfo.everything_exe` 探到了但没用 —— `-startup` 静默拉起 + 轮询探活
（`EverythingSearch.ahk:134-162`）还没写。当前 Everything 未运行时，
桥和 `es.exe` 都会失败并打印提示，不会自动恢复。

## 三、埋雷（当前无害，一改设置就坏）

| 项 | 现状 | 触发条件 |
|---|---|---|
| `samenu` 菜单 | 4 组各 1 条 | 任一组加第 2 条 |
| `keyMapping` | 空串 | 用户启用键位重映射 |
| 鼠标模式 `exit_and_forward` | 两个鼠标 keymap 都是 `enable=False` | 用户启用鼠标模式 |
| BindWindow 长按半 | 只实现短按 | 用户配置长按动作 |

## 四、AHK 未退场的部分

生产树 `D:\PortableApps\KeyFlux-compiled\` 里仍有：

- `KeyFlux.exe`（AHK 解释器）
- `bin\KeyFlux.ahk`（生成的脚本）
- `bin\` 下 **54 个 `.ahk` 文件**

这些**当前不执行**（计划任务不指向它们），但：

1. 设置面板保存时仍会调 `GenerateScripts` 重新生成 `bin\KeyFlux.ahk`
2. 回滚路径需要它们
3. 用户看到的是「两个引擎都在磁盘上」

「零 AHK 运行时依赖」这一条**技术上成立**（进程里没有 AHK），
但「AHK 完全退场」在**磁盘形态上不成立**。

## 五、还有多少没移植

`AHK-COVERAGE.md` 已核对：引擎实际加载 61 个文件，其中 52 个是引擎本体。

| 分类 | 文件数 | 行数 | 状态 |
|---|---|---|---|
| 引擎本体 | 52 | 8,628 | 模块已建，3 个未接线 |
| 独立小工具 | 9 | 1,559 | 不移植（不在引擎加载链） |
| 插件 | 15 | 3,687 | QuickSwitch 只做了 history+rank |

🔴 **插件业务逻辑缺口最大**：

- Everything 搜索插件：2,192 AHK 行，Rust 侧未实现
- QuickSwitch UI 层：1,495 AHK 行，只做了 history/rank 两个模块

## 六、要「彻底完成」还需做什么

按优先级：

1. **接上 `samenu`** —— 选中动作多 entry 时弹菜单（否则用户加配置就坏）
2. **Everything 搜索插件**（2,192 行）—— 用户日常用「空格搜索」
3. **QuickSwitch UI 层**（1,495 行）—— 文件对话框跳转浮层
4. **`actionlib` 接线或删除** —— 悬空模块
5. **鼠标模式 `exit_and_forward`** —— 启用鼠标 keymap 前必须补
6. **BindWindow 长按** —— 需要把触发 vk 传进 `window_action`
7. **AHK 退场** —— 设置面板停止生成 `KeyFlux.ahk`，移除生产树 AHK 文件

## 七、判断

**当前状态：可用但不完整。**

日常核心路径（CapsLock 缩写、热键、托盘）已实测可用；
但「选中动作菜单」「Everything 搜索」「QuickSwitch 浮层」这三块用户能感知的功能仍缺失，
且都是「当前配置不触发 → 一改就坏」的形态，不主动测发现不了。
