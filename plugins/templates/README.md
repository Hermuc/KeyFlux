# KeyFlux 插件模板

## 两种插件形态

| | 内置插件（builtin） | 外部插件（exe） |
|---|---|---|
| 位置 | 编译进引擎（`kf-engine/src/builtinquery.rs` 等） | `<部署树>/data/plugins/<id>/` + `plugin.json` + `bin/*.exe` |
| 清单 | `plugin.json`（`entry.kind = "builtin"` + `func`） | `plugin.json`（`entry.kind = "exe"`、`runtime = "rust"`、`protocol = 1`） |
| 崩溃隔离 | 无（与引擎同进程） | 有（独立进程 + Job Object） |
| 适合 | 随包官方插件、热路径（每次按键都会跑） | 第三方插件、需要独立生命周期与故障隔离 |

**Lua 运行时已于 2026-12-12 移除**：`kind = "lua"` 的清单会被拒绝注册。

## 快速开始（外部 Rust 插件）

1. 复制 `rust-plugin/` 到 `data/plugins/<你的插件id>/`。
2. 改 `plugin.json` 的 `id` / `name` / `provides.actions`。
3. `cargo build --release`，把产物放到该目录的 `bin/` 下，路径写进 `entry.file`。
4. 重启引擎；日志里出现插件加载记录后，用 `plugin:<id>:<action>` 绑定热键。

协议细节见 `docs/PLUGIN-PROTOCOL.md`，SDK 用法见 `rust-plugin/README.md`。
