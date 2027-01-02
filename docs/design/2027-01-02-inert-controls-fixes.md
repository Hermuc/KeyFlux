# 设置面板无效组件审计修复与移除候选（2027-01-02）

## 目标与原则

在「设置面板无效组件审计」基础上，先把**根因明确、低耦合、可单测**的交互 bug 修掉；把「功能未接线/引擎不支持」的纯死组件只列清单给用户过目，未经确认不删除。不改配置 wire 格式、不改 i18n 键数。

## 本次先修（已授权）

### F1 选中动作页当前类型「有效选中态」统一

- 根因：视图用局部回退规则（显式选中失效 → 第一个已配置 mapping 的 toggle → 第一个 toggle）决定点亮项，但 `sa_text_sel/sa_file_sel` 初始为 `None`，只有点击分段标签才赋值；`sa_remove_entry`/`sa_entry_switch`/`sa_entry_move`/`sa_entry_value`/`sa_entry_working_dir` 与 `state.rs::add_behavior` 都用显式选中态，导致未点标签时全部静默 no-op。
- 方案：`services::selected_action` 新增纯函数 `effective_selected_id(config, match_type, stored)`；`Shell::sa_effective_selected_id(match_type)` 读取 config + 显式选中并调它；视图 `sa_card` 与上述 handler、`add_behavior` 统一改用它。保留原 `sa_selected_id`（显式态）供其他既有调用点，避免多卡删除误伤。
- 附带：`add_behavior` 取 `sa_text_selected/sa_file_selected` 时改用已做越界收敛的 `sa_selected(match_type, covering.len())`，消除旧索引越界时界面显示项与实际添加项不一致。

### F2 行为切换下拉写回 `behavior`

- 根因：`sa_entry_switch` 构造 `SelectedEntry` 只覆盖 `action_value`，`behavior` 沿用了 `..current`。
- 方案：同时设置 `behavior: pack.id.clone()`；`action_value` 沿用既有逻辑（无参行为置空，否则用新行为默认模板）。

### F3 仅剩 1 条行为时禁用删除按钮

- 方案：详情卡片 `sa-entry-del-*` 加 `.disabled(mapping.entries.len() <= 1)`，与 handler 的 `len > 1` 守卫一致。

### F4 孤儿映射 toggle 定位真实 mapping

- 根因：孤儿 toggle id 为 `orphan:{n}`，但 `find_mapping_index_for_type` 按 `matchValue == id` 查找，永远落空；详情显示「未配置行为」，添加行为还可能新建 `matchValue = "orphan:0"` 的非法映射。
- 方案：抽出 `orphan_mapping_indices(config, match_type)` 供 `build_toggles` 与 `find_mapping_index_for_type` 共用，`orphan:{n}` 解析为第 n 个孤儿 mapping 下标；`transient_match_value` 对孤儿 id 返回真实 `matchValue`（不存在则空串），不再把 `orphan:0` 当条件值。

### F5 行为库防误操作与字段保留

- `bh-delete`：内置包 `.disabled(is_builtin)`；`bh_delete` handler 增加内置包拦截（写只读提示、不动 `catalog` 和 `pending`），防止点删除后入队导致保存整条链失败。
- `bh.id`：编辑既有包时禁用（与 `BehaviorDraft` 注释「编辑态只读——ID 即目录名」一致），避免改 ID 后走 `PUT` 新 id 触发 404 或生成两份包。
- `BehaviorDraft` 增 `bound_type_id: Option<String>`，`from_pack` / `to_pack` 透传；避免「管理行为」里编辑专属行为包后丢失 `boundTypeId`、删除类型时无法级联清理。

### F6 误导性说明文案对齐真实交互

- 修改 i18n 键（中英同步，不删键、键数不变）：
  - `931`：说明默认来自 `config_doc.md`、自定义文档优先，点「编辑使用指南」按钮修改。
  - `2407`：改为提示编辑后需点底部「保存配置」落盘（去掉「点击此区域」）。
  - `936`：把「页面底部编辑区」改为「编辑使用指南按钮」，并去掉左栏只列“已启用”的不准描述。
  - `2405`：把「保存后立即生效」改为「点「保存」应用到当前配置，落盘需再点底部「保存配置」」。
  - `2425` / `2426`：改为指引「卡片底部的「展开配置」」；`plugins.rs` 把 2426 的颜色从强调色 `accent_text` 改回普通 `caption` 灰色，不再像可点链接。

## 本次不直接修、也不直接删的项（需用户拍板）

