# KeyFlux AI 开发工作流（关键路径法）

> 面向 AI 编码代理的 KeyFlux 开发指南。目标：用最短墙钟时间交付，同时一个门禁都不减。
> 依据：2026-12-19 本机实测 + 仓库现有构建约定（`Makefile`、`tools/cargo-gates.ps1`、`AGENTS.md`）。
> 适用范围：由 AI 主导的源码修改、修复、新功能、发布。只读调研与纯答疑不强制套用。
> 最后核对：2027-01-01（unsafe 归零并移除旧独立 FFI 层：全部平台调用经 winsafe / windows-window / win-win 与安全 crate；本仓 13 个自有 crate 全部 `unsafe_code = "forbid"` 且 0 sites，`tools/unsafe-baseline.json` 全 0；**后续开发禁新增 unsafe，基线保持 0**；设计记录 `docs/design/2027-01-01-winsafe-migration.md`）。
>
> **文档自优化约定（每次 KeyFlux 任务必做）**：见 §0.1。AI 在每次 KeyFlux 任务收尾时必须按实际改动核对并更新本文件，避免文档与仓库漂移。
>
> **现状时效提醒（2026-12-19）**：WinUI 已彻底退役——`config-ui-reactor` 没有 `winui` feature、`windows-reactor` / `vendor`、`keyflux-settings` bin 与 `-NoDefaultFeatures` 参数；`make check-vendor` / `check-upstream` 已删除，`make check` 不再包含 vendor 门禁。本文 §2 的依赖图、命令与基线以当日仓库为准；凡与最新 `Makefile` / `AGENTS.md` / `tools/cargo-gates.ps1` / `.github/workflows/` 冲突，以仓库现行文件为准。

## 0. 定题：范围与验收

- **解决什么**：Rust 编译慢，且 KeyFlux 是多 crate 独立工程、门禁链长；用数据结构里的关键路径（AOE 网）思想决定「何时只做最小验证、何时必须全量、什么能并行」。
- **非目标**：改动现有门禁标准（clippy/测试/parity 不放松）、引入新构建系统或依赖、重构 Makefile 与 `tools/cargo-gates.ps1`。
- **验收**：后续 AI 能按本文件独立选择验证层级、并行边界与收尾动作；全部命令复用现有 Makefile / cargo-gates；不新增运行依赖。

## 0.1 文档自优化约定（每次 KeyFlux 任务必做）

每次由 AI 完成的 KeyFlux 任务（源码、配置、依赖、构建脚本、CI、部署流程或文档变更）在给出最终报告前，必须按本次实际情况核对本文件：

1. 核对 §2 现场事实：依赖图 / 改动域、工具链与 target 体积、`tools/cargo-gates.ps1` / `Makefile` / CI 命令、`make check` / `make analyzers` / `make deploy` / `verify-deploy` 流程与覆盖面、测试计数、热耗时基线，以及文中引用的脚本/工具路径是否存在。
2. 检查本次是否新增或删除 crate、feature、vendor、工具链、门禁、脚本、部署步骤，或遇到新的返工坑；有则更新对应章节（实测数据写入 §2.2 / §8，流程变化写入 §4–§6）。
3. 若本文与仓库现行文件（`Makefile`、`tools/cargo-gates.ps1`、`AGENTS.md`、`.github/workflows/`）冲突，以现行文件为准先修正本文，再交付任务。
4. 只改受影响章节，保留历史结论与依据；不复制大段易过期输出，不新建第二份工作流文档。
5. 若本次确实没有改变流程或基线，也要在收尾核对中确认时效性（可写「AI-DEV-WORKFLOW 已核对，无需修改」）；有变化则更新「最后核对」日期，并按授权把本文件纳入提交。

## 1. 核心模型：一次交付就是一个 AOE 网

把一次交付建模为有向无环图 G(V, E)：

- **顶点 V（事件/里程碑）**：`E0` 接单 → `E1` 验收冻结 → `E2` 编码完成 → `E3` 定向检查绿 → `E4` 受影响 crate 门禁绿 → `E5` 全量门禁绿 → `E6` 产物就绪 → `E7` 部署完成 → `E8` 活体验收通过 → `E9` 收尾。
- **有向边 E（活动）**：读码定位、编码、`cargo check`、定向 `cargo test`、`clippy`、`fmt`、release 构建、部署、活体验收、清理与文档。
- **权 w(i,j)**：该活动在本机的耗时（见 §2.2）。
- 最早发生时间 `ve(j) = max{ ve(i) + w(i,j) }`；最迟发生时间 `vl(i) = min{ vl(j) - w(i,j) }`。
- 活动最早开始 `e(i) = ve(i)`，最迟开始 `l(i) = vl(j) - w(i,j)`；`e == l` 的活动是**关键活动**。
- 关键活动连成的从 E0 到 E9 的路径即**关键路径**，其长度就是交付总工期。
- 非关键活动有**松弛时间** `vl - e`：推迟、塞进编译等待窗口或放到并行支路，都不会推迟交付。

