# config-ui-reactor

KeyFlux 设置的共享后端/控制器 crate（Rust）：提供共享控制器、服务、生成器与 `settings.exe` 后端。
设置面板 UI 位于相邻 crate `config-ui-gpui/`（Rust 1.100.1 + GPUI / gpui-kit），本 crate 不包含 UI 实现。

## 构建

```powershell
cd D:\Repos\KeyFlux-source\config-ui-reactor
. .\env.ps1                      # 必须：补齐 MSVC + Windows SDK 环境（原因见 env.ps1 顶部注释）
cargo build --bin settings       # settings.exe 后端 / CLI（生产路径）
```

本 crate 只保留两个 bin：`settings.exe` 与 `build-tools.exe`（发布运维 CLI，`cargo build --bin build-tools`）。

## 闸门

闸门序列由仓库根的 `tools/cargo-gates.ps1` 统一执行（单一真源）：

```powershell
# 仓库根；日常门禁 fmt + clippy -D warnings + test
pwsh -NoProfile -ExecutionPolicy Bypass -File tools/cargo-gates.ps1 -Project config-ui-reactor

# 本地 release 构建（版本经 KEYFLUX_VERSION 编译期注入）
pwsh -NoProfile -ExecutionPolicy Bypass -File tools/cargo-gates.ps1 -Project config-ui-reactor -Release -Version 1.0-beta1 -EnvScript config-ui-reactor/env.ps1
```

等价的单独命令（在 crate 目录内）：

```powershell
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
```

## 目录结构

```
config-ui-reactor/
├── src/
│   ├── app.rs / app/          共享控制器：状态、消息、事件胶水与 handlers/
│   ├── services/              HTTP/CLI API 客户端、配置存取、保存流水线、插件/缩写/选中动作等服务
│   ├── generator/             生成器（config/plan/behaviors/plugins/font/template/text/scripts）
│   ├── models/                配置、契约、插件与行为模型
│   ├── server/                内嵌 localhost HTTP 服务、DTO、校验与请求处理器
│   ├── platform/              Win32 平台层（委托 kf-win 安全封装；elevation/file_dialog/job/keyhook/process/shell/task/window_picker）
│   ├── bin/
│   │   ├── settings.rs        settings.exe：后端 / CLI 入口（DumpPlan、GenerateAHK、GenerateScripts、ChangeVersion、Call、--headless）
│   │   └── build_tools.rs     build-tools.exe：发布运维 CLI
│   ├── ids.rs                 契约 ID / 名称词表
│   └── lib.rs                 库入口
├── resources/                 i18n.json 与随包字体（面板构建时拷入 bin/ui/fonts）
├── tests/                     server_api / skin_contract 测试与 fixtures
├── env.ps1                    MSVC / Windows SDK 与 Rust 环境注入
└── Cargo.toml
```

`src/platform/` 负责会话与流程编排，全部 Win32 FFI 委托 `kf-win` 安全封装层（`winsafe` / `windows-window` / `win-win` 及安全 crate；旧独立 `kf-win-ffi` 已删除）；本 crate 以 `[lints.rust] unsafe_code = "forbid"` 锁死零 unsafe（0 sites；本仓 13 个自有 crate 含 examples 全 0）。

## 边界（不可动）

- **HTTP 协议**：`KEYFLUX_PORT` / `KEYFLUX_GUI_READY` / `KEYFLUX_BACKEND_EXITED` 语义与全部路由、响应格式不变；`--headless` 另在第 2 行通告 `KEYFLUX_TOKEN=`（本地 HTTP 鉴权），除 `GET /health` 外要求 `Authorization: Bearer <token>`。
- **DTO**：字段名与既有契约逐字一致，`GET/PUT /config` 等端点行为不变。
- **`config.json`**：结构与写盘格式不变，后端是唯一写盘方；面板 UI 只经 localhost HTTP 访问后端。
- **零 `unsafe`**：`Cargo.toml` 的 `unsafe_code = "forbid"` 不得改回 `warn`/`allow`，不得新增 `unsafe`（含测试）；Win32 能力缺失先补 `kf-win` 安全封装（`winsafe` / `windows-window` / `win-win` 与安全 crate；旧独立 `kf-win-ffi` 已删除，本仓不再有外部 FFI 通道）。门禁 `make unsafe-audit`。
