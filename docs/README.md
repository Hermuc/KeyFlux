# KeyFlux 文档索引

> **唯一入口**，按「你要干什么」组织，不按目录。`devtools check-docs`（`make check-docs`）校验本索引覆盖、链接有效、来源引用与历史标记。
> 状态标记：**权威** 随代码同步维护 ｜ **决策** 已落地、只读留档 ｜ **历史** 已退役，只读留档 ｜ **就地** 位置由构建/门禁固定，不可移动

---

## 1. 改代码前必读

| 文档 | 状态 | 一句话 |
|---|---|---|
| [CONTRACTS.md](./CONTRACTS.md) | **权威** | 行为契约：§0 总原则、约束 #1–#7、各模块接口与消息族；命令框现行协议 = 三条命名管道（§3.11.2，旧 0x401–0x40C 窗口消息族 2027-01-01 退役）。改动前先查它有没有被冻结 |
| [pitfalls.md](./pitfalls.md) | **权威** | 踩过的坑与反直觉行为（现行门禁/部署/robocopy、GDI 细节、竞态，以及已标注退役的 AHK 时代教训），改相关代码前扫一遍 |
| [AI-DEV-WORKFLOW.md](./AI-DEV-WORKFLOW.md) | **权威** | AI 开发工作流：分层验证、门禁命令、**禁止新增 `unsafe`**（本仓自有 crate 全 `forbid` 且 0 sites；平台调用经 winsafe / windows-window / win-win 与安全 crate；旧 kf-win-ffi 已移除；`make unsafe-audit` 基线全 0） |
| [LOGGING.md](./LOGGING.md) | **权威** | 日志系统（`kf-log`）：级别、轮转、文件、热路径约定与门禁 |
| [CHANGELOG.md](./CHANGELOG.md) | 流水 | 逐条变更记录。查「某天为什么改了这个」时用关键词搜，不要通读 |

## 2. 为什么这样设计（决策记录）

已落地，只读。用途：回答「当初为什么不那样做」。

| 文档 | 一句话 |
|---|---|
| [quickswitch-pluginization.md](./contracts-proposals/quickswitch-pluginization.md) | QuickSwitch 从内建模块改为可启停插件：P0–P7b 七期裁定与回退路径 |
| [plugin-action-decoupling.md](./contracts-proposals/plugin-action-decoupling.md) | 插件动作完全解耦（`provides.actions[]` + 动作 ID 字符串化） |
| [fuzzy-strategy.md](./contracts-proposals/fuzzy-strategy.md) | 缩写命令的编辑距离容错与候选提示 |
| [plan-rust-migration.md](./plan-rust-migration.md) | Go 后端 → Rust 的终版方案（2026-10-06 完成退役） |
| [prd-custom-match-types.md](./prd-custom-match-types.md) | 用户自定义匹配类型（文本特征 + 后缀分组），已落地 |

## 3. 模块与设计说明

