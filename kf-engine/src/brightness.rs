//! 亮度调节的平台层：DDC/CI 优先，WMI 兜底。
//!
//! # 实测前提（2026-11-28，本机）
//!
//! | 路径 | 结果 |
//! |---|---|
//! | DDC/CI（`dxva2!GetMonitorBrightness`） | ❌ 错误 31 `ERROR_GEN_FAILURE` |
//! | WMI（`root\WMI` → `WmiMonitorBrightnessMethods`） | ✅ 读 100 / 写 70 / 读回 70 |
//!
//! 本机是笔记本内置屏 `NE160WUM-NXA`（BOE），**不支持 DDC/CI**。
//! 这正是 `ChangeBrightness.ahk:27` 那句用户提示警告的情况。
//!
//! # 为什么两条路径都要
//!
//! - 外接显示器多数只支持 DDC/CI，WMI 看不到它们
//! - 笔记本内置屏多数只支持 WMI，DDC/CI 返回错误 31
//!
//! 顺序与 AHK 一致（`ChangeBrightness.ahk:140-148` 的 `try`/`catch`）：
//! 先 DDC/CI，失败再 WMI。反过来的话，外接屏会先经历一次无谓的 WMI 失败。

use kf_core::brightness::{MAX_BRIGHTNESS, MIN_BRIGHTNESS};

/// 一块可调亮度的显示器。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorBrightness {
    /// 显示器标识（DDC/CI 用物理句柄描述，WMI 用 InstanceName）
    pub id: String,
    /// 当前亮度百分比
    pub current: i32,
    /// 最大亮度（DDC/CI 可能是 100 以外的值，需归一化）
    pub max: i32,
}

impl MonitorBrightness {
    /// 当前亮度换算成百分比。
    ///
    /// DDC/CI 的 max 不一定是 100（实测有的屏是 100，有的是其它值），
    /// 所以必须按 `current / max * 100` 归一化，不能直接用 current。
    pub fn percent(&self) -> i32 {
        if self.max <= 0 {
            return self.current.clamp(MIN_BRIGHTNESS, MAX_BRIGHTNESS);
        }
        ((self.current as f64 / self.max as f64) * 100.0).round() as i32
    }
}

/// 亮度后端。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    /// DDC/CI（`dxva2.dll`），外接显示器
    DdcCi,
    /// WMI（`root\WMI`），笔记本内置屏
    Wmi,
}

impl Backend {
    pub fn name(&self) -> &'static str {
        match self {
            Backend::DdcCi => "DDC/CI",
            Backend::Wmi => "WMI",
        }
    }
}

/// 探测可用的后端并枚举显示器。
///
/// 返回 `(后端, 显示器列表)`。两个都失败时返回错误，**不猜**。
pub fn detect() -> Result<(Backend, Vec<MonitorBrightness>), String> {
    if let Ok(list) = ddc_probe() {
        if !list.is_empty() {
            return Ok((Backend::DdcCi, list));
        }
    }
    if let Ok(list) = wmi_probe() {
        if !list.is_empty() {
            return Ok((Backend::Wmi, list));
        }
    }
    Err("两条亮度路径都不可用（DDC/CI 与 WMI 均失败）".into())
}

/// DDC/CI 探测。
///
/// # 实现方式：动态加载 dxva2.dll
///
/// `windows` crate **不含** dxva2 绑定。静态 `#[link(name = "dxva2")]`
/// 会让 exe 在缺少该 DLL 的机器上**启动失败**，代价太大。
///
/// 所以用 `LoadLibraryW` + `GetProcAddress` 动态取函数指针：
/// 拿不到就返回 `Err`，`detect()` 自动回落到 WMI。
///
/// 实测（2026-12-02）本机 dxva2.dll 存在且 6 个符号全部可取到。
fn ddc_probe() -> Result<Vec<MonitorBrightness>, String> {
    imp::probe()
}

/// 通过 DDC/CI 设置第 `index` 块屏的亮度（百分比）。
///
/// 本机是笔记本内置屏，不支持 DDC/CI —— 这条路径**未在本机验证**。
pub fn ddc_set(index: usize, percent: i32) -> Result<(), String> {
    imp::set(index, percent)
}

/// DDC/CI 的 Win32 实现。
///
/// # 为什么手写而不是用 windows crate
///
/// `windows` 0.62.2 没有 dxva2 模块。ABI 风险集中在
/// `PHYSICAL_MONITOR` 的布局（264 字节 = 8 字节句柄 + 128 个 WCHAR），
/// 用 `#[repr(C)]` + 编译期断言把大小钉死。
#[cfg(windows)]
mod imp {
    use super::MonitorBrightness;
    use std::ffi::c_void;
    use windows::core::{w, BOOL, PCSTR};
    use windows::Win32::Foundation::{HMODULE, LPARAM, RECT};
    use windows::Win32::Graphics::Gdi::{HDC, HMONITOR};

