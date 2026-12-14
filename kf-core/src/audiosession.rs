//! 音频会话的纯逻辑：会话选择、静音切换。
//!
//! # 为什么需要这一层
//!
//! 系统主音量和**单个应用**的音量是两个不同概念：
//!
//! | 概念 | API | 作用范围 |
//! |---|---|---|
//! | 主音量 | `IAudioEndpointVolume` | 整个输出设备 |
//! | 会话音量 | `IAudioSessionControl2` + `ISimpleAudioVolume` | 单个进程 |
//!
//! `MuteActiveApp` 要的是后者：把**当前前台进程**的声音静音，
//! 而不是把整台机器静音。
//!
//! # 会话枚举为什么麻烦
//!
//! `IAudioSessionEnumerator` 会返回**系统声音**与**系统通知**两个特殊会话，
//! 它们的 `GetProcessId` 返回 0 或系统 PID，不能按进程匹配。
//! 必须显式排除，否则「静音当前应用」可能静音整个系统提示音。

/// 一个音频会话的标识信息（由平台层采集）。
///
/// # 为什么没有 `Eq`
///
/// `volume` 是 `f32`，不满足 `Eq`（`NaN != NaN`）。
/// 只保留 `PartialEq` 就够 —— 没有谁拿它当 `HashMap` 的键。
#[derive(Debug, Clone, PartialEq)]
pub struct SessionInfo {
    /// 所属进程 ID。0 表示系统会话（`System Sounds`）。
    pub pid: u32,
    /// 会话标识符（`GetSessionIdentifier`），用于区分同进程的多个会话。
    pub id: String,
    /// 当前是否静音。
    pub muted: bool,
    /// 当前音量，0.0..=1.0（`ISimpleAudioVolume::GetMasterVolume`）。
    ///
    /// 平台层读不到时填 `1.0`（「没读到」与「静音」不是一回事，
    /// 用 0.0 表示读失败会让面板显示成静音）。
    pub volume: f32,
}

impl SessionInfo {
    /// 是否是系统会话（不该被「静音当前应用」选中）。
    ///
    /// 依据：`IAudioSessionControl2::GetProcessId` 对系统声音会话返回 0。
    /// 另外 Windows 的 `audiodg.exe`（PID 也常出现在会话里）同样应排除。
    pub fn is_system(&self) -> bool {
        self.pid == 0
    }

    /// 音量百分比（四舍五入到整数），供面板显示。
    ///
    /// 夹紧到 `0..=100`：`GetMasterVolume` 理论上返回 0.0..=1.0，
    /// 但驱动异常时见过略超 1.0 的值，面板显示 103% 会让用户困惑。
    pub fn volume_percent(&self) -> u32 {
        let pct = (self.volume * 100.0).round();
        pct.clamp(0.0, 100.0) as u32
    }
}

/// 按进程 ID 挑选目标会话。
///
/// 返回索引；找不到返回 `None`。
///
/// 🔴 只选**第一个**匹配的会话：同一个进程可能有多个会话（浏览器每个标签页
/// 一个），但「静音当前应用」的语义是静音整个应用，而 Windows 的会话静音
/// 实际只作用于单个会话。这是**已知的语义差异** —— AHK 的
/// `SoundControl.exe ToggleMute <procname>` 也是按进程名挑一个。
///
/// 若要静音某进程的**全部**会话，调用方应循环调用而不是只取第一个。
pub fn find_session(sessions: &[SessionInfo], pid: u32) -> Option<usize> {
    // 🔴 只有一个防御点：`pid == 0` 即系统会话，永不是有效目标。
    //
    //    早先这里有两道检查（提前 return + 谓词里的 !is_system()），
    //    变异测试显示去掉任一道测试都仍绿 —— 因为两者完全等价冗余：
    //    谓词要求 s.pid == pid，若 pid == 0 则要求 s.pid == 0，
    //    而 !is_system() 又要求 s.pid != 0，矛盾。两道检查互为影子。
    //
    //    冗余不是安全，是隐患：改一处忘另一处就会出错。故收敛为一条。
    if pid == 0 {
        return None;
    }
    sessions.iter().position(|s| s.pid == pid)
}

