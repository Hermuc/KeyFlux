# 2027-01-01 文件搜索后端：脱离 Everything（usn-journal-rs MFT 枚举 + USN 追尾）

> 决策记录，状态：**已实施（P1–P3 落地，2027-01-01）**。
> 依据：2027-01-01 源码核对（HEAD `c4312f3` + 工作区 52 个未提交改动只读）与公开资料检索。

## 0. 结论与已确认决策

用自建 crate `kf-index` 替换 Everything：引擎进程内完成全盘文件索引与查询，命令框只负责渲染。
依赖组合定为 **`ntfs`（首扫）+ `usn-journal-rs`（USN 追尾与路径解析）**，其余按提案默认：

| # | 决策 | 取值 |
|---|---|---|
| 1 | 路线 | C：自建 `kf-index`，嵌入 kf-engine；不引入外部搜索进程、不保留双后端开关 |
| 2 | 数据源 | `ntfs 0.4.0` 读 NTFS 目录索引建首份快照；`usn-journal-rs 0.5.1` 追 USN 增量；`walkdir`+`notify` 作为非 NTFS/非管理员回退 |
| 3 | unsafe 口径 | 自有 crate 维持 `unsafe_code = "forbid"`、`make unsafe-audit` TOTAL=0；`ntfs`/`usn-journal-rs` 内部打开 `\\.\C:` 与调 Win32 属依赖内部 unsafe，按 AGENTS §5「安全 crate（unsafe 仅隔离在依赖内部）」放行 |
| 4 | 查询语义 | 空白分词 AND；**忽略大小写、标点与空白**（`myfile` 命中 `my-file.txt` / `my file.txt`）；默认匹配名称+完整路径；支持 `ext:` 与 `!` 负词；其余 Everything 语法（`size:`/`dm:`/`regex:` 等）按普通字面量处理 |
| 5 | run_count | 第一阶段不再提供 Everything 的全局打开次数，按 0 退化（`ranking` 已定义 run_count 全 0 的退化口径）；不自造「KeyFlux 打开次数」数据源 |
| 6 | 排序 | 不再读取 Everything.ini；结果统一按现有 `ranking` 打分（exact / prefix / substr / 深度 / 长度 / 目录 / 噪声），上限仍为 `MAX_RESULTS = 1000` |
| 7 | 打开动作 | 沿用现有 `esearchopen` 策略（回车 Reveal、单击 Open），与后端无关 |

非目标：文件内容全文搜索（Tantivy 类）；ReFS 的 MFT 级索引；Everything 全量查询语法兼容；插件生态 API 兼容。

回滚：本轮以单个特性系列分 3 个阶段提交，每阶段可独立 revert；P3 落地后按 P3→P2→P1 顺序回退即可恢复 Everything 全路径。

## 1. 现状证据（2027-01-01）

