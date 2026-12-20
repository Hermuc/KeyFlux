# KeyFlux 命令框预览：缺陷实测与修复方案

> 🔴 **历史文档**：文中提到的 `main.lua` / `preview.lua` 已随 Lua 运行时移除；现行插件架构见
> [PLUGIN-ARCHITECTURE.md](./PLUGIN-ARCHITECTURE.md)。

> 2026-12-06｜全部结论附实测数据或源码行号
> 本文档回答：预览到底坏在哪、同类产品怎么做、该怎么修

---

## 零、先说结论

预览功能的缺陷**不在预览能力本身**，而在两处时序：

| # | 缺陷 | 实测证据 | 严重度 |
|---|---|---|---|
| 1 | 预览窗**从不贴到命令框右侧** | 全程停在屏幕中央 `(459,174) 1002x792`；应落 `(1430,300)` | 🔴 高 |
| 2 | 预览内容**几乎从不更新** | 17 次真实会话，8 次有效率 **0%**，最高 16% | 🔴 高 |

两者都不是「能力缺失」——QuickLook 能预览、窗口能移动、坐标算得对。
坏的是**什么时候动**。

---

## 一、缺陷 1：预览窗从不贴边

### 1.1 实测数据

DPI 感知探针（`SetProcessDpiAwarenessContext(-4)`），屏幕 1920x1200：

| 项 | 数值 |
|---|---|
| 命令框矩形 | `(497,300)-(1422,500)` 925x200 |
| 应落点 | `x=1430, y=300`（右缘 +8px） |
| 右侧可用宽 | 482 px |
| **实际落点** | **`(459,174) 1002x792`** |
| 引擎日志 | 「窗已摆到 (1430,300)」**922 次** |

日志报告成功 922 次，窗口实际从未移动。

### 1.2 根因：摆位时机错误

逐 100ms 采样，亲眼看到位置被覆盖：

```text
3.9s  vis=false  (192,192) 1440x830   QuickLook 建窗
4.0s  vis=false  (1430,300)  500x830  ← 外部 SetWindowPos 成功
4.1s  vis=true   (459,174) 1002x792   ← 变可见瞬间被重置回中央
4.5s  vis=true   (459,174)            ← 标题变 QuickLook - main.rs
7.1s  vis=true   (459,174)            ← 永久停在中央
```

**源码级解释**（`ViewerWindow.Actions.cs:156-166`）：

```csharp
private void PositionWindow(Size size) {
    if (WindowState == WindowState.Maximized) return;
    size = new Size(Math.Max(MinWidth, size.Width), Math.Max(MinHeight, size.Height));
    var newRect = IsLoaded ? ResizeAndCentreExistingWindow(size)
                           : ResizeAndCentreNewWindow(size);
    this.MoveWindow(newRect.Left, newRect.Top, newRect.Width, newRect.Height);
}
```

- `ResizeAndCentreNewWindow`（`:226-238`）把窗口**居中**到桌面。
- 调用点在 `BeginShow` 之后（`:324`），即**内容加载完成时**。
- 所以：外部在显示前摆的位置，会被 `PositionWindow → MoveWindow` 覆盖。

KeyFlux 的 `place_window_once` 注释写着：

> 「现在把未显示的也纳入，在它显示之前就 SetWindowPos 到位。」

这条假设被实测**证伪**。

### 1.3 修复：改成「可见且内容就绪后」再摆

实测验证（同一窗口）：

| 策略 | 结果 |
|---|---|
| 显示前摆位（现实现） | ❌ 变可见时被重置 |
| **可见 + 标题含文件名后摆位** | ✅ `(1430,300)` 稳定保持 3 秒以上 |

判据：窗口 `IsWindowVisible == true` **且**标题形如 `QuickLook - <文件名>`
（标题带文件名 = 内容已加载 = `PositionWindow` 已跑完）。

---

