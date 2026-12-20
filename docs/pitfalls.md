# KeyFlux 踩坑库（pitfalls）

> **为什么有这份文件**（多维度优化报告 #11）：本项目大量关键运维知识长期只活在
> 代码注释、提交信息与维护者个人记忆里（同一类事故在历史上**翻车多次**）。注释随文件
> 走、提交信息搜得到，但「不知道去哪找」本身就是门槛。本文件把**跨文件、可复现**的
> 事故模式集中到一处，让发现者不必先知道它在哪一节。
>
> **边界**：这里只写「症状 / 根因 / 现在由谁守」三段式，**不复制**门禁实现
> （单一真源见各节「防线」列出的文件）。契约权威在 [CONTRACTS.md](CONTRACTS.md)，
> 变更叙事在 [CHANGELOG.md](CHANGELOG.md)。
>
> **维护约定**：新踩的坑，当天补一条；修好的坑，把「防线」从「人工」升级为
> 「自动化门禁」（这正是本仓库的主线：把隐性知识变成 CI 能替人记住的检查）。

---

## A. 部署「双腿」

后端与面板是**同一份 cargo release 的两个独立产物**，由**不同步骤**落地 —— 历史上
每一次「部署其实没问题」的误判，都是某条腿悄悄变旧或两条腿被写错槽位。

| # | 症状 | 根因 | 防线（自动化） |
|---|---|---|---|
| A1 | 两侧 md5 全一致，却行为异常 | 一个 exe 被拷进了 `settings.exe` 与 `KeyFlux.Settings.exe` 两个槽（「四侧一致」反而是**危险信号**） | `make verify-deploy` → `devtools verify-deploy`（原 `tools/verify_deploy.ps1`）：各腿 `built == staged`，**且两腿彼此不等** |
| A2 | 本地产物无版本号，CI 产物有 | `buildClientReactor` 漏传 `-Version`（版本经 `KEYFLUX_VERSION` 注入 `settings.exe`/面板） | `Makefile` 的 `buildClientReactor` 显式带 `-Version $(version)` |
| A3 | 部署树后端悄悄停在旧构建 | 本地**没有**任何目标生产 `bin/settings.exe`，它只会变旧然后被 `sync-out` 推走 | `buildClientReactor` 末尾复制并打印 md5 |
| A4 | 部署树命令框 exe 被回退 | `sync-out` 的 `'*.exe'` 白名单会用仓库副本覆盖部署树那一份 | `sync-out` 的 `/XF KeyFlux-CommandInput.exe` |
| A5 | `make` 卡死（不是失败） | 目标 exe 被运行中的进程独占打开，robocopy **无限重试** | `Assert-KfEngineStopped`（`tools/lib/kf-tools.ps1`），`sync-out` 前置 |
| A6 | 陈旧产物被打包/上线 | 部署链某步失败却**没有停止**后续步骤（2026-10-01 连翻两次） | `tools/deploy_panel.ps1`：每步硬门禁 + probe-marker 守卫 |

---

## A2. 主循环阻塞（热键全失效）

引擎的按键循环是**单线程**：`invoke_action`（`kf-engine/src/main.rs`）与热键分发跑在
`main()` 的主循环里，没有 `thread::spawn` 包裹。任何一次同步阻塞的
子进程调用，都会让**所有热键停摆**，用户只能杀进程。

| # | 症状 | 根因 | 防线 |
|---|---|---|---|
| A2-1 | 结果多时反而报「查询失败/超时」 | 在 `try_wait` 返回 `Some` 之后才 `read_to_end`。Windows 管道缓冲约 64 KiB，子进程输出超过它就**阻塞在写上**，永远不退出 ⇒ 轮询永远 `None` ⇒ 误判超时 | `esearch::run_with_timeout`：spawn 后**立刻**起读线程消费管道，主线程只轮询退出状态。守护测试 `run_with_timeout_handles_large_output` |
| A2-2 | Everything 重建索引时引擎假死 | `query_es_sorted` 用 `cmd.output()`，无超时 | 同上，`ES_TIMEOUT` = 3s（正常实测 121~136ms，20 倍余量） |
| A2-3 | 亮度调节时短暂无响应 | `brightness::run_pwsh` 起 `pwsh` 跑 WMI，**无超时**。pwsh 启动本身 300ms+，WMI 更久 | ⚠️ 无超时（但**不在主循环**，见下方「已知未修」） |

**判据**：主循环里的任何子进程调用都必须有超时。契约见
[CONTRACTS.md](CONTRACTS.md) §「错误隔离 + 阻塞隔离」（回调 ≤50ms，长任务走子进程）。

