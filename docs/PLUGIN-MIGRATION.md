# 从 Lua 迁移到 Rust

> 版本：1.0 · 2026-12-12
> 状态：**迁移已完成**（本仓库 11 个随包插件全部迁移完毕；另有 `hello_rust` 作为非 bundled 的 exe 示例保留）
> 适用：想把自己写的 Lua 插件改成 Rust 的人；或想了解「为什么删掉 Lua」的人

## 1. 一句话结论

Lua 运行时已从引擎删除（`mlua` 依赖移除、`luahost.rs` 删除）。`kind = "lua"` 的清单仍能解析，但**注册会被明确拒绝**：

```
Register rejected: Lua 运行时已移除，请改用 kind=builtin 或 kind=exe
```

不会静默失败——静默放行会让用户以为插件加载成功了，实际永远不执行。

## 2. 为什么删掉 Lua

三条原因，按重要性排序：

### 2.1 它没有解决真正的问题

选 Lua 的初衷是「让插件作者容易写、不用编译」。但实测下来：

- Lua 沙箱里**没有 JSON 库**，解析 OpenAI 响应要手写 `extract_content`，还得处理 UTF-16 代理对（`\uD83D\uDE00` 会让 `utf8.char` 直接抛错）
- 没有 `load`/`loadstring`，插件无法自测
- 没有独立的 lua 解释器可用，**求值对不对只能由宿主跑真实沙箱来验**
- 语法错误要到运行时才炸，插件作者的反馈环极慢

结果是：**插件作者写 Lua 比写 Rust 更痛苦**，而且痛苦的方式是「静默出错」。

### 2.2 它把热路径拖进了 IPC 与解释器

查询型插件每次按键都要被调用。走 Lua 意味着：Rust → mlua → Lua 函数 → 回到 Rust。这条路径上每一层都可能失败，且失败方式是「返回 nil」——用户看到候选列表空白，日志里只有一句「查询失败」。

### 2.3 它是第三种形态，而两种就够

builtin（热路径）+ exe（其余）覆盖了所有场景。Lua 的存在让「这个插件为什么没加载」多出一整类原因。

## 3. 迁移对照表

| Lua 写法 | Rust 对应 |
|---|---|
| `kf.action("x", fn)` | 清单 `provides.actions` + `Plugin::action()`（exe）或 `PendingAction`（builtin） |
| `kf.suggest.on_query(fn)` | **改为 builtin provider**（见 §4） |
| `kf.suggest.show(rows)` | `Context` 无此能力；builtin 返回 `Vec<ResultRow>`（行内带 `action`） |
| `kf.ui.panel{...}` | `Context::show_panel(title, nodes)` |
| `kf.ui.translate(...)` | 用 `translatewin`（内置，见 `translateplugin.rs`） |
| `kf.config.get(k)` | `Context::config_get(k)` |
| `kf.log(msg)` | `Context::log(msg)` |
| `kf.now()` | `Context::now()` |
| `kf.run(target)` | `Context::run_program(target, args)` |
| `kf.clipboard.write(t)` | `Context::clipboard_write(t)` |
| `kf.fs.read_text/write_text` | `Context::fs_read_text/fs_write_text` |
| `kf.selection.take_action_text()` | **无对应**（exe 插件拿不到选中文本，见 §5） |
| `kf.http.request_async` | **无对应**（exe 插件用 `ureq` 自己发，需 `network` 权限 + `httpHosts`） |

## 4. 查询型插件必须改成 builtin

这是迁移里最容易走错的一步。

**不要**把 `on_query` 插件改成 exe——每次按键一次 IPC 往返会拖垮主循环。

正确做法是写成 builtin provider：

```rust
// kf-engine/src/builtinquery.rs
pub fn try_query(text: &str) -> Option<Vec<ResultRow>> {
    let known = vec!["s".into(), "u".into(), /* ... */];
    match query::parse(text, &known).prefix.as_deref() {
        Some("u") => Some(unitconv_query(parsed.text.trim())),
        // ...
        _ => None,
    }
}

fn myplugin_query(q: &str) -> Vec<ResultRow> {
    // 计算候选；每一行自带 action，提示行用 ResultRow::hint
    rows
}
```

验收标准：`has_provider("my_plugin")` 返回 `true`——这是 `every_real_plugin_loads_and_registers` 测试用来证明插件「不是静默什么都不做」的契约。

## 5. exe 插件拿不到选中文本

**这是有意的边界**：选中文本只在划词动作的瞬间有效，跨进程传它意味着「任何插件都能读你选中的东西」。

需要读选中内容的场景，应该做成 **builtin**（同进程，直接调 `selection_capture::take_action_text()`）。

## 6. 分步迁移清单

1. **判断形态**：它会被每次按键调用吗？会 → builtin；不会 → exe。
2. **写 Rust 实现**：exe 用 `kf-plugin-sdk`，builtin 直接写进 `kf-engine`。
3. **改清单**：
   ```json
   // builtin
   {"entry": {"kind": "builtin", "file": "builtin", "func": "MyPluginMain"}}
   // exe
   {"entry": {"kind": "exe", "file": "bin/my_plugin.exe"},
    "runtime": "rust", "protocol": 1}
   ```
4. **注册入口**：builtin 在 `pluginhost.rs` 的 `EntryKind::Builtin` match 里加分支；exe 不用改引擎。
5. **补测试**：builtin 必须有单元测试（参考 `calculator.rs` 的纯函数风格，它有 3 条）；exe 用 `external_e2e_tests`。
6. **同步镜像**：`make sync-plugin-mirror`（`plugins/examples` → `data/plugins`）。
7. **删 Lua 文件**：确认 `plugin.json` 的 `kind` 改完后，删掉 `main.lua`。

## 7. 本仓库的迁移记录

迁移时覆盖 12 个随包（`bundled: true`）插件（`clip_policy` 随后与剪贴板历史一并删除，现行随包插件为 11 个），全部从 Lua 迁到 builtin：

| 插件 | 前缀 / 入口 | 迁移结果 |
|---|---|---|
| winsettings | `s` | builtin provider |
| syscmd | `>` | builtin provider |
| unitconv | `u` | builtin provider |
| calculator | `=` | builtin provider + `calculator.rs` |
| websearch | `g` | builtin provider |
| killproc | `kill` | builtin provider |
| bookmarks | `b` | builtin provider |
| appsearch | `a` | builtin provider（MVP 收窄） |
| file_search | 引擎内置通道 | builtin 占位 |
| quick_switch | 引擎内置 | builtin |
| translate | 动作 | `translateplugin.rs` |
| clip_policy | — | **随剪贴板历史一并删除** |

删除的 Lua 资产：42 个 `.lua` 文件、`tools/lua-stubs`、`luahost.rs`（6016 行）、`mlua` 依赖。

## 8. 迁移中踩过的坑

| 坑 | 教训 |
|---|---|
| `unitconv` 丢了 `10km mi` 紧贴写法 | 迁移要逐条对照旧测试用例，不能只看主干路径 |
| `appsearch` 用开始菜单 MVP 替代外置搜索 IPC | 行为收窄必须**明确写进文档**，不能当成「等价迁移」 |
| `file_search` 切 builtin 后不注册动作 | 真实插件测试误判为「空插件」——需要 `has_provider` 或特殊放行 |
| 面板测试仍断言 `kind == "lua"` | 迁移后要同步更新断言，否则 CI 红 |
| `data/plugins` 镜像没同步 | `kf-core/tests/real_plugins.rs` 读的是镜像，不是源 |
