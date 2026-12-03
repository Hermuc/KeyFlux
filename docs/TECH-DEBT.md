# 技术债台账

> **用途**：记录「已知但尚未处理」的技术债，避免下次审计重复发现同一个问题。
> **维护**：修掉一项就把该行状态改成「已解决」并注明提交；不要删除历史行。
> **来源**：合并自 `PARITY-RECHECK-2026-11-30.md` 与 `REPLICATION-AUDIT-2026-11-30.md`，
> 并逐项核实到 2026-12-03 的实际代码状态。已闭环的项未收录。

---

## 1. 未解决

| ID | 问题 | 影响 | 现状证据 |
|---|---|---|---|
| TD-01 | `Monitor.ahk` 色彩校准未移植：对比度、Gamma Ramp、RGB Drive/Gain（12 个方法）、显示区尺寸位置（4 个方法） | **当前用户不可见** —— 生产配置对这些能力的引用为 0。但将来要加「调对比度」这类热键时无从接 | `kf-engine/src/brightness.rs` 只覆盖亮度读写；全仓搜 `SetDeviceGammaRamp` 零命中 |
| TD-02 | `type7` 三个函数未实现：`changeTextStyle` / `WrapSelectedText` / `PasteToPrograms` | **不构成缺口** —— 生产 `config.json` 中这三个名字出现 0 次，是 AHK 侧死代码，无配置入口能触达 | `kf-core/src` 搜三名字零命中；生产配置实测各 0 次 |
| TD-03 | `type7` 的 `InsertSpaceBetweenZHAndEn` 有实现但生产未使用 | 同上，无用户可见影响 | `kf-core/src/selection.rs` 有实现；生产配置 0 次 |

> TD-02 / TD-03 严格说不是「债」而是「**有意的未移植**」。
> 保留记录是为了下次审计不再把它们当新缺口重报 —— 2026-11-30 那次就重复报过一次。

---

## 2. 已解决（留档，避免重复排查）

| ID | 问题 | 解决方式 | 证据 |
|---|---|---|---|
| TD-S1 | `CompleteProgramPath` 四级路径补全曾缺第 ③（PATH）与第 ④（App Paths 注册表）级 | 新增 `kf-engine/src/programpath.rs`，四级顺序照抄 AHK；`runenv.rs` 改为调用它 | `programpath.rs` 含 `ProgramSource::AppPaths` 与对应测试 |
| TD-S2 | `DialogInspector` 跳转时缺 `SendText` 后的 80ms 等待 —— 会在路径未输完时发 Enter，落到错误目录 | 补 `sleep_ms(80)`，注释标注来源 `DialogInspector.ahk:187` | `dialoginspector.rs:547`；`CONTRACTS.md` DI-01 已登记 |
| TD-S3 | 提示窗位置不夹紧，鼠标贴屏幕右下角时窗口跑出屏幕 | `place_near` 夹紧到屏幕内 | `CONTRACTS.md` ST-05 已登记 |
| TD-S4 | 亮度切显示器用取模循环，AHK 是到头就停 | `next_monitor` / `prev_monitor` 改为取模循环 | `CONTRACTS.md:1111` HK-23 已登记 |

---

## 3. 方法论教训

来自 `REPLICATION-AUDIT-2026-11-30.md` 的 §0，值得保留：

> 「每一行代码都是复刻」在**结构上不可能成立**。AHK 版 67 文件 / 12,502 行，
> Rust 版三个核心 crate 138 文件 / 66,855 行，行数比 5.3 倍 —— 多出来的是单元测试、
> 类型定义、文档注释，以及 AHK 无法表达的东西（借用检查、显式错误类型、平台层抽象）。
>
> **更有意义的问法是**：「行为语义是否一致，偏离是否都有记录且不会引入 AHK 没有的 bug」。

同一次审计还发现：**审计只找函数名会漏判**。
`CompleteProgramPath` 这个名字在 Rust 侧不存在时，审计误判成「有等价物」，
实际当时只对了四级里的一级。判据应当看**行为**，不是看名字。
