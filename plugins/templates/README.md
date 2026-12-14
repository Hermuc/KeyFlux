# KeyFlux 插件模板

## 两种插件形态

| | 内置插件（builtin） | 外部插件（exe） |
|---|---|---|
| 位置 | 编译进引擎（`kf-engine/src/builtinquery.rs` 等） | `<部署树>/data/plugins/<id>/` + `plugin.json` + `bin/*.exe` |
| 清单 | `plugin.json`（`entry.kind = "builtin"` + `func`） | `plugin.json`（`entry.kind = "exe"`、`runtime = "rust"`、`protocol = 1`） |
| 崩溃隔离 | 无（与引擎同进程） | 有（独立进程 + Job Object） |
| 适合 | 随包官方插件、热路径（每次按键都会跑） | 第三方插件、需要独立生命周期与故障隔离 |

**Lua 运行时已于 2026-12-12 移除**：`kind = "lua"` 的清单会被拒绝注册。

## 图标（两种形态通用）

清单里写 `"icon": "icon.svg"` 即可让设置面板的插件卡显示图标：

* 路径是**插件目录内的相对路径**（如 `icon.svg`、`assets/logo.png`）；
  绝对路径、盘符、`..` 一律被拒。
* 支持 `svg / png / jpg / jpeg / bmp / gif / ico / webp`；建议 24×24 画布的单色线性 SVG，
  由面板缩放到 32×32 显示。
* **未声明、文件缺失、文件损坏、格式不支持**都只让这张卡退回「首字母占位图」，
  不会影响插件加载，也不会报错 —— 图标是纯展示字段。
* 引擎**不消费**该字段（`kf-core::pluginload` 解析但不读），唯一消费方是设置面板。

**深色主题变体**：可选加 `"iconDark": "icon-dark.svg"`。两者**互补回落**——
深色主题优先 `iconDark`、缺失回落 `icon`；浅色主题优先 `icon`、缺失回落 `iconDark`。
只声明一份也能正常显示。面板当前强制浅色主题，所以 `iconDark` 暂时不会生效，
提前声明不会有害（将来接入深色主题时自动用上）。

## 快速开始（外部 Rust 插件）

1. 复制 `rust-plugin/` 到 `data/plugins/<你的插件id>/`。
2. 改 `plugin.json` 的 `id` / `name` / `provides.actions`；想显示图标就加 `"icon": "icon.svg"`
   并把自己的图标放进插件目录。
3. `cargo build --release`，把产物放到该目录的 `bin/` 下，路径写进 `entry.file`。
4. 重启引擎；日志里出现插件加载记录后，用 `plugin:<id>:<action>` 绑定热键。

协议细节见 `docs/PLUGIN-PROTOCOL.md`，SDK 用法见 `rust-plugin/README.md`。