## 二、缺陷 2：预览内容几乎不更新

### 2.1 实测数据

全量日志 3629 行 `[preview]`：

| 指标 | 数值 |
|---|---|
| 选中变化（派发） | 973 |
| 实际换内容（Switch） | 64 |
| 冷启动进程 | 120 |
| **整体有效率** | **6.6%** |

按 17 次完整会话切分：

```text
选中=  14  切换=  0  有效率=   0%
选中=  23  切换=  0  有效率=   0%
选中=   8  切换=  0  有效率=   0%
选中=  14  切换=  0  有效率=   0%
选中=   7  切换=  0  有效率=   0%
选中=  12  切换=  0  有效率=   0%
选中=   3  切换=  0  有效率=   0%
选中=   4  切换=  0  有效率=   0%
选中= 183  切换= 30  有效率=  16%
选中= 134  切换=  4  有效率=   3%
选中= 160  切换=  6  有效率=   4%
```

### 2.2 根因：900ms 防抖 + 838ms 管道处理

`extern_preview.rs:44` 的 `DEBOUNCE = 900ms`，注释给出的实测：

| 悬浮间隔 | 生效 |
|---|---|
| 0.4s | 1/4 |
| 0.9s | 3/4 |
| 1.0s | 4/4 |

管道 `Switch` 单次处理 **838ms**（`PipeServerManager.cs` 单连接循环）。
用户连续按 ↓ 的间隔通常 100-300ms，**永远等不到 900ms**，
每次都被下一次 `schedule` 覆盖 → 最终一次都发不出去。

---

## 三、同类产品怎么做的（源码为证）

### 3.1 三种流派

| 产品 | 预览呈现 | 源码证据 |
|---|---|---|
| **Flow Launcher** | 内嵌同一窗口（主）+ 可选外部预览 | `MainWindow.xaml`：`ResultPreviewArea` 三列 Grid，`ColumnDefinition Width="0.85*" MinWidth="244"` |
| **PowerToys Peek** | 独立浮窗 + 系统 IPreviewHandler | `src/modules/previewpane/`：`PdfPreviewHandler` / `MonacoPreviewHandler` / `SvgPreviewHandler` / `MarkdownPreviewHandler` 等 |
| **QuickLook** | 独立窗口 + 命名管道 | `PipeServerManager.cs`：`Switch`/`Invoke`；`ViewerWindow.Actions.cs:156` `PositionWindow` |
| **Wox v2** | 前后端分离，UI 在 Flutter 侧 | `wox.core`(Go) ↔ `wox.ui.flutter` 走 WebSocket/HTTP |

### 3.2 Flow Launcher 的双预览策略（最值得借鉴）

`MainViewModel.ShowPreviewAsync`（源码）：

```csharp
var useExternalPreview = PluginManager.UseExternalPreview();
switch (useExternalPreview) {
    case true when CanExternalPreviewSelectedResult(out var path):
        if (InternalPreviewVisible) HideInternalPreview();   // 先关内嵌
        await OpenExternalPreviewAsync(path);
        break;
    case true when !CanExternalPreviewSelectedResult(out var _):
        if (ExternalPreviewVisible) await CloseExternalPreviewAsync();
        ShowInternalPreview();
        break;
    case false:
        ShowInternalPreview();
        break;
}
```

**三个可移植的设计**：

1. **内嵌优先、外部兜底** —— 能内嵌就内嵌（无跨进程成本），
   只有需要重量级格式时才调外部。
2. **互斥清理** —— 切到外部前先 `HideInternalPreview()`，
   切回内嵌前先 `CloseExternalPreviewAsync()`。杜绝两层窗口叠着。
3. **每个 Result 自带 `PreviewPanel`**（`Result.cs`：
   `public Lazy<UserControl> PreviewPanel { get; set; }`）——
   预览内容是**数据的一部分**，不是全局状态。

### 3.3 关键差异与 KeyFlux 的处境

