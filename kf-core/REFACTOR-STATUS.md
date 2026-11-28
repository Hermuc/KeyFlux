# Rust 重构完成度评估（Round 89 末）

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

### 2.4.2 搜索模式的真机验证受阻于权限

引擎通过计划任务运行在 `RunLevel=Highest`（高完整性），
而探针脚本是普通权限。UIPI 会拦掉低完整性进程向高完整性窗口的
`SetForegroundWindow` / `SetFocus`，命令框拿不到焦点 → 字符落到别处。

实测确认：

```text
管理员: False
前台进程: marktext   ← 字符落到了这里，不是命令框
引擎日志: · Everything 搜索模式   ← 触发键与状态机工作正常
```

所以「命令框收不到 abc」**不是代码 bug，是探针权限不足**。
要真机验证必须在计划任务里跑探针（同完整性），本轮未做。

### 2.5 自动拉起 Everything 未实现

`ChannelInfo.everything_exe` 探到了但没用 —— `-startup` 静默拉起 + 轮询探活
（`EverythingSearch.ahk:134-162`）还没写。当前 Everything 未运行时，
桥和 `es.exe` 都会失败并打印提示，不会自动恢复。

## 三、埋雷（当前无害，一改设置就坏）

| 项 | 现状 | 触发条件 |
|---|---|---|
| `samenu` 菜单 | 4 组各 1 条 | 任一组加第 2 条 |
| `pathVariables` | 动作里 0 处使用 | 用户写 `%programs%\x.lnk` |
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
