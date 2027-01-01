# 过时技术债清理设计方案（2027-01-01）

> 状态：**已批准并实施**（2027-01-01，按推荐方案全量落地：DR-TD-01..05 全部采纳，O1/O2/O3 按提案执行）。只读审计见 `docs/TECH-DEBT.md` 与本文件 §1。
> 原则：能删就删，不为已消失的消费者保留半死分支；修补不优雅的地方直接推翻重写。

## 1. 意图与目标

### 痛点（上一轮只读审计的一手结论）

1. **台账脱节**：`c4312f3`（2027-01-01 winsafe 全量迁移）带来一批功能降级（DDC/CI、逐应用音频会话、COM 预览、Shell 缩略图、`ToUnicodeEx`、`dwmround`、`set_window_dark_mode` 等），只写在 `docs/design/2027-01-01-winsafe-migration.md` 的「明确功能差异/降级」段；`docs/TECH-DEBT.md` 仍是 2026-12-19 口径，只收录 TD-01。
2. **半死分支冒充实现**：`kf-engine/src/brightness.rs:49-95` 保留 `Backend::DdcCi`、`ddc_probe()`、`ddc_set()`，两者恒返回 `Err("DDC/CI 已移除")`，`detect()` 仍先必败地试一次 DDC/CI；头注释（1-19 行）仍写「DDC/CI 优先，外接屏多数只支持它」。
3. **无消费者的兼容层**：命令框仍保留 AHK 时代的窗口消息协议 `0x401..0x40C`、`WM_COPYDATA('KFR2'/'KFR3'/'KFC1')`、`WM_GETTEXT`（`command-input/src/win/wndproc.rs:413-465, 603-654`）；引擎侧已全部改走三条命名管道（`kf-engine/src/commandbox.rs:3-5, 53-68`），仓库与部署树均无 AHK / 旧引擎（`D:\PortableApps\KeyFlux-compiled` 实测无 `.ahk`）。
4. **文档与代码矛盾**：`command-input/README.md:17`、`config-ui-reactor/README.md:58,65` 仍称 `D:\Repos\kf-win-ffi` 是「唯一 unsafe 载体、20 sites，只能加到该仓」；实测 `kf-win/Cargo.toml` 已无该依赖、全仓零引用。`.gitignore:94` 残留 `/vendor/kf-win-ffi/target/`（`vendor/` 不存在）。
5. **索引失真**：`docs/README.md` 自称唯一入口，漏收 11 篇 `docs/*.md`（含 AGENTS.md §6 指为权威的 `LOGGING.md`）和 `docs/design/` 全部 3 篇。
6. **工具链口径分裂**：根 `rust-toolchain.toml` = `1.98.1`，`config-ui-reactor/rust-toolchain.toml` = `stable`，`config-ui-gpui/rust-toolchain.toml` = `1.100.1`；CI 全部 `dtolnay/rust-toolchain@stable`；根锁版本低于 gpui 的 `rust-version = "1.100"`。
7. **卫生**：`settings.exe` 在仓库根运行时写出未被忽略的 `logs/settings.log`（`.gitignore` 无 `logs` 条目），`git status` 长期出现 `?? logs/`。
8. **过时 TODO**：`config-ui-reactor/src/app/messages.rs:216` `TODO(Phase 3b): 移植 NavBadge.EffectiveHotkey` —— NavBadge 属 2026-10-06 退役的 Go 后端，全仓无源码。

### 成功判据（可测量）

| # | 判据 | 验证方式 |
|---|---|---|
| S1 | `docs/TECH-DEBT.md` 覆盖 winsafe 迁移的每一项降级；来源引用全部指向仓库内存在的文件 | `devtools check-docs` 校验 + 人工复核 |
| S2 | `docs/README.md` 索引覆盖 `docs/*.md` 与 `docs/design/*.md` 全量；该覆盖由门禁强制 | `devtools check-docs` 红/绿 |
| S3 | 命令框协议只剩命名管道：`rg "APP_SHOW\|APP_HIDE\|WM_COPYDATA\|WM_GETTEXT" command-input/src` 0 命中（`WM_*` 系统消息除外） | `make check-command-input` 通过 + `rg` |
| S4 | 亮度模块无 `DdcCi` 枚举、无恒 `Err` 的占位函数，头注释与实现一致 | `make check-engine` 通过 + `rg DdcCi` 0 命中 |
| S5 | 三个 `rust-toolchain.toml` 收敛为根一个；`rustup show active-toolchain` 在仓库根与 `config-ui-gpui/` 一致 | 命令实测 |
| S6 | 仓库根运行 settings 后 `git status --short` 无 `?? logs/` | 命令实测 |
| S7 | `README` 中 `kf-win-ffi` 零命中（历史文档内的「已移除」说明除外） | `rg kf-win-ffi` 复核 |

### 反目标

