//! 计划任务 `KeyFlux` 的领域语义门面。
//!
//! 底层 COM 原语（`Schedule.Service` 连接、`ITaskFolder` / `IRegisteredTask` 调用）
//! 走 winsafe `taskschd` 的安全 COM 封装；本模块只暴露任务级语义 —— 读取完整 XML、
//! 注册/覆盖、触发运行，以及任务名真源 [`TASK_NAME`]。COM 连接句柄收在本模块内部，
//! 调用方（`launcher` 与 `config-ui-reactor`）不接触 COM 类型。

use winsafe::{self as w, co, prelude::*};

pub use crate::TASK_NAME;

/// 计划任务操作失败的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskError {
    /// 无法连接计划任务服务（`Schedule`）：服务未运行或 COM 初始化失败。
    ServiceUnavailable,
    /// 任务不存在，或注册 / 触发调用失败。
    Failed,
}

/// 连接本机计划任务服务并取得根文件夹。
///
/// `_service` / `folder` 与 COM apartment guard 在句柄释放前保持存活。
struct TaskConnection {
    _service: w::ITaskService,
    folder: w::ITaskFolder,
    _com: Option<w::guard::CoUninitializeGuard>,
}

fn connect() -> Option<TaskConnection> {
    // launcher 等入口没有预先初始化 COM；未初始化线程上 CoCreateInstance 返回
    // CO_E_NOTINITIALIZED。Task Scheduler COM 使用 APARTMENTTHREADED。
    let com = w::CoInitializeEx(co::COINIT::APARTMENTTHREADED).ok()?;
    let com = if com.hr() == co::HRESULT::RPC_E_CHANGED_MODE {
        // 已有不同模式 apartment：当前 apartment 仍可用，guard 不能 CoUninitialize。
        std::mem::forget(com);
        None
    } else {
        Some(com)
    };
    let service = w::CoCreateInstance::<w::ITaskService>(
        &co::CLSID::TaskScheduler,
        None::<&w::IUnknown>,
        co::CLSCTX::INPROC_SERVER,
    )
    .ok()?;
    service.Connect(None, None, None, None).ok()?;
    let folder = service.GetFolder("\\").ok()?;
    Some(TaskConnection {
        _service: service,
        folder,
        _com: com,
    })
}

/// 读取 `KeyFlux` 任务完整 XML。
///
/// 任务不存在或计划任务服务不可用都回 `None` —— 调用方统一按「未注册」处理
/// （关闭自启视为已生效，开启则按模板重建任务）。
pub fn read_xml() -> Option<String> {
    let conn = connect()?;
    let task = conn.folder.GetTask(TASK_NAME).ok()?;
    task.get_Xml().ok()
}

/// 用完整 XML 注册/覆盖 `KeyFlux` 任务（`TASK_CREATE_OR_UPDATE`）。
pub fn register(xml: &str) -> Result<(), TaskError> {
    let conn = connect().ok_or(TaskError::ServiceUnavailable)?;
    // winsafe 0.0.29 的 `taskschd_ITaskFolder` 未封装 `RegisterTask`（XML 字符串）；
    // 用 `NewTask` + `ITaskDefinition::put_XmlText` + `RegisterTaskDefinition` 等价实现：
    // userid/password/logontype/sddl 留空，由 XML 自带的 <Principals> 决定。
    let definition = conn._service.NewTask().map_err(|_| TaskError::Failed)?;
    definition.put_XmlText(xml).map_err(|_| TaskError::Failed)?;
    let path = format!("\\{TASK_NAME}");
    conn.folder
        .RegisterTaskDefinition(
            Some(&path),
            &definition,
            co::TASK_CREATION::CREATE_OR_UPDATE,
            None,
            None,
            co::TASK_LOGON::NONE,
            None,
        )
        .map_err(|_| TaskError::Failed)?;
    Ok(())
}

/// 触发 `KeyFlux` 任务运行（`IRegisteredTask::Run`）。
///
/// `Ok(())` 只表示运行请求已被任务计划程序接受，不等待引擎真的启动。
pub fn run() -> Result<(), TaskError> {
    let conn = connect().ok_or(TaskError::ServiceUnavailable)?;
    let task = conn
        .folder
        .GetTask(TASK_NAME)
        .map_err(|_| TaskError::Failed)?;
    // winsafe 0.0.29 的 `taskschd_IRegisteredTask` 未封装 `Run`；IRegisteredTask 是
    // dual 接口，走 winsafe 的安全 `IDispatch::invoke_method` 等价调用。
    task.invoke_method("Run", &[&w::Variant::default()])
        .map_err(|_| TaskError::Failed)?;
    Ok(())
}
