# 2027-01-01 彻底退役 Everything

> 决策记录，状态：**已批准（实施中）**。依据：2027-01-01 源码与部署树勘察、本仓 `git log`/`git grep` 结果；
> 相关前序设计见 [2027-01-01-file-search-backend.md](./2027-01-01-file-search-backend.md)。

## 0. 结论

Everything 作为产品标识从 KeyFlux 彻底移除：插件目录/`id`/入口/设置键全部切到 `file_search` / `FileSearchMain`，清掉现行代码、配置、资产、在线文档与 parity 友好夹具中的 Everything 字样与 Everything 快捷方式；本机部署树的旧插件目录（含遗留 `es.exe`）与旧设置键迁移/清理；历史档案（CHANGELOG、旧设计、旧审计）仅作历史保留，不参与现行文档与回归门禁。

## 1. 范围

**做**
- 插件目录两棵树 `everything_search/` → `file_search/`（镜像一致）；`plugin.json` 的 `id`/`entry.func`；`README.md` 重写。
- 引擎 `kf-engine`：内置入口分发 `FileSearchMain` / `file_search_main`；触发键读取键 `file_search:triggerKey`；测试与注释改中性。
- `kf-core`：清单夹具、真实插件测试、`pluginmgr`/`pluginconfig`/`esession`/`resultpayload` 注释示例改中性。
- `command-input`：`highlight.rs`/`config.rs`/`skin.rs`/README 与参考说明中的 Everything 措辞；只读参考快照 `EverythingQueryEdit.txt` → `QueryEditRef.txt`（内容与行号不动）。
- `config-ui-reactor`：目录扫描断言、模型夹具、API 测试键、样例文案、注释示例；`tests/fixtures/config_save.json` 重生成。
- 工具/门禁：`devtools/src/sync_plugins.rs` 合法 id 测试；`tools/api-parity`（路径、manifest、参考 JSON、脚本、README）；`tools/parity` 语料删 Everything 快捷方式并重生成参考 plan；`Makefile` 历史注释改中性。
- 默认配置：`data/config.json` 的 `*q → shortcuts\Everything.lnk` 与 parity 语料同项一并删除。
- 文档：现行文档（`readme.md`、`docs/PLUGIN-ARCHITECTURE.md`、`docs/PLUGIN-MIGRATION.md`、`docs/CONTRACTS.md` 现行条款、`docs/README.md`、`docs/pitfalls.md`、`docs/design-ime-guard.md` 等）清理或改中性；删除 `kf-core/REFACTOR-STATUS.md`（过时状态报告）。
- 部署数据：迁移 `D:\PortableApps\KeyFlux-compiled\data\plugin-settings.json` 旧键（`everything_search:*` → `file_search:triggerKey`，删 `everythingPath`）；删除部署树旧 `data/plugins/everything_search/`（含 `es.exe`、`lua/`）与部署 config 中的 Everything 快捷方式。

**不做**
- 不改 `kf-index`、`FileIndex`、`esearch*`/`esession` 缩写（不含品牌词）。
- 不改结果协议 KFR3、触发键默认空格、插件停用机制。
- 不保留旧 id 的运行时兼容/自动迁移（用户拍板：硬切；本机当前 triggerKey 为默认空格，无损）。旧 `everything_search` 数据在部署时一次性清理。
- 历史文档不删改：`docs/CHANGELOG.md`、`docs/design/2027-01-01-file-search-backend.md`、`docs/design/2027-01-01-winsafe-migration.md`、`docs/design/2027-01-01-tech-debt-cleanup.md`、`docs/contracts-proposals/**`、旧审计/历史设计文档中的 Everything 上游引用；`docs/design/` 是历史出处唯一保留地。

## 2. 决策（ADR-lite 与选择）

| 编号 | 决策 | 备选与理由 | 状态 |
|---|---|---|---|
| D1 | 插件 `id` 改 `file_search`，入口函数改 `FileSearchMain`，目录同名 | reject 保留 `everything_search`（不彻底）；reject 取消插件改纯内置（破坏停用/设置面板契约） | 已定 |
| D2 | 旧设置/禁用列表硬切，不做运行时迁移 | 拒掉自动迁移代码（仓库里不再出现旧名）；本机 triggerKey 即默认空格，无损失；对外分发时再谈 | 用户选 b |
| D3 | 参考快照 `EverythingQueryEdit.txt` 改名 `QueryEditRef.txt`，内容与行号不动 | 保住 `skin.rs` 7 处行号引用；删除会让参考出处悬空 | 用户选改名 |
| D4 | 现行代码注释里的 AHK 溯源引用改中性（"旧 AHK 搜索会话实现" 等） | 历史出处只留 `docs/design/`；历史文件名不进现行代码 | 用户选 5 |
| D5 | 默认配置与 parity 语料里的 Everything 快捷方式一并删除 | 功能已被本地搜索替代；用户选 2 | 已定 |
| D6 | 删除 `kf-core/REFACTOR-STATUS.md`（`dialoginspector.rs` 引用改指对应文档） | 过时状态报告已由 `docs/design/` 与 `docs/TECH-DEBT.md` 取代 | 用户选删除 |

