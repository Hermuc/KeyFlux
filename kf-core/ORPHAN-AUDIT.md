# 有代码但无调用方的排查

> 历史文档（Round 81）：记录 AHK 时代的静态扫描结果，文中路径、行号与旧实现引用已失效；当前实现见 Rust crate。

> Round 81 实测扫描。**方法：静态统计 `pub fn` 与模块名的引用次数。**

## 结论

| 层次 | 数量 | 说明 |
|---|---|---|
| 无引用的 `pub fn` | **1** | `regkey::error_name` |
| 引擎从不引用的模块 | **15** | 6,786 行 |
| 其中**真正孤立**的 | **3** | `samenu` / `pluginconfig` / `actionlib` |
| 其中是**结论文档**的 | **1** | `scripthost`（81 行，故意保留） |
| 通过 core 内部链路间接使用 | **11** | 不是孤儿 |

## 15 个「引擎不引用」的模块，逐个查证

| 模块 | 行数 | 真实状态 |
|---|---|---|
| `samenu` | 1920 | **真孤儿** —— 选中动作菜单，剩余项 #3 |
| `pluginconfig` | 1137 | **已接通**（本轮，见下） |
| `sadispatch` | 417 | 被 `selectedaction` 用 |
| `translation` | 405 | 被 `sahandlers` 用 |
| `fuzzy` | 398 | 被 `abbrchain` / `session` 用 |
| `chord` | 380 | 被 `binding` / `hotkey` 用 |
| `textmatch` | 375 | 被 `sadispatch` 用 |
| `abbrchain` | 291 | 被 `session` 用 |
| `actionlib` | 273 | **真孤儿** —— 动作库元数据，UI 需要 |
| `clipboard` | 247 | 被 `selection_get` 用 |
| `builtincode` | 245 | 被 `actionplan` / `executor` 用 |
| `action` | 221 | **引擎直接引用** |
| `clipboard_win` | 200 | 被 `selection_get` 用 |
| `textfeature` | 196 | 被 `actionplan` / `executor` 用 |
| `scripthost` | 81 | **结论文档**，不是代码 |

## `scripthost` 为什么留着

它自己写明了：

> 这个文件存在是为了记录一个结论，而不是提供代码。删掉它会让下一个人
> 重新评估一遍「ScriptHost 要不要移植」，而那是一次不必要的往返。

**保留是对的。** 但扫描脚本会把它报成孤儿 —— 这是工具的局限，不是代码的问题。

## 本轮接通：`pluginconfig`

上一轮我把 `MAX_HISTORY` 写成常量，注释里说「插件配置层还没接进动作体」。
这一轮接上了：

```rust
fn max_history(settings: &Path, scope_id: &str) -> usize
```

读 `plugin-settings.json` 的 `quick_switch:maxHistory`。

### 实测

```
初始:      5 条历史
配置:      maxHistory=2
goto 后:   2 条，D:\PortableApps 次数 1 -> 2
```

裁剪保留了最近的两条，被选中的那条次数也更新了。

### 读不到就用默认值

配置缺失、解析失败、值非法 —— 一律回落 200。

🔴 **历史条数不该因为配置写错就变成 0**，那会立刻清空用户的历史。

## 测试用例本身踩的坑

第一次验证用 `D:\TestDir1` ~ `D:\TestDir5`，结果裁剪没发生。

原因不是代码错，是**那些目录不存在**，`ShellExecute` 失败，
而 `goto` 只在**打开成功**后才记录 —— 这是上一轮故意设计的行为。

改用 5 个真实存在的目录后立刻验证通过。

**教训：测试数据必须满足被测代码的前提，否则测的是错误路径。**
