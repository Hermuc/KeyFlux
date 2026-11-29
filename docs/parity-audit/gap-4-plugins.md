# 插件宿主 + everything_search + quick_switch —— AHK/Rust 一一对应审计

> 审计范围：插件宿主五件套 + 两个真实插件全栈。
> 判据：**一一对应**（不是"有没有实现"）。`docs/GAP-AUDIT.md` 回答"Rust 有没有"，本文件回答"两边是否等价"。
> 行号为本仓库当前工作树实测；「生产路径有无调用方」用真实调用形态搜索确认。

---

## 差异表

| ID | 功能点 | AHK 位置 | Rust 位置 | 类型 | 影响 | 建议改法 | 风险 |
|---|---|---|---|---|---|---|---|
| PLG-01 | 插件 `entry.late`（晚初始化函数） | `plugins/examples/quick_switch/plugin.json:9` 声明 `"late":"InitQuickSwitch"`；生成端 `config-ui-reactor/src/generator/plugins.rs:505-540` 渲染进 `{{ PLUGIN_LATE_INIT }}`；`QuickSwitch.ahk:500` 文件末尾裸调 `InitQuickSwitch()` | `kf-core/src/pluginload.rs:94-98` 只把 `entry_late` 解析出来；`kf-engine/src/pluginhost.rs:90-99` 的 `run_entry` 只按 `entry_func` 分派，**从不执行 late**；全 `kf-engine/src` 无 late 消费点 | MISSING | 声明的扩展点是死的：任何新插件写 `"late":"Xxx"` 都不会被调用。QuickSwitch 的 800ms 定时器在 AHK 里正由 late init 启动，Rust 改成主循环硬编码轮询（`main.rs:1869`）才"看起来能跑" | `pluginhost.rs` 增加 `fn run_late(&mut self, name:&str)` 分支，`load_all` 在 `load_entry` 成功后按 `parsed.entry_late` 调用；或在 `PluginHost` trait 加 `run_late` 默认空实现 | late 语义是"晚于 InitKeymap"，Rust 无该阶段，需定义时机（建议 load_all 之后、主循环之前）；调用失败必须走 `record_error` 而非 panic |
| PLG-02 | 引擎侧清单结构校验 | 生成端 `config-ui-reactor/src/generator/plugins.rs:315-355` `validate_manifest_body`（specVersion、name 非空、entry.kind 必须 script、settings 自洽、provides 自洽），不合格插件**不注入不注册** | `kf-core/src/pluginload.rs:68-123` `parse_manifest` 只查 `id` 非空与 `entry` 存在，**完全跳过** specVersion/name/entry.kind/settings/provides | SEMANTIC | 一个 `specVersion:2` 或 `entry.kind:"dll"` 的坏清单在 AHK 侧被拒之门外，Rust 侧会注册成功、然后因入口名对不上报"未知插件入口"——用户看到插件在列表里却不工作，原因还指向错的地方 | 把 `validate_manifest_body` 下沉到 `kf-core`（新建 `pluginvalidate.rs`，`config-ui-reactor` 改调同一份），`load_all` 在 `parse_manifest` 后调用，失败进 `report.failed` | 校验较严（settings 的 label 非空、min/max 仅 number 可带等），需先确认两侧词表逐字一致，否则误伤现有生产清单 |
| PLG-03 | 插件停用/墓碑表 | 生成端 `config-ui-reactor/src/generator/plugins.rs:507,515,609-610` 读 `config.options.plugins.disabled` / `removed`，停用插件不注入不注册；生产配置 `data/config.json:2272` 有 `"disabled": null` | `grep disabled` 在 `kf-core/src/config/**` 与 `kf-engine/src/**` **零命中**；`kf-core/src/config/legacy.rs:122-139` 的 `Options` 根本没建模 `plugins` 段 | MISSING | 用户在设置面板停用 quick_switch，AHK 版彻底不加载（热键、浮层、历史全停）；**Rust 版照样扫目录加载并运行**——停用开关在 Rust 版完全失效 | `legacy.rs` 的 `Options` 加 `pub plugins: PluginsOptions`（`disabled: Vec<String>` + `removed: Vec<String>`，均 `#[serde(default)]` 以吃 `null`）；`pluginhost::load_all` 加 `disabled: &HashSet<String>` 参数，扫描时跳过 | 需同时处理 `"disabled": null`（`Option<Vec<_>>` 或自定义反序列化）；漏掉会整份配置解析失败 |
| PLG-04 | APIBridge 暴露给插件的能力面 | `bin/lib/plugins/APIBridge.ahk:66-238` 共 **23 个方法**：GetSelectedText/GetSelectedFiles（selection.*）、ActivateWindow/SmartCloseWindow/LoopRelatedWindows/GoToLastWindow/MinimizeWindow/MaximizeWindow/CenterAndResizeWindow/ToggleWindowTopMost/MoveWindowToNextMonitor（window.*）、SendText/SendKeys（send.*）、RunProgram/RunScript/ActivateOrRun（run.*）、Tip/ConfirmBox（ui.*，不门控）、RegisterAction、GetSetting/SetSetting（config.*）、Subscribe/Unsubscribe（events.*） | `kf-core/src/apibridge.rs:154-228` 的 `ApiView` 只有 `new/from_names/has/check/permissions/plugin_id/granted` —— **零个能力方法**。全仓 `grep GetSelectedText\|RunProgram\|ConfirmBox\|Subscribe` 在 `kf-core/src` 只命中注释 | MISSING | **第三方插件在 Rust 版无法实现任何功能**：拿到的 `ApiView` 只能回答"我有什么权限"，读不了选中文字、操作不了窗口、发不了键、读写不了设置、订阅不了事件。两个内置插件之所以还能工作，是因为能力被硬编码在 `kf-engine`（`esession`/`esearchcmd`/`pluginhost`）里，绕过了 API 视图 | 在 `kf-core` 定义 `trait PluginApi`（get_selected_text / get_selected_files / activate_window / send_text / send_keys / run_program / tip / confirm_box / get_setting / set_setting / subscribe / unsubscribe），`ApiView` 持 `Arc<dyn PluginApi>` 并逐方法 `check(ns)` 后转发；`kf-engine` 提供 Win32 实现（`selection_platform`/`winexec`/`winaction`/`pluginconfig`/`eventbus` 都已存在，只是没接线） | 大改动；需先确认外部插件是否真的存在（当前仓库只有两个内置插件，它们不需要）。建议分两批：先 settings+selection+run（有现成实现），window/send/events 后置 |
| PLG-05 | 插件动作注册形态 | `APIBridge.ahk:209-211`：入口内直接 `api.RegisterAction(id, fn)`；`quick_switch/main.ahk:46-52` 连调两次，失败即 `throw` | `kf-core/src/pluginmgr.rs:134,260-265`：入口**返回** `Vec<PendingAction>`，由 `load_entry` 在借用结束后代注册；`pluginhost.rs:578-590` 是 `Ok(vec![PendingAction{..}, ..])` | SEMANTIC | 行为等价（动作最终都进表），但插件作者写法完全不同。AHK 的"注册失败立即 throw"在 Rust 变成"返回 Err"，`quick_switch_main` 只校验权限、不校验注册结果 | 保留（Rust 借用检查所限，已在 `pluginmgr.rs:124-133` 论证）。需在 `docs/CONTRACTS.md §3.7` 显式记录这条形态差异 | 若将来支持运行期动态注册，`ApiView` 必须持 `Rc<RefCell<>>` 到注册表，与现在"入口产出"模型冲突 |
| PLG-06 | 越权调用的留痕 | `APIBridge.ahk:60-63` `_deny(ns)`：`PluginManager._log(...)` + 返回空串 | `kf-core/src/apibridge.rs:218-227` `check` 只返回 `Err(DenialRecord)`，把记日志推给调用方；而 `grep DenialRecord` 在 `kf-engine/src` **零命中**、`grep .check(` 在 `kf-core/src` 只命中 3 处测试 | SEMANTIC（`check` 生产路径 DEAD） | 插件越权时 AHK 写 `logs/engine_error.log`（可查）；Rust 静默——用户看到"插件功能不工作"却查不到原因，正是 `apibridge.rs:41-42` 自己警告的场景 | 修 PLG-04 时把 `check` 接到每个能力方法上，拒绝时 `host.log_warn("APIBridge", &d.to_string())`；或在 `EnginePluginHost` 加 `deny(&DenialRecord)` 统一写日志 | 与 PLG-04 绑定，单独修没有调用点可接 |
| PLG-07 | 「未设置」vs「设成空串」 | `ConfigProvider.ahk:16-24` `Get` 两者都返回 `""`；消费方 `QuickSwitch.ahk:76-78` 用 `if (v != "")` 判"配过"，空串**回落默认 true** | `kf-core/src/pluginconfig.rs:449-456` 返回 `Option<String>`；`kf-engine/src/pluginhost.rs:285-296` `read_bool_setting` 用 `Some(v.trim()=="true")`，空串 → `Some(false)` | SEMANTIC | 用户把 `autoShow` 清空（或后端写入空串）时：AHK 保持默认 true（浮层照常自动弹）；**Rust 变成 false（浮层永不自动弹）**。功能静默消失，且与"用户明确关掉"无法区分 | `read_bool_setting` 对空串返回 `None`：`Some(v) if v.trim().is_empty() => None`，其余保持 | 小；设置面板 PUT 空串本义是"删除该键"，改后语义反而更准 |
| PLG-08 | 卸载时是否清动作表 | `PluginManager.ahk:130-136` `Unregister` 只 `Plugins.Delete(id)`，`Actions` 里该插件条目**全部残留** | `kf-core/src/pluginmgr.rs:526-532` `unregister` 额外 `actions.retain(...)` | EXTRA | 方向相反：AHK 版卸载插件后 `InvokeAction` 仍会执行已卸载插件的闭包（"可删除性保证"在这条路径上是破的）；Rust 版正确清除 | 保留（这是修 bug）。在 `docs/CONTRACTS.md` 记为「有意偏离 AHK 的缺陷」并引 `pluginmgr.rs:514-525` | 若有人按 AHK 逐行对齐会"修回去"，需文档挡住 |
| PLG-09 | 插件 ID 合法性约束 | 无约束：`ConfigProvider.ahk:50-52` `_Key` 只做字符串拼接 | `kf-core/src/pluginconfig.rs:184-196` `PluginScope::new` 强制 `^[a-z][a-z0-9_]{0,31}$`，不合规直接 `Err` | EXTRA | 合法但含大写/超长的插件 id（如 `Everything_Search`）在 Rust 侧**读写设置全部失败**，AHK 侧正常。当前生产 id 全小写合规，无实害，但这是新增硬约束 | 保留（与后端 `plugins.idPattern` 一致，是隔离正确性的基础）。在 `plugin.json` 校验里同步这条正则，让坏 id 在加载期就报错 | 与 PLG-02 联动：若只在 `PluginScope` 拦，坏 id 插件会"加载成功但设置全空" |
| PLG-10 | 错误消息的可诊断性 | `PluginManager.ahk:55,123` 拼 `err.Message " @ " err.What " line " err.Line` | `kf-core/src/pluginmgr.rs:501-507,411-419` 只有 `message` 字符串 | SEMANTIC | 插件动作抛错时 AHK 日志带"在哪个函数、第几行"；Rust 只有一句消息。用户报"插件报错"时无法定位到代码位置 | `PluginHost::run_entry` 与 `ActionFn` 的错误类型从 `String` 换成带 `context` 的结构，`record_error` 原样透传 | 改错误类型会波及 `pluginmgr` 全部测试的 `Err("...".into())` 写法 |

