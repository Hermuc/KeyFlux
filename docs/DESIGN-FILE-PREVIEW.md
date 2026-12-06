# KeyFlux 文件预览：完整实现方案

> 2026-12-05｜**基于实际代码**，每处断言标注 file:line，逐条核验
> 已确认：选中即自动预览 · 独立浮窗 · 允许改引擎侧

---

## 零、先说三个被代码推翻的假设

设计前先验证了三件「看起来显然」的事，结果**两件不成立**。这直接改变了方案。

### 假设 1：`kf.ui.panel` 可以当预览窗 → 不成立

`pluginpanel.rs:299-301`：

```rust
/// 显示一个插件面板（独立线程，立即返回）。
pub fn show(panel: Panel) {
    std::thread::spawn(move || unsafe {
```

每次 `show()` 都**新建一个窗口线程**，位置取的是**鼠标位置**（`pluginpanel.rs:304` 的 `GetCursorPos`），不是命令框旁边。

后果：选中项每变一次就开一个新窗口 → 按 5 下 ↓ 开出 5 个面板窗。**不能复用**。

### 假设 2：插件能拿到选中项的完整路径 → 不成立

路径在引擎侧就被塞进了副文本。`searchbridge.rs:265-274`：

```rust
pub fn hits_to_payload(hits: &[Hit], selected: usize) -> Vec<u8> {
    let items: Vec<Item> = hits.iter().map(|h| Item {
        title: h.name.clone(),
        subtitle: h.path.clone(),   // ← 路径变副文本
    }).collect();
```

而 `Item` 只有两个字符串字段（`resultpayload.rs:75-80`）。插件要靠「subtitle 是不是路径」来猜，不可靠。

### 假设 3：选中变化有现成回调点 → 成立

- 键盘：`esearchcmd.rs:1105`（`Intent::Move`）
- 鼠标：`esearchcmd.rs:287-295`（点选转相对位移）

---

## 一、设计原则

1. **引擎只提供数据，不决定呈现** —— 与 `uilist` / `translatewin` 同哲学（`luahost.rs:629-631`：「界面由引擎画，插件只给数据」）。
2. **预览窗是长期存在的单例窗口**，不是每次新建。随搜索会话生死，选中变化只**换内容**。
3. **不让插件碰 Win32** —— 预览窗由引擎实现，插件只调 API 传内容。
4. **纯逻辑与系统粘合分离** —— 照 `uilist/` 的分法（theme/model/paint/window/api）。

---

## 二、模块划分

### 2.1 新增：`kf-engine/src/previewwin/`

照搬 `uilist/` 的七分法（实测该目录：`theme 240` / `model 564` / `paint 972` / `window 965` / `api 362` / `hook 354` / `mod 43` 行）：

| 文件 | 职责 | 依赖 | 可单测 |
|---|---|---|---|
| `mod.rs` | 模块导出 + 生命周期门面（open/update/close） | 全部 | — |
| `model.rs` | **纯数据**：`PreviewContent` 枚举 | 无 Win32 | 是 |
| `theme.rs` | 配色常量（复用 `translatewin/theme.rs` 暖色体系） | 无 Win32 | 是 |
| `layout.rs` | 几何：贴命令框右侧、翻边、内边距、可见行数 | 无 Win32 | 是 |
| `paint.rs` | GDI 绘制：标题栏 + 正文/图片区 + 滚动条 | `gdi` | 部分 |
| `window.rs` | 单例窗口创建/消息循环/滚动/关闭 | Win32 | — |
| `content.rs` | 内容加载：读文本、WIC 解码图片、类型判定 | Win32(WIC) | 部分 |

### 2.2 核心类型（`previewwin/model.rs`）

```rust
/// 预览内容（纯数据，可单测）。
#[derive(Debug, Clone, PartialEq)]
pub enum PreviewContent {
    /// 文本：前 N 行（已截断）
    Text { lines: Vec<String>, truncated: bool, total_bytes: u64 },
    /// 图片：已解码的预乘 BGRA 像素
    Image { width: u32, height: u32, bgra: Vec<u8> },
    /// 文件夹：条目数 + 前 N 个名字
    Folder { count: usize, names: Vec<String> },
    /// 不支持 / 失败：只显示原因
    Message { text: String },
}
```

