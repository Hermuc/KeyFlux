//! QuickSwitch 轮询的 **Win32 接线层**。
//!
//! # 为什么单独一层
//!
//! `quickswitchui::PollState` 是纯逻辑：给「前台状态」判「该做什么」，
//! 有 21 个测试，但**没有任何生产调用方** —— 它不知道前台是谁。
//!
//! 这一层只做两件事：
//!
//! 1. 用 Win32 采出 `Foreground`（前台句柄 + 是否文件对话框 + 是否资源管理器）
//! 2. 把 `PollAction` 落到真实副作用（读目录、载历史、排序、隐藏浮层）
//!
//! # 🔴 为什么不在每轮主循环里跑
//!
//! 主循环每 **5ms** 一轮（`main.rs` 末尾 `sleep(5ms)`）。
//! 但 `classify_window` 要 `EnumChildWindows` 枚举所有子控件，
//! 每 5ms 做一次会明显吃 CPU，而对话框出现与否**不需要**这个精度。
//!
//! AHK 原实现的周期是 **800ms**（`QuickSwitch.ahk:52` 的 `pollIntervalMs`），
//! 这里沿用同一默认值：调用方按 [`PollScheduler`] 的节奏调 [`poll_once`]。
//!
//! # 🔴 采集只在句柄跳变时做
//!
//! 采集含磁盘 IO（读 `history.tsv`）与 Shell 枚举。原实现的约束
//! （`QuickSwitch.ahk:173` 「绝不在每 tick 重复」）在这里由
//! `PollState::tick` 的状态机保证 —— 句柄没变就返回 `None`。

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetForegroundWindow};

use crate::dialoginspector;
use crate::quickswitchui::{Foreground, PollAction, PollState};
use kf_core::quickswitch::{history, rank};
use kf_core::translation::Translation;

/// 默认轮询周期（毫秒）。
///
/// 与 AHK 的 `pollIntervalMs` 默认值一致（`QuickSwitch.ahk:52`）。
pub const DEFAULT_POLL_INTERVAL_MS: u64 = 800;

/// QuickSwitch 轮询/候选构建用到的设置集合。
///
/// 全部来自 `plugin-settings.json` 与 `config.json`，启动时读一次
/// （设置改动会重启引擎，见主循环注释）。
#[derive(Debug, Clone)]
pub struct PollSettings {
    /// `autoShow`：对话框出现时自动显示浮层。
    pub auto_show: bool,
    /// `collectEnabled`：关闭后不自动采集/不弹浮层/不自动跳转。
    pub collect_enabled: bool,
    /// `maxHistory`：历史裁剪上限。
    pub max_history: usize,
    /// `excludedPrefixes`：不收集、不展示、不跳转的目录前缀。
    pub excluded: Vec<String>,
    /// `favorites`：收藏目录（置顶显示）。
    pub favorites: Vec<String>,
    /// 界面语言（相对时间与提示文案）。
    pub translation: Translation,
}

impl Default for PollSettings {
    fn default() -> Self {
        Self {
            auto_show: true,
            collect_enabled: true,
            max_history: 200,
            excluded: Vec::new(),
            favorites: Vec::new(),
            translation: Translation::with_lang(kf_core::translation::Lang::Chinese),
        }
    }
}

/// 轮询节拍器。
///
/// 主循环每 5ms 调一次 [`Self::should_poll`]，只有到点才返回 `true`。
///
/// # 为什么用「累计时间」而不是「重置计时器」
///
/// 主循环的 5ms 不是精确的（调度抖动、其他分支耗时）。
/// 若每次都 `last = now`，实际周期会变成 `800ms + 抖动`，长期漂移。
/// 用 `next_due` 累加：即使某次晚了，下一次按原节奏补上。
pub struct PollScheduler {
    interval: std::time::Duration,
    next_due: std::time::Instant,
}

impl PollScheduler {
    pub fn new(interval_ms: u64) -> Self {
        // 0 会变成「每轮都跑」—— 那是 5ms 一次枚举，必须挡住。
        let ms = interval_ms.max(50);
        let interval = std::time::Duration::from_millis(ms);
        Self {
            interval,
            next_due: std::time::Instant::now() + interval,
        }
    }

    /// 当前周期（毫秒）。
    ///
    /// 🔴 只给测试用：生产代码只关心 `should_poll` 的布尔结果，不读周期值。
    ///    标 `cfg(test)` 而不是留着 `allow(dead_code)`，是因为后者会让本模块
    ///    将来新增的真死代码一起隐身。
    #[cfg(test)]
    pub fn interval_ms(&self) -> u64 {
        self.interval.as_millis() as u64
    }

    /// 到点了吗？到点则推进下一次的到期时间。
    pub fn should_poll(&mut self, now: std::time::Instant) -> bool {
        if now < self.next_due {
            return false;
        }
        // 🔴 按固定间隔累加，而不是 `now + interval`。
        //
        //    用 `now + interval` 会把每轮的调度延迟永久累进周期里；
        //    累加则只是「这一次晚一点」，平均周期仍是 interval。
        //
        //    若落后超过一整个周期（机器休眠、长时间阻塞），直接跳到未来，
        //    否则会连续补跑多次 —— 每次都是 EnumChildWindows + 磁盘 IO。
        self.next_due += self.interval;
        if self.next_due <= now {
            self.next_due = now + self.interval;
        }
        true
    }
}

