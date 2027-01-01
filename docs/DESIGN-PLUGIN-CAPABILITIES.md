# 插件能力扩展设计方案：取词 / HTTP / 长文本 UI

> 🔴 **历史文档**：Lua 运行时已于 2026-12-12 移除，文中 `luahost.rs` / `kf.*` /
> `.lua` 插件路径均已不存在；现行插件架构见 [PLUGIN-ARCHITECTURE.md](./PLUGIN-ARCHITECTURE.md)
> 与 [PLUGIN-MIGRATION.md](./PLUGIN-MIGRATION.md)。

日期：2026-12-04
状态：历史设计稿（Lua 时代记录）
目标：让划词翻译这类功能可以真正做成插件，同时不破坏现有架构的模块化与低耦合。

---

## 0. 先说清楚"现状"

### 0.1 三条限制的真实性（实测核对）

| # | 限制 | 结论 | 代码依据 |
|---|---|---|---|
| ① | 取词只能读剪贴板 | ✅ **属实，但不是缺口** | `luahost.rs:489` `read_clipboard_text()`；注释 `luahost.rs:472-473` 明说"发 Ctrl+C 再等剪贴板…M4 暂不提供" |
| ② | 没有 HTTP 能力 | ✅ **属实** | `apibridge.rs:114-123` 全部命名空间只有 Selection/Window/Run/Send/Config/Events/Paths |
| ③ | 画不了长文本窗口 | ✅ **属实** | `luahost.rs:466` 只有 `kf.ui.tip`（单行）；`kf.suggest` 只能投候选列表 |

**关于①的重要澄清**：引擎自己取词用的也是剪贴板 ——
`selection_platform.rs:11` 写明 `send_copy` = `SendInput` 发 Ctrl+C，
`poll_snapshot` = `clipboard_win::snapshot`。
所以这不是"插件拿不到引擎能拿到的东西"，而是"插件缺一个 `capture()` 入口"。

### 0.2 已有的可复用范式（关键）

**`kf.ui.tip` 已经解决了"插件回调拿不到主循环状态"的问题**，值得照抄：

```
luahost.rs:462    tiptqueue::push(msg)        ← Lua 侧只投队列
main.rs:3830      for text in tiptqueue::take() ← 主循环取走并显示
```

`tiptqueue.rs` 的设计要点（直接引用其文档）：
- `try_lock`，拿不到锁就丢弃 —— **插件回调跑在主循环里，等锁就是死锁**
- 有上限 `MAX_PENDING = 8`，超出丢弃 —— 积压比丢几条更糟

**这个"投递 + 主循环消费"模式是本次设计的地基。**

---

## 1. 模块划分

三个能力互不依赖，各自独立成模块：

```
kf-core/                          ← 纯逻辑，无 Win32，可在任意平台单测
├── selection_capture.rs   [新]   取词的状态机（快照→Ctrl+C→轮询→还原）
├── httpclient.rs          [新]   请求构造 + 白名单校验 + 响应裁剪
└── panelmodel.rs          [新]   中立的面板数据模型（标题/正文/按钮/滚动）

kf-engine/
├── selectionhost.rs       [新]   selection_capture 的 Win32 绑定
├── httphost.rs            [新]   ureq 传输 + 后台线程 + 结果队列
├── panelqueue.rs          [新]   面板请求队列（照抄 tiptqueue 模式）
└── luahost.rs             [改]   只做 Lua ↔ Rust 值转换与权限判定
```

**分层理由**（与现有 `translate` 的切法一致）：
`kf-core/translate.rs`（纯逻辑）↔ `kf-engine/translatehost.rs`（传输）。
同样的切法让 httpclient 能测白名单、selection_capture 能测状态机，
都不需要真实网络或真实键盘。

---

## 2. 逐项设计

### 2.1 取词：`kf.selection.capture()`

**接口**
```lua
local text = kf.selection.capture()   -- 成功返回字符串；失败返回 nil, err
```

**实现**：直接复用现成的 `kf_core::selection_platform::get_selection()`，
它已经封装了"快照→清空→Ctrl+C→轮询→还原"全套（`selection_platform.rs:89-98`）。

**关键约束（必须处理）**
- `get_selection` 会**改动用户剪贴板**（虽然会还原），耗时 **0.4-0.6s**
- 绝不能在主循环里同步调用 —— 会卡住所有热键
- 所以走**后台线程 + 结果回调**，与 `kf.ui.tip` 的队列模式同构

**新接口形态**
```lua
-- 异步：立即返回，结果通过回调送达
kf.selection.capture_async(function(text, err)
  if err then kf.ui.tip("取词失败: " .. err) return end
  kf.ui.tip(text)
end)
```

**权限**：复用现有 `Namespace::Selection`，不新增命名空间。

**代价**：约 150 行（含回调注册、线程、结果队列、超时）。

---

### 2.2 HTTP：`kf.http.post()`