### 2.3 新增：`kf-core/src/preview.rs`（纯策略）

```rust
pub enum PreviewKind { Text, Image, Folder, External, None }

/// 按扩展名判定预览方式。
pub fn classify(path: &str, is_folder: bool) -> PreviewKind;

/// 文本预览的读取上限策略。
pub fn text_read_plan(size: u64) -> (u64, bool);

/// 图片是否超出安全解码尺寸。
pub fn image_within_limit(w: u32, h: u32) -> bool;
```

放 `kf-core` 的理由：零 Win32，与 `esession.rs` / `runpolicy.rs` 同一惯例。

---

## 三、新增的 kf.* 能力

### 3.1 `kf.suggest.on_select(cb)`

```lua
kf.suggest.on_select(function(index, title, subtitle, is_folder)
  -- index: 0-based；无结果时 -1
end)
```

**触发点（三处，全部已定位）**：

| 位置 | 触发 |
|---|---|
| `esearchcmd.rs:1105-1110` | 键盘 ↑↓（`move_selection` 之后） |
| `esearchcmd.rs:287-295` | 鼠标点选（`move_selection` 之后） |
| `esearchcmd.rs:605` / `:729` | 结果集变化导致选中被夹住 |

**实现约束**（照 `on_query` 的既有做法，`luahost.rs:2082-2099`）：

- 用 `RegistryKey` 存回调，**连同 `kf` 表一起存**（`luahost.rs:2086-2089`；理由：每次 `run_script` 重建全局 kf）
- 回调在**主循环**执行（mlua 非 Send）
- 按 `plugin_id` 分别登记，不能单槽覆盖（`luahost.rs:2080-2081` 的注释：「多 agent 并行时两个插件都注册 on_query 必须**都生效**，不能后者覆盖前者（原实现是全局单槽，后者静默吃掉前者）」）

**关键：必须把 `is_folder` 和完整 `path` 一起传。** 理由见假设 2。
引擎侧 `Hit` 有完整 `path`（`searchbridge.rs:78`），在 `ESEARCH_HITS` 里就在手边（`esearchcmd.rs:957`），直接传即可，**不需要改载荷格式**。

### 3.2 `kf.ui.preview(opts)` / `kf.ui.preview_close()`

```lua
kf.ui.preview({
  kind    = "text" | "image" | "folder" | "message",
  title   = "文件名",
  path    = "D:\\a.png",       -- text/image 由引擎读
  lines   = { "a", "b" },      -- kind=folder
  message = "不支持的类型",      -- kind=message
})
kf.ui.preview_close()
```

**为什么图片走 `path` 而不是让插件传像素**：mlua 传几 MB 二进制既慢又占内存，插件也不该解码图片。引擎侧有 WIC（已实测，见第七节）。

**权限**：复用 `Config`（与 `kf.ui.list` 同一门控，`luahost.rs:640`）。理由：能弹浮层的插件必须显式申请。

### 3.3 不做 `kf.paths.read_text_ex`

上一版打算加这个 API 让插件读文件。**这次删掉了。**

理由：内容加载放在引擎侧（`content.rs`），插件只传路径，引擎自己读。于是插件**完全不需要文件读取能力**，不用新权限，也不用把文件内容在 Lua 与 Rust 之间搬两趟。

---

## 四、数据流

```
用户按 ↓
  → esearchcmd.rs:1105 Intent::Move
  → move_selection(delta)
  → 【新增】调 Lua 回调 on_select(index, title, subtitle, is_folder)
  → 插件 everything_search/preview.lua 判断类型：
       is_folder      → kf.ui.preview{kind="folder", path=...}
       文本扩展名      → kf.ui.preview{kind="text", path=...}
       图片扩展名      → kf.ui.preview{kind="image", path=...}
       其它            → kf.ui.preview{kind="message"} 或 QuickLook
  → 【新增】投递到 previewwin::PENDING（try_lock，同 pluginpanel.rs:402）
  → 主循环 drain（main.rs:4049 附近，与 pluginpanel 并列）
  → previewwin/window 更新内容并重绘（同一窗口，不新建）
```

