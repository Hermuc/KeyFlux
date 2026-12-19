//! 平台/UI 原语层 —— Win32 互操作只允许出现在本模块。
//!
//! 这是 Ports & Adapters 的「adapter」侧：上层（`app`/`services`）只依赖这里的
//! 封装，把 Win32 FFI 影响面收敛到本层。

/// UAC 提权启动（ShellExecuteW runas；自启计划任务命令 3/4 用）。
pub mod elevation;
/// 原生文件对话框（打开/保存；Win32 过滤器串拼接见 `single_filter`）。
pub mod file_dialog;
/// Windows Job Object 封装（保证 GUI 死亡时连带回收后端子进程树）。
pub mod job;
/// 按键捕获（WH_KEYBOARD_LL；「按一下按钮然后抓用户按的键」）。
pub mod keyhook;
/// 按映像名枚举进程（ToolHelp 快照；重启引擎链路的「真的停了 / 真的起来了」判据）。
pub mod process;
/// 用系统默认关联程序打开路径（ShellExecuteW `open` 动词；「查看引擎日志」入口用）。
pub mod shell;
/// 计划任务 `KeyFlux` 的开机自启触发器开关（`LogonTrigger` 启用状态）。
pub mod task;
/// 窗口拾取「准星」会话（WH_MOUSE_LL/WH_KEYBOARD_LL + 高亮框 + 十字光标；移植自旧 Avalonia）。
pub mod window_picker;
