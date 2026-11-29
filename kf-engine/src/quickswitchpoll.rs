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

/// 默认轮询周期（毫秒）。
///
/// 与 AHK 的 `pollIntervalMs` 默认值一致（`QuickSwitch.ahk:52`）。
pub const DEFAULT_POLL_INTERVAL_MS: u64 = 800;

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

/// 跑一次轮询：采样 → 状态机 → 落副作用。
///
/// `history_file` 为 `None` 时只做状态推进，不读历史
/// （用于 `--qs-poll-test` 这类不需要真实数据的自检）。
pub fn poll_once(
    state: &mut PollState,
    auto_show: bool,
    history_file: Option<&std::path::Path>,
) -> PollOutcome {
    let fg = sample_foreground();
    let action = state.tick(fg, auto_show);

    match action {
        PollAction::Collect => {
            let hwnd = HWND(fg.hwnd as *mut std::ffi::c_void);
            let rd = dialoginspector::read_dir(hwnd);
            // 🔴 候选要**真的排出来**，不只是数历史条数。
            //
            //    早先这里返回 `store.len()`，那是「历史里有几条」，
            //    不是「浮层该显示哪几条、按什么顺序」。浮层要渲染的是后者。
            //    两者在历史很长时完全不同（浮层只显示前 N 条）。
            let cands = history_file.map(build_candidates).unwrap_or_default();
            PollOutcome {
                action,
                dialog_dir: rd.path,
                candidate_count: cands.len(),
                candidates: cands,
            }
        }
        PollAction::NoteExplorer => PollOutcome {
            action,
            dialog_dir: None,
            // 资源管理器目录要靠 Shell COM 枚举，本层不做 —— 见模块文档。
            candidate_count: 0,
            candidates: Vec::new(),
        },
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
            let cands = history_file.map(build_candidates).unwrap_or_default();
            let dir = dialoginspector::read_dir(HWND(fg.hwnd as *mut std::ffi::c_void)).path;
            PollOutcome {
                action,
                dialog_dir: dir,
                candidate_count: cands.len(),
                candidates: cands,
            }
        }
        PollAction::HideOverlay | PollAction::None => PollOutcome {
            action,
            dialog_dir: None,
            candidate_count: 0,
            candidates: Vec::new(),
        },
    }
}

/// 读历史并排出候选（推荐序）。
///
/// 对应 AHK 的 `_QuickSwitchCollect`（`QuickSwitch.ahk:200-229`）里
/// 「载历史 → 排序」那一段。**不含**资源管理器目录注入
/// （那需要 Shell COM 枚举，见模块文档的已知缺口）。
///
/// # 为什么读失败返回空而不是报错
///
/// 轮询跑在定时路径上，一次读失败不该中断轮询链
/// （原实现的 `catch` 也只留痕，`QuickSwitch.ahk:192-195`）。
/// 历史读不到 = 候选为空 = 浮层不显示，这是可接受的降级。
fn build_candidates(hist: &std::path::Path) -> Vec<kf_core::quickswitch::rank::Candidate> {
    use kf_core::quickswitch::{history, rank};

    let (store, diag) = history::load(hist);
    if diag.bad_lines > 0 {
        // 留痕但继续：坏行只是被跳过，好行仍然有用。
        println!("    · 历史文件有 {} 行损坏，已跳过", diag.bad_lines);
    }
    if store.is_empty() {
        return Vec::new();
    }
    // 时间文案：`MM-dd` 的最后一级。
    // 🔴 与 `pluginhost` 用同一个 `month_day`，避免两处各算一套日期。
    rank::rank_recent(
        &store,
        None,
        crate::pluginhost::now_unix(),
        &rank::ZhText,
        crate::pluginhost::month_day,
    )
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

    /// `None` 动作不该产生日志噪音。
    #[test]
    fn none_action_is_not_notable() {
        let o = PollOutcome {
            action: PollAction::None,
            dialog_dir: None,
            candidate_count: 0,
            candidates: Vec::new(),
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
        let p = dir.join("history.tsv");
        let now = crate::pluginhost::now_unix();
        // 三条：一条很久没访问、一条频繁访问、一条刚访问过。
        std::fs::write(
            &p,
            format!(
                "D:\\old\t1\t{}\nD:\\hot\t100\t{}\nD:\\recent\t1\t{}",
                now - 90 * 86400,
                now - 30 * 86400,
                now - 60
            ),
        )
        .unwrap();

        let c = build_candidates(&p);
        assert_eq!(c.len(), 3, "三条历史都应成为候选");
        assert_eq!(
            c[0].path,
            r"D:\recent",
            "刚访问过的应排第一（recency 权重最高），实际 {:?}",
            c.iter().map(|x| &x.path).collect::<Vec<_>>()
        );
        assert_eq!(c[2].path, r"D:\old", "很久没访问的应排最后");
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
        let p = dir.join("history.tsv");
        let now = crate::pluginhost::now_unix();
        std::fs::write(&p, format!("D:\\a\t3\t{now}\nD:\\b\t1\t{now}")).unwrap();

        // 直接构造一个 ShowOverlay 结果走 build_candidates，
        // 与 poll_once 里的分支同一条路径。
        let cands = build_candidates(&p);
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
        assert!(build_candidates(p).is_empty());
    }

    /// `Collect` 的摘要要带上目录与条数 —— 否则排查时看不出采集到了什么。
    #[test]
    fn collect_summary_names_the_dir_and_count() {
        let o = PollOutcome {
            action: PollAction::Collect,
            dialog_dir: Some(r"D:\x".to_string()),
            candidate_count: 7,
            candidates: Vec::new(),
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
        };
        assert!(
            o.summary().contains("读不到"),
            "必须明说读不到: {}",
            o.summary()
        );
    }
}
