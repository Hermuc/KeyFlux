# 插件协议 v1

> 版本：1.0 · 2026-12-12
> 对应代码：`kf-plugin-protocol/src/lib.rs`（`PROTOCOL_VERSION = 1`）
> 状态：**现行**

## 1. 传输层

**stdio，行分隔 JSON（LDJSON）。** 一行一个 JSON 对象，UTF-8，以 `\n` 结尾。

| 参数 | 值 | 位置 |
|---|---|---|
| 单帧上限 | **4 MiB**（含换行） | `MAX_FRAME_BYTES` |
| 编码 | UTF-8 | — |
| 分隔 | `\n` | — |

超过 4 MiB 必须分页或用句柄，**不要塞进一行**——宿主会拒绝。

## 2. 消息格式

标准 JSON-RPC 2.0 子集。

### 请求

```json
{"jsonrpc":"2.0","id":"1","method":"plugin.hello","params":{}}
```

### 成功响应

```json
{"jsonrpc":"2.0","id":"1","result":{...}}
```

### 错误响应

```json
{"jsonrpc":"2.0","id":"1","error":{"code":-32001,"message":"permission denied"}}
```

`result` 与 `error` 互斥，空的那个字段直接省略（不输出 `null`）。

## 3. 错误码

| 码 | 常量 | 含义 |
|---|---|---|
| `-32001` | `PERMISSION_DENIED` | 权限不足 |
| `-32002` | `TIMEOUT` | 超时 |
| `-32003` | `CANCELLED` | 已取消 |
| `-32004` | `UNAVAILABLE` | 能力不可用 |
| `-32602` | （标准） | 参数非法 |
| `-32603` | （标准） | 内部错误 |

## 4. 宿主 → 插件的方法

### 4.1 `plugin.hello`

握手，**必须是第一个调用**。宿主据此校验协议版本。

参数：

```json
{"protocol":1,"host":"kf-engine","locale":"zh-CN"}
```

返回：

```json
{"protocol":1,"sdk":"0.1.0","plugin":"my_plugin","actions":["do_something"]}
```

### 4.2 `plugin.init`

初始化，返回动作 id 列表。宿主会与清单的 `provides.actions` **交叉校验**。

参数：

```json
{"pluginId":"my_plugin"}
```

返回：

```json
{"actions":["do_something"]}
```

### 4.3 `plugin.action`

执行一个动作。

参数：

```json
{"action_id":"do_something","item_id":""}
```

返回：`null` 表示成功；抛错表示失败。

### 4.4 `plugin.event`

面板/选择事件回传。

参数：面板事件对象（见 §6）。

## 5. 插件 → 宿主的 `host.*` 能力

| 方法 | 参数 | 返回 | 需权限 |
|---|---|---|---|
| `host.log` | `{"message":"..."}` | `null` | **无**（见 §7 已知问题） |
| `host.now` | `null` | Unix 秒（数字） | **无**（见 §7） |
| `host.run.program` | `{"target":"...","args":"..."}` | `null` | `run` |
| `host.clipboard.write` | `{"text":"..."}` | `true`/`false` | `clipboard` |
| `host.fs.read_text` | `{"name":"state.json"}` | 字符串或 `null` | **无**（见 §7） |
| `host.fs.write_text` | `{"name":"...","text":"..."}` | `true` | **无**（见 §7） |
| `host.config.get` | `{"key":"..."}` | 值或 `null` | `settings` |
| `host.ui.panel.show` | `Panel` 对象 | `null` | **无**（见 §7） |

`host.fs.*` 的 `name` 只能是**插件自己数据目录**内的相对文件名，宿主会做路径校验，不接受 `..` 或绝对路径。

## 6. 面板中立模型

`Panel` 只放中立控件，**不出现插件业务字段**：

```json
{
  "title": "标题",
  "nodes": [
    {"type":"text","text":"一段文字"},
    {"type":"markdown","text":"**粗体**"},
    {"type":"separator"},
    {"type":"buttons","items":[{"id":"ok","label":"确定"}]},
    {"type":"list","items":["第一项","第二项"]}
  ]
}
```

点击事件回传格式：

```json
{"plugin_id":"my_plugin","title":"...","kind":{"type":"button","id":"ok"}}
```

## 7. 已知问题（如实记录）

`host.log` / `host.now` / `host.fs.read_text` / `host.fs.write_text` / `host.ui.panel.show` **目前没有权限校验**（`pluginai.rs` 里只有 `run` / `clipboard` / `config` 三处调了 `Self::require`）。

风险：任何 exe 插件都能写自己的数据目录、开面板、写日志，不需要在清单里声明权限。

这是**当前实现的真实状态**，不是设计意图。修法是在 `pluginai.rs` 给这几个分支补 `Self::require`，并在权限表里新增对应项——但那会改动既有插件的清单，需要单独一轮处理。

## 8. 版本兼容策略

**主程序升级不破坏插件**，靠三条：

1. **`PROTOCOL_VERSION` 只在删除字段或改语义时才升**。新增可选字段**不升版本**。
2. 所有新字段在反序列化时带 `#[serde(default)]`，旧插件不提供也能工作。
3. 未知方法返回 `UNAVAILABLE`（`-32004`）而非崩溃——插件可据此降级。

握手时版本不匹配，宿主**拒绝加载**并记录原因，不会静默放行。

## 9. 手工调试

exe 插件可以直接跑，手工喂 JSON-RPC：

```bash
./hello_rust.exe
```

然后逐行输入：

```text
{"jsonrpc":"2.0","id":"1","method":"plugin.hello","params":{"protocol":1}}
{"jsonrpc":"2.0","id":"2","method":"plugin.init","params":{"pluginId":"hello_rust"}}
{"jsonrpc":"2.0","id":"3","method":"plugin.action","params":{"action_id":"hello","item_id":""}}
```

这是**验证插件自身**最快的办法——不经过引擎、不装钩子、不读配置。
