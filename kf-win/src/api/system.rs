//! 进程 / 线程 / 系统 / COM 初始化的安全封装（底层安全函数由 `kf-win-ffi` 导出）。

pub use kf_win_ffi::api::system::*;

use std::os::windows::io::{AsRawHandle, OwnedHandle};

/// 系统「在 Windows 中显示动画」开关（`SPI_GETCLIENTAREAANIMATION`）。
///
/// 返回 `false` 表示用户关闭了动画（辅助功能里的「减少动态效果」）；
/// 查询失败时保守返回 `true`，沿用系统默认的动画行为。
pub fn client_area_animations_enabled() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };
    let mut enabled: i32 = 1;
    let ok = SystemParametersInfoW(
        SPI_GETCLIENTAREAANIMATION,
        0,
        Some((&mut enabled as *mut i32).cast()),
        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
    )
    .is_ok();
    !ok || enabled != 0
}

use windows::core::PCWSTR;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Diagnostics::ToolHelp::PROCESSENTRY32W;

/// `ShellExecuteW` 的高层安全封装：成功发起返回 `true`（异步，不等子进程退出）。
pub fn shell_execute_checked(
    operation: Option<&str>,
    file: &str,
    parameters: Option<&str>,
    directory: Option<&str>,
) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let op = operation.map(crate::strings::wide);
    let file_w = crate::strings::wide(file);
    let params_w = parameters.map(crate::strings::wide);
    let dir_w = directory.map(crate::strings::wide);
    let pc = |value: &Option<Vec<u16>>| {
        value
            .as_ref()
            .map_or(PCWSTR::null(), |wide| PCWSTR::from_raw(wide.as_ptr()))
    };
    let result = ShellExecuteW(
        None,
        pc(&op),
        PCWSTR::from_raw(file_w.as_ptr()),
        pc(&params_w),
        pc(&dir_w),
        SW_SHOWNORMAL,
    );
    result.0 as isize > 32
}

/// 按映像名枚举进程 PID（大小写不敏感）；快照失败返回 `None`。
pub fn process_pids_by_name(name: &str) -> Option<Vec<u32>> {
    use windows::Win32::System::Diagnostics::ToolHelp::TH32CS_SNAPPROCESS;
    let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut out = Vec::new();
    let mut ok = Process32FirstW(snapshot, &mut entry).is_ok();
    while ok {
        let end = entry
            .szExeFile
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(entry.szExeFile.len());
        if String::from_utf16_lossy(&entry.szExeFile[..end]).eq_ignore_ascii_case(name) {
            out.push(entry.th32ProcessID);
        }
        ok = Process32NextW(snapshot, &mut entry).is_ok();
    }
    let _ = CloseHandle(snapshot);
    Some(out)
}

/// 把子进程加入指定 Job Object。
pub fn assign_process_to_job_handle(
    job: &OwnedHandle,
    child: &std::process::Child,
) -> std::io::Result<()> {
    let hjob = HANDLE(job.as_raw_handle());
    let hprocess = HANDLE(child.as_raw_handle());
    AssignProcessToJobObject(hjob, hprocess)
        .map_err(|error| std::io::Error::other(error.to_string()))
}