- 不恢复 AHK / 旧引擎兼容；不为「旧版混布」留 feature flag 或编译期开关。
- 不新增 `unsafe`；不放宽 `unsafe_code = "forbid"`（AGENTS.md §5）。
- 不引入会拖慢门禁或依赖外部网络的新工具（`devtools` 现有 Rust CLI 优先）。
- 不为「将来可能要」保留半死枚举、错误 stub、TODO 占位。

## 2. 非目标

| 事项 | 理由 |
|---|---|
| 恢复 DDC/CI 外接屏亮度（引入 `ddc-hi` 等） | 现库 `ddc-hi 0.4.1` 2021-11 之后未更新、pre-1.0（crates.io/lib.rs 元数据）；风险大于收益。先如实降级并记 TECH-DEBT，等有安全封装再议 |
| `GenerateAHK` 子命令改名 | 被 `make parity` / `.github/workflows/analyzers.yml:181` / `tools/parity/run_parity.ps1:64` 消费，冻结在 Go 契约里；改名只加噪音。在 README 注明「仅渲染 `CommandInputSkin.tmpl`」即可 |
| 窗口类名 `MyKeymap_Command_Input` 改名 | 删除旧消息协议后无消费者，但改名无功能收益且要同步引擎常量/文档；保留 |
| 清除 gpui 传递依赖树里的多版本/旧 crate（winapi 0.3.9、winreg 0.56、lazy_static、windows 0.57/0.61/0.62…） | 由 `gpui-kit = "=1.0.0"` 上游锁定；`deny.toml` `multiple-versions = "warn"` 已可见。自研直接依赖 `winapi =0.3.9` 由 `win-win 0.1.1` 的 `WindowProc(&self, HWND, UINT, WPARAM, LPARAM)` 签名强制（`win-win-0.1.1/src/window.rs:9-10,43-49`），无法单边移除 |
| 依赖过期检查进阻塞门禁 | 每周 `deps-watch.yml` 已查 RUSTSEC/许可/来源；过期版本属噪音源，后续最多做非阻塞周报（见开放问题 O2） |
| 删除或有改 `docs/CHANGELOG.md` / `docs/CONTRACTS.md` 历史行 | 只追加变更记录；契约只标记退役 |
| 操作 `D:\Repos\kf-win-ffi` 目录 | 仓外；仅建议归档，执行需用户另行授权 |

## 3. 约束与假设

| 约束/假设 | 来源 | 证据层级 |
|---|---|---|
| 冻结契约：0x401-0x405 语义冻结，「只加不改」 | `docs/CONTRACTS.md:907`；§3.11.2 0x406-0x40C（912-947） | 仓库原文 |
| 改契约需在 CONTRACTS/CHANGELOG 登记 | `docs/CONTRACTS.md:43,63-64` | 仓库原文 |
| 命令框控制/查询/通知三条管道已覆盖旧消息全部操作码（OP_SHOW..OP_PING 16 个，`control.rs:52-67`；引擎侧镜像 `commandbox.rs:53-68`） | 实测 `rg` | 实测 |
| 查询管道服务线程已做「查询→排序→写镜像→回 status」（`bridge.rs:5-8,296-340`） | 实测 | 实测 |
| KFR2 仅接收端保留、引擎从不发送（`kf-engine` 无 `PAYLOAD_MAGIC_V2` 命中）；唯一发送方是已被删的旧插件/AHK 窗口消息路径 | `command-input/src/results.rs:44-52,422`；`kf-core/src/resultpayload.rs:33-35` | 实测 |
| 仓库内无 AHK/旧引擎消费者；部署树 `KeyFlux-compiled` 无 `.ahk` | `rg` + `ls` | 实测 |
| `winhost::copy_data/in_send_message/write_utf16_raw` 仅命令框旧 handler 调用（`wndproc.rs:360,416,419,618`） | 实测 `rg` | 实测 |
| 本机已装 `1.100.1-x86_64-pc-windows-msvc`、`1.98.1`、`stable` | `rustup toolchain list` | 实测 |
| rustup 覆盖解析：目录内 `rust-toolchain.toml` 就近优先 | rustup 官方文档 Overrides（`rust-lang.github.io/rustup/overrides.html`） | 官方文档摘录 |
| `docs/README.md` 索引无自动校验，`make check` 不含 docs 检查（`Makefile:246`） | 实测 | 实测 |
| `devtools` 已是仓库运维 CLI 单一入口（`check-deps`、`check-freshness` 等，`devtools/src/main.rs:33-39`，依赖仅 regex/serde_json/sha2） | 实测 | 实测 |

## 4. 外部调研（步骤 2-3）