| ESE-01 | 结果条数上限 | `EverythingSearch.ahk:30` `static MAX_RESULTS := 50`（2026-10-27 从 1000 修订，注释详述 1000 条的代价：1000 次镜像解析 + 对象构造 ~150KB，其中只有高亮那行的 path 会被用） | `kf-core/src/esession.rs:50` `pub const MAX_RESULTS: u32 = 1000`，注释还写着"AHK 用 1000" | SEMANTIC | Rust 每次查询搬 1000 条并全部塞进 KFR3 载荷：搜索响应更慢、内存占用高 20 倍，而真正被使用的仍只有高亮那一行 | `esession.rs:50` 改 `50`，同步订正 `esearch.rs:88` 与 `esearchcmd.rs:243,266` 的注释引用 | 若用户靠滚动看很多结果会觉得变少——AHK 也是 50，属对齐而非退化 |
| ESE-02 | 种子采集（选中文字/文件 → 初始检索词） | `EverythingSession.ahk:275-309` `_SeedFromSelectionAsync`（取 `SelectionContext.Get(true)`，文件取首个 basename，经 `BoxSendText` 逐码元 10ms 注入命令框）；`:201` 由 `SetTimer(...,-1)` 异步触发 | `grep seed` 在 `kf-engine/src` **零命中**；`esearchcmd.rs:89-99` 的 `EnterSearch` 只发徽标 + 置焦点标志，**不取选中文字**；`pluginhost.rs:141-146` 只校验权限 | MISSING | **用户选中文件名后按空格，AHK 立刻用该文件名搜索；Rust 得到空检索词，什么都不出。** 这是插件主打交互（`main.ahk:5` 明写"取当前选中文字作为检索词"） | `esearchcmd::handle_esearch_char` 的 `EnterSearch` 分支 spawn 任务：`selection_platform::get_selection()` → 取 basename → 逐码元投递（新增 `commandbox::box_send_text`，等价 AHK `BoxSendText`）。**必须异步**（AHK 教训：同步占住钩子线程 0.4~0.6s） | 取选中要发 Ctrl+C，必须先 `set_capturing(true)` 吞键（AHK 硬约束 1）；且要"框内已有文本则放弃种子"（AHK `:279`），否则覆盖用户已输入内容 |
| ESE-03 | 捕获锁 | `EverythingSession.ahk:144` `capturing`，`:167-168` 与 `:218-219` 吞键 | `kf-core/src/esession.rs:175-177` `set_capturing` 已实现，但 `grep set_capturing` 在 `kf-engine/src` **零命中** | DEAD | 捕获锁永远不生效。单独看无用户可见后果，但一旦补上 ESE-02，注入的 `c` 就会污染检索词（AHK 专门为此加锁） | 随 ESE-02 一起接上；另加单测锁定"capturing 时 on_char 返回 Swallow" | 无 |
| ESE-04 | Everything 未运行时的静默拉起 | `EverythingSearch.ahk:134-160` `EnsureRunning`（`Run(exe -startup)` + 250ms×24 轮询 + `IsRunning(force=true)`）；`:173-216` `HideMainWindowIfAny`/`_HideVisibleMainWindow`（类名黑名单排除 `MSCTFIME UI`/`IME`/`Default IME`，其余可见顶层窗一律隐藏）；`:229-233` 区分"没配路径"与"配了拉不起来" | `kf-engine/src/pluginhost.rs:213-218` `everything_exe` 标 `#[allow(dead_code)]`，注释"本轮未使用：自动拉起 Everything 还没实现"；全仓无 `-startup` 调用 | MISSING | **Everything 没在跑时，AHK 会静默拉起并让搜索可用；Rust 版桥和 es.exe 都失败，用户看到"没结果"且无任何提示** | `kf-core/src/esearch.rs` 加 `ensure_running(exe:&Path) -> bool`（`Command::new(exe).arg("-startup").spawn()` + 轮询探活）+ `hide_main_window(pid)`（`EnumWindows` + `GetWindowThreadProcessId` + `IsWindowVisible` + 类名黑名单 + `ShowWindow(SW_HIDE)`） | `-startup` 在某些配置下仍会出窗（AHK `:62-63` 实测），隐藏兜底不能省；探活必须 `force` 绕过缓存（AHK `:149` 踩过） |
| ESE-05 | es-cli 通道的排序对齐 | `EverythingProviders.ahk:172-232` `_SortArgs` + `:190-219` `_ComputeSortArgs`：读 `Everything.ini` 的 `sort=`/`sort_ascending=`，映射 13 个键到 `-sort name\|path\|size\|date-modified\|...` + `-sort-ascending/-sort-descending`，带 `路径\|mtime\|size` 失效缓存 | `kf-core/src/esearch.rs:96-141` `query_es` 只传 `-n` `-full-path-and-name`，**不传 -sort** | MISSING | AHK 的 2026-09-25 报障原文是"命令框结果与 Everything GUI 不一致"——Rust 回落 es.exe 时**必然复现**：es 默认名称升序，GUI 按最近修改；配合 `-n` 截断，两组前 N 条完全不同 | `esearch.rs` 加 `read_sort_args(ini:&Path) -> Option<String>`（13 键映射照抄 `EverythingProviders.ahk:197-211`），`query_es` 拼进命令行；ini 路径按 `everythingPath` 同目录 → `%APPDATA%\Everything\Everything.ini` | 缓存失效键必须带 mtime+size，否则用户点 GUI 列头改排序后不生效 |
| ESE-06 | 0x40C 桥的排序属性 | `EverythingProviders.ahk:393-438` `IpcSortSpec` 产出 IPC3 属性 ID（name=0/path=1/size=2/extension=3/type=4/date-modified=5/…）+ 方向，同款 mtime+size 缓存 | `kf-engine/src/esearchcmd.rs:243` `encode_query(query, MAX_RESULTS, 0, false)` —— 排序属性**硬编码 0**、方向恒 false | SEMANTIC | 首选通道结果恒按名称排，与 GUI 当前排序不符。用户搜同一关键词，命令框列表顺序与 Everything 窗口不一致（正是 ESE-05 要修的原始报障，只是发生在另一条通道） | `esearch.rs` 加 `ipc_sort_spec(ini) -> (u32,bool)`（映射表照抄 `:418-432`），`esearchcmd` 调用它替换硬编码 0 | 命令框侧 `bridge.rs:506` 还会 `ranking::rank` 二次排序；排序属性影响"喂给 rank 之前的候选集"，需确认两者不互相抵消 |
| ESE-07 | 检索词归一 | `EverythingProviders.ahk:246-254` `_QuerySuffix`：折叠空白、去掉双引号、以 `-` 开头时前置 `--`（官方"禁用开关解析"约定） | `kf-core/src/esearch.rs:108` `.arg(query)` 原样传 | MISSING | 检索词以 `-` 开头（如 `-setup`）时 es.exe 会把它当命令行开关，查询行为不可预期；含双引号时命令行解析歧义 | `esearch.rs` 加 `normalize_query(q:&str) -> String`（三步照抄），`query_es` 与桥载荷都过一遍 | 无（纯字符串处理） |
| ESE-08 | es.exe 退出码语义 | `EverythingProviders.ahk:91-96`：`code=8` → `everything-down`（未运行）；`code=5` → `export-failed`；其它非 0 → `query-failed`；启动异常 → `es-not-found` | `kf-core/src/esearch.rs:119-124`：只判 `status.success()`，错误统一 `format!("es.exe 失败: {stderr}")` | SEMANTIC | AHK 能区分"Everything 未运行"与"导出失败"并给不同提示（`EverythingSession._ErrorKey:501-515` 映射 8 种错误到 8 条文案）；Rust 全归为一句通用错误。用户可见：Everything 没跑时 AHK 说"未运行"，Rust 只说"失败" | `query_es` 返回 `Result<_, EsError>` 枚举（NotFound/NotRunning/Export/Query），按 `out.status.code()` 映射 | 需与 ESE-18 的文案表一起落地才有用户可见收益 |
| ESE-09 | 目录判定与尾部反斜杠 | `EverythingProviders.ahk:127-131`：`isFolder := (SubStr(p,-1)="\") \|\| (FileExist(p)="D")`，然后 `RTrim(p,"\")` | `kf-core/src/esearch.rs:137` `is_folder = Path::new(path).is_dir()`，**不剥尾部 `\`** | SEMANTIC | 文件夹路径带尾 `\` 会一路传到打开动作：`explorer.exe /select,"C:\dir\"` 里的 `\"` 被解析成转义引号，参数被截断（AHK `EverythingSession.ahk:496-497` 专门为此刻意 RTrim） | `query_es` 里先判尾 `\` → `is_folder=true` 并 `trim_end_matches('\\')`（保留盘根 `C:\` 的 3 字符特判） | 盘根处理（AHK `:496` 的 `if (StrLen(p) > 3)` 判据要照抄） |
| ESE-10 | 打开选中项的守卫链 | `EverythingSession.ahk:388-417` 四道闸：① active/closed ② index 越界 ③ `DEBOUNCE_MS := 400`（`:134`）距上次**成功**打开 ④ `FileExist/DirExist` 校验，失败出 `err_item_missing` 提示行且**不调用 explorer** | `kf-core/src/esession.rs:292-307` `try_open`：① state ② 空路径 ③ 300ms 去抖且**只对同一路径**生效；**没有**存在性校验 | SEMANTIC | ① 阈值 300 vs 400；② AHK 去抖不分路径——长按 Enter 在不同行滚动也会被挡，Rust 只挡同路径，用户按住 Enter 会在列表上**连续打开多个**（AHK 明确修过"成批弹出资源管理器窗口"事故）；③ 路径已被删除时 Rust 仍调 ShellExecute，系统弹错误框 | `try_open` 改成"距上次成功打开 < 400ms 一律拒绝"（不看路径）；增加 `is_dir \|\| is_file` 校验，失败返回 `Err(OpenRejected::Missing)` 由调用方出提示 | 去抖改严后用户手动连点两行会被挡 400ms（AHK 就是这个行为，属对齐） |
| ESE-11 | 打开方式 | `EverythingSession.ahk:406-409`：文件夹 → `explorer.exe "<path>"`；文件 → `explorer.exe /select,"<path>"`（**在资源管理器里定位并选中**该文件） | `kf-engine/src/esearchcmd.rs:390` `winexec::shell_execute_in(&path, None, "")`（`winexec.rs:397` 走 `ShellExecuteW("open")`） | SEMANTIC | **用户搜到文件按回车，AHK 在资源管理器里选中它；Rust 直接用默认程序打开它**（.mp4 直接播放、.psd 直接开 Photoshop）。完全不同的用户可见行为 | `esearch_open_selected` 按 `is_folder` 分支：文件夹 → `Command::new("explorer.exe").arg(path)`；文件 → `Command::new("explorer.exe").arg(format!("/select,{path}"))`（`/select,` 与路径必须在**同一参数**里） | 路径含逗号/引号时的转义；`explorer.exe` 返回码不表示成功（AHK 也是 fire-and-forget） |
| ESE-12 | 命令框鼠标点选/悬停回推（0x409） | `EverythingResults.ahk:29-47` `InstallNotify` + `:93-98` 转发 + `EverythingSession.ahk:432-442` `OnBoxNotify`（kind=1 走 `OpenSelected` 并 Close，kind=2 只对齐 index） | 命令框侧**已实现**回推：`command-input/src/win/wndproc.rs:321-334` `notify_engine`、`:630-640` 点选、`:641-647` 悬停。但目标 `shell.notify_target` 取自 0x406/0x40C 的 **wParam**，而 `kf-engine/src/commandbox.rs:186` 传 `WPARAM(0)`、`searchbridge.rs:174` 传 `caller`（`esearchcmd.rs:246` 传 **0**）⇒ `notify_target` 恒空、`notify_engine` 直接 return。引擎侧也**无 0x409 接收代码**（`grep 0x409` 在 `kf-engine/src` 零命中） | MISSING | ① **搜索模式下用鼠标点结果行没有任何反应**（AHK 会打开该行）；② 鼠标悬停不同步引擎 index，之后按回车打开的是"上次 ↑↓ 到的行"而不是屏上高亮的行——用户看到"点这个、开那个" | ① `commandbox::post_results` 与 `searchbridge::query` 的 wParam 传引擎自己的稳定窗口 HWND（可复用托盘窗）；② `kf-engine` 消息循环 `PeekMessage` 过滤 `0x409` → 更新 `Session::selected` → kind=1 时调 `esearch_open_selected()` | 引擎需要能收自定义消息的稳定窗口；若复用托盘窗需确认它不吞掉非托盘消息 |
| ESE-13 | Esc 语义 | `EverythingSession.ahk:16`：Esc 交给引擎 `EndKey`，`ih.Wait()` 返回即会话结束，顺带收列表 | `kf-core/src/esession.rs:231-232` `0x1B => Some(Intent::Cancel)`；`kf-engine/src/esearchcmd.rs:343-355` 自己处理：`esearch_end` + `commandbox::cancel` + `abbrbox::ABBR.request_close()` + `mark_hidden()` | SEMANTIC | 行为等价（都能关框），但 Rust 的 Cancel 额外动 `abbrbox`。搜索会话与缩写会话共用同一命令框窗口，误调 `request_close` 会让 `ABBR_BOX_VISIBLE` 状态错乱——下次按 CapsLock 可能变成"第一次进入"而不是"关闭"（该回归在用户侧真实出现过） | `Cancel` 分支只保留 `esearch_end()` + `commandbox::cancel()`，删掉两行 `abbrbox` 调用 | 若去掉 abbrbox 收尾，需确认 `ABBR_BOX_VISIBLE` 由后续既有路径复位；否则留下"框已关但标志还在" |
| ESE-14 | IME 组合态判定（0x405） | `EverythingSession.ahk:234-235`：回车分支先 `if (EverythingHost.BoxQueryComposing()) return true` —— 组合中的回车是"上屏提交"，不打开结果 | `kf-core/src/esession.rs:227` `0x0D => Some(Intent::OpenSelected)`，**不查 0x405**；`kf-engine/src/commandbox.rs:137` `is_ime_composing` 已实现但只在 `main.rs:1182` 的 `--probe` 路径调用 | MISSING | **中文输入法打字到一半按回车，AHK 是上屏汉字；Rust 会直接打开当前高亮结果并关掉命令框** —— 中文搜索基本不可用（`main.ahk:25-29` 明确说中文检索是定版口径） | `esearchcmd::handle_esearch_key` 的 `OpenSelected` 分支先 `commandbox::is_ime_composing()`，为 `Ok(true)` 则返回 `true`（吞掉）不打开 | 0x405 在 UIPI 下会返回 `Err`（`commandbox.rs:146-158` 有专门处理），Err 时必须按"未组合"处理，不能一律吞回车 |
| ESE-15 | 预热（Prewarm） | `EverythingPrewarm.ahk:47-56` `Kick`（30s TTL）+ `EverythingSearch.ahk:105-121` `WarmUp`（5min 冷判定、只暖 es-cli 不走桥、Everything 未运行不暖）；两处调用：`main.ahk:71`（入口）、`EverythingSession.ahk:87`（每次会话开始） | `grep prewarm\|Prewarm` 在 `kf-engine/src` 只命中两处注释（`esearchcmd.rs:149`、`searchbridge.rs:6`），**零实现** | MISSING | AHK 把 es.exe 的 ~130ms 进程启动成本提前到"命令框刚显示、用户还没按空格"的 150~400ms 窗口里付掉；Rust 每次首查都要现付。用户可见：**按空格后首次结果明显慢一拍** | `esearchcmd::esearch_begin` 里 spawn 低优先级任务跑一次 `esearch::query_es(es, "KeyFlux-Prewarm", 1)`，带 30s TTL + 5min 冷判定 + 仅当 Everything 已在运行时执行 | 必须**不走 0x40C 桥**（AHK `:113-116` 的教训：走桥会让刚打开的空命令框闪出一批预热结果） |
| ESE-16 | 检索词轮询频率 | `EverythingSession.ahk:138` `QUERY_SYNC_MS := 40`（`SetTimer(_SyncQuery, 40)`） | `kf-engine/src/main.rs:2253-2257` 主循环每 5ms 调 `esearch_poll`；`kf-core/src/esession.rs:43` `QUERY_SYNC_MS = 40` **定义了但零引用**（DEAD） | SEMANTIC | Rust 每 5ms 一次跨进程 `WM_GETTEXT`（`commandbox::read_box_text` 走 `SendMessageTimeoutW`）= 每秒 200 次同步消息。命令框忙时主循环被拖住，输入偶发卡顿；AHK 是 40ms 一次 | 主循环加节流：`if last_sync.elapsed() >= Duration::from_millis(esession::QUERY_SYNC_MS)` 才 poll（或把时间戳放进 `esearchcmd`） | 节流后首字符延迟最多 40ms（AHK 同），不影响手感 |
| ESE-17 | 空结果/失败时收起列表 | `EverythingSession.ahk:320-335` `Refresh`：空词 → `items=[]` + `EverythingResults.Hide()`（发 0x408）；`!res.ok` → 同样 Hide；`:344-348` 空结果且 `via != "ipc"` 也 Hide | `kf-engine/src/esearchcmd.rs:236-240` 空词返回空 Vec；`:201-233` `esearch_drain_results` 收到空批次仍走 `esearch_push_results()` → 发一条 count=0 的 KFR3 | SEMANTIC | 清空检索词或查询失败后，AHK 命令框回落基准高度；Rust 发一条空列表载荷，命令框进入"0 行结果"状态（语义不是"收起"） | `esearch_drain_results` 在 `hits.is_empty()` 时改发 `commandbox::post(APP_RESULTS_CLEAR, 0, 0)`，不发空载荷 | 无 |
| ESE-18 | 错误提示行与文案表 | `EverythingResults.ahk:70-72` `ShowHint`（单行、副标题空、无图标）+ `EverythingSession.ahk:501-515` `_ErrorKey`（8 种错误 → 8 个文案键）+ `src/EverythingMessages.ahk` 中英双语表 | `grep EverythingMessages` 在 `kf-core`/`kf-engine` **零命中**；`esearchcmd` 失败只 `println!`（GUI 子系统下不落文件） | MISSING | Everything 没装/没跑/未配置路径时，AHK 在命令框里出一行中文提示（"Everything 未运行"等）；Rust 什么都不显示——用户以为搜索坏了却没有任何线索 | 新建 `kf-core/src/esmessages.rs`（文案表 + `_ErrorKey` 映射，逐字照抄 AHK 表），`esearchcmd` 失败时 `post_results` 一条 `{title: 文案, subtitle: ""}` 的 KFR3 | 文案需与 AHK 逐字一致（`check-texttypes` 之类门禁可能比对）；依赖 ESE-08 的结构化错误才有输入 |

