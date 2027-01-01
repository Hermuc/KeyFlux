//! DPI 查询（R11）—— 进程 DPI 感知由可执行清单声明（PerMonitorV2）。
//!
//! 清单由 `command-input/build.rs` 嵌入，进程启动即完成 DPI 感知声明，
//! 取代旧运行时 `SetProcessDpiAwarenessContext` / `SetProcessDpiAwareness` /
//! `SetProcessDPIAware` 三级调用（winsafe 0.0.29 无这些 API 的安全封装）。
//!
//! 实测依据 (design C §1 #8 探针): 非 DPI-aware 进程 `GetDpiForMonitor` 返回 96、
//! `GetSystemMetrics` 虚拟化为 1536×960, R11 几何公式全错; 显式 PMv2 后 =120、
//! 1920×1200, 公式闭环 925×200 / X=497 / Y=300 精确复现。

use windows::Win32::Foundation::HWND;

/// R11: 取窗口所属显示器的有效 DPI（x/y 相同）。
///
/// 旧实现 `MonitorFromWindow` + `GetDpiForMonitor(MDT_EFFECTIVE_DPI)`；微软文档
/// 要求 per-monitor 进程改用 `GetDpiForWindow`，经 winsafe 安全封装取得同值。
/// 窗口无效/查不到时返回 E_HANDLE，调用方按 R29/R11 失败路径弹窗终止。
pub fn monitor_dpi(hwnd: HWND) -> Result<(f64, f64), u32> {
    let dpi = kf_win::winhost::to_winsafe(hwnd)
        .map(|h| h.GetDpiForWindow())
        .filter(|&dpi| dpi != 0)
        .ok_or(0x8007_0009u32)?;
    Ok((dpi as f64, dpi as f64))
}
