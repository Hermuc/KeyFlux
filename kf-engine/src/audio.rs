//! 音频会话的平台层：COM 枚举 + 静音。
//!
//! # API 链路
//!
//! ```text
//! CoCreateInstance(MMDeviceEnumerator)
//!   → IMMDeviceEnumerator::GetDefaultAudioEndpoint(eRender, eMultimedia)
//!   → IMMDevice::Activate<IAudioSessionManager2>
//!   → IAudioSessionManager2::GetSessionEnumerator
//!   → IAudioSessionEnumerator::GetCount / GetSession
//!   → IAudioSessionControl2::GetProcessId / GetMute
//!   → ISimpleAudioVolume::SetMute
//! ```
//!
//! # 为什么必须走 IAudioSessionControl2 而不是 ISimpleAudioVolume
//!
//! `ISimpleAudioVolume` 能设静音，但**不能告诉你这个会话属于哪个进程**。
//! 必须先用 `IAudioSessionControl2::GetProcessId` 定位，再 `cast` 到
//! `ISimpleAudioVolume` 去设。这是 Windows Core Audio 的固定用法。

use kf_core::audiosession::{find_session, SessionInfo};

/// 枚举当前所有音频会话。
pub fn enumerate_sessions() -> Result<Vec<SessionInfo>, String> {
    use kf_win::api::{
        audio_activate_session_manager, audio_cast_control2, audio_cast_volume_from_control2,
        audio_get_default_endpoint, audio_get_master_volume, audio_get_mute, audio_get_process_id,
        audio_get_session, audio_get_session_count, audio_get_session_enumerator,
        audio_get_session_identifier, co_create_mm_device_enumerator, CoInitializeEx,
    };
    use windows::Win32::System::Com::COINIT_MULTITHREADED;

    // COM 初始化幂等；重复调用返回 S_FALSE 也不影响。
    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);

    let mut out = Vec::new();
    let enumerator = co_create_mm_device_enumerator()
        .map_err(|e| format!("CoCreateInstance(MMDeviceEnumerator): {e}"))?;
    let device = audio_get_default_endpoint(&enumerator)
        .map_err(|e| format!("GetDefaultAudioEndpoint: {e}"))?;
    let manager = audio_activate_session_manager(&device)
        .map_err(|e| format!("Activate(IAudioSessionManager2): {e}"))?;
    let sessions =
        audio_get_session_enumerator(&manager).map_err(|e| format!("GetSessionEnumerator: {e}"))?;
    let count = audio_get_session_count(&sessions).map_err(|e| format!("GetCount: {e}"))?;

    for i in 0..count {
        let Ok(ctrl) = audio_get_session(&sessions, i) else {
            continue;
        };
        let Ok(ctrl2) = audio_cast_control2(&ctrl) else {
            continue;
        };
        let pid = audio_get_process_id(&ctrl2).unwrap_or(0);
        // 🔴 GetMute 不在 IAudioSessionControl2 上 —— 它在 ISimpleAudioVolume。
        let muted = audio_cast_volume_from_control2(&ctrl2)
            .and_then(|v| audio_get_mute(&v))
            .map(|b| b.as_bool())
            .unwrap_or(false);
        let id = audio_get_session_identifier(&ctrl2).unwrap_or_default();
        // 音量：`ISimpleAudioVolume::GetMasterVolume` 返回 0.0..=1.0。
        // 读不到时填 1.0 —— 用 0.0 会让面板显示成静音，那是误导。
        let volume = audio_cast_volume_from_control2(&ctrl2)
            .and_then(|v| audio_get_master_volume(&v))
            .unwrap_or(1.0);
        out.push(SessionInfo {
            pid,
            id,
            muted,
            volume,
        });
    }

    Ok(out)
}

/// 切换指定进程的静音状态。返回切换后的状态。
pub fn toggle_mute_for_pid(pid: u32) -> Result<bool, String> {
    use kf_win::api::{
        audio_activate_session_manager, audio_cast_volume_from_control, audio_get_default_endpoint,
        audio_get_session, audio_get_session_enumerator, audio_set_mute,
        co_create_mm_device_enumerator, CoInitializeEx,
    };
    use windows::Win32::System::Com::COINIT_MULTITHREADED;

    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);

    // 先枚举找到目标会话的索引
    let list = enumerate_sessions()?;
    let Some(idx) = find_session(&list, pid) else {
        return Err(format!("进程 {pid} 没有音频会话"));
    };
    let current = list[idx].muted;
    let (target, _) = kf_core::audiosession::toggle_mute(current);

    let enumerator =
        co_create_mm_device_enumerator().map_err(|e| format!("CoCreateInstance: {e}"))?;
    let device = audio_get_default_endpoint(&enumerator)
        .map_err(|e| format!("GetDefaultAudioEndpoint: {e}"))?;
    let manager = audio_activate_session_manager(&device).map_err(|e| format!("Activate: {e}"))?;
    let sessions =
        audio_get_session_enumerator(&manager).map_err(|e| format!("GetSessionEnumerator: {e}"))?;

    // 用与 enumerate 相同的顺序定位（同一时刻快照，顺序稳定）
    let ctrl =
        audio_get_session(&sessions, idx as i32).map_err(|e| format!("GetSession({idx}): {e}"))?;
    let vol = audio_cast_volume_from_control(&ctrl)
        .map_err(|e| format!("cast(ISimpleAudioVolume): {e}"))?;
    audio_set_mute(&vol, target).map_err(|e| format!("SetMute: {e}"))?;

    Ok(target)
}

