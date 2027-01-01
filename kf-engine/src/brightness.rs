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

/// DDC/CI 探测（已移除）。
///
/// 原实现通过 `kf_win::dxva2` 动态加载 dxva2.dll；winsafe 无 DDC/CI 安全封装，
/// 按 0 unsafe 迁移方案移除，`detect()` 直接走 WMI 路径。
fn ddc_probe() -> Result<Vec<MonitorBrightness>, String> {
    Err("DDC/CI 已移除（仅保留 WMI 亮度路径）".into())
}

/// 通过 DDC/CI 设置亮度（已移除）。
pub fn ddc_set(_index: usize, _percent: i32) -> Result<(), String> {
    Err("DDC/CI 已移除（仅保留 WMI 亮度路径）".into())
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

    /// DDC/CI 路径按 0 unsafe 迁移方案移除，显式返回错误。
    #[test]
    fn ddc_path_is_explicitly_removed() {
        let err = super::ddc_probe().expect_err("DDC/CI 已移除");
        assert!(err.contains("已移除"), "应明确说明已移除: {err}");
        assert!(super::ddc_set(0, 50).is_err());
    }
}
