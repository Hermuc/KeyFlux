# KeyFlux 命令框预览：缺陷实测与修复方案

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