    /// `PHYSICAL_MONITOR`（dxva2.h）。
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct PhysicalMonitor {
        handle: *mut c_void,
        description: [u16; 128],
    }

    // 编译期断言：x64 下必须是 264 字节。布局错了这里先红。
    const _: () = assert!(std::mem::size_of::<PhysicalMonitor>() == 264);

    type GetCountFn = extern "system" fn(HMONITOR, *mut u32) -> BOOL;
    type GetMonitorsFn = extern "system" fn(HMONITOR, u32, *mut PhysicalMonitor) -> BOOL;
    type GetBrightnessFn = extern "system" fn(*mut c_void, *mut u32, *mut u32, *mut u32) -> BOOL;
    type SetBrightnessFn = extern "system" fn(*mut c_void, u32) -> BOOL;
    type DestroyFn = extern "system" fn(u32, *mut PhysicalMonitor) -> BOOL;

    /// dxva2 的函数指针集合。
    struct Dxva2 {
        hmodule: HMODULE,
        get_count: GetCountFn,
        get_monitors: GetMonitorsFn,
        get_brightness: GetBrightnessFn,
        set_brightness: SetBrightnessFn,
        destroy: DestroyFn,
    }

    impl Dxva2 {
        fn load() -> Result<Self, String> {
            let h = kf_win::api::LoadLibraryW(w!("dxva2.dll"))
                .map_err(|e| format!("加载 dxva2.dll 失败: {e}"))?;
            let loaded = (|| {
                Ok(Self {
                    hmodule: h,
                    get_count: sym(h, b"GetNumberOfPhysicalMonitorsFromHMONITOR\0")?,
                    get_monitors: sym(h, b"GetPhysicalMonitorsFromHMONITOR\0")?,
                    get_brightness: sym(h, b"GetMonitorBrightness\0")?,
                    set_brightness: sym(h, b"SetMonitorBrightness\0")?,
                    destroy: sym(h, b"DestroyPhysicalMonitors\0")?,
                })
            })();
            if loaded.is_err() {
                let _ = kf_win::api::FreeLibrary(h);
            }
            loaded
        }
    }

    impl Drop for Dxva2 {
        fn drop(&mut self) {
            let _ = kf_win::api::FreeLibrary(self.hmodule);
        }
    }

    /// 取一个符号并转成目标函数指针类型。
    ///
    /// 🔴 `name` 必须**以 null 结尾**：`PCSTR` 不检查长度，直接按 C 字符串读。
    /// 传不带 null 的字节串会让 GetProcAddress 读到后面的垃圾字节，
    /// 永远返回 NULL —— 实测踩过：5 个符号全部取不到。
    fn sym<T: Copy>(h: HMODULE, name: &[u8]) -> Result<T, String> {
        // SAFETY: T 固定为 dxva2 五个导出函数之一的 ABI 签名，下面各调用点按该签名使用。
        unsafe { kf_win::api::get_proc_address_as::<T>(h, PCSTR::from_raw(name.as_ptr())) }
            .ok_or_else(|| {
                format!(
                    "dxva2 缺少符号: {}",
                    String::from_utf8_lossy(&name[..name.len() - 1])
                )
            })
    }

    /// 枚举回调：把每个 HMONITOR 收进 Vec。
    extern "system" fn collect(mon: HMONITOR, _hdc: HDC, _rect: *mut RECT, data: LPARAM) -> BOOL {
        kf_win::api::with_lparam_mut::<Vec<HMONITOR>, _>(data, |out| {
            out.push(mon);
            BOOL(1)
        })
        .unwrap_or(BOOL(0))
    }

