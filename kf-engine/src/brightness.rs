//! 亮度调节的平台层：**WMI 单后端**（`root\WMI` → `WmiMonitorBrightness` /
//! `WmiMonitorBrightnessMethods`，经 PowerShell Get-CimInstance 读写）。
//!
//! # 能力边界（2027-01-01）
//!
//! - 只覆盖 WMI 能看到的显示器（通常为笔记本内置屏）；外接显示器的 DDC/CI 路径
//!   已于 winsafe 全量迁移（`c4312f3`）移除（winsafe 0.0.29 无安全封装），
//!   候选恢复 crate `ddc-hi 0.4.1` 自 2021-11 停更、pre-1.0，暂无引入计划。
//!   见 `docs/TECH-DEBT.md` TD-02。
//! - 本机实测（2026-11-28）：内置屏 WMI 读 100 / 写 70 / 读回 70；DDC/CI 当时返回
//!   错误 31 `ERROR_GEN_FAILURE`（该路径现已不存在，仅作历史记录）。
//! - 每次读写起一次 `pwsh`（实测约 300ms）；调用点须缓存探测结果（见
//!   `brightnesspanel` 的 `SNAPSHOT`），不要每帧调用。
//!
//! 2027-01-01 重构：原先保留的外接屏 DDC/CI 枚举分支与恒 `Err` 的占位函数
//! 已整体删除（见 `docs/design/2027-01-01-tech-debt-cleanup.md` DR-TD-02）。
//!
//! # 归一化
//!
//! `MonitorBrightness::max` 保留字段（未来后端可能给出非 100 的上限），`percent()`
//! 恒按 `current / max * 100` 归一化；WMI 的 `max` 填 `MAX_BRIGHTNESS`（100）。

use kf_core::brightness::{MAX_BRIGHTNESS, MIN_BRIGHTNESS};

/// 一块可调亮度的显示器。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorBrightness {
    /// 显示器标识（WMI `InstanceName`）
    pub id: String,
    /// 当前亮度（相对 `max`）
    pub current: i32,
    /// 最大亮度（WMI = 100）
    pub max: i32,
}

impl MonitorBrightness {
    /// 当前亮度换算成百分比（按 `max` 归一化；`max <= 0` 时原值夹紧）。
    pub fn percent(&self) -> i32 {
        if self.max <= 0 {
            return self.current.clamp(MIN_BRIGHTNESS, MAX_BRIGHTNESS);
        }
        ((self.current as f64 / self.max as f64) * 100.0).round() as i32
    }
}

/// 枚举可调亮度的显示器（仅 WMI）。失败时返回错误，**不猜**。
pub fn detect() -> Result<Vec<MonitorBrightness>, String> {
    match wmi_probe() {
        Ok(list) if !list.is_empty() => Ok(list),
        Ok(_) => Err("WMI 亮度探测：未返回任何显示器".into()),
        Err(e) => Err(format!("WMI 亮度探测失败: {e}")),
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
        // max 字段保留：未来后端可能给出非 100 的上限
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

    /// 外接屏 DDC/CI 分支与占位 stub 已从模块删除（编译期即保证）；只暴露 WMI 路径与数据模型。
    #[test]
    fn wmi_is_the_only_backend() {
        // 若有人复活动外接屏枚举/占位函数，编译期符号面会变化；此处只锁定 WMI 正路径符号。
        let _: fn() -> Result<Vec<MonitorBrightness>, String> = detect;
        let _: fn(usize, i32) -> Result<(), String> = wmi_set;
    }
}