| 层 | 现状 | 位置 |
|---|---|---|
| 协议 | 命令框只剩三条命名管道：Control（`OP_*`，`OP_RESULTS` 推 KFR3）、Query（KFC1 → 共享内存 `Local\KeyFlux-CommandInput-Search-v1` KFM1）、Notify；窗口消息族 `0x401..0x40C`、`WM_COPYDATA`、`WM_GETTEXT` 已退役 | `command-input/src/win/control.rs:1-27`、`AGENTS.md §3` |
| 查询链 | 引擎 `searchbridge` 发 KFC1 → 命令框查询服务用 `search/ipc`（Everything IPC3 客户端）查 Everything → `ranking::rank` → 写 KFM1 镜像 → 回 status → 引擎读镜像 → `commandbox::post_results` 以 `OP_RESULTS` 把 KFR3 推回命令框渲染 | `kf-engine/src/searchbridge.rs`、`command-input/src/search/bridge.rs`、`kf-engine/src/commandbox.rs:248` |
| 回落链 | 桥失败 → `es.exe` 子进程（`query_es_sorted`，130ms 启动成本）→ 失败开 Everything 界面 | `kf-engine/src/esearchcmd.rs:832-975`、`kf-core/src/esearch.rs` |
| 排序来源 | 引擎读 Everything.ini 的 `sort=`/`sort_ascending=`，转成 IPC3 属性 ID 与 es.exe `-sort` 两套参数 | `kf-core/src/essort.rs`、`esearchcmd.rs:845-875` |
| 关键词匹配语义 | 命令框 IPC3 查询固定带 `FLAG_IGNORE_PUNCTUATION(0x80) | FLAG_IGNORE_WHITESPACE(0x100)` 与 `MATCH_PATH(0x4)` | `command-input/src/search/ipc/query.rs:16-19`、`esearchcmd.rs:876` |
| 排序权重来源 | `ranking` 唯一真实行为信号是 Everything 的 `RUN_COUNT`（属性 ID 10，每次 +20 封顶 2000）；其余为结构先验与噪声重罚 | `command-input/src/search/ranking.rs:28-70` |
| 噪声 | 两份同口径实现：命令框 `search/noise.rs`（133 行）与 `kf-core/src/noise.rs`，注释要求同步修改 | 两文件头 |
| 配置/插件 | bundled `everything_search` 插件声明 `triggerKey`/`everythingPath`/`esPath`；两棵树各带一份 `bin/es.exe`；设置面板测试断言这三个键 | `plugins/examples/everything_search/plugin.json`、`data/plugins/everything_search/`、`config-ui-reactor/src/generator/plugins.rs:776`、`services/api.rs:567` |
| 权限 | 计划任务 `KeyFlux` 以 `RunLevel=Highest` 启动引擎，是唯一受支持启动方式 | `AGENTS.md §1` |
| 安全化 | `c4312f3` 移除 `kf-win-ffi`，全部自有 crate `unsafe_code="forbid"`、`unsafe-baseline.json` TOTAL=0；`kf-win::api::io` 提供 winsafe `MemoryMapping` 与 tokio named pipe `PipeServer/PipeConn/PipeClient` | `kf-win/src/api/io.rs`、`tools/unsafe-baseline.json` |
| 门禁 | `make check` 含 `check-docs`、`check-plugins-mirror`、各 crate fmt/clippy/test；`make unsafe-audit` 扫固定 crate 清单；`deny.toml` 只允许 crates.io 且限定宽松/弱著佐权许可 | `Makefile`、`tools/unsafe-audit.ps1:57`、`deny.toml` |

替换涉及规模（行数实测）：引擎侧 `esearchcmd.rs` 1355 + `searchbridge.rs` 561 + `esearchopen.rs` 149；命令框 `search/` 共 2081（`bridge.rs` 497、`ipc/` 872、`ranking.rs` 341、`highlight.rs` 217、`noise.rs` 133、`mod.rs` 21）；`kf-core` 侧 `esearch.rs` 1154、`essort.rs` 430、`esession.rs` 524、`esmessages.rs` 312。

## 2. 约束

- 许可证 GPL-3.0-only；新增依赖须在 `deny.toml` 许可白名单内且来源为 crates.io：`ntfs`（MIT OR Apache-2.0）、`usn-journal-rs`（MIT）、`walkdir`（Unlicense OR MIT）、`notify`（CC0-1.0）均满足。
- 自有 crate 零 `unsafe`；新 crate 加入 `tools/unsafe-audit.ps1` 的 crate 清单并同步 `Makefile`/`.github/workflows/analyzers.yml`/deps-watch。
- `kf-core` 不引入 async/tokio；`command-input` 不加新第三方依赖；`kf-log` 日志规范（主路径禁止 `println!`）。
- 引擎常驻线程与主循环解耦：索引建立与查询不阻塞主循环；现有 60ms 查询去抖与后台查询线程机制保留。
- 非管理员运行（开发/手工启动）时 MFT 原始卷打开会 `AccessDenied`（`elevated=False` 已实测当前会话非管理员），必须自动降级到 `walkdir`/`notify` 并在结果区/日志给出降级提示。
- 工作区当前有 52 个未提交改动（含 `command-input/src/search/*`、`kf-engine/src/esearchcmd.rs`、`docs/README.md`、`Makefile` 等），实施前需与用户改动合流，不覆盖。

## 3. 选型与依赖（已核实）