**接口**
```lua
kf.http.post_async(url, body, opts, function(resp, err) ... end)
-- opts = { headers = {["Content-Type"]="application/json"}, timeout_ms = 8000 }
```

**为什么必须异步**：主循环 5ms/轮（`main.rs:3864`）。同步 HTTP 必然卡键。

**安全模型（这是真正的难点）**

现有设计铁律：「危险能力全是 Rust 函数，权限检查在那里」（源自已废弃的 Lua 设计文档，该文档已于 2026-12-12 随运行时移除而删除）。

HTTP 是**数据外泄通道**，必须比 `kf.paths` 更严：

| 防护 | 做法 | 依据 |
|---|---|---|
| 域名白名单 | 插件 manifest 声明 `httpHosts: ["api.example.com"]`，运行时校验 | 照 `kf.paths` 白名单思路，但它被伪造 AppData 绕过过（T42），所以**必须精确匹配 host，不做 contains** |
| 只允许 https | 拒绝 http（localhost 例外，供本地 mock） | 明文传输 = 直接泄露 |
| 响应大小上限 | 超过 N KB 直接截断并报错 | 防内存爆 |
| 超时 | 强制 ≤ manifest 声明值 | 防挂死 |
| 请求体上限 | 超过 N KB 拒绝 | 防被当跳板 |

**代价**：约 300 行（含白名单、后台线程、结果队列、四类上限、测试）。

---

### 2.3 长文本 UI：`kf.ui.panel()`

**这是最需要慎重的一项。**

现有 `translatewin` 的 `paint()` 签名是
`paint(hdc, ui: &model::Ui, w, h)`，`Ui` 是**翻译专用**结构
（original / translated / provider / copied_until / retranslate…）。
让插件直接用，等于把翻译的业务字段暴露给插件 —— 耦合。

**正确做法：抽一个中立模型，而不是复用翻译的**

```rust
// kf-core/panelmodel.rs
pub struct Panel {
    pub title: String,
    pub body: String,
    pub buttons: Vec<PanelButton>,   // {id, label, primary}
    pub scroll: i32,
    pub max_scroll: i32,
}
```

`translatewin` 与插件的 panel 各自**实现自己的渲染**，共享的只有绘制原语
（`round_rect` / `draw_text` / `icon`，现在在 `translatewin/paint.rs`）。

**建议：先把绘制原语抽到 `kf-engine/src/gdi/helpers.rs`**，两处共用。
这一步是纯搬迁，不改行为，可独立验证。

**接口**
```lua
kf.ui.panel({
  title = "翻译结果",
  body  = "你好，世界！",
  buttons = { {id="copy", label="复制", primary=true} },
  on_button = function(id) ... end,
})
```

**代价**：约 500 行（抽取 helpers + 新面板窗口 + 队列 + 按钮回调）。

---

## 3. 权限模型变更

```rust
// apibridge.rs 新增
pub enum Permission {
    // …现有…
    Network,   // 新增：kf.http.*
}
impl Permission {
    fn namespaces(&self) -> &[Namespace] {
        match self {
            // …
            Self::Network => &[Namespace::Network],   // 新命名空间
        }
    }
}
```

`kf.selection.capture` **不加新权限**（复用 Selection）；
`kf.ui.panel` **不加新权限**（UI 是展示，不是特权操作）。

**manifest 扩展**
```json
{
  "permissions": ["selection", "network"],
  "httpHosts": ["api.example.com"]
}
```

---

## 4. 迁移与回归策略

### 4.1 不动现有代码的保证

| 现有能力 | 是否改动 |
|---|---|
| `kf.selection.get_text` | ❌ 不改（继续读剪贴板，语义不变） |
| `kf.ui.tip` | ❌ 不改 |
| `kf.suggest.*` | ❌ 不改 |
| `translatewin` 行为 | ❌ 不改（仅搬迁绘制原语，行为等价） |
| `everything_search` / `quick_switch` | ❌ 不改 |

### 4.2 回归门禁

每项落地后必须通过：
- `kf-core` 1206 测试 + 新增测试
- `kf-engine` 315 测试 + 新增测试
- `clippy -D warnings` 全 0
- `check-plugin-mirror` in sync
- 真实插件端到端（造一个测试插件跑通，验证后删除）

### 4.3 分阶段

| 阶段 | 内容 | 可独立验收 |
|---|---|---|
| P0 | `kf.selection.capture_async` | 是：写个插件取词并 tip 出来 |
| P1 | 绘制原语搬迁到 `gdi/helpers.rs` | 是：translatewin 截图与搬迁前逐像素一致 |
| P2 | `kf.http.post_async` + 白名单 | 是：本地 mock server + 拒绝非白名单域名 |
| P3 | `kf.ui.panel` | 是：插件弹面板、点按钮回调 |

**P0 与 P2 互不依赖，可并行；P3 依赖 P1。**

---

