# 审计编号索引（T9 / HK / SA / ESE）

> **历史索引**（2026-12-06 精简版）：原文件是旧实现↔Rust 全量对照审计（221 KB）。
> 旧实现已全部移除，长篇对照不再维护，但**编号仍被代码注释引用**，
> 所以保留编号 → 症状的映射。
>
> 查某个编号的含义就在这里找。原分册（docs/parity-audit/）已删除。

## T1（7 条）

| 编号 | 问题 |
|---|---|
| T1-01 | `ActivateOrRun` 丢 4 个参数（workingDir / runAsAdmin / detectHiddenWindow / runInBackground） |
| T1-02 | 托盘导航唤起缺失 |
| T1-03 | 最后兜底等待用 `win_match` 而非进程名 |
| T1-04 | `RunPrograms` 的「先显示桌面」「失败还原焦点」缺失 |
| T1-05 | 空 `{selected}` 展开：旧实现 传 `-d ""`（wt.exe 会立刻退出），Rust 丢掉该参数 |
| T1-06 | `{selected}` 的 URL 编码分支缺失 |
| T1-07 | `runInBackground` 的 `Hide` 语义缺失 |

## T2（5 条）

| 编号 | 问题 |
|---|---|
| T2-01 | `SoundControl` 无面板 |
| T2-02 | `BrightnessControl` 无面板 |
| T2-03 | `CopySelectedAsPlainText` 无用户提示 |
| T2-04 | `MuteActiveApp` 三态提示丢失 |
| T2-05 | 重启带了强制标志 |

## T3（6 条）

| 编号 | 问题 |
|---|---|
| T3-01 | `TaskSwitch` 在 `sends_system_hotkey` 里缺分支：按 CapsLock+e 切换窗口报 not implemented（代码注释引用最多的一条） |
| T3-03 | `MakeWindowDraggable` 不还原最大化窗口 |
| T3-04 | `CenterAndResizeWindow` 无 DPI 上下文切换 |
| T3-05 | `SmartClose` 的 VS 判定被放宽 |
| T3-06 | `LoopRelatedWindows` 对 explorer 不按类过滤 |
| T3-07 | `SetWindowPositionAndSize` 在旧实现侧无调用方 |

## T4（10 条）

| 编号 | 问题 |
|---|---|
| T4-01 | 鼠标慢速档整套缺失 |
| T4-02 | 鼠标移动双倍位移：按一次 `*i` 移动 220px 而非 110px，微调失控 |
| T4-03 | 鼠标模式状态机未移植 |
| T4-04 | `MoveMouseToCaret` 取光标的方式不同 |
| T4-05 | `MoveMouseToCaret` 失败无回退 |
| T4-06 | `MoveMouseToCaret` 无平滑移动 |
| T4-07 | 鼠标提示窗缺失 |
| T4-08 | 滚轮键无法作为热键；`Device::Mouse` 的键一律被跳过 |
| T4-09 | 鼠标键作为模式引导键不支持 |
| T4-10 | 慢速档与快速档参数来源是常量而非配置 |

## T5（4 条）

| 编号 | 问题 |
|---|---|
| T5-01 | 修饰键 remap 未特判（高危） |
| T5-02 | remap 恒加 `{blind}{}` |
| T5-03 | `singlePress` 的 remap 退化未实现 |
| T5-04 | `RemapInHotIf` 未移植 |

## T6（2 条）

| 编号 | 问题 |
|---|---|
| T6-01 | 按住类动作（HoldShift/Ctrl/Alt/Win）执行后修饰键永久按下，之后所有按键都带修饰符，系统近乎不可用 |
| T6-02 | `ahk:` 行语法缺失 |

## T7（2 条）

| 编号 | 问题 |
|---|---|
| T7-01 | `changeTextStyle` / `WrapSelectedText` 无调用方 |
| T7-02 | 中英加空格：空内容时 Rust 不写回（旧实现写空串） |

## T8（2 条）

| 编号 | 问题 |
|---|---|
| T8-01 | 内联 旧实现 代码只识别 4 种 |
| T8-02 | 「借 AutoHotkey64.exe 跑脚本」被重写成内建 |

## T9（3 条）

| 编号 | 问题 |
|---|---|
| T9-01 | 插件动作 `actionId` 字段整体缺失（高危） |
| T9-02 | `ToggleCapslock` 缺 Alt 特判 |
| T9-03 | `EnterSemicolonAbbr` 的参数与收尾语义缺失 |

## HK（35 条）

