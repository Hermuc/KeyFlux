# AGENTS.md — KeyFlux 项目开发记忆

> 项目级指令（`D:\Repos\KeyFlux-source\AGENTS.md`），仅在会话工作目录位于本仓库或其子目录时自动加载。
> 全局红线、协作约定与宿主硬约束见 `$DSH_HOME/AGENTS.md`；本文件只放 KeyFlux 专属、不知道就会做错的事实。

---

## 0. 项目坐标

| 项 | 值 |
|---|---|
| 源码 | `D:\Repos\KeyFlux-source`（main，push 走 SSH） |
| 生产树 | `D:\PortableApps\KeyFlux-compiled`（唯一 `OUT_DIR`） |
| 构建坑 | cargo 已在用户 PATH（`D:\DevTools\Runtime\rust\cargo\bin`）；仍建议先注入 `config-ui-reactor\env.ps1`，它负责 MSVC/Windows SDK 与 `RUSTUP_HOME`/`CARGO_HOME`（`D:\DevTools\Runtime\rust`） |
| 已退役 | Go、AutoHotkey（仓库与 PATH 均无残留）、clangd、WinUI（2026-12-19；旧面板代码与 `vendor/windows-reactor` 已删除） |

## 1. 产物链

- 计划任务只有一个 **`KeyFlux`**（`RunLevel=Highest`，**只能这样启动**，普通权限会被 UIPI 挡）。
- `KeyFlux.exe`（crate `launcher`）在部署树**根目录**；引擎 `bin\kf-engine.exe`；命令框 `bin\KeyFlux-CommandInput.exe`（crate `cmdinput`）；面板 `bin\ui\KeyFlux.Settings.exe`（crate `config-ui-gpui`，Rust 1.100.1 + gpui-kit，2026-12-19 起）+ `bin\settings.exe`（crate `config-ui-reactor`，共享控制器/服务/生成器与 `settings.exe` 后端）。
- 🔴 **2026-12-13 起，上面前三个产物 + 5 个字体都不入库**（见 `.gitignore`）：
  它们是可重建的构建产物或第三方素材。**新 clone 上它们不存在**，先跑
  `make kf-engine command-input launcher fetch-fonts` 才会有（`make deploy` 自带这些前置）。
  仓库里 `bin/` 只剩运行时 DLL 与插件 CLI。
- 插件**唯一手改点** `plugins/examples/<id>` → 单向同步到 `data/plugins/<id>`，过 `check-plugins-mirror`。

## 2. 构建与部署

| 目标 | 命令（仓库根，**Git Bash**） |
|---|---|
| 命令框 | `make command-input`（fmt + clippy -D warnings + test + release） |
| 设置端 | `make buildClientReactor` |
| 全量闸门 | `make check`（会改部署脚本，**须先停引擎**） |
| 平台调用层 | 已全量安全化：`winsafe` + `windows-window` + `win-win` + 安全 crate（rfd/tokio/win32job/tiny-gdi/clipboard-win/image/cpal/ctrlc 等）；旧 `kf-win-ffi` 依赖已删除，`kf-win` 提供 `winhost`（自定义类窗口/消息过程/消息泵）与 `paint`（winsafe HDC 绘制）等封装 |
| unsafe 审计 | `make unsafe-audit`（`tools/unsafe-audit.ps1`；`make analyzers` 已含；扫描各 crate `src/` + `examples/` + `tests/`；本仓自有 crate 全 0） |

- 🔴 `settings.exe` 必须带 `KEYFLUX_VERSION=1.0-beta1` 编译（`option_env!` 编译期烘焙），否则 api-parity 假红。用 `tools/cargo-gates.ps1 -Release -Version 1.0-beta1 -EnvScript config-ui-reactor/env.ps1`。
- 🔴 Makefile 会检测 POSIX sh：PATH 无 POSIX sh 时直接 Stop（`make requires a POSIX sh on PATH (got cmd)`）；构建一律走 Git Bash（`D:\DevTools\Build\Git`）。
- 🔴 `make sync-out` **只能在 Git Bash 跑**；在 PowerShell 里会半途失败却「看起来成功」。
- 🔴 部署后必须**手工补拷一个文件**，sync-out 不会带：
  - `bin\KeyFlux-CommandInput.exe` —— 被 `/XF` 显式排除（命令框由 `make command-input` 收编、人工复制）。
- ✅ `bin\font\font.ttf` 自 2026-12-13 起**不再需要手工补拷**：白名单 robocopy 已加 `/S`
  （此前不递归子目录，子目录里的文件从来不同步）+ 把 `*.ttf` 纳入白名单，
  且在 sync-out 前置用 `test -f bin/font/font.ttf` 挡住「仓库侧就没有」的情况。