| QS-01 | QuickSwitch 的九项设置 | `QuickSwitch.ahk:46-58` 默认值 + `:71-108` `QuickSwitchLoadSettings` 读全部 9 项（collectEnabled/autoShow/autoJumpOpen/autoJumpSave/pollIntervalMs/maxHistory/overlayRows/overlayRowsCompact/excludedPrefixes）；`plugin.json:18-86` 全部声明 | 只读 2 项：`autoShow`（`main.rs:1880`）、`maxHistory`（`pluginhost.rs:430-447`）。`grep collectEnabled\|autoJump\|overlayRows\|excludedPrefixes` 在 `kf-engine/src` **零命中**；`pollIntervalMs` 只出现在注释（`main.rs:1865` 用常量 800） | MISSING | ① 用户关掉"启用收集"，AHK 停止收集与自动弹出；**Rust 照样收集、照样弹浮层**；② "打开对话框自动跳转"（默认 true）在 Rust 无实现（见 QS-03）；③ 改轮询间隔无效；④ 配排除前缀无效——临时目录/下载目录照样进历史；⑤ 浮层行数配置无效（恒 8 行） | `kf-core` 新建 `quickswitch::config::QuickSwitchConfig::load(settings_path)`（9 字段 + 默认值照抄 `QuickSwitch.ahk:46-58`）；`main.rs` 启动读一次，`pump_quickswitch` 用 `cfg.auto_show`/`cfg.collect_enabled`/`cfg.poll_interval_ms`，`show_qs_overlay` 用 `cfg.overlay_rows/compact` 构造 `LayoutSpec`，`build_candidates` 用 `cfg.excluded_prefixes` 过滤 | `LayoutSpec` 现在 `Copy` + `Default` 硬编码 8/4（`quickswitchui.rs:91-104`），需改成从配置构造并处理非法值回落 |
| QS-02 | 资源管理器目录采集（Shell COM） | `FolderHistory.ahk:18-36` `HistCollectExplorerDirs`（`Shell.Application.Windows` 枚举全部资源管理器当前目录）+ `:40-60` `HistNoteForegroundExplorer` + `:63-65` `HistLastForegroundExplorerDir`；三处消费：`QuickSwitch.ahk:217-224`（当前资源管理器目录以"刚访问"身份塞进候选）、`:246`（自动跳转目标）、`:351`（手动 goto 回退） | `kf-engine/src/quickswitchpoll.rs:214-220` 的 `NoteExplorer` 分支：`candidate_count: 0, candidates: Vec::new()`，注释明写"资源管理器目录要靠 Shell COM 枚举，本层不做"；`rank_recent` 的 `explorer_dir` 在 `quickswitchpoll.rs:276` 与 `pluginhost.rs:385` 都传 `None` | MISSING（`PollAction::NoteExplorer` 是有动作无副作用的空壳） | ① **"当前打开的文件夹"永远不进候选**——AHK 里这是权重最高的一条（`EXPLORER_BOOST=6.0`，`FolderRanker.ahk:46-49`）。"刚在 D:\Proj 看完文件、打开对话框想回到那里"这个最典型场景在 Rust 版**完全失效**；② `rank_recent` 的 `explorer_dir` 成为永远 `None` 的死参数 | `kf-engine` 新建 `explorerdirs.rs`：`CoInitializeEx` + `CoCreateInstance(Shell.Application)` + 枚举 `Windows` 取 `Document.Folder.Self.Path`（等价 `FolderHistory.ahk`）；`pump_quickswitch` 在 `NoteExplorer` 时调用并缓存"最后前台目录"进 `PollState`；`poll_once` 传给 `build_candidates` | COM 初始化必须在主线程；单次枚举实测 ~16ms（AHK 注释），只能 800ms 一次、**绝不能在钩子回调里** |
| QS-03 | 自动跳转（autoJump） | `QuickSwitch.ahk:233-262` `_QuickSwitchTryAutoJump`：打开型（FileOpen/FolderPicker）看 `autoJumpOpen`、保存型看 `autoJumpSave`，目标 = `HistLastForegroundExplorerDir()`，经 `DlgJumpTo` 跳转，成功记历史；由 `:186` 的句柄跳变分支调用，`autoJumped` 保证同一实例只跳一次 | `quickswitchpoll.rs` 的 `Collect` 分支只读目录 + 排候选，**无跳转**；`grep autoJump` 在 `kf-engine/src` 零命中 | MISSING | **这是 quick_switch 的招牌行为**（`plugin.json:35-47` 两个设置项就是为它存在）。AHK 用户一打开对话框就直接落在上次的目录；Rust 用户必须先手动按热键或点浮层——插件的核心价值缺失 | `poll_once` 的 `Collect` 分支加 `auto_jump: Option<(&str, DialogKind)>` 参数，命中时调 `dialoginspector::jump_to`；`pump_quickswitch` 按 `cfg.auto_jump_open/save` + `classify_window` 结果决定目标 | `jump_to` 会发 Alt+D + SendText + Enter，时机不对会打到用户正在输入的文件名框。必须保留"同一对话框实例只跳一次"（AHK 的 `autoJumped`）与双闸门 |
| QS-04 | 浮层的 recent/history 双模式 | `QuickSwitchUI.ahk:73-79` `QSUISetMode` + `:248-252` 🕘 按钮 + `QuickSwitch.ahk:379-397` `QuickSwitchToggleHistory`/`BackToRecent` + `:293-309` `_QuickSwitchSwitchToHistory`（用 `RankByTime`）+ `:324-355` `QuickSwitchRun` 用 `QSUIHighlightedPath()` | `kf-core/src/quickswitch/rank.rs:167-180` `rank_by_time` **实现了但零生产调用**（`grep rank_by_time` 在 `kf-engine/src` 零命中，只有 kf-core 自己的测试）；`PollState` 无 `mode` 字段；`quickswitchoverlay` 无标题区/按钮 | MISSING（`rank_by_time` 是 DEAD） | AHK 浮层有 🕘 按钮可切"按时间排的历史"；Rust 只有一个固定列表，用户无法按时间浏览。`rank_by_time` 写了 30 行 + 4 个测试却没人调用 | `PollState` 加 `mode: OverlayMode`；`quickswitchoverlay` 加标题区渲染 + 标题区点击 → 切模式（`hit_test` 已预留 `chrome_h` 且正确返回 `Inside`，可直接复用）；`show_qs_overlay` 按 mode 选 `rank_recent`/`rank_by_time` | 标题区点击与行点击的边界已由 `hit_test` 处理，但"返回按钮"与"🕘 按钮"两个热区的水平划分需在 `hit_test` 里补（现在只判 y） |
| QS-05 | 浮层期间的键盘/热键保护 | `QuickSwitch.ahk:11-12` 纪律 + `:456-471` `_QuickSwitchSuspendOn/Off`：浮层显示期间 `Suspend(true)`，隐藏时恢复；`suspendedByUs` 保证只恢复"我们自己挂起的"，不误恢复用户的「暂停 KeyFlux」 | `quickswitchoverlay.rs:404-455` wndproc 只处理 `WM_PAINT`/`WM_MOUSEMOVE`/`WM_LBUTTONUP`，**无键盘消息**；`grep Suspend` 在 `quickswitch*` 零命中 | MISSING | 浮层显示时按其他热键会误触发：按 CapsLock 会开命令框、按 CapsLock 模式子热键会执行动作（如 `*s` 缩放窗口），浮层还挂在那不消失。AHK 有 `Suspend` 挡住 | `show_qs_overlay` 成功后置"浮层挂起"标志，钩子回调对该标志短路；`hide` 时清标志。复用 AHK 的 `suspendedByUs` 所有权模型 | 必须与用户的「暂停 KeyFlux」区分所有权，否则会误恢复用户手动暂停；与 `abbrbox` 的挂起机制需协调（两者可能同时生效） |
| QS-06 | `goto` 动作的候选来源 | `QuickSwitch.ahk:326-355` `QuickSwitchRun`：① `collectEnabled=false` → 直接 return ② 用 `QSSTATE.dialogHwnd`，没有则现场判前台 ③ 浮层可见 → 用 `QSUIHighlightedPath()`（用户已选好的行） ④ 否则 `QSSTATE.candidates[1]`（**采集时排好的缓存，零磁盘 IO**） ⑤ 都没有 → `HistLastForegroundExplorerDir()` ⑥ 仍空 → return | `kf-engine/src/pluginhost.rs:355-411` `quick_switch_goto`：① 先 `history::load`（**磁盘 IO**）② 历史空 → `Err` ③ 找对话框（没有 → `Err`）④ `rank_recent(store, None, ...)` ⑤ 跳第一条 ⑥ 成功后记历史 | SEMANTIC | ① AHK 的 `goto` 零磁盘 IO（热键回调约束，`QuickSwitch.ahk:10` 明写），Rust 每次都读文件；② `collectEnabled=false` 时 AHK 静默不动作，Rust 照跳；③ 用户在浮层上点/选到第 3 行后再按热键，AHK 跳第 3 行，**Rust 恒跳排序第一**；④ AHK 有"最后一个资源管理器目录"兜底，Rust 直接报错 | `goto` 改为先问共享的 `PollState`/`OverlayWindow` 有没有现成候选与高亮行（需把两者放进 `static`，或把 `goto` 实现搬到 `main.rs` 的 `run_action_by_id` 分支）；加 `collectEnabled` 门控 | `goto` 现在在 `pluginhost`（`kf-core` 层拿不到 `kf-engine` 的 `PollState`），跨层重构有波及；`clear_history` 也走同一路径 |
| QS-07 | 跳转失败的提示与失效行移除 | `QuickSwitch.ahk:414-418`（浮层点选失败时 `Tip(qs_cancel_jump,-1500)` + `QSUIRemovePath(path)`）+ `:427-429`（手动 goto 失败时 `Tip`） | `pluginhost.rs:534-548` `jump_in_dialog` 把 `JumpError::DirMissing` 翻成中文串返回 `Err`；调用方 `quick_switch_goto` 原样返回，由 `main.rs:2027-2032` 打一行"插件动作失败"（`println!`，GUI 子系统不落文件） | MISSING | 跳转失败时**屏幕无任何反馈**（AHK 弹 1.5 秒提示并在浮层里删掉那条失效路径）。用户按了热键、什么也没发生，不知道是路径没了还是没进对话框 | `jump_in_dialog` 失败时调 `tipwin::WinTipRenderer` 出提示（引擎已有该设施）；浮层模式下从 `quickswitchoverlay` 的 `ROWS` 移除该路径 | `pluginhost` 在 `kf-core` 层调不到 `kf-engine` 的 tipwin——需做成回调注入，或把提示上移到 `main.rs` 的动作执行点 |
| QS-08 | 插件独立日志（QSLogWarn） | `QuickSwitch.ahk:36-43` `QSLogWarn`：所有被吞异常写 `%TEMP%\kf_plugin_warn.log`，与引擎 `engine_error.log` **分开**（"删插件即删其全部痕迹"，`:29-31` 论证）；调用点 `:194,305,320,452` | `pluginhost.rs` 全部用 `println!`（GUI 子系统下不落文件）；`PluginHost::log_warn`（`pluginhost.rs:80-82`）只进 `warnings: Vec<String>` 内存，`main.rs:1916` 启动打印一次后 `take_warnings()` 清空——**运行期插件警告全部丢失** | MISSING | QuickSwitch 轮询失败、历史读写失败、跳转失败在 Rust 版**完全无痕**（AHK 有独立日志文件）。用户报"浮层不出现"时无从排查——这正是 AHK 当年加 `QSLogWarn` 的原因（`:23-27`） | `EnginePluginHost::log_warn` 改为追加写 `%TEMP%\kf_plugin_warn.log`（或 `logs\plugin_warn.log`），保留内存缓冲供启动期汇总；`pluginhost` 里所有 `println!` 的失败路径改走 `log_warn` | 日志目录权限（AHK 的教训：插件**不写**引擎日志目录，保持解耦）；`log_warn` 不得 panic（trait 文档已约定） |
| QS-09 | 浮层行文本内容 | `QuickSwitchUI.ahk:180` ListView 两列：列1 = 完整路径，列2 = `relativeTime`；`:169-170` 列宽 `w-120` / `104` | `kf-engine/src/main.rs:2959-2962` 单行 `"{path}\t{count} 次 · {relative_time}"`；`quickswitchoverlay.rs:532-561` 按 `\t` 切分左路径右附加信息 | SEMANTIC | AHK 只展示"路径 + 相对时间"，访问次数**只参与排序不展示**；Rust 把 `count` 暴露给用户（"30 次"）。这是 Rust 自创的信息暴露，且与 `plugin.json` 的 UI 描述不符 | 行文本改为 `"{path}\t{relative_time}"`，去掉 count | 无（纯文案） |
| QS-10 | `HideOverlay` 与 `NoteExplorer` 的优先级 | `QuickSwitch.ahk:160-171`：非对话框时先隐藏浮层，**然后仍然**做资源管理器记录（`if (h != 0 && cls = CabinetWClass && lastExplorerFg != h)`）——两个动作都做 | `kf-core`/`kf-engine`：`quickswitchui.rs:328-342` 先 `act = HideOverlay`，再 `if fg.is_explorer && ... { if act == PollAction::None { act = NoteExplorer } }` —— **HideOverlay 优先，NoteExplorer 被丢弃** | SEMANTIC | 浮层可见时切到资源管理器：AHK 既隐藏浮层**又**记录该目录；Rust 只隐藏，**丢掉这次目录记录** → "最后前台资源管理器目录"漏记一次。叠加 QS-02（本就无 COM 枚举）时被掩盖，修好 QS-02 后会现形 | `PollAction` 改成能表达两个动作（返回 `Vec<PollAction>` 或加 `HideOverlayAndNoteExplorer` 变体），`poll_once` 的 match 跟着改 | 改枚举会波及 `quickswitchui` 的 21 个测试与 `selftest.rs:221` |
| QS-11 | 历史落盘的原子性 | `HistoryStore.ahk:114-117`：`FileDelete` 然后 `FileAppend`（非原子，中途失败留空文件） | `kf-core/src/quickswitch/history.rs:218-231`：写 `.tmp` 再 `rename`（原子） | EXTRA | AHK 中途失败会把用户全部历史变成空文件；Rust 不会。用户可见：Rust 更好，但这是偏离 | 保留。在 `docs/CONTRACTS.md` 记为有意改进 | 无 |
| QS-12 | 排除前缀的大小写敏感性 | `HistoryStore.ahk:177` `SubStr(path,1,StrLen(pre)) = pre` —— **区分大小写**（注释却写"大小写不敏感"，注释与实现相反） | `kf-core/src/quickswitch/history.rs:183-192` `to_lowercase().starts_with()` —— **不区分** | SEMANTIC | 用户配排除前缀 `D:\Temp`：AHK 对 `d:\temp\...` 不生效（照样收集）；Rust 生效。用户可见：AHK 下"排除不干净" | 保留 Rust 行为（符合 Windows 路径语义）。在 CONTRACTS 记录"按注释而非按 AHK 实现" | 无 |
| QS-13 | 裁剪时的排序确定性 | `HistoryStore.ahk:202-215` `HistSortByLastAccessDesc`：插入排序，**只按 lastAccess**，同值时顺序取决于 Map 遍历序（不确定） | `history.rs:125-129`：`last_access` 降序 + `path` 升序 tie-break | EXTRA | 无用户可见差异（除非大量同时间戳），但 AHK 两次保存可能得到不同文件，Rust 逐字节稳定 | 保留 | 无 |
| QS-14 | 轮询间隔下限 | `QuickSwitch.ahk:144` `SetTimer(_QuickSwitchPoll, QSCFG.pollIntervalMs)` —— 用户配 0/极小值直接生效（SetTimer 自身下限 ~10ms） | `kf-engine/src/quickswitchpoll.rs:54-62` `interval_ms.max(50)` | EXTRA | 用户配 `pollIntervalMs=10` 时 AHK 真按 10ms 轮询（CPU 飙高）；Rust 夹到 50ms。用户可见：Rust 更稳 | 保留 | 无 |
| QS-15 | `clear_history` 的失败处理 | `QuickSwitch.ahk:313-322`：失败只 `QSLogWarn`（静默），成功后刷新 `QSSTATE.histStore` | `pluginhost.rs:585-589` `history::clear(...).map(...)` —— 失败 `Err` 冒泡到 `invoke_action` → `record_error` → `plugin_error` 事件 + 日志 | SEMANTIC | AHK 静默；Rust 会记错误。用户可见：无（都没清掉），但历史文件被占用时 Rust 每清一次就堆一条错误记录 | 保留（错误可见更好），或按 AHK 改成只 warn。建议保留并在 CONTRACTS 记录 | 无 |
| QS-16 | `FileDialogGeneric` 死常量 | `DialogInspector.ahk:21` `static FileDialogGeneric := "file_dialog_generic"` 定义存在，但 `DlgClassify` 在 `:98` 明确**不再返回它**（2026-09-13 修误判） | `kf-engine/src/dialoginspector.rs:30-45` 枚举里**没有**该变体 | EXTRA | 无（AHK 那个常量已无返回点，全仓 grep 只有定义处） | 无需改 | 无 |