实际工作中不必每轮列式算表。开工时问三句足够：

1. 眼下哪条活动在决定交付时间？（大 crate 重编/链接、release 构建、部署链，或返工回环）
2. 手里这件事在关键路径上吗？（不在 → 可延后、可并行、可塞进编译等待）
3. 这次改动会不会把下游拉进关键路径？（会 → 按 §2.1 扩大验证域，或缩小改动域）

```mermaid
flowchart TD
  E0[接单: 冻结验收] --> E1[读码定位]
  E1 --> E2[编码]
  E2 --> E3[L1 定向 check / 定向测试]
  E3 -->|红: 返工回环| E2
  E3 --> E4[L2 受影响 crate 门禁]
  E4 -->|红| E2
  E4 --> E5[L3 全量门禁]
  E5 --> E6[release 构建]
  E6 --> E7[部署 / 同步 / 重启]
  E7 --> E8[活体验收]
  E8 --> E9[收尾]
```

关键路径通常串过 `E2 编码 → E6 release 构建 → E7 部署 → E8 活体验收`；`E3/E4/E5` 的红色回边会让整段重跑，是总工期最大的变数。

## 2. 现场事实（2026-12-19）

### 2.1 crate 依赖与影响面

各 crate 是独立 Cargo 工程 + 独立 `target/`，path 依赖不自动触发别的 crate 重验；改一个 crate 后，**必须手工对受影响的下游逐个复验**。

```mermaid
graph LR
  kf-log --> kf-core
  kf-log --> kf-engine
  kf-log --> command-input
  kf-log --> config-ui-reactor
  kf-log --> config-ui-gpui
  kf-log --> launcher
  kf-win --> kf-core
  kf-win --> kf-engine
  kf-win --> command-input
  kf-win --> config-ui-reactor
  kf-win --> kf-plugin-host
  kf-win --> launcher
  kf-plugin-protocol --> kf-plugin-host
  kf-plugin-protocol --> kf-plugin-sdk
  kf-plugin-protocol --> kf-engine
  kf-plugin-host --> kf-engine
  kf-plugin-sdk --> hello_rust["plugins: examples/hello_rust"]
  kf-core --> kf-engine
  kf-index --> kf-engine
  config-ui-reactor --> config-ui-gpui
```

> 2026-12-19 WinUI 退役后：`config-ui-reactor` 只保留共享控制器 / 服务 / 生成器 + `settings.exe` / `build-tools.exe` 两个 bin；设置面板 UI 是 `config-ui-gpui`（gpui-kit）；`windows-reactor`、`vendor/windows-reactor`、`winui` feature 与 `keyflux-settings` bin 均已删除。
>
> Win32 安全边界（2027-01-01）：旧的独立 FFI 原语层已删除；全部平台调用经 `winsafe 0.0.29` / `windows-window` / `win-win` / 安全 crate（rfd、tokio 命名管道、win32job、single-instance、sys-locale、ctrlc、cpal、image、tiny-gdi、gdi-capture、clipboard-win 等）。`kf-win` 提供 `winhost`（自定义类窗口/消息过程/消息泵安全辅助）与 `paint`（winsafe HDC 绘制）等安全封装；本仓所有自有 crate 均 `[lints.rust] unsafe_code = "forbid"` 且 0 sites，审计含 `examples/` 与 `tests/`。**后续开发禁止新增 unsafe**。

「改哪里 → 至少复验谁」：

