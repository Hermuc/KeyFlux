# 设计：剪贴板历史（Rust 内建模块）

> 状态：**设计稿，未实现**
> 日期：2026-12-04
> 形态：**引擎内建模块**（与 `quick_switch` 同级），**不经过 Lua 插件层**
> 设计蓝本：[EcoPaste](https://github.com/EcoPasteHub/EcoPaste)（Apache-2.0，已浅克隆精读 11 个核心文件）
> 取代：`docs/DESIGN-CLIPBOARD-PLUGIN.md`（Lua 插件版，已废弃）

## 实施状态（2026-12-04 更新）

### 已完成并验证

| 模块 | 文件 | 测试 |
|---|---|---|
| 数据模型 | `kf-core/src/clipboard_history/model.rs` | 5 |
| 去重指纹 | `hash.rs`（FNV-1a 64） | 5 |
| 子类型判定 | `classify.rs` | 7 |
| 敏感检测 | `secrets.rs`（5 类，零依赖） | 6 |
| 排序过滤 | `rank.rs` | 4 |
| 显示格式化 | `format.rs` | 6 |
| JSONL 存储 | `store.rs`（损坏恢复 + 原子压缩） | 11 |
| 监听 + 回环抑制 | `kf-engine/src/clipwatch.rs` | 7 |

**合计 51 个单测全绿**（`cargo test clipboard_history` 44 + `cargo test clipwatch` 7）。

### P1 已完成：浮层选择器（`--clip-show`）

**新增** `kf-engine/src/clipcmd.rs`：

- 复用 `quickswitchoverlay::OverlayWindow`（零修改其绘制逻辑，只加了一个 `set_rows`）；
- 鼠标位置作锚点，浮层出现在鼠标右侧/下方；
- 点击命中行 → 取对应 `ClipItem` → `suppress_writeback` + 写剪贴板 + `SendInput` 发 Ctrl+V；
- 30 秒无操作自动关闭；点空白也关闭；
- 入口：`bin/clip-show.cmd`（供用户绑热键）。

**实测验证（截图 + 日志双证）**：

```
[clip-show] panel=(1403, 936) 420x110 rows=3 placement=Right
[clip-show] picked seq=3 text="C:\\Windows\\notepad.exe"
[clip-show] write ok, readback_match=true
```

截图确认浮层正确渲染三行（`C:\Windows\notepad.exe` / `https://example.com/path` / `第一条：普通文本`），
类型标签「路径 / 链接」与相对时间均正确。

### 🔴 P1 踩到的坑（都已修）

1. **面板高度按默认 8 行算**，3 条内容留出一半空白。`OverlayWindow::show` 用 `spec.rows`
   而非 `rows.len()`。加 `set_rows(实际条数)` 修复（截图对比确认）。
2. **自动化点击点不中**：Python 脚本未声明 DPI 感知，`SetCursorPos` 用的是虚拟坐标，
   在 125% 缩放下实际落到 `(1395,936)` 而浮层在 `(906,694)`。
   **这是测试工具的问题，不是产品缺陷**——真实用户用鼠标点的是物理坐标。
   要写自动化测试必须 `SetProcessDpiAwarenessContext(-4)`。
3. **浮层位置随鼠标变**，测试不能硬编码点击坐标，必须从日志读 `panel=` 再算。

### P2 已完成：键盘导航、清理、配置

| 能力 | 实现 | 验证 |
|---|---|---|
| 键盘导航 | `GetAsyncKeyState` 轮询（不用全局钩子，避免拖累系统键盘） | 实测：默认选第 1 行，↓↓ + 回车 → 正确选中第 3 行（`seq=1`） |
| Esc / 点空白 / 30s 超时 | 均返回 `Action::Cancel` | 代码路径已覆盖 |
| 条数裁剪 | 超过 `maxCount` 按 updated 删旧（置顶保留） | `cleanup` 实测：5 条 → 2 条（剩 seq=4,5） |
| 时间过期 | 超过 `retentionDays` 删除 | `remove_older_than` 单测覆盖 |
| 配置项 | 读 `config.json` 的**可选** `clipboard` 段 | 实测 maxCount=2 生效 |

**配置示例**（`config.json` 顶层加一段，全部可省略）：

```json
"clipboard": {
  "maxCount": 500,
  "retentionDays": 30,
  "maxTextBytes": 65536,
  "excludeSensitive": true
}
```

> 不改 `kf_core::config` 的强类型结构，是刻意的：那个模型被设置面板、生成器、
> 校验器多处共用，加字段要同步改一整套 DTO。这里直接读 JSON 的可选段，
> 缺段/缺字段/类型错一律回退默认值，不会让引擎启动失败。

### 🔴 部署后发现并修复的严重缺陷：键盘轮询误触发

**症状**：生产部署后，`--clip-show` 浮层**刚出现就立即选中并粘贴**，用户根本没点。

**根因**：`GetAsyncKeyState` 的低位 `&1` 是**全局键盘状态**（自上次查询以来任意进程的按键都算）。
用户在其他窗口正常打字时按下的回车/方向键，被选择器当成了"选择操作"。

**修复**：改用 `WH_KEYBOARD_LL` 低级键盘钩子：
- 只在选择器显示期间存在（`Drop` 时卸载）；
- 目标键被 `return LRESULT(1)` **吞掉**，不会漏进下面的输入框；
- 钩子过程极简（只写一个原子量），不阻塞系统键盘。

> 这也解释了为什么最初选轮询：担心钩子拖累系统。但正确做法不是放弃钩子，
> 而是**把钩子写得更小**——只做「读 vk → 写原子量 → 返回」。

### 🔴 P2 踩到的坑

**`trim_to` 保留的是最旧的而不是最新的**。原实现只按 `updated` 排序；
同一秒内复制的多条 `updated` 完全相同，Rust 的稳定排序会保持插入顺序，
于是「保留最新 2 条」变成了「保留 seq=1 和 seq=5」。

修复：加 `seq DESC` 兜底。回归测试 `trim_keeps_newest_when_timestamps_tie` 守护。

### 部署步骤（待执行）

```
1. 停 KeyFlux / KeyFlux-CommandInput
2. 构建：kf-engine\cargo build --release
3. 拷 target\release\kf-engine.exe -> bin\kf-engine.exe
4. 启 KeyFlux（计划任务）
5. 验证：--clip-test dump 能看到历史；--clip-show 能弹浮层
```

### ✅ 部署已完成（2026-12-04 10:51）

| 项 | 值 |
|---|---|
| 生产 exe | `D:\PortableApps\KeyFlux-compiled\bin\kf-engine.exe` |
| 部署版本 | **debug 构建**（9.4 MB）——原因见下方已知问题 |
| 备份 | `kf-engine.exe.bak-20261204-104631`（release）、`bak-20261204-105032` 等 |
| 引擎进程 | 运行中（计划任务 KeyFlux） |
| 生产历史 | 1 条（用户真实内容，测试残留已清理） |

**生产实测**：
- 复制 `FINAL-105054` → 历史 1 → 2 条 ✅
- `--clip-show` 弹窗 3.5 秒后**仍 running**（不再误触发）✅
- 日志：`[clip] 配置 maxCount=500 ...` / `[clip] 历史 N 条` ✅

### ✅ 已澄清的误判：release 版一直是正常的

**曾经的错误结论**：`cargo build --release` 的二进制"检测不到 `--clip-show` 字符串、运行无输出、立即退出"，
因此判定为"release 构建异常"，并临时部署了 debug 版。

**真实原因**（2026-12-04 纠正）：

1. **release 是 Windows GUI 子系统（无控制台）**，`println!` 和 `eprintln!` 的输出**全部丢失**——
   这与 `AGENTS.md` 里"release 构建是 windows 子系统，println! 不会进日志文件"是同一条。
   我用"看输出"来验证一个 GUI 程序，**验证方法本身就是错的**。
2. **`--clip-show` 字符串在二进制里查不到**是 LLVM 的**常量前缀合并**（`--clip-test` 与 `--clip-show`
   共享 `--clip-` 前缀），不是代码缺失。`KF-BUILD-MARKER-7f3a` 能在二进制里找到，
   证明编译器确实读取了源码。

**正确的验证方式**：**看界面**（截图），或看 `hooklog` 写入的日志文件（它不走 stdout）。

**截图证据**：release 版 `--clip-show` 正确显示 3 条历史
（`REL-OK-105449` / `FINAL-105054` / 用户真实内容），`panel=(1168, 523) 420x110 rows=3`。

**最终部署**：**release 版**（4,801,536 字节），已替换生产并验证记录功能正常。

> 教训：**验证手段必须匹配被测对象的性质**。GUI 子系统程序不能靠 stdout 断言；
> 这条与本项目"探针要 DPI 感知"、"门禁只看失败数"属于同一类错误。

### 已接入引擎

- `msgwin.rs`：`AddClipboardFormatListener(hwnd)` + `WM_CLIPBOARDUPDATE` → `clipwatch::mark_dirty()`
- `main.rs`：`mod clipwatch`、`ClipStore::open(<config>/clipboard)`、主循环每轮 `poll_and_record`、每 200ms `sync`
- `subcommands.rs`：`--clip-test <path|dump|add>` 自检命令

### 端到端验证（实测输出）

```
add "第一条：普通文本"   -> ok seq=1 deduplicated=false total=1
add "https://example.com/path" -> ok seq=2 total=2
add "C:\\Windows\\notepad.exe" -> ok seq=3 total=3
--- 全新进程（模拟重启）dump ---
count: 3                    ← 重启后历史仍在
add "第一条：普通文本"   -> ok seq=1 deduplicated=true total=3   ← 去重不新增行
add "<AWS key>"         -> 拒绝：疑似密钥内容（exit 1）
```

### 实施偏差（与本文档原设计的差异，需知道）

| 原设计 | 实际 | 原因 |
|---|---|---|
| `kf-engine/src/clipstore.rs` | 落在 `kf-core/src/clipboard_history/store.rs` | kf-core 已有 36 处 `std::fs` 使用，放这里可直接单测；engine 侧不再需要单独文件 |
| `kf-engine/src/clipio.rs`（writer 线程） | **未实现**，改为主循环内 `store.sync()` 每 200ms | 当前 `write_all` 已是同步系统调用，无需额外线程；线程化留到有性能证据时再做 |
| 命令框交互 | **未实现**（P1） | 需接入 `abbr_session` 与 `handle_esearch_key`，下一轮处理 |

### 🔴 踩到的坑（已修）

1. **损坏判定阈值在小文件上误伤**：原「坏行占比 > 10%」在 2 行 1 坏时把唯一好行也隔离了。
   改为「坏行 ≥ 3 且占比 > 10%」双条件，并补回归测试 `small_file_with_one_bad_line_keeps_good_data`。
2. **自检子命令被单实例检查挡住**：`--clip-test` 最初放在 `acquire_single_instance` 之后，
   部署树引擎常驻时直接 `exit(4)`。`main.rs:1708-1713` 早已记过同样的教训（`--panic-test`），
   已前移到单实例检查之前。


## 0. 为什么从「Lua 插件」改成「Rust 内建模块」

原方案把剪贴板历史设计成 Lua 插件。读完 EcoPaste 源码后确认这个前提不成立：

| 必需能力 | Lua 插件能否实现 | 依据 |
|---|---|---|
| 剪贴板监听 | ✗ 拿不到 OS 事件 | 无 Lua 侧钩子 |
| 写回回环抑制 | ✗ 不知道"这次写入是自己干的" | `guard.rs` 必须在写回与监听两端 |
| 敏感内容检测 | ✗ **Lua 没有正则库** | `secrets.rs` 用 5 类 Rust regex |
| 定时清理 | ✗ **Lua 没有定时器** | `cleanup.rs` 是后台任务 |
| 多格式 UI | ✗ 只有命令框候选 + tip | `quick_switch` 浮层是 Rust 的 `quickswitchoverlay.rs` |
| 持久化检索 | ✗ 只有 `kf.fs` 文本读写 | 无 SQL、无 FTS |

结论：剪贴板历史是**重后端**功能，EcoPaste 用了约 4200 行 Rust 才做扎实。
做成内建模块后，上述限制全部消失，且可直接复用已有的浮层与消息窗口。

---

## 1. 模块划分

严格分三层，**纯逻辑与平台代码物理隔离**（沿用 `quickswitchui` / `quickswitchoverlay` 的既有分法）。

```
kf-core/src/clipboard/           ← 纯逻辑：无 Win32、无文件 IO、可单测
├── mod.rs            模块导出
├── model.rs          ClipItem / ClipKind / SubKind 定义与校验
├── hash.rs           FNV-1a 64 位去重指纹（零依赖）
├── classify.rs       url / email / color / path 判定
├── secrets.rs        5 类敏感内容检测（手写匹配，零依赖）
├── rank.rs           过滤与排序（pinned → count → created）
└── format.rs         条目 → 显示行文本（时间人性化、长度截断）

kf-engine/src/
├── clipwatch.rs      ← 监听：msgwin 分支 + 脏标记 + 读重试 + 回环 guard
├── clipstore.rs      ← 持久化：JSONL 读写、启动加载、压缩、损坏恢复
├── clipio.rs         ← 后台线程：writer（批量 flush/fsync）+ 清理定时任务
└── clipcmd.rs        ← 交互编排：热键 → 命令框 → 选择 → 粘贴
```

**依赖方向**：`clipwatch/clipstore/clipio/clipcmd` → `kf-core::clipboard`（单向，纯逻辑不反向依赖引擎）。

**复用**：`quickswitchoverlay.rs`（530 行）的 `OverlayWindow` 接口完全业务无关
（`show(&[String])` / `hit()` / `take_click()` / `row_text()`），若走浮层路线可直接使用，零修改。

---

## 2. 🔴 持久化设计（用户明确要求：重启不丢失）

### 2.1 文件与格式

| 项 | 值 |
|---|---|
| 路径 | `<config 目录>/clipboard/history.jsonl`（即 `data\clipboard\history.jsonl`） |
| 格式 | **JSONL**：一行一条 `ClipItem`，UTF-8，`\n` 分隔 |
| 版本 | 无文件头；靠 serde `#[serde(default)]` + 未知字段忽略做向前兼容 |

> **路径为什么不能放插件目录**：`pluginhost.rs:418-439` 记着一次真实事故——
> quick_switch 的历史曾被写到 `data\plugins\quick_switch\history.tsv`（实测 0 B），
> 而 AHK 真数据在 `data\quickswitch\history.tsv`（854 B 真实条目），**迁移时等于清空**。
> 历史是用户攒出来的资产，路径必须一次定对。

选 JSONL 而非 SQLite 的理由：

- **零新依赖**：`kf-engine` 现在只有 `serde_json` / `mlua` / `windows`，加 SQLite 会引入 bundling 与 vendor 哈希变更；
- **追加写 O(1)**：复制一次只 append 一行，不重写整个文件；
- **崩溃安全**：半写行只影响最后一行，启动时跳过即可；
- **可读可修**：用户能直接打开看，出问题不会变成不可读的二进制。

### 2.2 写入策略（区分「正常重启」与「异常断电」）

```
[主循环 poll] 读到新内容，生成条目
   │  File::write_all(line)  ← 直接系统调用，数据立刻进 OS 缓存（微秒级）
   │  🔴 不用 BufWriter：它的 flush 才是写出，关机时未 flush 的会丢
   ▼
[writer 线程] 每 200ms 或每 16 条 调 sync_all()  ← 强制落盘
   ▼
history.jsonl
```

**关键区别**：Rust 的 `File::write_all` 直接走 `WriteFile`，没有用户态缓冲；
`File::flush()` 对无缓冲的 `File` 是 no-op。所以"写出去"靠 `write_all`，
而 `sync_all()` 才是真正的落盘屏障。**不要用 `BufWriter`** —— 它把数据留在用户态，
进程被关机信号终止时那部分直接丢失。

| 场景 | 保证 | 原因 |
|---|---|---|
| **正常重启 / 关机** | ✅ **一条不丢** | Windows 关机时 OS 会 flush 所有文件缓存，`write()` 返回即已进入缓存 |
| **进程崩溃** | ✅ 一条不丢（已 write 出去的） | `write_all` 在每条 append 时立即执行，无用户态缓冲 |
| **强制断电 / 蓝屏** | ✅ 最多丢最后 **200ms** 内的几条 | 只有 `sync_all()` 过的才保证落盘 |

**为什么不做「每条都 fsync」**：SSD 上单次 fsync 约 0.1–2ms，连续快速复制（脚本/批量）时
会把 writer 线程打满并积压。200ms 批量是权衡；如果用户坚持"断电一条不丢"，
把批量阈值调成 1（配置项 `fsyncEveryWrite`），代价是写入延迟上升。

### 2.3 启动恢复

```
读 history.jsonl
  ├─ 逐行 serde_json::from_str::<ClipItem>
  ├─ 解析失败 → 跳过该行并计数（半写行）
  ├─ 若失败行 > 总行数 10% → 判为损坏：重命名为 .corrupt-<ts>，从空开始
  └─ 成功 → 重建内存索引 HashMap<u64 /*hash*/, usize /*下标*/>
```

**半写行为什么会发生**：进程在 `write()` 中途被杀，或断电时扇区只写了一部分。
JSONL 的容错性正来自「一行一条」——坏一行不影响其余。

### 2.4 压缩（防止文件无限增长）

追加写永不覆盖旧行，文件会一直长。触发条件：`行数 > maxCount * 2`。

```
1. 写 history.jsonl.tmp（只写保留的条目）
2. flush + sync_all
3. MoveFileExW(tmp, dst, MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)
   ↑ Windows 上 std::fs::rename 不能覆盖已存在文件，必须用它
4. 失败 → 删除 tmp，保留原文件（下次再试）
```

**为什么用 MoveFileEx 而不是「先删再改」**：后者有窗口期，删完还没改完就断电 =
**整个历史消失**。MoveFileEx 是元数据级原子替换，任何时刻磁盘上都有一个完整文件。

---

## 3. 监听与回环抑制

### 3.1 监听

复用 `msgwin.rs` 的常驻隐藏窗口（`WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`，自带消息泵线程）：

```
msgwin::spawn()  里加  AddClipboardFormatListener(hwnd)
msgwin::wndproc  里加  WM_CLIPBOARDUPDATE => { clipwatch::mark_dirty(); LRESULT(0) }
```

**wndproc 只置一个 AtomicU64，绝不读剪贴板**：`OpenClipboard` 可能阻塞数百毫秒，会把消息泵卡住。

主循环每轮 `clipwatch::poll()`：
1. `GetClipboardSequenceNumber()` 与上次相同 → 返回（微秒级，不占剪贴板）
2. 在重试冷却期 → 跳过
3. 读剪贴板 → 失败则记 attempt，下次再试（15/35/75ms 三次）
4. 成功 → 生成条目 → 交给 writer

### 3.2 🔴 回环抑制（照 `guard.rs`）

**问题**：插件/模块写回剪贴板后会触发自己的监听，把"刚粘贴的内容"当成新复制再入库，
`count` 虚增，严重时形成「粘贴→记录→再粘贴」自反馈。

**实现**（`clipwatch` 内）：

```rust
struct WritebackGuard { pending: Mutex<Vec<(u64 /*hash*/, Instant)>> }

impl WritebackGuard {
    fn suppress(&self, hash: u64);            // 写回前登记
    fn should_skip(&self, hash: u64) -> bool; // 监听命中则跳过并消费
}
```

- **TTL 2 秒**（照 EcoPaste `SUPPRESS_TTL`），过期自动清理；
- **支持多个待定指纹**：写富文本时会同时写纯文本回退，两个表示各登记一次；
- **用哈希而不是布尔**：避免「写回事件还没到、先来一次真实复制」被误吞；
- **哈希算法必须与去重同源**（都用 `kf-core::clipboard::hash::fnv1a64`），否则 guard 永远匹配不上且**不会报错**。

---

## 4. 数据模型与去重

```rust
pub struct ClipItem {
    pub id: u64,                 // 时间戳毫秒 << 16 | 序号，单调递增
    pub kind: ClipKind,          // Text（v1 只做文本）
    pub sub: Option<SubKind>,    // Url | Email | Color | Path | Code
    pub text: String,            // 原文（超 maxTextBytes 整条丢弃，不截断）
    pub bytes: u32,
    pub created: i64,            // unix 秒
    pub updated: i64,            // 最近一次命中时间
    pub count: u32,              // 命中次数
    pub pinned: bool,
}
```

**去重语义（照 EcoPaste `db/items.rs:69-83`）**：
- 指纹 `fnv1a64(kind_tag || ':' || text)`，内存 `HashMap<u64, usize>`；
- 命中 → `count += 1; updated = now;` **不插新行**；
  注意：默认排序按 `updated`，所以命中会让它在列表里**浮到最前**（这是期望行为，不是「位置不变」）；
- 未命中 → push + append；
- 排序：`pinned DESC →` 用户可选维度（默认 **`updated DESC`**，可选 `created` / `use_count`），
  照 `items.rs:468-479`，默认值见 `items.rs:690-693` 的测试断言 `query_default_sorts_by_updated_at`。

**超限整条丢弃，不截断**（照 `ingest.rs:176-178, 291-300`）：截断的文本粘贴出来是残缺的，比不记录更糟。

---

## 5. 敏感内容检测（零依赖手写）

照 `secrets.rs` 的 5 类规则，但**不用 regex**（KeyFlux 没有该依赖，为它引入 1.5MB 编译产物不划算）：

| 类别 | 判定方式（纯 `str` 方法） |
|---|---|
| 私钥块 | 行内含 `-----BEGIN ` 且同行含 `PRIVATE KEY-----` |
| 前缀 token | 前缀 `ghp_/gho_/ghu_/ghs_/ghr_`(≥36)、`github_pat_`(≥40)、`sk-`(≥32)、`sk-proj-`、`xox[baprs]-`(≥20)、`*_token_`(≥24) |
| AWS key | `AKIA` / `ASIA` + 16 位 `[A-Z0-9]` |
| JWT | 以 `eyJ` 开头，恰好两段 `.` 分隔，三段各 ≥8 位 base64url |
| 带字段名 | `api_key/secret_key/client_secret/access_token/refresh_token/auth_token/bearer` + 可选引号 + `:`/`=` + ≥24 位 |

**策略**：默认命中即整条不入库（照 `ingest.rs:203-209`）；设置项 `collectSensitive` 可改为"入库但标记"。

> ⚠ 手写匹配的边界精度不如 regex。必须用 EcoPaste 的正例做回归用例（`secrets.rs` 的 tests 段可直接抄测试数据）。

---

## 6. 清理任务

`clipio.rs` 起一个后台线程（不是主循环，避免拖慢）：

```
启动时先跑一次
循环：每 60 分钟检查一次（配置可调）
  ├─ 按 retentionDays：删除 created < now - N 天
  ├─ 按 maxCount：删除最旧的，直到条数 ≤ maxCount
  ├─ 永不删除 pinned（照 items.rs:325-342 的 SQL 语义）
  └─ 有删除 → 触发一次压缩（§2.4）
```

---

## 7. 交互形态

### 7.1 主路径：命令框

```
用户按热键（或动作）
  → commandbox::ensure_running()      确保命令框进程在
  → commandbox::show()                 显示
  → commandbox::post_results(payload)  投递历史列表（title=摘要, sub=时间+类型）
  → 用户 ↑↓ 选择 / 回车
  → 命令框回推 0x409（wParam=1基行号）→ 引擎取对应条目
  → clipboard::write_text(原文) + send_keys("^v")
```

**为什么用命令框而不是浮层**：命令框已经完整处理了输入、上下键、回车、Esc、IME，
而 `quickswitchoverlay` 只负责绘制（键盘由 quick_switch 的对话框场景承担）。
剪贴板历史需要用户主动选择，键盘是主交互。

**待验证**：`show()` 是 `PostMessageW` 异步（`commandbox.rs:107-116`），
`post_results` 紧随其后是否会被丢弃，需要 P1 实测；必要时改为
「先 `ensure_running` → 等 100ms → show → post_results」。

### 7.2 备选：复用 `quickswitchoverlay`

若命令框路线受阻，可直接用 `OverlayWindow`：

```rust
overlay.show(anchor_rect, work_area, &rows);  // rows: Vec<String>
overlay.take_click()                          // 鼠标点选 → Option<usize>
```

代价是键盘要自己接管（全局钩子），且浮层不抢焦点、没有输入过滤。
**推荐命令框**，浮层作为降级。

---

## 8. 配置

`config.json` 新增段（与现有 `options` 并列）：

```json
"clipboard": {
  "enabled": true,
  "hotkey": "",
  "maxCount": 500,
  "retentionDays": 30,
  "maxTextBytes": 65536,
  "excludeSensitive": true,
  "fsyncEveryWrite": false,
  "cleanupIntervalMinutes": 60
}
```

动作注册：新增 `clipboard.history`（打开列表）、`clipboard.clear`（清空）、
`clipboard.pasteLast`（直接粘贴上一条，零 UI）。

---

## 9. 迁移与兼容

| 场景 | 处理 |
|---|---|
| 首次运行 | 无 `history.jsonl` → 空列表，不报错 |
| 旧版本 → 新版本 | 新增字段用 `#[serde(default)]`；未知字段 serde 默认忽略 |
| 历史文件损坏 | 见 §2.3：>10% 行失败则改名 `.corrupt-<ts>` 从空开始 |
| 从 Lua 插件版迁移 | 旧方案从未实现，无数据可迁 |
| 卸载 | 数据在 `data\clipboard\`，不随插件目录删除（符合「历史是资产」） |

---

## 10. 测试策略

| 层 | 方式 | 覆盖 |
|---|---|---|
| `kf-core::clipboard` 纯逻辑 | `cargo test` | hash 稳定性、classify 五类、secrets 五类正反例、rank 排序、format 截断 |
| `clipstore` | 临时目录 | 写入→重启加载、**半写行恢复**、压缩原子性、损坏文件降级 |
| `clipwatch` | 单测 + 手测 | mark_dirty、重试状态机、**guard 命中/不命中/过期** |
| 端到端 | 手工 | 复制 → 热键 → 列表 → 回车 → 粘贴；**重启后历史仍在**；**写回不新增记录** |
| 回归 | `real_plugins.rs` 不受影响 | 内建模块不经过插件清单 |

**必须有的负向测试**：写回一条已在历史中的内容 → 断言 `count` 不变、条数不变。

---

## 11. 分期

| 期 | 内容 | 验收 |
|---|---|---|
| **P0** | `kf-core::clipboard` + `clipstore` + 监听 + guard（不接 UI） | 复制能落盘；重启能读回；写回不新增 |
| **P1** | 命令框列表 + 选择 + 粘贴 | 端到端可用 |
| **P2** | 分类 / 置顶 / 清理 / 敏感检测 / 配置项 | 各项单测覆盖 |
| **P3** | 图片（需新增 DIB→PNG） | 单独评审 |

**P0 的验收标准就是用户这次的要求**：复制若干条 → 重启电脑 → 历史仍在。

---

## 12. 风险

| # | 风险 | 现状 | 应对 |
|---|---|---|---|
| R1 | 双重监听：`collecttext` 子进程与 `msgwin` 同时注册 | **未验证** | P0 首件事实测；冲突则让 collecttext 让出 |
| R2 | 命令框未就绪时 `post_results` 被丢弃 | **未验证** | P1 实测；加就绪等待 |
| R3 | 粘贴时序：命令框关闭 → 焦点回归 → 发 ^V | **未验证** | P1 实测 |
| R4 | 压缩时断电 | 用 MoveFileEx 原子替换 | P0 单测构造场景 |
| R5 | 手写 secrets 匹配漏报 | 无 regex 依赖 | 用 EcoPaste 测试数据做回归 |
| R6 | 主循环每轮 `GetClipboardSequenceNumber` | 微秒级 | 若实测有影响降到 100ms |

---

## 13. 与 EcoPaste 的对照（已采纳 / 不采纳）

| EcoPaste 做法 | 本方案 |
|---|---|
| 回环抑制 `guard.rs:46-84` | ✅ 采纳（§3.2） |
| 去重 `items.rs:50-83` | ✅ 采纳（§4） |
| 超限整条丢弃 `ingest.rs:176-178` | ✅ 采纳 |
| 置顶/收藏不清 `items.rs:325-342` | ✅ 采纳（§6） |
| 敏感检测 `secrets.rs` | ✅ 采纳思路，改为零依赖手写（§5） |
| SQLite + FTS5 | ❌ 不采纳：零依赖优先，JSONL + 内存索引足够 500 条量级 |
| 后台定时清理 60s tick | ✅ 采纳（内建模块有线程，不再受限，§6） |
| 图片落盘 + 缩略图分片 | ⏸ P3 再做 |