---

## 已核对为一致

### 插件宿主 / 清单 / 权限 / 设置

- 权限词表 6 项冻结（`PluginManager.ahk:13` ↔ `kf-core/src/apibridge.rs:106-113`）
- 权限→命名空间映射 6 条，含三处不直观项：clipboard→selection、run→run+send、settings→config（`APIBridge.ahk:21-28` ↔ `apibridge.rs:91-103`）
- 注册校验顺序：id 空 → entry 缺 → 重复（先到者胜）→ 权限词表外整包拒绝（`PluginManager.ahk:67-98` ↔ `pluginmgr.rs:321-375`；`:822-834` 有"重复检查先于权限检查"的顺序锁定测试）
- 孤儿动作注册拒绝（`PluginManager.ahk:29-33` ↔ `pluginmgr.rs:435-459`）
- 动作缺席只记日志、**不进** `Errors`、**不发** `plugin_error`（`PluginManager.ahk:47-50` ↔ `pluginmgr.rs:485-496` + `:900-920` 测试）
- 动作异常隔离：不 panic、不冒泡、返回 false（`PluginManager.ahk:52-57` ↔ `pluginmgr.rs:498-509`）
- 成功路径不落盘（`PluginManager.ahk:180-190` ↔ `pluginmgr.rs` 模块文档 + `:738-741` 断言 `logs.is_empty()`）
- 入口缺失 `func` 回落 `"Register"`（`PluginManager.ahk:114` ↔ `pluginmgr.rs:96,157-163`）
- 入口失败不注销插件、动作仍可用（`PluginManager.ahk:120-125` ↔ `pluginmgr.rs:399-420`）
- `plugin_loaded` / `plugin_error` 事件载荷字段 `pluginId`/`message`（`PluginManager.ahk:94,175` ↔ `pluginmgr.rs:370-373,615-620`）
- 重复权限声明无害（AHK 不查重 ↔ `pluginmgr.rs:805-819` 测试锁定"原始声明保留两项、授权集合去重后一项"）
- 同一动作名分属不同插件不撞（`PluginManager.ahk:34` 拼 `pluginId ":" actionId` ↔ `pluginmgr.rs:291` 用二元组）
- 同名动作重复注册后到者覆盖（`PluginManager.ahk:34` ↔ `pluginmgr.rs:965-1001` 测试）
- 设置存储格式：扁平键 `<pluginId>:<key>`、值一律字符串、结构化由插件自行编码（`ConfigProvider.ahk:8-9,50-52` ↔ `pluginconfig.rs:543-546` + `:458-481`）
- 设置文件路径 `<生成脚本目录>\..\data\plugin-settings.json`（`ConfigProvider.ahk:12-14` ↔ `pluginconfig.rs:333-335`）
- 文件不存在 = 空串而非错误（`ConfigProvider.ahk:54-64` ↔ `pluginconfig.rs:344-349`）
- `ScriptHost` 能力已被 `Executor::run` + `quote_if_space` 覆盖，`RunWait` 分支在 AHK 侧从未被调用（`ScriptHost.ahk:15-29` + `APIBridge.ahk:180` 第三实参恒 true ↔ `kf-core/src/scripthost.rs:28-68`）