### 已知未修

- `kf-engine/src/brightness.rs` 的 `run_pwsh`（`wmi_set` / `detect`）无超时。

  🔴 **2026-12-02 复核修正**：这里原写「调用链：`subcommands.rs:60` → 动作执行 → 主循环」，
  **这是错的**。实际调用路径：

  | 入口 | 是否主循环 | 阻塞影响 |
  |---|---|---|
  | `--brightness` 子命令（`subcommands.rs:9`） | ❌ 独立进程 | 只卡自己，进程退出即结束 |
  | `--brightness-panel-test`（`kf-engine/src/main.rs` 调试参数） | ❌ 仅调试参数，生产不调用 | 同上 |
  | `brightnesspanel` 窗口回调 | ❌ 生产路径不创建该窗口 | 不适用 |

  也就是说：**`run_pwsh` 无超时不会让主循环停摆**。
  真实影响是「`--brightness` 命令可能长时间不返回」，而不是热键全失效。

  仍建议补超时（命令行工具卡住也是缺陷），但优先级低于 A2-1 / A2-2。

- `kf.paths.read_text` 读 8 MiB 的耗时：**实测 2.3–9.2 ms**（热缓存，5 次）。
  （此处原写 44.57ms，2026-12-02 复测无法复现，已更正。）
  若 AppData 被重定向到网络盘可能达数秒。需要异步化（接口变更），本轮未做。

---

## B. 「假绿」判读

本地全绿、CI 红（或反之），且原因与代码无关 —— 全部是**证据链**问题，不是实现问题。

| # | 症状 | 根因 | 防线 |
|---|---|---|---|
| B1 | 在**旧生成器**上 check 通过、发布包带**旧面板** | 二进制没重建；文件「在」所以没人报警 | `make check-freshness` → `devtools check-freshness`（原 `tools/check-freshness.ps1`）：`mtime > HEAD` |
| B2 | 报「body N bytes != baseline M bytes」，按差值排障却对不上 | 打印的是 **base64 字符串长度**，不是字节数（base64 ≈ 4/3 源长） | `tools/api-parity/run_api_parity.ps1`：解码回**真实字节数** + 首个差异偏移 |
| B3 | `GET /api/plugins` 少数内置插件报 MISMATCH | 沙箱缺 `data/plugins`（staging 步骤漏了） | `analyzers.yml` / `release.yml` 的 staging 步骤 |
| B4 | `GET /config` 的 `keyfluxVersion` 与基线不同字节 | settings.exe 未带 `KEYFLUX_VERSION` 构建（`option_env!` 注入） | `api-parity` 的构建口径注释 + `cargo-gates.ps1 -Version` |
| B5 | 二进制被「调包」，旧构建当成新构建 | 构建产物没有溯源标记 | 构建目标打印 md5；`check-freshness` 的 mtime 门禁 |

---

## C. robocopy 陷阱

| # | 症状 | 根因 | 防线 |
|---|---|---|---|
| C1 | 明明有失败却报成功 / 反之 | robocopy **退出码 0–7 都是成功**（位标志），`>=8` 才是失败 | PowerShell 用 `Test-KfRobocopyOk`；sh 内联 `[ $$? -le 7 ]` |
| C2 | `make` 挂死不返回 | 见 A5（锁定文件无限重试） | `Assert-KfEngineStopped` |

---

## D. 构建 / 工具链 / shell

