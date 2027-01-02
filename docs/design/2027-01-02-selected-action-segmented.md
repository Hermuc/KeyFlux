# 选中动作页类型切换改分段滑轨（2027-01-02）

## 目标
选中动作页两张聚合卡（文本特征：链接 / 路径 / 磁力链接 / B 站 / 纯文本；文件后缀：图片 / 文档 / 代码 / 压缩包 / 视频 / 音频）顶部的类型切换，由一排独立圆角 chip 改为单轨道 + 滑动药丸的分段控件（参考系统设置分段控件的滑轨样式）：选中态只有一块药丸在轨道内滑动，标签只变文字亮度，降低卡片内视觉噪声。

## 勘察结论
- 代码位置：`config-ui-gpui/src/pages/selected_action.rs` `sa_type_card`（文本特征卡与文件后缀卡共用）；原实现每项一个 `div` chip（选中 = accent 边 + `accent_soft` 底 + `accent` 文字，未选 = `control` 底 + `line` 边 + `ink_soft` 文字），`flex_wrap`，行尾 `＋` icon 按钮。
- 交互：左键 `Message::SaSelectToggle { match_type, id }`，右键 `Message::SaGroupDeleteAsk { match_type, name: toggle.id }`，＋ `Message::SaNewType { kind }`。选中项在渲染期推导（`sa_selected_id` → 有 mapping 的首项 → 首项）。
- 数量：内置文本特征 5、文件分组 6（生产 `data/config.json` 实测 `fileGroups = 6`），自定义 `match_types` / 孤儿映射可继续增加。
- 卡内可用宽：最小窗口 1024 − 侧栏 208 − 页左右 padding 56 = 760；body `max_w(920)` 不生效，卡 p16 → 卡内 ≈ 728px。
- 依赖：`gpui-kit 1.0.0`（gpui 0.3.0 / gpui-base 1.0.0）没有分段控件；`gpui_base::spring(id, target, policy, window, cx)` 支持 `Pixels`，首帧直接落位、重定向保留速度、`cx.reduce_motion()` 下直接取目标值。仓库先例：`toggle.rs` 用 `spring` + `cx.theme().motion_tokens().spring_move`（280ms / 阻尼 0.85 / ε 0.1）；`pages/abbr.rs` 用 `window.text_system().layout_line(...)` 实测文字宽。
- 布局事实（源码核对）：Taffy 0.16.1 默认 `BoxSizing::BorderBox`；绝对定位子项以父 padding box（1px 边框内沿）为基准；单独 `overflow_x_scroll()` 时纵向滚轮增量映射为横向滚动（`gpui-0.3.0/src/elements/div.rs:3479-3491`）。
- 配色事实：深色卡 `#1b1c20` 上 `layer` 与 `control` 亮度近似（约 `#232428` / `#222329`），现有令牌凑不出轨道与药丸两级明暗；浅色下现有 alpha 令牌方向相反。

## 决策（ADR-lite）
1. **新增独立控件 `config-ui-gpui/src/segmented.rs`**（`Segmented` / `SegmentedItem`，`RenderOnce`，与 `toggle.rs`/`check.rs` 同级，`main.rs` 注册模块）。`sa_type_card` 只做 `TypeToggle` → `items` + 按下标索引的消息数组映射。reactor 消息、状态、配置格式零改动。
2. **段宽文本实测**：`layout_line(label, 13px, MiSans NORMAL)` 取宽，`w = ceil(text + 2×14).max(44)`；选中与未选中同字重，段宽不随选中变化；段间无间隙，药丸 x = 前缀和。
3. **药丸几何由两个 spring 驱动**：`(id, "thumb-x")` 与 `(id, "thumb-w")`，策略 `spring_move`；几何纯函数 `segment_width` / `thumb_rect` 带单测。选中药丸为轨道内绝对层（`left = 2 + x`，`top = 2`）。
4. **新增主题令牌 `segment_track` / `segment_thumb`**：深色 `#17181c` / `#2b2c32`，浅色 `#edeff2` / `#ffffff`；轨道与药丸各带 1px `line_soft` 边。文字：选中 `ink`、未选 `muted`、悬停未选 `ink_soft`。强调色不进选中态（`theme.rs` 头注：强调色只做焦点环、主操作与开启态）。
5. **溢出横向滚动**：类型行 `w_full min_w(0) flex row gap8 overflow_x_scroll`，Segmented 与 ＋ 外层均 `flex_shrink_0`；未溢出时 ＋ 紧贴轨道右缘，超宽时整行横向滚动、单轨单药丸不换行。
   - 弃：等分 `flex_1` 段（参考样式是自然宽度，「B 站」与「磁力链接」同宽失衡）；上一帧 bounds 测量（首帧需回退自绘，段内只有文字时文本测量已确定）；换行成多轨（药丸单轨语义分裂）。

## 实现范围
- 新增 `config-ui-gpui/src/segmented.rs`；`config-ui-gpui/src/main.rs` 加 `mod segmented;`。
- `config-ui-gpui/src/pages/selected_action.rs`：`sa_type_card` 的 chip 循环替换为分段控件 + 滚动行。
- `config-ui-gpui/src/theme.rs`：`Palette` 增 `segment_track`/`segment_thumb`，深浅两处赋值，两个访问函数。
- 文档：本文件、`docs/README.md` 索引、`docs/CHANGELOG.md` 一行。
- 不改：`config-ui-reactor` 全部、后缀 token 编辑器、匹配类型弹窗的 `Select`、其他页面。
- 非目标：跨段拖选、方向键 / roving focus、段内图标/徽标。

## 验证（2027-01-02 实跑）
- 单测：`thumb_rect`（空、越界、首段、中间段前缀和）、`segment_width`（最小宽、向上取整），3 passed。
- 闸门：`tools/cargo-gates.ps1 -Project config-ui-gpui -Release -Version 1.0-beta1 -EnvScript config-ui-reactor/env.ps1` → fmt --check / clippy -D warnings / test / release build 全绿；`tools/deploy_panel.ps1 -SkipGates` 同步到生产树 `KeyFlux-compiled`（exe sha256 前缀 `5C2216D7A551C5E2`）。
- 实机（win-pilot，部署后的生产树 exe，深色主题）：
  - 文本特征 5 项 / 文件后缀 6 项分段滑轨正常；点选「磁力链接」「纯文本」药丸到位、文字居中、详情联动切换。
  - 右键文件分组「代码」→ 删除确认 → 确认后 6→5 项、轨道重建、药丸回落首项（未点「保存配置」，生产 `data/config.json` 未写入）。
  - 「＋ 新建匹配类型」新建 3 个 10 字长标签类型，轨道增段正常（8 项）。
  - Win+← 贴靠把窗口压到最小宽 1024 CSS：5 / 6 项两卡不溢出、＋ 紧贴轨道右缘；8 项长标签在最小宽下轨道裁在卡片内边距右缘（溢出成立），＋ 位于滚动区末端。
- 待用户实测确认（win-pilot 当前桌面输入被 observation_required 拦下、任务桌面会话中途断连，两项未能自动化覆盖）：
  - 溢出轨道上的滚轮横向滚动，以及滚动到最右后点击末段与 ＋；
  - 浅色主题下 `segment_track` / `segment_thumb` 观感与文字对比度（`data/ui-prefs.json` 全程未改动）。

## 回滚
只动 `config-ui-gpui`（新文件 + 三个源文件）与三处文档；reactor 与配置零改动；恢复旧 `bin/ui/KeyFlux.Settings.exe` 即回滚。