### everything_search

- 通道三级优先：box-ipc（0x40C）→ es-cli → gui-launch（`EverythingProviders.ahk:325-456` + `EverythingSearch.ahk:240-252` ↔ `esearchcmd.rs:236-282`）
- 0x40C 载荷格式：`KFC1` + max/sort_prop/sort_desc/qlen + query UTF-8，20 字节头（`EverythingHost.ahk:228-243` ↔ `searchbridge.rs:70-85` ↔ `command-input/src/search/bridge.rs:63-85`，两侧各有 golden 测试）
- 0x40C 镜像格式：`KFM1` + count + N×(flags/nlen/name+NUL/plen/path+NUL)（`EverythingHost.ahk:290-322` ↔ `searchbridge.rs:90-151` ↔ `command-input/src/search/bridge.rs:98-123`）
- 镜像段名 `Local\KeyFlux-CommandInput-Search-v1`、发送超时 3500ms（> 命令框内部 3s）（`EverythingHost.ahk:159-160` ↔ `searchbridge.rs:51-54`）
- 0x40C 失败自动回落 es.exe，行为与升级前一致（`EverythingSearch.ahk:244-249` ↔ `esearchcmd.rs:246-254`）
- 结果双行版式：title = 文件名、subtitle = 完整路径（兼作图标签名）（`EverythingResults.ahk:74-85` ↔ `searchbridge.rs:238-256`）
- KFR3 载荷 16 字节头 + N×(tlen/title/slen/sub)，selected=-1 表示无高亮（`EverythingHost.ahk:333-369` ↔ `kf-core/src/resultpayload.rs` + `searchbridge.rs:238-256`）
- 触发键必须是本次会话的**第一个**字符（`EverythingSession.ahk:175-181` ↔ `esession.rs:195-203`）
- 控制字符不进检索词（回车在 OnChar 里是 `\n`）（`EverythingSession.ahk:170-173` ↔ `esession.rs:190-193`）
- 已激活后 OnChar 只消费、不做缩写匹配/双份回显（`EverythingSession.ahk:207-209` ↔ `esession.rs:210-212`）
- 高亮环形滚动（`EverythingSession.ahk:356-367` ↔ `esession.rs:264-278`）
- 检索词未变不重查（`EverythingSession.ahk:474-478` ↔ `esession.rs:242-253`）
- 检索词以命令框 WM_GETTEXT 为唯一真源（`EverythingSession.ahk:460-479` ↔ `esearchcmd.rs:114-153` + `commandbox::read_box_text`）
- 必须设结果条数上限的理由（英文短词数万条 + 4MiB 载荷上限）（`EverythingSearch.ahk:15-29` ↔ `esession.rs:45-50` + `esearch.rs:94-95`）
- 空检索词不查询（`EverythingSearch.ahk:226-227` ↔ `esession.rs:236-240`）
- 查询必须放后台线程、不阻塞钩子线程（AHK 用 SetTimer，Rust 用 `std::thread::spawn` + 结果通道）（`EverythingSession.ahk:193-203` ↔ `esearchcmd.rs:142-198`）
- 同一时刻只允许一个查询在飞（AHK 同步天然串行 ↔ `esearchcmd.rs:182-184` 的 `ESEARCH_BUSY`）

