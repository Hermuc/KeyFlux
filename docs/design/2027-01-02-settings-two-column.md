# 设置面板选项页两列布局（2027-01-02）

## 目标
`config-ui-gpui` 选项页的 8 个分区从单列竖排改为两列并排显示，缩短整页滚动高度（原 ~2700px），保留 2026-12-31 重设计确定的卡片/行/字阶样式。

## 勘察结论
- `pages/settings.rs::page_settings`：外层 `max_w(820)` + `flex_col gap16`，8 个分区依次 `settings_section(...)` 追加；分区卡宽 `w_full`。
- 默认窗口 1110×760、最小 920×620（`main.rs`）；侧栏 208、页面左右内边距 28×2。
  - 默认 1110 → 内容区 846，页宽受 `max_w(820)` 限制 → 每列 `(820-16)/2 = 402`，卡内 370。
  - 最小 920 → 内容区 656 → 每列 320，卡内 288；行内标签 + 控件会挤到换行。
- `setting_row`（`widgets.rs`）：`flex_row` 左标签 `flex_1 min_w(0)` + 右侧 `flex_shrink_0` 控件，gap16；行高 `min_h(48)`。
- 分区内容高度差异大：命令框皮肤 18 行 ~900px，设置触发延时 2 行 ~140px；自定义热键/程序分组行数随配置变化。
- 硬编码宽度项：热键行 170+220+28+gap8×2=434（> 卡内 370）；分组行两个 `flex_1` 输入 + 120 下拉 + 图标按钮；数值输入 200/150；皮肤 180 + 16 色块 + gap8；延时方案 Select 220。

## 决策（ADR-lite）
1. **两列独立列流（masonry），手工分区**：外层 `flex_row items_start gap16`，两列 `flex_1 min_w(0) flex_col gap16`，各分区保持原卡片样式。
   - 左列：其他设置 / 编辑程序分组 / 自定义热键 / 修改鼠标参数（估高 ~1330）。
   - 右列：滚轮相关参数 / 修改键盘布局 / 设置触发延时 / 命令框皮肤（估高 ~1570）。
   - 按原始顺序连续切分（1–4 左，5–8 右），每列内仍自上而下；两列高度差 ~240，短列仅在滚动末尾留白。
   - 备选 reject：row-major 两卡同行配对——皮肤（~900）与延时（~140）同行会把延时卡拉高 900 出现大片空白；保留页宽 820 不改，抬高 `max_w` 在默认窗口下没有额外空间。
2. **控件宽度按两列重排**（卡内最小 340 下不换行）：
   - 鼠标/滚轮/延时数值输入 200/150 → 120；命令框皮肤输入 180 → 120（颜色仍为 16 色块 + 8 gap + 输入）。
   - 触发延时方案 Select 220 → 180。
   - 自定义热键行：热键输入固定 120，功能按钮 `flex_1 min_w(0) w_full`，删除按钮不变；表头同步为 120 / flex_1 / 28。
   - 程序分组行改两行：第一行 `组名 flex_1 + 条件 Select 110 + 删除`，第二行 `窗口标识符输入 w_full`；组间距 6 → 10。
3. **固定两列 + 提高窗口最小宽度**：`window_min_size` 宽 920 → 1024。1024 时内容区 760 → 每列 372、卡内 340，标签列≥180，行不换行。
   - 备选 reject：窗口宽度阈值响应式单列——GPUI 视图 render 结果在 resize 时不重跑，`container_query` 内容不参与滚动高度布局，两者都不适合滚动页；容器内弹性换行会把卡片拆散且列高失衡。

## 实现范围
- `config-ui-gpui/src/pages/settings.rs`：`page_settings` 两列装配 + `settings_column` 辅助；热键行、分组行弹性化；上述输入/下拉宽度调整；文件头注释更新。
- `config-ui-gpui/src/main.rs`：`window_min_size` 1024×620。
- 不改：分区样式（`settings_section`）、`setting_row`、`theme.rs`、`config-ui-reactor` 协议/消息、保存语义、其他页面。

## 验证
- `cargo fmt --check`、`cargo clippy -p config-ui-gpui --all-targets -- -D warnings`、`cargo test -p config-ui-gpui`、release 构建（`tools/cargo-gates.ps1` 或 `make buildClientReactor`）。
- 实机：新 `KeyFlux.Settings.exe` 加载真实配置，检查选项页两列（默认 1110×760 与最小 1024×620）、热键增删、分组增删、键盘布局按钮换行、皮肤颜色色块；深/浅主题；保存未保存语义不变。

## 列间隙调整（2027-01-02 追加）
- 需求：两列卡片间的水平间隙加大（16 → 24），左列卡片位置与宽度不变、窗口尺寸不变。
- 实现：两列各 `w(relative(0.5))`、外层无 gap（border-box 含 padding）：左列 `pr(8)` → 左卡宽 `页宽/2-8` 与旧 `(页宽-16)/2` 相同、位置不动；右列 `pl(16)` → 右卡左缘右移 8、宽窄 8、右缘仍贴页右缘；视觉间隙 24。
- 不采用改 `gap` 或 `flex_1` 加 padding 的写法：`flex-basis: 0` 下 padding 计入 outer，均分会把间隙增量摊给两列（左列也被收窄）。
- 验证：同窗口尺寸下截图量取左卡左右边界不变、右卡左缘右移、右卡右缘不变。

## 回滚
- 仅 `config-ui-gpui/src/pages/settings.rs`、`config-ui-gpui/src/main.rs` 与 `bin/ui/KeyFlux.Settings.exe`；旧二进制备份后恢复即回滚。
