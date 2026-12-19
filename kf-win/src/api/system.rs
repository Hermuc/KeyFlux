//! 进程 / 线程 / 系统 / COM 初始化的安全封装。

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::sync::LazyLock;

use windows::core::{PCSTR, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    FILETIME, HANDLE, HMODULE, HWND, SYSTEMTIME, WAIT_EVENT, WIN32_ERROR,
};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::System::Com::COINIT;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CREATE_TOOLHELP_SNAPSHOT_FLAGS, PROCESSENTRY32W, THREADENTRY32,
};
use windows::Win32::System::JobObjects::JOBOBJECTINFOCLASS;
use windows::Win32::System::Shutdown::{EXIT_WINDOWS_FLAGS, SHUTDOWN_REASON};
use windows::Win32::System::Threading::{
    GET_GUI_RESOURCES_FLAGS, PROCESS_ACCESS_RIGHTS, PROCESS_CREATION_FLAGS, PROCESS_NAME_FORMAT,
    THREAD_ACCESS_RIGHTS,
};
use windows::Win32::System::Time::TIME_ZONE_INFORMATION;
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT, MONITOR_DPI_TYPE, PROCESS_DPI_AWARENESS};
use windows::Win32::UI::WindowsAndMessaging::{
    SHOW_WINDOW_CMD, SYSTEM_PARAMETERS_INFO_ACTION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

struct Api {
    open_process: fn(PROCESS_ACCESS_RIGHTS, bool, u32) -> windows::core::Result<HANDLE>,
    terminate_process: fn(HANDLE, u32) -> windows::core::Result<()>,
    close_handle: fn(HANDLE) -> windows::core::Result<()>,
    create_toolhelp32_snapshot:
        fn(CREATE_TOOLHELP_SNAPSHOT_FLAGS, u32) -> windows::core::Result<HANDLE>,
    process32_first_w: fn(HANDLE, *mut PROCESSENTRY32W) -> windows::core::Result<()>,
    process32_next_w: fn(HANDLE, *mut PROCESSENTRY32W) -> windows::core::Result<()>,
    thread32_first: fn(HANDLE, *mut THREADENTRY32) -> windows::core::Result<()>,
    thread32_next: fn(HANDLE, *mut THREADENTRY32) -> windows::core::Result<()>,
    open_thread: fn(THREAD_ACCESS_RIGHTS, bool, u32) -> windows::core::Result<HANDLE>,
    resume_thread: fn(HANDLE) -> u32,
    query_full_process_image_name_w:
        fn(HANDLE, PROCESS_NAME_FORMAT, PWSTR, *mut u32) -> windows::core::Result<()>,
    get_current_process: fn() -> HANDLE,
    get_current_process_id: fn() -> u32,
    get_current_thread_id: fn() -> u32,
    get_last_error: fn() -> WIN32_ERROR,
    set_last_error: fn(WIN32_ERROR),
    create_mutex_w: fn(
        Option<*const windows::Win32::Security::SECURITY_ATTRIBUTES>,
        bool,
        Option<PCWSTR>,
    ) -> windows::core::Result<HANDLE>,
    get_module_handle_w: fn(Option<PCWSTR>) -> windows::core::Result<HMODULE>,
    get_module_file_name_w: fn(Option<HMODULE>, &mut [u16]) -> u32,
    load_library_w: fn(PCWSTR) -> windows::core::Result<HMODULE>,
    free_library: fn(HMODULE) -> windows::core::Result<()>,
    get_proc_address: fn(HMODULE, PCSTR) -> windows::Win32::Foundation::FARPROC,
    get_tick_count64: fn() -> u64,
    get_local_time: fn() -> SYSTEMTIME,
    file_time_to_system_time: fn(&FILETIME, &mut SYSTEMTIME) -> windows::core::Result<()>,
    system_time_to_tz_specific_local_time: fn(
        Option<*const TIME_ZONE_INFORMATION>,
        &SYSTEMTIME,
        &mut SYSTEMTIME,
    ) -> windows::core::Result<()>,
    system_parameters_info_w: fn(
        SYSTEM_PARAMETERS_INFO_ACTION,
        u32,
        Option<*mut core::ffi::c_void>,
        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    ) -> windows::core::Result<()>,
    set_thread_dpi_awareness_context: fn(DPI_AWARENESS_CONTEXT) -> DPI_AWARENESS_CONTEXT,
    get_thread_dpi_awareness_context: fn() -> DPI_AWARENESS_CONTEXT,
    get_dpi_for_system: fn() -> u32,
    get_dpi_for_window: fn(HWND) -> u32,
    get_dpi_for_monitor:
        fn(HMONITOR, MONITOR_DPI_TYPE, &mut u32, &mut u32) -> windows::core::Result<()>,
    set_process_dpi_awareness_context: fn(DPI_AWARENESS_CONTEXT) -> windows::core::Result<()>,
    set_process_dpi_awareness: fn(PROCESS_DPI_AWARENESS) -> windows::core::Result<()>,
    set_process_dpi_aware: fn() -> windows::core::BOOL,
    shell_execute_w: fn(
        Option<HWND>,
        PCWSTR,
        PCWSTR,
        PCWSTR,
        PCWSTR,
        SHOW_WINDOW_CMD,
    ) -> windows::Win32::Foundation::HINSTANCE,
    set_console_ctrl_handler:
        fn(windows::Win32::System::Console::PHANDLER_ROUTINE, bool) -> windows::core::Result<()>,
    set_priority_class: fn(HANDLE, PROCESS_CREATION_FLAGS) -> windows::core::Result<()>,
    set_suspend_state: fn(bool, bool, bool) -> bool,
    exit_windows_ex: fn(EXIT_WINDOWS_FLAGS, SHUTDOWN_REASON) -> windows::core::Result<()>,
    lock_work_station: fn() -> windows::core::Result<()>,
    sleep: fn(u32),
    time_begin_period: fn(u32) -> u32,
    time_end_period: fn(u32) -> u32,
    multi_byte_to_wide_char: fn(
        u32,
        windows::Win32::Globalization::MULTI_BYTE_TO_WIDE_CHAR_FLAGS,
        &[u8],
        Option<&mut [u16]>,
    ) -> i32,
    known_folder_path_string: fn(&windows::core::GUID) -> Option<String>,
    co_initialize_ex: fn(Option<*const core::ffi::c_void>, COINIT) -> windows::core::HRESULT,
    co_uninitialize: fn(),
    get_user_default_ui_language: fn() -> u16,
    get_gui_resources: fn(HANDLE, GET_GUI_RESOURCES_FLAGS) -> u32,
    wait_for_single_object: fn(HANDLE, u32) -> WAIT_EVENT,
    create_event_w: fn(
        Option<*const windows::Win32::Security::SECURITY_ATTRIBUTES>,
        bool,
        bool,
        Option<PCWSTR>,
    ) -> windows::core::Result<HANDLE>,
    create_job_object_w: fn(
        Option<*const windows::Win32::Security::SECURITY_ATTRIBUTES>,
        Option<PCWSTR>,
    ) -> windows::core::Result<HANDLE>,
    set_information_job_object:
        fn(HANDLE, JOBOBJECTINFOCLASS, *const core::ffi::c_void, u32) -> windows::core::Result<()>,
    assign_process_to_job_object: fn(HANDLE, HANDLE) -> windows::core::Result<()>,
}

static API: LazyLock<Api> = LazyLock::new(|| unsafe {
    use windows::Win32::Globalization::{GetUserDefaultUILanguage, MultiByteToWideChar};
    use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
    use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, CoUninitialize};
    use windows::Win32::System::Console::SetConsoleCtrlHandler;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, Thread32First, Thread32Next,
    };
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, SetInformationJobObject,
    };
    use windows::Win32::System::LibraryLoader::{
        GetModuleFileNameW, GetModuleHandleW, GetProcAddress, LoadLibraryW,
    };
    use windows::Win32::System::Power::SetSuspendState;
    use windows::Win32::System::Shutdown::{ExitWindowsEx, LockWorkStation};
    use windows::Win32::System::SystemInformation::{GetLocalTime, GetTickCount64};
    use windows::Win32::System::Threading::{
        CreateEventW, CreateMutexW, GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId,
        GetGuiResources, OpenProcess, OpenThread, QueryFullProcessImageNameW, ResumeThread,
        SetPriorityClass, Sleep, TerminateProcess, WaitForSingleObject,
    };
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    use windows::Win32::UI::HiDpi::{
        GetDpiForMonitor, GetDpiForSystem, GetDpiForWindow, GetThreadDpiAwarenessContext,
        SetProcessDpiAwareness, SetProcessDpiAwarenessContext, SetThreadDpiAwarenessContext,
    };
    use windows::Win32::UI::Shell::{SHGetKnownFolderPath, ShellExecuteW, KF_FLAG_DEFAULT};
    use windows::Win32::UI::WindowsAndMessaging::{SetProcessDPIAware, SystemParametersInfoW};
    Api {
        open_process: |access, inherit, pid| OpenProcess(access, inherit, pid),
        terminate_process: |h, code| TerminateProcess(h, code),
        close_handle: |h| windows::Win32::Foundation::CloseHandle(h),
        create_toolhelp32_snapshot: |flags, pid| CreateToolhelp32Snapshot(flags, pid),
        process32_first_w: |snap, e| Process32FirstW(snap, e),
        process32_next_w: |snap, e| Process32NextW(snap, e),
        thread32_first: |snap, e| Thread32First(snap, e),
        thread32_next: |snap, e| Thread32Next(snap, e),
        open_thread: |access, inherit, tid| OpenThread(access, inherit, tid),
        resume_thread: |h| ResumeThread(h),
        query_full_process_image_name_w: |h, flags, buf, len| {
            QueryFullProcessImageNameW(h, flags, buf, len)
        },
        get_current_process: || GetCurrentProcess(),
        get_current_process_id: || GetCurrentProcessId(),
        get_current_thread_id: || GetCurrentThreadId(),
        get_last_error: || windows::Win32::Foundation::GetLastError(),
        set_last_error: |err| windows::Win32::Foundation::SetLastError(err),
        create_mutex_w: |attr, owner, name| {
            CreateMutexW(attr, owner, name.unwrap_or(PCWSTR::null()))
        },
        get_module_handle_w: |name| GetModuleHandleW(name.unwrap_or(PCWSTR::null())),
        get_module_file_name_w: |hmod, buf| GetModuleFileNameW(hmod, buf),
        load_library_w: |name| LoadLibraryW(name),
        free_library: |h| windows::Win32::Foundation::FreeLibrary(h),
        get_proc_address: |hmod, name| GetProcAddress(hmod, name),
        get_tick_count64: || GetTickCount64(),
        get_local_time: || GetLocalTime(),
        file_time_to_system_time: |ft, st| FileTimeToSystemTime(ft, st),
        system_time_to_tz_specific_local_time: |tz, utc, local| {
            SystemTimeToTzSpecificLocalTime(tz, utc, local)
        },
        system_parameters_info_w: |action, param, pv, winini| {
            SystemParametersInfoW(action, param, pv, winini)
        },
        set_thread_dpi_awareness_context: |ctx| SetThreadDpiAwarenessContext(ctx),
        get_thread_dpi_awareness_context: || GetThreadDpiAwarenessContext(),
        get_dpi_for_system: || GetDpiForSystem(),
        get_dpi_for_window: |hwnd| GetDpiForWindow(hwnd),
        get_dpi_for_monitor: |mon, ty, x, y| GetDpiForMonitor(mon, ty, x, y),
        set_process_dpi_awareness_context: |ctx| SetProcessDpiAwarenessContext(ctx),
        set_process_dpi_awareness: |value| SetProcessDpiAwareness(value),
        set_process_dpi_aware: || SetProcessDPIAware(),
        shell_execute_w: |hwnd, op, file, params, dir, show| {
            ShellExecuteW(hwnd, op, file, params, dir, show)
        },
        set_console_ctrl_handler: |handler, add| SetConsoleCtrlHandler(handler, add),
        set_priority_class: |h, class| SetPriorityClass(h, class),
        set_suspend_state: |hib, force, wake| SetSuspendState(hib, force, wake),
        exit_windows_ex: |flags, reason| ExitWindowsEx(flags, reason),
        lock_work_station: || LockWorkStation(),
        sleep: |ms| Sleep(ms),
        time_begin_period: |period| timeBeginPeriod(period),
        time_end_period: |period| timeEndPeriod(period),
        multi_byte_to_wide_char: |cp, flags, input, out| MultiByteToWideChar(cp, flags, input, out),
        known_folder_path_string: |id| {
            let pw = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
            let s = pw.to_string().ok();
            CoTaskMemFree(Some(pw.0 as *const _));
            s
        },
        co_initialize_ex: |reserved, coinit| CoInitializeEx(reserved, coinit),
        co_uninitialize: || CoUninitialize(),
        get_user_default_ui_language: || GetUserDefaultUILanguage(),
        get_gui_resources: |h, flags| GetGuiResources(h, flags),
        wait_for_single_object: |h, ms| WaitForSingleObject(h, ms),
        create_event_w: |attr, manual, initial, name| {
            CreateEventW(attr, manual, initial, name.unwrap_or(PCWSTR::null()))
        },
        create_job_object_w: |attr, name| CreateJobObjectW(attr, name.unwrap_or(PCWSTR::null())),
        set_information_job_object: |job, class, info, len| {
            SetInformationJobObject(job, class, info, len)
        },
        assign_process_to_job_object: |job, process| AssignProcessToJobObject(job, process),
    }
});

