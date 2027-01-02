# 模式名行内编辑占位文案与宽度修复（2027-01-02）

## 目标

键盘模式页页头进入模式名行内编辑后，把前缀草稿全部删除时，灰色占位文字改为「请输入」，且三个字在页头与侧栏都完整显示。现状是灰色「模式名称」被输入框裁切，只剩「模」与半个「式」。

## 根因

- 占位文案写死在 `config-ui-gpui/src/app.rs::rename_input` 的 `input_ex(..., "模式名称", ...)`（4 字）。
- 输入框宽度由 `rename_input_width` 按草稿实测文本宽度 + 8px 计算：草稿为空时 measured = 0，被钳到最小宽（页头 24px、侧栏 20px）。
- 页头字号 20px，24px 只放得下约 1 个字，所以占位词被容器裁切；侧栏 13px / 20px 同样会裁。
- gpui-base 输入框空文本时占位行不进入横向滚动范围（`gpui-base-1.0.0/src/input/base/element.rs:4429`），宽度完全取决于外部 `.w()`。

## 决策（ADR-lite）

- `RENAME_PLACEHOLDER = "请输入"` 作为页头/侧栏共用 `rename` 实体的占位文案。
- `rename_width_text(text)`：草稿为空时返回占位文案，否则返回草稿原文；`rename_input_width` 对返回文案按调用方字号（页头 20 / 侧栏 13，SEMIBOLD MiSans）`layout_line` 实测 + 8px 余量，仍钳在 `[24, 360]`（页头）与 `[20, 100]`（侧栏）。
  - 20px「请输入」约 60px + 8px；13px 约 39px + 8px，均在各自上限内，能覆盖占位字宽与空文本光标位置。
  - 非空草稿行为不变，仍按草稿实测；只在空草稿时让输入框宽于最小宽，保证占位词完整。
- 备选与否决：
  - 只抬高 `min_width`：无字宽依据，换字体/缩放仍可能裁，且非空草稿会突变宽度。
  - 保留「模式名称」只加宽：不符合「改成请输入」的文案要求。
  - 空草稿时改渲染静态灰字 div：会失去 Input 的焦点/光标/输入态，改动面大，不采用。

## 改动范围

- `config-ui-gpui/src/app.rs`：新增 `RENAME_PLACEHOLDER`、`rename_width_text`；`rename_input_width` 改测占位文案；`rename_input` 占位改用常量；新增单测 `rename_width_measures_placeholder_when_draft_is_empty`。
- `config-ui-gpui/src/pages/keymap.rs` 不改：页头继续以 `self.shell.rename_text` + 20px 调 `rename_input_width`，空草稿自动变宽。
- 文档：本文件、`docs/README.md` 索引、`docs/CHANGELOG.md` 一行。

## 验证

- `tools/cargo-gates.ps1 -Project config-ui-gpui -Release -Version 1.0-beta1 -EnvScript config-ui-reactor/env.ps1`：fmt --all --check / clippy --all-targets -D warnings / cargo test（4 passed）/ release build 全过；产物 sha256 前缀 `D0565240D9D18747`。
- `devtools check-docs`：OK（设计文档已入 `docs/README.md` 索引）。
- 字宽核对：`MiSans-Semibold.ttf` 中「请 / 输 / 入」advance 均为 1000/1000 em ⇒ 页头 20px 实测 60px + 8 = 68px（旧最小宽 24px），侧栏 13px 实测 39px + 8 = 47px（旧最小宽 20px），均在钳制区间内且宽于三字，不再被裁。
- 实机截图未完成：win-pilot 任务桌面报 `task_desktop_orphan_session`（残留 Windows 子会话 10），恢复需管理员执行 `logoff 10` 后重启任务桌面；按技能约束不回落主桌面。

## 回滚

纯 UI 改动、不改配置格式；回滚对应提交或旧 `KeyFlux.Settings.exe` 即可。