Flow Launcher 的主路径是**内嵌**，跨进程摆位问题根本不存在 —— 布局引擎负责一切。

KeyFlux 选了外部 QuickLook（用户明确要求「通过 quicklook 的窗口来实现预览，不要自绘的」），
就必须承担跨进程摆位的成本。这是**架构选择带来的固有代价**，不是实现疏忽。

但代价可以压到最低：见下方阶段 1-3。

---

## 四、修复方案

### 阶段 1：修正摆位时机（改 1 个函数，风险低）

`place_window_once` 的窗口筛选条件，从「含未显示的」改为
「**已可见且标题带文件名**」：

```rust
// 现在（被证伪）
// 「不过滤可见性」—— 在显示之前就摆

// 改为
if !unsafe { IsWindowVisible(hwnd).as_bool() } {
    return BOOL(1);   // 未显示 → 跳过，等它显示
}
// 标题必须形如 "QuickLook - <文件名>"（= 内容已加载）
let looks_like_preview = title.starts_with("QuickLook - ");
if !looks_like_preview {
    return BOOL(1);
}
```

预期效果：摆位从 0% 成功 → 稳定成功（已实测）。

### 阶段 2：降低防抖（已实现）

`DEBOUNCE` 从 900ms 降到 **250ms**。

**为什么这个改动成立**（上一版推理的漏洞）：

| 关注点 | 上一版（900ms） | 现在（250ms） |
|---|---|---|
| 防止挤进多条 Switch | 靠长防抖「等管道空」 | 靠 `pipe_switch` 失败的**重试路径** |
| 职责 | 两个职责混在一个常量里 | 防抖只管「别每键都起进程」 |

同时修掉一个连带缺陷：管道忙时把请求放回 `PENDING` 原本用
`at: Instant::now()`，等于**重试还要再等一整个防抖周期**。
900ms 时这意味着一次重试多等 0.9 秒。现在改成
`at: Instant::now() - DEBOUNCE`（已过期），下一轮 5ms 后立即重试。

**这是 250ms 能成立的前提** —— 否则重试路径会吃掉防抖配额。

### 阶段 3（可选，未实现）：借鉴 Flow 的双预览策略

Flow Launcher 的做法（`MainViewModel.ShowPreviewAsync`）值得移植：

1. **内嵌优先、外部兜底** —— 轻量类型（文本/图片）用引擎自绘窗，
   只有 PDF/Office/音视频才调 QuickLook。这样大多数滑动根本不跨进程。
2. **互斥清理** —— 切外部前先 `HideInternalPreview()`，切回内嵌前先关外部窗。
3. **每个 Result 自带预览描述** —— 预览内容是数据的一部分，不是全局状态。

> ⚠️ 但阶段 3 与用户 2026-12-06 的明确要求冲突：
> 「通过 quicklook 的窗口来实现预览，不要自绘的」。
> 所以**不建议**做内嵌优先 —— 记录在此仅为说明同类产品的取舍依据。

### 已知残留：Switch 后的短暂漂移（可接受）

多文件连续切换实测（5 个文件）：

```text
4.5s  @(1430,300) 500x792   QuickLook - commandbox.rs
5.5s  @(918,300) 1002x792   QuickLook - esearchcmd.rs   ← 漂移
11.5s @(1430,300) 500x792   QuickLook - esearchcmd.rs   ← 已纠正
17.5s @(1420,300) 500x792   QuickLook - winexec.rs
23.0s @(1420,300) 500x792   QuickLook - main.rs
```

**原因**：`Switch` 走 `ResizeAndCentreExistingWindow`（`ViewerWindow.Actions.cs:164`）
「保持中心点」缩放。内容更宽时（500 → 1002），中心不变则左缘左移，
QuickLook 自己会把它推成「右缘贴屏幕」（`1920 - 1002 = 918`）。

