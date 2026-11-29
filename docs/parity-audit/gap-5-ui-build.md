# 命令框 exe + 设置端 + 构建部署链 —— AHK ↔ Rust 一一对应审计

> 域：命令框协议 0x401-0x40C / 渲染 / 搜索桥 KFM1 / 设置面板 / Makefile 与部署链
> 方法：逐条读两侧实现源码，证据一律给「文件:行号」。只读，未构建、未部署。
> 判据：**一一对应**（MISSING / SEMANTIC / EXTRA / DEAD），不回答"有没有实现"（那是 docs/GAP-AUDIT.md 的口径）。

| ID | 功能点 | AHK 位置 | Rust 位置 | 类型 | 影响 | 建议改法 | 风险 |
|---|---|---|---|---|---|---|---|
| CB-01 | 0x409 结果行回推（鼠标点选 / 悬停） | `bin/lib/core/ResultList.ahk:41,90-92,181-188,222-224`（wParam=A_ScriptHwnd）；`bin/lib/commands/AbbrSuggest.ahk:211-218`（OnRow）；`plugins/examples/everything_search/src/EverythingResults.ahk:30,41,96` | `kf-engine/src/commandbox.rs:169-191`（`Some(WPARAM(0))` @186）；`command-input/src/win/wndproc.rs:434-438`（notify_target = wParam）；`wndproc.rs:321-334`（notify_engine 目标为 0 时静默丢弃）；`kf-engine/src/commandbox.rs` **无 0x0409 常量**（grep `NOTIFY\|0x409` 零命中） | MISSING | 命令框把回推目标记成 0 → 鼠标点选/悬停结果行**完全无反应**，只能靠 ↑↓/回车。AHK 版点一下就打开 | `commandbox.rs` 增 `pub const APP_RESULTS_NOTIFY: u32 = 0x0409;`；`post_results` 改为 `SendMessageW(hwnd, WM_COPYDATA, Some(WPARAM(engine_hwnd)), ...)` 传入真实引擎窗口（message-only 窗口或 tray hwnd）；主循环 `PeekMessage` 分派 0x0409 → 转 `esearchcmd` / 候选层 | 需要引擎有可收消息的窗口；tray 窗口在独立线程，跨线程 PostMessage 安全，但行号回调要路由回主循环 |
| CB-02 | 搜索徽标 0x40A 的 wParam | `plugins/examples/everything_search/src/EverythingHost.ahk:43,117-128`（wParam = BADGE_MAGNIFIER = 1） | `kf-engine/src/esearchcmd.rs:91`（`post(APP_BADGE_SHOW, 0, 0)`）；`command-input/src/badge.rs:21-23`（只认 1）；`win/wndproc.rs:199-208`（未注册编号忽略）；`render.rs:36-42` + `win/backend_gdi.rs:689-701`（search_mode 由 badge 推导） | SEMANTIC | `is_known(0)=false` ⇒ 徽标不画；且 `search_mode = badge.is_some()` ⇒ 搜索态小字号(30 DIP)/紧字距(2.0 格)/文字变浅**全部不生效**，搜索时查询区仍是常态大字 | `esearchcmd.rs:91` 改 `post(APP_BADGE_SHOW, BADGE_MAGNIFIER as usize, 0)`，并在 `commandbox.rs` 增 `pub const BADGE_MAGNIFIER: u32 = 1;`（与 `badge.rs:18` 同值） | 极低。但 search_mode 一旦真为真，查询区字变小 —— 这正是 AHK 版行为，用户会看到视觉变化 |
| CB-03 | 候选列表默认高亮 + ↑↓/回车选择 | `bin/lib/commands/AbbrSuggest.ahk:130-131`（Index:=1；`Show(..., 1, STYLE_INLINE)`）、`:175-198`（OnKey ↑↓/回车）、`:211-218`（OnRow）、`:224-235`（Move） | `kf-engine/src/main.rs:2284,2318`（`candidates_to_payload(&cands, -1)`）；`kf-core/src/session.rs:184-187`（Suggest 只回 ShowCandidates）；`kf-core/src/abbrsuggest.rs` 无 index 概念 | MISSING | 候选首行不亮；↑↓ 在缩写会话里毫无作用（钩子放行给命令框，而命令框 `wndproc` 只处理鼠标三消息、无 WM_KEYDOWN 分支）；回车也不执行高亮候选 —— 候选层只能"看"不能"选" | `kf-core/src/session.rs` 增 `suggest_index: usize` + `move_suggest(delta)`；`main.rs` 在 0x26/0x28 分支（esearch 未活跃时）调用并 `post(APP_RESULTS_SELECT, idx, 0)`；载荷初值改 0 | 方向键当前被放行给命令框，改引擎处理不会双触发；但要确认 CapsLock 模式的 ↑↓ 子热键不被误触发 |
| CB-04 | 候选词显示大小写 | `AbbrSuggest.ahk:142-155`（`_ViewOf` → `StrUpper`） | `kf-core/src/resultpayload.rs:106-118`（title = c.command 原样）；`kf-engine/src/main.rs:1144-1148` | SEMANTIC | AHK 版候选显示 `CW`/`MD`（与查询区 CharUpperW 大写一致）；Rust 显示 `cw`/`md`，同一框内两种大小写观感不一致 | `resultpayload.rs` 的 `candidates_to_payload` 里 `title: c.command.to_uppercase()`（或 main.rs 推载荷前做 view 副本，保持 `Items` 原样供查表） | 低。执行仍用原始小写查表（Item 只用于显示） |
| CB-05 | 候选备注（abbr-hints 侧车） | `bin/lib/core/AbbrHints.ahk:27-59`（读 `bin/abbr-hints.gen.txt`）；`AbbrSuggest.ahk:81`（`AbbrHints.Note`） | `kf-engine/src/main.rs:1147`（`note: String::new()`）；`config-ui-reactor/src/generator/scripts.rs:62-66`（`include_ahk=false` 不再写侧车）；kf-engine 全仓 grep `abbr-hints\|AbbrHints` **零命中** | MISSING | 候选列表右侧备注列永远空白（AHK 版显示"关闭窗口"等中文说明），单行版式退化成一列光秃秃的命令名 | kf-engine 增 `abbrhints.rs`：启动读 `<config 同级>/abbr-hints.gen.txt`（`scope\tabbr\tzh\ten`），按 `GetUserDefaultUILanguage` 低 10 位 ∈ {0x04,0x08,0x0C,0x10,0x14,0x7C} 判中文取列；`build_abbr_tables` 填 note；`scripts.rs` 让部署树 GenerateAHK 也写侧车 | 侧车路径必须与 config.json 同级对齐（AHK 是 `A_ScriptDir`=bin）；写错目录等于静默空表 |
| CB-06 | 会话结束归还前台 | `bin/lib/actions/builtins/type9_keyflux.ahk:79,96,131`（`ActivateBackend`）；`bin/lib/core/CommandInputHooks.ahk:113-124` | `kf-core/src/session.rs:65,119-124`（`backend_hwnd` 只写不读，全仓无读点） | MISSING | 命令框抢到前台后，Esc/CapsLock 结束会话时**不把前台还回去** —— 焦点留在已隐藏的命令框上，用户下次打字/点击要先手动切窗口 | `commandbox.rs` 增 `restore_foreground(hwnd: isize)`；`main.rs` 在 `take_cancel`/`take_close`/Esc 分支（`main.rs:2141-2166`、`2076-2087`）调它；`session.rs` 增 `pub fn backend_hwnd(&self) -> Option<isize>` | Deliver 形态下命令框本不在前台，需照 AHK 的 `WinActive` 前置判断，否则会把用户刚点的窗口抢走 |
| CB-07 | 终止字符补投（EchoTerminalChar） | `type9_keyflux.ahk:59-75`（Match 分支补投）；`bin/lib/core/CommandDisplay.ahk:122-127` | `kf-core/src/echo.rs:176-179`（`echo_terminal_char` 全仓**零生产调用**，只有定义与测试） | MISSING | 若切到 PassThrough（ImeInputHost 生效而 guard 未覆盖），命中缩写那一击的字符不投递 ⇒ 用户看到"最后一个字母不显示" | `main.rs:2338-2347` 的 Pending 分支在设置 `pending_abbr` 前，对 `ch` 调 `echo_terminal_char` 并 post（仅 PassThrough 形态） | Deliver 形态下字符已在 `push_char` 之前投递过（`main.rs:2310`），无脑补会双显 —— 必须限定形态，同 `CommandDisplay.ahk:117-119` |
| CB-08 | 检索词轮询节流 | `plugins/examples/everything_search/src/EverythingSession.ahk:138,202`（SetTimer 40ms） | `kf-core/src/esession.rs:42-43`（`QUERY_SYNC_MS=40` **定义但零消费**）；`kf-engine/src/esearchcmd.rs:114-153`（无节流）；`main.rs:2252-2257` + `2622`（主循环 5ms） | SEMANTIC | 搜索激活期间每 5ms 一次跨进程 `WM_GETTEXT`（SendMessageW），比 AHK 密 8 倍；命令框忙时主循环被阻塞 → 按键延迟、CPU 空转 | `esearchcmd.rs` 增 `static LAST_POLL: AtomicU64`，`esearch_poll` 开头按 `QUERY_SYNC_MS` 早退；或把轮询挪到独立 40ms 定时线程 | 节流后首字符到结果最多晚 40ms（AHK 同样如此），可接受 |
| CB-09 | 结果排序 | 无对应实现（`EverythingSession.ahk:320-353` 只用 `res.items` 原序，排序由 Everything GUI 列决定） | `command-input/src/search/ranking.rs:1-115`；`win/wndproc.rs:506`（`ranking::rank`） | EXTRA | 同一检索词下结果顺序与 AHK 版不同（Rust 按 run_count / 精确度 / 路径深度重排）。习惯"Everything 里第几条"的用户会找不到 | 若要严格一一对应：`wndproc.rs:506` 的 rank 调用加开关（`KF_RANK=0` 关闭）或默认关闭、由设置面板暴露；若保留须登记为有意偏离 | 关闭后首行可能不是最想要的，属体验回退；保留则违反"绝对一一对应" |
| CB-10 | IME 组合态对回车语义 | `EverythingSession.ahk:231-235`（Enter 前 `BoxQueryComposing()`，组合中只消费不打开） | `kf-core/src/esession.rs:226-227`（0x0D → OpenSelected 无条件）；`kf-engine/src/commandbox.rs:137-163`（`is_ime_composing` 只在 `--commandbox ime` 诊断子命令用） | SEMANTIC | 拼音还在组合（未上屏）时按回车，Rust 直接打开当前高亮文件，而不是让 IME 上屏 —— 中文搜索用户每次确认候选词都会误开文件 | `esearchcmd.rs` 的 `handle_esearch_key` 0x0D 分支前插 `if commandbox::is_ime_composing().unwrap_or(false) { return true; }` | 0x405 是同步 SendMessage，但该路径在主循环（非钩子回调）上，可接受；UIPI 失败走 `unwrap_or(false)`，退化为当前行为 |
| CB-11 | 结果行图标提取键（文档与实现不符） | — | `kf-engine/src/searchbridge.rs:234-237` 注释称"命令框按 title 提图标"；实际 `command-input/src/results.rs:17-20` + `win/backend_gdi.rs:951` 用 **subtitle** | DEAD | 无用户可见后果，但注释把下一个改这段的人引向错误字段 | 改注释：图标键是 subtitle（路径），title 是文件名 | 无 |
| CB-12 | 0x404 是否摘除 WS_EX_NOACTIVATE | `plugins/examples/everything_search/src/EverythingHost.ahk:402-420`（"命令框摘除 NOACTIVATE、自取前台+焦点"） | `command-input/src/config.rs:29-31`（文档："摘除 WS_EX_NOACTIVATE + SetForegroundWindow + SetFocus"）；`command-input/src/win/wndproc.rs:381-393`（实现**只**调 `SetForegroundWindow` + `SetFocus`，无 `SetWindowLongPtrW`；注释 @382-384 明确写"不改 WS_EX_NOACTIVATE"） | SEMANTIC | 协议文档承诺的行为未实现。当前靠 `SetFocus` 让 IME 附着，实测可用；但命令框仍是 NOACTIVATE 窗口 ⇒ 点击框体不会把它变前台，且 `SetForegroundWindow` 失败时无任何兜底（与 AHK 的"摘除"语义不同） | 二选一：① 改 `config.rs:29-31` 的文档为"不摘 NOACTIVATE，靠 SetFocus 附着 IME"（与实现对齐，零风险）；② 在 `activate_for_search` 里补 `SetWindowLongPtrW(GWL_EXSTYLE, ex & !WS_EX_NOACTIVATE)`，但**必须**随后重建 `SetWindowRgn`（`wndproc.rs:382-384` 记录过改 ex-style 会重置区域导致 42px 透明边带闪现） | ②有已记录的视觉回归风险（用户报障过边带闪现）；①仅改文档 |
| CB-13 | 命令框内 SetForegroundWindow 无效路径 | — | `command-input/src/win/wndproc.rs:385-393`（`activate_for_search` 里 `SetForegroundWindow(hwnd)`）；引擎侧 `kf-engine/src/commandbox.rs:343-357` 注释已论证"命令框自己调注定被前台锁拒绝，是调用者用错了进程" | DEAD | 无直接用户可见后果（引擎侧 `bring_to_foreground` 兜住了）。但这是**已证伪的代码仍在生产路径上执行**，且它静默失败，将来若有人删掉引擎侧的兜底会立刻退化成"输入不了文字" | 保留 `SetFocus`，删掉 `SetForegroundWindow`（或改为仅在 `GetForegroundWindow()==hwnd` 时才调），并在注释里写明"前台由引擎在钩子回调里抢" | 极低 |
| CB-14 | 渲染后端选择开关 | — | `command-input/src/win/app.rs:176-186`（`CMDINPUT_BACKEND=gdi\|dcomp`，**两个分支都返回 `GdiBackend::new()`**） | DEAD | 无用户可见后果。但环境变量存在即暗示"可切后端"，实际无效；配合 `render.rs:5-7` 的 v2 DComp 规划注释，容易让人以为已经能切 | 删掉 `select_backend` 的环境变量分支（直接 `GdiBackend::new()`），或在 `dcomp` 分支显式 `eprintln!("/!\\  dcomp 后端未实现，回落 gdi")` | 极低 |
| ST-01 | 托盘菜单文案 i18n | `bin/lib/core/translation.ahk:7-79`（`menu_pause`/`menu_exit`/`menu_reload`/`menu_settings`/`menu_window_spy` 双语） | `kf-engine/src/tray.rs:213-217`（硬编码中文"暂停 / 恢复""重新加载配置""设置""退出"） | SEMANTIC | 英文系统上托盘菜单仍是中文（AHK 版会跟着 `A_Language` 切换）；且 AHK 的 `menu_reload`="重启程序"，Rust 写"重新加载配置"——语义不同（AHK 是重启进程） | `tray.rs` 四条文案改走最小 i18n（`GetUserDefaultUILanguage` 或 config 的 `options.language`），键名对齐 `translation.ahk` | 极低 |
| ST-02 | 托盘菜单项与顺序 | `templates/keyflux.tmpl:150-162`（暂停 / 退出 / 重启程序 / 打开设置 / 查看窗口标识符；默认项=pause；ClickCount=1） | `kf-engine/src/tray.rs:213-217`（暂停 / 重新加载 / 设置 / 分隔 / 退出；无 WindowSpy） | MISSING | 缺"查看窗口标识符"；顺序也与 AHK 不同（AHK 第 2 项是退出）。左键单击=暂停两侧一致（`tray.rs:169-171`） | 补 WindowSpy 项（接 `dialoginspector`/`platform::window_picker`），顺序对齐 AHK | 低；WindowSpy 属调试工具，GAP-AUDIT L2 已注明"可保留" |
| BD-01 | 构建链无 kf-engine / kf-core 目标 | `Makefile:82-87`（build 打包 bin）、`Makefile:450-451`（deploy 重启 `KeyFlux.exe`） | `Makefile` 全文无 kf-engine/kf-core 构建或部署目标（grep 仅 `:314`、`:322` 两处注释与 abbr_reconcile）；引擎产物靠手工 `cargo build` | MISSING | `make deploy` 部署并重启的是 AHK 解释器 `KeyFlux.exe`，而计划任务实际跑 `kf-engine.exe`（实测任务 Action = `...\bin\kf-engine.exe --config ...`）⇒ 引擎二进制永远不被 make 更新/校验。实测部署树 `kf-engine.exe` 11/29 16:27 而命令框 16:33，两者不同批 | `Makefile` 增 `kf-engine:` 目标（`cargo build --release --manifest-path kf-engine/Cargo.toml` + `cp target/release/kf-engine.exe bin/`）；`sync-out` 白名单补 `kf-engine.exe`；`deploy` 改 `Start-ScheduledTask -Name KeyFlux` | `Stop-Process -Name KeyFlux` 对 `kf-engine.exe` 不生效（进程名不同），必须先改；计划任务 Highest 启动，重启需权限 |
| BD-02 | 门禁不覆盖 kf-engine / kf-core | `Makefile:304`（check 链）；`tools/cargo-gates.ps1:50`（`-Project` 默认 config-ui-reactor） | `.github/workflows/analyzers.yml:63-72`（只 reactor + command-input）；`Makefile:354-357`（三工程 = reactor / command-input / devtools） | MISSING | 装着全部钩子/执行/插件代码的 kf-engine + kf-core 从不跑 fmt/clippy/test；`make check` 全绿不代表引擎能编译 | `cargo-gates.ps1` 的 `-Project` 增加 `kf-engine`、`kf-core`；`Makefile:304` 依赖追加 `check-engine`；`analyzers.yml` 加两步 | 首次接入大概率立刻红（历史代码未过 clippy -D warnings），需先 `-NoTest` 或分批修 |
| BD-03 | 发布包内容 | `Makefile:73`（`cp KeyFlux.exe`） | `.github/workflows/release.yml:128`（`cp KeyFlux.exe "$FOLDER/"`） | SEMANTIC | 发布包里的 `KeyFlux.exe` 是 `AutoHotkey64.exe` 的副本（1.27 MB），真正的引擎 `kf-engine.exe` 不在包里 —— 用户装完跑的是 AHK 壳 | `release.yml` 增 `cargo build --release --manifest-path kf-engine/Cargo.toml` + `cp kf-engine/target/release/kf-engine.exe "$FOLDER/"`；`KeyFlux.exe` 保留仅作"误报病毒时执行这个.bat"自救资源（GAP-AUDIT.md:201-210 已论证） | 包体 +1.4 MB；若两者同名槽位冲突需先定名 |
| BD-04 | sync-out 的「引擎已停止」守卫 | `Makefile:391`（`Assert-KfEngineStopped`） | `tools/lib/kf-tools.ps1:184-192`（`$Name = @('KeyFlux','KeyFlux-CommandInput')`） | SEMANTIC | 实际运行的引擎进程名是 `kf-engine.exe`（实测计划任务 Action），**不在守卫名单里** ⇒ 引擎运行中跑 `make sync-out` 时 robocopy 会撞上被独占的 `kf-engine.exe`，默认 `/R:1000000 /W:30` 无限重试 = **make 静默卡死**（`Makefile:382-384` 自己记录过这个坑） | `kf-tools.ps1:186` 改为 `@('KeyFlux','KeyFlux-CommandInput','kf-engine')`；`Makefile:451` 的 `Stop-Process -Name` 同步加 `kf-engine` | 极低。但若 `kf-engine.exe` 已被 sync-out 覆盖成新文件，重启需走计划任务 |
| BD-05 | check-freshness 新鲜度门禁范围 | — | `devtools/src/check_freshness.rs:1-15`（默认只查 .gitignore 的构建产物，明确排除 `bin/KeyFlux-CommandInput.exe` 与 `AutoHotkey64.exe`） | MISSING | `kf-engine.exe` / `bin/settings.exe` 之外的引擎产物陈旧不会被拦 —— 实测部署树 `kf-engine.exe`（11/29 16:27）比 `KeyFlux-CommandInput.exe`（16:33）旧 6 分钟，两者不同批，门禁照绿 | `check_freshness.rs` 增 `kf-engine/target/release/kf-engine.exe` → `bin/kf-engine.exe` 一条腿（与 `verify_deploy.rs` 的腿同形） | 低。首次接入会立刻红（当前仓库根根本没有 `bin/kf-engine.exe`），需先补该产物 |
| BD-06 | verify-deploy 双腿校验缺引擎腿 | — | `devtools/src/verify_deploy.rs:112-143`（三条腿 = settings.exe / KeyFlux.Settings.exe / KeyFlux-CommandInput.exe） | MISSING | 引擎二进制「被调包 / 没重建」不会被 `make verify-deploy` 发现 —— 而这正是该门禁存在的理由（`Makefile:453-460` 注释：「每次『部署看着没问题』的误判都是某条腿悄悄变旧」） | `verify_deploy.rs` 的 `legs` 增第 4 条：`kf-engine/target/release/kf-engine.exe` → `bin/kf-engine.exe` | 低；与 BD-05 同批做可共用一条腿定义 |
| BD-07 | 仓库 `bin/KeyFlux-CommandInput.exe` 落后于部署树 | — | 实测：仓库 `bin/KeyFlux-CommandInput.exe` = 310,784 B / 2026-10-31 22:54；部署树同文件 = 370,688 B / 2026-11-29 16:33 | SEMANTIC | `release.yml:105` 打包段是 `cp -r bin` ⇒ **发布包会带 10-31 的旧命令框**（缺 11 月全部修复：候选清空、音效队列、命令框内联列表、排序等）。用户装到的是旧框 | 发版前必跑 `make command-input`（`Makefile:425-428` 正是为此存在，注释已写明「release.yml 不做 command-input 构建」）；建议把它加进 `release.yml` 的打包前步骤而非依赖手工 | 低；`make command-input` 会先跑三道闸门，可能因历史债变红 |
| BD-08 | 仓库与部署树命令框 exe 内容不同 | — | 实测 md5：仓库 `97F841EA78E324C0434D9201523B1D4D`；部署树 `5D785692C048E4A285439DF2BAF3D2CA`（字体两侧一致 `CB7A8300…`） | SEMANTIC | `make sync-out` 用 `/XF KeyFlux-CommandInput.exe` 排除命令框（`Makefile:401`），故部署树那份**永远靠人工复制**。当前两侧已分叉 ⇒ 「仓库 = 源码构建」这条判据对命令框不成立，`verify_deploy` 的 leg C 只查仓库内部一致性、查不到部署树 | 要么在 `sync-out` 里补一条「命令框专用同步」（先 `Stop-Process` 再 robocopy，附 md5 回读），要么在 `deploy` 末尾加断言：两侧 md5 必须相等，不等即红 | 中。`/XF` 是 2026-10-07 为避免「旧副本覆盖部署树」加的，直接删会复发那个事故 —— 应加显式同步步骤而非取消排除 |
| ST-03 | 皮肤 cornerColor / cornerOpacity 无消费方 | `command-input/doc/reference/EverythingQueryEdit.ahk`（全文无 corner 引用，四角不绘制） | `command-input/src/skin.rs:34-35,56-57,130-139`（解析 + 默认值 + 测试断言）；`compose.rs` / `win/backend_gdi.rs` **零消费**（grep `corner_color` 仅 skin.rs）；`config-ui-reactor/src/services/settings.rs:186-195`（设置面板暴露为可编辑字段 753 + 748） | DEAD | 用户在设置面板改「四角颜色/不透明度」后**画面毫无变化**（命令框不画四角，圆角由 `borderRadius` 的 AA 决定）。AHK 版同样不画，但 AHK 侧没有设置入口 —— Rust 把死键暴露给用户 | 二选一：① 设置面板隐藏这两个字段（`SKIN_FIELDS` 去掉，但会破 18 字段契约测试）；② 在 `compose.rs` 的圆角外区域按 `corner_color @corner_opacity` 填充（真做出「四角」语义）。推荐 ①，与 AHK 的 18 键规格保持"解析但不渲染"的原状，同时不误导用户 | ①会改 `SKIN_FIELDS` 长度断言（`settings.rs:402`）与 `skin_contract.rs`，需同批改；②会改变圆角外观 |
| ST-04 | 设置面板「命令字体」源路径 | `bin/lib/core/Functions.ahk`（AHK 侧字体安装由生成期 `InstallCommandFont` 完成） | `config-ui-reactor/src/generator/font.rs`（`install_command_font`，被 `scripts.rs:55` 以 `let _ = ` 丢弃错误） | SEMANTIC | 用户填了不存在的字体路径时，`InstallCommandFont` 返回 Err 被静默丢弃 ⇒ 设置页显示成功、字体没换、命令框仍用旧字体。CHANGELOG 已记录部署树 `commandFont.sourcePath` 指向**已被删除**的文件（`D:/UserData/Downloads/SarasaGothicSC-Reg.w700.ttf`） | `scripts.rs:55` 的 `let _ =` 改为把 Err 落 `logs\engine_error.log` 等价通道，或设置页保存时校验路径存在性并提示 | 低。改成报错会让"字体源缺失"从静默变显式，可能打断现有保存流程（若用户依赖该静默行为） |
| EN-01 | 引擎错误日志通道 | `bin/lib/core/Functions.ahk` 的 `EngineOnError` → `logs\engine_error.log`（`CONTRACTS.md:1018-1024`：全文 `Type/Message/File/Line/Stack` + `Suspend(false)` 复位）；`bin/lib/core/*.ahk` 共 105 处 `EngineLogWarn` 调用 | `kf-engine/src/hooklog.rs:1-44`（内存队列）+ `main.rs:1943-1946`（`println!` + `log.push`）；`log` = `--log` 参数指定的 `kf-engine.log`（实测计划任务传 `--log ...\logs\kf-engine.log`） | SEMANTIC | 没有独立的 `engine_error.log`：所有诊断与正常日志混在 `kf-engine.log` 里，且 `hooklog` 队列上限 64 行、满了直接丢。用户报障时按 AHK 的排查习惯去看 `engine_error.log` 会**找不到文件** | 在 `kf-engine` 增 `errlog` 模块：`KF_ERRLOG` 或固定 `<exe 目录>/../logs/engine_error.log`，把 `hooklog` 里带 `✗` / `!` 前缀的行双写；或统一文档说明"引擎日志只有 kf-engine.log" | 低。双写会让同一条信息出现两处，需明确哪份是权威 |