### quick_switch

- `history.tsv` 路径 `data\quickswitch\history.tsv`（`QuickSwitch.ahk:475-477` ↔ `pluginhost.rs:302-312`，且有 `:891-898` 测试锁死）
- `history.tsv` 格式 `<path>\t<count>\t<lastAccess>`、UTF-8 **无 BOM**、LF 结尾（`HistoryStore.ahk:5-8` ↔ `history.rs:3-9` + `:324-331` 测试）
- 含控制字符（<0x20）的路径一律拒绝（`HistoryStore.ahk:184-190` ↔ `history.rs:50-52`）
- 单行损坏只跳过该行并计数，不丢整份（`HistoryStore.ahk:40-54` ↔ `history.rs:70-115`）
- 排除前缀过滤不删数据、返回新表（`HistoryStore.ahk:146-158` ↔ `history.rs:195-201`）
- 清空 = 写空文件、保留文件本身（`HistoryStore.ahk:124-143` ↔ `history.rs:234-241`）
- 评分公式 `2.0·e^(-age/3d) + 0.5·ln(1+count) + 6.0·(path==explorerDir)`，半衰期 `3*86400`（`FolderRanker.ahk:16-53` ↔ `rank.rs:22-141`）
- 相对时间 5 档阈值 60/3600/86400/172800（`FolderRanker.ahk:76-95` ↔ `rank.rs:89-109`）
- `RankRecent` 总序 = score↓ → path↑ → lastAccess↓（`FolderRanker.ahk:99-118` ↔ `rank.rs:154-161`）
- `RankByTime` 总序 = lastAccess↓ → path↑，且**不**应用 Explorer 加权（`FolderRanker.ahk:64-72,120-129` ↔ `rank.rs:167-180`）
- 对话框判别签名：`Edit 1152` 且无 `ComboBox 1136` → FolderPicker；`Edit 1148` → FileOpen；`Edit 1001` → FileSave；有 shell 视图但缺签名控件 → **不是**文件对话框（`DialogInspector.ahk:82-99` ↔ `dialoginspector.rs:143-159`）
- 文件夹选择器必须先判（否则 1152 被当文件名框）（`DialogInspector.ahk:83-86` ↔ `dialoginspector.rs:144-147`）
- AHK 警告框签名：`RichEdit20W` 或按钮 id ∈ {65400,65401,65405,65411}（`DialogInspector.ahk:65-80` ↔ `dialoginspector.rs:114-117,139-141`）
- MsgBox 判据 `edits==0 && statics>0 && total<=8`（`DialogInspector.ahk:101-102` ↔ `dialoginspector.rs:162-164`）
- 枚举子控件**不过滤可见性**（保存框带故意隐藏的 `Edit 1152`）（`DialogInspector.ahk:54-77` ↔ `dialoginspector.rs:203-212`）
- 读目录只认 `ToolbarWindow32`、W/A 双变体都读、**优先 A**、已取到则不再覆盖但继续计数（`DialogInspector.ahk:115-150` ↔ `dialoginspector.rs:315-370`）
- 路径抽取：从盘符 `X:\` 或 `\\server` 起始截到末尾（`DialogInspector.ahk:287-295` ↔ `dialoginspector.rs:241-264`）
- ANSI 解码必须按 CP_ACP 而非 UTF-8（否则中文路径读不出）（`DialogInspector.ahk:276-284` ↔ `dialoginspector.rs:423-449`）
- 跳转双闸门：`DirExist(path)` + `WinActive(hwnd)`（`DialogInspector.ahk:159-171` ↔ `dialoginspector.rs:509-520`）
- 聚焦：`Alt+D` → 120ms → `ControlGetFocus` 空则 `Ctrl+L` → 120ms → 仍空 = `focus_fail`（`DialogInspector.ahk:173-184` ↔ `dialoginspector.rs:555-569`）
- `SendText` 真实注入，禁控件直写（`DialogInspector.ahk:186` ↔ `dialoginspector.rs:715-753`）
- 发 Enter 前 TOCTOU 复核前台（`DialogInspector.ahk:189-195` ↔ `dialoginspector.rs:532-539`）
- **全程零 Esc**（`DialogInspector.ahk:6` ↔ `dialoginspector.rs:497-498`）
- `JumpError` 五类 reason 字符串 `empty/dir_missing/win_inactive/focus_fail/send_error` 逐字一致（`DialogInspector.ahk:154` ↔ `dialoginspector.rs:480-491`）
- 浮层锚点四档 Right→Below→Above→Fallback；`gap=8 / wantW=420 / minW=240 / rowH=22 / chromeH=44 / minH=80`（`QuickSwitchUI.ahk:84-153` ↔ `quickswitchui.rs:126-186`，常量在 `:91-104`）
- 兜底档降为 `overlayRowsCompact`（默认 4）行（`QuickSwitchUI.ahk:143` ↔ `quickswitchui.rs:173`）
- 浮层不激活：`WS_EX_NOACTIVATE` + `SW_SHOWNOACTIVATE`（`QuickSwitchUI.ahk:53` 的 `+E0x08000000` 与 `Show("NA")` ↔ `quickswitchoverlay.rs:203-241`）
- 浮层为顶层工具窗（AHK `+AlwaysOnTop +ToolWindow -Caption` ↔ `WS_EX_TOPMOST\|WS_EX_TOOLWINDOW\|WS_POPUP`）
- 命中测试：标题区（chrome）不算行、超出候选数的空白行算 `Inside`（`QuickSwitchUI.ahk` 的 ListView 原生行为 ↔ `quickswitchui.rs:218-232` + `:687-738` 测试）
- 轮询只在句柄跳变时采集，不在每 tick 重复（`QuickSwitch.ahk:173-174` ↔ `quickswitchui.rs:345-349`）
- 资源管理器类名 `CabinetWClass` / `ExploreWClass`（`QuickSwitch.ahk:166` ↔ `quickswitchpoll.rs:123`）
- 先判类名 `#32770` 再枚举子控件（`QuickSwitch.ahk:157` ↔ `quickswitchpoll.rs:119-120`）
- 默认轮询 800ms（`QuickSwitch.ahk:52` ↔ `quickswitchpoll.rs:37`）
- 浮层按对话框中心所在显示器的工作区算锚点（`QuickSwitchUI.ahk:98-113` ↔ `quickswitchoverlay.rs:115-139` 用 `MonitorFromWindow`）
- 两个动作 id 与 `plugin.json` 的 `provides.actions` 一致：`goto` / `clear_history`（`main.ahk:46-52` ↔ `pluginhost.rs:578-590`，`:744-755` 测试锁定）