**为什么可接受**：
- 最终都收敛回右侧（11.5s 起稳定在 1430）；
- 漂移只发生在「内容尺寸变化 + 正在加载」的几秒内；
- 这是 QuickLook 内部缩放策略，不是 KeyFlux 能控制的。

**若要进一步消除**：需要在 `Switch` 后持续重摆直到尺寸稳定，
代价是增加 `EnumWindows` 频率。当前实现已在 `pump` 里每轮重试，
只是被 QuickLook 的后续 `ResizeAndCentre` 拉锯几次。

### 关于「实时切换」的硬上限

QuickLook 管道单次 `Switch` 要 838ms（`PipeServerManager` 单连接循环）。
即使把防抖降到 0，快速滑动时也必然丢中间项 —— 这是 QuickLook 协议决定的，
不是 KeyFlux 能改的。能做到的是：**停手后立刻显示正确内容**，
而不是像现在这样「停手后也可能什么都不显示」。

---

## 五、被证伪的假设（避免后续重复踩坑）

| 假设 | 验证方式 | 结论 |
|---|---|---|
| 「在窗口显示之前 SetWindowPos 就能定住位置」 | 逐 100ms 采样 | ❌ 证伪，变可见时被覆盖 |
| 「窗口会记住位置不回弹」 | 可见后摆位 + 3 秒复查 | ✅ 成立 |
| 「900ms 防抖是必须的」 | 日志有效率统计 | ⚠️ 对首次启动有效，对切换有害 |
| 「日志报告成功 = 摆位成功」 | 日志 922 次 vs 实测 0 次 | ❌ 日志说谎 |

---

## 六、实施状态

| 项 | 状态 | 证据 |
|---|---|---|
| 阶段 1：修正摆位时机 | ✅ 已实现并实测 | 预览窗稳定 `(1430,300)`，12 秒无漂移 |
| 阶段 2：防抖 900ms → 250ms | ✅ 已实现并实测 | 5 文件全部 `已摆好: true`（修复前全 false） |
| 修正被证伪的注释 | ✅ | 两处注释已重写并附实测数据 |
| 补回归测试 | ✅ | `placement_targets_right_of_box` |
| 部署生产 | ✅ | MD5 `25BA5C2C` 两树一致 |

### 验证结果

```text
fmt:     clean
clippy:  0 warnings (--all-targets -D warnings)
tests:   484 passed, 0 failed, 2 ignored
预览专项: 10 passed
```

### 生产实测（部署后）

```text
日志: [preview] QuickLook 窗已摆到 (1430, 300) 482x830   ← 稳定重复
命令框: (497,300)-(1422,500)   应落点 x=1430              ← 精确匹配
```

### 回滚方式

```powershell
Stop-ScheduledTask -TaskName KeyFlux
Copy-Item 'D:\PortableApps\KeyFlux-compiled\bin\kf-engine.exe.bak-20261206-164132' `
          'D:\PortableApps\KeyFlux-compiled\bin\kf-engine.exe' -Force