| 候选 | 来源 | 许可证/维护 | 关键机制 | 可借鉴点 | 不适用点 | 证据层级 |
|---|---|---|---|---|---|---|
| rustup `rust-toolchain.toml` | rust-lang.github.io/rustup/overrides.html（2026 访问） | 官方 | 就近目录的文件优先于父目录/默认 | 单一根文件即可覆盖所有子 crate；子目录文件只会制造分裂 | — | 官方文档（搜索摘录） |
| cargo-deny `bans.multiple-versions` | embarkstudios.github.io/cargo-deny/checks/bans/cfg.html | MIT/Apache-2.0 | 禁/警重复版本 | 仓库 `deny.toml:49-53` 已配 `warn` —— 已有，无需新增 | 不解决「过期版本」，只管重复与策略 | 官方文档（搜索摘录） |
| cargo-outdated / cargo-upgrades | github.com/kbknapp/cargo-outdated；rustprojectprimer.com/checks/outdated.html | 社区工具 | 列出可升级依赖；周期 CI 开 issue | 可做非阻塞周报 | 需网络；进门禁会产生噪音 | 第三方（搜索摘录） |
| 开源弃用政策（SymPy/Google/Dapr 等） | docs.sympy.org/contributing/deprecations.html；opensource.google policies；docs.dapr.io breaking-changes | — | 公告期 → 保留 N 个版本 → 移除；弃用项有明确生命周期 | 「先声明退役再删」的流程用于 CONTRACTS 契约变更 | 多版本兼容承诺面向外部用户，本项目唯一用户/自部署，不需要保留期 | 第三方（搜索摘录） |
| 文档链接/索引检查（lychee / mlc / GitLab docs-lint） | github.com/lycheeverse/lychee；docs.gitlab.com/development/documentation/testing | MIT/Apache | 内链每 PR、外链每周；校验断链 | 「文档导航检查离线可跑、进快车道」的形态 | 只查链接，不查「文件是否被索引收录」；引入外部二进制不划算 | 第三方（搜索摘录） |
| `ddc-hi` 0.4.1 | crates.io/crates/ddc-hi；lib.rs/crates/ddc-hi；rustio.net/crate/ddc-hi | MIT；最后 release 2021-11；health 39/100「Not updated for 4+ years」 | WinApi/I2C/Nvapi 后端控制显示器 | 若将来恢复 DDC/CI 的候选 | 停更 4 年、pre-1.0、依赖链旧；依赖内部 unsafe 难审计 | 第三方元数据 |

### 借鉴决策

| 候选 | 结论 | 理由 |
|---|---|---|
| rustup 单文件 | **adopt** | 官方机制；删两个子文件，根文件改 `1.100.1` |
| cargo-deny 现状 | **reject 新增** | 已在 `deny.toml`，不动 |
| cargo-outdated 进门禁 | **reject** | 噪音；开放问题 O2 再做非阻塞周报 |
| 弃用保留期 | **adapt** | 不保留期；采用「一次提交声明退役 + 同提交删代码」的干净切换，历史留在 git |
| lychee/mlc | **reject** | `devtools check-docs` 自写覆盖检查（含「索引收录」「历史横幅」「断链」）更贴合，零新依赖 |
| ddc-hi | **reject（暂）** | 恢复外接屏亮度的备选，记入 TECH-DEBT，不做 |

## 5. 方案（按独立项目排序）

> 每个项目可单独提交、单独回滚。顺序：P0 文档与台账 → P1 代码去旧 → P2 工具链与卫生。

### 项目 A（P0）：台账与文档对账 + 自动化

**做什么**

1. `docs/TECH-DEBT.md`：
   - 新增「未解决」条目（winsafe 迁移降级的每一项，状态=「已知降级，待上游/替代」）：
     - TD-02 外接屏亮度（DDC/CI 不可用；仅 WMI）——含 `brightness.rs` 行为、`ddc-hi` 调研结论。
     - TD-03 逐应用音频会话/音量面板（`SoundControl`/`MuteActiveApp` `is_implemented=false`，`kf-core/src/sysaction.rs:298-299`）。
     - TD-04 COM 文件预览 / Shell 缩略图 / 系统关联图标降级。
     - TD-05 `ToUnicodeEx` 移除（`MapVirtualKey` 近似，非美式布局 AltGr 偏差，`keychar`）。
     - TD-06 视觉降级：`dwmround` 删除、`set_window_dark_mode` 恒 `false`（`kf-win/src/window.rs:126`）。
     - TD-07 交互降级：`window_picker` WM_TIMER tick、`quickswitchoverlay` 轮询、`read_back_pixels` 桌面抓取、60fps tick 变化等（逐条从 `docs/design/2027-01-01-winsafe-migration.md`「明确功能差异/降级」抄录状态与验收口径）。
   - 修正来源悬空引用：`PARITY-RECHECK-2026-11-30.md` / `REPLICATION-AUDIT-2026-11-30.md` 已不在仓库 → 改为「已合并，原文见 `git log --diff-filter=D -- docs/`」。
   - 每个条目带 `复核动作`（可执行命令或接口），便于 `check-docs` 校验引用存在。
