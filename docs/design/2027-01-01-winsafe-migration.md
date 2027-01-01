# 2027-01-01 winsafe 全量迁移设计与 Phase 0 spike

## 决策

- 目标（已达成）：删除 `kf-win-ffi` 及外部路径依赖，本仓自有源码 `unsafe` 归零，平台层只经安全 crate（winsafe / windows-window / win-win / rfd / tokio / win32job / tiny-gdi / image / cpal / clipboard-win 等）访问 Win32。
- 已确认的功能取舍：
  - 移除全局钩子 vk→char 的 `ToUnicodeEx` 翻译；改为安全 `MapVirtualKey(VK_TO_CHAR)` + Shift/CapsLock 近似（非美式布局 AltGr 近似）。
  - 移除逐应用音频会话（`IAudioSessionManager2`）、COM 文件预览（`IPreviewHandler`）、Shell 缩略图（`IShellItemImageFactory`）。
  - WIC 图标解码改纯 Rust `image`。
- winsafe 安全窗口 API 的结构约束（Phase 0 前已核对源码）：
  - `WindowModeless` 只能在父窗口创建前构造（`raw_modeless.rs`、`window_modeless.rs` 断言），窗口在父窗口 `WM_CREATE` 时统一创建。
  - `WindowModeless` 坐标相对父窗口客户区；父窗口需可见，owned popup 才随父窗口正常显示。
  - 高层事件 `.wm(ident: co::WM, ...)` 只接受 `co::WM` 常量；winsafe 无 `WM_APP`/`WM_USER` 常量，自定义消息需 `unsafe co::WM::from_raw`，因此必须改为标准消息/安全 IPC 或取消消息协议。
  - winsafe 的 `HDC::DrawText` 在 `user` feature 下提供，文本绘制可直接用 `co::DT`；`HDC::DrawText` 仍在 `gdi` 侧被 `paint` 封装。
  - winsafe 钩子接口是安全的：`HHOOK::SetWindowsHookEx(co::WH, extern "system" fn, ...)` + `CallNextHookEx`。

## 架构

```
kf-core            纯状态机/协议类型
kf-win::sys        winsafe 安全封装（advapi/kernel/user/gdi/shell/taskschd/comctl）
kf-win::surface    Host + Surfaces + 渲染 + 事件桥
kf-win::services   注册表/剪贴板/全局钩子/任务计划/托盘
kf-engine          控制器 + 窗口视图 + 钩子分发
```

- 单一 `HostWindow`（`WindowMain`）：1x1 离屏、`WS_POPUP | WS_VISIBLE`、`WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`，作为全部 owned modeless 表面的 owner/message host。
- 约 11 个固定单例可见表面启动时一次创建（`Surfaces` 聚合持有），之后只做 show/hide/reset；消息辅助窗口（`msgwin`、`quickswitchwinevent` 等）合并进宿主事件通道。
- 统一像素渲染：`Vec<u8>` 表面 + 安全 HDC（`SetDIBits`/`UpdateLayeredWindow`）；不再使用 `CreateDIBSection`。
- 事件流：winsafe 事件闭包只把输入翻译为 `kf-core` 类型化事件/控制器调用，业务状态留在纯逻辑层。
- 命令框优先合并为引擎内 winsafe modeless + 原生输入控件；若 IME/焦点兼容性不通过，再保留独立进程并把 IPC 收敛到 `kf-win::ipc`（命名管道/共享内存 + 类型化消息）。

## Phase 0 spike 结果（`D:\Temp\ws-spike2`，throwaway）

构建环境：`config-ui-reactor/env.ps1`（Rust 1.98.1 MSVC 14.44.35207 + SDK 10.0.26100.0），`winsafe = "=0.0.29"`（features: gui, gdi, user, kernel, shell）。

验证项与实测：