/// 设置指定会话索引的音量（0.0..=1.0）。
///
/// # 为什么按**索引**而不是按 pid
///
/// 面板持有的是 `enumerate_sessions()` 的快照索引。用索引可以直接复用
/// 调用方已经枚举好的顺序，不必二次 `find_session` —— 那会在会话数变化时
/// 定位到别的会话。
///
/// 代价是：索引必须来自**同一次**枚举。面板每次重绘都重枚举，
/// 所以索引始终是新鲜的。
///
/// # 索引越界
///
/// 返回 `Err` 而不是静默忽略：那说明面板状态与系统状态脱节，
/// 静默会让用户拖了滑块却没反应。
pub fn set_session_volume(index: usize, volume: f32) -> Result<(), String> {
    use kf_win::api::{
        audio_activate_session_manager, audio_cast_volume_from_control, audio_get_default_endpoint,
        audio_get_session, audio_get_session_count, audio_get_session_enumerator,
        audio_set_master_volume, co_create_mm_device_enumerator, CoInitializeEx,
    };
    use windows::Win32::System::Com::COINIT_MULTITHREADED;

    let v = volume.clamp(0.0, 1.0);
    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);

    let enumerator =
        co_create_mm_device_enumerator().map_err(|e| format!("CoCreateInstance: {e}"))?;
    let device = audio_get_default_endpoint(&enumerator)
        .map_err(|e| format!("GetDefaultAudioEndpoint: {e}"))?;
    let manager = audio_activate_session_manager(&device).map_err(|e| format!("Activate: {e}"))?;
    let sessions =
        audio_get_session_enumerator(&manager).map_err(|e| format!("GetSessionEnumerator: {e}"))?;
    let count = audio_get_session_count(&sessions).map_err(|e| format!("GetCount: {e}"))?;
    if (index as i32) >= count {
        return Err(format!("会话索引 {index} 越界（当前 {count} 个）"));
    }
    let ctrl = audio_get_session(&sessions, index as i32)
        .map_err(|e| format!("GetSession({index}): {e}"))?;
    let vol = audio_cast_volume_from_control(&ctrl)
        .map_err(|e| format!("cast(ISimpleAudioVolume): {e}"))?;
    audio_set_master_volume(&vol, v).map_err(|e| format!("SetMasterVolume: {e}"))?;
    Ok(())
}

/// 设置指定会话索引的静音状态。
///
/// 与 [`toggle_mute_for_pid`] 的区别：这个按**索引**定位，供面板用；
/// 那个按 pid 定位，供「静音当前应用」热键用。
pub fn set_session_mute(index: usize, muted: bool) -> Result<(), String> {
    use kf_win::api::{
        audio_activate_session_manager, audio_cast_volume_from_control, audio_get_default_endpoint,
        audio_get_session, audio_get_session_count, audio_get_session_enumerator, audio_set_mute,
        co_create_mm_device_enumerator, CoInitializeEx,
    };
    use windows::Win32::System::Com::COINIT_MULTITHREADED;

    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);

    let enumerator =
        co_create_mm_device_enumerator().map_err(|e| format!("CoCreateInstance: {e}"))?;
    let device = audio_get_default_endpoint(&enumerator)
        .map_err(|e| format!("GetDefaultAudioEndpoint: {e}"))?;
    let manager = audio_activate_session_manager(&device).map_err(|e| format!("Activate: {e}"))?;
    let sessions =
        audio_get_session_enumerator(&manager).map_err(|e| format!("GetSessionEnumerator: {e}"))?;
    let count = audio_get_session_count(&sessions).map_err(|e| format!("GetCount: {e}"))?;
    if (index as i32) >= count {
        return Err(format!("会话索引 {index} 越界（当前 {count} 个）"));
    }
    let ctrl = audio_get_session(&sessions, index as i32)
        .map_err(|e| format!("GetSession({index}): {e}"))?;
    let vol = audio_cast_volume_from_control(&ctrl)
        .map_err(|e| format!("cast(ISimpleAudioVolume): {e}"))?;
    audio_set_mute(&vol, muted).map_err(|e| format!("SetMute: {e}"))?;
    Ok(())
}

/// 进程可执行文件名（小写，带 `.exe`）。读不到时返回空串。
///
/// 面板要在每行显示「哪个应用」，而 `SessionInfo` 只有 pid。
/// 这里按需查一次 —— 面板每 500ms 重绘，会重复查同一批 pid，
/// 但 `OpenProcess` + `QueryFullProcessImageNameW` 的开销远小于
/// 用户能感知的阈值，加缓存的复杂度不值。
pub fn process_name_of(pid: u32) -> String {
    use kf_win::api::{CloseHandle, OpenProcess, QueryFullProcessImageNameW};
    use windows::core::PWSTR;
    use windows::Win32::System::Threading::{
        PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    if pid == 0 {
        return String::new();
    }
    let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
        return String::new();
    };
    let mut buf = [0u16; 512];
    let mut len = buf.len() as u32;
    let ok = QueryFullProcessImageNameW(
        handle,
        PROCESS_NAME_FORMAT(0),
        PWSTR::from_raw(buf.as_mut_ptr()),
        &mut len,
    )
    .is_ok();
    let _ = CloseHandle(handle);
    if !ok {
        return String::new();
    }
    let full = String::from_utf16_lossy(&buf[..len as usize]);
    // 只取文件名部分：`D:\Apps\chrome.exe` → `chrome.exe`
    full.rsplit(['\\', '/']).next().unwrap_or("").to_lowercase()
}

/// 当前前台窗口所属进程的 PID。
pub fn foreground_pid() -> Option<u32> {
    use kf_win::api::{GetForegroundWindow, GetWindowThreadProcessId};

    let hwnd = GetForegroundWindow();
    if hwnd.0.is_null() {
        return None;
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == 0 {
        None
    } else {
        Some(pid)
    }
}