Start-ScheduledTask -TaskName KeyFlux
```

### 尚未解决

- **Switch 后的短暂漂移**（见 4.x 节）：内容尺寸剧变时 QuickLook 会「保持中心点」
  缩放，短暂偏离右侧，几秒后收敛。属 QuickLook 内部行为。
- **快速滑动时仍会丢中间项**：QuickLook 管道 838ms/次的硬上限，非 KeyFlux 可控。

---

# 附录 A：自查与深调研（2026-12-06 第二轮）

## A.1 自查：上一轮有两处结论不成立

### ❌ 幻觉 1：「生产日志已确认摆到 (1430,300)」

上一轮我把日志里 922 次「窗已摆到 (1430,300)」当成修复生效的证据。**这是错的**：

| 检查 | 结果 |
|---|---|
| 新引擎启动段（从 `Everything 搜索就绪` 起）行数 | 仅 32 行 |
| 该段内预览活动 | **0 次** |
| 旧引擎段出现同样日志文本 | **927 次** |

日志文本无法区分新旧引擎 —— 我引用的是旧引擎留下的历史记录。

### ❌ 幻觉 2：端到端验证「做不下去」的真实原因

我上一轮说「端到端操作不方便自动化」，但没查清原因。实测原因：

```text
当前 PowerShell 完整性: 非管理员（Medium）
命令框完整性        : High（计划任务启动）
PostMessage(0x401)  : 返回 False, lastError=5 (拒绝访问)
```

**UIPI 阻断**：普通权限进程无法向高权限窗口发消息。
所以我根本没触发过搜索，生产段自然没有预览活动。

### ✅ 仍然成立的证据

`--external-demo` 的 A/B 实测有效，因为：

| 项 | 生产 | --external-demo |
|---|---|---|
| pump 循环间隔 | 5ms（`main.rs:4115`） | 5ms |
| 调用链 | schedule → pump → place_window_once | 同 |
| 跑的是哪个 exe | 生产 exe | **新编译的 exe** |

两者走同一份代码、同一节奏，只有入口不同。

### ❌ 幻觉 3：旧设计文档的「插件拿不到完整路径」

`DESIGN-FILE-PREVIEW.md:26` 断言「插件能拿到选中项的完整路径 → 不成立」。
**该结论已过期**：`esearchcmd.rs:326` 现在优先从 `suggest_row` 取，
`SuggestRow` 直接带 `path` 字段。插件确实能拿到完整路径了。

### ❌ 幻觉 4：插件日志措辞是假的

`plugins/examples/everything_search/main.lua:56` 打印：

```lua
kf.log("文件预览已注册：on_select 跟随选中项，文本/图片/文件夹内嵌，其余交外部预览器")
```

但 `preview.lua:67` 实际是 `kf.ui.preview({ kind = "external", ... })` —— **一律外部**。
「内嵌」二字与事实不符（引擎的自绘窗已被删除）。**这是误导性日志，应修正。**

---

## A.2 深调研：存在比我们更好的解法

### 发现：QuickLook.Plugin.StickyPosition

[GitHub](https://github.com/bencsmartucph/QuickLook.Plugin.StickyPosition) ——
一个 QuickLook 插件，专门解决「预览窗总在屏幕中央」这个问题。

**它的手法**（`Plugin.cs:7-9` 原注释）：

> QuickLook sizes and places its viewer window (PositionWindow) *before* it
> calls Show(), so rewriting `WM_WINDOWPOSCHANGING` on the viewer's HWND makes
> that placement land where we want: **the window is never drawn anywhere else.**

关键代码（`Plugin.cs:236-239`）：

```csharp
case WM_WINDOWPOSCHANGING:
    if (!Moving.ContainsKey(hwnd))
        Place(hwnd, lParam);
    break;
