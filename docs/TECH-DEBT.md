# 技术债台账

> **用途**：记录「已知但尚未处理」的技术债，避免下次审计重复发现同一个问题。
> **维护**：修掉一项就把该行状态改成「已解决」并注明提交；不要删除历史行。
> **来源**：合并自已删除的 `PARITY-RECHECK-2026-11-30.md` 与 `REPLICATION-AUDIT-2026-11-30.md`
> （原文用 `git log --diff-filter=D -- docs/` 找回），并逐项核实到 2026-12-03 的实际代码状态；
> 2027-01-01 增补 winsafe 迁移降级条目（TD-02..TD-07）。已闭环的项未收录。

---

## 1. 未解决

| ID | 问题 | 影响 | 现状证据 |
|---|---|---|---|
| TD-01 | `Monitor.ahk` 色彩校准未移植（原 AHK 源已随 2026-12-01 退场删除）：对比度、Gamma Ramp、RGB Drive/Gain（12 个方法）、显示区尺寸位置（4 个方法） | **当前用户不可见** —— 生产配置对这些能力的引用为 0（实测搜 `对比度`/`gamma`/`RGB`/`校准` 均 0 次）。但将来要加「调对比度」这类热键时无从接 | `kf-engine/src/brightness.rs` 只覆盖亮度读写；全仓搜 `SetDeviceGammaRamp` 零命中（2026-12-19 复核） |
| TD-02 | **外接显示器亮度不可用**：winsafe 全量迁移（`c4312f3`）删除 DDC/CI 路径，仅剩 WMI（只覆盖内置屏）；`ddc-hi 0.4.1`（MIT，2021-11 后停更、pre-1.0）不适合引入 | 外接屏无亮度调节 | `kf-engine/src/brightness.rs` 仅 WMI 路径；记录见 `docs/design/2027-01-01-winsafe-migration.md`「明确功能差异/降级」 |
| TD-03 | **逐应用音频会话与音量面板移除**：`SoundControl` / `MuteActiveApp` 恒 `is_implemented=false` | 音量热键不可用（winsafe 0.0.29 无 `IAudioSessionManager2` 安全封装） | `kf-core/src/sysaction.rs:298-299`；`docs/design/2027-01-01-winsafe-migration.md` |
| TD-04 | **文件预览与图标降级**：COM `IPreviewHandler` 外部预览改为可读降级提示；Shell 缩略图/系统关联图标移除（仅 `.ico` 与 PE 内嵌图标） | 非图片类预览与关联图标能力下降 | `kf-engine/src/previewwin/`、`command-input/src/win/shell_icon.rs`；迁移文档「明确功能差异/降级」 |
| TD-05 | **`ToUnicodeEx` 移除**：`keychar` 改 `MapVirtualKey(VK_TO_CHAR)` + Shift/CapsLock 近似，非美式布局 AltGr 有偏差 | 非 US 布局字符输入可能不符 | `kf-core/src/keychar.rs`（以代码现状为准）；迁移文档同节 |
| TD-06 | **视觉降级**：`dwmround` 圆角删除（降级直角）；`set_window_dark_mode` 恒 `false` | 窗口圆角与暗色标题栏缺失 | `kf-win/src/window.rs:126`；迁移文档同节 |
| TD-07 | **交互/时序降级**：外部窗口关闭/移动改「置前+Alt+F4 / 模拟拖动 20px」；`dialoginspector` 跨进程地址栏降级 `GetWindowText`；`window_picker` 提交改 `WM_TIMER` tick、光标仅恢复 `OCR_NORMAL`；`quickswitchoverlay` 鼠标离开 30ms 轮询；`read_back_pixels` 改桌面抓取；`timeBeginPeriod/timeEndPeriod` 删除（默认 15.6ms tick）；`QueryFullProcessImageName` 受 winsafe `MAX_PATH+1` 限制；翻译窗无原生 EDIT（不支持拖动选择/撤销/内部滚动）；命令框文本渲染抗锯齿与旧 GDI 有细微差异 | 行为与旧版有可感知差异（逐项见迁移文档） | `kf-engine/src/winexec.rs`、`window_picker`、`quickswitchoverlay.rs`、`translatewin/`；`docs/design/2027-01-01-winsafe-migration.md`「明确功能差异/降级」 |

