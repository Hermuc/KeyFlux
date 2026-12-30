//! 计划任务 COM（`Schedule.Service`）原语表与安全封装。
//!
//! 全部原始 COM 调用（`CoCreateInstance` / `ITaskService` / `ITaskFolder` /
//! `IRegisteredTask`）收敛在本模块；本模块只导出安全函数，COM 细节（空
//! `VARIANT` 参数、`BSTR` 转换、接口生命周期）全部收在内部。
//!
//! # 为什么不用 `schtasks.exe`
//!
//! 2026-12-30 实测：本机 `schtasks.exe` 对任何参数（含 `/?`）都立即退出 -1、
//! 零输出；任务本身健康（COM 仍可查询/注册/运行）。因此面板与 launcher 统一走
//! 计划任务 COM API，不再依赖外部进程。

use std::sync::LazyLock;

use windows::core::BSTR;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::TaskScheduler::{
    IRegisteredTask, ITaskFolder, ITaskService, TaskScheduler, TASK_CREATE_OR_UPDATE,
    TASK_LOGON_NONE,
};
use windows::Win32::System::Variant::VARIANT;

/// 计划任务根文件夹句柄（持 `ITaskService` 与根 `ITaskFolder`；Drop 时释放）。
pub struct TaskFolderHandle {
    _service: ITaskService,
    folder: ITaskFolder,
}

/// COM 原语函数指针表（crate 私有）。
pub(crate) struct Api {
    pub(crate) task_connect: fn() -> Option<TaskFolderHandle>,
    pub(crate) task_get_xml: fn(&TaskFolderHandle, &str) -> Option<String>,
    pub(crate) task_register: fn(&TaskFolderHandle, &str, &str) -> bool,
    pub(crate) task_run: fn(&TaskFolderHandle, &str) -> bool,
}

pub(crate) static API: LazyLock<Api> = LazyLock::new(|| unsafe {
    Api {
        task_connect: || {
            let service: ITaskService =
                CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER).ok()?;
            let empty = VARIANT::default();
            service.Connect(&empty, &empty, &empty, &empty).ok()?;
            let folder = service.GetFolder(&BSTR::from("\\")).ok()?;
            Some(TaskFolderHandle {
                _service: service,
                folder,
            })
        },
        task_get_xml: |handle, name| {
            let task: IRegisteredTask = handle.folder.GetTask(&BSTR::from(name)).ok()?;
            let xml: BSTR = task.Xml().ok()?;
            Some(xml.to_string())
        },
        task_register: |handle, name, xml| {
            let path = BSTR::from(format!("\\{name}"));
            let xml = BSTR::from(xml);
            let empty = VARIANT::default();
            // TASK_CREATE_OR_UPDATE：存在即覆盖；userid/password/logontype/sddl 留空，
            // 由 XML 自带的 <Principals> 决定（模板用 InteractiveToken + HighestAvailable）。
            handle
                .folder
                .RegisterTask(
                    &path,
                    &xml,
                    TASK_CREATE_OR_UPDATE.0,
                    &empty,
                    &empty,
                    TASK_LOGON_NONE,
                    &empty,
                )
                .is_ok()
        },
        task_run: |handle, name| {
            let Ok(task) = handle.folder.GetTask(&BSTR::from(name)) else {
                return false;
            };
            let params = VARIANT::default();
            task.Run(&params).is_ok()
        },
    }
});

/// 连接本机计划任务服务并返回根文件夹句柄；服务不可用回 `None`。
pub fn task_connect() -> Option<TaskFolderHandle> {
    (API.task_connect)()
}

/// 读取计划任务完整 XML（`IRegisteredTask::Xml`）；任务不存在回 `None`。
pub fn task_get_xml(handle: &TaskFolderHandle, name: &str) -> Option<String> {
    (API.task_get_xml)(handle, name)
}

/// 注册/覆盖计划任务（`ITaskFolder::RegisterTask` + `TASK_CREATE_OR_UPDATE`）。
pub fn task_register(handle: &TaskFolderHandle, name: &str, xml: &str) -> bool {
    (API.task_register)(handle, name, xml)
}

/// 触发计划任务（`IRegisteredTask::Run`）；任务不存在或运行失败回 `false`。
pub fn task_run(handle: &TaskFolderHandle, name: &str) -> bool {
    (API.task_run)(handle, name)
}