| 改动域 | 至少复验的 crate / 目标 | 关键路径等级 |
|---|---|---|
| `kf-log/` | kf-core、kf-engine、command-input、config-ui-reactor、config-ui-gpui、launcher | 最高（扇出 6） |
| `kf-win/` | kf-core、kf-engine、command-input、kf-plugin-host、launcher、config-ui-reactor、config-ui-gpui（经 reactor） | 最高（扇出 6：kf-core、kf-engine、command-input、config-ui-reactor、kf-plugin-host、launcher） |
| 平台安全依赖（winsafe / windows-window / win-win / 安全 crate） | kf-win 及其全部下游：kf-core、kf-engine、command-input、config-ui-reactor、config-ui-gpui、kf-plugin-host、launcher | 高（unsafe 仅隔离在第三方依赖内部；本仓审计范围外） |
| `kf-plugin-protocol/`、`kf-plugin-sdk/` | kf-plugin-host、kf-engine、plugins workspace 的 Rust 成员 `examples/hello_rust`（其余示例插件是配置/脚本，不参与 cargo 门禁） | 高 |
| `kf-core/` | kf-core 自身、kf-engine、`kf-core/tests/kfr3cross`（独立测试工程，依赖 kf-core + cmdinput） | 高 |
| `config-ui-reactor/` | 自身（`settings` / `build-tools`）、config-ui-gpui、settings 后端（api-parity） | 中高 |
| `kf-engine/` | 自身 | 中 |
| `command-input/` / `config-ui-gpui/` | 自身（+ 各自收编、部署的手工步骤） | 中 |
| `launcher/`、`devtools/`、单个插件 | 自身 | 低 |
| 0x4xx 协议 / config 字段 / CONTRACTS | 生产方 + 全部消费方 + `api-parity` / `parity` | 最高（跨域） |

`devtools/` 无 path 依赖；`kf-engine` 的直接依赖是 kf-core、kf-index、kf-log、kf-win、kf-plugin-protocol、kf-plugin-host。

### 2.2 实测耗时基线

口径：Windows 11、热 target 缓存、无源码改动、串行执行、`cargo check --quiet`（在各自 crate 目录）。
这是**空转下限**，不是改码后的真实重编耗时；真实耗时用 `cargo build --timings` 首测后补进本表。

| crate / 工程 | `cargo check` 热 | `cargo clippy` 热 | `#[test]` 计数（cargo test --list） | 备注 |
|---|---:|---:|---:|---|
| `kf-log` | 0.9 s | — | 22 | 零第三方依赖 |
| `kf-win` | 0.7 s | — | 30 | |
| `kf-core` | 1.5 s | — | 1230 | release：`lto=true`，`codegen-units=1` |
| `kf-index` | — | — | 33 | 本地文件索引；`make check` / CI 均覆盖 |
| `kf-engine` | 10.3 s | 15.3 s | 405 | |
| `kf-plugin-protocol` | — | — | 3 | 插件协议；作为 `kf-engine` / `kf-plugin-host` 依赖编译 |
| `kf-plugin-host` | — | — | 5 | 第三方插件宿主进程；同上 |
| `kf-plugin-sdk` | — | — | 1 | Rust 插件 SDK；`plugins` workspace 依赖 |
| `command-input` | 1.3 s | — | 143 | release：`strip=true`，`lto=true` |
| `config-ui-reactor` | 0.3 s | 0.7 s | 468 | Win32 FFI 迁至 kf-win 后实测（2026-12-19）；lib 455 + 集成测试 13，仅 `settings` / `build-tools` 两个 bin |
| `config-ui-gpui` | 11.9 s | — | 0 | 共用根工具链 `1.100.1` |
| `launcher` | 0.45 s | — | 0 | |
| `devtools` | 0.7 s | 0.7 s | 23 | 2026-12-19 实测（删除 check-upstream-reactor / check-vendor-hashes 后）；release：`strip=true`，`lto=true`；2027-01-01 新增 `check-docs`（文档索引/链接/历史标记/TECH-DEBT 来源校验） |
| `plugins` workspace | 4.2 s | — | 0 | 唯一 Rust member 是 `examples/hello_rust` |

> 2026-12-19 重测了 `config-ui-reactor` 与 `devtools` 的热耗时（WinUI 退役涉及的两个工程），其余热耗时沿用上次实测；测试数于 2027-01-01 用 `cargo test -- --list` 重新全量复核（与表一致）。测试数口径：`cargo test -- --list` 的用例总数（含不同 bin/lib target）。

其他现场事实：

