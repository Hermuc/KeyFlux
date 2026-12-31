# 设置面板表面与控件体系重设计（2026-12-31）

## 目标
把 `config-ui-gpui` 从「多层白 alpha + 满屏描边 + 蓝色荧光」改成 Tern 设置页式的安静界面：单层中性玻璃底 + 亮度台阶 + 极弱 hairline + 统一控件带。

## 勘察结论
- 深色 `theme.rs`：`window #0c1018`（蓝黑）上叠 `card=white_alpha(.10)`、`sidebar=.045`、`control=.14`，`line=white_alpha(.16)`；`raised_border=.24`；卡片实际合成 `(36,40,47)`、描边 `(71,74,80)`（落差 ~35）；Tern 实测面板与 hairline 落差仅 ~13。
- `widgets::card()` 固定 `border_1(line)+rounded12`（11 处调用）；`secondary_button`/`primary_button`/`setting_row`/`toggle` 都依赖高对比描边与荧光（开关 44×24、多层 glow、X 9 点荧光）。
- 侧栏 `border_r + brand border_b + footer border_t`、导航选中带蓝条/描边、底部常驻蓝色主保存按钮；插件页每项独立边框卡片、展开整卡蓝边、版本 pill、`h_11()` 44px 按钮与 32px 控件混用。

## 决策（ADR-lite）
1. **玻璃层次**：保留独立窗口 Mica 只做氛围；深色根遮罩改中性近实色 `#111214@0.88`，浅色窗口底 `#f3f4f6@0.72`；内容层用不透明中性亮度台阶（canvas → sidebar → card → control）。不做跨进程背景模糊。
2. **线条**：深色 `line=white .075`（控件描边）、`line_soft=white .045`（分隔/分组 hairline）、`line_strong=white .12`（hover/强态）；浅色 8% / 4.5% / 12%。卡片默认无描边；焦点才用 accent 环。
3. **控件带**：沿用按钮/输入 32px 基线、8px 圆角；去掉 `h_11()` 44px 特例；开关缩到 36×20（thumb 16，悬停不放大），删掉 glow 与 X 荧光点阵；主按钮仅在「有未保存改动」时 accent，静默态用 tonal。
4. **页面结构**：插件页改为单分组面板 + 行列表（行间 hairline、图标 36px、版本为 muted 小字、名称 14px medium、描述 12px muted、右侧紧凑开关 + hover 红 X）；展开配置留在行内 `bg(layer)`，组标题改 muted 11.5px，行内控件沿用 32px；页宽 920→820。
5. **侧栏**：去掉右边线/brand 底线/footer 顶线；导航行 36→32px、圆角 8、选中改中性 `nav_active` 无左边条/无描边；选中图标用 ink；footer 保存按钮由未保存状态驱动 primary/secondary。
6. **字阶**：标题 26→20px；页描述 12px；深色 ink `#f2f3f5` / ink_soft `#b9bcc4` / muted `#8e919a` / faint `#6a6d76`（浅色对应 `#181a1f/#444a55/#666c77/#8a8f9a`）。

## 实现范围
- `config-ui-gpui/src/theme.rs`：深/浅 Palette 表面/文字/线条重排；`raised_*` 中性化、`raised_border` 透明；开关阴影单层、开关描边简化；`veil`/`apply_kit_theme` 调整；移除 `switch_glow`/`danger_x_glow_dot`/`nav_active_line`。
- `config-ui-gpui/src/widgets.rs`：`card()` 去边框圆角 10；`page_title` 20px；`setting_row` 13px/最小高 48/底部 hairline；`DangerIconButton` 去掉荧光点阵。
- `config-ui-gpui/src/toggle.rs`：36×20 轨道与 16px 滑块，悬停不放大。
- `config-ui-gpui/src/pages/plugins.rs`：分组面板行列表、行间 divider、图标/标题/版本/描述/开关样式、展开行内面板、去 `h_11()`。
- `config-ui-gpui/src/pages/settings.rs`：选项页改为「标题在卡片上方 + 卡片恒定展开」的 8 个分区（标题 13px medium ink_soft；卡片 bg card_bg + 4.5% hairline + 圆角 10；内容 px16 pt6 pb14；分区间距 16），移除折叠头/chevron/手风琴交互；页宽 820；去 `h_11()`。`config-ui-reactor` 同步删除 `Shell.settings_open`、`Message::SettingsSection`、`toggle_settings_section`。
- 行分隔：`setting_row` 不自带底线；`settings_rows` 与插件配置面板只在相邻行之间插入 divider，最后一行与组标题后首行不画底线（卡片底部保持干净）。选项页分区内容容器 `px 16 / pt 6 / pb 14` + 行 `py 8`，最后一行到底边留白约 22–24px。
- `config-ui-gpui/src/app.rs`：侧栏去线、行高 32、选中态中性、保存按钮脏态驱动。

## 验证
- `config-ui-gpui` 1.100.1：fmt `--all --check`、clippy `--all-targets -- -D warnings`、test、`build --release` 全部通过。
- 实机（临时部署数据副本 + 新 release 面板，深/浅两套主题）：插件页折叠/展开（Everything）截图；行式分组、无重边框、无 glow、深色与浅色均正常；选项页改为卡上标题 + 常展开分组卡片后复验；`config-ui-reactor` 仅删除废弃折叠状态/消息，协议与其他消息保持不变。
- 未改后端协议与保存语义；浅色主题临时数据切 `themeMode=light` 验收后恢复。

## 回滚
- 仅 `config-ui-gpui` 前端文件与 `bin/ui/KeyFlux.Settings.exe`；旧面板二进制备份于 `D:\Temp\backup-20261231\`，恢复该 exe 即回滚。