---

## 该域对齐度总结

**整体对齐度约 45%。** 三个子域差距很大：

1. **插件宿主（PLG）约 55%**：生命周期与权限门控这两层**逐条对齐**（注册顺序、错误隔离、事件、先到者胜、动作表语义都有测试互锁），但**能力面几乎空白**——`ApiView` 只有权限查询、零个能力方法（PLG-04）。这意味着"插件框架"在 Rust 侧只完成了"能加载、能记错、能查权限"，没完成"插件能做事"。两个内置插件能跑是因为能力被硬编码进引擎，不是因为框架通了。此外 `entry.late` 与停用表两条声明驱动路径是死的。

2. **everything_search（ESE）约 40%**：协议层（0x40C/KFR3/镜像）**逐字节对齐且有双侧 golden 测试**，状态机骨架（触发键、捕获锁、控制字符、环形滚动、检索词真源、后台查询）也对齐。缺的是**全部"体验层"**：种子采集（选中文字直接搜索，这是插件第一卖点）、Everything 静默拉起、排序对齐（两条通道都偏）、IME 组合态判定、错误文案、预热、鼠标点选回推（0x409 断在 wParam=0）、以及"打开文件"这个最常用动作的行为（`/select` vs 默认程序）。其中 ESE-11 与 ESE-14 是**日常必踩**的两条。


