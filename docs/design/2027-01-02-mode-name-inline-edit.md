# 模式名称行内编辑（2027-01-02）

## 目标

键盘模式页页头的模式名称支持行内编辑：单击标题里「模式」二字**前面**的部分进入编辑，固定后缀「模式」不可编辑/不可修改/不可删除；Enter 临时保存（只写内存配置，点左下角「保存配置」才落盘）；前缀清空后 Enter 不保存并还原；重名时弹窗提示并保留编辑态；编辑时页头与侧栏同一条目共用同一个输入框实时联动。同时移除侧栏「新增模式」的侧栏行内命名流程。

## 勘察结论

- 名称存储：`keymap.name` 存完整显示名（如 `J 模式`）；`services::keymap::display_name`（`config-ui-reactor/src/services/keymap.rs:325`）空名回退 `hotkey`、`id=2 && name=="Command"` 显示「命令」；页头、侧栏、删除确认、上层模式信息都读 `display_name`。
- 既有重命名：只有 `add_mode`（`handlers/keymap.rs:208`）自动进入侧栏行内编辑（`renaming` / `rename_text` + 150ms 延迟 `RenameFocus`）；`rename_submit` 走 `unique_mode_name`（自动补后缀 + 重名自动加序号）；`rename_cancel` 连带删除 `is_new` 新模式；侧栏输入框渲染在 `config-ui-gpui/src/app.rs`。
- 输入事件：`gpui-base/src/input/base/state.rs:147-152` `InputEvent::{Change, PressEnter, Focus, Blur}`；Esc 在未消费时 `cx.propagate()` 冒泡到窗口级 `EscapeAction`（`app.rs::on_escape` 现有 `renaming` 分支派发 `RenameCancel`）。
- 输入框注册：`SettingsWindow::UiState::input_ex`（`config-ui-gpui/src/app.rs:85`）按 key 复用 `Entity<InputState>`，`pending_focus` 负责程序化聚焦；侧栏旧重命名输入用 key `"rename"`。
- 弹窗壳：`dialogs::modal_shell_trapped`（420 宽 / 圆角 16 / 标题 / 头脚分隔线 / `AlertDialog` + Tab 焦点陷阱），`delete_confirm.rs` 是最近样板；挂载点 `dialogs.rs::render_dialogs`。
- i18n：`resources/i18n.json` 为 `{"zh","en"}` 表，`services/i18n.rs:110` 断言 `key_count() == 381`（历史删过 `2646-2651`，本次用新键号 `2652`/`2653`）。
- 分组判定：`nav_group_of`（`messages.rs:108`）鼠标热键优先 → 鼠标模式；否则 `name.contains("模式")` → 键盘模式；其余顶层。
- 生产配置现状（设计时点的 `data/config.json`）：含「模式」但带尾巴 `分号模式( ; )` / `句号模式( . )`、无空格 `空格模式`；不含「模式」的 `CapsLock + F` / `CapsLock + Space` / `Custom Hotkeys` / `Command` / `Abbreviation` / `Settings` / `鼠标右键` / `鼠标侧键( Back )`。（同日后续变更：鼠标模式改名为 `右键模式`/`侧键模式`；`分号模式( ; )`/`句号模式( . )` 去尾为 `分号模式`/`句号模式`且「模式」后不允许再有其它字符，见 `docs/CHANGELOG.md` 2027-01-02 末两行。）
- 撤销：`undo_mode` 默认 `Coalesce`，`record_undo` 只在 `config` 真变时入栈；`undo_last_change` 清各类草稿态。

## 决策（ADR-lite）

1. **统一命名规则**：规范后缀 `MODE_NAME_SUFFIX = " 模式"`（一个 ASCII 空格 + 模式）。`mode_rename_split(display)` 从**最后一次**「模式」拆成（可编辑前缀, 固定后缀），不含「模式」则整段为前缀；`mode_rename_draft` 去首尾空白作草稿；`mode_rename_target(prefix)` = 去空白前缀 + `" 模式"`。
   - `J 模式` → 草稿 `J` → 提交 `J 模式`（不变）；`空格模式` → `空格` → `空格 模式`；`分号模式( ; )` → `分号` → `分号 模式`（丢弃「模式」后的尾巴）；`鼠标右键` → `鼠标右键` → `鼠标右键 模式`；`Command`（显示「命令」）→ `命令` → `命令 模式`；前缀自带「模式」按普通前缀拼成 `X 模式 模式`。
   - 已知后果（按需求接受）：不含「模式」的方案提交后名称含「模式」，被 `nav_group_of` 归入「键盘模式」分组（鼠标热键仍归鼠标模式）；`id=2` 的「命令」本地化特例随改名消失。正常态显示不改写未编辑的旧名（带尾巴的照原样显示），仅提交时归一。