## 已核对为一致

- 0x401 显示语义：两侧都是「show 音效 → 清空 → 收起列表 → 预绘+重绘 → SetWindowPos」；`protocol.rs:134-147` ≡ `wndproc.rs:589`（AHK 侧由命令框 exe 自身实现，Rust 命令框逐条锁定）
- 0x402 淡出：只隐藏、不清文本、无音效、时长 = 皮肤 `hideAnimationDuration`（`protocol.rs:217-229` / `skin.rs:62` ≡ `CommandInputSkin.tmpl:14` 默认 0.34）
- 0x403 取消：cancel 音效 + 立即隐藏、不清文本（`protocol.rs:230-240`）；引擎侧 `commandbox::cancel()` 与 AHK `CANCEL_COMMAND_INPUT` 同值 0x0403
- WM_CHAR 唯一写入口：`wndproc.rs:595-597` 只取 `wParam & 0xFFFF`；退格 = 0x08 删末码元、空串 no-op 不播音效（`protocol.rs:148-171`），与 `CommandDisplay.ahk:129-157` 的反汇编结论一致
- 退格投递恒开：`echo::echo_backspace()` 无 mode 参数（`echo.rs:192-194`），`main.rs:2275-2289` 投递 + 会话回退双做，与 AHK 的"字符/退格不对称"契约一致
- 0x406 载荷 KFR3 逐字节：`results.rs:258-273`（命令框解码）/ `resultpayload.rs:85-100`（引擎编码）/ `ResultList.ahk:140-174`（AHK 编码）三方头 16 字节 + 项布局一致；KFR2 仍接收（`results.rs:291`）
- 0x407 高亮：AHK `ResultList.Select` 1 基转 0 基（`ResultList.ahk:108`），Rust `post(APP_RESULTS_SELECT, sel, 0)` 传 0 基（`esearchcmd.rs:336`）—— 与命令框 `wndproc.rs:617-619` 的 0 基语义一致
- 0x408 收起：两侧都幂等，空表零动作（`protocol.rs:192-198` ≡ `ResultList.ahk:120-134`）
- 0x40B 隐藏徽标：`protocol.rs:209-216` 幂等；且 0x401/0x402/0x403 一律清徽标（`protocol.rs:139,221,234`）与 AHK 的"徽标活不过一次会话"同口径
- 0x40C 查询桥：载荷 `KFC1`（`bridge.rs:53-85` ≡ `searchbridge.rs:70-85` ≡ `EverythingHost.ahk:228-244`）；镜像 `KFM1`（`bridge.rs:98-123` ≡ `searchbridge.rs:90-135` ≡ `EverythingHost.ahk:285`）；段名 `Local\KeyFlux-CommandInput-Search-v1`、容量 256 KiB、超时 3500ms 三处同值
- 0x40C 用共享内存而非回发消息：两侧注释记录同一死锁理由（AHK SendMessage 期间不泵消息）
- 命令框窗口类名 `MyKeymap_Command_Input`、标题单空格、互斥名：`config.rs:11-17` 与 `AbbrInput.ahk:20-22` 逐字符一致
- 0x404/0x405 属命令框 ABI 扩展：AHK 插件侧已在使用（`EverythingHost.ahk:420,468`），Rust 引擎 `activate_search_sync` / `is_ime_composing` 与之对齐（`commandbox.rs:320-341,137-163`）
- 命令框由引擎拉起：AHK `templates/keyflux.tmpl:72` 的 `Run("bin\KeyFlux-CommandInput.exe")` ≡ Rust `commandbox::ensure_running()`（`commandbox.rs:235-256`，同目录解析 + 幂等）
- 皮肤 18 键：`skin.rs:49-68`（DEFAULT）/ `generator/config.rs:33-54`（default_command_input_skin）/ `CommandInputSkin.tmpl:2-19`（else 兜底）三处逐字段一致，由 `tests/skin_contract.rs` 守护
- 皮肤解析 fail-safe：未知键忽略、单键非法回落该键默认、整文件缺失全默认（`skin.rs:71-94` ≡ `EverythingQueryEdit.ahk:167-192`）
- 网格几何：间距 20 DIP、下限 8px、首线偏移 = 间距−1（`geometry.rs:47-55` ≡ `EverythingQueryEdit.ahk:143-146`）
- 文字排版：逐字形固定步距（4×网格步距 DIP）、单元格居中、整串以查询区中心为轴、显示层大写化（`backend_gdi.rs:677-746` ≡ `EverythingQueryEdit.ahk:62-73`）
- 圆角与整窗不透明度来源：`borderRadius` → `CreateRoundRectRgn`（`backend_gdi.rs:301-305` ≡ `EverythingQueryEdit.ahk:235-246`）；`backgroundOpacity×255` 口径保留在 `skin.rs:237-239`（生产路径已改逐像素合成）
- 字体：`<exe 目录>/font/font.ttf`、族名 `JetBrains Maple Mono`（`resources.rs:27-29` + `config.rs:251` ≡ `EverythingQueryEdit.ahk:48,229`）；实机 `bin/font/font.ttf` = 17,042,900 B，部署树同值
- 音效四触发点：show/cancel/spaceKey/keydown（`sound.rs:8-17`）与 `bin/sound/` 四文件一一对应；命令框侧 winmm 队列 + SND_SYNC 是 AHK"阻塞会话天然间隔"的等价物（`win/audio.rs:1-43` 已记录 SND_ASYNC/SND_NOSTOP 两条失败路径）
- 结果行版式：双行 + 左侧图标（Stacked）/ 单行 + 右注（Inline），图标由命令框按路径自提（`shell_icon.rs:1-10`），与 AHK `AbbrSuggest.ahk:17-19` 的版式判据一致
- 查询区/结果区分隔线与列表配色：全部由既有 18 键派生，不新增皮肤键（`skin.rs:318-394`），与 AHK 侧"皮肤文件零改动"约束一致
- 设置端皮肤默认值单一真源：`templates/CommandInputSkin.tmpl:1` 明示三处同步 + `tests/skin_contract.rs` 守护（对应 AHK 侧 `EverythingQueryEdit.ahk:163-192` 的 `_Skin` 回落口径）
- i18n 结构：`resources/i18n.json` 392 键、`{key:{zh,en}}`、`label:` 前缀剥离、缺失回退另一语言、仍缺原样返回 key（`services/i18n.rs:88-127`），语义与 AHK `translation.ahk:83-103` 的"按系统语言取一列"等价
- 计划任务：`templates/KeyFlux-task.xml` 的 LogonTrigger+PT3S / RunLevel HighestAvailable / ExecutionTimeLimit PT0S / IgnoreNew，与实测任务配置一致
- 淡出曲线与节拍：Accelerate-Decelerate(0.5,0.5) ≡ smoothstep（`easing.rs:10-16`），16ms 步进 + 阻塞式不取消息（`backend_gdi.rs:1255-1283`），与 R15 记录的"原版 Sleep(50) 轮询的线程阻塞语义"一致
- 白边/填充/阴影三层合成：白边 = `borderOpacity` 全不透明、填充净 α = `1−(1−b)×0.55` = 0.945、阴影峰值 = `windowShadowOpacity×0.60`（`skin.rs:259-304`），三者合起来的净观感与原版 `out = bg×b + (1−b)×0.55×bg` 等价（`compose.rs:33-54` 有同背景 A/B 实测表）
- 阴影只落在框外：`cov=1` 时阴影项恒 0（`compose.rs:191-201`），保证内部观感 = 纯填充，与实测 239（fill-only 模型 240）一致
- 窗口区域同时约束合成与命中：`SetWindowRgn` 扩展到框外阴影带（`backend_gdi.rs:307-321,1306-1318`），不扩会把阴影整条裁掉
- 增量行重绘：`composite_rect` 只处理矩形内像素、矩形外原样保留（`compose.rs:369-425`），与全帧合成逐位一致（`composite_rect_matches_full_composite` 锁定）
- 悬停高亮合并 WM_MOUSEMOVE：`coalesce_mousemove` 排干队列只留最后一条（`wndproc.rs:353-371`），避免快速划过时逐条全帧重画
- 滚轮换行步长 3 行、clamp 到 [0,n)（`wndproc.rs:536-550`）；点选/悬停回推 kind = 1/2（`wndproc.rs:321-334`），与 `ResultList.ahk:17` 的契约同值
- 结果行文本格式位：标题 `DT_END_ELLIPSIS`、副标题 `DT_PATH_ELLIPSIS`、备注右对齐 `DT_RIGHT`、度量 `DT_CALCRECT` 且**不带**省略号（`backend_gdi.rs:72-96`，注释记录了"同用宽度无意义、实测 26px"的坑）
- 列表配色由 18 键派生 + 可见性兜底：`gridlineColor` 派生色与面板内容色差 < 8 时回落文字色（`skin.rs:328-366`），保证用户把网格色改成近白时选中态仍可见
- 搜索徽标字形：解析式 SDF（圆环 + 45° 手柄），1px 线性 AA 与 `compose::Shape::coverage` 同口径（`badge.rs:96-111`）；未注册编号被忽略而非崩溃（`protocol.rs:199-208`）
- 文件图标提取：`SHGetFileInfoW` 先按真实路径、失败再 `SHGFI_USEFILEATTRIBUTES` 按扩展名兜底（`shell_icon.rs:75-110`），缓存 512 条、超限整体清空，`Drop` 兜底 `DestroyIcon`
- 初始化失败路径：几何/DPI/COM/渲染设备失败 → 弹原版格式错误框（`Error: {msg}\n\nHRESULT: {:#X}\n\nCode: {}\n\nFile: {}\n\nLine: {}`）+ 立即 `exit(1)`（`error.rs:14-31`）；音效缺失静默、皮肤损坏回落默认
- 单实例：命名互斥体 + `ERROR_ALREADY_EXISTS` → `PostMessage(WM_CLOSE)` 旧实例 → 新进程照常接管（`single_instance.rs:19-40`），与 R30 契约一致
- 设置端皮肤字段与命令框消费端逐键对齐：`SKIN_FIELDS` 18 项（`services/settings.rs:120-211`）↔ `skin.rs` 的 `apply` 18 臂 ↔ `CommandInputSkin.tmpl` 18 行，顺序一致（窗口→边框→网格→按键→四角→阴影），透明度紧随宿主字段
- 设置端数值/颜色校验：数值字段拒绝负数与非数字、颜色要求 `#RRGGBB`（`services/settings.rs:266-270,382-462`），与命令框 `skin.rs:83-94` 的 fail-safe 解析口径互补（一端拦输入、一端兜底）
- i18n 键数单一真源：`key_count_matches_contract` 断言 392（`services/i18n.rs:152-159`），改表必须同步断言 —— 与 AHK 侧"新增文案先加英文再加中文"的双表约定等价
- 模板分派按文件名硬编码渲染器：`GenerateAHK` 只认 `keyflux.tmpl` / `CommandInputSkin.tmpl`，其余**显式退出码 2**（`bin/settings.rs:165-178`），绝不静默用错渲染器
- 生成物按消费者分离：运行时只写 `CommandInputSkin.txt`（`scripts.rs:57-59`），`KeyFlux.ahk` / `abbr-hints.gen.txt` 仅在 `include_ahk=true` 时写（`scripts.rs:62-66`），并有源码断言守护（`runtime_path_does_not_include_ahk` / `skin_is_written_regardless_of_include_ahk`）
- `ChangeVersion` 语义：写版本号 + **重置语言** + 落盘 + 重新生成（`scripts.rs:88-95`），与 Go 的 `command.ChangeVersion` 一致
- `UseOriginalAHK` 自救路径：`bin\AutoHotkey64.exe` → `KeyFlux.exe`、`bin\Launcher.ahk` → `KeyFlux.ahk`，用 `cmd.exe /c copy /y` 保留"目标被占用即失败"语义（`scripts.rs:104-130`）
- 插件镜像单向同步：`plugins/examples` 为唯一手改点 → `data/plugins`（`Makefile:239-242`，robocopy /MIR + 同步后复验 diff），`check-plugins-mirror` 用 `--strip-trailing-cr` 避免行尾假红
- 部署守卫「引擎已停止」的存在理由与实现位置：`Makefile:378-391` + `kf-tools.ps1:178-192`（robocopy 遇独占文件无限重试 ⇒ 表现为卡死而非失败）
- 命令框 exe 由 `make command-input` 收编到仓库 `bin/`（`Makefile:420-428`，前置 `check-command-input` 三道闸门），`sync-out` 用 `/XF` 排除以免仓库副本覆盖部署树（`Makefile:401`）
- 计划任务模板与实测任务一致：`templates/KeyFlux-task.xml` 的 LogonTrigger+PT3S / HighestAvailable / ExecutionTimeLimit PT0S / IgnoreNew / RestartOnFailure 1min×3