| 项 | 结果 |
|---|---|
| `HHOOK::SetWindowsHookEx(WH::KEYBOARD_LL, extern "system" fn, ...)` + `CallNextHookEx` | 安全代码编译通过，运行时安装成功 |
| `WindowMain` 1x1 宿主 + 两个 `WindowModeless` 在 `run_main` 前预创建 | 运行时成功，两个 overlay 可见、TOPMOST、TOOLWINDOW、NOACTIVATE |
| `WindowModeless` 位置语义 | 坐标为相对宿主客户区；宿主位于屏幕 (960,600) 时，请求 (200,200) 的 popup 落在 (1160,800) |
| 宿主可见性 | 宿主 `WS_VISIBLE` 1x1；owned popup 正常显示（`IsWindowVisible=true`） |
| `wm_paint` + 安全 `BeginPaint` + `HDC::TextOut` 绘制中文/英文 | 安全 API 可用，无 unsafe |
| 4 秒后跨线程 `run_ui_thread` + `WindowMain::close` 退出消息循环 | 正常退出，返回码 0 |

结论：方案可行。实现时需在 `Host` 创建后把窗口移到屏幕外固定原点（或记录偏移），`Surfaces` 中统一把目标屏幕坐标换算成相对宿主客户区坐标；窗口显示/隐藏用 winsafe 安全 HWND 方法。

## 2027-01-01 落地实现（与 Phase 0 计划的差异）

- **窗口层**：winsafe `WindowModeless` 只能父窗口创建前构造，且高层事件闭包不接受 `WM_APP/WM_USER` 常量；实际采用组合：
  - `win-win`（安全 `WindowClass`/`WindowProc` trait，保留自定义窗口类名与任意消息码，兼容 AHK `ahk_class MyKeymap_Command_Input` / `KeyFluxEngineMsg` 等旧协议）；
  - `windows-window` 仅提供安全消息泵 `pump()/run_with()`；
  - `winsafe` 提供全部窗口/消息/GDI 方法（`BeginPaint` guard、`HDC::DrawText`/`FillRect`/`BitBlt`/`StretchBlt`/`SetDIBits`、`UpdateLayeredWindow`、`SetLayeredWindowAttributes`、`SetWindowRgn`、`SetTimer`、`ShowWindow`、`SetWindowPos`、`GetWindowText/GetClassName`、`GetMonitorInfo` 等）。
  - winsafe `HWND` 不可 Clone 且 `from_ptr` 为 unsafe：`kf_win::winhost::{to_winsafe,from_winsafe}` 用 `EnumWindows/EnumChildWindows` 按句柄值安全反查，其余安全方法直接调用。
- **kf-win 新模块与替换**：
  - `winhost`：类注册、自定义类窗口创建（回调返回 `Option<isize>`）、消息泵、销毁。（`copy_data`/`in_send_message`/`write_utf16_raw` 随 2027-01-01 窗口消息协议退役已删除，见 `2027-01-01-tech-debt-cleanup.md` DR-TD-01。）
  - `paint`：基于 `&winsafe::HDC` 的 `fill_rect`/`round_rect`/`draw_text`/字体/测量/裁剪封装；圆角绘制改用路径 `RoundRect` 避开 winsafe 0.0.29 `HRGN::CreateRoundRectRgn` 参数缺陷。
  - `hook`：`hook_key/hook_mouse` 经自身进程 `ReadProcessMemory` 读取 `KBDLLHOOKSTRUCT/MSLLHOOKSTRUCT`；`Hook` 仍为 winsafe `SetWindowsHookEx` + RAII。
  - 其余：注册表/剪贴板/对话框(rfd)/任务计划/快捷方式(COM winsafe)/Shell 图标/音效(cpal)/系统(Job→win32job、单实例→single-instance、语言→sys-locale、Ctrl+C→ctrlc、DPI→嵌入 manifest、SPI→winsafe Monitor/SetSystemCursor、CoInitialize→winsafe guard)/共享内存(file mapping winsafe)/管道(tokio named pipe)/图片解码(image)。
