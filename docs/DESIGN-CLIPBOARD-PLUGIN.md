# 设计：剪贴板历史插件（clipboard）+ 引擎监听能力

> ⛔ **已废弃（2026-12-04）** —— 本方案的「Lua 插件」形态不可行：
> 监听、回环抑制、敏感检测（Lua 无正则）、定时清理（Lua 无定时器）、多格式 UI
> 均超出 Lua 能力边界。已改为 **Rust 内建模块**，见 [DESIGN-CLIPBOARD.md](./DESIGN-CLIPBOARD.md)。
> 本文保留仅作决策轨迹与能力层分析参考。

> 状态：**设计稿，未实现**
> 日期：2026-12-04
> 前置阅读：`docs/HANDOFF-LUA-PLUGIN.md`、`docs/DESIGN-LUA-PLUGIN.md`
> 设计蓝本：[EcoPaste](https://github.com/EcoPasteHub/EcoPaste)（Rust/Tauri，Apache-2.0）的数据模型；
> 功能参照 [CopyQ](https://github.com/hluk/CopyQ)（GPL-3.0）与 [Ditto](https://github.com/sabrogden/Ditto)（GPL-3.0）。

## 0. 一句话方案

**引擎只回答「剪贴板变了吗、内容是什么」，插件负责其余全部。**

监听复用已有的 `msgwin` 隐藏消息窗口，零新增线程；插件侧只用现成的
`kf.suggest` / `kf.clipboard.write` / `kf.send.keys` / `kf.fs`，业务逻辑全部落在
**不依赖 kf 的纯 Lua 模块**里。

---

## 1. 设计目标与约束

| 目标 | 本方案的落点 |
|---|---|
| 模块化 | 三层：L0 平台层（Rust）/ L1 领域层（纯 Lua）/ L2 编排层（Lua + kf） |
| 易维护 | L1 模块单一职责、零全局状态、可单独喂用例；引擎侧改动集中在 3 个文件 |
| 可移植 | L1 纯 Lua 不引用任何 `kf.*`，可在标准 Lua 5.4 解释器下直接跑；换宿主只需重写 L2 |
| 低耦合 | 引擎不下发业务语义（不分类、不排序、不去重）；插件不碰任何 Win32 API |

**硬约束（已核实）**：

1. 沙箱能力受限：`os` / `io` / `package` / `dofile` / `loadfile` / `coroutine` 被**显式移除**
   （`luahost.rs:263-267`）；`debug` / `ffi` 因 `Lua::new()` 只装 `StdLib::ALL_SAFE` 而**默认未加载**
   （`luahost.rs:194`，有断言测试 `debug_library_is_absent_by_default`）。
   文件读写只能走 `kf.fs`（`luahost.rs:817-901`）。
2. `kf.fs` 只接受**相对文件名**，落在 `<插件目录>/../<plugin_id>_data/`，禁传路径分隔符与 `..`。
3. Lua 沙箱**没有正则库**，只能用 Lua 原生模式匹配（`string.match`）——现有插件全部如此。
4. `kf.suggest.show` 的载荷上限 **4 MiB**（`kf-core/src/resultpayload.rs:45`），超限静默丢弃。
5. `kf.suggest.on_query` 的回调**只在检索词变化时**触发（`esearchcmd.rs:277-295`），
   **不是**周期性 tick，不能拿来当轮询用。
6. Lua 对象是 `Rc<RefCell<>>`（非 `Send`），**只能在主循环线程上调用**。

---

## 2. 分层架构

```
┌─────────────────────────────────────────────────────────────┐
│ L2 编排层（Lua）  actions.lua                                │
│   on_change → 取快照 → 分类 → 去重 → 落盘                     │
│   检索    → 读盘 → 过滤 → 排序 → kf.suggest.show             │
│   选中    → kf.clipboard.write → kf.send.keys("^v")          │
└───────────────┬──────────────────────────────┬──────────────┘
                │ kf.clipboard.on_change       │ kf.suggest / kf.fs
┌───────────────▼──────────────────────────────▼──────────────┐
│ L1 领域层（纯 Lua，零 kf 依赖，可在标准 Lua 下单测）           │
│   classify.lua  model.lua  rank.lua  render.lua              │
└───────────────▲─────────────────────────────────────────────┘
                │ 只被 L2 调用，不反向依赖
┌───────────────┴─────────────────────────────────────────────┐
│ L0 平台层（Rust，引擎）                                       │
│   msgwin.rs     收 WM_CLIPBOARDUPDATE（复用现有隐藏窗口）      │
│   clipwatch.rs  脏标记 → 主循环消费 → 读剪贴板 → 派发 Lua      │
│   luahost.rs    挂载 kf.clipboard.on_change / snapshot / seq  │
└─────────────────────────────────────────────────────────────┘
```

**依赖方向严格单向**：L2 → L1 → （无）。L1 不知道 `kf` 存在。

---

## 3. 引擎侧改造

### 3.1 为什么复用 `msgwin` 而不是新建窗口

`msgwin.rs` 已经是**常驻隐藏窗口**（`WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`，
`msgwin.rs:126-142`），自带独立线程与 `GetMessageW` 消息泵（`msgwin.rs:146-151`），
且 `wndproc` 目前只处理 `0x409`、其余走 `DefWindowProcW`（`msgwin.rs:162-181`）。

`AddClipboardFormatListener` 只需要一个 `HWND`——这个窗口就是现成的宿主。
**零新增窗口、零新增线程。**

> `collecttext.rs` 的监听**不能直接复用**：它绑在一个 `WS_OVERLAPPEDWINDOW | WS_VISIBLE`
> 的可见窗口上（`collecttext.rs:376-401`），且是独立子进程（`main.rs:1753`、`winexec.rs:2737`）。
> 它没有读失败重试（`on_clipboard_update` 读不到就 `return`，`collecttext.rs:175-178`）。

### 3.2 新增 API 契约

```lua
-- 全部挂在既有的 kf.clipboard 表上（不新建命名空间，向后兼容）
kf.clipboard.write(text) -> boolean     -- 【已存在】写剪贴板
kf.clipboard.seq() -> integer           -- 【新增】当前剪贴板序号，无权限
kf.clipboard.hash(text) -> string       -- 【新增】去重/回环抑制共用的内容指纹，无权限
kf.clipboard.snapshot() -> table|nil    -- 【新增】读当前剪贴板，权限 clipboard
kf.clipboard.on_change(fn)              -- 【新增】注册变化回调，权限 clipboard

-- 另需一个新命名空间（见 §4.5 约束二）
kf.commandbox.open()                    -- 【新增】打开命令框并投递候选，无权限
```

`snapshot()` 返回：

```lua
{
  seq   = 123456,        -- GetClipboardSequenceNumber 的当前值
  kind  = "text",        -- v1 只有 "text"；"image"/"files" 预留
  text  = "复制的原文",   -- kind=="text" 时非空
  bytes = 42,            -- UTF-8 字节数（调用方据此决定是否截断）
}
```

`on_change(fn)` 的 `fn` 签名：`fn(snapshot)`。**在主循环线程上调用**，
与 `kf.suggest.on_query` 同一条线程、同一套隔离规则。

**权限**：全部映射到既有 `Permission::Clipboard`（`apibridge.rs:116`），
插件 `plugin.json` 写 `"clipboard"` 即可。**权限词表无需改动。**

### 3.3 文件级改动清单

| 文件 | 改动 | 说明 |
|---|---|---|
| `kf-engine/src/msgwin.rs` | +约 15 行 | `spawn()` 里 `AddClipboardFormatListener(hwnd)`；`wndproc` 加 `WM_CLIPBOARDUPDATE` 分支，只调 `clipwatch::mark_dirty()` |
| `kf-engine/src/clipwatch.rs` | 新建，约 260 行（含单测） | 脏标记、快照缓存、读失败重试状态机、回调注册表、**写回回环抑制（guard）** |
| `kf-engine/src/luahost.rs` | +约 140 行 | 挂载 `seq` / `snapshot` / `on_change`；沿用 `QUERY_CALLBACKS` 的 `RegistryKey` 模式；另挂 `kf.commandbox.open()` |
| `kf-engine/src/main.rs` | +约 5 行 | 主循环每轮调 `clipwatch::poll()` 并派发 Lua 回调 |

> 行数是**粗估**，需 PoC 后复核。上一版设计曾给出「150-250 行」的精确说法，那没有依据。

### 3.4 关键时序

```
用户 Ctrl+C
   │
   ▼
[msgwin 线程] wndproc(WM_CLIPBOARDUPDATE)
   │  clipwatch::mark_dirty()        ← O(1)，只写一个 AtomicU64
   │  🔴 绝不在这里读剪贴板：OpenClipboard 可能阻塞数百 ms，会把消息泵卡住
   ▼
[主循环] 每轮 clipwatch::poll()
   │  ① 若 seq 未变 → 直接返回（GetClipboardSequenceNumber 是微秒级，不占剪贴板）
   │  ② 若在读重试冷却期 → 跳过
   │  ③ 读剪贴板（read_clipboard_text）
   │     失败 → 记 attempt+1，下次 poll 再试（最多 3 次，间隔 15/35/75ms 累计）
   │     成功 → 生成 snapshot，清空重试状态
   ▼
[主循环] 遍历 on_change 回调 → 逐个切 kf 表 → 调 Lua
   │  🔴 与 fire_query_callback 完全同构，复用同一套「切 kf → 调用 → 还原」逻辑
   ▼
[Lua] actions.on_change(snapshot)
          classify → model.hash → store.upsert → （可选）kf.ui.tip
```

**为什么重试放在主循环而不是 wndproc**：主循环不能 `sleep`（会卡键盘钩子），
所以用「记录下次可尝试时间」的状态机代替阻塞重试。这是 `collecttext.rs` 缺失的一环。

### 3.5 🔴 写回回环抑制（最容易漏掉的一环）

**问题**：插件把历史条目写回剪贴板时，这次写入本身会触发 `WM_CLIPBOARDUPDATE`，
监听把它当成一次「用户刚复制」再次入库 —— 历史里凭空多出一条刚粘贴过的记录，
`count` 虚增，严重时形成「粘贴 → 记录 → 再粘贴」的自反馈。

这是剪贴板管理器的**必备能力**，不是可选优化：EcoPaste 的 `AGENTS.md` 把
「监听回环抑制」明确列在「必须在 Rust 实现」清单里。

**EcoPaste 的做法（`guard.rs`，104 行）**：

- 写回**之前**调 `guard.suppress(content_hash)`，把将要写入内容的指纹登记进待定表；
- 监听回调读到内容后调 `guard.should_skip(hash)`，命中则跳过本次入库并**消费掉**登记；
- 登记带 **2 秒 TTL**（`SUPPRESS_TTL`），过期自动清理；
- 支持**多个待定指纹**：`write.rs:63-84` 写富文本时会同时写入纯文本回退，
  两个表示各登记一次（`write_text` 里的 `suppress` 出现两处）；
- 用 `content_hash` 而非布尔标记：避免「写回事件还没到，先来了一次真实复制」被误吞。

**KeyFlux 对应设计**：

| 项 | 做法 |
|---|---|
| 实现位置 | **引擎侧**（`clipwatch`），因为监听在引擎，Lua 拿不到原始事件 |
| 触发点 | `kf.clipboard.write(text)` 内部先 `guard.suppress(hash)` 再写 |
| 匹配 | 监听读到的内容同样算 `hash`，命中待定表则整条跳过（不进 Lua 回调） |
| 哈希算法 | **必须与 Lua 侧去重哈希一致**，否则 guard 永远匹配不上 → 需引擎与插件共用同一算法 |
| TTL | 2 秒（照 EcoPaste），足够覆盖写回→事件到达的延迟 |

> ⚠ **哈希一致性是个陷阱**：如果 Lua 侧用 FNV-1a、引擎侧用别的算法，`guard` 的
> `should_skip` 永远返回 false，回环问题照旧存在但**不会报错**。
> 解决方案二选一：① 引擎把 `content_hash` 计算暴露成 `kf.clipboard.hash(text)`，两边同源；
> ② 或者 guard 改按「原文比对」而不是哈希（内存里存待定原文，2 秒内最多几十字节~64KB，可接受）。
> **推荐 ①**，因为插件去重也需要同一个哈希。

---

## 4. 插件侧结构

### 4.1 文件清单

```
plugins/examples/clipboard/          ← 唯一手改点
├── plugin.json
├── main.lua                          ≤ 30 行：只 require + kf.action 注册
└── lua/
    ├── config.lua                    配置读取与默认值（纯）
    ├── classify.lua                  文本子类型判定（纯）
    ├── model.lua                     条目构造 / 校验 / FNV-1a 哈希（纯）
    ├── rank.lua                      过滤与排序（纯）
    ├── render.lua                    条目 → {title, sub}（纯）
    ├── store.lua                     JSONL 读写 + 裁剪（依赖 kf.fs）
    └── actions.lua                   动作编排（依赖 kf.*）
```

### 4.2 模块职责与依赖

| 模块 | 职责 | 依赖 | 可单测 |
|---|---|---|---|
| `classify.lua` | url / email / color / path / code 判定 | 无 | ✅ 纯函数 |
| `model.lua` | 构造条目、字段校验、FNV-1a 32 位哈希 | 无 | ✅ 纯函数 |
| `rank.lua` | 置顶优先 → 命中次数 → 时间倒序；关键词过滤 | 无 | ✅ 纯函数 |
| `render.lua` | 条目 → `{title, sub}`；时间人性化、长度截断 | 无 | ✅ 纯函数 |
| `store.lua` | JSONL 追加写、全量读、按 `maxEntries` 裁剪 | `kf.fs` | ⚠️ 需桩 |
| `actions.lua` | 编排：on_change / 检索 / 选中粘贴 / 清空 | 上列 + `kf.*` | ⚠️ 需桩 |
| `main.lua` | 装配与注册 | `actions` | ❌ |

**`classify` 不用正则**：Lua 模式匹配没有 `(?i)`、没有 `\u{4e00}-\u{9fa5}` 区间。
实现方式：先 `lower()` 统一大小写，再用 `string.match` 的字符类；中文邮箱用显式
范围判断（逐字节码位比较），不用模式区间。

### 4.3 数据模型

```lua
-- 一条历史
{
  id      = "20261204T0952-0007",  -- 时间 + 序号，天然有序且可读
  kind    = "text",                 -- v1 只有 text
  sub     = "url",                  -- url|email|color|path|code|nil
  hash    = 3141592653,             -- FNV-1a 32 位（Lua number 精确表示 int32）
  text    = "https://example.com",  -- v1 上限 64 KiB，超出整条丢弃（同 EcoPaste）
  bytes   = 19,
  created = 1796348433,             -- unix 秒，来自 kf.now()
  count   = 3,                      -- 重复命中次数
  pinned  = false,
}
```

**存储格式：JSONL（每行一条 JSON）**，文件名 `history.jsonl`。

选 JSONL 而非单个 JSON 数组的理由：

- **追加写 O(1)**：复制一次只 append 一行，不用重写整个文件。
- **崩溃安全**：最多丢最后半行，前面的历史完好；数组格式则可能整体损坏。
- **可流式读**：逐行 `gmatch("[^\n]+")`，不需要先拼出完整数组。
- **天然时间序**：文件行序即写入序。

**裁剪**：超过 `maxEntries` 时重写一次文件，保留「全部 pinned + 最近 N 条」。
这是唯一需要全量写的场景，且频率极低（每 N 次复制才触发一次）。

> ⚠ **与 EcoPaste 的差异（能力所限，必须接受）**：EcoPaste 的 `cleanup.rs:21-42` 起了一个
> **后台定时任务**（60 秒 tick，按用户设定的 `retention` + `maxCount` 双维度清理，
> 且 `items.rs:325-342` 的 SQL 里 `is_pinned = 0 AND is_favorite = 0` 保证置顶/收藏永不被清）。
> **Lua 插件没有定时器**，无法做后台清理。本方案只能「写时裁剪 + 查询时顺带检查」，
> 因此**「按时间过期」只能延迟生效**（下一次写入或打开历史时才清）。这是必须告知用户的限制。

**为什么不用 SQLite**：`kf.fs` 只有文本读写，没有 SQL 能力。EcoPaste 用 SQLite + FTS5，
检索是索引级的；本方案只能在 Lua 里顺序扫描 + `string.match`。
**性能边界**：500 条约百 KB，逐行解析在毫秒级可接受；**超过约 2000 条就会明显卡顿**，
所以 `maxEntries` 默认取 500 并由 `render` 侧限制单次展示条数。

**去重语义（照 EcoPaste `items.rs:69-83`）**：命中已有内容时**不插新行、不移动位置**，
只 `count + 1` 并刷新 `updated` 时间戳。这样「复制十次同一句话」只占一行，
而排序仍按 `pinned → count → created` 决定。

### 4.4 plugin.json 要点

```json
{
  "id": "clipboard",
  "entry": { "kind": "lua", "file": "main.lua" },
  "permissions": ["clipboard", "run", "settings"],
  "provides": {
    "actions": [
      { "id": "search", "label": "搜索剪贴板历史", "kind": "plugin" },
      { "id": "clear",  "label": "清空剪贴板历史", "kind": "plugin" }
    ]
  },
  "settings": [
    { "key": "maxEntries", "type": "number", "default": "500" },
    { "key": "maxTextBytes", "type": "number", "default": "65536" },
    { "key": "retentionDays", "type": "number", "default": "30" },
    { "key": "excludeSensitive", "type": "bool", "default": "true" }
  ]
}
```

- **`clipboard` 不是窄权限**：`Permission::Clipboard` 映射到 `Namespace::Selection`
  （`apibridge.rs:116`），意味着申请它会**同时**拿到 `kf.selection.get_text`
  和 `kf.clipboard.write`。三者本就是同一份底层数据的三个入口。
- **`run` 是「完全信任」级别**：`Permission::Run` 一次授予 `Run` + `Send` 两个命名空间
  （`apibridge.rs:119`），而 `luahost.rs:619-636` 明确写着「run 权限 = 任意代码执行
  = 完全绕过所有其他沙箱限制」。为了粘贴必须申请它，但用户授权时应知情。
- `settings` 映射到 `Namespace::Config`（`apibridge.rs:121`），`kf.config.get` 靠它。
- **`provides.actions` 只是清单展示**：动作能否被调用取决于 `main.lua` 里的
  `kf.action(id, fn)` 运行时注册（`pluginmgr.rs:531` `register_action`），两者需手工保持一致。
  `everything_search` 就是反例：它没有 `provides.actions`，却在 `main.lua:25-29` 注册了三个动作。

### 4.5 交互形态（含两个必须先解决的架构约束）

**不做独立窗口**。剪贴板历史通过**显式动作**进入，不靠输入前缀自动接管。

```
用户给 clipboard.search 绑定热键（或从动作列表执行）
   → actions.search() 读全量历史 → rank 排序 → kf.suggest.show（全部条目）
   → 用户 ↑↓ 选择 → 回车 → clipboard.write + send.keys("^v") → 粘贴到前台应用
```

#### 🔴 为什么不能靠「输入 cb 前缀」自动触发

`everything_search/main.lua:21-23` **无条件**注册了 `kf.suggest.on_query`，
`refresh(text)` 不判任何前缀，直接查 Everything 并 `suggest.show`。

而 `fire_query_callback` 按注册顺序遍历**所有**插件的回调（`luahost.rs:3463-3518`），
每个回调都能调 `suggest.show` → `post_results`；多个插件同时投递时**后投递的覆盖先投递的**。

所以第二个注册 `on_query` 的插件与 `everything_search` 必然互相覆盖 ——
用户输入任何字符，两边都在抢同一个候选列表。这是当前架构的既有限制。

**P1 的代价**：进入列表后不能再打字过滤（输入会被 everything_search 接管）。
对「最近 20 条里挑一条」的典型场景够用。

#### 🔴 第二个约束：命令框没打开时 `suggest.show` 静默失败

`kf.suggest.show` 的实现只是 `commandbox::post_results`（`luahost.rs:1138`），
注释明写「命令框不在跑时投递会静默失败（已有行为）」（`luahost.rs:1085-1086`）。

而动作是由键盘钩子经 `arx.try_recv()` → `run_action_by_id` 执行的（`main.rs:2472-2494`），
**这条路径不保证命令框处于打开状态**。Lua 能力层也没有任何「打开命令框」的接口
（`luahost.rs` 中 `commandbox` 只出现在两处 `post_results` 调用）。

> **考虑过但排除了的捷径**：引擎有 CLI 子命令 `--commandbox <find|show|hide|cancel|activate|ime>`
> （`subcommands.rs:92-139`），理论上插件可用 `kf.run.program` 调 `--commandbox show` 唤起。
> 但两点使其不可靠：① `show()` 走 `PostMessageW`（异步，`commandbox.rs:107-116`），且注释明确
> 「find 不需要命令框已在运行；**其余都需要**」；② `kf.run.program` 是「启动后立即返回」
> （`winexec.rs:2723`），Lua 侧没有 sleep，无法等命令框就绪再 `suggest.show`。
> 结论：这条捷径只能在引擎侧（Rust）写轮询，不如直接加一个 `kf.commandbox.open()` 干净。

**因此 P1 必须二选一**：

| 做法 | 说明 | 代价 |
|---|---|---|
| A. 限定在命令框内使用 | 用户先唤起命令框，再从动作列表触发 `clipboard.search` | 零改动，但少一步就看不见东西 |
| B. P0 增加 `kf.commandbox.open()` | 动作先开框并进入插件模式，再 `suggest.show` | 引擎约 +50 行，需处理与现有搜索会话的互斥 |

**推荐 B**：否则「按热键看历史」这个最自然的用法直接不可用。

**P2 若要输入即过滤**，需引擎补「候选归属」机制，两种可选：

| 方案 | 做法 | 代价 |
|---|---|---|
| `exclusive` 令牌 | `suggest.show(items,{exclusive=true})` 后，`fire_query_callback` 只发给持有者 | 引擎约 +40 行；需定义释放时机（选中 / Esc / 超时） |
| 前缀路由 | `plugin.json` 声明 `queryPrefix`，引擎按前缀只发给匹配插件 | 引擎约 +60 行 + 清单 schema 变更 |

推荐 `exclusive`：不改清单格式，且对「任何插件临时接管候选」都通用。

理由：KeyFlux 是「唤出命令框 → 输入 → 执行」的形态，另开常驻窗口会与
`quick_switch` 的浮层、命令框焦点管理冲突，也违背它「低侵入」的定位。

---

## 5. 测试策略

| 层 | 方式 | 覆盖点 |
|---|---|---|
| L1 纯函数 | 标准 Lua 5.4 解释器直接跑断言脚本 | classify 五类判定、model 哈希与校验、rank 排序、render 截断 |
| L1（宿内） | 复用 `luahost::tests` 的 `run_script` 模式 | 同上，但验证在真实沙箱下也能跑通 |
| L0 Rust | `cargo test` 单测 | `mark_dirty` / `poll` 状态机、重试冷却、4 MiB 上限、回调隔离（两个插件都注册都要被调） |
| 契约 | `real_plugins.rs` 动态扫描 | 新插件权限词表合法性（已自动纳入，无需改测试） |
| 端到端 | 手工 | 复制 → 触发 `clipboard.search` 动作 → 出现条目 → 选中 → 粘贴正确；重复复制不产生重复条目 |

**不引入 Lua 测试框架**：项目当前没有 Lua 测试基础设施（Makefile 无 lua 目标），
引入会成为新的维护负担。纯函数用「Rust 测试里内嵌 Lua 断言」的方式跑，
与现有 `lua_e2e_tests` 一致。

---

## 6. 分期落地

| 期 | 内容 | 验收 |
|---|---|---|
| **P0** | 引擎：`msgwin` 挂监听 + `clipwatch` 脏标记/重试/**回环抑制** + `kf.clipboard.on_change/snapshot/seq/hash` + `kf.commandbox.open()`（见 §4.5 约束二） | Rust 单测全绿；手工验证能收到复制事件；**写回后不新增记录**；动作能唤起命令框并显示候选 |
| **P1** | 插件 MVP：纯文本捕获 + JSONL 存储 + 动作触发检索 + 选中粘贴 | 端到端可用；重复复制去重正确 |
| **P2** | 分类（url/email/color/path）+ 置顶/收藏 + 条数裁剪 + 设置项 | L1 单测覆盖五类判定 |
| **P3** | 图片（需新增 `kf.clipboard.read_image` + 缩略图存储） | 单独评审，成本未量化 |

**P0 必须先做**：没有监听，`selection.get_text` 只能读到「此刻的剪贴板」，
无法区分「用户刚复制」与「剪贴板一直是这个内容」，插件价值不成立。

---

## 7. 风险与未决项

| # | 风险 | 现状 | 应对 |
|---|---|---|---|
| R1 | **双重监听冲突**：`collecttext` 子进程与 `msgwin` 同时注册 `AddClipboardFormatListener` | **未验证** | P0 首件事：开两个监听器实测是否互相干扰；若冲突，改为 `collecttext` 启动时让出 |
| R2 | 剪贴板被其他程序占用导致读失败 | 已知（`winexec.rs:272` 注释） | 主循环重试状态机（3 次 / 15-35-75ms 累计） |
| R3 | 敏感内容（私钥 / API token / JWT）被记录 | **Lua 无法实现**：EcoPaste 的 `secrets.rs` 用 5 类 Rust 正则（私钥块、前缀 token、AWS key、JWT、带字段名赋值），Lua 无正则库 | **必须在引擎侧做**：在 `clipwatch` 产出 snapshot 前调用等价检测，命中则要么整条不上抛、要么在 snapshot 里带 `is_sensitive=true` |
| R10 | 回环抑制失效：引擎与 Lua 的哈希算法不一致 → guard 永远匹配不上，且**不报错** | 设计上已识别（§3.5） | 用 `kf.clipboard.hash()` 让两边同源；P0 必须加「写回→监听」的负向测试（断言不该新增记录） |
| R4 | 大文本撑爆 4 MiB 载荷 | 已知上限 | `render` 侧按 `maxTextBytes` 截断；`suggest.show` 返回 `false` 时记日志 |
| R5 | 主循环每轮调 `GetClipboardSequenceNumber` 的开销 | 未实测 | 该 API 不占剪贴板、无系统调用开销；若实测有影响，降频到 100ms |
| R6 | `on_change` 回调里做重活拖慢主循环 | 与 `on_query` 同类风险 | L1 全为纯函数（微秒级）；`store.write` 为一次文件追加，可控 |
| R7 | **候选列表被 `everything_search` 覆盖**：两个插件的 `suggest.show` 互相顶掉 | 已知（`main.lua:21-23` 无条件接管 + `luahost.rs:3463-3518` 顺序遍历） | P1 用显式动作绕开；P2 加 `exclusive` 令牌 |
| R8 | 粘贴时序：`send.keys("^v")` 只入队，命令框关闭与焦点回归的先后未验证 | **未验证** | P1 实测；必要时在动作里先 `kf.ui.tip` 占位再发送 |
| R9 | **命令框未开时 `suggest.show` 静默失败**：动作走钩子路径，不保证命令框在 | 已知（`luahost.rs:1085-1086`） | P0 增加 `kf.commandbox.open()`（见 §4.5 约束二） |

---

## 8. 与既有架构的一致性

| 既有约定 | 本方案如何遵守 |
|---|---|
| 入口要薄（`quick_switch/main.lua` 的注释） | `main.lua` ≤ 30 行，只做装配 |
| 查询与显示分离（`kf.everything.query` vs `kf.suggest.show`） | `snapshot()` 只取数据，`suggest.show` 只画 |
| 回调在主循环、不在钩子线程（`luahost.rs:1182-1184`） | `on_change` 同样只在主循环派发 |
| 每插件独立回调（`QUERY_CALLBACKS` 的 Vec + RegistryKey，互不覆盖） | 复用同一套注册表结构 |
| ⚠ 但**候选投递**会互相覆盖：后 `show` 的顶掉先 `show` 的 | 见 §4.5，P1 用动作触发绕开 |
| 插件唯一手改点 `plugins/examples/<id>`（`Makefile:193`） | 新插件只写这一处，`make sync-plugin-mirror` 自动同步 |
| 目录名必须等于 manifest.id（`sync_plugins.rs:183-202`） | `clipboard` 两侧一致 |
| 不引入新工具链 | 不引入 Lua 测试框架；沿用 Rust 内嵌 Lua 测试 |

---

## 9. EcoPaste 源码精读结论

> 精读基线：`EcoPasteHub/EcoPaste` 浅克隆（725 文件，4.27 MB），
> 2026-12-04 读取 `src-tauri/src/clipboard/` 与 `src-tauri/src/db/` 全部核心模块。

### 9.1 精读范围（实际读过的文件与行数）

| 文件 | 行数 | 关注点 |
|---|---|---|
| `clipboard/ingest.rs` | 795 | 入库编排、超限判定、摘要截断、敏感标记 |
| `db/items.rs` | 1184 | `content_hash`、upsert 去重、清理 SQL、排序 |
| `clipboard/watcher.rs` | 502 | OS 监听、120ms 轮询（macOS）、读失败重试、暂停开关 |
| `clipboard/storage.rs` | 393 | 图片落盘、hash 分片目录、懒生成缩略图 |
| `clipboard/write.rs` | 311 | 写回剪贴板、逐类型调用 `guard.suppress` |
| `clipboard/detect.rs` | 265 | url/email/color/path 子类型判定（Rust regex） |
| `clipboard/cleanup.rs` | 173 | 后台清理任务、retention + maxCount |
| `clipboard/secrets.rs` | 148 | 5 类高置信密钥检测 |
| `clipboard/guard.rs` | 104 | **写回回环抑制**（content_hash + 2s TTL） |
| `clipboard/payload.rs` | 32 | 载荷类型定义（Text/Image/Files） |
| `db/models.rs` | 250 | `ClipboardItem` 字段与注释 |

### 9.2 已采纳的设计（本方案沿用）

| 设计 | EcoPaste 出处 | 本方案落点 |
|---|---|---|
| 写回回环抑制：content_hash + TTL 待定表 | `guard.rs:46-84`、`write.rs:63-84` | §3.5（引擎侧） |
| 去重：`hash(kind:content)`，命中则 `use_count+1` 不插新行 | `db/items.rs:50-83` | §4.3 去重语义 |
| 超限整条丢弃（不截断） | `ingest.rs:176-178, 291-300` | §4.3 text 字段注释 |
| 置顶/收藏永不被清理 | `db/items.rs:325-342`（SQL 带 `is_pinned = 0 AND is_favorite = 0`） | §4.3 裁剪说明 |
| 子类型只在纯文本上判定，顺序 url > email > color > path | `detect.rs:1-3, 55-75` | §4.2 classify |
| 数据与代码分离（数据目录在插件目录之外） | EcoPaste 用 app_local_data；KeyFlux `kf.fs` 同思路 | §1 硬约束 2 |

### 9.3 明确不采纳 / 无法采纳的（附理由）

| EcoPaste 做法 | 为什么本方案不能照搬 |
|---|---|
| **SQLite + FTS5 全文索引** | `kf.fs` 只有文本读写，无 SQL、无 FTS。→ JSONL + Lua 顺序扫描，超 2000 条会卡（§4.3） |
| **后台定时清理（60s tick）** | Lua 插件**没有定时器**，无法后台跑。→ 写时裁剪 + 查询时顺带检查，时间过期只能延迟生效（§4.3） |
| **Rust regex 做 5 类敏感检测** | Lua 无正则库。→ 必须在引擎侧（Rust）实现（§7 R3） |
| **Rust regex 做 url/email/color 识别** | 同上。→ 用 Lua 原生模式重写，中文邮箱需显式码位判断（§4.2） |
| **图片原图 + 缩略图 + hash 分片** | 能力不存在（无 `read_image`），且 v1 不做图片。→ P3 再议（§6） |

### 9.4 一个容易看漏的细节

`db/models.rs` 里 `summary` 字段注释写「最多 512 字符」，但实际常量是
`ingest.rs:25` 的 `SUMMARY_MAX_CHARS = 256`。**注释与实现不一致，以常量为准**。
本方案的 `render.lua` 取 256。

这条本身不重要，但它说明：**读注释不等于读实现**。EcoPaste 是一个维护良好的项目，
仍会出现注释滞后；设计文档引用别人的结论时，必须落到常量/函数体，不能停在注释。