/// 把会话列表整理成面板要显示的顺序：
/// 系统会话排最前，其余按 pid 升序（稳定，不会因枚举顺序抖动）。
///
/// # 为什么系统会话要单独排
///
/// 面板第一行是「系统声音」时，用户一眼就知道自己在调整个输出设备；
/// 混在中间会让「哪个是整机音量」变得要靠猜。
///
/// # 为什么按 pid 而不是按音量或名字
///
/// 面板每 500ms 重枚举一次。按音量排序会让行在用户拖动时**上下跳**；
/// 按名字排序要读进程名（额外 `OpenProcess`），且名字可能变。
/// pid 在一个会话生命周期内不变，顺序天然稳定。
pub fn order_for_panel(sessions: &[SessionInfo]) -> Vec<SessionInfo> {
    let mut v = sessions.to_vec();
    v.sort_by(|a, b| {
        // 系统会话（is_system() == true）排最前。
        // `b.is_system().cmp(&a.is_system())` 把 true 排到前面 ——
        // 写成 `a.cmp(b)` 会让系统会话沉到最后，与面板的意图相反。
        b.is_system().cmp(&a.is_system()).then(a.pid.cmp(&b.pid))
    });
    v
}

/// 音量步进：按一次 +/- 键调多少。
///
/// `0.02` = 2%，即按 50 次从 0 到满。这个粒度对齐 Windows 自己的
/// 音量键行为（Win11 每次 2%）。
pub const VOLUME_STEP: f32 = 0.02;

/// 把音量夹紧到 `0.0..=1.0` 并按 `VOLUME_STEP` 量化。
///
/// # 为什么要量化
///
/// `GetMasterVolume` 返回的是驱动给的浮点值，可能是 `0.4317…`。
/// 每次 `+0.02` 累加会让它漂移成 `0.4517…`，面板显示的百分比就会
/// 在 45/46 之间反复跳。量化到步进的整数倍后，显示与存储一致。
pub fn quantize_volume(v: f32) -> f32 {
    let clamped = v.clamp(0.0, 1.0);
    // 先量化再夹紧：量化可能把 0.99 推到 1.0，夹紧保证不越界。
    ((clamped / VOLUME_STEP).round() * VOLUME_STEP).clamp(0.0, 1.0)
}

/// 面板上一根滑块的几何。
///
/// 纯数据，不含 Win32 —— 这样「点在滑块的哪个位置」可以在非 Windows 上测。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SliderGeom {
    /// 滑块左边缘的 x 坐标（屏幕坐标）。
    pub x: i32,
    /// 滑块垂直中心线的 y 坐标。
    pub y: i32,
    /// 滑块可拖动区域的宽度（像素）。
    pub width: i32,
}

impl SliderGeom {
    pub fn new(x: i32, y: i32, width: i32) -> Self {
        Self { x, y, width }
    }

    /// 把屏幕 x 坐标换算成音量 `0.0..=1.0`。
    ///
    /// 超出滑块范围时夹紧 —— 用户拖到外面不该得到负数或超过 1 的值。
    /// 宽度为 0 或负数时返回 0.0（防除零）。
    pub fn volume_at(&self, mouse_x: i32) -> f32 {
        if self.width <= 0 {
            return 0.0;
        }
        let rel = (mouse_x - self.x) as f32;
        (rel / self.width as f32).clamp(0.0, 1.0)
    }

    /// 音量对应的填充宽度（像素），供绘制进度条。
    pub fn fill_width(&self, volume: f32) -> i32 {
        let v = volume.clamp(0.0, 1.0);
        (v * self.width as f32).round() as i32
    }

    /// 鼠标是否落在滑块的可拖动矩形内（垂直容差 ±10px）。
    ///
    /// 容差是为了「差一两个像素也能拖住」—— 滑块只有几像素高时
    /// 严格判定会让用户觉得「点不上」。
    pub fn hit(&self, mouse_x: i32, mouse_y: i32) -> bool {
        mouse_x >= self.x && mouse_x <= self.x + self.width && (mouse_y - self.y).abs() <= 10
    }
}

