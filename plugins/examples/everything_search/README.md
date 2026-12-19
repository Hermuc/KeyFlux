# everything_search —— Everything 搜索插件

在命令框里按前置触发键（默认空格）用本机 Everything 搜索当前选中的文字；结果显示在**命令框本体向下延伸**的结果列表里（同一个圆角白框，`↑`/`↓` 选择、鼠标点选/悬停、回车打开/定位）。Everything 未运行时按配置路径以 `-startup` **静默拉起**（后台托盘，不弹主窗口、不抢焦点）。

> 历史说明：本插件最初为 AHK 时代实现，旧 AHK 源码与探针已随 AHK 引擎退役删除；现行实现全部在 Rust crate 内。

## 目录

- `plugin.json`：插件清单与三个设置项声明（`entry.kind = builtin`，`func = EverythingSearchMain`；`bundled: true`）
- `icon.svg`：插件图标
- `bin/es.exe`：Everything 官方 CLI（x64，已入库并随插件分发；升级时覆盖即可）
- `README.md`：本文档

## 实现位置

| 模块 | 职责 |
|---|---|
| `kf-core/src/esearch.rs` | 编排：Everything 路径探测/静默拉起、`es.exe` 定位与查询、排序参数、查询归一化 |
| `kf-core/src/esession.rs` | 搜索会话状态机（触发键 / 选中文字种子 / 查询更新；`MAX_RESULTS = 1000`） |
| `kf-engine/src/esearchcmd.rs` | 引擎查询入口：`box-ipc`（0x40C 查询桥）优先 → `es.exe` 回落 → `everything.exe -search` 降级 |
| `kf-engine/src/searchbridge.rs` | 0x40C 查询桥编码与共享内存镜像读取 |
| `kf-engine/src/pluginhost.rs` | 内置入口 `EverythingSearchMain`；读取 `plugin-settings.json` 与插件路径 |
| `command-input/src/search/` | 命令框内嵌 Everything 管道客户端（0x40C 桥执行端） |
| `command-input/src/results.rs` + `kf-core/src/resultpayload.rs` | 结果列表面板模型与 0x406 载荷编解码（跨进程逐字节契约） |

## 设置

存 `data/plugin-settings.json`（键空间 `"<pluginId>:<key>"`），由设置面板经后端 `PUT /api/plugins/:id/settings` 写入；引擎启动时读取（`kf-engine/src/pluginhost.rs`）。

| key | 类型 | 默认 | 说明 |
|---|---|---|---|
| `triggerKey` | char | `" "` | 前置触发键，单个可打印字符；只在命令框会话的第一个字符生效 |
| `everythingPath` | file | 空 | `everything.exe` 完整路径；未运行时用 `-startup` 静默拉起（探测含标准安装目录与 Scoop `current`） |
| `esPath` | file | 空 | `es.exe` 路径；留空时按顺序探测：`everything.exe` 同目录 → 从该路径向上最多 4 层找 `data/plugins/everything_search/bin/es.exe` 或 `plugins/everything_search/bin/es.exe` → `PATH` |

## 结果协议（命令框 0x406–0x40B）

| 消息 | 方向 | 含义 |
|---|---|---|
| `0x406` WM_COPYDATA | 引擎 → 命令框 | 推送结果列表（`KFR3`/`KFR2` 魔数，载荷由 `kf-core/src/resultpayload.rs` 与 `command-input/src/results.rs` 锁定） |
| `0x407` | 引擎 → 命令框 | 高亮下标（`-1` = 无高亮） |
| `0x408` | 引擎 → 命令框 | 收起列表 |
| `0x409` | 命令框 → 引擎 | 鼠标点选/悬停回推（1 基行号 + 类型） |
| `0x40A` / `0x40B` | 引擎 → 命令框 | 显示 / 隐藏搜索徽标（放大镜字形编号 1） |

- 结果条数上限 1000（`kf-core/src/esession.rs::MAX_RESULTS`）；载荷超过 4 MiB 会被拒收（`MAX_PAYLOAD_BYTES`）。
- 可见行数最多 12 行（`command-input/src/config.rs::LIST_MAX_ROWS`，按屏幕高度收敛）；超出部分靠 `↑`/`↓` 或滚轮移动高亮自动滚动跟随。
- 查询归一化（`kf-core/src/esearch.rs::normalize_query`）：空白折叠、双引号替换为空格、`-` 开头时前置 `--`。

## 通道优先级

1. `box-ipc`：0x40C 查询桥，命令框进程内嵌 Everything 管道客户端，约 12ms（首选）
2. `es-cli`：spawn `es.exe`（约 130ms 进程启动成本）；按 `Everything.ini` 的排序设置查询，与 Everything 主界面同序
3. `gui-launch`：`everything.exe -search` 打开 Everything 界面（结果不在命令框下拉列表里）

Everything 的路径探测与静默拉起见 `kf-core/src/esearch.rs`：`launch_everything` 只用 `-startup` 拉起后台托盘，已运行时不会重启；当前 Rust 实现没有旧 AHK 的「启动后隐藏可见主窗口」兜底（若 Everything 忽略 `-startup` 弹窗，需后续补上）。

## 部署与依赖

- 插件随软件分发：`make sync-plugins` 按 `bundled: true` 把 `plugins/examples/` 同步到 `<OutDir>/data/plugins/`；`plugins/examples/<id>` 是唯一手改点，改后运行 `make sync-plugin-mirror` 同步到发布源 `data/plugins/<id>`，并用 `make check-plugins-mirror` 校验。
- `bin/es.exe` 已随插件入库（`plugins/examples/...` 与发布源 `data/plugins/...`），构建分发后开箱即用 ES 回落通道；如需升级，从官方下载页 <https://www.voidtools.com/downloads/>（"Download Everything Command-line Interface"）取新版覆盖后再同步镜像。
- 关闭插件：设置面板插件卡开关（写入 `config.options.plugins.disabled`，经 `PUT /config` 保存并重启引擎），或删除 `data/plugins/everything_search/` 后重启引擎；卸载不会清 `plugin-settings.json`。
