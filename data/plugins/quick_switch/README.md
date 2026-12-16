# quick_switch —— QuickSwitch 插件

文件对话框出现时自动收集最近使用的文件夹，提供一键跳转与候选浮层。
当前为**内置 Rust 入口**（`kind = builtin`，`func = QuickSwitchMain`），
实现位于 `kf-core/src/quickswitch/`（历史与排序）与 `kf-engine/src/`
（`quickswitchui.rs` 状态机、`quickswitchpoll.rs` 轮询、`quickswitchoverlay.rs` 浮层、
`folderdirs.rs` 资源管理器目录、`dialoginspector.rs` 对话框跳转）。

## 动作

| id | 说明 |
|---|---|
| `goto` | 在文件对话框内跳到推荐排序第一条（排除前缀、不存在目录与当前目录） |
| `clear_history` | 清空 `data/quickswitch/history.tsv` |
| `show` | 显示快速切换浮层（主循环消费请求） |

## 设置（`data/plugin-settings.json` 的 `quick_switch:*`）

| key | 默认 | 说明 |
|---|---|---|
| `collectEnabled` | true | 关闭后不自动收集、不弹浮层、不自动跳转；手动 `show`/`goto` 仍可用 |
| `autoShow` | true | 对话框出现时自动显示浮层 |
| `autoJumpOpen` | true | 打开型对话框自动跳到上次目录 |
| `autoJumpSave` | false | 保存型对话框自动跳（默认关，避免误存到别处） |
| `pollIntervalMs` | 800 | 轮询间隔（毫秒，最小 50）；前台变化另由 WinEvent 钩子即时触发 |
| `maxHistory` | 200 | 历史条数上限（自动记录、点选、`goto` 共用） |
| `overlayRows` | 8 | 浮层候选行数 |
| `overlayRowsCompact` | 4 | 空间不足时的候选行数 |
| `excludedPrefixes` | 空 | 每行一个路径前缀；匹配目录不收集、不展示、不自动跳转 |
| `favorites` | 空 | 每行一个目录路径；收藏项置顶显示（`★`） |

## 行为说明

- **历史自动积累**：对话框出现时的当前目录、资源管理器目录变化（同窗口导航也算）、
  自动跳转成功、浮层点选、`goto` 成功都会写入 `history.tsv`；大小写不敏感去重，
  不存在的目录在展示前被过滤。
- **候选排序**：收藏置顶，其次是当前已打开的 Explorer 文件夹（`▸`），
  其余按推荐分（最近性半衰期 3 天 + 频率 + 当前 Explorer 目录加权）。
- **浮层**：`WS_EX_NOACTIVATE` 不抢对话框焦点，鼠标点选跳转；
  点选/跳转后复位状态，同一对话框内可再次弹出；空候选不会死循环重试。
- **本地化**：相对时间与提示文案跟随 `options.language`（空串回退系统 UI 语言），
  行尾计数用语言中性的 `×N`。
- **停用**：面板插件页把插件加入 `options.plugins.disabled` 后，引擎跳过加载与自动轮询。
- **不提供**：浮层内搜索框/全盘文件夹搜索、未激活浮层的键盘导航（会与对话框原生按键冲突）、
  收藏/历史标签页、排序模式切换 —— 这些按 KeyFlux 的定位与成本评估后不做。
- 历史文件：`data/quickswitch/history.tsv`（TSV：路径、次数、最后访问 Unix 秒）。
