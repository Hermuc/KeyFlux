# 死代码清理报告（2026-11-29）

> 任务：清理 Rust 重构后遗留的死代码与过时残留，程序行为保持不变，全程构建与测试通过。
> 方法：`--force-warn dead_code` 压过所有 `allow` 后由编译器枚举（这是 2026-10-01 那次清理
> 验证过的唯一可靠手段，见 `config-ui-reactor/src/lib.rs:40-45` 的记录）。

## 基线（改动前，HEAD f3334d2）

| crate | build | test | clippy |
|---|---|---|---|
| kf-core | 0 warnings | 825 + 28 = 853 | 0 |
| kf-engine | 0 warnings | 138 | 0 |
| config-ui-reactor | 0 warnings | 361 + 9 = 370 | 0 |
| command-input | 0 warnings | 115 + 1 + 1 = 117（1 ignored） | 0 |
| devtools | 0 warnings | 35 | 0 |

## 删除清单

| 文件:行号 | 项名 | 判定 | 证据 | 处置 |
|---|---|---|---|---|
| `kf-engine/src/dialoginspector.rs:22-24` | `#![allow(dead_code)]`（模块级） | 冗余 | 移除后 `cargo check` 0 警告；11 个 pub 项全部有调用方（最少 `all_dialog_windows` 1 处） | 删除 |
| `kf-engine/src/regkey.rs:223-230` | `pub fn error_name` | **真死代码** | `Select-String -Pattern "\berror_name\b"` 全仓命中 1 处 = 定义本身；含测试在内零调用 | 删除（含其 `#[allow(dead_code)]`） |
| `kf-engine/src/regkey.rs:16` | `use ...WIN32_ERROR` | 直接引用 | 删除 `error_name` 后 `cargo build` 报 `unused import: WIN32_ERROR` | 删除该导入项 |
| `kf-engine/src/quickswitchpoll.rs:28` | `#![allow(dead_code)]`（模块级） | 冗余 | 该项唯一掩盖的是 `interval_ms`；处理后 0 警告 | 删除 |
| `kf-engine/src/quickswitchpoll.rs:66` | `PollScheduler::interval_ms` | 测试专用 | 生产代码零调用；唯一调用点是测试 `interval_has_a_floor`（行 338-343） | 加 `#[cfg(test)]` |
| `kf-engine/src/quickswitchui.rs:22` | `#![allow(dead_code)]`（模块级） | 冗余 | 该项掩盖了 3 项；处理后 0 警告 | 删除 |
| `kf-engine/src/quickswitchui.rs:236` | `row_rect` | 测试专用 | 生产零调用；`quickswitchoverlay.rs:6` 只是文档注释提到名字，`quickswitchui.rs:736` 是测试调用 | 加 `#[cfg(test)]` |
| `kf-engine/src/quickswitchui.rs:308` | `PollState::overlay_visible()` | 测试专用 getter | 生产代码直接读写 `self.overlay_visible` 字段（行 322/323/339…），不走访问器；仅测试 626/627/629/646/769/791/793/795 调用 | 加 `#[cfg(test)]` |
| `kf-engine/src/quickswitchui.rs:357` | `PollState::mark_overlay_hidden()` | 测试专用 | 生产零调用；仅测试 778/792 调用 | 加 `#[cfg(test)]` |

## 必须保留（不是死代码）

| 文件:行号 | 项名 | 保留理由 | 后续确认方式 |
|---|---|---|---|
| `kf-engine/src/pluginhost.rs:217-218` | `ChannelInfo.everything_exe` | 未实现功能的预留：注释已写明「自动拉起 Everything 还没实现（`-startup` 静默启动 + 轮询探活）」。字段有赋值（`pluginhost.rs:195`）但无读取点 | 实现自动拉起后自然会读它；届时删 `#[allow(dead_code)]` |
| `config-ui-reactor/src/services/backend.rs:206-207` | `BackendSession.job` | **RAII 守卫**：Job Object 在 `Drop` 里回收子进程树，字段必须存活到析构。已有 `#[expect(dead_code, reason = "RAII 守卫：只在 Drop 中生效，没有读取点")]` | 不需确认；`expect` 会在真被读取时报 `unfulfilled_lint_expectations` |
| `config-ui-reactor/vendor/**` | `#[cfg_attr(not(feature = "test"), allow(dead_code))]` 等 | 第三方 fork（`windows-reactor`），不属本仓维护范围 | 随上游升级处理 |

## 未决与风险

### U1 配置里两条指向已删文件的路径（不改）

`D:\PortableApps\KeyFlux-compiled\data\config.json` 中：