**注意**：`kind="text"` 也传 `path`，由引擎读。插件**零文件读取能力**。

---

## 五、窗口生命周期（最易出错处）

| 问题 | 做法 |
|---|---|
| 不能每帧新建窗口 | 单例：`window.rs` 持有一个 `HWND`，`update()` 只换内容 + `InvalidateRect` |
| 必须随搜索会话关闭 | 会话结束（Cancel / 打开选中项 / 超时）时调 `previewwin::close()` |
| 不能抢焦点 | `WS_EX_NOACTIVATE`（已实测，见第七节 U4） |

### 位置策略

贴命令框**右侧**。命令框矩形需新增获取函数（见第七节 U3 结论）。
右侧空间不足 → 翻到左侧；都放不下 → 贴屏幕边缘并缩窄。纯计算，放 `layout.rs` 可单测。

### 防抖

↑↓ 连按会连续触发。**防抖做在引擎侧**（插件侧做会让每次按键都跨进程调用）：

```rust
const PREVIEW_DEBOUNCE: Duration = Duration::from_millis(120);
```

记录 `pending_update_at: Option<Instant>`，主循环 drain 时若距上次不足 120ms 就跳过，等下一轮。

**为什么 120ms**：用户按 ↓ 期望立刻反馈；120ms 是「感觉即时」的上限，同时足以合并连按。

---

## 六、分阶段落地

### 阶段 1：纯逻辑层（零风险）

- `kf-core/src/preview.rs`：`classify` / `text_read_plan` / `image_within_limit`
- `previewwin/model.rs` + `layout.rs` + `theme.rs`
- 全部可单测，不碰窗口

**验收**：扩展名分类（含大小写、无扩展名、点开头文件）、截断策略、位置翻边的单元测试。

### 阶段 2：引擎 API（核心）

- `kf.suggest.on_select` 注册 + 三处触发点
- `previewwin/window.rs` + `paint.rs`（先只做文本）
- `kf.ui.preview` / `kf.ui.preview_close` 挂载
- `commandbox.rs` 新增取矩形函数

**验收**：`--preview-demo` 子命令（照 `--translate-demo` 先例）能开窗、换内容、关窗；GDI 句柄无增长。

### 阶段 3：插件改造

`plugins/examples/everything_search/` 新增 `preview.lua`：

```lua
local M = {}
local TEXT_EXT = { txt=1, md=1, json=1, log=1, ini=1, yaml=1, yml=1, toml=1,
                   rs=1, py=1, js=1, ts=1, css=1, html=1, xml=1, csv=1, lua=1, c=1, cpp=1, h=1 }
local IMAGE_EXT = { png=1, jpg=1, jpeg=1, gif=1, bmp=1, webp=1 }

function M.on_select(index, title, subtitle, is_folder)
  if index < 0 then kf.ui.preview_close(); return end
  if is_folder then
    kf.ui.preview{ kind = "folder", title = title, path = subtitle }
    return
  end
  local ext = (subtitle:match("%.([%w]+)$") or ""):lower()
  if TEXT_EXT[ext] then
    kf.ui.preview{ kind = "text", title = title, path = subtitle }
  elseif IMAGE_EXT[ext] then
    kf.ui.preview{ kind = "image", title = title, path = subtitle }
  else
    kf.ui.preview{ kind = "message", title = title, message = "此类型需外部预览器" }
  end
end

kf.suggest.on_select(M.on_select)
return M
```

**验收**：真实命令框里按 ↓ 逐项切换，预览跟随；Esc 关命令框时预览同时关。

### 阶段 4：QuickLook 兜底（可选）

未识别类型 → `kf.run.program(quicklookPath, path)`。已实测可行（第七节 U1）。

---

## 七、Spike 验证结果（2026-12-05 全部实测通过）

四条假设都做了独立最小 spike，验证后工程已删除。

### U4：NOACTIVATE 浮窗不抢焦点 → 通过

```
BEFORE fg_class=Engine focus_class=Engine
AFTER  fg_class=Engine focus_class=Engine visible=true
RESULT fg_unchanged=true focus_unchanged=true
RESULT 10_updates_fg_stable=true     # 连续 10 次改位置/尺寸/重绘
RESULT recreate_fg_stable=true       # 连续 5 次销毁重建
```

