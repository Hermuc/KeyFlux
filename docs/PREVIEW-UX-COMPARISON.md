# 预览窗体验优化：竞品对比与改进清单

> **历史文档**：2026-12-06 体验优化调研快照；Lua 预览已随 Lua 运行时移除，现行预览见 `docs/DESIGN-PREVIEW-NATIVE.md` 与 `kf-engine/src/previewwin/`。

> 2026-12-06｜自建预览窗已上线，本轮只谈**使用体验**，不谈架构
> 每条都附竞品依据 + 我们的实测现状

---

## 一、先说结论

我们当前的预览窗，**只有滚轮滚动是真的能用**。其余交互要么没做，要么是死代码。

| 严重度 | 项 | 现状 |
|---|---|---|
| 🔴 高 | 键盘交互 | **死代码**：窗口 NOACTIVATE，永远收不到 WM_KEYDOWN |
| 🔴 高 | 拖动窗口 | **空实现**：读了坐标就丢弃 |
| 🟡 中 | 关闭方式 | 只能由命令框关闭，用户无法直接关 |
| 🟡 中 | 打开文件 | 无（回车无反应） |
| 🟢 低 | 图片缩放 | 无 |
| 🟢 低 | 元信息悬停 | 无 |

---

## 二、竞品依据

### PowerToys Peek（官方文档 learn.microsoft.com/windows/powertoys/peek）

> To close Peek, press **Esc** or **Ctrl + W**.
> **Open with** or **Enter** to open the current file with the default program.
> Hover over the preview to see extra information about the file, including its size, type, and when it was last modified.
> **Delete** key to move the current file to the Recycle Bin.
> Pin the preview window position and size.

**关键设计**（原文）：

> In previews that you can interact with, such as PDF, Markdown, text, HTML, and archive previews,
> the arrow keys scroll the content and move through text **instead of switching files**.
> To go to the previous or next file from anywhere in the Peek window, including inside these previews,
> press **Alt + Left** or **Alt + Right**.

> When Peek opens, none of the title bar buttons have keyboard focus, so pressing Space again
> doesn't accidentally pin the window or open the file.

### QuickLook（README 快捷键表）

```text
Space          Toggle preview
Esc / Space    Close window
Enter          Open file
↑ ↓            Next / Previous
← →            Navigate files
Page Up/Down   Scroll content
Home / End     Jump to start/end
Wheel          Zoom (images)
Ctrl + Wheel   Zoom (PDFs)
L-Click Drag   Rotate 3D
```

> Pro Tip: You can navigate files using arrow keys **even when the preview window isn't focused**.

**这条 Pro Tip 正是我们的痛点**：QuickLook 能做到「不聚焦也能用箭头」，靠的是全局钩子。

---

## 三、根因分析：为什么键盘是死代码

### 实测证据

```text
窗口句柄: 461972
前台窗口: 3933454
相同: False                    ← 预览窗不是前台

EX_STYLE = 0x8000088
  WS_EX_NOACTIVATE(0x08000000): True    ← 永远无法获得焦点
  WS_EX_TOOLWINDOW(0x80): True
  WS_EX_TOPMOST(0x8): True
```

### 推论

`WS_EX_NOACTIVATE` 的语义就是「点击不激活」。既然窗口永不成为前台，
`WM_KEYDOWN` 就永远不会投递给它的窗口过程 —— `window.rs` 里那段
`WM_KEYDOWN` 处理是**彻底的死代码**。

### 为什么当初还是这么写了

因为**不抢焦点是硬需求**（用户要能在命令框里继续打字）。这两者天然矛盾：

- 抢焦点 → 能收键盘，但用户没法继续输入
- 不抢焦点 → 能继续输入，但收不到键盘

QuickLook 的解法是**全局键盘钩子**（它本来就有），Peek 的解法是
**焦点在窗口内时接管**（Peek 是可以聚焦的普通窗口）。

### 我们的可行解

| 方案 | 做法 | 代价 |
|---|---|---|
| A | 命令框转发按键（新增 0x40D 协议） | 要改命令框 crate + 引擎两侧 |
| B | 引擎已有 WH_KEYBOARD_LL 钩子，在那里判断 | 引擎本来就有钩子，改动小 |
| C | 让预览窗可聚焦（去掉 NOACTIVATE） | ❌ 违反「不抢焦点」硬需求 |

**推荐 B**：引擎已经装了 `WH_KEYBOARD_LL`（`esearchcmd.rs:33` 附近），
在钩子里判断「预览窗可见 + 命令框可见」时把 PageUp/PageDown 等键
转给预览窗，然后吞掉事件。这样不改命令框、不改协议。

---

## 四、优化清单（按用户可感知程度排序）

### P0：让已有代码真的生效

#### 1. 键盘滚动（修死代码）

- **竞品**：Peek「箭头滚动内容」、QuickLook「Page Up/Down Scroll content」
- **现状**：死代码
- **做法**：走方案 B，在低级钩子里转发
- **键位**：PageUp/PageDown（整页）、Ctrl+Home/Ctrl+End（首尾）

#### 2. 拖动窗口

- **竞品**：Peek 可拖、QuickLook 可拖
- **现状**：`let _ = (x, y)` 空实现
- **做法**：`WM_MOUSEMOVE` 里按增量 `SetWindowPos`；拖过后记住位置，
  下次预览同一文件不重置（对齐 Peek 的 pin 语义）

