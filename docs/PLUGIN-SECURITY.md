# 插件安全模型

> 版本：1.1 · 2026-12-21
> 状态：**部分实现**（下面逐项标注）
> 对应代码：`kf-plugin-host/src/lib.rs`、`kf-engine/src/pluginai.rs`、`kf-core/src/apibridge.rs`、
> `kf-engine/src/pluginhost.rs`、`config-ui-reactor/src/server/mod.rs`

## 1. 威胁模型

假设插件是**不可信代码**。它可能：

- 崩溃 / panic
- 死循环 / 长时间阻塞
- 试图越权读取用户数据
- 试图把数据发到外网

**不假设**它能绕过 Windows 用户级隔离（即它不是一个提权漏洞利用程序）。防御目标是「恶意或写坏的普通插件」，不是「本机提权」。

## 2. 已实现的防线

### 2.1 进程隔离（exe 插件）

每个 exe 插件跑在**独立进程**里，由 Windows Job Object 管理：

```rust
CreateJobObjectW(None, None)
info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
CreateProcessW(... CREATE_NO_WINDOW /* 0x08000000 */)
AssignProcessToJobObject(job, process)
```

**`KILL_ON_JOB_CLOSE` 的意义**：引擎进程无论怎么退出（正常关闭、崩溃、被任务管理器结束），Job 句柄关闭时系统会**连带杀掉所有子进程**。不会留下孤儿插件进程。

`CREATE_NO_WINDOW` 保证插件不弹控制台窗口。

### 2.2 超时 kill

每次 RPC 有超时上限（默认 **5 秒**，写死在 `kf-plugin-host/src/lib.rs`）。超时即 `child.kill()`，不让一个卡死的插件拖住主循环。

> ⚠️ 清单里的 `timeoutMs` 字段目前**没有被读取**——引擎侧 `pluginhost.rs` 没有把它传给 `PluginSpec.timeout`。想调整超时只能改代码。

### 2.3 权限门控

清单的 `permissions` 决定插件能调哪些能力：

| 权限 | 解锁 | 敏感度 |
|---|---|---|
| `selection` | 读取选中内容 | 中 |
| `clipboard` | 写剪贴板 | 中 |
| `window` | 窗口操作 | 中 |
| `run` | 运行程序 + 发送按键 | **高** |
| `settings` | 读写自己的配置 | 低 |
| `events` | 订阅事件总线 | 低 |
| `paths` | 只读白名单文件 | **高** |
| `network` | 对外网络请求 | **最高** |

`selection` 与 `paths` **刻意分开**：两者都读用户数据，但敏感度差一个量级。共用门控会让「我要读选中的文字」顺手拿到「我要读你的浏览记录」。

`network` 是唯一能让数据**离开本机**的权限，所以单独成项、从零授予。而且光有它还不够——插件还必须在清单里列 `httpHosts`，运行时只允许访问那些 host。

**未知权限名会让整包注册被拒**，不是忽略。这样拼错一个权限名不会变成「静默少个权限」。

### 2.4 本地 HTTP 服务鉴权与请求防护（2026-12-21 已补齐）

`settings.exe --headless`（`config-ui-reactor/src/server/mod.rs`）stdout 第 1 行通告
`KEYFLUX_PORT=<port>`、第 2 行通告 `KEYFLUX_TOKEN=<64 位小写十六进制随机 token>`：

- 除 `GET /health` 外所有端点要求 `Authorization: Bearer <token>`，缺失或不匹配返回 401；
- `Host` 只允许 `127.0.0.1:<port>` / `localhost:<port>`；存在 `Origin` 时只允许
  `http://127.0.0.1:<port>` / `http://localhost:<port>`，否则返回 403；
- 请求体上限：普通端点 8 MiB，`POST /api/plugins/import` 65 MiB，超限返回 413；
- 插件导入端点 `/api/plugins/import` 同样受上述鉴权、Host/Origin 与限体保护。

这防的是本机其他进程/网页跨站借道调用设置后端；**不**改变 §3 所列插件进程自身仍未沙箱化的现状。

### 2.5 exe 插件入口路径校验（2026-12-21 已补齐）

`kf-engine/src/pluginhost.rs` 在拉起 exe 插件前校验 `entry.file`：