**结论**：前台窗口与键盘焦点全程未变。方案可放心用这套样式。

### U3：能取到命令框几何 → 通过

```
command box hwnd = 3016960
rect = (497, 300, 1422, 500)
size = 925x200  pos = (497,300)
screen = 1920x1200
space_right_of_box = 498
PLACEMENT right side OK
```

**结论**：命令框右侧有 498px，足够放预览窗。**窗口未显示时也能取到正确矩形**（可预先算位置）。
`commandbox.rs` 现在只有 `find_command_box()`（`:88`），需新增取矩形的调用。

### U2：WIC 解码图片 → 通过

用真实 PNG（`dsh-pwshx/icon.png`，2225 字节）实测：

```
CoInitializeEx = true
WIC factory OK
image size = 256x256
conv.Initialize ok=true
CopyPixels OK, bytes=262144 nonzero=251088
```

**结论**：`CoCreateInstance(CLSID_WICImagingFactory2)` → `CreateDecoderFromFilename` → `CreateFormatConverter`（转 `GUID_WICPixelFormat32bppPBGRA`）→ `CopyPixels` 全链路可用，得到**预乘 BGRA**，可直接喂 `UpdateLayeredWindow`。

### U1：QuickLook 命令行 → 通过

```
--- A: quicklook <path> ---
  running=1 windows=["HwndWrapper[QuickLook.exe;...] | QuickLook - ACTION-LIBRARY-DESIGN.md"]
--- B: quicklook <path> /pin ---
  running=1 windows=["HwndWrapper[QuickLook.exe;...] | QuickLook - ACTION-LIBRARY-DESIGN.md"]
```

**结论**：两种方式都能拉起进程并出现可见预览窗，标题为 `QuickLook - <文件名>`。
**注意**：`/pin` 与不带参数的可见行为相同，钉住效果需人工观察（探针无法判定）。

### 对方案的影响

四条全通，**方案不需要结构性调整**。要补的代码点：

| 位置 | 要补什么 | 依据 |
|---|---|---|
| `commandbox.rs` | 新增 `command_box_rect()` | U3：现只有 `find_command_box()`，无矩形 |
| `previewwin/window.rs` | 用 U4 验证的样式组合 | U4 实测 |
| `previewwin/content.rs` | 用 U2 验证的 WIC 链路 | U2 实测 |
| `previewwin/mod.rs` | QuickLook 兜底用 U1 验证的调用 | U1 实测 |

---

## 八、风险

| 风险 | 影响 | 缓解 |
|---|---|---|
| R1 预览窗抢焦点 | 按 ↓ 后焦点跑了，后续按键失效 | U4 已实测不抢；仍加 `WS_EX_NOACTIVATE` 守护测试 |
| R2 大文件卡主循环 | 读 100MB 日志 → 引擎卡死（引擎是全机热键宿主） | 引擎侧异步读（独立线程）+ 256 KiB 上限 |
| R3 图片炸弹 | 恶意 PNG 解压后几 GB | 解码前查 IHDR 尺寸，超 8192x8192 拒绝 |
| R4 与 on_query 打架 | 打字时预览窗乱闪 | 只在 `selected` 真变化时更新；文本变化时先关闭预览 |
| R5 GDI 对象泄漏 | 长期运行句柄耗尽 | 照 translatewin 的 GDI 测试，且**加全局互斥锁**避免并行干扰 |

---

## 九、测试策略

| 层 | 测试 | 数量估计 |
|---|---|---|
| `kf-core/preview.rs` | 扩展名分类、截断策略、尺寸限制 | ~15 |
| `previewwin/model.rs` | 内容类型转换、空内容边界 | ~8 |
| `previewwin/layout.rs` | 位置翻边、窄屏、多显示器 | ~10 |
| `previewwin/content.rs` | 二进制拒绝、超长截断、UTF-8 边界 | ~12 |
| `luahost` | `on_select` 注册/注销/多插件不覆盖 | ~6 |
| GDI | 反复更新 50 次无句柄增长（带全局锁） | 1 |

