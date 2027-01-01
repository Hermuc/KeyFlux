//! R30: 命名互斥体与重启式接管。
//!
//! - 经 `kf_win::api::SingleInstanceLock`（安全 crate `single-instance`）创建命名
//!   互斥体；互斥名 = config::MUTEX_NAME（strings.txt:7638 逐字符, 外部识别 / 兼容面,
//!   保持原值）；
//! - 已存在同名互斥体 → 经安全控制管道向旧实例发 `Close`（旧实例的 UI 线程收到
//!   后退出消息循环），再短暂等待旧窗口消失（winsafe 安全 `FindWindow` 查询；
//!   `PostMessage(WM_CLOSE)` 已移除）；
//! - 握手失败（旧实例无控制管道/未响应）静默跳过，新进程照常完成初始化并接管；
//!   行为差异：旧实现 PostMessage 后立即建窗，这里最多等待 500ms 让旧窗口退出，
//!   避免两窗口短暂并存；互斥体并不阻止第二进程存活 (跨完整性级别并存是实测常态, R31)。

use kf_win::api::SingleInstanceLock;
use kf_win::winsafe::{self as w};
use std::time::{Duration, Instant};

use crate::config;

/// 等待旧窗口退出的上限（避免双实例同时存在；超时不阻断新实例启动）。
const WAIT_OLD_EXIT: Duration = Duration::from_millis(500);

/// 启动即调用。互斥体句柄有意泄漏 (释放即失互斥, 进程生命周期 = 互斥生命周期)。
pub fn acquire_and_notify() {
    let Ok(instance) = SingleInstanceLock::new(config::MUTEX_NAME) else {
        // 创建失败与旧实现一致：不通知旧实例，继续启动（保护不可用）。
        return;
    };
    let is_single = instance.is_single();
    // 句柄由进程生命周期持有：不 Drop，避免失去互斥对象。
    std::mem::forget(instance);
    if !is_single {
        kf_log::log_info!(
            target: "command-input/single-instance",
            "检测到旧实例互斥体，经控制管道请求旧实例退出后接管"
        );
        let _ = crate::win::control::send_close_best_effort();
        wait_old_window_gone();
    }
}

/// 轮询等待旧命令框窗口消失（最多 [`WAIT_OLD_EXIT`]）。
fn wait_old_window_gone() {
    let start = Instant::now();
    while start.elapsed() < WAIT_OLD_EXIT {
        if find_command_window().is_none() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn find_command_window() -> Option<w::HWND> {
    let class = w::AtomStr::from_str(config::CLASS_NAME);
    w::HWND::FindWindow(Some(class), None).ok().flatten()
}