- 必须是相对路径，拒绝盘符、`..`、冒号（如 NTFS 备用数据流）与空值；
- 必须带 `.exe` 后缀；
- 确认最终路径落在 `<config>/plugins/<id>/` 插件目录内；
- 校验失败不拉起进程，入口直接返回错误。

这堵的是恶意 `plugin.json` 借 `entry.file` 逃逸插件目录执行任意程序；插件进程拉起后的权限边界仍按 §2.3 / §3 现状执行。

## 3. 未实现的部分（如实记录）

| 项 | 现状 | 后果 |
|---|---|---|
| **受限令牌（Medium integrity）** | 未实现 | exe 插件以当前用户完整权限运行，能读写用户所有文件 |
| **AppContainer 沙箱** | 未实现 | 插件无网络/文件系统边界 |
| **重启预算 / 退避** | 未实现 | 崩溃后不自动重启，用户需手动重启引擎 |
| **崩溃转储** | 未实现 | 插件崩溃只能看到退出码 |
| **心跳检测** | 未实现 | 卡死只能等超时 |
| ~~`host.fs.*` / `host.ui.panel.show` 无权限校验~~ | **已修复（2026-12-12）** | 见 §3.1 |

`kf-plugin-host/src/lib.rs` 第 4 行的注释原文：

> `//! Windows Job Object、受限令牌、AppContainer、超时 kill 在 P1/P2 补齐。`

前两项（Job Object、超时 kill）已落地，后两项没有。**不要把这份文档读成「已经沙箱化」。**

### 3.1 权限校验（2026-12-12 已补齐）

`pluginai.rs` 里现在有六处调用 `Self::require`：

| 方法 | 需要的权限 |
|---|---|
| `host.run.program` | `run` |
| `host.clipboard.write` | `clipboard` |
| `host.config.get` | `settings` |
| `host.fs.read_text` | `settings` |
| `host.fs.write_text` | `settings` |
| `host.ui.panel.show` | `window` |

**两个方法有意不设门控**：`host.log` 与 `host.now`。

理由：它们不泄露用户数据、不产生可见副作用。加门控会让「零权限插件」连自己的日志都写不了——`hello_rust` 的清单 `permissions` 就是空数组，它需要 `ctx.log` 做初始化输出。为了打一行日志去申请 `run` 权限是荒谬的。

这个取舍有测试守着：`zero_permission_plugin_can_still_log`（必须成功）与 `zero_permission_plugin_cannot_write_data_file`（必须被拒）成对存在。

## 4. builtin 插件没有隔离

builtin 是**编译进引擎的 Rust 代码**，与主程序同进程。它 panic 会拖垮整个引擎。

这是有意的取舍：热路径不能付 IPC 代价。代价是 builtin 必须由我们自己写、必须充分测试——所以每个 builtin provider 都有单元测试（`builtinquery.rs` 15 条，`calculator.rs` 5 条）。

**第三方插件永远不该是 builtin。** 清单里 `kind = "builtin"` 只用于随包官方插件。

## 5. 数据边界

| 数据 | 谁能读 | 备注 |
|---|---|---|
| 用户选中文本 | `selection` 权限 | 划词取词时临时读取 |
| 剪贴板 | `clipboard` 权限（写） | 历史功能已移除，只剩写入 |
| 浏览器书签 | `paths` 权限 | 白名单路径 |
| 插件自己的配置 | `settings` 权限 | `plugin-settings.json` 的 `<id>:<key>` |
| 插件自己的数据文件 | 无门槛（但限定目录） | `<config>/plugins/<id>/data/` |

## 6. 用户可控的开关

- 删除插件目录 = 卸载（`PluginWatch` 2 秒内热重载）
- `options.plugins.removed` = 墓碑，重新同步不会把删掉的随包插件带回来
- 清单权限逐项声明，没有「一键全给」

## 7. 上线前必须补的（按优先级）

1. ~~给 `host.fs.*` / `host.ui.panel.show` 补权限校验~~ —— **已完成**
2. **受限令牌**——把 exe 插件降到 Medium integrity
3. **重启预算**——崩溃循环不能无限重启，也不能一次崩溃就永久失效
   （2026-12-12 已修「死进程不被识别」的缺陷，但**没有**重启频率限制）
4. AppContainer（可选，代价大）