**关键**：像素级验证。文本预览「显示前 N 行」要在离屏 DIB 上画一遍再回读，不能只测数据。

---

## 十、改动量汇总

| 位置 | 新增/改动 | 行数估计 |
|---|---|---|
| `kf-core/src/preview.rs` | 新增 | ~200 |
| `kf-engine/src/previewwin/*` | 新增 7 文件 | ~1400 |
| `kf-engine/src/esearchcmd.rs` | 改 3 处 + 回调派发 | ~60 |
| `kf-engine/src/luahost.rs` | `on_select` + `ui.preview` | ~180 |
| `kf-engine/src/commandbox.rs` | 取矩形 | ~20 |
| `kf-engine/src/main.rs` | 主循环 drain + demo 入口 | ~40 |
| `plugins/.../preview.lua` | 新增 | ~80 |
| `plugins/.../plugin.json` | 加 settings | ~15 |
| **合计** | | **~1995 行** |

---

## 十二、阶段 2 实现记录（2026-12-05）

### 12.1 实际落地的模块

| 文件 | 行数 | 职责 |
|---|---|---|
| `previewwin/mod.rs` | 39 | 模块导出 + 设计说明 |
| `previewwin/model.rs` | 130 | `PreviewContent` 枚举（纯数据） |
| `previewwin/layout.rs` | 300 | 贴边/翻边/可见行数（纯逻辑，11 测试） |
| `previewwin/theme.rs` | 45 | 配色与尺寸常量 |
| `previewwin/content.rs` | 260 | 读文本 / WIC 解码 / 列文件夹（6 测试） |
| `previewwin/paint.rs` | 300 | GDI 双缓冲绘制 |
| `previewwin/window.rs` | 400 | 单例窗口 + 消息泵 + 滚动 |
| `kf-core/preview.rs` | 461 | 分类/截断/尺寸策略（24 测试） |

### 12.2 新增能力

| API | 位置 | 说明 |
|---|---|---|
| `kf.suggest.on_select(cb)` | `luahost.rs` | 回调签名 `(index, title, subtitle, path, is_folder)` |
| `kf.ui.preview(opts)` | `luahost.rs` | `kind` = text/image/folder/message |
| `kf.ui.preview_close()` | `luahost.rs` | 关窗 |
| `commandbox::command_box_rect()` | `commandbox.rs` | 取命令框矩形 |
| `--preview-demo <path>` | `main.rs` | 验收入口 |

### 12.3 三处触发点

| 位置 | 触发 | 备注 |
|---|---|---|
| `esearchcmd.rs` `Intent::Move` | 键盘 ↑↓ | 所有锁释放后才派发 |
| `esearchcmd.rs` `esearch_handle_notify` kind=2 | 鼠标点选 | 先 `drop(g)` 再派发 |
| `luahost.rs` `suggest.show` | 投递候选后 | **延迟**派发（见 12.5） |

### 12.4 修复的两个真实缺陷

#### 缺陷 ①：`DrawTextW` 对空字符串 + `DT_END_ELLIPSIS` 死循环

**症状**：预览窗完全不出现，进程假死，无任何日志。

**定位过程**：release 版 `windows_subsystem = "windows"` 没有 stderr，
诊断只能写文件；逐步插桩发现卡在 `paint` 的正文循环第 2 行。

**根因**：CONTRACTS.md 第 2 行是空行，`DrawTextW` 收到空串 + 省略号标志时
不返回，整个窗口线程停在那里。

**修复**：`text_line` 对空串直接返回。

#### 缺陷 ②：图片按「1 行」算窗口高度

**症状**：图片预览窗高只有 103px，正文区剩 43px，图片画不出来。

**根因**：`PreviewContent::Image` 的 `line_count()` 恒为 1（图片不是「行」），
而 `height_for_lines` 按行数算高。

**修复**：新增 `desired_height()` 按类型分别算 —— 图片按宽高比，
文本/文件夹按行数，消息给固定高。

### 12.5 一个必须延迟的设计

`kf.suggest.show` 投递成功后要派发一次「当前选中」（否则用户不动键盘时预览永远空白）。