| 编号 | 问题 |
|---|---|
| HK-01 | 候选备注（`abbr-hints.gen.txt` 侧车）—— **2026-12-13 该侧车已整体删除**：生成端早已不存在，备注改由动作的 `comment` 提供（面板落盘前消解 `label:N`） |
| HK-02 | TaskSwitchKeymap 完全缺失（Alt+Tab 联动解锁） |
| HK-03 | 候选列表键盘导航（↑↓）+ 回车执行 + 高亮同步（0x407）+ 鼠标点选/悬停回推（0x409） |
| HK-04 | 鼠标模式「按任意键退出」+ `exit_and_forward` 生产未接线 |
| HK-05 | `_handleDelay` 的取消分支语义不同：旧实现 一次补发两个键，Rust 分两个变体且顺序可能反 |
| HK-06 | 旧实现 的 `DisabledAt`（按窗口组禁用整个 KeyFlux）未实现 |
| HK-07 | `conditionType` 窗口守卫在生产路径无消费 |
| HK-08 | 会话结束后把前台还给原窗口（`ActivateBackend`） |
| HK-09 | `MouseToActiveWindowCenter` 兜底缺失 |
| HK-10 | 终止字符补投（`EchoTerminalChar`）与透传形态 |
| HK-11 | 透传形态（PassThrough）整体不可达 + `UnlockForSearch` 零调用 |
| HK-12 | `MinimizeWindow` 缺 Rainmeter 特判 |
| HK-13 | `NotActiveWin`/`IsDesktop` 前置判定缺失 |
| HK-14 | `IsShellWindow` 的 8 类壳窗口排除完全缺失 |
| HK-15 | `ActivateDesktop`（先让出焦点）缺失 |
| HK-16 | `run_in_background` 与 `admin` 两个动作字段零消费 |
| HK-17 | `detectHiddenWindow` 零消费 |
| HK-18 | `CommandInputHooks` provider 派发链（插件扩展点） |
| HK-19 | 托盘左键：旧实现 是 `ClickCount=1` 的默认项，Rust 硬编码 TogglePause |
| HK-20 | 托盘图标 `logo2.ico`（暂停态换图标）缺失 |
| HK-21 | `KeyFluxExit` 的收尾（杀命令框 + 复位 IME）缺失 |
| HK-22 | DDC/CI 后端是空实现，且 `BrightnessControl` 动作只列举不调节 |
| HK-23 | 亮度 next/prev 显示器语义被有意改为循环 |
| HK-24 | `SetWindowPositionAndSize` 的 `default` 尺寸回填缺失 |
| HK-25 | 模糊 `Resolve` 委托（会话结束后对完整输入做容错） |
| HK-26 | 任一动作线程 panic 会静默死掉，用户看到「某热键突然永久失效」，日志零线索 |
| HK-27 | `leader_wildcard` 解析出来但从未消费 —— F 模式的裸 `f` 语义失真 |
| HK-28 | `translation` 模块有 100+ 文案但本域零消费 |
| HK-29 | `SoundControl` 动作语义被改为「列举音频会话」 |
| HK-30 | `MuteActiveApp` 的返回值语义丢失（三态 → 二态） |
| HK-31 | `CopySelectedAsPlainText` 的失败分支不提示 |
| HK-32 | `MaximizeWindow` 丢失 toggle 语义（只最大化、不还原） |
| HK-33 | `MakeWindowDraggable` 的还原判据不同 |
| HK-34 | `RealHost::call` 的两个宿主函数是纯打印桩（DEAD） |
| HK-35 | `Launcher.ahk` 的引导职责在 Rust 侧无代码对应（架构上已被计划任务取代） |

## SA（24 条）

| 编号 | 问题 |
|---|---|
| SA-01 | `_Execute` 只实现 4/11 种 action（高危） |
| SA-02 | `Program Files` 下的文件打不开（多文件路径不加引号） |
| SA-03 | 菜单执行时传空 `selected`（高危） |
| SA-04 | 菜单期间不 `Suspend`、不停用主热键 |
| SA-05 | 重复按主键取消菜单缺失 |
| SA-06 | 菜单窗参数硬编码，`MENU_TIP_PARAMS` 零引用 |
| SA-07 | N 键链式热键完全不可用 |
| SA-08 | 设置面板「▶ 示例播放」缺失 |
| SA-09 | 选中动作主热键无 `S`（suspend 免疫）标记 |
| SA-10 | 菜单路径不发 `selection_action` 事件 |
| SA-11 | 多文件后缀匹配只看第一行 |
| SA-12 | 自定义匹配类型 `type:<id>` 缺失 |
| SA-13 | `open_bilibili` 硬编码 vs 行为包展开 |
| SA-14 | 处理器的 `UserNotice` 被当成功吞掉 |
| SA-15 | `RunScriptWithSelected` 完全缺失 |
| SA-16 | `ToAHKString` 转义换行（有意修正） |
| SA-17 | 首行/逐行拆分去 CR（有意修正） |
| SA-18 | 取选中内容的等待上限不同 |
| SA-19 | `search` 行为的 URL 编码缺失（`NormalizeForSearch` 未移植） |
| SA-20 | 菜单序号来源不同：生成端算好的 key vs 数组下标 |
| SA-21 | 菜单条目显示名回退口径不同 |
| SA-22 | 菜单淡出的「被顶替补执行」在 engine 侧未接线 |
| SA-23 | 选中动作菜单的 key 越界处理口径不同 |
| SA-24 | 菜单期间键盘接管方式不同（吞键 vs InputHook 白名单） |

## ESE（18 条）

| 编号 | 问题 |
|---|---|
| ESE-01 | 结果上限 1000（旧实现 已改为 50） |
| ESE-02 | 选中文件名按空格 → 旧实现 立刻用该文件名搜索；Rust 得到空检索词，什么都不出 |
| ESE-03 | 捕获锁 |
| ESE-04 | Everything 未运行时的静默拉起 |
| ESE-05 | es-cli 通道的排序对齐 |
| ESE-06 | 0x40C 桥的排序属性 |
| ESE-07 | 检索词归一 |
| ESE-08 | es.exe 退出码语义 |
| ESE-09 | 目录判定与尾部反斜杠 |
| ESE-10 | 打开选中项的守卫链 |
| ESE-11 | 打开方式 |
| ESE-12 | 命令框鼠标点选/悬停回推（0x409） |
| ESE-13 | Esc 语义 |
| ESE-14 | IME 组合态判定（0x405） |
| ESE-15 | 预热（Prewarm） |
| ESE-16 | 检索词轮询频率 |
| ESE-17 | 空结果/失败时收起列表 |
| ESE-18 | 错误提示行与文案表 |