    /// 设置第 `index` 块 DDC/CI 屏的亮度（百分比）。
    ///
    /// `percent` 会按该屏的 `max` 归一化：DDC/CI 的 max 不一定是 100。
    /// 本机实测不支持 DDC/CI，这条路径**无法在本机验证**（见模块文档）。
    pub(super) fn set(index: usize, percent: i32) -> Result<(), String> {
        let api = Dxva2::load()?;
        let mut monitors: Vec<HMONITOR> = Vec::new();
        let ok = kf_win::api::EnumDisplayMonitors(
            None,
            None,
            Some(collect),
            LPARAM(&mut monitors as *mut _ as isize),
        );
        if !ok.as_bool() {
            return Err("EnumDisplayMonitors 失败".into());
        }

        // 收集所有「支持 DDC/CI 的物理显示器」，顺序与 probe() 一致。
        // 保留每块屏的 PhysicalMonitor 缓冲区，结束后统一 DestroyPhysicalMonitors。
        let mut buffers: Vec<(u32, Vec<PhysicalMonitor>)> = Vec::new();
        let mut targets: Vec<(usize, usize, u32)> = Vec::new();
        for mon in monitors.iter() {
            let mut count: u32 = 0;
            if !(api.get_count)(*mon, &mut count).as_bool() || count == 0 {
                continue;
            }
            let mut buf = vec![
                PhysicalMonitor {
                    handle: std::ptr::null_mut(),
                    description: [0; 128],
                };
                count as usize
            ];
            if !(api.get_monitors)(*mon, count, buf.as_mut_ptr()).as_bool() {
                continue;
            }
            let bi = buffers.len();
            for (pi, pm) in buf.iter().enumerate() {
                let (mut min, mut cur, mut max) = (0u32, 0u32, 0u32);
                if (api.get_brightness)(pm.handle, &mut min, &mut cur, &mut max).as_bool() {
                    targets.push((bi, pi, max));
                }
            }
            buffers.push((count, buf));
        }

        let result = match targets.get(index).copied() {
            Some((bi, pi, max)) => {
                let handle = buffers[bi].1[pi].handle;
                if max == 0 {
                    Err("该屏 max 亮度为 0，无法归一化".to_string())
                } else {
                    let want = ((percent.clamp(0, 100) as u32) * max + 50) / 100;
                    if (api.set_brightness)(handle, want).as_bool() {
                        Ok(())
                    } else {
                        Err(format!("SetMonitorBrightness({want}) 失败"))
                    }
                }
            }
            None => Err(format!(
                "没有第 {index} 块 DDC/CI 显示器（共 {} 块）",
                targets.len()
            )),
        };
        for (count, buf) in &mut buffers {
            let _ = (api.destroy)(*count, buf.as_mut_ptr());
        }
        result
    }

    pub(super) fn probe() -> Result<Vec<MonitorBrightness>, String> {
        let api = Dxva2::load()?;
        let mut monitors: Vec<HMONITOR> = Vec::new();
        let ok = kf_win::api::EnumDisplayMonitors(
            None,
            None,
            Some(collect),
            LPARAM(&mut monitors as *mut _ as isize),
        );
        if !ok.as_bool() || monitors.is_empty() {
            return Err("EnumDisplayMonitors 没拿到任何显示器".into());
        }

        let mut out = Vec::new();
        for (idx, mon) in monitors.iter().enumerate() {
            let mut count: u32 = 0;
            if !(api.get_count)(*mon, &mut count).as_bool() || count == 0 {
                continue;
            }
            let mut buf = vec![
                PhysicalMonitor {
                    handle: std::ptr::null_mut(),
                    description: [0; 128],
                };
                count as usize
            ];
            if !(api.get_monitors)(*mon, count, buf.as_mut_ptr()).as_bool() {
                continue;
            }
            for pm in &buf {
                let (mut min, mut cur, mut max) = (0u32, 0u32, 0u32);
                if !(api.get_brightness)(pm.handle, &mut min, &mut cur, &mut max).as_bool() {
                    continue; // 这块屏不支持 DDC/CI
                }
                out.push(MonitorBrightness {
                    // 「显示器序号 + 物理句柄」跨调用稳定
                    id: format!("ddc:{idx}:{}", pm.handle as usize),
                    current: cur as i32,
                    max: max as i32,
                });
            }
            // 🔴 必须销毁：GetPhysicalMonitorsFromHMONITOR 会复制句柄
            let _ = (api.destroy)(count, buf.as_mut_ptr());
        }

        if out.is_empty() {
            return Err("没有支持 DDC/CI 的显示器".into());
        }
        Ok(out)
    }
}

/// 非 Windows 平台：DDC/CI 不可用。
#[cfg(not(windows))]
mod imp {
    use super::MonitorBrightness;
    pub(super) fn probe() -> Result<Vec<MonitorBrightness>, String> {
        Err("DDC/CI 仅 Windows 可用".into())
    }
    pub(super) fn set(_index: usize, _percent: i32) -> Result<(), String> {
        Err("DDC/CI 仅 Windows 可用".into())
    }
}

/// WMI 探测：通过 PowerShell 查询 `WmiMonitorBrightness`。
///
/// 用 PowerShell 而不是直接 COM：`IWbemLocator` 的 Rust 绑定要手写
/// 大量 COM 样板，而这里只需要「读一个整数」和「写一个整数」。
/// 代价是每次调用起一个 pwsh 进程（实测约 300ms）。
///
/// 🔴 已知代价：这比 AHK 的 COM 调用慢。若将来需要频繁调节
///    （例如按住连发），应改为常驻 COM 连接。当前每次按键一次调用，可接受。
fn wmi_probe() -> Result<Vec<MonitorBrightness>, String> {
    let script = [
        "$b = Get-CimInstance -Namespace root/WMI -ClassName WmiMonitorBrightness -ErrorAction Stop",
        "foreach ($x in $b) { \"$($x.InstanceName)|$($x.CurrentBrightness)\" }",
    ]
    .join("; ");

    let out = run_pwsh(&script)?;
    let mut list = Vec::new();
    for line in out.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some((id, cur)) = line.rsplit_once('|') {
            if let Ok(c) = cur.trim().parse::<i32>() {
                list.push(MonitorBrightness {
                    id: id.to_string(),
                    current: c,
                    max: MAX_BRIGHTNESS,
                });
            }
        }
    }
    if list.is_empty() {
        return Err("WMI 未返回任何显示器".into());
    }
    Ok(list)
}

