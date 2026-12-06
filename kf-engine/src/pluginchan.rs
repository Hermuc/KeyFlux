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