pub fn OpenProcess(
    dwdesiredaccess: PROCESS_ACCESS_RIGHTS,
    binherithandle: bool,
    dwprocessid: u32,
) -> windows::core::Result<HANDLE> {
    (API.open_process)(dwdesiredaccess, binherithandle, dwprocessid)
}
pub fn TerminateProcess(hprocess: HANDLE, uexitcode: u32) -> windows::core::Result<()> {
    (API.terminate_process)(hprocess, uexitcode)
}
pub fn CloseHandle(hobject: HANDLE) -> windows::core::Result<()> {
    (API.close_handle)(hobject)
}
pub fn CreateToolhelp32Snapshot(
    dwflags: CREATE_TOOLHELP_SNAPSHOT_FLAGS,
    th32processid: u32,
) -> windows::core::Result<HANDLE> {
    (API.create_toolhelp32_snapshot)(dwflags, th32processid)
}
pub fn Process32FirstW(hsnapshot: HANDLE, lppe: *mut PROCESSENTRY32W) -> windows::core::Result<()> {
    (API.process32_first_w)(hsnapshot, lppe)
}
pub fn Process32NextW(hsnapshot: HANDLE, lppe: *mut PROCESSENTRY32W) -> windows::core::Result<()> {
    (API.process32_next_w)(hsnapshot, lppe)
}