## 5. 未验证项（明确标注）

以下我没有实测，只是设计推断，落地前必须验证：

1. `get_selection()` 在**插件回调线程**里调用的安全性 —— 它内部有 `InjectGuard`，
   但插件回调本身可能已经在某个钩子上下文里。**必须先在真机验证不会自锁。**
2. 白名单对 **IP 直连 / 重定向** 的处理 —— `ureq` 是否自动跟随重定向未确认，
   若跟随则可能绕过 host 白名单。**必须验证或显式禁用重定向。**
3. `kf.ui.panel` 与现有 `translatewin` **同时显示**时的焦点竞争 —— 两个 topmost 窗口。
4. 异步回调里再调 `kf.*` 是否安全（重入）—— 现在 `on_query` 回调就是这么用的，
   但 `capture_async` 的回调来自**另一个线程**，可能不同。

---

## 6. 结论

三条限制**都能解**，但优先级不同：

| 项 | 结论 | 理由 |
|---|---|---|
| ① 取词 | ✅ **P0，立刻可做** | 复用现成实现，风险最低，收益立竿见影 |
| ② HTTP | 🟡 **P2，需要先设计白名单** | 代码量中等，但安全模型必须先定对 |
| ③ 长文本 UI | 🟡 **P3，需要先做 P1 解耦** | 直接复用 translatewin 会把插件绑死在翻译字段上 |

**做完 P0 + P2，划词翻译就能做成插件了**（取词 + HTTP 齐备），
剩下只是"译文怎么显示"——可以先用 `kf.ui.tip` 显示短译文过渡。

---

## 7. 执行记录（2026-12-04 实更）

### 7.1 P0 已落地并端到端验证

新文件：

| 文件 | 行数 | 职责 |
|---|---|---|
| `kf-core/src/selection_capture.rs` | ~230 | 请求队列 + 结果槽 + 编号分配（纯逻辑，5 个单测） |
| `kf-engine/src/selectionhost.rs` | ~75 | 后台线程派发 + 结果回传 |

改动：`luahost.rs`（`kf.selection.capture_async` + 回调注册表）、`main.rs`（主循环 pump/drain）、`pluginhost.rs`（重载时清回调）。

**端到端实测日志**（真实生产引擎，PID 26556）：

```
· [lua] [probe] 插件已加载
· [lua] [probe] capture_async 返回: true
· [lua] [probe] 回调被调用
· [lua] [probe] 取词成功: [D:\UserData\Desktop\绘世启动器.exe.lnk] len=43
```

这证明：入队 → 后台线程 → `get_selection()` 真实取词 → 结果回传 → 主循环 → Lua 回调，
**全链路打通，并且真的取到了选中内容**。

### 7.2 方案中的错误与本轮修正

| # | 原方案写的 | 实测发现 | 修正 |
|---|---|---|---|
| 1 | （隐含）后台线程可直接调 Lua 回调 | ❌ `QUERY_CALLBACKS` 是 `thread_local! + RefCell`（`luahost.rs:3443`），`RegistryKey` 不跨线程 | 改为「后台投递 → 主循环 drain → 主线程调回调」三步 |
| 2 | `get_selection()` 在后台线程可能自锁（§5 未验证项 1） | ✅ **不会**。`InjectGuard` 是进程级 `AtomicUsize`（`inject.rs:24`），非线程局部 | 已实测确认安全 |
| 3 | 方案引用 `kf.on_start` 作为插件初始化方式 | ❌ **该 API 不存在**（全仓 grep `on_start` 无匹配）；原 Lua 设计文档里的 `on_start` 只是未实现的计划 | 探针改为脚本顶层直接调用 |

### 7.3 仍然未验证的

- `kf.ui.panel` 与 `translatewin` 同时显示的焦点竞争（P3 才涉及）
- `ureq` 重定向是否绕过 host 白名单（P2 才涉及）
- 长文本（>1MB）取词的 800ms 超时是否够（`selection_get.rs:32` 已标注待确认）

### 7.4 环境干扰记录

本轮执行时仓库里出现**非本会话创建**的未跟踪文件 `kf-engine/src/clipcmd.rs`
（mtime 13:19:52，`git status` 显示 `??`），其 `unused import: AtomicBool` 导致
`cargo clippy -D warnings` 全量红灯。

已验证：排除该项后 `cargo clippy --all-targets -- -D warnings -A unused-imports` = **0**，
即本方案新增代码 clippy 干净。该文件未被我改动。

### 7.5 P2 纯逻辑层已落地（kf-core）

`kf-core/src/httpclient.rs`（~330 行，12 个单测全绿），实现三类校验：