| # | 症状 | 根因 | 防线 |
|---|---|---|---|
| D1 | make 报与真实原因无关的语法错误（如引号不配对） | 本机 make 是 Windows 原生版，把 recipe 经 **ANSI 代码页**转给 sh；UTF-8 中文被错位解码 | recipe **只写 ASCII**（中文只放注释） |
| D2 | `make sync-out`（或 `make deploy-panel` 等含 `MSYS_NO_PATHCONV=1` 前缀的目标）报「`MSYS_NO_PATHCONV` 不是内部或外部命令」 | Windows 用 `cmd` 执行配方，不认 POSIX 的 `VAR=1 cmd` 前缀（历史示例 `make check-hooks` 已随 AHK 退场删除） | 用 Bash 直跑同款命令（CI 的 sh 不受影响） |
| D3 | pwsh 收到被截断/展开的载荷 | `/bin/sh` 先展开了双引号里的 `$` | 用**单引号**包裹 pwsh 载荷，`$$` 折半后原样送入 |
| D4 | `echo "-> $(OUT_DIR)"` 报 `Is a directory` | 裸写的 `->` 被 sh 当成**重定向** | echo 串加引号 |
| D5 | 某个 `make` 目标静默停摆数天 | 说明行漏了行首 `#`，被 make 当成前置依赖 | `analyzers.yml` 的 `make-parse` job（`make -n check` 只解析） |
| D6 | `pwsh -File` 报奇怪的解析错 | `pwsh -File` 与 Windows PowerShell 5.1 会误解析**非 BOM** UTF-8 | 工具脚本 **ASCII-only** |
| D7 | CI 里 `data/plugins` 落空（`19/23` 假红） | `Copy-Item` 把结尾的 `/.` 解析为「空拷贝」 | CI 用 `bash` 的 `cp -r src/. dst` |
| D8 | 同一源码重编两次 md5 不同，被误判为「部署不一致」 | reactor 两个 bin **非逐字节可复现** | 只在「副本 vs 源」用 md5/sha256（`verify-deploy`），**不**拿「重编相等」当证据 |
| D9 | 本机 `make` 「假绿」：守卫形同虚设 | PATH 上无 `sh` 时 GNU make 退回 **cmd** 执行配方，而配方是 POSIX sh 风格（`test` / `rm` / `cp` / `||` / `; exit 1`）—— `test` 报「不是内部命令」后 `; exit 1` 在 cmd 里不成立，守卫仍 `exit 0`（2026-10-08 实测 `make check-deploy-tree`） | `Makefile` 顶部**解析期** sh 守卫：`$(shell printf ok)` ≠ `ok` 即 `$(error)`（缺 sh 直接失败，而不是等配方走样） |

---

## E. 契约 / 生成端

| # | 症状 | 根因 | 防线 |
|---|---|---|---|
| E1 | `/Validate` 报 `#Include ../data/plugins/... cannot be opened`（历史·已退役） | 生成产物落点不在部署树 `bin/`（相对 `../data/plugins` 只在那里成立） | AHK 引擎与 `/Validate` 已随 2026-12-01 AHK 退场删除；现行等价前置 = `make check-deploy-tree`（先断言部署树 `data/config.json` 存在） |
| E2 | oracle 对账缺模块 / 误报（历史·已退役） | 原 `tools/oracle.ps1`（已随 AHK 退场删除）曾手抄一份 14 行 include 列表，已与模板漂移（漏 4 个命令框模块） | 现行由 `kf-core/src/abbrreconcile.rs` 的 `abbr_reconcile`（已挂入 `make check`）走与引擎同一代码路径对账缩写注册表；原 `Get-KfIncludeList` 随 oracle 一并删除 |
| E3 | 部署时用旧插件覆盖生产树 | `plugins/examples` 与 `data/plugins` 两棵官方插件树静默分叉 | `make check-plugins-mirror`；`make sync-plugin-mirror` 单向同步 |
| E4 | 改一处、另一处仍旧行为 | 同一命令/常量抄多份，必然漂移（gate 复制 N 份尤其危险） | 单一真源：`kf-tools.ps1` / `cargo-gates.ps1` / `CONTRACTS.md` |
| E5 | 文档与实现「各说各话」 | `CONTRACTS.md` §4 长期是**设计期草稿**（`runtime` / `entry` 字符串 / `provides{}` / `settings` map），与实现不符 | 2026-10-02 订正为**实现真源**；§4 顶部有横幅 |
| E6 | 面板连不上后端 | `KEYFLUX_PORT=<n>` 必须是 stdout **第一行**且**无任何装饰输出** | `server::run_headless` + `services::backend::parse_port_line` 同源解析 |
| E7 | 命令框八角 keycap 又冒出来 | 上游命令框的 keycap 数据 patch 被 `sync-out` 的 `'*.exe'` 覆盖冲掉 | 现为自研命令框（不含该白名单）；`patch-commandinput` 目标与工具已于 2026-12-20 退役，历史背景见契约 §3.11 |

---

## F. 闸门覆盖 / 口径缺口（2026-10-09）