- **独立 target 不共享缓存**：各 crate 各有一个 `target/`，2026-12-19 下午实测合计约 43 GB（`config-ui-reactor` 15 G、`config-ui-gpui` 12 G、`kf-engine` 7.2 G、`kf-core` 4.1 G、`command-input` 2.1 G、`kf-win` 0.8 G、`launcher` 0.8 G、`kf-plugin-host` 0.6 G、`devtools` 0.3 G、`plugins` 0.1 G）。改依赖或工具链会触发巨大的重编成本。
- **单一 Rust 工具链**：仓库根 `rust-toolchain.toml` 固定 `1.100.1`（含 `rustfmt`/`clippy`，目标 `x86_64-pc-windows-msvc`）；`config-ui-gpui` 不再带独立 `rust-toolchain.toml`，全仓统一按根文件解析。不要跨目录混用 target，也不要共用一个 `CARGO_TARGET_DIR`。
- **门禁单一真源** `tools/cargo-gates.ps1`：`fmt --check` → `clippy --all-targets -- -D warnings` → `test` →（`-Release` 时）`build --release`，串行 fail-fast。参数：`-Project <目录>`、`-EnvScript config-ui-reactor/env.ps1`（本机 MSVC/SDK）、`-Version`（**只**注入 release 构建）；**不再有 `-NoDefaultFeatures` 参数**（`config-ui-reactor` 已无任何 feature）。
- `settings.exe` 必须带 `KEYFLUX_VERSION=1.0-beta1` 构建（`option_env!` 编译期注入），否则 `api-parity` 假红。走 `cargo-gates.ps1 -Release -Version 1.0-beta1`，不要手写裸 `cargo build --release`。
- **`make check`**：7 个检查目标（`check-kf-log`、`check-kf-win`、`check-command-input`、`check-kf-index`、`check-engine` = kf-core + kf-engine、`check-kfr3cross`、`check-plugins-rust` 仅 `cargo test`；除 `check-plugins-rust` 外均走 `cargo-gates` 三闸）+ 插件镜像、文本类型、freshness、`check-docs` 等非 Rust 校验；**不含**已删除的 `check-kf-win-ffi` / `check-vendor` / `check-upstream`；**不覆盖** config-ui-reactor / config-ui-gpui / launcher / devtools；会改部署脚本，须先停引擎。
- **`make analyzers`**：仅对 kf-log、kf-win、config-ui-reactor、command-input、devtools 跑 `cargo-gates.ps1 -NoTest`（fmt + clippy）并执行 `tools/unsafe-audit.ps1`；**不含** kf-core / kf-engine / launcher / config-ui-gpui。
- **门禁覆盖矩阵（2027-01-01 按 `Makefile` / `.github/workflows/analyzers.yml` 核对）**：

| 工程 | `make check` | `make analyzers` | 其它全三闸入口 |
|---|---|---|---|
| `kf-log` | `check-kf-log` | fmt+clippy（`-NoTest`） | CI `analyzers.yml` |
| `kf-win` | `check-kf-win` | fmt+clippy（`-NoTest`） | —（CI 未覆盖） |
| `kf-core` | `check-engine` | — | CI `analyzers.yml` |
| `kf-index` | `check-kf-index` | — | CI `analyzers.yml` |
| `kf-engine` | `check-engine` | — | CI `analyzers.yml` |
| `command-input` | `check-command-input` | fmt+clippy（`-NoTest`） | CI `analyzers.yml` |
| `config-ui-reactor` | — | fmt+clippy（`-NoTest`） | `make buildClientReactor`、CI `analyzers.yml` |
| `config-ui-gpui` | — | — | `make buildClientReactor`、CI `analyzers.yml` |
| `launcher` | — | — | CI `analyzers.yml`（`make launcher` 只 build，不跑门禁） |
| `devtools` | — | fmt+clippy（`-NoTest`） | CI `analyzers.yml` |
| `plugins` workspace | `check-plugins-rust`（仅 test） | — | — |

> `kf-plugin-protocol` / `kf-plugin-host` / `kf-plugin-sdk` 未纳入 `make check`、`make analyzers` 或 CI 三道闸门，仅作为 `kf-engine` / `plugins` workspace 依赖被编译（2027-01-01 复核）；`kf-win` 未进入 CI `analyzers.yml`（`make check` / `make analyzers` 覆盖）。