| 校验 | 为什么必须 |
|---|---|
| host **精确匹配** | `kf.paths` 曾因 `contains` 被伪造 AppData 绕过（T42）。这里用 `eq_ignore_ascii_case`，并专门测了三种后缀混淆（`api.example.com.evil.com` / `evil-api.example.com` / `xapi.example.com`） |
| 拒绝 URL 内用户信息 | `https://api.example.com@evil.com/` 的真实 host 是 `evil.com`；naive 解析会放行 |
| 非 https 只允许本地 | 远程明文 = 直接泄露；`localhost`/`127.0.0.1`/`::1` 例外（本地调试与 mock） |

另外：请求体 1MB 上限、响应体 2MB 上限（按 UTF-8 字符边界裁剪）、端口解析（含 IPv6 字面量）。

**待做**：`kf-engine/src/httphost.rs` 的 ureq 传输 + 关闭重定向。
🔴 **未验证**：ureq 默认是否跟随 302 —— 必须显式关闭并配测试，
否则白名单可被 `302 → 任意地址` 绕过。

### 7.6 P2 传输层与权限模型（本轮进展）

| 文件 | 内容 |
|---|---|
| `kf-core/src/httpclient.rs` | URL 解析、host 白名单（精确匹配）、请求/响应上限、请求队列 —— 16 个测试 |
| `kf-engine/src/httphost.rs` | ureq 传输、**`max_redirects(0)` 关闭重定向**、后台线程 —— 2 个测试 |
| `kf-core/src/apibridge.rs` | 新增 `Permission::Network` / `Namespace::Network` |
| `kf-core/src/pluginload.rs` | manifest 新增 `httpHosts` 解析（缺省空 = 一个地址都不允许，fail-closed） |

**重定向已实测确认关闭**：ureq 3.4.2 `config.rs:325` 原文「If `max_redirects` is 0, no redirects are followed」，
并有单测断言 `config.max_redirects() == 0` 守住回归。

### 7.7 P2 已全部完成（含端到端验证）

Lua 侧 `kf.http.post_async(url, body, cb)` 已挂载，`ApiView` 通过
`with_http_hosts` 携带 manifest 的 `httpHosts`。

**端到端实测日志**（真实生产引擎，PID 10724 前一次构建）：

```
· [lua] [http] 插件已加载
· [lua] [http] 正例 post_async 返回: true
· [lua] [http] 反例(白名单外) 返回: false （必须 false）
· [lua] [http] 反例(远程http) 返回: false （必须 false）
· [lua] [http] 成功: {"ok":true,"echo":"{\"hello\":\"world\"}"} truncated=false
```

三个用例都符合设计：
- 白名单内本地地址 → 异步成功，拿到响应体，`truncated=false`
- 白名单外 → **同步返回 false**（校验在主线程，插件立刻知道，不用等异步错误）
- 远程明文 http → 同步 false

**P2 剩余风险**：`kf.http` 目前只支持 POST、无自定义 headers、超时写死 8 秒。
够用但不完整，扩展点已在 `httpclient::enqueue` 的参数里预留。

### 7.8 P1 绘制原语解耦（已完成，范围比原方案小）

新增 `kf-engine/src/gdi/mod.rs`，只装 `fill_rect`（两个窗口逐字节相同的唯一原语）。

**执行中推翻了方案的两条假设**：

| 原方案 | 实测发现 | 处置 |
|---|---|---|
| 把 `round_rect` 也抽出来 | **两个实现完全不同**：translatewin 用 `RoundRect`；clipwin 用 `CreateRoundRectRgn + FillRgn`，其注释原文「实测 RoundRect 在本项目的画笔/画刷组合下画出来仍是直角（6 倍放大确认）」 | **不抽**。合并必然要给某一方塞无用的参数或改掉渲染结果 —— 那是假抽象 |
| 提供一个 `rgb()` 做 RGB→BGR 转换 | **会毁掉所有颜色**。`translatewin` 原本的 `rgb()` 是恒等转换，主题常量已经是 COLORREF。证据：`crate::theme::LIGHT.accent`（`0x00DE6000`）按 COLORREF 读是 `#0060DE`（用户偏好中蓝），按 RGB 读会变橙 | **不提供 rgb()**。模块文档写清「颜色是 COLORREF」，并加测试守住这条约定 |

验证：`kf-engine` clippy 0、321 测试通过（新增 1 个 `theme_accent_is_coloref_not_rgb`）。

### 7.9 P3 插件长文本面板（已完成，最小可用版）

新增 `kf-engine/src/pluginpanel.rs`（~330 行）：
- 队列（`Panel{title, body}`，上限 2，满时丢最旧）
- 独立线程 + 独立窗口类 `KeyFlux_PluginPanel`（620×460 逻辑）
- 绘制：圆角卡片 + 标题（17px 粗体）+ 正文（14px，`DT_WORDBREAK` 自动换行，可滚轮滚动）+ 底部提示
- Esc 关闭、整窗可拖动

接口：`kf.ui.panel{title=, body=}`（**不门控** —— 展示不是特权操作）。
空 `body` 返回 `false` 并记日志，不弹空窗口。