- **引擎与面板窗口**：tipwin、menusurface、brightnesspanel、quickswitchoverlay、collecttext、msgwin、tray、pluginpanel、previewwin、translatewin、uilist、command-input 全部改 `winhost` + winsafe；`dwmround` 因 winsafe 无 `DwmSetWindowAttribute` 已删除（圆角降级为直角）；`previewwin` 的 COM 预览处理器占位与 `External` 分支已清理；`translatewin` 去掉子 EDIT，改为窗口内自管输入与 IME 消息；`msgwin` 改命名管道通知接收器。
- **命令框**：`backend_gdi.rs` 改 `tiny-gdi` 离屏画布 + 纯像素 `compose` + winsafe `SetDIBits`/`UpdateLayeredWindow`；`shell_icon.rs` 改 `image` 解码 `.ico`/PE 内嵌图标（Shell 关联/文件夹图标留空降级）；控制/查询/通知三管道取代引擎侧 `PostMessage/SendMessage/SendMessageTimeout`，旧 0x4xx/WM_COPYDATA/WM_GETTEXT 窗口 handler 已于 2027-01-01 删除（当时为临时兼容保留，见 `2027-01-01-tech-debt-cleanup.md` DR-TD-01）。
- **明确功能差异/降级**：
  - 移除逐应用音频会话与音量面板（sound 动作 `is_implemented=false`）；外层音频/音量面板已删。
  - 移除 COM 文件预览处理器（External 预览显示可读降级提示）；移除 Shell 缩略图/系统关联图标（仅 .ico 与 PE 内嵌图标）。
  - 移除 DDC/CI 亮度路径（仅 WMI 路径）；移除 `ToUnicodeEx`，`keychar` 改 `MapVirtualKey(VK_TO_CHAR)` + Shift/CapsLock 近似（非美式布局 AltGr 近似）。
  - `dwmround` 圆角关闭；`set_window_dark_mode` 安全降级返回 false。
  - 外部窗口关闭/移动改“置前 + Alt+F4 / 模拟拖动 20px”（winsafe 无安全 `PostMessage/SendMessage`）；`dialoginspector` 读跨进程地址栏降级为 `GetWindowText`（ANSI 路径不再产生）。
  - `window_picker` 提交/取消由线程消息改为 `WM_TIMER` tick（最坏约一个 throttle）；`quickswitchoverlay` 鼠标离开由 30ms 定时器轮询替代 TrackMouseEvent；`read_back_pixels` 改安全桌面抓取 `gdi-capture`。
  - `timeBeginPeriod/timeEndPeriod` 删除（默认 15.6ms tick）；`SetConsoleCtrlHandler` 改 `ctrlc` 线程回调；`SetSuspendState` 改 `rundll32 powrprof.dll,SetSuspendState`；`QueryFullProcessImageName` 最长路径受 winsafe MAX_PATH+1 限制；`window_picker` 恢复光标只恢复 `OCR_NORMAL`。
  - 无原生 EDIT 的翻译窗输入区不支持拖动选择/撤销/内部滚动；命令框文本渲染抗锯齿与旧 GDI 有细微差异。
- **验证基线**（2027-01-01）：
  - `tools/unsafe-audit.ps1`：12 个自有 crate `src/examples/tests` 全 0，TOTAL 0。
  - `kf-win` 30、`kf-core` 1258 passed/2 ignored、`kf-engine` 409 passed/5 ignored、`command-input` 172 passed/1 ignored、`config-ui-reactor` 455+9+4、`kf-plugin-host`/`launcher`/`kf-log`/`plugins`/`devtools`/`config-ui-gpui`（1.100.1）fmt/clippy `-D warnings`/test 全过。
  - `kf-win/Cargo.toml` 已删除 `kf-win-ffi` 依赖，全仓 `Cargo.lock` 无该包；自研源码 0 `unsafe`。
