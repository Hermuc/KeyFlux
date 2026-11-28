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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    /// 所属进程 ID。0 表示系统会话（`System Sounds`）。
    pub pid: u32,
    /// 会话标识符（`GetSessionIdentifier`），用于区分同进程的多个会话。
    pub id: String,
    /// 当前是否静音。
    pub muted: bool,
}

impl SessionInfo {
    /// 是否是系统会话（不该被「静音当前应用」选中）。
    ///
    /// 依据：`IAudioSessionControl2::GetProcessId` 对系统声音会话返回 0。
    /// 另外 Windows 的 `audiodg.exe`（PID 也常出现在会话里）同样应排除。
    pub fn is_system(&self) -> bool {
        self.pid == 0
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
        }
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