| # | 症状 | 根因 | 防线 |
|---|---|---|---|
| F1 | ~5800 行的 `command-input`（装着全部 Win32 `unsafe`）从未过 fmt/clippy，却产出正式发布的 `bin/KeyFlux-CommandInput.exe` | `cargo-gates.ps1` 硬编码 `config-ui-reactor`，CI 只调它一次 | `cargo-gates.ps1 -Project <dir>` 参数化；新增 `make check-command-input`（并入 `check` 前置、`command-input` 构建前置）；`make analyzers` 与 CI `reactor-gates` 都跑**两个** crate；`Cargo.toml` 加 `[lints.clippy] all + too_many_lines`（与 config-ui-reactor 同口径，不设 `unsafe_code`）——顺带把 `wndproc`/`draw` 拆到 <100 行、全库 66 处 unsafe 补 `// SAFETY:` |
| F2 | 守卫"声称"覆盖 `bin/*.ahk` 与 `plugins/`，实际只扫 `bin/lib`（历史·已退役） | 原 AHK 风格护栏（`devtools lint-ahk-style`）的扫描根只指向 `bin/lib`，与 `.gitattributes` 的四类 `eol=lf` 声明不一致 | 该护栏与 `bin/lib` 已随 2026-12-01 AHK 退场删除；教训保留：扩展闸门时核对扫描范围与声明逐一对应。现行文本侧双端一致性防线 = `make check-texttypes`（`devtools texttype-conformance`） |
| F3 | 基线 `spelling_drift_hits: 7` 与实际 `0` 漂移（历史·已退役） | 压债后未重录基线 | 原 `--write-baseline` 随 `lint-ahk-style` 删除；教训保留：压债后必须重录基线，否则回退无法变红 |
| F4 | 换机器 / 换 clone 位置后 `OUT_DIR` 失效 | 历史：曾硬编码绝对路径，一度改为相对 `../KeyFlux-compiled` | 现行 `OUT_DIR ?= D:/PortableApps/KeyFlux-compiled`（仓库迁到 `D:\Repos\KeyFlux-source` 后相对默认会指向不存在的 `D:\Repos\KeyFlux-compiled`，故保留绝对默认值；换机器用 `make OUT_DIR=<路径>` 覆盖） |
| F5 | 注释称"固定 channel 保证 CI 一致"，值却是 `stable`（历史） | 注释与取值矛盾 | 已按实情订正；现行根 `rust-toolchain.toml` 锁定 `channel = "1.98.1"`，`config-ui-gpui` 单独用 `1.100.1`（见其 `rust-toolchain.toml`） |
| F6 | `make upload` 发不出去 | `createRelease` POST 到 `xianyukang/KeyFlux`，而 remote 是 `Hermuc/KeyFlux` | 仓库名改为 `Hermuc/KeyFlux` |
| F7 | 新功能图省事直接写 `unsafe {}` / `unsafe fn`，或加 `#[allow(unsafe_code)]` / 调高基线来「过门」 | 平台调用没走 `kf-win` 安全封装；unsafe 面扩大后 UB 与句柄生命周期失守 | `make analyzers` → `tools/unsafe-audit.ps1`（自有 crate `src/` + `examples/` 的 blocks+fn+impl+extern 只降不升，基线 `tools/unsafe-baseline.json` 19 sites = 唯一白名单 `vendor/kf-win-ffi` 19（blocks 18 + fn 1）+ 其余 12 个 crate 全 0）；所有自有 crate（含 `kf-win` 安全封装层）均 `[lints.rust] unsafe_code = "forbid"` 且 0 sites；规则 = 后续开发禁止新增 unsafe，Win32 一律走 `kf-win` 安全封装，FFI 原语新增只允许经用户批准落在 `vendor/kf-win-ffi`（写 `// SAFETY:`，基线只降不升） |

---

## 速查：门禁 → 坑位

| 门禁 | 主要守护 |
|---|---|
| `make verify-deploy` | A1、A3 |
| `make check-freshness`（`make check` 前置） | B1、B5 |
| `make check-deps`（`deps-watch.yml` 每周） | 依赖漏洞 / 许可 / 来源（#8） |
| `make api-parity` | B2、B4、E6 |
| `make check-plugins-mirror` | E3 |
| `make -n check`（CI `make-parse`） | D5 |
| `make check-texttypes`（`check` 前置；`devtools texttype-conformance`） | 面板 `TEXT_TYPES` ⇄ `kf-core/src/textmatch.rs::SPECS` ⇄ `testdata/text_types.json` 双端一致（F2 所在文本侧现行防线） |
| `make parity`（`tools/parity/run_parity.ps1`，基线冻结自 Go 后端） | 生成端逐字节基线（`bin/settings.exe` 复现 `tools/parity/reference`） |
| `make check-command-input`（`check` 前置；`make analyzers` 双工程） | F1 |
| ~~`make check-hooks` / `check-fuzzy` / `make lint-ahk-style`~~ | 已随 2026-12-01 AHK 退场删除（历史，见 F2、F3） |
| `tools/deploy_panel.ps1` 内建门禁 | A5、A6 |
| `tools/lib/kf-tools.ps1` | C1、E4（单一真源本身） |
| `make unsafe-audit`（`make analyzers` 已含） | F7（唯一白名单 `vendor/kf-win-ffi` 19 sites；其余 crate + examples 全 0） |