| 文档 | 状态 | 一句话 |
|---|---|---|
| [PLUGIN-ARCHITECTURE.md](./PLUGIN-ARCHITECTURE.md) | 现行 | 插件架构（Rust 插件 + 进程宿主 + 协议边界） |
| [PLUGIN-PROTOCOL.md](./PLUGIN-PROTOCOL.md) | 现行 | 插件协议 v1（`kf-plugin-protocol`） |
| [PLUGIN-SECURITY.md](./PLUGIN-SECURITY.md) | 现行 | 插件安全模型（部分实现，逐项标注） |
| [PLUGIN-MIGRATION.md](./PLUGIN-MIGRATION.md) | 现行 | 从 Lua 迁移到 Rust：已迁移插件怎么写回 Rust（Lua 运行时已于 2026-12-12 移除） |
| [TRANSLATE-WINDOW.md](./TRANSLATE-WINDOW.md) | 现行 | 翻译结果窗口（`translatewin`）模块说明 |
| [design-text-feature-registry.md](./design-text-feature-registry.md) | 现行 | 内置文本特征注册表，「plain 排除集」为何这样派生 |
| [TRANSLATE-WINDOW-IMPROVEMENTS.md](./TRANSLATE-WINDOW-IMPROVEMENTS.md) | 历史 | 翻译窗口同类工具调研（Lua 侧实现已随运行时移除） |
| [RESEARCH-TRANSLATE-UI.md](./RESEARCH-TRANSLATE-UI.md) | 历史 | 划词翻译窗口样式调研（设计基线） |
| [PREVIEW-UX-COMPARISON.md](./PREVIEW-UX-COMPARISON.md) | 历史 | 预览窗体验优化：竞品对比与改进清单 |
| [PREVIEW-DEFECT-AND-FIX.md](./PREVIEW-DEFECT-AND-FIX.md) | 历史 | 命令框预览缺陷实测与修复方案（Lua 时代） |
| [DESIGN-PLUGIN-CAPABILITIES.md](./DESIGN-PLUGIN-CAPABILITIES.md) | 历史 | 插件能力扩展设计方案（Lua 运行时已移除） |
| [DESIGN-PREVIEW-NATIVE.md](./DESIGN-PREVIEW-NATIVE.md) | 历史 | 自建独立窗口预览方案（Lua 运行时已移除） |
| [design-ime-guard.md](./design-ime-guard.md) | 历史 | 命令框输入法守卫 v2 设计（现行见 `kf-core/src/imeguard.rs`） |
| [ACTION-LIBRARY-DESIGN.md](./ACTION-LIBRARY-DESIGN.md) | 历史 | 动作库设计草案（AHK 时代；现行实现位置见文末对照） |

## 4. `docs/design/` 设计记录（时间序）

| 文档 | 状态 | 一句话 |
|---|---|---|
| [2026-12-31-settings-surface-redesign.md](./design/2026-12-31-settings-surface-redesign.md) | 决策 | 设置面板表面与控件体系重设计（中性玻璃底 + 亮度台阶） |
| [2026-12-31-unsafe-zero.md](./design/2026-12-31-unsafe-zero.md) | 历史 | unsafe 归零第一阶段设计（已由 winsafe 全量迁移取代） |
| [2027-01-01-winsafe-migration.md](./design/2027-01-01-winsafe-migration.md) | 决策 | winsafe 全量迁移设计与 Phase 0 spike；含「明确功能差异/降级」清单 |
| [2027-01-01-tech-debt-cleanup.md](./design/2027-01-01-tech-debt-cleanup.md) | 决策 | 过时技术债清理方案（台账/文档索引/命令框协议/亮度/工具链） |
| [2027-01-01-file-search-backend.md](./design/2027-01-01-file-search-backend.md) | 决策 | 文件搜索改用本地索引：kf-index + usn-journal-rs MFT 枚举/USN，FileTable（name+parent）与协议清理、实施与实测 |
| [2027-01-01-retire-everything.md](./design/2027-01-01-retire-everything.md) | 决策 | 退役旧搜索标识：插件切到 file_search、清理配置/快捷方式/部署遗留 |

## 5. 各模块就地面文档

与代码同目录，改那个模块时顺手可见。**不要搬走**。

| 文档 | 覆盖内容 |
|---|---|
| [command-input/README.md](../command-input/README.md) | 命令框：构建、协议接线、渲染分层、部署注意 |
| [command-input/doc/reference/README.md](../command-input/doc/reference/README.md) | 参考实现收编说明（`QueryEditRef.txt` 只读移植源快照，禁改行号/行数） |
| [config-ui-reactor/README.md](../config-ui-reactor/README.md) | 设置共享后端/控制器：分层、生成器、构建与闸门 |
| [tools/parity/README.md](../tools/parity/README.md) | 生成端差分对账闸门：语料、基线、重录方法 |
| [tools/api-parity/README.md](../tools/api-parity/README.md) | API 逐位对账：23 条路由的基线口径 |

## 6. 随包分发（镜像）

`plugins/examples/` 与 `data/plugins/` 必须逐字节一致（`make check-plugins-mirror` 强制），
且会随安装包分发到用户机器。**两份都不是冗余**。