### P1：用户最可能想按的键

#### 3. 回车打开文件

- **竞品**：Peek「Enter to open」、QuickLook「Enter Open file」
- **现状**：无
- **做法**：钩子拦截回车 → 调 `winexec` 打开当前预览的路径

### P2：锦上添花

#### 5. 滚轮缩放图片

- **竞品**：QuickLook「Wheel Zoom (images)」
- **现状**：滚轮只滚动，图片没有缩放
- **做法**：`PreviewContent::Image` 时滚轮改缩放系数（0.25x–4x），
  居中显示；双击复位 100%

#### 6. 悬停显示完整路径

- **竞品**：Peek「Hover to see extra information」
- **现状**：标题栏只显示文件名，路径完全看不到
- **做法**：`WM_MOUSEMOVE` 在标题栏区域时显示 tooltip（或用状态行）

#### 7. 复制路径

- **竞品**：Peek 有 Copy
- **现状**：无
- **做法**：Ctrl+C 复制当前预览文件路径

### P3：竞品也没有，不必做

- 3D 旋转（QuickLook 的 L-Click Drag Rotate 3D）—— 极少数场景
- Delete 删除文件（Peek 有）—— 预览窗里删文件风险高，不做

---

## 五、关于「同步加载会拖慢命令框」—— 实测推翻了我的推测

### 我原本的判断

`content::load` 是同步的，在 `kf.ui.preview` 调用栈里直接跑，
所以我推测「预览大文件时会拖慢命令框的按键响应」。

### 实测结果

| 样本 | 大小 | 总耗时（含 2 秒固定消息循环）| 实际加载 |
|---|---|---|---|
| kf-engine.log | 15.4 MB | 2.06 秒 | ~0.06 秒 |
| test.png | 7.8 MB | 2.16 秒 | ~0.16 秒 |

**结论：加载不是瓶颈。** 原因：

- 文本只读前 256 KiB（`TEXT_PREVIEW_LIMIT`），15 MB 的日志也是 0.06 秒；
- 图片有像素上限（`IMAGE_MAX_PIXELS` = 4000 万），7.8 MB 的 PNG 解码 0.16 秒。

### 所以这一条不该做

我原本把它列在 P1，实测后**降级为不做**。改成异步会增加状态机复杂度
（加载中/完成/取消），换来的收益是 0.06–0.16 秒 —— 不值得。

**这正是「先实测再下结论」的价值**：如果不测，就会为一个不存在的问题
引入一堆并发代码。

---

---

## 八、纠正：Esc 关闭不该列为优化项（用户指出）

### 用户的意见

> Esc / 空格 关闭不需要，esc 本来就会关闭命令框，功能重复了

**这是对的。** Esc 由命令框处理（`APP_CANCEL`），命令框关闭时预览窗理应
跟着关 —— 预览窗是命令框的附属物，不是独立应用。把它单列为「优化项」
是把已经工作的机制当成了缺失。

### 但顺着这句话查下去，发现一个真缺陷

「Esc 能关命令框」→ 那**预览窗跟着关吗**？查 `esearch_end`：

```rust
// 修复前（esearchcmd.rs:184）
let n = crate::winexec::close_quicklook_preview();
```

**它关的是 QuickLook，不是自建窗。** 换成自建窗后这一行忘了改，
后果是：

| 场景 | 实际行为 |
|---|---|
| 按 Esc 关命令框 | 命令框隐藏 ✅ |
| 预览窗 | **仍然可见，浮在最上层挡着底下的应用** ❌ |
| 怎么才能清掉 | 再触发一次预览，或重启引擎 |

### 修复与验证

```rust
// 修复后
crate::previewwin::close();
```

实测（`--preview-multi` 跑完 + 检查窗口句柄）：

```text
窗口已出现: 984434  可见: True
结束后句柄: 0
窗口仍存在: False
  ✅ 已关闭，无残留
```

### 顺带清掉死代码

`close_quicklook_preview` 没有调用方后，clippy 报 `never used`，
已删除（连同它的 100 行枚举逻辑）。删除时发现那段注释被历史编辑
拼错了 —— 「按映像名结束进程」的文档跑到了 QuickLook 函数头上，
已一并理清。

### 这条纠正的价值

如果不去核实「预览窗到底跟不跟着关」，这个缺陷会一直藏着：
用户按 Esc 关掉命令框，预览窗还在那儿，得再操作一次才能消失。
**用户的质疑往往能牵出比原问题更重要的东西。**

---

## 六、优先级建议（实测修正后）

| 优先级 | 项 | 理由 |
|---|---|---|
| **P0** | 键盘滚动（修死代码） | 已经写了但不生效，最亏 |
| **P0** | 拖动窗口 | 空实现，用户一拖就发现 |
| **P2** | 回车打开、滚轮缩放、悬停路径 | 提升但非必需 |
| ~~P1~~ | ~~异步加载~~ | **实测推翻，不做** |

---

## 七、竞品有但我们判断不必做的

| 项 | 竞品 | 为什么不做 |
|---|---|---|
| Delete 删除文件 | Peek | 预览窗里删文件风险高，误按代价大 |
| 3D 旋转/平移 | QuickLook | 极少数场景（3D 模型预览） |
| 固定窗口位置 | Peek | 我们的位置由引擎控制，用户手动固定会与「贴命令框」冲突 |
| 编辑文本 | — | 预览不是编辑器，越界 |