**端到端实测**（真实生产引擎，PID 20196）：
```
· [lua] [panel] 插件已加载
· [lua] [panel] 调用返回: true （应为 true）
· [lua] [panel] 空正文返回: false （应为 false）
· [panel] 窗口已创建 hwnd=0x380756
· [panel] 进入消息循环
```
EnumWindows 确认 `KeyFlux_PluginPanel` 窗口存在；截图确认渲染正确
（标题清晰、正文自动换行、纯黑无彩边）。

**执行中发现并修掉的 2 个缺陷**：
1. 正文裁剪区一直延伸到窗口底部，**盖住底部提示**（截图发现）→ 底部留 22px
2. 提示文案写「Esc 或点 × 关闭」，但**没有 × 按钮** → 改为「按 Esc 关闭」

**本版有意不做**（写在这里区分「没做」与「不做」）：
- 按钮与按钮回调（需要完整 hit-test 与事件回路）
- 富文本/选择文本
- 多面板共存（队列上限 2，旧面板会被新面板顶掉）

### 7.10 自查（2026-12-04）：找到并修掉 6 个真实缺陷

用户要求「自查一遍」。逐文件重读后修掉下列问题，每条都有证据。

| # | 位置 | 缺陷 | 后果 | 修复 |
|---|---|---|---|---|
| 1 | `pluginpanel.rs` 正文绘制后 | **`SelectClipRgn` 从未恢复** | 后面画的底部提示被整条裁掉（截图只见半行）；且在 clip 仍被 DC 选中时 `DeleteObject` —— GDI 文档明确禁止，对象删除失败 | 显式 `SelectClipRgn(mem, None)` 后再删 |
| 2 | `pluginpanel.rs` `WM_DESTROY` | 释放 `Box<Ui>` 后**没清 `GWLP_USERDATA`** | 销毁过程中的后续消息（`WM_NCDESTROY` 等）拿到悬垂指针 | 先 `SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0)` 再释放 |
| 3 | `pluginpanel.rs` `WM_MOUSEWHEEL` | `max_scroll` 只在 paint 里算，首次滚轮时为 0 | `clamp(0, 0)` 吃掉滚动，**用户第一次滚轮毫无反应** | 若 `max_scroll == 0` 先 `UpdateWindow` 强制画一次 |
| 4 | `luahost.rs` drain_capture/drain_http | `RegistryKey` 从表里 `remove` 后**从未 `remove_registry_value`** | 每取一次词 / 每发一次 HTTP 泄漏一条 mlua 引用（永久不回收） | 所有退出路径（含 3 处 `continue`）都释放 |
| 5 | `luahost.rs` clear_capture/clear_http | 只 `BTreeMap::clear()` | 插件每次重载泄漏一批 registry 引用 | 先 `mem::take` 换出整表，逐条 `remove_registry_value` |
| 6 | `gdi/mod.rs` 测试 | 用**字面量**验证字面量（同义反复） | 把 `theme.rs` 的 accent 改成 RGB 写法，测试照样通过，界面从蓝变橙 | 改读 `crate::theme::LIGHT.accent` 真常量 |

**另修 2 处 HTTP 语义问题**：
- `HttpError::Busy`：队列满/锁竞争原先复用了 `InvalidUrl("队列忙")` —— 插件会以为是**自己的地址写错了**。新增独立变体。
- 端口 `0` 原先被接受（实测 `validate("https://api.example.com:0/x")` 返回 `Ok`）→ 现在拒绝。

**验证方法（不是只看代码）**：
- 缺陷 6 做了**负向对照**：把 `accent` 改成 `0x0060DE` 后测试立即失败
  （`left: (222, 96, 0)` vs `right: (0, 96, 222)`），恢复后通过。
- 缺陷 1 用截图确认：修复前底部提示被切掉，修复后「按 Esc 关闭」完整可见。
- 缺陷 4/5 由代码路径论证（`remove` 与 `remove_registry_value` 的配对关系），
  **未做运行时句柄计数实测** —— 这一项标注为未验证。

**同时确认一条「看着像 bug 其实不是」**：
`take_outcomes` 用 `try_lock`，拿不到锁返回空。起初怀疑会丢结果，
写了实测测试：**锁释放后仍能取到**（失败路径没有 `mem::take`，数据留在队列）。
已把该语义固化成守护测试 `take_outcomes_does_not_lose_data_on_lock_contention`。

门禁：kf-core 1244 测试 + clippy 0；kf-engine 331 测试 + clippy 0；
插件树 in sync (2)；已重新部署，引擎运行中。

### 7.11 「划词翻译现在能否做成插件」—— 分入口回答

**结论：能，但只能挂热键；「选中即翻译」那条入口还不通。**

#### 实测证据