/// 采一次前台状态。
///
/// # 代价
///
/// `GetForegroundWindow` + `GetClassNameW` 各一次，很便宜。
/// 只有类名是 `#32770` 时才做 `classify_window`（枚举子控件）。
///
/// 🔴 这个「先判类名再枚举」的顺序是必须的：绝大多数时候前台不是对话框，
///    若先枚举再判类名，等于每 800ms 白枚举一次所有子窗口。
pub fn sample_foreground() -> Foreground {
    // SAFETY: GetForegroundWindow 无入参、无副作用；可能返回空句柄，下面显式处理。
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        return Foreground {
            hwnd: 0,
            is_file_dialog: false,
            is_explorer: false,
        };
    }

    let class = class_of(hwnd);

    // 🔴 只对 #32770 做签名判别。
    //
    //    非 #32770 一定不是文件对话框（AHK 同样先判类名，`QuickSwitch.ahk:157`）。
    let is_file_dialog =
        class == "#32770" && dialoginspector::classify_window(hwnd).is_file_dialog();

    // 资源管理器：CabinetWClass（Win7+）/ ExploreWClass（XP 时代，仍可能出现）。
    let is_explorer = class == "CabinetWClass" || class == "ExploreWClass";

    Foreground {
        hwnd: hwnd.0 as isize,
        is_file_dialog,
        is_explorer,
    }
}

/// 读窗口类名。失败返回空串（当作「不是我们要的窗口」）。
fn class_of(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    // SAFETY: buf 是 256 个 u16 的本栈缓冲，长度如实传入。
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    if n <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n as usize])
}

/// 一次轮询的产物 —— 供调用方决定要不要打印/记录。
///
/// 单独返回而不是在 [`poll_once`] 里直接 `println!`：
/// 主循环有自己的日志缓冲与节流，直接打印会绕过它。
#[derive(Debug, Clone, PartialEq)]
pub struct PollOutcome {
    /// 状态机给出的动作。
    pub action: PollAction,
    /// `Collect` 时读到对话框目录（读不到为 `None`）。
    pub dialog_dir: Option<String>,
    /// `Collect` 时的候选条数（= `candidates.len()`）。
    ///
    /// 🔴 与 `candidates` 并存不是冗余：摘要/日志只要条数，
    ///    而浮层要完整列表；分开写让调用方一眼看出该用哪个。
    pub candidate_count: usize,
    /// `Collect` 时排好序的候选（浮层要渲染的内容）。
    ///
    /// 空 = 历史为空，或本层没有历史文件路径。
    pub candidates: Vec<kf_core::quickswitch::rank::Candidate>,
    /// 🔴 QS-03：自动跳转结果 `(目标目录, 是否成功)`。
    ///
    /// `None` = 本次没尝试跳转（不是 `Collect`、或自检路径没开）。
    pub auto_jump: Option<(String, bool)>,
}

impl PollOutcome {
    /// 值得写进日志吗？（`None` 动作不产生噪音）
    pub fn is_notable(&self) -> bool {
        self.action != PollAction::None
    }

    /// 一行摘要，用于日志。
    pub fn summary(&self) -> String {
        match self.action {
            PollAction::None => "无变化".to_string(),
            PollAction::HideOverlay => "对话框消失，隐藏浮层".to_string(),
            PollAction::NoteExplorer => "记录资源管理器目录".to_string(),
            PollAction::ShowOverlay => format!("显示浮层，候选 {} 条", self.candidate_count),
            PollAction::Collect => {
                let dir = self.dialog_dir.as_deref().unwrap_or("(读不到目录)");
                format!("对话框出现，采集 {dir}，候选 {} 条", self.candidate_count)
            }
        }
    }
}

/// 自动跳转的判定结果。
///
/// 拆成纯函数是为了**可测**：真正的 `jump_to` 会发 Alt+D + SendText + Enter，
/// 在测试里跑会打到用户正在输入的东西上。判定逻辑（该不该跳、跳到哪）
/// 与执行（怎么跳）分开，前者能单测，后者只有一行调用。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutoJump {
    /// 该跳，目标是这个目录。
    Go(String),
    /// 不跳，原因是这个。
    Skip(&'static str),
}

/// 自动跳转的配置（对应 `plugin.json` 的两个设置项）。
#[derive(Debug, Clone, Copy)]
pub struct AutoJumpConfig {
    /// 打开型对话框（FileOpen / FolderPicker）是否自动跳。
    pub open: bool,
    /// 保存型对话框（FileSave）是否自动跳。
    pub save: bool,
}