## 计数

| 类型 | 条数 | ID |
|---|---|---|
| MISSING（AHK 有、Rust 无） | 10 | CB-01, CB-03, CB-05, CB-06, CB-07, ST-02, BD-01, BD-02, BD-05, BD-06 |
| SEMANTIC（两侧都有、语义不同） | 12 | CB-02, CB-04, CB-08, CB-10, CB-12, ST-01, ST-04, BD-03, BD-04, BD-07, BD-08, EN-01 |
| EXTRA（Rust 自创，AHK 无对应） | 1 | CB-09 |
| DEAD（写了但生产路径无调用方） | 4 | CB-11, CB-13, CB-14, ST-03 |

合计 **27 条**（MISSING 10 / SEMANTIC 12 / EXTRA 1 / DEAD 4）。

## 小结

**对齐度约 72%**（27 条差异 / 覆盖 60+ 个功能点）。命令框本体（0x401-0x408、KFR3 载荷、渲染几何、皮肤、音效、字体）是本次审计里最扎实的部分 —— 逐字节、逐像素都有单测与活体 A/B 标定支撑，可以认为做到了严格对应。

拉低对齐度的是四块，按严重度排：

1. **协议最后一段没接完（CB-01/02）** —— 0x409 回推常量在引擎侧根本不存在，`post_results` 的 wParam 恒 0 ⇒ 命令框的鼠标交互整体失效；0x40A 的 wParam 也恒 0 ⇒ 徽标不画，且 `search_mode` 由 `badge.is_some()` 推导，连带把搜索模式的字号/字距/文字变浅三项视觉降级一起关掉。两条都是"少传一个参数"，用户可见后果却很大。

