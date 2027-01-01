# 插件架构

> 版本：1.0 · 2026-12-12
> 状态：**现行方案**
> 适用：KeyFlux 1.0-beta1 及以后

## 1. 一句话概括

KeyFlux 的插件只有两种形态：**builtin**（编译进引擎的 Rust 代码）与 **exe**（独立进程 + stdio JSON-RPC）。没有第三种。

Lua 运行时已于 2026-12-12 完全移除（`mlua` 依赖删除，`luahost.rs` 删除）。声明 `kind = "lua"` 的清单仍能解析（好让面板把它列出来），但**注册会被明确拒绝**，不会静默失败。

## 2. 为什么是两种而不是一种

两条硬约束把方案逼成了两半：

| 约束 | 后果 |
|---|---|
| 每次按键都要出候选（命令框实时搜索） | 不能走进程间通信——一次 IPC 往返 > 5ms 主循环预算 |
| 插件崩溃不能拖垮主程序 | 不能全塞进引擎进程——一个 panic 就是全局失效 |

所以：

- **热路径**（查询 provider、动作）→ **builtin**，同进程、零 IPC。
- **其余**（第三方插件、可能长时间运行、可能崩）→ **exe**，独立进程、Job Object 兜底。

判断标准很简单：**它会不会在每次按键时被调用？** 会 → builtin；不会 → exe。

## 3. 两种形态对比

| | builtin | exe |
|---|---|---|
| 代码位置 | `kf-engine/src/*.rs`，编译进引擎 | `<部署树>/data/plugins/<id>/bin/*.exe` |
| 清单 `entry.kind` | `"builtin"` | `"exe"` |
| 清单 `entry.func` | 必填，入口函数名 | 不用 |
| 清单 `entry.file` | 占位值 `"builtin"`（生成端要求非空） | `bin/<name>.exe` |
| 清单 `runtime` / `protocol` | 不用 | `"rust"` / `1` |
| 崩溃隔离 | 无 | Job Object + `KILL_ON_JOB_CLOSE` |
| 单次调用延迟 | 微秒级 | 毫秒级（IPC） |
| 适合 | 官方随包插件、查询 provider | 第三方插件、长任务 |
| 调试方式 | `cargo test` 直接测 | 手工喂 JSON-RPC 给 stdin |

## 4. 引擎内的分层

```
kf-engine/src/
├── pluginhost.rs      插件加载与调度（EnginePluginHost）
├── builtinquery.rs    8 个内置查询 provider（前缀路由）
├── clippolicy.rs      ~~剪贴板策略~~（已随剪贴板历史一并移除）
├── calculator.rs      表达式求值（纯函数，可单测）
├── translateplugin.rs 划词翻译动作
├── resultrow.rs        搜索结果行与动作模型（ResultRow / RowAction / RowOrigin）
├── pluginpanel.rs     面板窗口（中立节点树）
├── pluginai.rs        HostApi 实现（插件 → 宿主能力）
└── pluginwatch.rs     插件目录变更监听（2 秒节流热重载）
```

**关键设计**：`builtinquery` 只做「前缀 → provider」的路由，每个 provider 是返回 `Vec<ResultRow>` 的纯函数，不共享状态。新增 provider 只需在 `try_query` 的 `match` 里加一条。

## 5. 内置 provider 一览

`has_provider()` 认这 8 个 id（见 `builtinquery.rs`）。`file_search` / `quick_switch` / `translate` 走别的入口，不在其中。

```
try_query(text)
├── "s"     → winsettings_query    系统设置搜索
├── ">"     → syscmd_query         系统命令
├── "u"     → unitconv_query       单位换算
├── "="     → calculator_query     表达式求值
├── "g"     → websearch_query      网页搜索
├── "kill"  → killproc_query       结束进程
├── "b"     → bookmarks_query      浏览器书签
└── "a"     → appsearch_query      应用搜索（开始菜单 MVP）
```

命中后 `try_query` 返回这批 `ResultRow`（行内自带 `action` 与 `RowOrigin::Provider`），`esearchcmd::SearchState` 用它替换当前结果表，随后由统一推送路径编码 KFR3 并经 `OP_RESULTS` 发给命令框；未命中则走本地文件索引查询。结果表、选中项、轮次与待推送标志都由 `SearchState` 独占，provider 不写全局队列。

## 6. 插件生命周期

### builtin

```
扫描 plugins 目录 → 读 plugin.json → 按 entry.func 匹配
  → 命中则返回动作表（可能为空）
  → 空动作 = 只占位（查询型 provider 的候选由 try_query 产出）
```

未知的 `entry.func` **不是崩溃**，是隔离的失败：返回 `Err("未知插件入口: ...")`，其他插件照常加载。

### exe

```
CreateJobObjectW(KILL_ON_JOB_CLOSE)
  → CreateProcessW(CREATE_NO_WINDOW)
  → AssignProcessToJobObject
  → plugin.hello 握手（校验 protocol 版本）
  → plugin.init（返回动作 id 列表）
  → 就绪
```

## 7. 已知限制（如实记录）

| 限制 | 影响 | 状态 |
|---|---|---|
| `appsearch` 只扫开始菜单 | `Program Files` 下的裸 exe 搜不到 | 有意的 MVP 收窄 |
| 无受限令牌 / AppContainer | exe 插件以当前用户权限运行 | **未实现**（宿主注释明确写着 P1/P2 补齐） |
| 无重启预算 / 退避 | 崩溃后不自动重启 | **未实现** |
| 无崩溃转储 / 心跳 | 卡死只能靠超时 kill | **未实现** |
| 剪贴板历史 | 已整体移除 | 2026-12-12 |

这些不是「以后再说」，是**当前代码的真实边界**。写在这里是为了让下一个人不要以为已经具备。

## 8. 相关文档

- 协议细节 → `PLUGIN-PROTOCOL.md`
- 安全模型 → `PLUGIN-SECURITY.md`
- 从 Lua 迁移 → `PLUGIN-MIGRATION.md`