---

## 2. 有意的未移植（不是债，不需要处理）

记录在这里的唯一目的：**下次审计不要再把它们当新缺口重报**。
2026-11-30 那次就重复报过一次。

| ID | 内容 | 为什么不处理 |
|---|---|---|
| TD-N1 | `type7` 三个函数未实现：`changeTextStyle` / `WrapSelectedText` / `PasteToPrograms` | 生产 `config.json` 中这三个名字出现 **0 次**，是历史 AHK 侧死代码（AHK 源已删），无配置入口能触达。`kf-core/src` 搜三名字零命中 |
| TD-N2 | `type7` 的 `InsertSpaceBetweenZHAndEn` 有实现但生产未使用 | 同上（历史 AHK 侧，已删），生产配置 0 次。实现保留是因为 valueID 29 会调它 |

---

## 3. 已解决（留档，避免重复排查）

| ID | 问题 | 解决方式 | 证据 |
|---|---|---|---|
| TD-S1 | `CompleteProgramPath` 四级路径补全曾缺第 ③（PATH）与第 ④（App Paths 注册表）级 | 新增 `kf-core/src/programpath.rs`，四级顺序照抄 AHK；`runenv.rs` 改为调用它 | `kf-core/src/programpath.rs` 含 `ProgramSource::AppPaths` 与对应测试 |
| TD-S2 | `DialogInspector` 跳转时缺 `SendText` 后的 80ms 等待 —— 会在路径未输完时发 Enter，落到错误目录 | 补 `sleep_ms(80)`，注释标注历史来源 `DialogInspector.ahk:187`（AHK 已删） | `kf-engine/src/dialoginspector.rs`；`CONTRACTS.md` DI-01 已登记 |
| TD-S3 | 提示窗位置不夹紧，鼠标贴屏幕右下角时窗口跑出屏幕 | `place_near` 夹紧到屏幕内 | `CONTRACTS.md` ST-05 已登记 |
| TD-S4 | 亮度切显示器：**AHK 原实现有越界 bug** —— `currentIndex` 从 1 起、`monCount` 是数量，当 `currentIndex == monCount`（已在最后一个）时条件仍成立，索引变成 `monCount + 1` 读越界元素。且到头就停，用户以为按键坏了 | 改为取模循环：索引恒在 `[0, count)` 内，两个键能遍历全部显示器。**这是有意不照抄**，不是遗漏 | `kf-core/src/brightness.rs` 的 `next_monitor`/`prev_monitor` 文档写明理由；`CONTRACTS.md` HK-23 已登记 |

---

## 4. 方法论教训

来自 `REPLICATION-AUDIT-2026-11-30.md` 的 §0，值得保留：

> 「每一行代码都是复刻」在**结构上不可能成立**。AHK 版 67 文件 / 12,502 行
> （历史统计，AHK 源码已随 2026-12-01 退场删除），
> Rust 版三个核心 crate 138 文件 / 66,855 行，行数比 5.3 倍 —— 多出来的是单元测试、
> 类型定义、文档注释，以及 AHK 无法表达的东西（借用检查、显式错误类型、平台层抽象）。
>
> **更有意义的问法是**：「行为语义是否一致，偏离是否都有记录且不会引入 AHK 没有的 bug」。

同一次审计还发现：**审计只找函数名会漏判**。
`CompleteProgramPath` 这个名字在 Rust 侧不存在时，审计误判成「有等价物」，
实际当时只对了四级里的一级。判据应当看**行为**，不是看名字。