- **`make buildClientReactor`**：构建 GPUI 面板（`config-ui-gpui`，1.100.1）与共享后端（`config-ui-reactor`，无 feature），stage 为 `bin/ui/KeyFlux.Settings.exe` + `bin/settings.exe` + 4 个字体；不再编译 WinUI，也不落 Windows App Runtime。
- **`make deploy` 顺序已固定**：`buildClientReactor → kf-engine → launcher → command-input → check → sync-out`（先建后检，避免在旧产物上 check 后用新产物上线）。`sync-out` 用 `/XF KeyFlux-CommandInput.exe` 排除命令框，部署树的 `bin\KeyFlux-CommandInput.exe` 仍需**手工复制**。`make` 必须在 Git Bash 里跑。
- **unsafe 禁令（2027-01-01）**：后续开发**不得新增任何 `unsafe`**（`unsafe {}` / `unsafe fn` / `unsafe impl` / `unsafe extern`，含 `#[cfg(test)]` 测试与 examples 代码）。Win32/COM 调用先查 `kf-win` 是否已有 safe 封装，再选 `winsafe` 安全 API 或安全 crate；本仓 13 个自有 crate 全部 `unsafe_code = "forbid"` 且 0 sites；旧独立 FFI 原语层已移除，不得恢复。不得放宽自有 crate 的 `unsafe_code = "forbid"`、加 `#[allow(unsafe_code)]` 或调高 `tools/unsafe-baseline.json`（当前全 0）。
  基线 `tools/unsafe-audit.ps1`（扫描本仓 13 个 crate 的 `src/` + `examples/` + `tests/`）= **0** sites；所有自有 crate 均以 `unsafe_code = "forbid"` 锁死。`make analyzers` 含 `unsafe-audit`，单独跑 `make unsafe-audit`。
- 部署收尾：`Start-ScheduledTask -Name KeyFlux` → 核对 `logs\kf-engine.log` 格式、`logs\engine_error.log` 无新增错误 → `make verify-deploy` 验证 built == staged 且两腿互异。
- **面板单独部署**：`make deploy-panel` → `tools/deploy_panel.ps1`（默认跑 gpui 门禁 + release；`-SkipGates` 只跳过 fmt/clippy/test，仍做 probe 标记守卫、staging 哈希校验、停旧面板、同步到部署树并比 sha256、重启后检查可见窗口）。
- **GPUI 面板主题（2026-12-19 实测）**：`config-ui-gpui/src/theme.rs` 支持「浅色 / 深色 / 跟随系统」三态偏好，存于 `<deploy>/data/ui-prefs.json` 的 `themeMode` 字段（默认 `system`，与共享 `config.json` 契约解耦）；`main.rs` 开窗前预读偏好，`Render` 中 `theme::sync(window, cx, pref)` 解析并应用，系统外观变化由 `window.observe_window_appearance` 触发重绘；选项页「其他设置」提供选择下拉，选择即预览、随「保存配置」落盘。动态语义调色板采用 Argus 层级 + VXE Whisper Glass 半透明实体玻璃（无渐变），根层 `theme::veil()` 深色用主题底色 0.80 遮罩钳制 Mica 亮度、浅色透明（由 kit `background` 50% 冷灰内容层提供分层）；窗口深浅色标记经 `kf-win::set_window_dark_mode` 对齐应用主题并用 `Opaque`→`MicaBackdrop` 刷新背板（系统深色时也能得到浅色 Mica）；强调蓝 `#2f80e4`（浅）/`#4f97ee`（深），字体保留 MiSans；**彩色控件**统一用低饱和染色：主/危险按钮走 gpui-kit `Button::outline()` + `ink` 文字（`widgets::soft_primary`/`danger_button`），开关选中轨道用 `theme::switch_on()`（浅 `#2f80e4` / 深 `#478fe6`）；**控件尺寸**统一走 `widgets`：按钮 `Button::large()` 32px 高 / 13px 字 / 8px 圆角（与输入框同圆角），图标按钮 32×32 / 8px；开关由 `config-ui-gpui/src/toggle.rs` 自绘 `Toggle`（44×24 轨道，圆形默认 16px、悬停放大到 20px；开启态光晕/亮边走 `theme::switch_shadow(checked, hovered)` / `theme::switch_border(checked, hovered)`，悬停增强）。侧栏「键盘模式」「鼠标模式」分组标题可折叠（`Shell::nav_group_collapsed` + `Message::NavGroupToggle`；侧栏固定展开（无收起/窄轨），`AddMode` 自动展开键盘组）。面板单独部署/重启走 `make deploy-panel`（`tools/deploy_panel.ps1`，见上）；视觉/像素核对需另用截图工具完成（仓库内没有 `kf_mouse.py`，不要引用不存在的脚本）。
- **返工回环是最大变数**：一次红→改→重编，可能让 L1–L3 和 release 全部重跑。

## 3. 方案对比与推荐