## 3. 实施清单（映射与落点）

| 位置 | 改动 |
|---|---|
| `plugins/examples/everything_search/`、`data/plugins/everything_search/` | 目录改 `file_search/`；`plugin.json`：`id=file_search`、`entry.func=FileSearchMain`、描述去 Everything；README 重写为 `file_search` 版 |
| `kf-engine/src/pluginhost.rs` | `"FileSearchMain" => file_search_main(...)`、函数改名、`ensure_esearch_channel` 读 `file_search:triggerKey`、`has_builtin` 放行 `id == "file_search"`、单测同步 |
| `kf-engine/src/main.rs`、`esearchcmd.rs`、`abbrbox.rs` | 注释去 Everything / AHK 文件名，改中性；测试名 `clear_candidates_resets_everything` → `clear_candidates_resets_state` |
| `kf-core/src/{pluginload,pluginmgr,pluginconfig,esession,resultpayload}.rs` | 夹具 id/func 改 `file_search`/`FileSearchMain`；示例 `es.exe`/键名改中性；源码溯源注释改中性 |
| `kf-core/tests/real_plugins.rs` | 用例名/断言同步 `file_search`；搜索权限扫描自动覆盖 |
| `command-input/src/{search/highlight.rs,config.rs,skin.rs}`、`command-input/README.md`、`command-input/doc/reference/README.md` | 去 Everything 措辞；快照更名 `QueryEditRef.txt` |
| `config-ui-reactor/src/{generator/plugins.rs,models/plugins.rs,services/api.rs,services/behaviors_edit.rs,services/selected_action.rs,app/handlers/ps.rs,services/plugins.rs}` | 断言/夹具/样例文案/注释示例更新为 `file_search`/`FileSearchMain` 或中性；`config_save.json` 重生成 |
| `devtools/src/sync_plugins.rs`、`tools/api-parity/*`、`tools/parity/corpus/*`、`tools/parity/reference/*.json` | 合法 id 列表；api-parity 路径/参考 JSON/脚本/README 改 `file_search`；语料删 Everything 快捷方式，re-capture 参考 plan |
| `data/config.json` | 删 `*q` Everything 快捷方式；`options.plugins.disabled` 若含旧 id 则删除/映射（当前为空） |
| `Makefile` | 历史注释里旧 id 改中性描述 |
| 现行文档 | 逐文件改中性；`docs/README.md` 登记本文与 `file_search` README 路径；`docs/CONTRACTS.md` 现行条款同步（历史章节保留历史标注） |
| 部署树（非仓库，部署时执行） | `data/plugin-settings.json` 旧键迁移；删 `data/plugins/everything_search/`（背景校验用后走 D 盘删除流程）；`data/config.json` 删 Everything 快捷方式；重建部署后 `data/plugins/` 只有 `file_search` |

## 4. 回滚

单 commit revert；部署树改动前冷备份 `D:\Temp\backup-<date>`（`data/plugins/everything_search/`、`data/plugin-settings.json`、`data/config.json`）；旧插件目录恢复后旧引擎可读取。

## 5. 验证计划

- 现行源码/配置/文档 `rg -i 'everything|es\.exe'` 只允许命中白名单：`docs/CHANGELOG.md`、`docs/design/**`、`docs/contracts-proposals/**`、`docs` 内标注历史的文档、`command-input/doc/reference/QueryEditRef.txt`、`plugin/config` 夹具里明确的历史 corpus 注释。
- `make check-plugins-mirror`、`make check-docs`、`make check-texttypes`、`make check-freshness`。
- `cargo-gates`：`kf-core`、`kf-engine`、`command-input`、`config-ui-reactor`、`devtools`、`kf-core/tests/kfr3cross`；`kf-index` 不受影响。
- `make parity`、`make api-parity`（更新参考后需 PASS；`bin/settings.exe` 用 `KEYFLUX_VERSION` 构建）。
- 部署后：`KeyFlux-compiled/data/plugins` 仅 `file_search` 无 `everything_search`；`plugin-settings.json` 只有 `file_search:triggerKey`；无 `es.exe`；设置面板插件页显示「文件搜索」且 `triggerKey` 可读写；CapsLock → 空格 → 输入检索词命中所测文件且打开正常。
- 未核实项：`parity` re-capture 需要 `bin/settings.exe` 与 `make parity` 环境；若本机无法 re-capture 则保留语料内注释说明并单列风险。