| 文档 | 说明 |
|---|---|
| [plugins/examples/file_search/README.md](../plugins/examples/file_search/README.md) | 文件搜索插件唯一开发文档（本地索引、查询语义、结果协议） |
| [plugins/examples/quick_switch/README.md](../plugins/examples/quick_switch/README.md) | QuickSwitch 插件说明 |
| `data/plugins/*/README.md` | 上述两份的镜像副本，内容完全相同 |

## 7. 站点资源

| 文档 | 说明 |
|---|---|
| [site-assets/config_doc.md](../site-assets/config_doc.md) | 配置说明页正文，被 `i18n.json` 与面板 guide 页读取；**运行时消费，不可移动** |

## 8. 面向使用者

| 文档 | 说明 |
|---|---|
| [readme.md](../readme.md) | 中文主页：功能、快捷键、安装 |
| [readme.en.md](../readme.en.md) | 英文版 |

## 9. 技术债与审计记录

| 文档 | 状态 | 一句话 |
|---|---|---|
| [TECH-DEBT.md](./TECH-DEBT.md) | **权威** | **技术债台账**：已知未解决的问题、影响、现状证据（含 winsafe 迁移降级 TD-02..TD-07）。改相关模块前先查这里有没有待办 |
| [GAP-AUDIT.md](./GAP-AUDIT.md) | 历史 | 全项目缺口审计（2026-11-28 AHK 时代快照；现行未解决项见 TECH-DEBT） |
| [PARITY-AUDIT-AHK-VS-RUST.md](./PARITY-AUDIT-AHK-VS-RUST.md) | 索引 | **审计编号索引**（T\*-\* / HK-\* / SA-\* / ESE-\* 共 118 条）。代码注释引用了其中 57 个编号，查含义看这里。原 221 KB 全量对照已于 2026-12-06 精简（AHK 已移除，长篇对照无实际用途） |

> 历史流水（逐文件对照表、三轮复刻核对全文）已于 2026-12-03 合并进 TECH-DEBT.md 后删除，
> 只保留仍未解决的项与已闭环项的证据。需要原文时用 `git log --diff-filter=D -- docs/` 找回。

---

## 为什么有些文档不在 `docs/`

「统一到一起」不是把文件挪进来，而是**入口统一**。下面这些位置由构建或门禁决定，移动会直接破坏产物：

| 文档 | 移动后会发生什么 |
|---|---|
| `config-ui-reactor/src/generator/template.rs` | 渲染 `templates/CommandInputSkin.tmpl` ⇒ `bin/CommandInputSkin.txt`，字节口径由 `make parity` 的 `skin` 基线守护（原 `keyflux.ahk` 生成路径已随 AHK 退场删除） |
| `plugins/examples/*/README.md` | 与 `data/plugins/*` 镜像比对；且随安装包分发到用户机器 |
| `site-assets/config_doc.md` | 被 `i18n.json` / `guide.rs` 按路径读取 |
| 各模块 `README.md` | 就近维护；多处代码注释以相对路径引用 |

需要搬迁时，先跑 `make check` 与 `make parity` 确认没有连锁反应。

---

## 已清理（2026-10-30）

| 内容 | 理由 |
|---|---|
| `doc/poc-archive/`（22 篇 + 3 个 PoC 源码） | 迁移 2026-10-06 完成退役；进度流水已被 CONTRACTS/CHANGELOG 覆盖 |
| `doc/与原版的差异.md` | 停更于 2026-09-10 |
| `docs/baseline/`（`BEHAVIOR_CHECKLIST.md` + `MyKeymap.ahk.snapshot`） | 前者是重构期人工核对清单，已完成使命；后者是 AHK 时代入口脚本快照，全仓零引用、构建与 parity 均不使用。目录已整体移除 |
| `command-input/doc/REWRITE.md` | 作者自标 v1 口径，描述已失真 |

恢复：`git revert 568dc0f`，或 `git checkout c44ddb1 -- doc/poc-archive/`。