| 方案 | 做法 | 绿色（改动小） | 低耦合 | 模块化 | 易维护 | 健壮（不依赖自觉） | 代价 / 风险 |
|---|---|---|---|---|---|---|---|
| A 纯文档约定 | 只写本指南 + AGENTS 索引 | 高 | 高 | 中 | 中 | 低：靠执行者遵守 | 零工具改动 |
| **B 分层验证规范 + 模板 + 度量（推荐）** | 本指南 + 现有 make / cargo-gates 复用 + 任务卡模板 + 基线表 | 高 | 高 | 高 | 高 | 中：命令可复制、门禁仍是硬闸 | 零新增依赖；文档需随流程维护 |
| C 构建基建重构 | sccache、共享 target、统一 workspace、CI 并行 | 低（改动大） | 低（独立 lock 缠绕） | 中 | 低（约定多、易碎） | 高 | 收益需实测；风险高：独立 `Cargo.lock`、release 非逐字节可复现、部署与门禁脚本全部要重测 |

**推荐 B**：先把决策规则和分层命令固化下来，所有命令复用已存在的单一真源（`Makefile` / `tools/cargo-gates.ps1`），不新增任何依赖与脚本。方案 C 的单点（如 sccache）留作后续可选项：先按 §8 测出真实编译耗时占比，再决定是否值得引入。

## 4. 推荐工作流（B）

### L0 接单冻结（不编译）

- 填任务卡（§7）：目标、非目标、改动域、影响面、可观测的验收判据、最小组验证。
- 先读 `AGENTS.md`、`docs/CONTRACTS.md`、`docs/pitfalls.md`、本文件 `docs/AI-DEV-WORKFLOW.md` 与相关源码；核对 lint/契约不变量（含**禁新增 `unsafe`**，一次写对，消灭返工回环）。
- 先定「最小验证集合」和「交付门禁」；把调研、验收脚本、文档、看板等不依赖编译的工作排在等待窗口或并行支路。

### L1 内环：编辑 → 最快反馈（只动当前 crate）

- 只在该 crate 目录用 `cargo check`（要覆盖测试目标用 `cargo check --all-targets`）。**不跑** clippy、fmt、release、部署。
- 只跑与改动相关的定向测试：`cargo test <过滤词> --quiet`；不要在每个编辑循环跑全套。
- 同一个 crate 的同类改动在一个编辑窗口批量完成再 check；保持每步可编译的小步 diff，避免长时间「全红」。
- 写代码前核对 clippy 口径（`-D warnings`、`too_many_lines` 等）与 unsafe 禁令：不得新增 `unsafe`（含测试），Win32 能力先查 `kf-win` 安全封装与既有安全 crate（winsafe / windows-window / win-win / rfd / tokio / tiny-gdi 等）；`kf-win` 只保留安全封装，减少 L2 返工。

### L2 中环：受影响 crate 门禁（按 §2.1 展开）

- 交付前的整 crate 门禁统一走 `tools/cargo-gates.ps1`（一次跑 fmt + clippy + test）：
  - 本机：`pwsh -NoProfile -ExecutionPolicy Bypass -File tools/cargo-gates.ps1 -Project <crate目录> -EnvScript config-ui-reactor/env.ps1`
  - CI 不传 `-EnvScript`（runner 的 cargo 已在 PATH）。
  - `config-ui-reactor` 已无任何 feature（`winui` 退役后只剩 `settings` / `build-tools` 两个 bin），**不再传 `-NoDefaultFeatures`**；全仓 crate 统一使用根 `rust-toolchain.toml` 的 1.100.1。
- 公共底座（`kf-log` / `kf-win` / `kf-plugin-protocol` / `kf-core`）改动：先改底座 → 通过底座门禁 → **一次性**适配全部下游，再逐个下游门禁；不要在下游报错里反复猜底座意图。
- 只改库内部/注释等非行为变更：最小组可缩到 `cargo check` + 定向测试；但交付门禁不豁免。

### L3 外环：全量门禁、release、部署、活体验收

