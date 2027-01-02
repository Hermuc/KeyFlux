# 无效组件清理与工作目录链路接通设计

日期：2027-01-02
状态：已批准执行（用户「按推荐执行……要足够优雅」）
上游文档：`2027-01-02-inert-controls-fixes.md`（上一轮交互 bug 修复）

## 1. 意图与判据

- **目标**：移除经源码核实「零运行时/生成端消费」的组件；把选中动作条目工作目录与行为包默认工作目录接通到生产 Rust 引擎；不破坏任何存量有效功能与 parity/API 基线。
- **反目标**：删错有效组件；为接线改变 `open_bilibili` 的 PiliPlus 优先策略；顺手重写生成器行为包白名单；改生产树 `data/config.json`。
- **硬约束**：`kf-core` 不依赖 `config-ui-reactor`、不碰行为包文件系统 IO；`config-ui-reactor` 不依赖 `kf-core`（其 `Cargo.toml` 无此依赖）；`i18n.rs` 文案表键数与 `key_count_matches_contract` 断言一致。

## 2. 勘察修订（实测证据推翻上游候选清单中的 3 项删除与 1 项修复）

上游清单依据的是并行 scout 摘要；本轮逐条回源码核实，撤回以下判断（`path:line` 为实测位置）：

| 上游建议 | 实测证据 | 结论 |
|---|---|---|
| 删鼠标 7 参数中的 6 个数值项（`delay1/delay2/fastSingle/fastRepeat/slowSingle/slowRepeat`） | `kf-core/src/config/legacy.rs:396-423` 的 `speed()` 读取全部 6 项，产出 `single_px/repeat_px/delay1_s/delay2_s` → `kf-core/src/mouse.rs:137-139` 转毫秒驱动移动计时 | **保留 6 项**；仅 `keep_mouse_mode` 在 `kf-core`/`kf-engine` 除 serde 字段定义外零引用，删其 UI |
| 删动作编辑器「窗口分组」下拉（`SelectWindowGroup`） | `config-ui-reactor/src/app/state.rs:262-280` 的 `current_action/current_action_mut` 用 `self.window_group_id` 调 `find_action/ensure_action(keymap, hotkey, group)` 定位或创建对应窗口分组下的 `Action` 条目 | **保留**：它是切换当前热键「窗口分组作用域」的有效入口，删掉会导致无法编辑分组专属热键 |
| 删翻译插件 `targetLang` 设置行 | `kf-engine/src/translateplugin.rs:79-86` 的 `target_lang()` 读取 `setting("targetLang")` 并改写 AI system prompt（AI 服务生效，非 AI 服务忽略） | **保留**；`plugin.json` 与 `data/plugins` 镜像均不动 |
| 修行为库「描述」保存写回（`#4a`） | `config-ui-reactor/src/app/handlers/bh.rs:23` 已处理 `BhDescription` → `draft.description`；`services/behaviors_edit.rs:116` `to_pack()` 已写回 `description`；`2595` 提示已是「修改已暂存，点击左下角『保存配置』提交」 | **无需改代码**：链路本来完好，上游属误报 |

## 3. 最终范围

### 3.1 移除 4 处确认零消费的 UI 组件（配置/包字段保留兼容，不碰 schema 与 API 基线）

1. **鼠标卡 `keepMouseMode`（711「点击鼠标后不退出鼠标模式」）**
   - 删 `config-ui-gpui/src/pages/settings.rs` 的 711 行与 `OptEdit::MouseKeepMode`（`messages.rs` 枚举、`state.rs` 分组匹配与赋值臂三处）。
   - 删 i18n 键 `711`；`options.mouse.keepMouseMode` serde 字段保留静默兼容。
2. **匹配类型弹窗「英文名称」输入框**
   - 面板固定中文（`services/i18n.rs` 模块契约「不提供切换语言入口」）。
   - 删 `config-ui-gpui/src/dialogs.rs` 的 `label_en` 输入块（i18n `2567` 仅此处引用）、`Message::MtLabelEn`（`messages.rs`、`app.rs` 列表、`mt.rs` 臂）。
   - `label_en` 模型字段保留兼容；i18n `2567` 删除。
3. **动作类型 2「音量调节」(valueID 5)、「静音当前应用」(valueID 9)**
   - `kf-core/src/sysaction.rs:76-89` `is_implemented` 对 5、9 为 `false`（0 unsafe 迁移主动移除 Core Audio 封装），执行必报 `NotImplemented`；出厂与生产 `config.json` 存量 5/9 条目均为 0。
   - 删 `services/action_editor.rs` `SYSTEM_GROUPS` 的 `ri(5, "21", false)`、`ri(9, "2401", false)`，删仅被其引用的 i18n `21`、`2401`。