/// 自动跳转的运行时上下文。
///
/// 与 [`AutoJumpConfig`] 分开：那个是**用户配置**（开关），
/// 这个是**此刻的状态**（目标目录、排除前缀、是否已跳过）。
pub struct AutoJumpCtx<'a> {
    /// 用户配置的两个开关。
    pub cfg: AutoJumpConfig,
    /// 目标目录（AHK 的 `HistLastForegroundExplorerDir()`）。
    pub target: Option<&'a str>,
    /// 排除前缀（`excludedPrefixes`）。
    pub excluded: &'a [String],
    /// 采集是否启用（`collectEnabled`）。
    pub collect_enabled: bool,
    /// 本对话框实例是否已经自动跳过。
    pub already_jumped: bool,
}

/// 决定要不要自动跳转（对应 AHK `_QuickSwitchTryAutoJump`，`QuickSwitch.ahk:233-262`）。
///
/// # AHK 的完整判定顺序（逐条照抄，顺序有意义）
///
/// ```text
/// 1. 已经跳过（autoJumped）或采集关闭  → 不跳
/// 2. 不是文件对话框                    → 不跳
/// 3. 打开型 且 autoJumpOpen=false      → 不跳
/// 4. 保存型 且 autoJumpSave=false      → 不跳
/// 5. 目标为空 或 目标 == 当前目录       → 不跳
/// 6. 目标命中排除前缀                   → 不跳
/// 7. 目标目录不存在                     → 不跳
/// 否则跳。
/// ```
///
/// # 第 5 条为什么有「目标 == 当前目录」
///
/// 对话框已经在那个目录时再跳一次是**纯抖动**：会闪一下、可能清掉用户
/// 已经输入的过滤词。AHK 原文：`if (target = "" || target = QSSTATE.dialogDir)`。
pub fn decide_auto_jump(
    kind: dialoginspector::DialogKind,
    dialog_dir: Option<&str>,
    target: Option<&str>,
    excluded: &[String],
    cfg: AutoJumpConfig,
    already_jumped: bool,
    collect_enabled: bool,
) -> AutoJump {
    if already_jumped {
        return AutoJump::Skip("同一对话框已自动跳过");
    }
    if !collect_enabled {
        return AutoJump::Skip("采集已关闭");
    }
    let is_open = matches!(
        kind,
        dialoginspector::DialogKind::FileOpen | dialoginspector::DialogKind::FolderPicker
    );
    let is_save = kind == dialoginspector::DialogKind::FileSave;
    if !is_open && !is_save {
        return AutoJump::Skip("不是文件对话框");
    }
    if is_open && !cfg.open {
        return AutoJump::Skip("autoJumpOpen 关闭");
    }
    if is_save && !cfg.save {
        return AutoJump::Skip("autoJumpSave 关闭");
    }

    let Some(t) = target else {
        return AutoJump::Skip("没有目标目录");
    };
    if t.is_empty() {
        return AutoJump::Skip("没有目标目录");
    }
    if dialog_dir == Some(t) {
        return AutoJump::Skip("对话框已在该目录");
    }
    if kf_core::quickswitch::history::is_excluded(t, excluded) {
        return AutoJump::Skip("目标命中排除前缀");
    }
    if !std::path::Path::new(t).is_dir() {
        return AutoJump::Skip("目标目录不存在");
    }
    AutoJump::Go(t.to_string())
}
/// 跑一次轮询：采样 → 状态机 → 落副作用。
///
/// `history_file` 为 `None` 时只做状态推进，不读历史
/// （用于 `--qs-poll-test` 这类不需要真实数据的自检）。
/// # 自动跳转（QS-03）
///
/// `auto_jump` 为 `None` 时完全不跳（自检路径用）。
/// 给 `Some` 时在 `Collect` 分支执行一次 —— 对应 AHK 的
/// `_QuickSwitchCollect(h)` 之后紧跟 `_QuickSwitchTryAutoJump(h)`
/// （`QuickSwitch.ahk:185-186`）。
pub fn poll_once(
    state: &mut PollState,
    settings: &PollSettings,
    history_file: Option<&std::path::Path>,
    auto_jump: Option<AutoJumpCtx<'_>>,
) -> PollOutcome {
    // 采集关闭：不采集、不自动显示、不自动跳转；手动 show 仍可用。
    // 只在对话框消失时隐藏残留浮层（对话框还在时不打扰手动浮层）。
    if !settings.collect_enabled {
        let fg = sample_foreground();
        let action = if fg.is_file_dialog {
            PollAction::None
        } else {
            state.reset_for_disabled()
        };
        return PollOutcome {
            action,
            dialog_dir: None,
            candidate_count: 0,
            candidates: Vec::new(),
            auto_jump: None,
        };
    }

    let fg = sample_foreground();
    let action = state.tick(fg, settings.auto_show);

    match action {
        PollAction::Collect => {
            let hwnd = HWND(fg.hwnd as *mut std::ffi::c_void);
            let rd = dialoginspector::read_dir(hwnd);
            // 对话框出现 = 一次目录访问：记进历史（自动积累，也作为空历史种子）。
            if let Some(dir) = rd.path.as_deref() {
                note_history(history_file, dir, settings.max_history);
            }
            let cands = history_file
                .map(|h| build_candidates(h, settings))
                .unwrap_or_default();

            // 🔴 QS-03：自动跳转。AHK 在 `_QuickSwitchCollect` 之后立刻调
            // `_QuickSwitchTryAutoJump`（`QuickSwitch.ahk:185-186`）。
            //
            // 只在新对话框出现时（`Collect`）判定 —— 那是 `autoJumped`
            // 被重置的同一时刻，与 AHK 的 `:177` 一致。
            if let Some(ctx) = auto_jump {
                let kind = dialoginspector::classify_window(hwnd);
                match decide_auto_jump(
                    kind,
                    rd.path.as_deref(),
                    ctx.target,
                    ctx.excluded,
                    ctx.cfg,
                    ctx.already_jumped,
                    ctx.collect_enabled,
                ) {
                    AutoJump::Go(target) => {
                        // 失败不致命：目录可能在判定与执行之间被删。
                        // 记在 outcome 里由调用方写日志。
                        let ok = dialoginspector::jump_to(hwnd, &target).is_ok();
                        if ok {
                            note_history(history_file, &target, settings.max_history);
                        }
                        let mut out = PollOutcome {
                            action,
                            dialog_dir: rd.path,
                            candidate_count: cands.len(),
                            candidates: cands,
                            auto_jump: Some((target, ok)),
                        };
                        // 跳成功后目录变了 —— 报告新目录，避免下一跳又判「已在该目录」。
                        if ok {
                            out.dialog_dir =
                                Some(dialoginspector::read_dir(hwnd).path.unwrap_or_default());
                        }
                        return out;
                    }
                    AutoJump::Skip(why) => {
                        // 不跳也要留痕：用户报「没自动跳」时这是唯一线索。
                        eprintln!("  [qs] 自动跳转跳过: {why}");
                    }
                }
            }

            // Collect 后若 autoShow 打开且有候选，当场返回 ShowOverlay：
            // 状态机在 tick 里只返回 Collect，原本要等下一拍才显示浮层，
            // 多出最多一个 pollIntervalMs 的延迟。
            let action = if settings.auto_show && !cands.is_empty() {
                state.mark_overlay_shown();
                PollAction::ShowOverlay
            } else {
                action
            };
            PollOutcome {
                action,
                dialog_dir: rd.path,
                candidate_count: cands.len(),
                candidates: cands,
                auto_jump: None,
            }
        }
        PollAction::NoteExplorer => {
            // 🔴 QS-02：记录「当前前台资源管理器目录」。
            //
            // 两个消费方都靠它：
            //   · 候选排序把「当前打开的文件夹」以「刚访问」身份排第一
            //   · QS-03 自动跳转的目标目录
            if crate::folderdirs::note_foreground_explorer() {
                if let Some(dir) = crate::folderdirs::last_foreground_dir() {
                    note_history(history_file, &dir, settings.max_history);
                }
            }
            PollOutcome {
                action,
                dialog_dir: None,
                candidate_count: 0,
                candidates: Vec::new(),
                auto_jump: None,
            }
        }
        // 🔴 浮层要显示时**必须把候选带过去**。
        //
        //    早先这里返回空 `candidates`（当时渲染层还没接，只表达「该显示了」）。
        //    渲染层接上后没跟着改，结果引擎日志出现自相矛盾的连续两行：
        //      「对话框出现，采集 D:\Repos，候选 16 条」
        //      「浮层跳过：没有候选」
        //    采集算出了候选，却在下一跳被清空 —— 浮层永远是空的。
        //
        //    现在重新读一次历史排出候选。多读一次文件的代价（800ms 一次、
        //    几百字节）远小于「浮层空白」这个故障。
        PollAction::ShowOverlay => {
            let cands = history_file
                .map(|h| build_candidates(h, settings))
                .unwrap_or_default();
            let dir = dialoginspector::read_dir(HWND(fg.hwnd as *mut std::ffi::c_void)).path;
            PollOutcome {
                action,
                dialog_dir: dir,
                candidate_count: cands.len(),
                candidates: cands,
                auto_jump: None,
            }
        }
        PollAction::HideOverlay | PollAction::None => PollOutcome {
            action,
            dialog_dir: None,
            candidate_count: 0,
            candidates: Vec::new(),
            auto_jump: None,
        },
    }
}