| 环节 | 结论 | 证据 |
|---|---|---|
| 热键 → 插件动作 | ✅ **通** | `run_action_by_id`（`main.rs:4104`）在 `:4138` 有 `plugin:` 分支；热键动作统一走它 |
| 端到端触发 | ✅ **实测通过** | `kf-engine.exe --exec-test plugin:zz_translate_probe:translate` → `▶ 插件动作 [zz_translate_probe:translate] 完成`，`3 个插件已加载，6 个动作已注册` |
| 插件动作 → 取词 | ✅ **入队成功** | 探针 trace 文件：`STEP2b capture入队=true` |
| 选中动作 → 插件 | ❌ **不通** | `run_selected_action_with`（`main.rs:4030`）走 `selectedaction::execute`，它的 match **只有 5 个分支**：`open_url` / `open_path` / `magnet_download` / `open_bilibili` / `translate`。其余一律 `UnknownAction`，**不经过** `run_action_by_id` |
| kf.http 满足翻译 API | 🟡 **够用但不完整** | 只支持 POST、无自定义 headers、超时写死 8 秒、Content-Type 默认 JSON。百度/彩云需要 GET+query 参数，当前**做不了**；OpenAI 兼容接口（POST+JSON+Bearer）**可以**，但 Bearer 需要 headers —— 当前也传不了 |
| kf.ui.panel 承载译文 | ✅ **可以** | 已截图验证：标题 + 长文本 + 自动换行 + 滚动 |

#### 三个必须补的缺口（按阻塞程度排序）

1. **选中动作不能调插件动作**（`selectedaction::execute` 加一个 `plugin:` 分支即可，约 20 行）。
   不补这条，「选中文字按 RShift 翻译」这个最自然的交互就做不成，只能改成「先选中 → 按另一个热键」。
2. **`kf.http` 不支持自定义 headers**（`HttpRequest.headers` 字段已存在，但 Lua 侧 `post_async` 只接 3 个参数）。
   不补这条，OpenAI 兼容接口的 `Authorization: Bearer` 发不出去。
3. **`kf.http` 只有 POST**。百度/彩云是 GET 带 query。

#### 如实标注：未验证的部分

- 探针在 `--exec-test` 下只走到 `STEP2b`（取词入队）。因为 exec-test 是**短命进程**：动作返回后 `return` 退出（`main.rs` 的 `2.4 --exec-test` 分支），后台线程的取词/HTTP 结果来不及被主循环消费。
  **完整异步链路（取词→HTTP→面板）本轮没有在单次运行中端到端跑通。** 各段单独验证过（P0 取词、P2 HTTP、P3 面板），但「一次动作里串起来」未验证。
- `kf.action` 在 exec-test 下注册成功（6 个动作），但**动作内部异步回调能否跑完**未验证。

#### 顺带确认的两条沙箱事实（实测）

- `io` 被禁用：`attempt to index a nil value (global 'io')` —— 这是正确的安全设计。
- `kf.fs.write_text` 可用，写到 `<插件目录>_data/`。

### 7.12 划词翻译切换为插件（2026-12-04）

用户要求「改成插件」，且插件版必须沿用 T60/T61 那个 Pot 风格专用翻译窗。

#### 补的三处代码

| 位置 | 改动 | 为什么 |
|---|---|---|
| `selectedaction.rs` `execute` | 加 `plugin:` 分支 + `ActionHost::run_plugin_action` | 选中动作原本走内置行为表，**不经过** `run_action_by_id`，所以插件动作进不来 |
| `kf-engine/src/pluginchan.rs`（新） | 把 `PLUGIN_CALL` 从 `main.rs` 私有静态抽出来 | `actionhost` 也要发插件动作，但拿不到 `main` 的私有静态；抽出后两边都只依赖它，避免 `main` ↔ `actionhost` 循环依赖 |
| `luahost.rs` | 新增 `kf.ui.translate(原文, 译文, 提供方标签)` | 直接调 `translatewin::show_result`，复用 T60/T61 的窗口；插件不必重画 |

`kf.http` 同步补了 `request_async{url,method,body,headers,timeout}`（GET/POST、自定义 header、header 换行注入拒绝、PUT/DELETE 明确拒绝）。

#### 端到端实测（真实引擎 + 真实记事本选区）

```
· 选中动作：拿到 44 字符，类型 Text
· [sa] 判定 = Run(action: "plugin:translate:translate")
· [actionhost] 转发插件动作 translate:translate → Ok(())
· [loop] 收到插件动作 translate:translate
· [lua] [tr] 翻译成功 len=66
```

窗口探针：`KeyFlux_TranslateWindow | KeyFlux 翻译`（800×700），截图确认深色卡片、
原文/译文分区、`mock-model 翻译` 标签、复制按钮、主题切换全部正常。

#### 过程中修掉的 3 个真缺陷

1. **插件用错了 API**：写的是 `kf.settings.get`，实际是 `kf.config.get`
   → 报 `attempt to index a nil value (field 'settings')`。
