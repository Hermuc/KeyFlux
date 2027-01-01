# KeyFlux 文件预览：自建独立窗口方案

> 🔴 **历史文档**：文中提到的 `.lua` 插件文件已随 Lua 运行时移除；现行插件架构见
> [PLUGIN-ARCHITECTURE.md](./PLUGIN-ARCHITECTURE.md)。

> 2026-12-06｜放弃 QuickLook，自建预览窗
> 每处技术判断附实测或源码证据

---

## 零、需求与结论

**需求**：预览功能仿照 Flow Launcher / PowerToys Peek 等软件，放弃调用 QuickLook，但**仍必须是独立窗口**。

**结论**：采用 **PowerToys Peek 的分层工厂路线** ——
> 2027-01-01 注：系统 `IPreviewHandler` 预览已按 winsafe 迁移方案移除（无安全 COM 封装），`External` 类型直接显示可读降级提示；以下为历史设计记录。

> 自绘文本/图片/文件夹，重量级格式交给系统 `IPreviewHandler`（COM）。

### 为什么是这条路（9 款产品调研）

| 产品 | 预览实现 | 可移植性 |
|---|---|---|
| **PowerToys Peek** | WinUI3 独立窗 + `IPreviewHandler` 工厂分层 | ✅ **高**：接口已被 windows crate 导出 |
| **Listary V7** | Rust 重写，自带预览面板 | ✅ 高：同技术栈（闭源，无源码可抄）|
| **Everything** | 系统缩略图 + 预览处理器 | ✅ 高：与 Peek 同路线 |
| **Wox v2** | Flutter 前端 + Go 后端 | ⚠️ 中：思路可借鉴 |
| **Flow Launcher** | WPF **内嵌**面板 + 可选外部 | ⚠️ 中：内嵌与「独立窗口」要求冲突 |
| uTools | Electron BrowserView | ❌ 依赖 Electron 运行时 |
| Keypirinha | Python 插件 | ❌ 无文件预览实现 |
| Alfred | macOS QLPreviewPanel | ❌ 平台不同 |
| QuickLook | 独立窗 + 管道协议 | ❌ 已决定放弃 |

---

## 一、关键技术验证（已实测通过）

### 1.1 windows crate 已导出 IPreviewHandler

```text
kf-engine/Cargo.toml: windows = "=0.62.2"
registry/windows-0.62.2/.../Win32/UI/Shell/mod.rs => 有 IPreviewHandler
```

方法签名（源码）：`SetWindow` / `SetRect` / `DoPreview` / `Unload` / `SetFocus`。

**零新依赖**。

### 1.2 项目已有 COM 基础设施

`kf-engine/src/audio.rs:31-37` 已在用：

```rust
CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED
```

`Cargo.toml` 已启用 `Win32_System_Com` / `Win32_UI_Shell` / `Win32_Graphics_Imaging`。

### 1.3 Spike 实测：能真正驱动预览处理器

`_spike/ipreview` 最小程序输出：

```text
CoInitializeEx => HRESULT(0x00000000)
CoCreateInstance(IPreviewHandler) => OK
cast -> IInitializeWithFile => OK
Initialize(...kf-test.pdf) => OK
RegisterClassW => atom=49618
CreateWindowExW => HWND(0x30ce6)
SetWindow => OK
SetRect => OK
DoPreview => OK  ★ 关键成功
```

**PDF 在自建窗口里渲染成功，全程不碰 QuickLook。**

---

## 二、本机 IPreviewHandler 覆盖实测（重要约束）

扫描注册表 `ShellEx\{8895b1c6-b41f-4c1c-a562-0d564250836f}`：

| 项 | 数量 | 说明 |
|---|---|---|
| 注册登记 | 30 个 | 扩展名 → CLSID 映射存在 |
| **真正可用** | **3 个** | `.pdf` / `.3mf` / `.contact` |
| 失效 | 27 个 | CLSID 键不存在（Office/WPS 卸载残留）|

**本机未装 Office**（只有卸载残留），WPS 也未注册预览处理器。

### 由此得出的分层策略

| 类型 | 实现方式 | 覆盖 |
|---|---|---|
| 文本 | 引擎自读 + GDI 绘制 | `.txt .md .rs .json .log` 等全部 |
| 图片 | WIC 解码 + GDI 绘制 | `.png .jpg .bmp .gif .webp` |
| 文件夹 | 读目录 + 绘制条目 | 目录 |
| PDF 等 | `IPreviewHandler` 内嵌 | 取决于系统注册情况 |
| 其他二进制 | 显示文件元信息 | 兜底 |

> ⚠️ **诚实结论**：本机 Office 没有可用处理器，所以 `.docx/.xlsx/.pptx` 会落到「元信息」。
> 这不是实现缺陷，是系统没装 Office。装了 Office/WPS 并注册后自动生效。

---

## 三、架构（照搬 uilist 七分法）

```text
kf-core/src/preview.rs          纯逻辑（零 Win32，可任意平台单测）
  ├─ classify(path, is_folder) -> PreviewKind
  ├─ text_read_plan(size) -> (limit, truncated)
  ├─ image_within_limit(w, h) -> bool
  └─ split_preview_lines(text, max_lines) -> Vec<String>

kf-engine/src/previewwin/
  ├─ mod.rs          门面：open / update / close / is_visible
  ├─ model.rs        PreviewContent 枚举（纯数据）
  ├─ theme.rs        配色（与「素笺 · Sujian」共享卡片主题同源）
  ├─ layout.rs       几何：贴命令框右侧、内边距、可见行数
  ├─ paint.rs        GDI：标题栏 + 正文/图片 + 滚动条
  ├─ content.rs      内容加载：读文本、WIC 解码、目录列举
  ├─ handler.rs      IPreviewHandler 封装（COM）
  └─ window.rs       单例窗口 + 消息循环 + 滚动
```