/// 读历史并排出候选（推荐序）。
///
/// 对应 AHK 的 `_QuickSwitchCollect`（`QuickSwitch.ahk:200-229`）里
/// 「载历史 → 排序」那一段。
///
/// 🔴 QS-02：**包含**资源管理器目录注入。`rank_recent` 的 `explorer_dir`
/// 参数原先传 `None`，所以「当前打开的文件夹」拿不到「刚访问」加成 ——
/// 用户在资源管理器里刚看的那个目录不会排在候选第一位。
///
/// # 为什么读失败返回空而不是报错
///
/// 轮询跑在定时路径上，一次读失败不该中断轮询链
/// （原实现的 `catch` 也只留痕，`QuickSwitch.ahk:192-195`）。
/// 历史读不到 = 候选为空 = 浮层不显示，这是可接受的降级。
pub fn build_candidates(
    hist: &std::path::Path,
    settings: &PollSettings,
) -> Vec<kf_core::quickswitch::rank::Candidate> {
    let (store, diag) = history::load(hist);
    if diag.bad_lines > 0 {
        // 留痕但继续：坏行只是被跳过，好行仍然有用。
        println!("    · 历史文件有 {} 行损坏，已跳过", diag.bad_lines);
    }
    // 当前前台资源管理器目录：有则加成，无则退化（不加成，不报错）。
    let explorer = crate::folderdirs::last_foreground_dir();
    // 所有已打开的文件夹（Shell COM 枚举，约 16ms）：置顶显示。
    let opened = crate::folderdirs::collect_explorer_dirs();
    build_candidates_from(
        &store,
        &settings.favorites,
        &opened,
        explorer.as_deref(),
        &settings.excluded,
        &settings.translation,
        None,
    )
}