2. **插件漏了 `settings` 权限**：读配置被沙箱拒绝
   → `[lua deny] config.get: 插件未申请 settings 权限`，导致 apiKey 恒为空、HTTP 401。
3. **设置文件格式写错**：写成了嵌套 `{"translate": {...}}`，
   实际是扁平 `"translate:baseUrl": "..."` → 读不到，打到真实 DeepSeek 返回 401。

#### 顺带修掉的一处生产隐患

`run_selected_action_with` 里「没有选中内容」等提示用的是 `println!`，
而 release 是 windows 子系统（无控制台），**这些提示不会落盘**。
排查「按了 RShift 没反应」时完全看不见 —— 已全部改成统一日志（当时为 `hooklog::push`，2026-12-15 起为 kf-log）。

#### 仍未做

- 专用窗的「重新翻译」按钮暂未接插件回调（重译按钮在窗口线程，Lua 回调必须在主线程，
  需再加一条中转）。当前传 `None`，蓝色按钮退化为「复制译文」——T62 已实现的分支。
- 用户需自行在插件设置里填 API Key；未填时窗口显示 401 错误。

### 7.13 插件化自查（2026-12-04，用户要求「自查一遍」）

逐文件审查了 `pluginchan.rs` / `selectedaction.rs` / `actionhost.rs` / `luahost.rs` /
`httpclient.rs` / `httphost.rs` / `plugins/examples/translate`，修掉 6 个真实缺陷。

#### 缺陷清单

| # | 位置 | 缺陷 | 后果 | 验证 |
|---|---|---|---|---|
| 1 | `translate/main.lua` `extract_content` | UTF-16 **代理对未合并**，直接 `utf8.char(0xD83D)` | Lua 5.4 对代理区抛 `value out of range`，**整个译文丢失**。译文含 emoji 时必现 | 修后实测 `你好 😀 这是带emoji的译文` 正确显示（截图） |
| 2 | `translate/main.lua` `json_escape` | 只转义 `\n\r\t"`，漏 `\b\f` 与 0x00–0x1F | 产出**非法 JSON**，服务端 400。从终端复制带控制字符的内容即触发 | 实测 `a\tb\bb` → `a\tb\u0008b` |
| 3 | `translate/main.lua` `needs_translation` | `[%z\1-\127]` 覆盖全部 ASCII ⇒ 纯符号 `!!!` 也送翻；纯 emoji/希腊文/俄文因无 ASCII 被**静默跳过** | 浪费请求 + 该翻的不翻 | 实测 `!!!`→false、`🎉🎉`→true、`αβγ`→true |
| 4 | `translate/main.lua` `translate` | `cfg.target` 读了**从未使用**，系统提示词没拼目标语言 | 设置里改「目标语言」完全无效 | 已拼进 sys prompt |
| 5 | `pluginchan.rs` `init` | 每次新建 channel 并返回新 `rx`，但 `OnceLock::set` 第二次失败 ⇒ 发送端仍是第一次的 | 重复 init 拿到的 `rx` **永远收不到消息**（调试时以为通道坏了） | 改为 `PLUGIN_RX` 只取一次，重复调用返回空通道 |
| 6 | `httphost.rs` 非 2xx 分支 | 用 `HttpOutcome::err` 把 `truncated` 硬编码 false | 超长错误响应被截断且**调用方无从得知**，排查看到残缺 JSON | 改为直接构造带真实 `truncated` |

#### 关于「重译中转」的结论：**不做**

核查后确认三件事，代价与收益不划算：

1. **现状不是功能缺失。** `paint.rs:129-132` 与 `mod.rs:364` 明确：`retranslate` 为 `None` 时
   蓝色主按钮显示「复制译文」，走的是 T62 已实现并验证过的分支。用户不会点到一个没反应的按钮。
2. **中转的代价比预想高。** `Retranslate = Arc<dyn Fn(&str) -> Result<String,String> + Send + Sync>`
   （`model.rs:12`），它在 `start_retranslate` 里**由后台线程同步调用**（`mod.rs:93-100`）。
   而 Lua 回调必须回主线程（`QUERY_CALLBACKS` 是 thread_local，`luahost.rs:569`）。
   要接就得：窗口线程 → 主循环 → 调 Lua → 回窗口，四段跳，还要处理
   「窗口已关但 Lua 还没回」「Lua 回了但窗口没了」两种竞态。
3. **收益很小。** 重译 = 关掉窗口再按一次 RShift，插件会重新取词重新翻译。
   中转只省这一次按键。

结论：保留现状，但把 `luahost.rs:495` 那条写着「签名带重译回调」的**过期注释**改掉，
避免下次有人照着注释去调一个不存在的参数。

#### 顺带核实（不是缺陷）

- `execute` 里 `plugin:` 分支确实在 `other =>` **之前**（`selectedaction.rs:582`），顺序正确。
- `kf.ui.translate` 与 `kf.ui.panel` 一致，**没有**权限门控 —— 两者都只画窗口、
  不读用户数据，门控没有意义（与 `selection`/`network`/`paths` 那类能力不同）。