2. **状态机（reactor）**：复用 `Shell.renaming` / `rename_text`，新增 `Shell.rename_conflict: Option<String>`（重名弹窗内容，冲突目标存储名）。
   - 消息：新增 `RenameStart(i32)`（取显示名前缀草稿并请求 `FocusTarget::Rename`）、`RenameBlur`（失焦；`rename_conflict` 打开时忽略）、`RenameDuplicateDismiss`（清冲突并回焦输入框，保留草稿与编辑态）；`RenameSubmit` 改为「前缀 trim 为空 ⇒ 退出不保存；目标名与其它 keymap **存储名**重名（排除自身）⇒ 只开弹窗不改配置不入撤销；否则写 `km.name`、退出编辑、`rebuild_nav`」；`RenameCancel` 只退出编辑态（不再删除 `is_new` 新模式）；删除 `AddMode` 自动进入重命名与延迟 `RenameFocus`，相应删除已无生产者的 `Message::RenameFocus` 变体。
   - `AddMode` 保留 `unique_mode_name` 生成默认名（`新模式`；重名去重后序号插在「模式」之前，如 `新 2 模式`）并展开键盘模式组；`unique_mode_name` 仅服务默认名。
   - `undo_last_change`、`save_finished`、`delete_mode`（删的正是编辑中的模式）统一走 `rename_clear()` 清 `renaming` / `rename_text` / `rename_conflict`。
3. **页头 UI**：`pages/keymap.rs` 用 `mode_title` 替换 `widgets::page_title` 的标题行——普通态拆成可点前缀（`id("mode-title-prefix", id)` + `on_click → RenameStart(id)`）与不可点固定后缀（保留原文）；编辑态为无外观/无边框的 20px SEMIBOLD `Input`（宽度由 `crate::app::rename_input_width` 按草稿 `layout_line` 实测 + 8px 余量，钳在 [24, 360]）+ 静态后缀 `MODE_NAME_SUFFIX`；子标题（`parent_info`）保持原样。`widgets::page_title` 保留给其它页面。初版最小宽 96px 实机下后缀离文本过远，已收紧为紧贴文本。
4. **侧栏联动**：页头与侧栏共用同一个 `rename` 输入实体（`SettingsWindow::rename_input`，`UiState::input_ex` 返回同一 `Entity<InputState>`）；`renaming == Some(id)` 时侧栏条目与页头各渲染一次 `Input::new(&state)`，文本/光标天然同步；侧栏输入框宽度同法实测（13px，钳在 [20, 100]），右侧静态显示 `MODE_NAME_SUFFIX`。`UiState::input_ex` 增 `on_blur: Option<Message>`，`InputEvent::Blur` 派发 `RenameBlur`；其余调用点传 `None`（`input` 包装、缩写命令框、后缀新增框）。旧「仅新增模式用」的侧栏输入路径删除。
   - 风险与退路：同一 Entity 双渲染的兼容性由实机首验；若出现双光标/焦点异常，改用 `rename` / `rename-side` 两个 key 经 `RenameText` 同步。
5. **重名弹窗**：新增 `config-ui-gpui/src/rename_confirm.rs`（仿 `delete_confirm.rs`，`modal_shell_trapped`、420 宽、标题「名称重复」、正文 `2653` 带冲突名、单个「确定」按钮 `2628`、打开聚焦「确定」）；`render_dialogs` 在 `mode_delete` 之后接入；`on_escape` 在 `renaming` 之前先判 `rename_conflict`，Esc 只关弹窗并回焦输入框。i18n 增 `2652`（名称重复）、`2653`（已有同名模式「{0}」，请换一个名称。），`key_count` 381 → 383。
6. **Esc / 失焦 / 切页**：Esc → `RenameCancel`；输入框失焦 → `RenameBlur`（无冲突才取消）；点侧栏其它项/切页 → 失焦取消 + 导航；点「保存配置」→ 失焦取消草稿后保存原名称（未回车不提交）。

## 实现范围