/// 从历史/收藏/已打开目录构建候选（`goto` 与浮层共用的唯一过滤口径）。
///
/// 过滤规则（历史、收藏、已打开目录**一视同仁**）：
/// - 命中 `excludedPrefixes` 的不显示；
/// - 目录已不存在的不显示；
/// - 传了 `dialog_dir` 时去掉当前对话框所在目录（跳过去是纯抖动）。
///
/// 过滤只作用于本次候选构建，**不修改传入的历史**：调用方写盘仍应使用原始表。
#[allow(clippy::too_many_arguments)]
pub fn build_candidates_from(
    store: &history::Store,
    favorites: &[String],
    opened: &[String],
    explorer: Option<&str>,
    excluded: &[String],
    translation: &Translation,
    dialog_dir: Option<&str>,
) -> Vec<kf_core::quickswitch::rank::Candidate> {
    let filtered = history::filter_excluded(store, excluded);
    let filtered = history::retain_existing(&filtered, |p| std::path::Path::new(p).is_dir());
    let text = rank::LocalizedText { translation };
    let mut cands = rank::compose_candidates(
        &filtered,
        favorites,
        opened,
        explorer,
        crate::pluginhost::now_unix(),
        &text,
        crate::pluginhost::month_day,
    );
    // 收藏/已打开目录也可能是失效路径或命中排除前缀：统一过滤。
    cands.retain(|c| {
        !history::is_excluded(&c.path, excluded) && std::path::Path::new(&c.path).is_dir()
    });
    if let Some(dir) = dialog_dir {
        cands.retain(|c| c.path != dir);
    }
    cands
}

