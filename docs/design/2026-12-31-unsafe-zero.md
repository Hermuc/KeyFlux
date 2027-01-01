# 2026-12-31 unsafe 归零设计（历史；已被 2027-01-01 winsafe 全量迁移取代）

> 2027-01-01 注：旧独立 `kf-win-ffi` 已删除，全部平台调用改经 winsafe / windows-window / win-win 与安全 crate；最新方案见 `docs/design/2027-01-01-winsafe-migration.md`。以下保留为历史设计记录。

## 目标与口径（已确认）

- 验收口径：**仓库自有源码** unsafe 为 0（`tools/unsafe-audit.ps1` 总 site = 0，`tools/unsafe-baseline.json` 全 0）；第三方依赖内部允许 unsafe。
- 所有自有 crate（含 `kf-win`）保持 `unsafe_code = "forbid"`；扫描 `src/` + `examples/` + `tests/`。
- 范围：12 个受审计 crate；不改行为契约，功能回归以实机为准。

## Phase 0 结果与纠偏（2026-12-31）

原计划 B++：让 `kf-win` 改用 `winsafe 0.0.29` + 少量专用安全 crate，删掉 `vendor/kf-win-ffi`。

Spike 实测结论（winsafe 0.0.29 源码，`D:\DevTools\Runtime\rust\cargo\registry\src\...\winsafe-0.0.29`）：

- winsafe 公开签名里仍有 **39 个 `pub unsafe fn`**，恰好覆盖我们自绘/自定义窗口所需底层：`RegisterClassEx`、`DispatchMessage`、`SetWindowLongPtr`、`SetWindowSubclass`、`DefSubclassProc`、`GetDIBits`、`SystemParametersInfo`、`BroadcastSystemMessage` 等；调用它们会把 unsafe 重新带回本仓。
- winsafe 完全没有：`CreateDIBSection`、`ToUnicodeEx`、`IAudioSessionManager`（逐应用音量/静音）、`IWICImagingFactory`、`IPreviewHandler`、`IShellWindows`、`AddClipboardFormatListener`、`waveOut*`（`winmm` 只覆盖 waveOut 之外的模块）；`IShellLink`/`ITaskService` 有 COM 封装可替代。
- winsafe 的高层 `gui::RawMain` 是单一 `run_main` 事件模型，替换现有 20+ 个自定义 `extern "system" fn wndproc` 窗口（分层、无激活、子类化、跨线程派发、MsgWin）会改变消息与生命周期语义，风险与重写量都大。
- 结论：**winsafe 不能作为“零本仓 unsafe + 保留功能”的基础**；纯 winsafe 方向错误，及时纠偏。

## 修订方案（已采用）：平台原语层独立成外部 crate

- 保持现有清晰分层：`kf-core`（纯逻辑）← `kf-win`（唯一安全平台门面）← 应用 crate；Win32 原语全部在外部 crate `kf-win-ffi`（独立仓库 `D:\Repos\kf-win-ffi`，本仓已无 `vendor/kf-win-ffi`）。
- 主仓依赖方向：`kf-win/Cargo.toml` 仅一处 `kf-win-ffi = { path = "../../kf-win-ffi" }`；其余 crate 不直接依赖。
- 收益：零新增第三方依赖、二进制体积/启动不变、零行为回归；主仓审计白名单消失，所有自有 crate（含 `kf-win`）`unsafe_code = "forbid"` 且 0 sites。
- 代价（明确记录）：unsafe 没有被消灭，只是由独立仓库的薄原语层持有（20 sites，均带 `// SAFETY:`）；主仓克隆构建需可获取该外部 crate（后续可发布到 crates.io 或迁到 git 依赖；当前为本机 `D:\Repos\kf-win-ffi`）。
- 后续如重启“彻底移除外部 FFI”探索，需先有覆盖 `CreateDIBSection`/`ToUnicodeEx`/WIC/音频会话/预览/低级窗口过程的安全上游实现，或接受对应功能降级；不在本次范围。

## 守卫（已落地）

- `tools/unsafe-audit.ps1` 不再包含 `vendor/kf-win-ffi`；`tools/unsafe-baseline.json` 重录为 12 个自有 crate 全 0。
- 自有 crate 全部 `[lints.rust] unsafe_code = "forbid"`；审计扫描 `src/` + `examples/` + `tests/`。
- Makefile / CI analyzers 移除 `check-kf-win-ffi` 门禁；`devtools` 依赖审计移除 `vendor/kf-win-ffi` 期望。

## 验证

- `tools/unsafe-audit.ps1`：TOTAL 0，OK。
- MSVC 1.98.1 + Build Tools 2022 + SDK 10.0.26100.0：
  - `kf-win`：fmt / clippy -D warnings / test 22 passed。
  - `kf-engine`：fmt / clippy -D warnings / test 410 passed（5 ignored）/ release 构建通过。
  - `devtools`：18 tests passed。
- 外部 crate 备份：`D:\Temp\backup-20261231\vendor-kf-win-ffi`；主仓删除 `vendor/kf-win-ffi`，新位置 `D:\Repos\kf-win-ffi`。