/// 恢复指定进程里仍被挂起的线程（用于 CREATE_SUSPENDED 入 Job 后再启动）。
pub fn resume_process_threads(pid: u32) -> Result<(), String> {
    use windows::Win32::System::Diagnostics::ToolHelp::TH32CS_SNAPTHREAD;
    use windows::Win32::System::Threading::THREAD_SUSPEND_RESUME;

    let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0)
        .map_err(|e| format!("CreateToolhelp32Snapshot: {e}"))?;
    let mut entry = THREADENTRY32 {
        dwSize: std::mem::size_of::<THREADENTRY32>() as u32,
        ..Default::default()
    };
    let mut ok = (API.thread32_first)(snap, &mut entry).is_ok();
    let mut resumed = 0u32;
    while ok {
        if entry.th32OwnerProcessID == pid {
            if let Ok(h) = (API.open_thread)(THREAD_SUSPEND_RESUME, false, entry.th32ThreadID) {
                let _ = (API.resume_thread)(h);
                let _ = CloseHandle(h);
                resumed += 1;
            }
        }
        ok = (API.thread32_next)(snap, &mut entry).is_ok();
    }
    let _ = CloseHandle(snap);
    if resumed == 0 {
        Err(format!("进程 {pid} 没有可恢复的线程"))
    } else {
        Ok(())
    }
}
pub fn QueryFullProcessImageNameW(
    hprocess: HANDLE,
    dwflags: PROCESS_NAME_FORMAT,
    lpexename: PWSTR,
    lpdwsize: *mut u32,
) -> windows::core::Result<()> {
    (API.query_full_process_image_name_w)(hprocess, dwflags, lpexename, lpdwsize)
}
pub fn GetCurrentProcess() -> HANDLE {
    (API.get_current_process)()
}
pub fn GetCurrentProcessId() -> u32 {
    (API.get_current_process_id)()
}
pub fn GetCurrentThreadId() -> u32 {
    (API.get_current_thread_id)()
}
pub fn GetLastError() -> WIN32_ERROR {
    (API.get_last_error)()
}
pub fn SetLastError(dwerrcode: WIN32_ERROR) {
    (API.set_last_error)(dwerrcode)
}
pub fn CreateMutexW(
    lpmutexattributes: Option<*const windows::Win32::Security::SECURITY_ATTRIBUTES>,
    binitialowner: bool,
    lpname: Option<PCWSTR>,
) -> windows::core::Result<HANDLE> {
    (API.create_mutex_w)(lpmutexattributes, binitialowner, lpname)
}
pub fn GetModuleHandleW(lpmodulename: Option<PCWSTR>) -> windows::core::Result<HMODULE> {
    (API.get_module_handle_w)(lpmodulename)
}
pub fn GetModuleFileNameW(hmodule: Option<HMODULE>, lpfilename: &mut [u16]) -> u32 {
    (API.get_module_file_name_w)(hmodule, lpfilename)
}
pub fn LoadLibraryW(lplibfilename: PCWSTR) -> windows::core::Result<HMODULE> {
    (API.load_library_w)(lplibfilename)
}
pub fn FreeLibrary(hlibmodule: HMODULE) -> windows::core::Result<()> {
    (API.free_library)(hlibmodule)
}
pub fn GetProcAddress(hmodule: HMODULE, lpprocname: PCSTR) -> windows::Win32::Foundation::FARPROC {
    (API.get_proc_address)(hmodule, lpprocname)
}
pub fn GetTickCount64() -> u64 {
    (API.get_tick_count64)()
}
pub fn GetLocalTime() -> SYSTEMTIME {
    (API.get_local_time)()
}
pub fn FileTimeToSystemTime(
    lpfiletime: &FILETIME,
    lpsystemtime: &mut SYSTEMTIME,
) -> windows::core::Result<()> {
    (API.file_time_to_system_time)(lpfiletime, lpsystemtime)
}
pub fn SystemTimeToTzSpecificLocalTime(
    lptimezoneinformation: Option<*const TIME_ZONE_INFORMATION>,
    lpuniversaltime: &SYSTEMTIME,
    lplocaltime: &mut SYSTEMTIME,
) -> windows::core::Result<()> {
    (API.system_time_to_tz_specific_local_time)(lptimezoneinformation, lpuniversaltime, lplocaltime)
}
pub fn SystemParametersInfoW(
    uiaction: SYSTEM_PARAMETERS_INFO_ACTION,
    uiparam: u32,
    pvparam: Option<*mut core::ffi::c_void>,
    fwinini: SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
) -> windows::core::Result<()> {
    (API.system_parameters_info_w)(uiaction, uiparam, pvparam, fwinini)
}
pub fn SetThreadDpiAwarenessContext(dpicontext: DPI_AWARENESS_CONTEXT) -> DPI_AWARENESS_CONTEXT {
    (API.set_thread_dpi_awareness_context)(dpicontext)
}
pub fn GetThreadDpiAwarenessContext() -> DPI_AWARENESS_CONTEXT {
    (API.get_thread_dpi_awareness_context)()
}
pub fn GetDpiForSystem() -> u32 {
    (API.get_dpi_for_system)()
}
pub fn GetDpiForWindow(hwnd: HWND) -> u32 {
    (API.get_dpi_for_window)(hwnd)
}
pub fn GetDpiForMonitor(
    hmonitor: HMONITOR,
    dpitype: MONITOR_DPI_TYPE,
    dpix: &mut u32,
    dpiy: &mut u32,
) -> windows::core::Result<()> {
    (API.get_dpi_for_monitor)(hmonitor, dpitype, dpix, dpiy)
}
pub fn SetProcessDpiAwarenessContext(value: DPI_AWARENESS_CONTEXT) -> windows::core::Result<()> {
    (API.set_process_dpi_awareness_context)(value)
}
pub fn SetProcessDpiAwareness(value: PROCESS_DPI_AWARENESS) -> windows::core::Result<()> {
    (API.set_process_dpi_awareness)(value)
}
pub fn SetProcessDPIAware() -> windows::core::BOOL {
    (API.set_process_dpi_aware)()
}
pub fn ShellExecuteW(
    hwnd: Option<HWND>,
    lpoperation: PCWSTR,
    lpfile: PCWSTR,
    lpparameters: PCWSTR,
    lpdirectory: PCWSTR,
    nshowcmd: SHOW_WINDOW_CMD,
) -> windows::Win32::Foundation::HINSTANCE {
    (API.shell_execute_w)(
        hwnd,
        lpoperation,
        lpfile,
        lpparameters,
        lpdirectory,
        nshowcmd,
    )
}
pub fn SetConsoleCtrlHandler(
    handlerroutine: windows::Win32::System::Console::PHANDLER_ROUTINE,
    add: bool,
) -> windows::core::Result<()> {
    (API.set_console_ctrl_handler)(handlerroutine, add)
}
pub fn SetPriorityClass(
    hprocess: HANDLE,
    dwpriorityclass: PROCESS_CREATION_FLAGS,
) -> windows::core::Result<()> {
    (API.set_priority_class)(hprocess, dwpriorityclass)
}
pub fn SetSuspendState(bhibernate: bool, bforce: bool, bwakeupeventsdisabled: bool) -> bool {
    (API.set_suspend_state)(bhibernate, bforce, bwakeupeventsdisabled)
}
pub fn ExitWindowsEx(
    uflags: EXIT_WINDOWS_FLAGS,
    dwreason: SHUTDOWN_REASON,
) -> windows::core::Result<()> {
    (API.exit_windows_ex)(uflags, dwreason)
}
pub fn LockWorkStation() -> windows::core::Result<()> {
    (API.lock_work_station)()
}
pub fn Sleep(dwmilliseconds: u32) {
    (API.sleep)(dwmilliseconds)
}
pub fn timeBeginPeriod(uperiod: u32) -> u32 {
    (API.time_begin_period)(uperiod)
}
pub fn timeEndPeriod(uperiod: u32) -> u32 {
    (API.time_end_period)(uperiod)
}
pub fn MultiByteToWideChar(
    codepage: u32,
    dwflags: windows::Win32::Globalization::MULTI_BYTE_TO_WIDE_CHAR_FLAGS,
    lpmultibytestr: &[u8],
    lpwidecharstr: Option<&mut [u16]>,
) -> i32 {
    // Win32 把 cbMultiByte == 0 解释为「输入以 NUL 结尾」；空切片会传递
    // 悬垂非空指针（通常为 0x1），必须在这里短路，不能转发给系统。
    if lpmultibytestr.is_empty() {
        return 0;
    }
    (API.multi_byte_to_wide_char)(codepage, dwflags, lpmultibytestr, lpwidecharstr)
}
/// 把 `GetProcAddress` 返回的地址转换成指定函数指针类型。
///
/// # Safety
///
/// `T` 必须是与该导出符号 ABI 完全匹配的函数指针类型，且大小与裸指针相同；
/// 函数内部不再对 ABI 做运行期校验。
pub unsafe fn get_proc_address_as<T: Copy>(hmodule: HMODULE, name: PCSTR) -> Option<T> {
    let p = GetProcAddress(hmodule, name)?;
    let raw: *const () = p as *const ();
    assert_eq!(
        std::mem::size_of::<T>(),
        std::mem::size_of::<*const ()>(),
        "get_proc_address_as 的目标类型必须是函数指针/裸指针大小"
    );
    Some(unsafe { std::mem::transmute_copy(&raw) })
}