- 交付前跑全量 `make check`（Git Bash；先停引擎；已含 `check-plugins-rust` 与 `check-plugins-mirror`，不要重复附加）；再跑 `make analyzers`（覆盖范围见 §2.2 矩阵）。按改动附加 `make api-parity`、`make parity`。
- `config-ui-gpui` 与 `launcher` 既不在 `make check` 也不在 `make analyzers`：改到它们（或它们的底座）时，交付前单独跑 `tools/cargo-gates.ps1 -Project config-ui-gpui -EnvScript config-ui-reactor/env.ps1` / `-Project launcher`（`make buildClientReactor` 的 gpui 门禁可覆盖前者；二者在 CI `analyzers.yml` 均有全三闸）。
- release 只为**会部署的产物**构建，且按 Makefile 目标走（内含门禁与收编）：`make kf-engine`、`make command-input`、`make launcher`、`make buildClientReactor`。不要用裸 `cargo build --release` 绕过版本注入、收编与自校验。
- 部署：`make deploy`（Git Bash；会重建产物 → check → sync-out）；单独同步用 `make sync-out`。`bin\KeyFlux-CommandInput.exe` 不在 sync-out 范围，**手工复制**到部署树 `bin\`。然后 `Start-ScheduledTask -Name KeyFlux`、`make verify-deploy`、检查两份日志。
- 活体验收（真实窗口行为/像素、日志证据）通过后才算完成；报告只写实际跑过的命令与结果，未验证项明确标注。

### 并行与等待窗口

允许并行：

- 不同 crate 的 check/test/clippy（各自独立 target，无 cargo 锁）。
- 只读调研、查 LSP references、写文档/验收脚本、更新看板、diff 自查。
- 不同写入域的独立任务（每个 agent 一个 crate 或一组互不重叠的文件）。

不允许并行：

- 同一 crate 目录的并发 cargo 命令（target 锁 + 互相触发重编）。
- 多个 agent 同时编辑 `kf-log` / `kf-win` / `kf-plugin-protocol` / `kf-core` 或同一文件；公共底座改动集中给一个执行者。
- 仅一方会改公共接口时，接口由主执行者先冻结，其余 agent 等签名落定后再动手。

subagent 与 worktree：

- 分派任务时写清 `写入域（允许路径）` 与验证命令；subagent 只需跑自己 crate 的 L1/L2 检查，最终聚合门禁由主执行者统一跑一次。
- **worktree 不是默认选项**：新 worktree 没有 `target/` 缓存，冷编代价极高；只在同一工作树存在写冲突或需要隔离实验时使用，并接受冷启动或单独指定 `CARGO_TARGET_DIR`（不要与正在使用的 target 共用）。优先做法：同一工作树内按 crate 划分写入域并行。

等待窗口清单（编译后台跑着时做，不占关键路径）：

- 自查 diff、核对不变量/契约、补测试注释、准备验收脚本与命令、查 LSP references、更新看板/文档、整理收尾清单。
- 编译结果回来必须**先消费**（修红或确认绿），再继续同一 crate 的编辑；不要叠着旧结果改下一轮。

### 收尾

- 只清本次产生的临时产物，不留 `D:\Temp` 脚本；`target/` 是缓存，不清。
- **按 §0.1 核对并优化 `docs/AI-DEV-WORKFLOW.md`**：对照本次实际改动/门禁/耗时/测试数，更新受影响章节或确认无需修改；有变化时按授权纳入本次提交。
- 更新看板/交接说明；报告中列出跑过的检查与结果、未验证项；如果流程有新证据（例如新的耗时基线），修订本文件。

## 5. 压缩关键路径的清单（按收益排序）

1. **消灭返工回环**：写前读约定与不变量、一次写对；红一次可能重跑整条下游链，是最贵的活动。
2. **缩小改动扇出**：能改叶子（`command-input` / `config-ui-gpui` / `launcher` / `devtools` / 单插件）就不动公共 crate；必须动底座时批量一次改完。
3. **分层反馈**：`check`（编辑期）→ 定向 `test` → `cargo-gates`（整 crate）→ release（交付）→ deploy/验收；慢活动绝不进内环。
4. **批处理**：同一 crate 的同类改动合并到一个编辑窗口；`fmt` 放在交付门禁里统一跑。
5. **不做无效构建**：不为未部署的产物做 release；不改无关 crate 的门禁。
6. **保护增量缓存**：不 `cargo clean`、不删 `target/`、不切工具链/feature、不并行同一 target、不混工具链。
7. **把非关键活动塞进等待窗口与并行支路**（§4）。
8. **度量后再优化**：用 `cargo build --timings` 找当前真正的编译关键链；流程改动前后同口径 A/B。

## 6. 反模式（见到就停）

- 每改一行就跑 `make check` / `make deploy` / `cargo build --release`。
- 内环做 release 构建（`kf-core` 还是 `lto + codegen-units=1`，链接很慢）。
- 多个 agent 同时改公共 crate，或在同一 crate 目录并行跑 cargo。
- 给 `config-ui-gpui` 混用其它工具链的 target，或反向混用；共享 `CARGO_TARGET_DIR`。
- 先 `make check` 再 `make buildClientReactor`：check 的是旧产物，上线的是未经校验的新产物。
- 以为 `make deploy` 会顺带更新部署树命令框（`sync-out` 显式排除了它）。
- 只跑了门禁没有做活体验收就报「完成」。
- 没实测就给「编译耗时 N 分钟 / 优化了 N 秒」这类结论。
- 把文档、看板、清理等有松弛时间的工作排在编译前，挤占关键路径。
- 任务收尾不核对 `docs/AI-DEV-WORKFLOW.md`，让依赖图、命令、测试数或基线停留在旧口径。
- 对已无 feature 的 `config-ui-reactor` 继续传 `-NoDefaultFeatures`，或继续引用已删除的 `check-vendor` / `check-upstream` / WinUI 面板流程。
- 在自有 crate 新增 `unsafe`（含测试/示例）、把 `unsafe_code = "forbid"` 改回 `warn`/`allow`、加 `#[allow(unsafe_code)]` 绕过，或调高 `tools/unsafe-baseline.json` 来「过门」。
- 把 `make check` / `make analyzers` 当全覆盖，漏掉 `config-ui-gpui` / `launcher`（二者都要单独跑 `cargo-gates`，见 §2.2 矩阵）。
- 在文档里引用仓库中不存在的脚本/工具路径（如已删除的 `kf_mouse.py`）。

