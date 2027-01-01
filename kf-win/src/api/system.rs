//! 进程 / 线程 / 系统 / COM 初始化的安全封装。
//!
//! 本模块零 unsafe：winsafe 0.0.29 有安全封装的原语直接
//! 调用 winsafe；缺少安全封装的系统能力走安全 crate（`win32job` / `single-instance`
//! / `sys-locale` / `ctrlc`）或安全机制（清单声明 DPI 感知、`rundll32.exe` 调
//! 电源接口）。每处行为差异在对应函数注释与本轮迁移报告中说明。

use std::ffi::c_void;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::process::{Child, Command};

use winsafe::{self as w, co, prelude::*};

/// `ShellExecuteW` 的高层安全封装：成功发起返回 `true`（异步，不等子进程退出）。
///
/// `operation` 为 `None` 时用默认动词 `"open"`。
pub fn shell_execute_checked(
    operation: Option<&str>,
    file: &str,
    parameters: Option<&str>,
    directory: Option<&str>,
) -> bool {
    w::HWND::NULL
        .ShellExecute(
            operation.unwrap_or("open"),
            file,
            parameters,
            directory,
            co::SW::SHOWNORMAL,
        )
        .is_ok()
}

/// 按映像名枚举进程 PID（大小写不敏感）；快照失败返回 `None`。
pub fn process_pids_by_name(name: &str) -> Option<Vec<u32>> {
    let mut snapshot =
        w::HPROCESSLIST::CreateToolhelp32Snapshot(co::TH32CS::SNAPPROCESS, None).ok()?;
    let mut out = Vec::new();
    for entry in snapshot.iter_processes() {
        let Ok(entry) = entry else {
            break;
        };
        if entry.szExeFile().eq_ignore_ascii_case(name) {
            out.push(entry.th32ProcessID);
        }
    }
    Some(out)
}

/// 命名互斥体单实例锁。
///
/// 语义等价于旧 `CreateMutexW(NULL, FALSE, name)` + `ERROR_ALREADY_EXISTS` 判定：
/// 首个实例 `is_single() == true` 并持有命名互斥体句柄；再次打开同名互斥体时
/// `is_single() == false`。句柄随本值析构关闭（释放命名对象）。名称可带 `Local\`
/// 或 `Global\` 命名空间前缀——调用方需自行决定，`Local\` 无需额外特权。
pub struct SingleInstanceLock {
    inner: single_instance::SingleInstance,
}

impl SingleInstanceLock {
    /// 创建/打开命名互斥体；系统调用失败返回可读错误。
    pub fn new(name: &str) -> Result<Self, String> {
        single_instance::SingleInstance::new(name)
            .map(|inner| Self { inner })
            .map_err(|error| error.to_string())
    }

    /// 本进程是否为首个实例（未发现同名对象）。
    pub fn is_single(&self) -> bool {
        self.inner.is_single()
    }
}

/// 配置了限制的 Windows Job Object 安全封装。
///
/// 析构时关闭 Job 句柄；若设置了 `KILL_ON_JOB_CLOSE`，组内进程随之终止。
pub struct JobObject {
    inner: win32job::Job,
}

impl JobObject {
    fn with_limits(breakaway_ok: bool) -> io::Result<Self> {
        let mut info = win32job::ExtendedLimitInfo::new();
        info.limit_kill_on_job_close();
        if breakaway_ok {
            info.limit_breakaway_ok();
        }
        win32job::Job::create_with_limit_info(&info)
            .map(|inner| Self { inner })
            .map_err(io::Error::from)
    }

    /// `KILL_ON_JOB_CLOSE | BREAKAWAY_OK`（设置面板的命令框回收用）。
    pub fn new_kill_on_close() -> io::Result<Self> {
        Self::with_limits(true)
    }

    /// 仅 `KILL_ON_JOB_CLOSE`（插件宿主：不允许插件脱离 Job）。
    pub fn new_kill_on_close_strict() -> io::Result<Self> {
        Self::with_limits(false)
    }

    /// 把子进程加入本 Job；失败只返回错误，调用方可降级为「无 Job」。
    pub fn assign(&self, child: &Child) -> io::Result<()> {
        self.inner
            .assign_process(child.as_raw_handle() as isize)
            .map_err(io::Error::from)
    }
}

/// 注册 Ctrl+C / Ctrl+Break 处理器（`ctrlc` 安全封装）。
///
/// Windows 上由 `ctrlc` 创建专用信号线程并注册控制台处理器；回调只应做
/// 原子置位等短操作。只能注册一次，重复注册返回错误。
pub fn set_ctrl_c_handler<F>(handler: F) -> Result<(), String>
where
    F: FnMut() + Send + 'static,
{
    ctrlc::set_handler(handler).map_err(|error| error.to_string())
}

/// 挂起系统（睡眠），取代 `SetSuspendState(FALSE, FALSE, FALSE)`。
///
/// 安全机制：启动 `rundll32.exe powrprof.dll,SetSuspendState 0,1,0`
/// （不休眠到磁盘、不强制、允许唤醒事件）。异步发起，启动失败返回错误；
/// 旧实现同步返回 `SetSuspendState` 的布尔结果，策略禁用时无法再同步感知。
pub fn suspend_system() -> Result<(), String> {
    Command::new("rundll32.exe")
        .args(["powrprof.dll,SetSuspendState", "0,1,0"])
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("启动 rundll32.exe 失败: {error}"))
}