2. `docs/README.md` 重写索引：按目录增量收录现有 11 篇 + `docs/design/` 3 篇；「权威/决策/历史」标记补全；索引只列路径、不写易失数字（如 CHANGELOG 体积）。
3. `docs/GAP-AUDIT.md` 顶部加历史横幅（2026-11-28 审计，已与 AHK 退场/TECH-DEBT 合并）；`kf-core/REVIEW-CHECKLIST.md` 删「AHK 实际行为」行。
4. 两处 README 的 `kf-win-ffi` 段落改为现行事实：平台调用经 `kf-win` 安全封装（`winsafe` / `windows-window` / `win-win` + 安全 crate），本仓自有源码 0 unsafe，不存外部 FFI 通道。
5. 新增 `devtools check-docs`（`devtools/src/check_docs.rs`，std 优先，复用 `util`）：
   - 规则 R1：`docs/*.md`（除 README）与 `docs/design/*.md` 必须全部以链接形式出现在 `docs/README.md`；
   - 规则 R2：`docs/README.md` 中的相对 `.md` 链接目标必须存在；
   - 规则 R3：`docs/*.md` 顶部 8 行含「历史」/「状态：…历史」或索引标记为「决策/历史」的，视为已标注历史；`GAP-AUDIT` 这类带「更新」日期的审计必须二选一；
   - 规则 R4：`docs/TECH-DEBT.md` 中反引号包住的 `*.md` 路径必须存在（杜绝悬空来源）；
   - 失败退出码 1，逐条打印 文件:行 + 规则号。接入 `Makefile` 新目标 `check-docs` 与 `make check`（纯文本扫描，毫秒级）；同时加入 `.github/workflows/analyzers.yml` 非 Rust 校验步骤。
6. `.gitignore`：加 `/logs/`（仅仓库根）；删 `/vendor/kf-win-ffi/target/`。

**接口契约（devtools check-docs）**

- 入口：`devtools check-docs [--repo <path>]`；默认 cwd=仓库根。
- 输出：每违规一行 `check-docs: <rule> <file>:<line> <message>`；退出码 0/1/2（2=用法错误）。
- 不变量：只读、离线、不修改文件。
- 依赖：仅 std + 现有 `regex`（若需要）。

**为什么不是手工维护**：索引/横幅/来源引用每次加文档都会漂移（本次 14 处漏收就是实证）；规则 R1/R2/R4 可由程序判定，成本一次。

### 项目 B（P1）：命令框协议单一化（推翻重写）

**决策**：直接删除 AHK 时代窗口消息路径，不保留 feature、不留 stub。这是「修不优雅就推翻」的主项。

**触发冲突**：`docs/CONTRACTS.md:907`「0x401-0x405 语义冻结不动」+ §3.11.2 扩展消息族。处理选项：
1. 契约修订（推荐）：在 CONTRACTS §3.11.2 追加「2027-01-01 退役记录」段落，旧消息族标 `已退役`，现行契约=三条命名管道；CHANGELOG 记一条。冻结条款不变（历史契约不改写，只标退役）。
2. 保留只读章节不标退役（不推荐：会继续误导读者）。

**删除清单（实测边界）**