4. **行为库前提行「默认」勾选框（`applies.is_default`）**
   - 绑定 `BehaviorAppliesTo.is_default`，`kf-core` 与生成器均无消费者（冻结包格式字段，非运行时开关）。
   - 删 `dialogs.rs` 前提行中的「默认」复选框（保留前提类型下拉、值输入框、删除按钮），删 `Message::BhAppliesDefault`（`messages.rs`、`app.rs` 列表、`bh.rs` 臂与 `bh_applies_set_default`）。
   - `AppliesDraft.is_default` 字段与 `from_pack/to_pack` 读写保留，编辑存量包不丢原值。

i18n `key_count_matches_contract`：381 → 377（删除 `711`、`2567`、`21`、`2401` 共 4 个键）。

### 3.2 修好条目工作目录（#3）与行为包默认工作目录（#4b）

#### 根因（一句话）

`MappingEntry.working_dir` 虽经 `parse_mappings` → `expand_rules` 进入 `Rule.working_dir`，但 `selectedaction::execute` 从未读取它（`open_path` 硬编码 `host.run(..., None)`，`run` 动作未接入），且 `kf-engine` 从不加载行为包 `entry.params.workingDir`，导致条目与包默认工作目录都到不了启动进程的宿主调用。

#### 关键设计风险（勘察发现，必须规避）

- `bin/behaviors/open_bilibili/behavior.json` 的 `entry.action` 是 `"open"`，而 `config-ui-reactor` 的 `BUILTIN_ACTION_IDS`（11 项）**不含** `open_bilibili`。若直接照搬生成端 `resolve_rule_action` 全量展开，`open_bilibili` 会被拆成 `open` + URL，绕过 Rust 引擎的 `"open_bilibili"` 专属分支（PiliPlus `preferApp` 策略 + BV/AV 判定），而 `open` 在 `execute` 中尚未实现 —— 会造成生产 bilibili 回归。

#### 方案选型（接缝对比）

- **候选 A：`kf-engine` 直接调 `config-ui-reactor` 的 `resolve_rule_action`**
  - 否决：跨层反向依赖（引擎依赖面板生成器）；触发上述 `open_bilibili` 回归。
- **候选 B：在 `kf-core::selectedaction` 定义纯展开契约 + 显式可展开基础动作集合；`kf-engine` 只负责目录加载注入表**
  - 采用。`kf-core` 零 IO、零新依赖；`config-ui-reactor` 不动，`parity` 与 `api-parity` 基线零变化。
- **候选 C：只在 `execute` 给 `open_path` 传 `wd`，不接包默认**
  - 否决：行为包「默认工作目录」对用户仍不可见，#4b 只修了一半。

#### 接口与数据流

1. `kf-core/src/selectedaction.rs`
   - `pub struct RulePackDefaults { pub action: String, pub action_value: String, pub working_dir: String, pub name: String }`（纯数据，仅描述 `kind == "builtin"` 包的展开默认项）。
   - 常量 `EXPANDABLE_BASE_ACTIONS: [&str; 6] = ["open_url", "open_path", "open_bilibili", "magnet_download", "translate", "run"]`：引擎当前已能执行的基础动作闭集（后续补齐 `open` 等动作只需扩此表）。注释写明存在理由（防止把未实现基础动作提前展开成 `UnknownAction`，并保护 `open_bilibili` 直通分支）。
   - `pub fn expand_rules_with_packs(mappings: &[Mapping], packs: &BTreeMap<String, RulePackDefaults>) -> Vec<Rule>`：
     - `behavior` 属于 `EXPANDABLE_BASE_ACTIONS` 或 `plugin:` 动作 → **直通**（与 `expand_rules` 完全一致的取值与 `key`/`name` 规则，保证 `open_bilibili` 行为逐字节不变）。
     - `behavior` 命中 `packs` 且 `pack.action ∈ EXPANDABLE_BASE_ACTIONS` → 展开：`action = pack.action`；`action_value`、`working_dir` 均按「条目非空覆盖，空则用包默认」回落；`name` 用条目 `name`（非空）否则包 `name`（空再回落 `behavior`）。
     - 其余（未找到包、包基础动作不在可执行闭集内）→ 原样直通（与改动前一致，维持既有报错路径，不扩大影响面）。
   - `expand_rules(mappings)` 改为委托 `expand_rules_with_packs(mappings, &BTreeMap::new())`（单一实现，消除两份循环体；空表结果与原实现等价）。
   - `execute`：
     - 提取 `let wd = (!rule.working_dir.trim().is_empty()).then_some(rule.working_dir.as_str());`（局部于需要 `wd` 的分支或函数顶部无副作用纯值）；
     - `open_path` 非注册表分支：`host.run(&quoted, wd)`；
     - 新增 `"run"` 分支：模板取 `rule.action_value`（非空）否则 `"%selected%"`（与 `bin/behaviors/run/behavior.json` 默认一致），调已有的 `crate::sahandlers::run_replaced(host, template, content, wd)`；`Err(e)` 映射为 `Executed::Failed(format!("{e:?}"))`。
     - 更新 `execute` 文档注释中的覆盖范围表，如实写明 `run` 已接入、`wd` 仅对启动进程类动作（`open_path`/`run`）生效。