- 收尾：`Start-ScheduledTask -Name KeyFlux` → md5 两树一致 + `logs\kf-engine.log` 格式正常、`logs\engine_error.log` 无新增错误。

## 3. 命令框协议（0x4xx）

引擎 ↔ 命令框只剩**两条**安全命名管道：控制管道 `\\.\pipe\KeyFlux-CommandInput-Control-v1`（show/hide/cancel/activate/IME 查询/结果 `OP_RESULTS`/高亮/徽标/读文本/矩形/关闭等，请求 `[len u32][op u8][payload]`、应答 `[len u32][status u8][payload]`）与点选/悬停回推管道 `\\.\pipe\KeyFlux-CommandInput-Notify-v1`（8 字节小端 `[row u32][kind i32]`，row>=1，1=点选/2=高亮）。原查询管道 `\\.\pipe\KeyFlux-CommandInput-Query-v1`（KFC1 → 共享内存 `KFM1` 镜像）已随本地文件索引（`kf-index`，2027-01-01）删除；窗口消息族 `0x401..0x40C`、`WM_COPYDATA(KFR2/KFR3/KFC1)`、`WM_GETTEXT` 于 2027-01-01 删除（命令框只处理系统消息）。
- 文件搜索后端 = `kf-index`（`usn-journal-rs` MFT 枚举首扫，强制 `USN_RECORD_V2` + USN 追尾 `parent_fid`/`name` 直接 upsert；walkdir/notify 回退）；索引为 `FileTable`（name arena + 父记录号，不存完整路径；忽略 `NOISE_DIRS` 目录；按文件名匹配，top-K 才沿父链拼路径）；引擎退出经托盘 Exit 写 KFI v3 快照到 `<config 目录>\file-index\<盘符>.kfi`；不再依赖 Everything / es.exe。引擎侧不再用 `PostMessage/SendMessage/SendMessageTimeout`。

- **KFR3**：`['KFR3' u32][selected i32][count u32][style u32]` + N×`[tlen][title utf8][slen][sub utf8]`，头 16 字节；style 0=双行（文件搜索）/1=单行（缩写候选）；仅接收 KFR3（KFR2 已随窗口消息族退役）。
- 搜索查询在引擎后台线程同步调用 `kf_index::FileIndex::search`，结果经控制管道 `OP_RESULTS`（KFR3）推送；索引首扫未完成/降级且无命中时推一行状态提示（不入 `ESEARCH_HITS`，避免误打开）。

## 4. 字体

唯一来源 `<命令框 exe 目录>\font\font.ttf`（硬编码，不可配置）；族名常量 `command-input/src/config.rs: FONT_FAMILY`。
当前 = JetBrains Maple Mono，17,042,900 B / md5 `CB7A8300…`（拉丁 0.6em + CJK 1.2em，2:1，OFL-1.1）。
🔴 元数据必须 `usWeightClass=700`、`fsSelection=0xa0`、`macStyle=bold`、**子族名 Regular**——写成 `SemiBold` 会被暴露成独立族，字体静默回落系统字体。
只取 glyf/TrueType（OTF/CFF 不行）；两棵树手工同步 `font.ttf` 并同步改 `FONT_FAMILY`。

## 5. 铁律

