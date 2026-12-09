//! 插件动作调用通道。
//!
//! # 为什么需要独立模块
//!
//! 主循环里的 `plugin_mgr` 只能在那里访问；而**两个**调用方都要发插件动作：
//!
//! * `run_action_by_id`（热键路径，`main.rs`）
//! * `WinActionHost::run_plugin_action`（选中动作路径，`actionhost.rs`）
//!
//! 通道原先放在 `main.rs` 的私有静态里，`actionhost` 拿不到 ——
//! 为了不让 `actionhost` 反向依赖 `main`，把通道抽到这里，两边都只依赖它。
//!
//! 语义：`send` 成功 = 请求已排队，**不代表动作执行成功**。
//! 真正的失败走 `plugin_error` 事件 + 日志。

use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Mutex, OnceLock};

/// 一条插件动作请求：`(插件 id, 动作 id)`。
pub type PluginCall = (String, String);

static PLUGIN_CALL: OnceLock<Sender<PluginCall>> = OnceLock::new();
/// 只在第一次 init 时创建的接收端。
///
/// 🔴 旧实现每次都新建 channel 并返回新 rx，但 `OnceLock::set` 第二次失败
///    ⇒ 发送端仍是**第一次**那个，新返回的 rx 永远收不到任何东西。
///    测试里多次 init 会拿到一个死的 rx（真发生：调试时以为通道坏了）。
static PLUGIN_RX: OnceLock<Mutex<Option<Receiver<PluginCall>>>> = OnceLock::new();

/// 主循环启动时初始化，返回接收端。
///
/// 重复调用返回**同一个**接收端的句柄（已被 `take` 过则返回一个空通道，
/// 调用方能立刻感知到 `try_recv` 永远 Empty，而不是静默错配）。
pub fn init() -> Receiver<PluginCall> {
    let (tx, rx) = channel();
    let _ = PLUGIN_CALL.set(tx);
    let slot = PLUGIN_RX.get_or_init(|| Mutex::new(Some(rx)));
    let mut g = slot.lock().unwrap_or_else(|e| e.into_inner());
    match g.take() {
        Some(r) => r,
        // 已经取走过：返回一个不会收到消息的通道。
        // 不 panic —— init 只在主循环启动时调一次，重复调用是编程错误
        // 但不该让引擎起不来。
        None => channel().1,
    }
}

/// 发一条插件动作请求。未初始化 / 通道已关闭时返回错误。
pub fn send(plugin_id: &str, action_id: &str) -> Result<(), String> {
    let tx = PLUGIN_CALL
        .get()
        .ok_or_else(|| "插件通道未初始化".to_string())?;
    tx.send((plugin_id.to_string(), action_id.to_string()))
        .map_err(|_| "插件通道已关闭".to_string())
}

/// 若 `plan` 是插件动作，转交给插件宿主并返回 `true`；否则返回 `false`。
///
/// # 为什么需要（PA-01，2026-12-07 实测缺陷）
///
/// `run_action_by_id` 原本**只在 `action_id` 字符串本身**带 `plugin:` 前缀时
/// 才分流到插件宿主（`main.rs` 的 `is_plugin_action(action_id)`）。
/// 但普通热键绑定的 action id 是 `<模式>:<键>`（如 `Custom Hotkeys:!c`），
/// 插件动作藏在配置条目的 `actionId` 字段里（`clipboard.show`）——
/// 于是这条路径落到 `plan.execute(&mut ex)`，被 `kf_core::executor` 拒绝：
///
/// ```text
/// ✗ 执行 [Custom Hotkeys:!c] 失败: platform: 插件动作需由插件宿主执行，
///   Executor 无法直接运行: clipboard.show
/// ```
///
/// 用户现象：热键**完全没反应**，日志只写「插件动作需由插件宿主执行」。
/// `ActionPlan::from_legacy` 早已能正确解析出 `PluginAction`（T9-01 已修），
/// 缺的只是**执行前的分流**。这里补上，两条热键路径（`Command:` 缩写与
/// `all_actions()` 普通绑定）共用同一个判定，不各写一份。
///
/// 返回 `true` 时调用方必须**立即结束**，不要再交给 Executor。
pub fn dispatch_if_plugin(plan: &kf_core::actionplan::ActionPlan) -> Result<bool, String> {
    match plan {
        kf_core::actionplan::ActionPlan::PluginAction {
            plugin_id,
            action_id,
        } => {
            send(plugin_id, action_id)?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kf_core::actionplan::ActionPlan;

    /// 回归护栏（PA-01）：普通热键绑定的插件动作必须被分流到插件宿主。
    ///
    /// 缺陷时的现象是 `plan.execute()` 被 Executor 拒绝、热键毫无反应；
    /// 这条测试直接断言「请求进了通道」，不依赖任何 Windows API。
    #[test]
    fn plugin_plan_is_dispatched_to_host() {
        let rx = init();
        let plan = ActionPlan::PluginAction {
            plugin_id: "clipboard".into(),
            action_id: "show".into(),
        };
        assert!(dispatch_if_plugin(&plan).expect("应能入队"));
        let (pid, aid) = rx.try_recv().expect("通道里应有一条插件调用");
        assert_eq!((pid.as_str(), aid.as_str()), ("clipboard", "show"));
    }
}