- **自定义匹配类型运行期断链**：面板写顶层 `matchTypes`（`kind` 为 `text`/`fileExt`），引擎读 `options.customMatchTypes`（`kind` 为 `text`/`file`）且 `run_selected_action` 调用 `decide()` 传空自定义表。要修必须统一两侧数据形态与 kind 语义并接 `decide_with_custom`，跨 `kf-core`/`kf-engine`/模型契约，不适合顺手改。
- **选中动作行为包不展开 + 7 个内置包 ID 运行期 `UnknownAction`**：引擎只执行 6 类动作且完全不读行为包目录；要么在引擎加载并展开行为包，要么收窄 UI 候选，属于产品取舍。
- **动作 `windowGroupID` / `parentID` / 鼠标触发模式运行期不消费**：涉及引擎绑定/守卫模型，超出本次小修边界。

## 建议直接移除的组件（提交用户过目，本次未动）

| # | 组件 | 位置 | 建议移除理由 |
|---|---|---|---|
| 1 | 鼠标 7 项：连续移动延时 / 步长间隔 / 快速步长 / 快速首步 / 慢速步长 / 慢速首步 / 点击后不退出鼠标模式 | 选项页 `settings.rs`（`options.mouse` 的 7 字段） | 同 `hideMatrix`：只落盘，引擎从不读取（实际用常量档）。 |
| 2 | 动作编辑面板「窗口分组」下拉 | `action_editor.rs`（动作 `windowGroupID`） | 只影响写入字段和备注前缀；引擎运行期不读 `windowGroupID`。注意「程序分组」卡片本身保留（排除组被引擎用）。 |
| 3 | 选中动作条目的「工作目录」输入框 | `selected_action.rs`（条目 `workingDir`） | 引擎 `execute()` 从不读取 `rule.working_dir`。 |
| 4 | 行为库「描述」输入框、「默认」勾选框、默认「工作目录」输入框 | `dialogs.rs` 行为库弹窗 | 描述无显示/消费方；`is_default` 只有生产代码从不调用的 `default_for` 读；工作目录不进入运行期执行。 |
| 5 | 匹配类型弹窗「英文名称」输入框 | `dialogs.rs`（`labelEn`） | 面板只用中文，无任何显示或匹配消费。 |
| 6 | 动作类型 2 的「音量调节」「静音当前应用」两个单选项 | `services/action_editor.rs::SYSTEM_GROUPS` | 引擎 `is_implemented() == false`，选中后运行必报未实现。只需删目录两项，不动 schema。 |
| 7 | 翻译插件的「目标语言」`targetLang` 设置行 | `plugins/examples/translate/plugin.json`（经镜像到 `data/plugins`） | 可保存但引擎读后丢弃、请求写死简体中文；删声明即可从设置面板移除该行。 |

## 验证与部署（已实测）

- 新增/更新 reactor 单测覆盖：`effective_selected_id` 回退规则、未显式点选时的 `SaEntryValue`/`SaEntrySwitch`/`add_behavior`（含越界下拉索引回退）、切换行为写回 `behavior` 与新模板、孤儿 mapping 定位与 `transient_match_value`、内置行为 `bh_delete` 拒绝且无 pending 副作用、编辑用户包保留 `bound_type_id`。
- `config-ui-reactor` gates：fmt / clippy `-D warnings` / **460 + 9 + 4** 测试通过 / release 构建通过。
- `config-ui-gpui` gates：fmt / clippy `-D warnings` / **4** 测试通过 / release 构建通过。
- `devtools check-docs`：OK；`parity` → `PARITY: 4/4 PASS [CHECK]`；`api-parity -Check` → `API-PARITY: 23/23 PASS [CHECK]`（wire 未变，基线无需重录）。
- 生产树已同步面板与后端并重启验证窗口：
  - `KeyFlux.Settings.exe` sha256 `26C5BB0B59DECAD246C4391DDBD63D0A4FD53BDD1D1A61690B8497DD5454598C`（pid 28244）；
  - `bin/settings.exe` sha256 `121CA1024A4B489A315FEA68D53200652078E131628CDCEE632BB447E5ED34C3`（backend pid 25608）。
- 「建议直接移除」清单中的 7 项本次均未删除，等待用户过目裁定。

## 回滚

所有改动为内存状态/草稿/UI 文案，不改配置格式；回滚对应代码提交并重新部署旧 `KeyFlux.Settings.exe` + `settings.exe` 即可。