## 7. 任务卡模板（AI 开工前填）

```text
目标：
非目标：
改动域（crate / 文件）：
影响面（§2.1：必须复验的 crate / 目标）：
验收判据（可观测）：
最小组验证（L1/L2 命令）：
交付门禁（L3 命令）：
本次关键路径与等待窗口安排：
```

收尾报告必须包含：实际运行过的检查命令与结果；未验证点；关键路径上的实测耗时（如有）；以及「AI-DEV-WORKFLOW 时效性核对结果（已更新哪些章节 / 无需修改）」。

## 8. 基线维护

- **何时重测**：rust 工具链升级、`Cargo.toml`/依赖大改、`target/` 清理或迁移、新增 crate/工具链、流程改动，以及架构/feature/依赖退役（如 2026-12-19 WinUI 彻底退役）。
- **怎么测**：先注入 `config-ui-reactor/env.ps1`（否则直接调 cargo 缺 MSVC/link 环境会编译失败）。热耗时在 crate 目录串行执行 `Measure-Command { cargo check --quiet }`（本次基线口径）；真实改码后的重编用 `cargo build --timings`（看 `target/cargo-timings/` HTML 的关键链），测试与 release 构建同样计时后登记到 §2.2；测试计数用 `cargo test -- --list | Select-String ': test$'` 统计；target 体积用 `du -sh */target`。
- **怎么比**：同一命令、同一缓存状态、改动前后 A/B；不能拿冷缓存和热缓存对比。

## 9. 借鉴的成熟实践（来源 / 机制 / 适用条件）

| 来源 | 机制 | 对 KeyFlux 的取舍 |
|---|---|---|
| DataDog/libdatadog `AGENTS.md` | 编辑期 `cargo check -p <crate>`；全 workspace 检查只用于 repo-wide 变更 | 采纳为 L1/L2 分层；KeyFlux 各 crate 独立 target，跳过门禁更省 |
| openobserve `AGENTS.md` | 默认 debug 构建，除非明确要求不用 `--release`；按子系统跳过无关构建 | 采纳：release 只放 L3 |
| Cap `AGENTS.md` | 将 CI lint 不变量前置到生成前，一次写对 | 采纳为 L0/L1 的防返工要求 |
| stackpress/rust `fast-build-and-test.md` | sccache、dev profile 增量、统一缓存降低编译成本 | 暂不照搬：KeyFlux 多工具链、多独立 target、独立 `Cargo.lock`，列为方案 C 候选，先测收益 |
| tamedtornado 的 AI Rust 指南 | 每个 agent 独立 git worktree 防写冲突 | 部分采纳：本仓库冷 worktree 无 target 缓存、代价高，优先按 crate 分写入域；worktree 仅作隔离手段 |

参考链接：

- https://github.com/DataDog/libdatadog/blob/main/AGENTS.md
- https://github.com/openobserve/openobserve/blob/main/AGENTS.md
- https://github.com/CapSoftware/Cap/blob/main/AGENTS.md
- https://github.com/stackpress/rust/blob/main/.agents/workflows/fast-build-and-test.md
- https://tamedtornado.com/guides/rust-builds-ai-coding-agents.md