/// 算出「切换静音」后的目标状态。
///
/// 对应 `type2_system.ahk:60-67` 的三态返回：
/// AHK 的 `SoundControl.exe ToggleMute` 返回 1=已静音 2=已取消静音 其它=失败。
/// 这里返回 `(目标静音状态, 提示文案键)`，文案由调用方决定语言。
pub fn toggle_mute(current: bool) -> (bool, &'static str) {
    if current {
        (false, "mute_off")
    } else {
        (true, "mute_on")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(pid: u32, id: &str, muted: bool) -> SessionInfo {
        SessionInfo {
            pid,
            id: id.into(),
            muted,
            volume: 1.0,
        }
    }

    fn sv(pid: u32, volume: f32) -> SessionInfo {
        SessionInfo {
            pid,
            id: format!("id-{pid}"),
            muted: false,
            volume,
        }
    }

    /// 🔴 T2-01：系统会话排最前，其余按 pid 升序。
    ///
    /// 面板第一行是「系统声音」时，用户一眼就知道自己在调整个输出设备。
    #[test]
    fn panel_order_puts_system_first() {
        let list = vec![s(300, "c", false), s(100, "a", false), s(0, "sys", false)];
        let ordered = order_for_panel(&list);
        assert!(ordered[0].is_system(), "系统会话必须在第一行");
        assert_eq!(ordered[1].pid, 100, "其余按 pid 升序");
        assert_eq!(ordered[2].pid, 300);
    }

    /// 顺序必须**稳定**：同样的输入重复排序结果一致。
    ///
    /// 面板每 500ms 重枚举一次。顺序不稳会让行在用户拖动时上下跳。
    #[test]
    fn panel_order_is_stable() {
        let list = vec![s(200, "b", false), s(0, "sys", false), s(100, "a", false)];
        let a = order_for_panel(&list);
        let b = order_for_panel(&list);
        let pids: Vec<u32> = a.iter().map(|x| x.pid).collect();
        assert_eq!(pids, b.iter().map(|x| x.pid).collect::<Vec<_>>());
        assert_eq!(pids, vec![0, 100, 200]);
    }

    /// 音量百分比四舍五入，且夹紧到 0..=100。
    #[test]
    fn volume_percent_rounds_and_clamps() {
        assert_eq!(sv(1, 0.0).volume_percent(), 0);
        assert_eq!(sv(1, 0.5).volume_percent(), 50);
        assert_eq!(sv(1, 1.0).volume_percent(), 100);
        // 0.434 → 43（四舍五入）
        assert_eq!(sv(1, 0.434).volume_percent(), 43);
        assert_eq!(sv(1, 0.435).volume_percent(), 44);
        // 驱动异常返回超范围值时不显示 103%
        assert_eq!(sv(1, 1.03).volume_percent(), 100);
        assert_eq!(sv(1, -0.2).volume_percent(), 0);
    }

    /// 量化到 2% 步进：反复 +0.02 不产生浮点漂移。
    ///
    /// 不量化的话 `0.43 + 0.02` 会得到 `0.45000002`，
    /// 面板显示的百分比在 45/46 之间反复跳。
    #[test]
    fn quantize_volume_absorbs_float_drift() {
        assert_eq!(quantize_volume(0.02), 0.02);
        assert!((quantize_volume(0.43) - 0.44).abs() < 1e-6);
        // 累加十次 0.02 应恰好得到 0.2（允许 1e-6 误差）
        let mut v = 0.0f32;
        for _ in 0..10 {
            v = quantize_volume(v + VOLUME_STEP);
        }
        assert!((v - 0.2).abs() < 1e-6, "累加后应精确落在 0.2，实际 {v}");
    }

    /// 量化把越界值夹回 0..=1。
    #[test]
    fn quantize_volume_clamps() {
        assert_eq!(quantize_volume(-0.5), 0.0);
        assert_eq!(quantize_volume(1.5), 1.0);
        assert_eq!(quantize_volume(1.0), 1.0);
    }

    /// 滑块几何：屏幕 x 换算成音量。
    #[test]
    fn slider_maps_x_to_volume() {
        let g = SliderGeom::new(100, 50, 200);
        assert_eq!(g.volume_at(100), 0.0, "左边缘 = 0");
        assert_eq!(g.volume_at(200), 0.5, "中点 = 0.5");
        assert_eq!(g.volume_at(300), 1.0, "右边缘 = 1");
        // 拖到外面要夹紧，不能出负数或超过 1
        assert_eq!(g.volume_at(0), 0.0);
        assert_eq!(g.volume_at(999), 1.0);
    }

    /// 宽度为 0 时返回 0，不除零。
    #[test]
    fn slider_with_zero_width_is_safe() {
        let g = SliderGeom::new(100, 50, 0);
        assert_eq!(g.volume_at(150), 0.0);
        assert_eq!(g.fill_width(0.5), 0);
    }

    /// 填充宽度按音量比例计算。
    #[test]
    fn slider_fill_width_follows_volume() {
        let g = SliderGeom::new(0, 0, 200);
        assert_eq!(g.fill_width(0.0), 0);
        assert_eq!(g.fill_width(0.25), 50);
        assert_eq!(g.fill_width(1.0), 200);
        // 越界夹紧
        assert_eq!(g.fill_width(1.5), 200);
        assert_eq!(g.fill_width(-1.0), 0);
    }

    /// 命中判定带 ±10px 垂直容差。
    ///
    /// 滑块只有几像素高时严格判定会让用户觉得「点不上」。
    #[test]
    fn slider_hit_has_vertical_tolerance() {
        let g = SliderGeom::new(100, 50, 200);
        assert!(g.hit(150, 50), "正中心应命中");
        assert!(g.hit(150, 60), "+10px 仍应命中");
        assert!(g.hit(150, 40), "-10px 仍应命中");
        assert!(!g.hit(150, 61), "超出容差不命中");
        assert!(!g.hit(99, 50), "左边缘外不命中");
        assert!(!g.hit(301, 50), "右边缘外不命中");
    }

    #[test]
    fn system_session_is_pid_zero() {
        assert!(s(0, "sys", false).is_system());
        assert!(!s(1234, "app", false).is_system());
    }

    #[test]
    fn finds_session_by_pid() {
        let list = vec![s(0, "sys", false), s(100, "a", false), s(200, "b", true)];
        assert_eq!(find_session(&list, 100), Some(1));
        assert_eq!(find_session(&list, 200), Some(2));
    }

    #[test]
    fn skips_system_session_even_if_pid_matches_zero() {
        // pid=0 永远不是有效目标
        let list = vec![s(0, "sys", false)];
        assert_eq!(find_session(&list, 0), None);
    }

    #[test]
    fn returns_none_when_absent() {
        let list = vec![s(100, "a", false)];
        assert_eq!(find_session(&list, 999), None);
    }

    #[test]
    fn finds_first_of_multiple_sessions_for_same_pid() {
        // 浏览器每标签页一个会话；按文档约定只取第一个
        let list = vec![s(100, "tab1", false), s(100, "tab2", false)];
        assert_eq!(find_session(&list, 100), Some(0));
    }

    #[test]
    fn toggle_flips_both_ways() {
        assert_eq!(toggle_mute(false), (true, "mute_on"));
        assert_eq!(toggle_mute(true), (false, "mute_off"));
    }
    #[test]
    fn skips_system_session_when_a_real_one_follows() {
        // 🔴 关键场景：系统会话排第一，目标会话排第二。
        //    如果 find_session 不过滤 is_system，这里会选中索引 0 的系统会话，
        //    结果是「静音当前应用」静音了整个系统提示音。
        let list = vec![s(0, "System Sounds", false), s(100, "app", false)];
        assert_eq!(
            find_session(&list, 100),
            Some(1),
            "必须跳过系统会话，选中真正的目标"
        );
    }

    #[test]
    fn pid_zero_never_matches_even_with_many_sessions() {
        // pid=0 是系统会话标记；即便列表里真有 pid=0 的条目，也不能被选中
        let list = vec![s(0, "a", false), s(0, "b", false), s(100, "c", false)];
        assert_eq!(find_session(&list, 0), None);
    }
}
