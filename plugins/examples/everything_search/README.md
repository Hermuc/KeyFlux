# everything_search —— 文件搜索插件（本地索引）

在命令框里按前置触发键（默认空格）在本地文件索引中搜索；结果显示在**命令框本体向下延伸**的结果列表里（同一个圆角白框，`↑`/`↓` 选择、鼠标点选/悬停、回车打开/定位）。插件 ID 沿用历史名称 `everything_search` 以兼容既有设置；搜索后端为引擎内置 `kf-index`（NTFS 首扫 + USN 追尾 + 回退扫描），不依赖外部 Everything / es.exe。

> 历史说明：本插件最初为 AHK 时代实现，随后接入 Everything（0x40C 桥、查询管道、es.exe 回落）；2027-01-01 起改为本地索引，Everything 相关通道已删除。

## 目录

- `plugin.json`：插件清单与一个设置项声明（`entry.kind = builtin`，`func = EverythingSearchMain`；`bundled: true`）
- `icon.svg`：插件图标
- `README.md`：本文档

## 实现位置

| 模块 | 职责 |
|---|---|
| `kf-index/` | 文件索引：快照、NTFS 首扫（`ntfs`）、USN 追尾（`usn-journal-rs`）、walkdir/notify 回退、查询解析与排序 |
| `kf-engine/src/fileindex.rs` | 引擎启动时初始化 `kf_index::FileIndex`（快照目录 `<config 目录>/file-index`），退出时写快照 |
| `kf-engine/src/esearchcmd.rs` | 搜索会话：触发键、去抖、后台查询 `kf-index`、结果推送给命令框、打开动作 |
| `kf-engine/src/pluginhost.rs` | 内置入口 `EverythingSearchMain`；读取 `plugin-settings.json` 的 `triggerKey` |
| `kf-core/src/esession.rs` | 搜索会话状态机（触发键 / 查询更新 / 打开去抖；`MAX_RESULTS = 1000`） |
| `command-input/src/search/highlight.rs` | 命令框渲染期的匹配高亮（纯函数） |
| `command-input/src/results.rs` + `kf-core/src/resultpayload.rs` | 结果列表面板模型与 KFR3 载荷编解码（跨进程逐字节契约） |

## 设置

存 `data/plugin-settings.json`（键空间 `"<pluginId>:<key>"`），由设置面板经后端 `PUT /api/plugins/:id/settings` 写入；引擎启动时读取（`kf-engine/src/pluginhost.rs`）。

| key | 类型 | 默认 | 说明 |
|---|---|---|---|
| `triggerKey` | char | `" "` | 前置触发键，单个可打印字符；只在命令框会话的第一个字符生效 |

## 查询语义

- 空白分词，所有词 AND；忽略大小写、标点与空白（`myfile` 命中 `my-file.txt`、`my file.txt`）。
- 默认同时匹配文件名与完整路径；`!word` 为负词；`ext:rs,toml` 过滤扩展名；其余 Everything 语法（`size:`、`dm:` 等）按字面量处理（不匹配）。
- 结果按 `kf-index` 的 `ranking` 打分排序（exact / prefix / substr / 深度 / 长度 / 目录 / 噪声目录重罚），上限 1000，同分保持扫描顺序。
- 索引首扫未完成时结果为空并提示「正在建立文件索引」；走 walkdir 回退（非管理员 / 非 NTFS）时状态为降级并在无命中时提示原因。

## 结果协议（命令框命名管道）

| 通道 / 操作 | 方向 | 含义 |
|---|---|---|
| 控制管道 `OP_RESULTS` | 引擎 → 命令框 | 推送结果列表（`KFR3` 载荷由 `kf-core/src/resultpayload.rs` 与 `command-input/src/results.rs` 锁定） |
| 控制管道 `OP_SELECT` | 引擎 → 命令框 | 高亮下标（`-1` = 无高亮） |
| 控制管道 `OP_CLEAR_RESULTS` | 引擎 → 命令框 | 收起列表 |
| 通知管道 `[row u32][kind i32]` | 命令框 → 引擎 | 鼠标点选/悬停回推（1 基行号 + 类型） |
| 控制管道 `OP_BADGE_SHOW` / `OP_BADGE_HIDE` | 引擎 → 命令框 | 显示 / 隐藏搜索徽标（放大镜字形编号 1） |

> 2027-01-01 起原查询管道 `\\.\pipe\KeyFlux-CommandInput-Query-v1`（KFC1 → 共享内存 KFM1 镜像）随本地索引接入删除；旧窗口消息族 `0x406–0x40B` 更早退役。契约记录见 `docs/CONTRACTS.md` §3.11.2。

- 结果条数上限 1000（`kf-core/src/esession.rs::MAX_RESULTS`）；载荷超过 4 MiB 会被拒收（`MAX_PAYLOAD_BYTES`）。
- 可见行数最多 12 行（`command-input/src/config.rs::LIST_MAX_ROWS`，按屏幕高度收敛）；超出部分靠 `↑`/`↓` 或滚轮移动高亮自动滚动跟随。

## 部署与依赖

- 插件随软件分发：`make sync-plugins` 按 `bundled: true` 把 `plugins/examples/` 同步到 `<OutDir>/data/plugins/`；`plugins/examples/<id>` 是唯一手改点，改后运行 `make sync-plugin-mirror` 同步到发布源 `data/plugins/<id>`，并用 `make check-plugins-mirror` 校验。
- 不再携带 `bin/es.exe`；不依赖本机安装 Everything。
- 关闭插件：设置面板插件卡开关（写入 `config.options.plugins.disabled`，经 `PUT /config` 保存并重启引擎），或删除 `data/plugins/everything_search/` 后重启引擎；卸载不会清 `plugin-settings.json`。
