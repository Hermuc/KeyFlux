# 设置面板字段 → Rust 引擎 覆盖对照

> Round 89d 实测。方法：解析生产 `config.json` 的全部字段，逐个在 `kf-core` + `kf-engine`
> 源码里搜引用，再判定「谁消费」与「当前是否有害」。

## 一、结论

| 判定 | 数量 | 说明 |
|---|---|---|
| ✅ 引擎已接管 | 6 类 | keymaps / options.mouse / options.scroll / selectedAction / windowGroups / 动作全部 12 字段 |
| ⚠️ 引擎不读，但**当前无害** | 5 个 | 各有其他消费者，或当前配置未使用 |
| 🔴 引擎不读且**将来会有害** | 2 个 | 一旦配置用上就静默失效 |

**当前配置下没有会导致错误行为的缺口。** 但有两个字段是「埋着的坑」。

## 二、引擎已接管（正常）

| 字段 | 实测值 | Rust 位置 |
|---|---|---|
| `keymaps[16]` | 16 个模式 | `config/legacy.rs:14` |
| `options.mouse` | 9 个子字段 | `legacy.rs:143` `MouseOptions` |
| `options.scroll` | 3 个子字段 | `legacy.rs:219` `ScrollOptions` |
| `options.windowGroups` | 4 个组 | `legacy.rs:107` |
| `options.language` | `zh` | `legacy.rs:117` |
| `selectedAction` | hotkey=RShift, 4 条 mappings | `kf-core/src/selectedaction` |
| 动作 12 个字段 | 259 个动作 | `legacy.rs:64` `LegacyAction` |

动作字段全部建模：`actionTypeID` / `actionValueID` / `keysToSend` / `target` / `args` /
`winTitle` / `remapToKey` / `ahkCode` / `comment` / `windowGroupID` /
`detectHiddenWindow` / `runInBackground`。

## 三、引擎不读，但当前无害

### 3.1 `commandInputSkin`（18 子字段）

**消费者**：设置面板 → 生成 `bin/CommandInputSkin.txt` → 命令框读文件
（`command-input/src/skin.rs:48` 的 18 键常量表）。

**引擎不需要读** —— 命令框是独立进程，自己读皮肤文件。走文件而非走配置，是原本的设计。

### 3.2 `commandFont`（2 子字段）

同上，走 `font/font.ttf` 与 `CommandInputSkin.txt`。引擎不碰字体。

### 3.3 `startup`（bool，实测 `true`）

**消费者**：`bin/Launcher.ahk:50` + `MiscTools.ahk:27`（`RepairStartupTask`）。

**Rust 引擎不需要读** —— 开机启动由 Windows 计划任务管，引擎本身不处理自启注册。

### 3.4 `pathVariables`（实测 1 条 `programs`）

**实测：动作里 0 处使用 `%programs%`。** 所以当前完全无害。

⚠️ 但这是**将来会出问题**的：一旦用户写了 `%programs%\foo.lnk` 作为 target，
Rust 引擎不会展开它（`execctx` 只认 `selected` 等内置变量）。

### 3.5 `keyMapping`（实测空串 `""`）

当前为空，无害。语义是键位重映射，若启用则 AHK 生成 `RemapInHotIf` 系列。

## 四、埋着的坑（将来会有害）

### 4.1 `conditionType` —— Rust 的 `LegacyAction` 没有这个字段

实测生产配置里 `conditionType` 只出现在 **`options.windowGroups[2]` 和 `[3]`**
（Web Browser / File Explorer 两个窗口组），**所有 259 个动作的 `windowGroupID` 全是 0**。

所以当前**没有任何动作依赖条件守卫**，无害。

🔴 但如果用户给某个动作设了窗口组或 `winTitle` 条件：

- Rust 的 `LegacyAction` **没有 `conditionType` 字段** → serde 静默丢弃
- 该动作会在**所有窗口**触发，而不是只在匹配的窗口
- 用户看到的现象：「设了只在 Chrome 生效，结果哪儿都生效」

`kf-core` 已有 `commandresolver.rs:36` 的 `ConditionType` 与 `condition_matches()`
（5 种语义齐全），但那条路径服务的是**缩写命令链**，不是热键动作表。

### 4.2 `pathVariables` 的变量展开（见 3.4）

## 五、已排除的风险

### 5.1 同键多动作 —— 不存在

实测：**0 个键配了多个动作**。这是最大的一类风险（多分支选择逻辑），当前配置不触发。

### 5.2 `winTitle` 的语义差异 —— 已确认正确

43 个动作带 `winTitle`。Rust 把它解析成 `WinMatch` 传给 `ActionPlan::ActivateOrRun`
（`actionplan.rs:118-122`），用途是「**找哪个窗口去激活**」，不是「是否触发」。

与 AHK 一致：AHK 的 `winTitle` 在 TypeID 1 里也是「激活已有窗口」的匹配串
（`type1_activate_or_run.ahk`），不是热键守卫。守卫走的是 `conditionType`。

## 六、建议

| 项 | 优先级 | 理由 |
|---|---|---|
| 给 `LegacyAction` 补 `conditionType` 并在动作表查表时过滤 | **高** | 用户一改设置就会踩到，且现象是「错误生效」而非「不生效」，更难察觉 |
| `execctx` 支持 `pathVariables` | 中 | 当前 0 使用，但属于设置面板可配置项 |
| `keyMapping` 键位重映射 | 低 | 当前为空 |
| `commandInputSkin` / `commandFont` / `startup` | 无需处理 | 已有正确消费者，引擎本就不该读 |