| crate | 版本 / 许可 | 下载量（2027-01-01） | 在方案中的职责 | 边界 |
|---|---|---|---|---|
| [`ntfs`](https://crates.io/crates/ntfs) | 0.4.0（2023-06）/ MIT OR Apache-2.0 / MSRV 1.60 | 575K 总，148K 近期；仓库 607★ | 首扫：`Ntfs::new` → `root_directory` → 逐目录读 `directory_index`，产出目录树与文件名 | 只读；README 明确未支持 Journaling/缓存/Reparse Points/压缩/加密/安全描述符；crate 内无 `unsafe` |
| [`usn-journal-rs`](https://crates.io/crates/usn-journal-rs) | 0.5.1（2026-12-29）/ MIT / MSRV 1.88 | 21K 总，3K 近期 | USN 追尾：`Volume::from_drive_letter`、`volume.journal().try_iter()`、`journal::JournalIterOptionsBuilder::create_if_missing(false)`；路径解析（`path` 模块）、`volume.mft()` 备用枚举 | 需要管理员；支持 NTFS/ReFS 的 USN，但 ReFS 的目录树首扫仍走回退 |
| [`walkdir`](https://crates.io/crates/walkdir) | 3.1.1（2026-12）/ Unlicense OR MIT | 939M 总，281M 近期 | 回退扫描：非 NTFS（FAT32/exFAT）、打开原始卷失败、开发态非管理员 | 无行为变化信号；符号链接环按 walkdir 默认不跟随 |
| [`notify`](https://crates.io/crates/notify) | 9.0.1（2026-12）/ CC0-1.0 | 243M 总，79M 近期 | 回退增量：`ReadDirectoryChangesW` 封装，仅对走回退扫描的卷启用 | 事件可能合并/丢失；批量后按重扫该目录或全量重建兜底 |

不再引入 Tantivy、bedrock-index、memmap2、fst、nucleo-matcher：快照用标准库自定义二进制格式即可；匹配用标准库字符串查找（必要时局部 `memchr`，先不增加依赖）。

## 4. 架构设计

### 4.1 模块与依赖方向

```
kf-engine（常驻，Highest）
  ├─ esearchcmd：会话/去抖/IME/打开动作（保留，删除 Everything 分支）
  ├─ commandbox：OP_RESULTS + KFR3 推送（保留）
  └─ kf-index（新 crate，纯自有 0 unsafe）
        ├─ model / query / rank / noise：纯逻辑，跨平台可单测
        ├─ table：FileTable（name arena + 父记录号，不存完整路径）
        ├─ ntfs_scan：usn-journal-rs MFT 枚举（USN_RECORD_V2），首扫写 FileTable
        ├─ usn_tail：usn-journal-rs，增量追尾（parent_fid + name 直接 upsert）
        ├─ fallback：walkdir + notify（合成记录号 + path 映射）
        └─ snapshot：标准库二进制持久化（KFI v3）
command-input
  └─ search::highlight（保留）+ 渲染；删除 search::bridge / search::ipc / ranking / noise / 查询服务线程
kf-core
  保留 esession（会话状态机）、resultpayload；删除 esearch / essort / esmessages / noise
```

依赖单向：`kf-engine → kf-index`；`kf-index` 不依赖 `kf-win`/`kf-core`，输入根路径列表由引擎传入。命令框与引擎不再有查询管道，结果推送仍走 Control 管道 `OP_RESULTS`。

### 4.2 `kf-index` 接口草图

```rust
pub struct Hit {
    pub name: String,      // 不含路径
    pub path: String,      // 完整路径
    pub is_dir: bool,
    pub run_count: u32,    // 第一阶段恒 0
}

pub struct SearchRequest {
    pub text: String,
    pub max_results: u32,  // 引擎传 kf_core::esession::MAX_RESULTS = 1000
}

pub struct SearchReply {
    pub hits: Vec<Hit>,
    pub total_matches: usize,
    pub status: IndexStatus,
}

pub enum IndexStatus {
    Starting,
    Ready { entries: usize },
    Degraded { reason: String }, // 无管理员/非 NTFS/卷打开失败等
}

pub struct FileIndex { /* Arc<RwLock<State>> + worker 控制句柄 */ }

impl FileIndex {
    /// 创建数据目录、加载快照（校验失败/过期则丢弃）、后台线程执行首扫 + USN 追尾。
    pub fn open(data_dir: &Path, roots: Vec<PathBuf>) -> Self;
    /// 同步查询（引擎后台查询线程调用）；默认匹配名称+完整路径，忽略标点空白。
    pub fn search(&self, req: &SearchRequest) -> SearchReply;
    pub fn status(&self) -> IndexStatus;
    /// 退出前落盘快照；失败仅记日志。
    pub fn save(&self) -> Result<(), IndexError>;
}
```

### 4.3 数据模型与持久化

- 最终模型（B，借鉴 Everything/Wox）：每卷一个 `FileTable`，只存名字（UTF-8 连续 arena）+ 父目录记录号 + `file_id` + `is_dir` + `depth`；不存完整路径，路径只在返回 top-K 时沿父链拼。条目结构 24 字节；`by_rec` 记录号→下标，目录改名/移动不改子孙。`NOISE_DIRS`（`target`/`node_modules`/`.git` 等）目录及其子孙在首扫/加载时剔除，不再进表。
- 匹配按文件名（Everything 默认口径）；查询词与命中名用复用缓冲折叠（小写 + 去标点空白），不驻留折叠副本。
- 快照（KFI v3）：单卷一个文件，`[magic KFI1][version u32][serial][journal_id][next_usn][count]` + 每条存活条目 `[file_id u64][parent u32][is_dir u8][name_len u16][name]`；`BufWriter` 流式写 + 原子 rename，加载流式读。校验卷序列号、USN 日志 ID 与游标范围；空表/版本不符/损坏 → 丢弃重建。
- 实测（本机 2027-01-01，C+D）：MFT 枚举 1,837,838 条、建表 1,837,819 条，噪音剔除 304,492 条（16.6%），保留 1,533,327 条；首扫 7.8 s，常驻 WorkingSet 124 MB，快照 19.5 + 40.5 = 60.4 MB（旧单 path 方案 374 MB / 236.6 MB）。
- 早期草案（已废弃）：条目 `name + path` 四字符串（预折叠副本）、`ntfs` crate 目录索引递归首扫；实测 11+ 分钟、WorkingSet 374 MB、首扫 panic 风险，已按上表替换。

### 4.4 数据源与更新

1. **NTFS 首扫**：管理员权限下用 `usn-journal-rs` 的 `volume.mft().iter_with_options(...)`（`FSCTL_ENUM_USN_DATA`，强制 `USN_RECORD_V2`）顺序枚举 MFT 记录，直接写 `FileTable`；跳过记录号 <16 的保留元文件、ReFS 128 位 ID；末尾 `prune_and_compact` 去噪并剔除父子链断开的孤儿。无管理员或非 NTFS 卷改走 `walkdir` 全量扫描并标记该卷为回退。
2. **USN 追尾**：对成功首扫的 NTFS 卷用 `usn-journal-rs` 打开现有日志（`create_if_missing(false)`，不主动创建日志），从快照游标或首扫时刻的 `NextUsn` 开始迭代；处理创建/删除/改名 reason，按 `file_id`/`parent_fid`/`name` 直接 upsert 文件表（不做路径解析）；日志缺失或回绕则全量重扫该卷。
3. **回退增量**：走 `walkdir` 的卷用 `notify` 监听一级根，事件合并后增量更新（删除/改名同步移除旧条目）；失败时整卷重扫兜底。
4. **首次可用**：`open` 立即返回，后台完成首扫；期间查询返回 `Starting` 状态，引擎推一行提示（沿用 `esearch_push_hint` 机制），完成后转入正常查询。

### 4.5 查询与排序

- 语法：按空白切 token；`!tok` 取反；`ext:a,b` 过滤扩展名；其余 token 为正词。多个正词 AND；全部在折叠后的**文件名**中做子串匹配（Everything 默认口径；完整路径不参与匹配，仅返回时拼出）。
- 排序：迁移现有 `command-input/src/search/ranking.rs` 打分（`W_RUN/W_EXACT/W_PREFIX/W_SUBSTR/W_DEPTH/W_LEN/W_DIR/W_NOISE`）与 `noise` 清单到 `kf-index`，两处噪声实现收敛为一份；`run_count = 0` 时由 `W_EXACT/W_PREFIX/W_SUBSTR` 与噪声惩罚决定。
- 截断：为保证 100 万条目下设置 `max_results=1000` 仍稳定，流式扫描时维护按 `(score, 原序首现顺序)` 排序的 top-K 最小堆，只复制进入前 K 的 `Hit`；同分保持扫描顺序（等价稳定排序）。
- 高亮：`highlight.rs` 留在命令框，继续用查询词在标题上算 spans。

### 4.6 引擎与命令框改动清单

**删除**
- `kf-engine/src/searchbridge.rs`（KFC1 请求 + KFM1 镜像读取；KFR3 编码改用 `kf_core::resultpayload::encode_payload`，`Hit` 定义迁 `kf-index`）
- `command-input/src/search/{bridge.rs, ipc/mod.rs, ipc/pipe.rs, ipc/query.rs}`、`command-input/src/win/app.rs` 的 `spawn_query_server()` 调用、`command-input/src/search/{ranking.rs, noise.rs}`（迁移到 `kf-index`）
- `kf-core/src/{esearch.rs, essort.rs, esmessages.rs, noise.rs}`
- `plugins/examples/everything_search/bin/es.exe`、`data/plugins/everything_search/bin/es.exe`（保持两棵树镜像一致）

**修改**
- `kf-engine/src/esearchcmd.rs`：`esearch_run_query` 改为调用 `kf_index`（去掉 `ensure_everything_running`、Everything.ini 排序、桥请求、es.exe 回落与错误码文案）；保留会话/去抖/后台线程/插件认领/打开动作；`esearch_push_hint` 改用自己的提示文案。
- `kf-engine/src/pluginhost.rs`：`esearch_channel` 只保留 `triggerKey`；删除 `es_path`/`everything_exe` 解析与 `resolve_es` 相关逻辑。
- `kf-engine/src/main.rs`：装配 `FileIndex::open(<配置目录>/file-index, <本地固定磁盘根列表>)`；退出路径调用 `save()`；卷列表优先用安全 API 枚举（实现时在 `kf-win::api` 增补固定驱动器列表封装，或在引擎内用 `windows` crate 已有 feature 枚举）。
- `command-input/src/search/mod.rs`：只保留 `highlight`；`search/bridge.rs` 移除后 `search` 模块无须再引用 IPC。
- `kf-core/src/esession.rs`：仅保留状态机与会话意图（文档中的 Everything 历史改为中性描述）；`esearchopen.rs` 保留。
- 插件清单：保留插件 id `everything_search` 与 `triggerKey` 以兼容已持久化设置；移除 `everythingPath`/`esPath` 设置项，展示名/描述改为内置文件搜索；同步更新 `config-ui-reactor` 两处测试断言（`generator/plugins.rs:776`、`services/api.rs:567`）和 `docs/README.md` 中插件条目说明；`kf-core/src/pluginload.rs` 的清单夹具同步。
- 文档：`CONTRACTS.md §3.11.2`（查询管道/KFC1/KFM1 退役说明）、`CHANGELOG.md`、`AGENTS.md §3`（协议由三条管道减为 Control+Notify 两条；搜索后端说明）、`command-input/README.md`、`plugins/examples/everything_search/README.md` 及其镜像。
- 门禁清单：`tools/unsafe-audit.ps1` 的 `$crates` 加入 `kf-index`；`Makefile` 与 `.github/workflows/analyzers.yml` 增加 `kf-index` 的 fmt/clippy/test 目标；`kf-engine/Cargo.toml` 加 `kf-index = { path = "../kf-index" }`。

### 4.7 错误模型与并发

- `IndexError`：`AccessDenied`（降级 walkdir）、`UnsupportedVolume`（降级 walkdir）、`JournalUnavailable`（该卷只读/无日志 → 回退 notify 或只做首扫）、`Snapshot(format)`（丢弃重建）、`Io(std::io::Error)`。
- 并发：`RwLock<IndexState>`；USN 追尾线程小批量拿写锁（累积约 50ms 或 200 条），查询线程拿读锁；锁内不做 IO/路径解析。
- 退出：主循环退出路径调用 `save()`，加短超时（快照写入失败只记 Error 日志，不阻塞退出）。
- 日志：首扫完成（条目数、耗时、内存估计）、每卷降级原因、USN 回绕重建各记一行 `Info`/`Warn`；查询热路径不写日志。

## 5. 分阶段实施

| 阶段 | 内容 | 验收 |
|---|---|---|
| P1 | 新建 `kf-index`：模型/查询/排序/噪声/快照/回退扫描 + 单测；`ntfs_scan` 与 `usn_tail` 编译接入 | `kf-index` fmt/clippy/test 通过；纯逻辑测试覆盖语义；非管理员回退路径在本机实测可查 |
| P2 | 引擎接入：`esearchcmd` 改查本地索引；删除 `searchbridge.rs`、查询管道与命令框 `search/bridge|ipc`、`ranking/noise` 迁移；结果仍走 `OP_RESULTS` | `kf-engine`/`command-input`/`kf-core` fmt/clippy/test 通过；搜索模式端到端（非管理员回退索引）出结果、高亮、点选/回车/取消正常 |
| P3 | 清理：删除 `kf-core` 的 esearch/essort/esmessages/noise；插件设置项与 UI/测试；`es.exe` 两棵树镜像；文档/门禁/unsafe-audit/analyzers | `make unsafe-audit` TOTAL=0；`make check-docs`、`check-plugins-mirror` 通过；`config-ui-reactor` 相关测试通过；`make check` 在停引擎后全绿 |

回滚：每阶段独立提交；P3 之后回退按 P3→P2→P1 顺序 revert，Everything 代码与配置随 P2/P3 提交恢复。

## 6. 验证计划

- 单测（`kf-index`，纯逻辑、无卷访问）：忽略标点空白（`myfile` → `my-file.txt`、`my file.txt`）、路径匹配、`ext:`、`!` 取反、top-K 截断稳定、`ranking` 原有用例全量迁移（含噪声不叠加、exact-in-noise）、快照往返与损坏/版本不符拒绝、USN 事件应用状态机（增/删/改名/回绕四种）。
- 非管理员实测：临时目录 + walkdir 回退扫描 + 查询；通过引擎现有搜索模式路径验证 KFR3 推送与命令框高亮（当前会话 `elevated=False`）。
- 管理员实测（需经 `KeyFlux` 计划任务或自提权 `.cmd` 执行）：C/D 盘首扫耗时、内存、查询 P50/P95、USN 增删改可见延迟、重启后快照+USN 追平（关机期间变更补齐）、日志降级分支。
- 门禁：`cargo fmt --check`、`cargo clippy -D warnings`、`cargo test`（`kf-index`/`kf-core`/`kf-engine`/`command-input`/`config-ui-reactor`）；`make unsafe-audit`、`make check-docs`、`make check-plugins-mirror`；`make check` 仅在停引擎并经用户同意后运行。
- 文档校验：新文档已登记 `docs/README.md §4`（`devtools check-docs` R1–R4）。

## 7. 开放问题与未核实项

- `ntfs` 0.4.0 的 `NtfsFile::info()` / `directory_index().entries()` / 属性读取具体签名与性能仅核实了 crate 顶层文档，需在 P1 编译与 POC 中确认；`usn-journal-rs` 0.5.1 的 `JournalIterOptionsBuilder`、`path` 解析器与 `UsnReason` 常量同样以编译结果为准。
- `ntfs` 不支持 Reparse Points：首扫必须跳过 reparse 目录，junction 指向的目录不进索引；是否在后续版本通过 `usn-journal-rs` 的 MFT 枚举补齐重解析点信息，留待实测。
- USN 日志被禁用或卷为 ReFS 时，回退到 `notify` 还是仅定期重扫，需在 P1 实测 `create_if_missing(false)` 行为后定。
- 快照目录位置：拟用引擎配置目录下的 `file-index\`（与 `plugin-settings.json` 同源，见 `kf-engine/src/main.rs:2309-2313`）；部署树是否被同步/校验工具清理，需在实现时核对 `Makefile` 的 sync-out 白名单。
- 内存占用与首扫耗时 [推测] 需 POC 实测；若 100 万条目超过 ~300 MB，再评估 arena/仅存折叠名。
- `run_count` 后续是否自记 KeyFlux 内打开次数，留作独立需求；第一阶段明确按 0 退化。
- 本机当前会话非管理员，MFT/USN 运行时验证需提权环境；在拿到实测数据前，`ntfs`/`usn-journal-rs` 的集成按编译验证 + 状态机单测把关。

## 8. 实施结果（2027-01-01）

- 新 crate `kf-index/`：`model`（Hit/状态/噪声）、`rank`（打分与折叠）、`query`（解析/按名折叠零分配扫描/top-K）、`table`（`FileTable`：name arena + 父记录号 + 按需 `path_of`）、`snapshot`（KFI v3 流式二进制）、`fallback`（walkdir + notify，合成记录号 + path 映射）、`ntfs_scan`（`usn-journal-rs` `FSCTL_ENUM_USN_DATA` MFT 枚举，强制 `USN_RECORD_V2`）、`usn_tail`（`usn-journal-rs` 追尾，parent_fid + name 直接 upsert）、`index`（FileIndex 后台线程/游标/快照/退出落盘）、`volume`（winsafe `GetVolumeInformation`）。
- 引擎：`kf-engine/src/fileindex.rs` 在启动时以 `<config 目录>/file-index` 初始化，托盘 Exit 写快照；`esearchcmd` 后台查询改调 `kf_index::FileIndex::search`（`EsQueryResult` 携带状态提示），索引状态变化会重置同文本「只查一次」闸门并立即重查；删除 `kf-engine/src/searchbridge.rs`。
- 命令框：删除 `search/bridge.rs`、`search/ipc/`、`search/ranking.rs`、`search/noise.rs` 与 `spawn_query_server`；仅保留 `search/highlight.rs`。查询管道（KFC1/KFM1）彻底移除，结果仍由引擎经控制管道 `OP_RESULTS`（KFR3）推送。
- kf-core：删除 `esearch.rs`、`essort.rs`、`esmessages.rs`、`noise.rs`；保留 `esession`、`resultpayload`。
- 插件/配置：`everything_search` 插件保留 ID（兼容已持久化 `triggerKey`），展示名改「文件搜索」，移除 `everythingPath`/`esPath` 设置项；删除两棵树的 `bin/es.exe`；`config-ui-reactor` 两个测试断言同步为 `["triggerKey"]`；README/图标镜像一致。
- 门禁与文档：`tools/unsafe-audit.ps1` 纳入 `kf-index` 并重录基线（TOTAL=0）；`Makefile` 新增 `check-kf-index` 并入 `check`；`analyzers.yml` 增加 kf-index 闸门与缓存；`devtools check_deps` 测试清单纳入 `kf-index`；`AGENTS.md §3`、`docs/CONTRACTS.md §3.11.2`、`readme.md`、插件 README 同步。
- 与上文草案的偏差：条目改为 `FileTable`（name arena + 父记录号，KFI v3；不存完整路径、不预存折叠串），按文件名匹配、top-K 才拼路径；`ntfs` crate 已移除（改 `usn-journal-rs` MFT 枚举，强制 V2）；首扫自动剔除 `NOISE_DIRS`；快照流式写/读（无整块 Vec 峰值）；`FileIndex::save_snapshot` 仅对持有 USN 游标的卷写快照；回退卷用合成记录号 + `path → 记录号` 映射做增量。
- 二版实测：C+D 保留 1,533,327 条，首扫 7.8 s，常驻 WorkingSet 124 MB（Private 146 MB），快照 60.4 MB；重启从快照加载（快照 mtime 不变）正常。
- 已跑门禁（2027-01-01）：`kf-index`/`kf-core`/`kf-engine`/`command-input`/`config-ui-reactor`/`devtools`/`kfr3cross` cargo 三闸全绿；`make check-docs`、`make check-plugins-mirror`、`make check-texttypes` 通过；`kf-index` 回退端到端用例（`--ignored`）通过。
- 已验证（2027-01-01，经 `KeyFlux` 计划任务 Highest 实机）：MFT 首扫 C+D 7.8 s、保留 1,533,327 条、常驻 WorkingSet 124 MB、快照 60.4 MB；重启从快照加载（快照 mtime 不变）；`kf-index` 无新增错误日志。
- 仍未实测：真实卷上的 USN 增量追尾（增/删/改名的运行期事件）、`notify` 回退卷的运行期增量；两者由单元状态机测试覆盖。