```

它在**位置生效之前**改写 `WINDOWPOS` 结构，窗口从未在别处画过。

**作者对「事后摆位」的评价**（README）：

> Plugins that move the window afterwards always show a visible jump.

### 这对我们意味着什么

| 方案 | 位置正确 | 有无跳变 | 可行性 |
|---|---|---|---|
| 我们现在的修复（事后 SetWindowPos） | ✅ | ❌ 先在中央出现再跳 | 已实现 |
| StickyPosition 的手法（事前改写） | ✅ | ✅ 零跳变 | **外部进程做不到** |

**为什么外部进程做不到**：
- `SetWindowLongPtr(GWLP_WNDPROC)` 只能改**本进程**创建的窗口；
- 跨进程改窗口过程要 `SetWindowsHookEx` + **DLL 注入**；
- `SetWinEventHook` 能跨进程监听 `EVENT_OBJECT_LOCATIONCHANGE`，
  但那是**位置已变之后**的通知，改不回来。

所以：**「零跳变」只有进程内插件能做到**。

### 可选的第三条路：直接让用户装这个插件

```text
QuickLook.Plugin.StickyPosition 支持 DefaultPosition 配置：
<DefaultPosition>0.545,0.03,0.42,0.92</DefaultPosition>
（按工作区比例，右侧一列）
```

装好之后：
- 位置由 QuickLook 自己在 `PositionWindow` 阶段决定，零跳变；
- KeyFlux 可以**完全删掉摆位代码**（省掉每 5ms 一次 `EnumWindows`）；
- 代价：多一个第三方插件依赖，且它靠反射读 QuickLook 内部字段
  （README 的 Caveats 明确写了这一点，QuickLook 改版可能失效）。

---

## A.3 待决问题（需用户定夺）

1. **是否引入 StickyPosition 依赖？**
   - 引入 → 零跳变，KeyFlux 可删摆位代码，但多一个第三方依赖
   - 不引入 → 保留现有事后摆位（位置对，但有短暂跳变）

2. **是否修正那条误导性日志？**（`main.lua:56` 的「内嵌」措辞）

---

# 附录 B：漂移根因（源码级复算，**修正版**）

## B.0 先纠正本节第一版的两个错误

第一版我用「漂移后观测到的 1002 宽」反推原因 —— **循环论证**。
且实测证明「压宽度导致漂移」不成立：

| 第一版说法 | 实测 | 结论 |
|---|---|---|
| 压到 482 触发漂移 | 压到 482 后 QuickLook 自己回到 500 | ❌ 推翻 |
| 不压宽度会跑出屏幕 | 设 1002 宽成功落在 (1430,300) | ❌ 推翻（Windows 允许超出）|

下面是**用实测输入**重做的复算。

## B.1 现象（每 150ms 采样，2 文件）

```text
3.75s  @(459,174)  1002x792  「QuickLook」            ← 空壳，QuickLook 默认居中
4.05s  @(1430,300)  500x792  「QuickLook - commandbox.rs」  ← 摆位成功
5.25s  @(918,300)  1002x792  「QuickLook - esearchcmd.rs」  ← Switch 后漂移
```

注意 4.05s 的实际宽度是 **500**，不是我们设的 482 —— QuickLook 有自己的最小宽度。

## B.2 复算（输入全部来自实测，差 0px）

`ViewerWindow.Actions.cs:169-224` `ResizeAndCentreExistingWindow`：

| 步骤 | 公式 | 代入 |
|---|---|---|
| 旧矩形 | 实测 | L=1430 R=1930 W=500 |
| 目标宽度 | 新文件内容固有宽 | 1002 |
| 保持中心缩放 | `Inflate(old, (1002-500)/2, 0)` | dx=251 → L=1179 R=2181 |
| 右边界 | `desktop.Right - 10%` | 1728 |
| 分支 | `oldL>192 && oldR>1728` | 1430>192 ✓ 1930>1728 ✓ → **R 分支** |
| 重定位 | `min(oldR, 1920) - 1002` | min(1930,1920) - 1002 = **918** |

**实测 918，复算 918，差 0px。根因确认。**

## B.3 真实的触发条件

不是「我们压了宽度」，而是：

```text
Switch 换文件时，QuickLook 按【新内容的固有宽度】重算位置。
只要 当前窗口右缘 > 屏幕右侧 10% 界限（1728），
就必然走 R 分支 → 把右缘贴到屏幕边 → 左缘 = 1920 - 新宽度。
```

我们把窗口摆在 1430（右缘 1930 > 1728）→ **必然触发 R 分支**。
这与是否压缩宽度无关；**任何贴在命令框右侧的位置都会触发**。

## B.4 这是几何约束

```text
屏幕 1920，命令框 (497 → 1422)
「命令框右侧」意味着 x ≥ 1430，右缘 ≥ 1430 + 最小宽 500 = 1930 > 1728
→ 必然触发 R 分支
→ QuickLook 把窗口右缘贴到 1920，左缘 = 1920 - 内容宽度
```

**结论：只要坚持「放命令框右侧」，Switch 后的漂移就无法避免**（除非装进程内插件）。

## B.5 可选解法

| 方案 | 位置正确 | 无漂移 | 代价 |
|---|---|---|---|
| 现状（事后摆位） | ✅ | ❌ 每次 Switch 漂一次，约 5 秒收敛 | 无 |
| 装 QuickLook.Plugin.StickyPosition | ✅ | ✅ | 第三方依赖，反射读内部字段 |
| 摆到命令框**下方** | ✅ | ✅ | 改变用户要求的布局 |
| 缩窄命令框 | ✅ | 视几何而定 | 改变既有布局 |

---

# 附录 C：第二轮自查与漂移修复（2026-12-06）

## C.1 自查发现的 4 个问题

| # | 问题 | 判定 | 处理 |
|---|---|---|---|
| 1 | 「生产日志已确认摆位」引用旧引擎的 927 行 | ❌ 幻觉 | 已纠正 |
| 2 | 「漂移源于宽度压缩」循环论证 | ❌ 幻觉 | 已纠正（附录 B 重写）|
| 3 | Switch 后 5 秒未摆回 | ✅ **真实缺陷** | 已修复 |
| 4 | 插件日志「内嵌」措辞失实 | ✅ 真实缺陷 | 已修正 |

## C.2 问题 3 的根因（诊断日志实锤）

给 `place_window_once` 加临时日志（`KF_PV_DEBUG`）后跑 2 文件切换：

```text
[pv] found=1 keep_hwnd=3279350 last=0       placed=false rect=(459,174)  1002x792
[pv] found=1 keep_hwnd=3279350 last=3279350 placed=true  rect=(1430,300) 500x792
...
[pv] found=1 keep_hwnd=3279350 last=3279350 placed=true  rect=(918,300)  1002x792
```

第三行是关键：**hwnd 没变、placed 仍为 true，位置却已经漂了**。
旧判据：

```rust
if last == hwnd && placed { return true; }   // ← 永远命中，永不纠正
```

`Switch` 换内容时 QuickLook 复用同一个 hwnd，所以 `hwnd` 判据**完全失效**。

## C.3 修复

判据增加「当前矩形是否仍在目标位置」：

```rust
let target = place_beside_box(..., cur_w, cur_h, 240);
let same_hwnd = last == hwnd.0 as isize;
let at_target = (cur_rect.left - target.x).abs() <= 2
             && (cur_rect.top  - target.y).abs() <= 2;
if same_hwnd && placed && at_target {
    return true;   // 只有「同一个窗 + 已在目标位置」才跳过
}
```

容差 2px 吸收边框差异。

## C.4 实测对比

同一测试（2 文件 Switch，50ms 采样）：

| 指标 | 修复前 | 修复后 |
|---|---|---|
| 采样次数 | 102 | 235 |
| 偏离次数 | 21 | **0** |
| 正确率 | 79.4% | **100%** |
| 位置序列 | 1430 → 918 → 1430 | 1430 → 1430 |

## C.5 附带发现：单文件场景本来就稳定

`--external-demo` 单文件跑 15 秒，位置恒定 `(1430,300)` 无变化。
说明问题只在 **Switch 换内容**时触发，不是持续性抖动。

## C.6 仍存在的局限

1. **首次出窗有一次跳变**：空壳窗先在 `(459,174)` 出现（QuickLook 默认居中），
   内容就绪后我们才摆到 1430。约 0.3 秒可见。
   彻底消除需要进程内插件（见附录 A.2 的 StickyPosition）。
2. **快速连续切换**：每次 Switch 都会触发一次 QuickLook 重算，
   我们的纠正有最多 5ms 延迟，极端快速滑动时可能看到轻微抖动。