### 为什么单例窗口

当前 QuickLook 方案最大的痛点就是「窗口位置被第三方控制」。自建窗由我们自己
`SetWindowPos`，位置绝对可控，**不存在 QuickLook 的 R 分支漂移问题**
（见 `PREVIEW-DEFECT-AND-FIX.md` 附录 B）。

### 不抢焦点

沿用 `clipwin` / `translatewin` 的三件套：

```rust
WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST
SW_SHOWNOACTIVATE
```

---

## 四、实施阶段

| 阶段 | 内容 | 验证方式 |
|---|---|---|
| 1 | `kf-core/src/preview.rs` 纯逻辑 | 单测（负向对照） |
| 2 | 窗口骨架 + 贴位 + 不抢焦点 | 截图 + 位置断言 |
| 3 | 文本/图片/文件夹渲染 | 像素回读 |
| 4 | `IPreviewHandler` 接入 | PDF 实际渲染 |
| 5 | 接入 `kf.ui.preview` + 删除 QuickLook 调用 | 端到端实测 |

---

## 五、与旧方案的关系

- `previewwin/extern_preview.rs`（QuickLook）将被删除或保留为可选降级；
- `plugins/examples/everything_search/lua/preview.lua` 改为调用内嵌预览；
- `docs/PREVIEW-DEFECT-AND-FIX.md` 保留作为历史记录（记录 QuickLook 方案的
  三个根本缺陷：位置被覆盖、防抖效率 6.6%、Switch 后漂移）。

---

## 六、spike 产物处置

`_spike/ipreview` 是验证用临时工程，实现完成后删除。

---

## 七、实施结果（2026-12-06 实测）

### 7.1 四类内容全部通过

| 类型 | 实现 | 截图证据 | 实测表现 |
|---|---|---|---|
| 文本 | 引擎读 + GDI | `_Temp/kf-native-preview.png` | 行号 1-N 右对齐、等宽、截断提示 |
| 图片 | WIC + StretchDIBits | `_Temp/kf-img-preview.png` | 等比缩放居中、底部标 `256 × 256` |
| 文件夹 | 读目录 + 绘制 | `_Temp/kf-folder-preview.png` | 目录在前、大小右对齐 |
| PDF | `IPreviewHandler` | `_Temp/kf-pdf-fixed.png` | 正文 + 完整阅读工具栏 |

窗口位置恒为 `(1430,300) 482x832`（命令框右缘 1422 + 8px），
12 秒采样无漂移 —— 旧 QuickLook 方案的三个缺陷全部消失。

### 7.2 踩到的两个坑（都属静默失败，只有截图能发现）

#### 坑 1：`WM_CREATE` 里绑 USERDATA 会让窗口创建失败

**现象**：`CreateWindowExW` 返回 NULL，`GetLastError` = 0
（报「操作成功完成」这种自相矛盾的错误），窗口建不出来。

**原因**：在 `WM_CREATE` 分支里读 `lpCreateParams` 再 `SetWindowLongPtrW`，
打断了创建流程。

**修法**：改为创建成功**之后**立刻绑定：

```rust
let mut state_ptr = Some(Box::into_raw(st));
let hwnd = CreateWindowExW(..., None, ...)?;   // lpParam 传空
SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);
```

**教训**：不要依赖窗口过程在创建期的调用时序。

#### 坑 2：漏绑 USERDATA 导致窗口一片白

**现象**：窗口出现、可见性 true，但截图全白，**没有任何报错**。

**原因**：`state_of()` 恒返回 `None`，`WM_PAINT` 里什么都不画。

**修法**：同坑 1（创建后绑定）。

**教训**：`PrintWindow` + 像素采样是唯一能发现这类问题的手段。
「窗口可见」不等于「画了内容」。

#### 坑 3：GUID 解析把 data4 当两个 u16

**现象**：PDF 预览报 `0x80040154 没有注册类`，
但同一 CLSID 在 spike 里用 `GUID::from_u128` 能成功。

**原因**：

```rust
// ❌ 错：把 "A7D9" 当 u16 拆再取高低字节
let d4a = u16::from_str_radix("A7D9"[0..2], 16);   // = 0xA7
d4[0] = (d4a >> 8) as u8;                          // = 0x00  ← 丢了
d4[1] = (d4a & 0xFF) as u8;                        // = 0xA7
```

得到 `[00,A7,00,D9,...]` 而不是 `[A7,D9,4B,27,...]`。

**修法**：data4 逐字节解析（8 个字节：2 + 6）。

**教训**：原测试只断言 `data1/2/3`，data4 错了照样绿。
补了 `parses_pdf_clsid_all_bytes`（断言全部 16 字节）
与 `parse_matches_from_u128`（与 `from_u128` 交叉验证）两条。

这与 `gdi::theme_accent_is_coloref_not_rgb` 是同一类教训：
**只测「看起来对的部分」等于没测**。

### 7.3 门禁

```text
kf-core/src/preview.rs        17 个测试
kf-engine previewwin          28 个测试
```

（完整结果见下方提交记录）

### 7.4 与旧方案的关系

- `previewwin/extern_preview.rs`（1049 行）已从 `mod.rs` 移除，**不再参与编译**；
- `luahost.rs` 的 `kf.ui.preview` 改调 `previewwin::preview()`，
  `kind` 参数保留但忽略（旧插件无需改动）；
- `kf.ui.preview_close` 改调 `previewwin::close()`；
- `esearchcmd.rs` 移除 QuickLook 预热（自建窗无跨进程冷启动）；
- 自检入口改为 `--preview-demo` / `--preview-multi`。