/// 通过 WMI 设置第 `index` 块屏的亮度（百分比）。
pub fn wmi_set(index: usize, percent: i32) -> Result<(), String> {
    let p = percent.clamp(MIN_BRIGHTNESS, MAX_BRIGHTNESS);
    let script = format!(
        "$m = @(Get-CimInstance -Namespace root/WMI -ClassName WmiMonitorBrightnessMethods -ErrorAction Stop); \
         if ($m.Count -le {index}) {{ throw 'index 越界' }}; \
         $null = Invoke-CimMethod -InputObject $m[{index}] -MethodName WmiSetBrightness \
           -Arguments @{{Timeout=1; Brightness={p}}}"
    );
    run_pwsh(&script).map(|_| ())
}

/// 起一个 pwsh 执行脚本，返回 stdout。
fn run_pwsh(script: &str) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let out = std::process::Command::new("pwsh")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("启动 pwsh 失败: {e}"))?;

    if !out.status.success() {
        return Err(format!(
            "pwsh 失败: {}",
            String::from_utf16_lossy(
                &out.stderr
                    .chunks(2)
                    .map(|c| u16::from_le_bytes([c[0], *c.get(1).unwrap_or(&0)]))
                    .collect::<Vec<_>>()
            )
            .trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_normalizes_by_max() {
        // DDC/CI 的 max 不一定是 100
        let m = MonitorBrightness {
            id: "x".into(),
            current: 50,
            max: 100,
        };
        assert_eq!(m.percent(), 50);

        let m2 = MonitorBrightness {
            id: "x".into(),
            current: 50,
            max: 200,
        };
        assert_eq!(m2.percent(), 25, "50/200 = 25%");
    }

    #[test]
    fn percent_handles_zero_max() {
        // max=0 不应除零 panic
        let m = MonitorBrightness {
            id: "x".into(),
            current: 42,
            max: 0,
        };
        assert_eq!(m.percent(), 42);
    }

    #[test]
    fn backend_names() {
        assert_eq!(Backend::DdcCi.name(), "DDC/CI");
        assert_eq!(Backend::Wmi.name(), "WMI");
    }

    /// 🔴 DDC/CI 必须真正尝试过，而不是直接返回「尚未实现」（HK-22）。
    ///
    /// # 这条守护什么
    ///
    /// `ddc_probe` 原本是：
    /// ```rust
    /// Err("DDC/CI 尚未实现（本机不可用，无法验证）".into())
    /// ```
    /// 也就是**一行代码都没跑**就放弃。外接显示器多数只支持 DDC/CI
    /// （WMI 看不到它们），用户按亮度键毫无反应。
    ///
    /// 现在走 dxva2 动态加载 + 枚举 + 逐屏查询。
    ///
    /// # 本机的期望结果
    ///
    /// 本机是笔记本内置屏 `NE160WUM-NXA`（BOE），**不支持 DDC/CI**
    /// —— 所以 `probe` 会返回 `Err("没有支持 DDC/CI 的显示器")`。
    ///
    /// 这与「尚未实现」有本质区别：前者证明**代码路径跑通了**
    /// （加载 DLL → 枚举显示器 → 逐个查亮度 → 全部拒绝），
    /// 后者只证明有人写了 `return Err`。
    ///
    /// # 断言什么
    ///
    /// 不断言成功（本机不可能成功），而是断言**错误信息不是「尚未实现」**。
    /// 若将来有人把它改回空实现，这条测试立刻红。
    #[test]
    fn ddc_probe_actually_attempts_instead_of_giving_up() {
        match super::ddc_probe() {
            Ok(list) => {
                // 有外接屏的机器会走这里
                assert!(!list.is_empty(), "成功时不该返回空列表");
                for m in &list {
                    assert!(m.max > 0, "max 必须 > 0，否则 percent() 无法归一化");
                    assert!((0..=100).contains(&m.percent()), "percent 必须落在 0..=100");
                }
            }
            Err(e) => {
                assert!(
                    !e.contains("尚未实现"),
                    "🔴 ddc_probe 必须是真实现，不能是空壳。实际错误: {e}"
                );
                // 本机期望：代码跑到底，报告「没有支持 DDC/CI 的显示器」
                eprintln!("[DDC] 本机结果（预期）: {e}");
            }
        }
    }
}