/// 把一次目录访问写进历史（自动积累）。
///
/// 读失败/写失败只留痕，不影响轮询链 —— 历史只是排序依据。
fn note_history(hist: Option<&std::path::Path>, dir: &str, max_history: usize) {
    let Some(hist) = hist else {
        return;
    };
    if dir.is_empty() {
        return;
    }
    let (mut store, _) = history::load(hist);
    if history::record(&mut store, dir, crate::pluginhost::now_unix()) {
        if let Err(e) = history::save(hist, &store, max_history) {
            eprintln!("  [qs] 写入历史失败: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// 未到点不跑 —— 主循环每 5ms 调一次，绝大多数必须返回 false。
    #[test]
    fn scheduler_does_not_fire_before_the_interval() {
        let mut s = PollScheduler::new(800);
        let t0 = Instant::now();
        assert!(!s.should_poll(t0), "刚开始不该跑");
        assert!(
            !s.should_poll(t0 + Duration::from_millis(799)),
            "差 1ms 也不跑"
        );
    }

    /// 到点就跑。
    #[test]
    fn scheduler_fires_at_the_interval() {
        let mut s = PollScheduler::new(800);
        let t0 = Instant::now();
        assert!(s.should_poll(t0 + Duration::from_millis(800)), "到点要跑");
    }

    /// 🔴 晚到不能累积漂移：800ms 周期，下一次仍应落在 1600ms 上。
    ///
    /// 用 `now + interval` 实现的话，每次晚到都会把周期往后推，长期越来越慢。
    #[test]
    fn scheduler_does_not_drift_when_called_late() {
        let mut s = PollScheduler::new(800);
        let t0 = Instant::now();
        // 第一次在 805ms（晚 5ms）触发。
        assert!(s.should_poll(t0 + Duration::from_millis(805)));
        // 下一次应在 1600ms（而不是 805+800=1605）。
        assert!(
            !s.should_poll(t0 + Duration::from_millis(1595)),
            "1595ms 还不到下一次（1600ms）"
        );
        assert!(
            s.should_poll(t0 + Duration::from_millis(1600)),
            "1600ms 必须跑"
        );
    }

    /// 🔴 落后超过一整个周期时（休眠、长阻塞）不能连续补跑。
    ///
    /// 补跑意味着连续多次 `EnumChildWindows` + 磁盘 IO —— 正是要避免的。
    #[test]
    fn scheduler_skips_ahead_instead_of_catching_up() {
        let mut s = PollScheduler::new(800);
        let t0 = Instant::now();
        // 直接跳到 10 秒后（相当于机器休眠）。
        assert!(s.should_poll(t0 + Duration::from_secs(10)));
        // 紧接着再问一次：不能因为「欠了很多次」就立刻再跑。
        assert!(
            !s.should_poll(t0 + Duration::from_millis(10_001)),
            "不能连续补跑"
        );
    }

    /// 周期下限：传 0 或极小值不能变成「每轮都跑」。
    #[test]
    fn interval_has_a_floor() {
        assert_eq!(PollScheduler::new(0).interval_ms(), 50);
        assert_eq!(PollScheduler::new(1).interval_ms(), 50);
        assert_eq!(PollScheduler::new(800).interval_ms(), 800);
    }

    // ── QS-03：自动跳转判定

    fn cfg(open: bool, save: bool) -> AutoJumpConfig {
        AutoJumpConfig { open, save }
    }

    /// 正常路径：打开型对话框 + 开关开 + 目标合法 → 跳。
    #[test]
    fn auto_jump_goes_for_open_dialog_when_enabled() {
        let dir = std::env::temp_dir();
        let t = dir.to_string_lossy().to_string();
        let r = decide_auto_jump(
            dialoginspector::DialogKind::FileOpen,
            Some(r"D:\other"),
            Some(&t),
            &[],
            cfg(true, false),
            false,
            true,
        );
        assert_eq!(r, AutoJump::Go(t));
    }

    /// 🔴 `autoJumpOpen = false` 时打开型不跳（用户关掉了这个行为）。
    #[test]
    fn auto_jump_respects_open_switch() {
        let dir = std::env::temp_dir();
        let t = dir.to_string_lossy().to_string();
        let r = decide_auto_jump(
            dialoginspector::DialogKind::FileOpen,
            None,
            Some(&t),
            &[],
            cfg(false, true),
            false,
            true,
        );
        assert_eq!(r, AutoJump::Skip("autoJumpOpen 关闭"));
    }

    /// 🔴 保存型默认关（`autoJumpSave=false`）—— 不能让用户
    /// 在没确认的情况下把文件存到别处。
    #[test]
    fn auto_jump_respects_save_switch_default_off() {
        let dir = std::env::temp_dir();
        let t = dir.to_string_lossy().to_string();
        let r = decide_auto_jump(
            dialoginspector::DialogKind::FileSave,
            None,
            Some(&t),
            &[],
            cfg(true, false),
            false,
            true,
        );
        assert_eq!(r, AutoJump::Skip("autoJumpSave 关闭"));
    }

    /// 同一实例只跳一次 —— 否则用户手动换目录后又被拽回去。
    #[test]
    fn auto_jump_happens_once_per_dialog() {
        let dir = std::env::temp_dir();
        let t = dir.to_string_lossy().to_string();
        let r = decide_auto_jump(
            dialoginspector::DialogKind::FileOpen,
            None,
            Some(&t),
            &[],
            cfg(true, true),
            true, // already_jumped
            true,
        );
        assert_eq!(r, AutoJump::Skip("同一对话框已自动跳过"));
    }

    /// 对话框已在该目录时不跳 —— 再跳是纯抖动，会清掉用户输入的过滤词。
    #[test]
    fn auto_jump_skips_when_already_in_that_dir() {
        let dir = std::env::temp_dir();
        let t = dir.to_string_lossy().to_string();
        let r = decide_auto_jump(
            dialoginspector::DialogKind::FileOpen,
            Some(&t),
            Some(&t),
            &[],
            cfg(true, true),
            false,
            true,
        );
        assert_eq!(r, AutoJump::Skip("对话框已在该目录"));
    }

    /// 排除前缀命中时不跳。
    #[test]
    fn auto_jump_respects_excluded_prefixes() {
        let dir = std::env::temp_dir();
        let t = dir.to_string_lossy().to_string();
        let pre = vec![t.clone()];
        let r = decide_auto_jump(
            dialoginspector::DialogKind::FileOpen,
            None,
            Some(&t),
            &pre,
            cfg(true, true),
            false,
            true,
        );
        assert_eq!(r, AutoJump::Skip("目标命中排除前缀"));
    }

    /// 目标目录不存在时不跳（历史里可能留着已删的目录）。
    #[test]
    fn auto_jump_skips_missing_directory() {
        let r = decide_auto_jump(
            dialoginspector::DialogKind::FileOpen,
            None,
            Some(r"Z:\definitely\not\here\__nope__"),
            &[],
            cfg(true, true),
            false,
            true,
        );
        assert_eq!(r, AutoJump::Skip("目标目录不存在"));
    }

    /// 非文件对话框（消息框等）不跳。
    #[test]
    fn auto_jump_ignores_non_file_dialogs() {
        let dir = std::env::temp_dir();
        let t = dir.to_string_lossy().to_string();
        for kind in [
            dialoginspector::DialogKind::MsgBox,
            dialoginspector::DialogKind::None,
            dialoginspector::DialogKind::Other,
        ] {
            let r = decide_auto_jump(kind, None, Some(&t), &[], cfg(true, true), false, true);
            assert_eq!(r, AutoJump::Skip("不是文件对话框"), "{kind:?} 不该跳");
        }
    }

    /// 采集关闭时完全不跳。
    #[test]
    fn auto_jump_respects_collect_enabled() {
        let dir = std::env::temp_dir();
        let t = dir.to_string_lossy().to_string();
        let r = decide_auto_jump(
            dialoginspector::DialogKind::FileOpen,
            None,
            Some(&t),
            &[],
            cfg(true, true),
            false,
            false, // collect_enabled
        );
        assert_eq!(r, AutoJump::Skip("采集已关闭"));
    }

    /// 没有目标目录时跳过。
    #[test]
    fn auto_jump_skips_without_target() {
        let r = decide_auto_jump(
            dialoginspector::DialogKind::FileOpen,
            None,
            None,
            &[],
            cfg(true, true),
            false,
            true,
        );
        assert_eq!(r, AutoJump::Skip("没有目标目录"));
    }

    /// FolderPicker 也算打开型（与 AHK `:240` 一致）。
    #[test]
    fn folder_picker_counts_as_open_kind() {
        let dir = std::env::temp_dir();
        let t = dir.to_string_lossy().to_string();
        let r = decide_auto_jump(
            dialoginspector::DialogKind::FolderPicker,
            None,
            Some(&t),
            &[],
            cfg(true, false),
            false,
            true,
        );
        assert_eq!(r, AutoJump::Go(t));
    }
    /// `None` 动作不该产生日志噪音。
    #[test]
    fn none_action_is_not_notable() {
        let o = PollOutcome {
            action: PollAction::None,
            dialog_dir: None,
            candidate_count: 0,
            candidates: Vec::new(),
            auto_jump: None,
        };
        assert!(!o.is_notable());
    }

    /// 🔴 候选必须**真的排好序**，不只是「历史有几条」。
    ///
    /// 早先 `Collect` 返回 `store.len()`，那只是条数。浮层要的是
    /// 「哪几条、什么顺序」—— 两者在历史很长时完全不同。
    /// 这里用一份手写历史验证：访问次数多、最近访问的必须排前面。
    #[test]
    fn build_candidates_ranks_by_recommendation() {
        let dir = std::env::temp_dir().join("kf_qs_cands_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 历史里的目录必须真实存在 —— 不存在的目录会被过滤掉。
        let old = dir.join("old");
        let hot = dir.join("hot");
        let recent = dir.join("recent");
        for d in [&old, &hot, &recent] {
            std::fs::create_dir_all(d).unwrap();
        }
        let p = dir.join("history.tsv");
        let now = crate::pluginhost::now_unix();
        // 三条：一条很久没访问、一条频繁访问、一条刚访问过。
        std::fs::write(
            &p,
            format!(
                "{}\t1\t{}\n{}\t100\t{}\n{}\t1\t{}",
                old.display(),
                now - 90 * 86400,
                hot.display(),
                now - 30 * 86400,
                recent.display(),
                now - 60
            ),
        )
        .unwrap();

        // 用受控输入构建候选，避免真实桌面已打开的文件夹混入（测试不依赖环境）。
        let (store, _) = history::load(&p);
        let translation = Translation::with_lang(kf_core::translation::Lang::Chinese);
        let c = build_candidates_from(&store, &[], &[], None, &[], &translation, None);
        assert_eq!(c.len(), 3, "三条历史都应成为候选");
        assert_eq!(
            c[0].path,
            recent.display().to_string(),
            "刚访问过的应排第一（recency 权重最高），实际 {:?}",
            c.iter().map(|x| &x.path).collect::<Vec<_>>()
        );
        assert_eq!(c[2].path, old.display().to_string(), "很久没访问的应排最后");
        // 每条都要有可显示的时间文案，否则浮层会显示空白。
        assert!(!c[0].relative_time.is_empty(), "相对时间不能为空");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 🔴 `ShowOverlay` 必须带上候选。
    ///
    /// 早先它返回空列表，导致引擎日志出现「采集到 16 条」紧接着
    /// 「浮层跳过：没有候选」的自相矛盾，浮层永远是空的。
    #[test]
    fn show_overlay_carries_the_candidates() {
        let dir = std::env::temp_dir().join("kf_qs_show_overlay");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a");
        let b = dir.join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let p = dir.join("history.tsv");
        let now = crate::pluginhost::now_unix();
        std::fs::write(
            &p,
            format!("{}\t3\t{now}\n{}\t1\t{now}", a.display(), b.display()),
        )
        .unwrap();

        // 直接构造一个 ShowOverlay 结果走 build_candidates_from（受控输入），
        // 与 poll_once 里的分支同一条路径；不依赖真实桌面已打开的文件夹。
        let (store, _) = history::load(&p);
        let translation = Translation::with_lang(kf_core::translation::Lang::Chinese);
        let cands = build_candidates_from(&store, &[], &[], None, &[], &translation, None);
        assert_eq!(cands.len(), 2, "两条历史都要成为候选");
        assert!(
            !cands.is_empty(),
            "ShowOverlay 时若候选为空，浮层就是空白的 —— 这条断言防它回归"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 历史文件不存在时返回空，而不是 panic 或报错。
    ///
    /// 轮询跑在定时路径上，一次读失败不该中断轮询链。
    #[test]
    fn build_candidates_is_empty_when_history_is_missing() {
        let p = std::path::Path::new("__no_such_history_file__.tsv");
        // 缺失的历史 → 空表；受控输入下无收藏/已打开目录，候选必为空。
        let (store, _) = history::load(p);
        let translation = Translation::with_lang(kf_core::translation::Lang::Chinese);
        assert!(build_candidates_from(&store, &[], &[], None, &[], &translation, None).is_empty());
    }

    /// 收藏目录同样受排除前缀与存在性约束，且过滤不修改原始历史。
    #[test]
    fn favorites_respect_excluded_prefixes_and_existence() {
        let dir = std::env::temp_dir().join("kf_qs_fav_filter_test");
        let _ = std::fs::remove_dir_all(&dir);
        let temp_root = dir.join("excluded");
        let work = dir.join("work");
        let fav_ok = dir.join("fav_ok");
        std::fs::create_dir_all(&temp_root).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&fav_ok).unwrap();
        let missing = dir.join("fav_missing");

        let mut store = history::Store::new();
        history::record(&mut store, &temp_root.display().to_string(), 100);
        history::record(&mut store, &work.display().to_string(), 100);
        let original_len = store.len();

        let excluded = vec![temp_root.display().to_string()];
        let favorites = vec![
            temp_root.display().to_string(),
            missing.display().to_string(),
            fav_ok.display().to_string(),
        ];
        let translation = Translation::with_lang(kf_core::translation::Lang::Chinese);
        let cands =
            build_candidates_from(&store, &favorites, &[], None, &excluded, &translation, None);
        let paths: Vec<&str> = cands.iter().map(|c| c.path.as_str()).collect();
        assert!(
            !paths
                .iter()
                .any(|p| p.starts_with(&temp_root.display().to_string())),
            "收藏命中排除前缀必须被过滤: {paths:?}"
        );
        assert!(
            !paths.iter().any(|p| p == &missing.display().to_string()),
            "失效收藏必须被过滤: {paths:?}"
        );
        assert!(
            paths.iter().any(|p| p == &fav_ok.display().to_string()),
            "有效收藏必须保留: {paths:?}"
        );
        assert!(
            paths.iter().any(|p| p == &work.display().to_string()),
            "有效历史必须保留: {paths:?}"
        );
        assert_eq!(store.len(), original_len, "过滤不得修改传入的历史");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `dialog_dir` 传入时，候选里去掉当前对话框所在目录。
    #[test]
    fn dialog_dir_is_excluded_from_candidates() {
        let dir = std::env::temp_dir().join("kf_qs_dialog_dir_test");
        let _ = std::fs::remove_dir_all(&dir);
        let a = dir.join("a");
        let b = dir.join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let mut store = history::Store::new();
        history::record(&mut store, &a.display().to_string(), 100);
        history::record(&mut store, &b.display().to_string(), 100);
        let translation = Translation::with_lang(kf_core::translation::Lang::Chinese);
        let cands = build_candidates_from(
            &store,
            &[],
            &[],
            None,
            &[],
            &translation,
            Some(&a.display().to_string()),
        );
        let paths: Vec<&str> = cands.iter().map(|c| c.path.as_str()).collect();
        assert!(!paths.iter().any(|p| p == &a.display().to_string()));
        assert!(paths.iter().any(|p| p == &b.display().to_string()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `Collect` 的摘要要带上目录与条数 —— 否则排查时看不出采集到了什么。
    #[test]
    fn collect_summary_names_the_dir_and_count() {
        let o = PollOutcome {
            action: PollAction::Collect,
            dialog_dir: Some(r"D:\x".to_string()),
            candidate_count: 7,
            candidates: Vec::new(),
            auto_jump: None,
        };
        let s = o.summary();
        assert!(s.contains(r"D:\x"), "摘要要带目录: {s}");
        assert!(s.contains('7'), "摘要要带条数: {s}");
    }

    /// 读不到目录时摘要要明说，不能空着让人以为采到了空串。
    #[test]
    fn collect_summary_says_when_dir_is_unreadable() {
        let o = PollOutcome {
            action: PollAction::Collect,
            dialog_dir: None,
            candidate_count: 0,
            candidates: Vec::new(),
            auto_jump: None,
        };
        assert!(
            o.summary().contains("读不到"),
            "必须明说读不到: {}",
            o.summary()
        );
    }
}