/// 系统/用户界面语言是否为中文（简体、繁体都算）。
///
/// 取代 `GetUserDefaultUILanguage()` 的 `PRIMARYLANGID == LANG_CHINESE(0x04)`
/// 判定：经 `sys-locale` 读取用户首选 UI 语言（BCP 47，如 `zh-CN`），取语言
/// 主标签判断是否为 `zh`。读不到语言按非中文处理（旧实现无失败路径）。
pub fn ui_language_is_chinese() -> bool {
    sys_locale::get_locale().is_some_and(|locale| {
        locale
            .split(['-', '_'])
            .next()
            .is_some_and(|primary| primary.eq_ignore_ascii_case("zh"))
    })
}

/// 系统 DPI（主显示器 DPI，96 = 100%）。
///
/// 取代 `GetDpiForSystem()`：经 winsafe 取屏幕 DC 的 `LOGPIXELSX`。进程在清单
/// 中声明 PerMonitorV2 后返回实际系统 DPI（未声明时为 96，与旧 API 一致）。
pub fn system_dpi() -> i32 {
    let Ok(hdc) = w::HWND::NULL.GetDC() else {
        return 96;
    };
    let dpi = hdc.GetDeviceCaps(co::GDC::LOGPIXELSX);
    if dpi > 0 {
        dpi
    } else {
        96
    }
}

/// 主显示器工作区（屏幕坐标，左、上、右、下）。
///
/// 取代 `SystemParametersInfoW(SPI_GETWORKAREA)`：经 winsafe 取主显示器的
/// `MONITORINFO::rcWork`，语义与 SPI_GETWORKAREA 一致。
pub fn primary_work_area() -> Option<(i32, i32, i32, i32)> {
    let monitor =
        w::HMONITOR::MonitorFromPoint(w::POINT { x: 0, y: 0 }, co::MONITOR::DEFAULTTOPRIMARY);
    let info = monitor.GetMonitorInfo().ok()?;
    Some((
        info.rcWork.left,
        info.rcWork.top,
        info.rcWork.right,
        info.rcWork.bottom,
    ))
}

/// 把系统普通箭头光标恢复为默认箭头（`OCR_NORMAL`）。
///
/// 取代 `SystemParametersInfoW(SPI_SETCURSORS)`：仅窗口拾取会把 `OCR_NORMAL`
/// 替换成十字光标，因此恢复时加载系统 `IDC_ARROW` 的独立副本并写回。
/// 行为差异：SPI_SETCURSORS 会按用户光标方案重载全部系统光标；这里只恢复
/// `OCR_NORMAL` 为标准箭头（其他光标未被修改，仅自定义光标主题下箭头退回标准样式）。
pub fn restore_system_arrow_cursor() -> bool {
    let Ok(mut shared) = w::HINSTANCE::NULL.LoadCursor(w::IdIdcStr::Idc(co::IDC::ARROW)) else {
        return false;
    };
    // 预定义光标是共享句柄，不能 DestroyCursor：leak 掉 guard。
    let shared = shared.leak();
    let Ok(mut copy) = shared.CopyCursor() else {
        return false;
    };
    let ok = copy.SetSystemCursor(co::OCR::NORMAL).is_ok();
    if ok {
        // SetSystemCursor 成功即把副本所有权交给系统；禁止 guard 再 DestroyCursor。
        let _ = copy.leak();
    }
    ok
}

/// 取窗口所在显示器的有效 DPI（单值；x/y 相同）。
///
/// 取代 `GetDpiForMonitor`（微软文档要求 per-monitor 进程改用 `GetDpiForWindow`）。
/// winsafe 0.0.29 无裸 `HWND` 的安全构造入口，这里用系统枚举按指针找回
/// winsafe `HWND`（仅返回合法句柄），全程安全。窗口不存在或无效返回 `None`。
pub fn dpi_for_window(hwnd: windows::Win32::Foundation::HWND) -> Option<u32> {
    let target = winsafe_hwnd(hwnd.0)?;
    let dpi = target.GetDpiForWindow();
    (dpi != 0).then_some(dpi)
}

/// 从裸窗口句柄找回同指针的 winsafe `HWND`（与 `kf-win::input` 同法，全程安全）。
fn winsafe_hwnd(raw: *mut c_void) -> Option<w::HWND> {
    if raw.is_null() {
        return None;
    }
    let mut found: Option<w::HWND> = None;
    let _ = w::EnumWindows(|top: w::HWND| {
        if top.ptr() == raw {
            found = Some(top);
            false
        } else {
            true
        }
    });
    if found.is_some() {
        return found;
    }
    let _ = w::EnumWindows(|top: w::HWND| {
        let mut child_hit: Option<w::HWND> = None;
        top.EnumChildWindows(|child: w::HWND| {
            if child.ptr() == raw {
                child_hit = Some(child);
                false
            } else {
                true
            }
        });
        if let Some(child) = child_hit {
            found = Some(child);
            false
        } else {
            true
        }
    });
    found
}
