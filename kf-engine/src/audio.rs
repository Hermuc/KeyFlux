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
    use windows::core::Interface as _;
    use windows::Win32::Media::Audio::{
        eMultimedia, eRender, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator,
        ISimpleAudioVolume, MMDeviceEnumerator,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED,
    };

    // SAFETY: COM 初始化幂等；重复调用返回 S_FALSE 也不影响。
    // 不配对 CoUninitialize：进程很快退出，且配对会与后续 COM 调用竞争。
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }

    let mut out = Vec::new();

    // SAFETY: 所有 COM 对象在作用域结束时自动 Release（windows crate 的智能指针语义）。
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .map_err(|e| format!("CoCreateInstance(MMDeviceEnumerator): {e}"))?;

        let device = enumerator
            .GetDefaultAudioEndpoint(eRender, eMultimedia)
            .map_err(|e| format!("GetDefaultAudioEndpoint: {e}"))?;

        let manager: IAudioSessionManager2 = device
            .Activate(CLSCTX_ALL, None)
            .map_err(|e| format!("Activate(IAudioSessionManager2): {e}"))?;

        let sessions = manager
            .GetSessionEnumerator()
            .map_err(|e| format!("GetSessionEnumerator: {e}"))?;

        let count = sessions.GetCount().map_err(|e| format!("GetCount: {e}"))?;

        for i in 0..count {
            let Ok(ctrl) = sessions.GetSession(i) else {
                continue;
            };
            let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else {
                continue;
            };
            let pid = ctrl2.GetProcessId().unwrap_or(0);
            // 🔴 GetMute 不在 IAudioSessionControl2 上 —— 它在 ISimpleAudioVolume。
            //    IAudioSessionControl2 只负责「这是哪个进程的会话」，
            //    音量/静音必须 cast 到 ISimpleAudioVolume。
            let muted = ctrl2
                .cast::<ISimpleAudioVolume>()
                .and_then(|v| v.GetMute())
                .map(|b| b.as_bool())
                .unwrap_or(false);
            // GetSessionIdentifier 返回 PWSTR，必须 CoTaskMemFree
            let id = match ctrl2.GetSessionIdentifier() {
                Ok(pw) if !pw.is_null() => {
                    let s = pw.to_string().unwrap_or_default();
                    windows::Win32::System::Com::CoTaskMemFree(Some(pw.0 as *const _));
                    s
                }
                _ => String::new(),
            };
            out.push(SessionInfo { pid, id, muted });
        }
    }

    Ok(out)
}

/// 切换指定进程的静音状态。返回切换后的状态。
pub fn toggle_mute_for_pid(pid: u32) -> Result<bool, String> {
    use windows::core::Interface as _;
    use windows::Win32::Media::Audio::{
        eMultimedia, eRender, IAudioSessionManager2, IMMDeviceEnumerator, ISimpleAudioVolume,
        MMDeviceEnumerator,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED,
    };

    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }

    // 先枚举找到目标会话的索引
    let list = enumerate_sessions()?;
    let Some(idx) = find_session(&list, pid) else {
        return Err(format!("进程 {pid} 没有音频会话"));
    };
    let current = list[idx].muted;
    let (target, _) = kf_core::audiosession::toggle_mute(current);

    // SAFETY: 同上，COM 对象由智能指针管理。
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .map_err(|e| format!("CoCreateInstance: {e}"))?;
        let device = enumerator
            .GetDefaultAudioEndpoint(eRender, eMultimedia)
            .map_err(|e| format!("GetDefaultAudioEndpoint: {e}"))?;
        let manager: IAudioSessionManager2 = device
            .Activate(CLSCTX_ALL, None)
            .map_err(|e| format!("Activate: {e}"))?;
        let sessions = manager
            .GetSessionEnumerator()
            .map_err(|e| format!("GetSessionEnumerator: {e}"))?;

        // 用与 enumerate 相同的顺序定位（同一时刻快照，顺序稳定）
        let ctrl = sessions
            .GetSession(idx as i32)
            .map_err(|e| format!("GetSession({idx}): {e}"))?;
        let vol: ISimpleAudioVolume = ctrl
            .cast()
            .map_err(|e| format!("cast(ISimpleAudioVolume): {e}"))?;
        vol.SetMute(target, std::ptr::null())
            .map_err(|e| format!("SetMute: {e}"))?;
    }

    Ok(target)
}

/// 当前前台窗口所属进程的 PID。
pub fn foreground_pid() -> Option<u32> {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

    // SAFETY: GetForegroundWindow 无入参；返回空句柄时下面显式处理。
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        return None;
    }
    let mut pid = 0u32;
    // SAFETY: hwnd 有效，pid 可写。
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 {
        None
    } else {
        Some(pid)
    }
}