| 文件 | 删除内容 | 保留 |
|---|---|---|
| `command-input/src/win/wndproc.rs` | `handle_message` 中 `APP_SHOW/APP_HIDE/APP_CANCEL/APP_SEARCH_ACTIVATE/APP_SEARCH_STATE/WM_GETTEXT/WM_GETTEXTLENGTH/APP_RESULTS_*/APP_BADGE_*` 分支；`on_results_data`、`on_copydata`、`on_ipc_query`、`copy_text_out`、`run_set_results` 若无 caller 一并删 | `WM_TIMER` drain、`WM_CHAR`、`WM_IME_START/END`、鼠标/滚轮、`WM_PAINT`、`WM_DESTROY`、`WM_CLOSE`；`drain_control`、`apply_results_payload`、`publish_text` |
| `command-input/src/config.rs` | `APP_*` 常量（0x401..0x40C）、对应断言测试（300-317） | `CLASS_NAME`、`WM_*` 系统消息常量、皮肤/几何常量 |
| `command-input/src/protocol.rs` | 注释中的 `0x40x` 引用改写为语义名/管道 op；`AppEvent` 状态机保留（`UiCommand` 经 `dispatch_event` 仍驱动它，是单一状态源） | `on_event`、`AppState`、`AppEvent` 语义变体 |
| `command-input/src/results.rs` | `PAYLOAD_MAGIC_V2`（KFR2）接收分支与测试（45-52、352、422 起）；改为只收 KFR3 | `PAYLOAD_MAGIC`（KFR3）、`encode_payload/decode_payload`、`MAX_PAYLOAD_BYTES` |
| `command-input/src/search/bridge.rs` | 头部「旧引擎兼容 WM_COPYDATA」注释；`QUERY_MAGIC` 仅作为管道载荷魔数保留 | `spawn_query_server` 查询管道、共享内存镜像 `KFM1`、加解密载荷 |
| `command-input/src/win/app.rs` | 注释「窗口消息路径仍保留给 AHK」/「AHK 兼容」改写；功能不动 | 管道 server 启动、窗口类注册 |
| `kf-win/src/winhost.rs` | `copy_data`、`in_send_message`、`write_utf16_raw`（唯一调用方为命令框旧 handler，删后无 caller；须同时删 `kf-win/src/lib.rs` 再导出） | `register_class`、`create_window`、`to_winsafe/from_winsafe`、消息泵 |
| `kf-core/src/resultpayload.rs` | `PAYLOAD_MAGIC_V2` 常量与相关测试（33-35、188） | KFR3 编码、`Item`、上界检查 |
| `docs/CONTRACTS.md` | §3.11.2 旧消息族表加「已退役（2027-01-01，改走命名管道）」标记，追加退役说明；`0x401` 段引用改指管道 ops | 历史表文本保留 |
| `docs/AI-DEV-WORKFLOW.md` / `AGENTS.md` / `command-input/README.md` / `plugins/examples/everything_search/README.md`（+镜像） | 删除「窗口 handler 保留兼容 AHK/混布」表述；协议表改为管道 ops（0x40C 桥→Query 管道、0x406→OP_RESULTS 等） | — |

**验证面**：`kf-core/tests/kfr3cross` 仍锁定 KFR3 编解码往返（只改魔数常量引用处）；`command-input/src/win/control.rs` 单测与 172 项 test 保留；新增一个小集成测试断言 `wndproc::handle_message` 对 `APP_RESULTS_DATA` 等旧数值消息返回 `None`（交默认过程）——而不是静默吞掉。端到端：`make check-command-input` + `make kf-engine` 后启动部署验证命令框显示/隐藏/结果/搜索徽标/IME 查询全走管道。

**数据流（清理后）**

```
引擎 ──Control 管道──▶ 命令框 UI 队列(UiCommand) ──WM_TIMER──▶ drain_control ──▶ AppEvent ──▶ Command(绘制/显示/声效)
引擎 ──Query 管道────▶ 查询线程: Everything IPC → rank → 写 KFM1 镜像 → status=1
命令框 ─Notify 管道──▶ 引擎消息窗(点选/悬停)
```

**迁移/回滚**：单提交变更 + 同步 CONTRACTS/README；回滚 = revert 该提交（无数据迁移、无持久化状态）。

**风险与对策**：唯一实质风险是某个仓库外工具直接向命令框窗口发 `WM_GETTEXT`/`0x406`（例如用户自己的 AHK 脚本）。对策：先 `rg` 确认仓库内零调用方（已确认），并在提交说明里声明这是破坏性契约变更；用户是唯一使用者，认可即删。

### 项目 C（P1）：亮度模块推翻重写为 WMI 单后端

**做什么**：

- `kf-engine/src/brightness.rs`：删除 `Backend` 枚举、`ddc_probe()`、`ddc_set()` 与 `detect()` 里先试 DDC/CI 的分支；`detect()` → `wmi_probe()` 直接返回 `Vec<MonitorBrightness>`（或保留 `detect() -> Result<Vec<...>, String>` 便于调用点少改）。
- 头注释重写：明确「仅 WMI（`WmiMonitorBrightnessMethods`），外接显示器不支持；DDC/CI 于 2026-12-31 随 winsafe 迁移移除，候选恢复见 TECH-DEBT TD-02」。
- 调用点同步：
  - `kf-engine/src/brightnesspanel.rs:121-127`（`detected` 缓存，不再需要 backend 字段或改为常量）、`151-156`（`cached_backend` 删除）、`269-273`（match 删除一段）。
  - `kf-engine/src/subcommands.rs:10,60-75`（`Backend::DdcCi` 分支删除；`wmi_set` 直调）。
  - `kf-engine/src/winexec.rs:2985-2986`（`detect()` 调用点不变或随签名调整）。
  - 模块测试：删 `Backend::DdcCi.name()`、`ddc_probe`/`ddc_set` 断言（206-215）；保留 `percent()` 归一化、`next_monitor/prev_monitor` 测试。
- `docs/TECH-DEBT.md` 记 TD-02（同上项目 A 联动）。

**接口契约**：模块只暴露 `detect() -> Result<Vec<MonitorBrightness>, String>`、`wmi_set(index, percent)`、`MonitorBrightness { id, current, max }` + `percent()`；错误文本含「WMI」上下文；无「占位实现返回已移除」函数。