### 7.14 翻译窗口视觉修复：抗锯齿圆角 + ClearType 字体（2026-12-04）

用户反馈两张截图：「圆角割裂感严重」「字体不一致，应该都是『翻译失败』那个字体才对」。

#### 根因一：圆角锯齿 = `SetWindowRgn` 的二值裁剪

旧实现是普通窗口 + `CreateRoundRectRgn` + `SetWindowRgn`。
**区域边界是二值的** —— 每个像素要么属于窗口、要么不属于，
圆角处只能「进 / 不进」，于是出现台阶。
`RoundRect` 画的边同样是二值的，换 GDI+ 也只能改善**画出来的边**，
改善不了**窗口本身**的裁剪边界。

修法：改成 `WS_EX_LAYERED` + `UpdateLayeredWindow` 逐像素 alpha
（与命令框 `command-input/src/win/backend_gdi.rs` 同款）。

* `paint_window` 改为 32bpp DIB（`CreateDIBSection`，`biHeight` 取负 = 自上而下）
* 新增 `paint::apply_round_alpha`：按「到圆心距离」算 alpha，
  圆角带内线性过渡，再做**预乘**（`AC_SRC_ALPHA` 的硬要求）
* 窗口样式加 `WS_EX_LAYERED | WS_EX_NOREDIRECTIONBITMAP`
* 删掉 `ensure_round_region`（`SetWindowRgn` 是锯齿根因）

#### 根因二：字体不一致 = `PROOF_QUALITY`

`translatewin/paint.rs` 的 `make_font` 用 `PROOF_QUALITY`（优先字形保真、**关抗锯齿**），
而 `pluginpanel.rs:92`（「翻译失败」那个窗）用 `CLEARTYPE_QUALITY`。
同一套 `Microsoft YaHei UI`，渲染质量不同 ⇒ 一眼看出不是同一个字体。
改为 `CLEARTYPE_QUALITY`，与 pluginpanel 对齐。

#### 验证

* 4 个守护测试全绿，其中 `corner_edge_has_semi_transparent_pixels`
  断言圆角边缘**存在**半透明像素 —— 退回二值裁剪时该断言必红。
* 8 倍放大实拍：圆角为连续渐变，无台阶。
* 整窗实拍：中文为 ClearType 渲染，与 pluginpanel 一致。
* 窗口探针确认 `exStyle=0x00280008`（LAYERED=True, NOREDIR=True）。
* `kf-engine` **335** 测试 / clippy **0**。

### 7.15 圆角定案：DWM（用户确认「圆角很完美」）

#### 走过的两条错路（留档，避免再犯）

| 方案 | 为什么错 |
|---|---|
| `SetWindowRgn` + `CreateRoundRectRgn` | 区域边界是**二值**的，圆角必然台阶。且微软文档把 window region 列进「永远不给圆角」名单 |
| `WS_EX_LAYERED` + `UpdateLayeredWindow` 逐像素 alpha | 手搓 alpha 拿不到 DWM 的抗锯齿，而且 per-pixel alpha layering **同样**在「永远不给圆角」名单里 |

微软 *Apply rounded corners in desktop apps* 原文：

> Apps that cannot ever be rounded... If your app does one of the following, it cannot be rounded:
> * Per-pixel alpha layering
> * Window regions

#### 最终方案

> 2027-01-01 注：winsafe 0.0.29 未提供 `DwmSetWindowAttribute` 安全封装，`dwmround.rs` 已随 winsafe 迁移删除；窗口圆角降级为直角（不影响功能）。以下为历史方案记录。

`kf-engine/src/dwmround.rs`：一次 `DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND)`。
DWM 在合成阶段画圆角，天然抗锯齿，半径跟随系统与 DPI。

* 两个窗口（`translatewin`、`pluginpanel`）都调用它，圆角风格统一
* 失败静默忽略（Windows 10 及更早没有该属性）—— 圆角是纯外观，不影响功能
* 新增守护测试 `corner_preference_constants_are_the_documented_ones`：
  锁定属性号 33 与 `DWMWCP_ROUND=2`。这两个值被改错时 DWM **不报错、只是不画**，
  没有测试根本发现不了

#### 代码净减少

删掉了手搓的 `apply_round_alpha`（约 60 行 + 4 个测试）、两处 32bpp DIB 与
`UpdateLayeredWindow` 调用、以及 `WS_EX_LAYERED` 样式位。最终只多一个 30 行的
`dwmround.rs`。

#### 教训

**先查平台有没有现成机制，再动手实现。** 我一开始看到 `SetWindowRgn` 就直接改，
既没问「Windows 11 的窗口圆角标准做法是什么」，改到分层窗口时也没停下来查证。
用户一句「正常软件开发遇到圆角问题都是怎么处理的」才让我发现方向从一开始就是错的。
