//! 计划任务 COM（`Schedule.Service`）安全门面。
//!
//! 函数指针表位于 `kf-win-ffi`；本模块只保留跨 crate 的安全转调。调用方拿到的
//! [`TaskFolderHandle`] 是不透明句柄，底层 `ITaskService` / `ITaskFolder` 生命周期
//! 由其 Drop 管理。
//!
//! 命名统一加 `task_` 前缀，避免经 `kf_win::api::*` 重导出后与其他模块的
//! `connect`/`register`/`run` 撞名。

use kf_win_ffi::api::task as ffi;

pub use kf_win_ffi::api::task::TaskFolderHandle;

/// 连接本机计划任务服务并返回根文件夹句柄；服务不可用回 `None`。
pub fn task_connect() -> Option<TaskFolderHandle> {
    ffi::task_connect()
}

/// 读取计划任务完整 XML；任务不存在或读取失败回 `None`。
pub fn task_get_xml(handle: &TaskFolderHandle, name: &str) -> Option<String> {
    ffi::task_get_xml(handle, name)
}

/// 注册/覆盖计划任务（`TASK_CREATE_OR_UPDATE`）。
pub fn task_register(handle: &TaskFolderHandle, name: &str, xml: &str) -> bool {
    ffi::task_register(handle, name, xml)
}

/// 触发计划任务运行。
pub fn task_run(handle: &TaskFolderHandle, name: &str) -> bool {
    ffi::task_run(handle, name)
}