| JSON 位置 | 值 | 现状 |
|---|---|---|
| 行 2174-2175 | `"target": "bin\\AutoHotkey64.exe", "args": "bin\\AlignComment.ahk"` | `AlignComment.ahk` 已删（提交 336ab79） |
| 行 2185-2186 | `"target": "bin\\AutoHotkey64.exe", "args": "bin\\CollectText.ahk"` | `CollectText.ahk` 已删（同上） |

**为什么不改**：AGENTS.md 红线 12「不覆盖真源（生产树 `data\config.json`）」。
且 `actionplan` 在读取文件**之前**就把这两条识别为 `BuiltinCode`（实测 `exec-test` 输出
`plan = BuiltinCode { code: AlignComment }` / `CollectText`），路径指向哪里都不影响行为。

**风险**：如果 `actionplan` 的识别逻辑将来被改坏，这两条会退化成「启动不存在的 AHK 脚本」
—— 表现为按键无反应，而不是启动失败（因为文件缺失是运行时才发现）。

**要判定需什么**：确认「配置可否由本仓脚本改写」的边界。若允许，可用 `settings.exe` 的
配置读写接口把这两条的 `args` 清空或改指内建动作名。

### U2 `semicolon` scope 未实现

`kf-engine/src/main.rs:840` 的 `ABBR_SCOPE = "capslock"` 是硬编码单 scope。
`DumpPlan` 的 `abbr.semicolon` 存在但当前 0 条（`Abbreviation` 模式 `enable=false`）。

**不是死代码**，是有记录的未实现功能，扩展路径写在 `main.rs:830-839` 的注释里。
用户一旦启用分号缩写，Rust 侧不会注册 —— 这是真缺口，但超出「清理」范围。

### U4 `cargo fmt --check` 全仓不通过（既有问题，非本次引入）

`cargo fmt --manifest-path kf-engine/Cargo.toml -- --check` 退出码 1，涉及
`collecttext.rs`（8 处）、`main.rs`（8 处）、`pluginhost.rs`（6 处）、
`quickswitchoverlay.rs`（9 处）等。这些差异在本次改动前就存在。

**为什么不修**：Makefile 不跑 `cargo fmt`，它不是门禁；且用户约束「不做顺手
重构与格式化」。本次改动的 4 个文件已确认 fmt 干净。

**要判定需什么**：确认团队是否要把 fmt 纳入门禁。若要，应先单开一次全仓
`cargo fmt` 提交（会把 `git blame` 冲掉），与本类清理分开。

### U3 生成器仍保留 `render_keyflux_ahk`（约 900 行）

AHK 引擎退场后它产出的 `KeyFlux.ahk` 已无运行时消费者，看起来是死代码。
但它生成 `tools/parity/reference/` 的 12 份逐字节基线，而 Makefile 的 `parity` 目标
写明那是「Go vs Rust 的等价性闸门、迁移的切换许可证」。删了就无法再验证
「Rust 生成的 AHK 与 Go 一致」。详见 `GAP-AUDIT.md` 第六节。

## 结果对照

| crate | test 基线 | test 现在 | clippy 基线 | clippy 现在 | 增/删行 |
|---|---|---|---|---|---|
| kf-core | 853 | 853 | 0 | 0 | 0 / 0 |
| kf-engine | 138 | 138 | 0 | 0 | +24 / -18 |
| config-ui-reactor | 370 | 370 | 0 | 0 | 0 / 0 |
| command-input | 117（1 ignored） | 117（1 ignored） | 0 | 0 | 0 / 0 |
| devtools | 35 | 35 | 0 | 0 | 0 / 0 |

**净增 +6 行**：删除的 3 个 `allow` 与 `error_name` 共 -18 行，新增的 `#[cfg(test)]`
标注与其说明注释共 +24 行。行数增加是有意的 —— `allow` 换成 `cfg(test)` 让「这个函数
只给测试用」变成编译期事实，而不是一条可以被忽略的豁免。

## 行为验证

| 项 | 结果 |
|---|---|
| `--exec-test Abbreviation:dq` | `plan = BuiltinCode { code: AlignComment }` |
| `--exec-test Abbreviation:fz` | `plan = BuiltinCode { code: CollectText }` |
| 引擎启动 | 16 个模式 / 1347 叶子字段 / 缩写 42 条 / 插件 2 个 0 失败 |
| `engine_error.log` | 无新增（仍是 2026-11-28 15:38:50） |
| 部署 md5 | `913C7C8128D1A21C277C43B07463DACA` 两树一致 |
| fmt（本次改的 4 个文件） | 干净（全仓 fmt 本就未通过，非门禁，见 U4） |