/// 解析已知文件夹路径为 `String`（内部完成分配、转换与 `CoTaskMemFree`）。
pub fn known_folder_path_string(id: &windows::core::GUID) -> Option<String> {
    (API.known_folder_path_string)(id)
}
pub fn CoInitializeEx(
    pvreserved: Option<*const core::ffi::c_void>,
    dwcoinit: COINIT,
) -> windows::core::HRESULT {
    (API.co_initialize_ex)(pvreserved, dwcoinit)
}
pub fn CoUninitialize() {
    (API.co_uninitialize)()
}
pub fn GetUserDefaultUILanguage() -> u16 {
    (API.get_user_default_ui_language)()
}
pub fn GetGuiResources(hprocess: HANDLE, uiflags: GET_GUI_RESOURCES_FLAGS) -> u32 {
    (API.get_gui_resources)(hprocess, uiflags)
}
pub fn WaitForSingleObject(hhandle: HANDLE, dwmilliseconds: u32) -> WAIT_EVENT {
    (API.wait_for_single_object)(hhandle, dwmilliseconds)
}
pub fn CreateEventW(
    lpeventattributes: Option<*const windows::Win32::Security::SECURITY_ATTRIBUTES>,
    bmanualreset: bool,
    binitialstate: bool,
    lpname: Option<PCWSTR>,
) -> windows::core::Result<HANDLE> {
    (API.create_event_w)(lpeventattributes, bmanualreset, binitialstate, lpname)
}
pub fn CreateJobObjectW(
    lpjobattributes: Option<*const windows::Win32::Security::SECURITY_ATTRIBUTES>,
    lpname: Option<PCWSTR>,
) -> windows::core::Result<HANDLE> {
    (API.create_job_object_w)(lpjobattributes, lpname)
}
pub fn SetInformationJobObject(
    hjob: HANDLE,
    jobobjectinformationclass: JOBOBJECTINFOCLASS,
    lpjobobjectinformation: *const core::ffi::c_void,
    cbjobobjectinformationlength: u32,
) -> windows::core::Result<()> {
    (API.set_information_job_object)(
        hjob,
        jobobjectinformationclass,
        lpjobobjectinformation,
        cbjobobjectinformationlength,
    )
}
pub fn AssignProcessToJobObject(hjob: HANDLE, hprocess: HANDLE) -> windows::core::Result<()> {
    (API.assign_process_to_job_object)(hjob, hprocess)
}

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

/// 创建一个 `KILL_ON_JOB_CLOSE | BREAKAWAY_OK` 的 Job Object，句柄由 `OwnedHandle` 托管。
pub fn new_kill_on_close_job() -> std::io::Result<OwnedHandle> {
    use windows::Win32::System::JobObjects::{
        JobObjectExtendedLimitInformation, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    let raw =
        CreateJobObjectW(None, None).map_err(|error| std::io::Error::other(error.to_string()))?;
    // SAFETY: raw 是 CreateJobObjectW 刚返回的有效 Job 句柄，由本函数独占；OwnedHandle
    //         接管所有权并在失败返回或析构时关闭一次。
    let owned = unsafe { OwnedHandle::from_raw_handle(raw.0 as RawHandle) };
    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    info.BasicLimitInformation.LimitFlags =
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK;
    let hjob = HANDLE(owned.as_raw_handle());
    SetInformationJobObject(
        hjob,
        JobObjectExtendedLimitInformation,
        std::ptr::from_ref(&info).cast(),
        std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
    )
    .map_err(|error| std::io::Error::other(error.to_string()))?;
    Ok(owned)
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