**为什么推翻而非修补**：保留 `enum Backend` 的单变体 + 恒 Err 函数是伪抽象；删后 `match` 分支自动消失，调用点减少而非增加。

**回滚**：revert 提交。**风险**：若调用点还假设两种后端——已列全 4 个文件；用 `cargo clippy -D warnings` 暴露未使用枚举/分支。

### 项目 D（P1）：过时 TODO 清理

- `config-ui-reactor/src/app/messages.rs:216`：删除 `TODO(Phase 3b)` 注释，改为事实说明：「id≠4 标题取 `services::keymap::display_name`（Go 版 `NavBadge.EffectiveHotkey` 已随 Go 后端退役，不移植；现行 = 配置 `hotkey`/`name`）」。行为不变。
- `kf-engine/src/commandbox.rs:3-5,26-36`、`esearchcmd.rs:976`、`dialoginspector.rs:266-273` 等注释里「0x406/旧 WM_COPYDATA」的历史号保留为历史说明（属代码溯源），不改行为。

### 项目 E（P2）：工具链单一化

**方案**：
1. 根 `rust-toolchain.toml`：`channel = "1.100.1"`；保留 `components = ["rustfmt", "clippy"]`、`targets = ["x86_64-pc-windows-msvc"]`（从 reactor 文件合并过来）。
2. 删除 `config-ui-reactor/rust-toolchain.toml`、`config-ui-gpui/rust-toolchain.toml`（rustup 就近解析：根文件覆盖所有子 crate；见 §4）。
3. `.github/workflows/*.yml`：`dtolnay/rust-toolchain@stable` → 固定 `@1.100.1`（与 root 文件一致；避免 CI stable 漂移导致本地/CI 行为分叉）。
4. `config-ui-reactor/env.ps1:39` 文案 `rustc 1.98.1` 改为不写死版本（运行时取 `rustc --version` 或改为「见根 rust-toolchain.toml」）。
5. 验证：仓库根与 `config-ui-gpui/` 下 `rustup show active-toolchain` 均为 `1.100.1-x86_64-pc-windows-msvc`；`make check`（Git Bash，先停引擎）+ `config-ui-gpui` gates 各跑一遍。

**备选**：统一 `stable`（不固定补丁）——被否决：CI 与本地会在 stable 推进日漂移，且与原「锁定需预装」的离线约束冲突（本机 1.100.1 已装，固定它不增加成本）。

**回滚**：恢复三个文件。**风险**：`1.100.1` 是否满足所有 crate —— `Cargo.toml` 最高 `rust-version = "1.100"`（gpui），1.100.1 ≥ 1.100；其余 1.98。实测已装且 gpui gates 在 1.100.1 下已通过（`docs/design/2027-01-01-winsafe-migration.md` 验证基线）。

### 项目 F（P2）：卫生与仓外

- `.gitignore`：加 `/logs/`；删 `/vendor/kf-win-ffi/target/`（与项目 A 合并一条提交）。
- `D:\Repos\kf-win-ffi`：建议归档（不在本仓提交内；需用户另行授权，本轮不动）。
- `docs/CHANGELOG.md` 为以上每个项目追加一行（正序表尾）。

## 6. 模块划分与依赖

| 模块 | 职责 | 依赖 | 拥有的契约 | 耦合判据 |
|---|---|---|---|---|
| `command-input`（wndproc/control/search） | 单协议命令框（管道唯一入口） | `kf-win` 管道/winhost | 管道 ops 帧格式、KFR3 载荷、KFM1 镜像 | 删旧消息后变更只动本 crate + 契约文档 |
| `kf-engine/commandbox.rs` | 管道客户端（不变） | `kf-win` | 管道 ops 常量镜像 | 不动 |
| `kf-engine/brightness.rs` | WMI 亮度单后端 | `kf-core::brightness` | `detect/wmi_set/MonitorBrightness` | 局部 |
| `devtools/check_docs.rs` | 文档索引/来源/历史标记校验 | std + devtools 现有依赖 | `devtools check-docs` CLI | 新模块，单向依赖文件系统 |
| `docs/*` | 说明与台账 | — | 索引与历史标记规则 | 人读 + check-docs 守 |
| `.github/workflows` + `Makefile` | 门禁接入 | devtools | `check-docs` 目标 | 只加一行 |

## 7. 决策记录（ADR-lite）

### DR-TD-01: 命令框删除 AHK 窗口消息协议，单一命名管道

**状态**：Proposed　**日期**：2027-01-01

**Context**：winsafe 迁移后引擎已全走管道，旧 handler 只为「兼容 AHK/混布」保留；AHK 2026-12-01 退场、部署树无 `.ahk`、仓库无旧调用方；冻结契约条款仍需处理。