3. **quick_switch（QS）约 30%**：纯逻辑层（history 格式、rank 公式、dialoginspector 判别与跳转闸门）移植得**非常忠实**，连注释与实现相反的 bug 都按注释修了。但**编排层几乎全缺**：九项设置只读两项、资源管理器目录采集（权重最高的候选来源）没有、自动跳转（招牌行为）没有、浮层双模式没有、热键挂起没有、插件日志没有。`rank_by_time` 与 `PollAction::NoteExplorer` 是两个"写了但生产路径无消费"的空壳，说明移植时把纯逻辑做完了、接线没做。

**最该先修的三条**（用户可感知、改动可控）：
- **ESE-14**（IME 组合态不判）：中文用户按回车必踩，改动只有一处 `if`。
- **ESE-11**（打开方式）：搜到文件按回车变成"打开"而不是"定位"，日常最高频。
- **QS-01**（九项设置只读两项）：用户改设置完全无效，且 `collectEnabled` 关不掉意味着临时目录会持续污染历史。

**结构性欠账**（要单独立项）：PLG-04（API 能力面）、QS-02（Shell COM 枚举）、QS-03（自动跳转）。这三条都不是"补一个函数"，而是"补一层"。

---

## 统计


| 类型 | 条数 |
|---|---|
| MISSING | 18 |
| SEMANTIC | 19 |
| EXTRA | 6 |
| DEAD | 1 |
| **合计** | **44** |

按子域：

| 子域 | 条数 | MISSING | SEMANTIC | EXTRA | DEAD |
|---|---|---|---|---|---|
| 插件宿主 PLG | 10 | 3 | 5 | 2 | 0 |
| everything_search ESE | 18 | 8 | 9 | 0 | 1 |
| quick_switch QS | 16 | 7 | 5 | 4 | 0 |

> 说明：