但 `show` **本身就跑在 Lua 回调里**，此时宿主已被 `borrow()`。
若直接调 `fire_select_callback`（它内部也 `borrow()`），就是 `RefCell` 双重借用 panic。

**解法**：只记一个原子量 `PENDING_SELECT`，由主循环的 `pump_pending_select()` 消费。

### 12.6 验证证据

| 项 | 结果 |
|---|---|
| kf-core 测试 | 1301 通过（含新增 24） |
| kf-engine 测试 | 486 通过（含 on_select 7 个） |
| clippy（两 crate） | 0 警告 |
| fmt | clean |
| 文本预览 | 截图 `kf-preview-text.png`：1410 行带行号，底部 107 KB |
| 图片预览 | 截图 `kf-preview-image3.png`：256×256 等比缩放居中 |
| 文件夹预览 | 截图 `kf-preview-folder.png`：7 项，底部「共 7 项」 |
| 抢焦点 | 三次实测均 `stole focus: False` |
| 生产树部署 | MD5 `A39D06C25E0F13FE4F82B3DF279D3175` 一致 |

### 12.7 未完成的验收

**真实命令框里按 ↓ 触发预览** 这一段**没有实测**。

原因：触发键是空格，需要真实键盘输入；而当前 shell 与引擎权限不同（引擎走
计划任务 `Highest`，shell 非管理员），UIPI 挡住一切注入。

已验证的是链路两端的**各一半**：
- 前半段：`on_select` 注册/触发/多插件不覆盖（7 个单元测试）
- 后半段：`kf.ui.preview` → 加载 → 窗口 → 绘制（三张截图）

中间那段（命令框 ↓ → `esearchcmd` → `fire_select_callback`）只有静态核对。
**需要用户在真实命令框里试一次才算端到端闭环。**

---

## 十三、阶段 2b：QuickLook 兜底 + 索引错位修复（2026-12-06）

### 13.1 QuickLook 兜底（用户裁定：选中即调 + 防抖 300ms + 会话结束关闭）

**分流规则**：

| 类型 | 方式 |
|---|---|
| 文本 / 图片 / 文件夹 | 内嵌预览窗 |
| PDF / Office / 音视频 / 压缩包 | `kf.ui.preview{kind="external"}` → QuickLook |

**三个实测事实决定实现**：

| 事实 | 实测 | 影响 |
|---|---|---|
| QuickLook 不抢焦点 | `stole_focus: False` | 可以安全弹出，用户继续按 ↓ |
| 单例常驻进程 | 两次调用 PID 相同 | 关窗**不能** `taskkill`（下次要冷启动） |
| 同进程 6 个窗口只有 1 个可见 | 枚举实测 | 只对可见窗口发 `WM_CLOSE` |

**防抖为什么在引擎侧**：Lua 的 `kf.now()` 只到秒（`luahost.rs:1622`），
且没有定时器 API。引擎主循环 5ms 一轮，天然是定时器。

实现：`previewwin/extern_preview.rs` —— 插件只「预约」，主循环 `pump()` 等满 300ms 才启动。
实测：连续 `schedule` 3 次，`pump` 只触发 1 次。

**关闭**：`winexec::close_quicklook_preview()` 只对可见窗口发 `WM_CLOSE`，不杀进程。
在 `esearch_end` 里调用。

### 13.2 自查发现的真实缺陷：插件候选索引错位

**症状**（推断，未实测）：插件认领候选时，按 ↓ 到第 3 条以上，预览窗显示空白。

**根因**：`esearch_dispatch_select` 只从 `ESEARCH_HITS` 取数据。但插件认领时
（`esearchcmd.rs:818`）内置查询**根本没跑**，`ESEARCH_HITS` 是上一轮的旧命中，
而 `set_results(n)` 已把选中范围改成**插件候选数** ⇒ 索引错位。

**修复**：新增 `SUGGEST_ROWS` 表，`suggest.show` 把候选行（含 `path` / `is_folder`）
一起存下；派发时优先查这张表，取不到才回落内置命中表。

**验证**：

- 4 个单元测试（存取/越界/清空/覆盖）
- **负向对照**：把 `set_suggest_rows` 改成追加，`second_show_replaces_not_appends` 精确变红
- `--select-demo` 实测：3 条候选全部取到正确路径，越界与清空返回 `None`