- reactor：`src/app/messages.rs`（3 个新消息、删 `RenameFocus`、`MODE_NAME_SUFFIX` + 三个纯函数、注释）、`src/app.rs`（`Shell.rename_conflict`、`new_controller`、路由、既有测试更新 + 9 个新单测）、`src/app/handlers/keymap.rs`（`rename_start` / `rename_submit` / `rename_cancel` / `rename_duplicate_dismiss` / `rename_clear`、`add_mode`、`delete_mode`、`save_finished`）、`src/app/handlers/undo.rs`（`undo_last_change` 清重命名态）、`resources/i18n.json`、`src/services/i18n.rs`（计数断言）。
- gpui：`src/app.rs`（`input_ex` 的 `on_blur`、`rename_input`、侧栏镜像、`on_escape`、`RenameConfirmUi` 字段）、`src/pages/keymap.rs`（`mode_title` / `rename_input_width`）、`src/pages/abbr.rs`、`src/pages/selected_action.rs`（`input_ex` 补 `None`）、`src/rename_confirm.rs`（新）、`src/main.rs`、`src/dialogs.rs`。
- 文档：本文件、`docs/README.md` 索引、`docs/CHANGELOG.md` 一行。
- 不改：配置模型/JSON 格式、`unique_mode_name` 的默认名算法、`nav_group_of`、保存/撤销管线、其它页面标题、匹配类型弹窗。

## 验证（2027-01-02 实跑）

- 闸门（最终树）：`tools/cargo-gates.ps1 -Project config-ui-reactor` → fmt / clippy `-D warnings` / 455 + 9 + 4 测试全过；`-Project config-ui-gpui` → fmt / clippy `-D warnings` / 3 测试全过；`tools/unsafe-audit.ps1` → 全仓 `TOTAL 0`。
- 新增单测（`config-ui-reactor/src/app.rs`）：`mode_rename_prefix_and_target_rules`、`rename_start_uses_display_name_draft`、`rename_submit_normalizes_suffix_and_is_undoable`、`rename_submit_empty_restores_previous_name`、`rename_duplicate_opens_conflict_and_keeps_editing`、`rename_submit_same_name_is_noop`、`rename_blur_cancels_only_without_conflict`、`add_mode_stays_named_and_does_not_start_renaming`、`undo_clears_rename_editing_state`；改写 `rename_cancel_keeps_mode_and_current_page`、`nav_group_toggle_preserves_undo_merge_window`。
- 部署：`tools/deploy_panel.ps1 -SkipGates` 构建并同步生产树，`bin/ui/KeyFlux.Settings.exe` sha256 前缀 `0A0CC4D2D9F9ABDA`；`data/config.json`（mtime 2027-01-02 13:17:33）与 `data/ui-prefs.json` 全程未写入。
- 实机（win-pilot 任务桌面，生产树 exe，深色主题）：
  - 点「J」前缀进入编辑：页头与侧栏「J 模式」条目同时变输入框，两边输入实时同步（输入 `TestName` 两侧同显）→ Enter 提交，标题/侧栏同变 `TestName 模式`（未点保存配置）。
  - 重名：输入 `F` 回车 → 弹窗「名称重复 / 已有同名模式「F 模式」，请换一个名称。/ 确定」，背后编辑态与草稿保留；Enter 关弹窗后回焦输入框，追加 `2` 回车提交 `F2 模式`。
  - 空值：`F2 模式` 编辑态全选删除 → 空草稿；Enter 不保存，标题与侧栏还原为 `F2 模式`。
  - 旧名归一：`分号模式( ; )` 点前缀进入编辑显示草稿 `分号` + 固定后缀 ` 模式`；Enter 提交为 `分号 模式`。
  - Esc 取消：`J 模式` 编辑态 Esc → 标题还原 `J 模式`；切页失焦：编辑态输入 `X` 后点「选项」再回「J 模式」→ 标题仍为 `J 模式`（草稿丢弃）。
  - 新增模式：点键盘模式组 ＋ → 侧栏新增 `新模式` 条目落到组内末尾，无输入框、不切页；页脚出现「模式有未保存的改动」。
  - 实测发现并修复：初版页头输入框最小宽 96px、侧栏输入框占满余量，后缀离文本太远；改为按草稿实测宽收紧后复测页头/侧栏后缀紧贴前缀文本。
- 未实机覆盖（有单测/源码依据）：浅色主题下的输入框与弹窗观感；`Command`（显示「命令」）与不含「模式」名称的实机点击提交（单测已覆盖 `命令` 草稿与 `鼠标右键` 归一）；点「保存配置」落盘端到端（避免写生产配置，沿用既有保存链路）。

## 回滚

reactor 与 gpui 均为纯代码改动、配置格式不变；回滚本次 commit（或恢复旧 `bin/ui/KeyFlux.Settings.exe` + 旧 `settings.exe`）即可，无数据迁移。