2. `kf-engine` 新模块 `src/selected_packs.rs`（单一职责：行为包默认表目录加载 + 进程内一次缓存）
   - `pub fn init(config_path: &Path)`：在 `load_config_or_exit` 之后调用一次，用 `OnceLock<BTreeMap<String, RulePackDefaults>>` 缓存结果。
   - 扫描来源顺序与 `generator::behaviors::load_catalog` 对齐（先到者胜）：
     1. `<exe_dir>/behaviors`（内置）
     2. `<config_dir>/behaviors`（用户）
     3. `<config_dir>/plugins/*/behaviors`（插件贡献，目录名排序保证确定性）
     目录内子目录按名排序读取 `behavior.json`（剥 UTF-8 BOM）；只收 `entry.kind == "builtin"` 且目录名与 `id` 一致者；`or_insert` 保证先到者胜。
   - `pub fn rules_from_config(selected_action: &serde_json::Value) -> Vec<Rule>`：统一封装 `parse_mappings` + `expand_rules_with_packs(table)`，供启动示例播放（`main.rs:2197` 原 `rules_for_sample` 处）与运行时触发（`run_selected_action_with`）**共用同一入口**，消除两处手写展开漂移。未 init 的单测/独立路径下退化为空表直通（安全等价旧行为）。

#### 契约与边界

- 覆盖优先级：`条目 workingDir（trim 非空） > 行为包 entry.params.workingDir > 引擎 cwd（空字符串转 None）`。
- 不适用 cwd 的动作（`open_url`/`translate` 等）传 `None` 语义不变：它们本就不使用 `wd`。
- 错误模型：包目录缺失/单文件 JSON 损坏静默跳过（与 `load_catalog` 同策略）；模板变量展开失败由 `run_replaced` 返回 `HandlerError::Template` → `Executed::Failed`，不静默吞错。
- 回滚点：独立 commit 粒度文件集，`kf-core` 与 `kf-engine` 改动回退即恢复原直通行为。

## 4. 非目标

- 不实现其余内置基础动作（`open`/`open_folder`/`copy`/`search`/`send_keys`/`script`）或自定义包全量展开 —— 留待第 3 节专项决策。
- 不改 `BUILTIN_ACTION_IDS`、生成器 `plan.rs`、HTTP 预览展开函数（保持生成计划与 API 基线逐字节不变）。
- 不修 `decide_with_custom` 自定义匹配类型接线、鼠标 leader 触发（均属第 3 节）。
- 不修改 705/706 文案与 `fastSingle/fastRepeat` 的语义对应（发现文案疑似错位但 4 项均有效，另列观察项报告，不夹带改动）。

## 5. 自检反思（1 轮）

- 冷读者可能问：「既然自定义包能展开到 `run`/`open_path` 了，那包里设默认模板 `%selected%` 也能用了吗？」→ 是，`action_value` 同步按包默认回落，一并受益；且不会碰直通内置动作。
- 冷读者可能问：「`expand_rules` 改为委托后 `name` 是否变化？」→ 空表分支 `name` 保持 `e.name`（非空优先）否则 `behavior`，与原 `unwrap_or_else(|| e.behavior.clone())` 完全一致；仅当从包展开且条目 `name` 为空时才用包 `name`，符合菜单显示意图。
- 冷读者可能问：「删掉「默认」勾选框后已有 `is_default=true` 的包再保存会丢字段吗？」→ 不会，`BehaviorDraft` 仍 `from_pack` 读入并 `to_pack` 原样写回，字段隐藏但透传。
- 冲突核对：i18n 键删除后必须 `rg '"711"|"2567"|"21"|"2401"'` 确认无残留代码引用再改 `key_count` 断言；`MtLabelEn`/`BhAppliesDefault`/`MouseKeepMode` 同样全仓 `rg` 清零（除兼容字段名本身）。

## 6. 验证计划

1. `kf-core` 单测：新增 `expand_rules_with_packs` 表驱动测试（直通保护 `open_bilibili`、包展开模板与工作目录回落、条目覆盖包默认、未知基础动作直通）+ `execute` 的 `open_path`/`run` 工作目录透传测试（记录型 host 断言 `wd == Some(...)`）。
2. `kf-engine` `selected_packs` 单测：临时目录写入内置/用户同名包验证优先级与 BOM/坏 JSON 容错（或纯解析函数测试）。
3. `cargo test`（`kf-core`、`kf-engine` 相关测试）；`tools/cargo-gates.ps1`（`config-ui-reactor` 与 `config-ui-gpui`）。
4. `parity`、`api-parity`、`check-docs`（预期基线零改动全绿）。
5. `tools/deploy_panel.ps1` 部署到生产树，核对 `KeyFlux.Settings.exe` 与 `bin/settings.exe` 哈希及运行进程。