### 13.3 验证证据

| 项 | 结果 |
|---|---|
| kf-engine 测试 | **501 通过**（含新增 4 个 suggest_row + 4 个 extern_preview） |
| clippy | 0 警告 |
| fmt（previewwin） | clean |
| PDF 预览 | 截图 `kf-quicklook-pdf.png`：`1/1: kf-test.pdf` + 页面内容正常 |
| 防抖 | 3 次 schedule → 1 次 pump |
| 关闭 | 返回 1，窗口消失，进程存活 |
| 生产树 | MD5 `E9C3D55AADAD6726B5AEDAB55405995E` 一致，`--select-demo` 全通 |

### 13.4 仍未验证

**真实命令框里按 ↓ 触发预览** —— 触发键是空格，需要真实键盘输入，
而当前 shell 与引擎权限不同（UIPI 挡注入）。

已验证的是链路各段：
- `on_select` 注册/触发/多插件不覆盖（7 单测）
- 插件候选行存取（4 单测 + 负向对照 + `--select-demo`）
- 内嵌预览三类型（3 张截图）
- QuickLook 兜底（截图 + 防抖 + 关闭）

**中间那段（命令框 ↓ → esearchcmd → fire_select_callback）只有静态核对。**

---

## 十四、两个 bug 的修复（2026-12-06 夜）

### 14.1 bug ①：悬浮不弹预览 / QuickLook 不被自动调起

**用户报告**：鼠标悬浮到搜索列表不会弹出 QuickLook，且 QuickLook 后台没运行。

**根因**：`place_window_once` 先查 `pids_by_name("QuickLook.exe")` 再判空，
而 `pump()` 里它在 `launch()` **之前**调用 —— 那时进程还不存在，直接 return false，
**永远走不到摆位**。

**修复**：去掉进程判空，直接 `EnumWindows` 并按**类名**过滤
（`HwndWrapper[QuickLook.exe;;...]`）。窗口存在即说明进程在。

### 14.2 bug ②：悬浮不同文件弹出新窗口

**用户报告**：手动打开 QuickLook 后，悬浮不同文件名会弹新窗口而不是在现有窗口切换。

**实测结论**：QuickLook **不复用窗口** —— 连续 4 次 `ShellExecuteW` 实测
可见窗 1 → 2 → 3，每个文件一个新窗，全堆在屏幕中央 `(367,139)`。

（早先一次测试看似复用，是因为进程还没初始化完，后一次被老实例吞掉了。）

**修复**：`launch` 前先 `close_quicklook_preview()` 关掉旧窗 + 120ms 等它销毁。
实测峰值窗口数降为 **1**。

### 14.3 走过的弯路（留档避免重犯）

| 尝试 | 结果 | 结论 |
|---|---|---|
| `ensure_running()` 每次 schedule 都发 `/background` | 与 launch 冲突，弹「另一个 QuickLook 进程正在运行」提示窗 | 预热只在完全无进程时做 |
| 预热放在 `schedule` | 两条 ShellExecute 挤在 300ms 内，仍冲突 | 移到 `esearch_begin`（用户还在打字，有几秒余量） |
| 「关掉多余窗口」 | QuickLook 换内容时会短暂出现两窗，去关它导致重建，出现 3 个 hwnd、标题倒退 | 改为 launch 前关旧窗 |
| `PLACED` 在函数开头 `swap(true)` 抢占 | 窗口没出就置位 → 永不重试 → 停在屏幕中央 | 只在 `SetWindowPos` **成功后**置位 |

### 14.4 验证证据

生产树 `kf-engine.exe` MD5 `FF3CD52C05384E5EB29AA63371F3D9D1`，实测：

| 项 | 结果 |
|---|---|
| bug① 自动调起 | ✓ 首次出窗 **5.0 秒** |
| bug② 单窗复用 | ✓ 峰值窗口数 **1** |
| 位置 | ✓ 命令框 `(398,240)-(1138,400)` → QuickLook `(1144,240)`，右侧、不重叠 |
| 测试 | 483 通过 |
| clippy | 0 警告 |
| fmt | clean |