- **禁新增 `unsafe`**：后续开发禁止新增任何 `unsafe`（`unsafe {}` / `unsafe fn` / `unsafe impl` / `unsafe extern`，含 `#[cfg(test)]` 测试、`examples/`、`tests/` 代码）。本仓全部自有 crate（`kf-core` / `kf-engine` / `command-input` / `config-ui-reactor` / `config-ui-gpui` / `kf-win` / `kf-log` / `kf-plugin-*` / `launcher` / `devtools`）均 `[lints.rust] unsafe_code = "forbid"` 且 0 sites；旧的独立 FFI 原语层已废弃并从依赖中删除。Win32/COM 调用一律走 `kf-win` 的安全封装、`winsafe` 安全 API 或安全 crate（`windows-window` / `win-win` / `rfd` / `tokio` 命名管道 / `win32job` / `tiny-gdi` / `image` / `cpal` 等，unsafe 仅隔离在依赖内部）。不得放宽 `unsafe_code` lint、不得加 `#[allow(unsafe_code)]` 绕过、不得调高 `tools/unsafe-baseline.json`（当前全 0）；门禁 `make unsafe-audit` 必须为 0，违规即红灯。
- **GDI**：`DT_CALCRECT` 与 `DT_END_ELLIPSIS` 互斥（同用宽度无意义，实测 26px）。
- **Win32/UI**：非客户区残影 → `WM_NCPAINT` 只 `return 0` 不擦，`BeginPaint` 会用类背景刷擦更新区 ⇒ 整套接管 `WM_CTLCOLOR*`/`WM_NCPAINT`/`WM_PAINT`/焦点框；单行 EDIT 居中靠视觉框与控件分离；`UpdateLayeredWindow` 的 `pptdst/psize` 必须显式传；禁 `WDA_EXCLUDEFROMCAPTURE`（窗口会从截图中消失）。
- **UIPI**：低完整性→高完整性消息失败 `lastError=5`。
- **字节保真**：`git checkout -- <dir>` 在 `autocrlf=true` 下写 CRLF 会毁门禁 ⇒ 加 `-c core.autocrlf=false`；CRLF 文件 `replace(b"\n", b"\r\n")` 会变 `\r\r\n`，先按行 split/join。
- **生成物**：`bin/templates`、parity 基线都是派生物，改源不改它们。
- **可复现性**：reactor 两个 bin **非逐字节可复现**，别拿「重编 md5 相等」当证据；只在「副本 vs 源」比对（`make verify-deploy`）。
- **配置**：`commandFont.sourcePath` 为空 = 用仓库基线字体，保存设置不会覆盖 `font/font.ttf`。
- **别 `Remove-Item -Recurse`** 大目录：可重建的派生物用 robocopy `/MIR` 或 `[System.IO.Directory]::Delete($p,$true)`；需保留的用户数据一律走回收站（见全局 §2「D 盘删除」）。

## 6. 日志系统（2026-12-15 起）

- 底座 `kf-log/`（std-only、无第三方依赖；各 crate path dep）：级别、UTC 毫秒时间戳、主日志+错误镜像、
  按大小轮转、panic/fatal、热路径有界队列、运行期级别文件。完整用法见 `docs\LOGGING.md`。
- 日志文件都在部署树 `logs\`：`kf-engine.log`、`engine_error.log`（全部 Error+ 镜像，启动即建空文件，
  设置面板按钮可打开）、`command-input.log`、`launcher.log`、`panel.log`、`settings.log`；
  `%TEMP%\kf_plugin_warn.log` 保留兼容并镜像主日志；外部插件 stderr 进引擎主日志（target `plugin/stderr`）。
- 级别：release 默认 `Info`、debug 默认 `Debug`；优先级 `--log-level`（引擎）> `KF_LOG_LEVEL` >
  `<日志目录>\log-level.txt` > 默认；引擎主循环每秒轮询该文件（写 `trace` 看按键行，写 `info` 降噪）。
- 轮转：主日志 8 MiB × 4 份、错误镜像 2 MiB × 4 份；归档 `<stem>.<YYYYMMDD-HHMMSS-mmm>.log`；
  单行 2000 字符截断。
- 约束：守护主路径禁止新增 `println!` 日志（GUI 丢输出且断管道会 panic）；钩子回调/热路径用
  `kf_log::try_log_*!` / `try_log_lazy!`（级别禁用时不格式化；`try_log_owned(format!(...))` 仍会先分配）
  + 有界队列 + 主循环 `drain()`；保留 `--log`/文件名/`[panic]`/`[fatal]`/`--panic-test` 契约；
  命令框 R19 已扩展为允许本地 `logs/command-input.log`（仍无网络/注册表/钩子/CLI 参数）。
- 门禁：`kf-log` 已纳入 `make check`（`check-kf-log`）、`make analyzers` 与 analyzers.yml。
- 历史行：`kf-engine.log` 追加写，2026-12-15 前的旧格式行保留；新格式按 `^\d{4}-` 过滤。

## 7. 索引

| 想找什么 | 去哪 |
|---|---|
| 仓内文档 | `docs\`（README / CONTRACTS / CHANGELOG / LOGGING / pitfalls / TECH-DEBT） |
| 构建与对账工具 | `tools\cargo-gates.ps1`、`tools\parity\run_parity.ps1`、`tools\api-parity\` |
| AI 开发工作流（关键路径法） | `docs\AI-DEV-WORKFLOW.md` |
| 字体工具 | `tools\font_{subset,weight_meta,weight_prebake,ttc_extract,otf2ttf,embolden}.py` |
| unsafe 禁令与审计 | `tools\unsafe-audit.ps1`、`tools\unsafe-baseline.json`（自有 crate `src/` + `examples/` + `tests/` 的 blocks+fn+impl+extern 计数，本仓全 0；`make unsafe-audit`） |