2. **候选层只做到"显示"（CB-03/04/05）** —— 高亮、↑↓、回车、备注、大写全部缺失。AHK 的 `AbbrSuggest` 是一套完整的可选中列表（默认高亮第 1 行、方向键移动、回车执行、右侧备注），Rust 现在只是一个只读清单，且备注侧车文件根本不再生成。

3. **构建部署链仍是 AHK 的形状（BD-01～08）** —— Makefile / release.yml / 三道门禁（freshness、verify-deploy、cargo-gates）全部以 `KeyFlux.exe` 为中心，`kf-engine.exe` 完全在流水线之外。实测后果：仓库 `bin/KeyFlux-CommandInput.exe` 停在 10-31（310,784 B），部署树是 11-29（370,688 B），两侧 md5 已分叉，而 `release.yml` 打包的是 `cp -r bin` ⇒ **发版会带旧命令框**。

4. **会话收尾与错误可观测性（CB-06/07、EN-01）** —— 不归还前台、终止字符补投函数零调用、没有独立的 `engine_error.log`。这三条平时不显形，一旦出问题（"最后一个字母不显示"、"焦点卡在隐藏的框上"）就完全没有排查入口。

建议修复顺序：**CB-02 → CB-01 → CB-05 → CB-03 → BD-04 → BD-01**。前两条是"传对参数"，改动各几行、收益立竿见影；CB-05/CB-03 需要新增数据通路与键盘路由；BD-04 只改一个数组字面量却能避免 `make sync-out` 静默卡死；BD-01 动的是流水线，放最后。