**Options Considered**
1. **推翻：删除旧 handler + 契约标退役** — Pros: 删 2 条协议、消除误读、kf-win 少 3 个危险原语；Cons: 破坏性，与 §3.11.2「只加不改」冲突需契约修订。
2. **外科：保留 handler 但改为 feature 开关** — Pros: 可留旧版互操作；Cons: 仍维护死代码、无消费者、增加条件编译面。
3. **只改注释标退役、代码不动** — Pros: 零风险；Cons: 债继续在，下次审计重复报。

**Decision**：选 1。
**Rationale**：唯一用户自部署，无外部客户端；管道能力已覆盖 100% ops（实测 16 op）；与「不留占位/死代码」原则一致。
**Consequences**：旧版引擎+新命令框、新引擎+旧命令框不再互通；回滚为 revert；`kf-win::winhost` API 面缩小。

### DR-TD-02: 亮度模块推翻为 WMI 单后端

**状态**：Proposed　**日期**：2027-01-01

**Context**：`Backend::DdcCi` 与两个恒 Err 函数是迁移后的占位，头注释还写反。

**Options Considered**
1. **推翻：删 DdcCi 枚举与函数** — Pros: 无伪抽象、调用点变短；Cons: 无 DDC/CI 能力（现在已经没有）。
2. **保留 Enum + Err stub** — Pros: 将来可接 DDC/CI；Cons: 伪能力、误导注释（当前即错）。
3. **引入 ddc-hi 恢复 DDC/CI** — Pros: 外接屏可用；Cons: 2021 停更、pre-1.0、依赖链旧、审计面增大。

**Decision**：选 1，DDC/CI 恢复作为 TD-02 单独评估（不阻塞）。
**Rationale**：实测当前 DDC/CI 恒失败；删枚举使「不可用」显式为一件事而不是三个假分支。
**Consequences**：外接屏亮度不可用（与现在相同，但现在诚实可见）。

### DR-TD-03: 文档索引与来源校验进 `devtools check-docs`（门禁）

**状态**：Proposed　**日期**：2027-01-01

**Context**：索引漏 14 篇、来源引用悬空、历史横幅不齐——手工维护必然漂移。

**Options Considered**
1. **devtools check-docs（离线规则 R1-R4）** — Pros: 贴合现有 CLI/门禁、毫秒级、零新依赖；Cons: 要写 ~150 行。
2. **引入 lychee/mlc** — Pros: 现成断链器；Cons: 不查索引覆盖/来源/历史标记，新增外部二进制。
3. **只手工补一次** — Pros: 最快；Cons: 下次加文档重新漂移。

**Decision**：选 1，接入 `make check` 与 analyzers。
**Rationale**：项目已用 devtools 统一非 Rust 校验（`check-freshness`/`check-texts`）；规则是项目特有，工具不通用。
**Consequences**：加文档必须登记索引；历史文档必须带横幅或索引标决策/历史。

### DR-TD-04: 工具链统一为根 `rust-toolchain.toml = 1.100.1`

**状态**：Proposed　**日期**：2027-01-01

**Context**：三套工具链声明 + CI stable；根 1.98.1 低于 gpui 的 1.100。

**Options Considered**
1. **单根文件 1.100.1 + CI 固定** — Pros: 一处声明、离线已装、满足全部 rust-version；Cons: 改 1.98.1→1.100.1 需全量重验各 crate。
2. **统一 stable** — Pros: 不锁版本；Cons: 本地/CI 可漂移。
3. **保持三套** — Pros: 不动；Cons: 口径分裂永久存在。

**Decision**：选 1。
**Rationale**：rustup 就近优先使子文件唯一作用是制造分裂；1.100.1 已有实测验证记录。
**Consequences**：`make check` 需在 1.100.1 下重跑一次；CI 缓存 key 变化。

### DR-TD-05: 依赖治理维持现状（不引 cargo-outdated 门禁，不删 winapi 直接依赖）

**状态**：Proposed　**日期**：2027-01-01

**Context**：`winapi =0.3.9` 被 `win-win 0.1.1` 的 trait 签名绑定；gpui 树多版本由上游锁定；`deps-watch` 已覆盖安全/许可/来源。

**Decision**：不改依赖清单；过期版本检查留作开放问题 O2（非阻塞）。
**Consequences**：`deny.toml` 多版本告警继续存在（可见、非红）。

## 8. 风险与对策

| 风险 | 概率 | 对策 |
|---|---|---|
| 删旧 handler 后有未发现的外部脚本/工具依赖窗口消息 | 低 | 已全仓 rg 零调用方、部署树无 AHK；提交说明声明破坏性；用户唯一使用者确认 |
| 删 `winhost` 原语后其它 crate 编译报错 | 低 | `rg copy_data/in_send_message/write_utf16_raw` 实测仅 4 处调用均在 wndproc.rs；clippy/test 覆盖 |
| 亮度调用点遗漏 `Backend` | 低 | `rg DdcCi` + clippy `-D warnings` 暴露不可达/未使用 |
| 1.100.1 统一后某 crate 行为漂移 | 中 | 先在本地跑 `make check` + gpui/reactor gates；CI 同一版本后对比 |
| `check-docs` 规则误杀（如索引外有意保留的文档） | 中 | 提供白名单机制：在 `docs/README.md` 显式「未收录」清单并写明理由，或规则 R1 仅限 `docs/` 与 `docs/design/` |
| 与并发会话的提交冲突（HEAD 刚刚被另一会话推进） | 中 | 每个项目独立小提交；动手前 `git status`/`git log -1` 复核 |

## 9. 开放问题

- **已决 O1**：DR-TD-01 批准 —— 已删除旧窗口消息协议，`CONTRACTS §3.11.2` 标退役。
- **已决 O2**：采纳提案 —— 不引入 `cargo outdated` 门禁/周报（依赖治理维持现状）。
- **已决 O3**：本轮不动 `D:\Repos\kf-win-ffi`（仓外；建议归档，待另行授权）。
- **Fog**：`command-input/src/search/bridge.rs` 中 `note_channel` 写 `%TEMP%\kf-commandinput-ipc.log` 是否仍需要（迁移后旧查询通道注释会删；日志保留作诊断）— 落地时确认是否保留，不在本方案范围外扩。

## 10. 待核实清单

| 假设 | 核实动作 | 时机 |
|---|---|---|
| `1.100.1` 下 `make check` 全绿 | 停引擎后 Git Bash `make check` | 项目 E 实施前 |
| `config-ui-reactor/env.ps1` 无隐藏的 1.98.1 依赖 | 读 env.ps1 全文（已读前 60 行为全部） | 已核：只设 PATH/RUSTUP_HOME/CARGO_HOME，无 toolchain 固定 |
| 管道已覆盖所有要在 UI 线程执行的旧消息语义（含 activate 同步） | 已核 `control.rs` OP_* 与 `drain_control` match 全覆盖；实施后跑 `make check-command-input` | 项目 B 实施后 |
| `WM_GETTEXT` 读取方是否仅引擎（已改 OP_READ_TEXT） | 已核 kf-engine 无 SendMessage 调用 | 已核 |
| `plugin-host` / 外部插件 exe 是否有硬编码窗口消息 | `rg` 已核仓库内 0；部署树插件 exe 不可反查（`[推测]` 无旧插件） | 实施时运行部署验证 |

## 11. 验证计划

- **最小可验证切片**：项目 A 的 `devtools check-docs` 在当前树上先跑出 14 条违规（红），修完索引/来源后转绿；证明门禁「会抓」而不是空跑。
- **失败模式测试**（`check-docs`）：新增单测覆盖 R1（漏索引）、R2（断链）、R4（TECH-DEBT 指向不存在文件）各一例。
- **命令框协议**：`make check-command-input`（fmt/clippy -D warnings/test）；新增单测：旧自定义消息返回 `None`（不拦截）；`kf-core/tests/kfr3cross` 通过。
- **亮度**：`make check-engine`；`rg DdcCi` 0 命中；`brightness` 单测过。
- **工具链**：`rustup show active-toolchain`（根与 gpui 子目录）；`make check`；`config-ui-gpui`、`config-ui-reactor` gates。
- **卫生**：仓库根跑 `settings.exe` 后 `git status --short` 无 `?? logs/`。
- **端到端**（项目 B 后）：`make kf-engine command-input` 后按 AGENTS.md §2 重启计划任务，实测命令框显示/隐藏/结果列表/Everything 搜索/徽标/IME 都走管道；`logs\engine_error.log` 无新增错误。

## 12. 反思记录

- 第一轮发现：最初把「保留旧窗口 handler」当成低风险外科项；读 `wndproc.rs` 与 `control.rs` 后确认管道 ops 16 个已全覆盖、仓库零调用方 → 改为推翻（DR-TD-01）。撤回「保留更安全」的初判，依据：消费者为 0 且冻结契约可用「标退役」处理。
- 第二轮发现：曾想把 DDC/CI 通过 `ddc-hi` 直接恢复；核实其 2021-11 后停更、pre-1.0、health 39/100 → 改为不引入，降级如实记录；恢复路径留 TECH-DEBT。
- 复核：`docs/README.md` 漏收数为 `docs/*.md` 11 篇 + `docs/design/` 3 篇（脚本逐文件比对，非估算）；`check-docs` 规则只覆盖 `docs/` 与 `docs/design/`，避免误伤 `kf-core/*.md` 等就地文档（那类由索引 §4 列名，不在 R1 路径范围）。
- 未把 `GenerateAHK`、类名、gpui 传递依赖列入范围——避免「顺手改」扩大爆炸半径（非目标）。
