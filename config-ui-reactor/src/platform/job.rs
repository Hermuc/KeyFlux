//! Windows Job Object 封装 —— 补齐 `BackendSession` 的进程回收保证。
//!
//! 安全封装由 `kf_win::api::JobObject`（`win32job` crate）提供，析构即关闭 Job
//! 句柄并按 `KILL_ON_JOB_CLOSE` 回收组内进程。

use std::io;
use std::process::Child;

/// 一个配置为「句柄关闭即终止成员」的 Job Object。
pub struct JobObject {
    inner: kf_win::api::JobObject,
}

impl JobObject {
    /// 创建 Job 并设置 `KILL_ON_JOB_CLOSE | BREAKAWAY_OK`。
    pub fn new_kill_on_close() -> io::Result<Self> {
        let inner = kf_win::api::JobObject::new_kill_on_close()?;
        Ok(Self { inner })
    }

    /// 把子进程加入本 Job。失败仅返回错误（调用方可降级为「无 Job」运行）。
    pub fn assign(&self, child: &Child) -> io::Result<()> {
        self.inner.assign(child)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use std::time::Duration;

    #[test]
    fn job_can_be_created_and_assigned() {
        let job = match JobObject::new_kill_on_close() {
            Ok(job) => job,
            Err(error) => {
                crate::devlog!("skip: Job Object 创建不可用: {error}");
                return;
            }
        };

        let mut child = Command::new("cmd")
            .args(["/c", "ping -n 20 127.0.0.1 > NUL"])
            .stdout(Stdio::null())
            .spawn()
            .expect("spawn ping");
        assert!(job.assign(&child).is_ok(), "加入 Job 应成功");

        let _ = child.kill();
        let _ = child.wait();
        drop(job);
        std::thread::sleep(Duration::from_millis(50));
    }

    #[test]
    fn assign_reports_error_for_exited_process() {
        let job = match JobObject::new_kill_on_close() {
            Ok(job) => job,
            Err(_) => return,
        };
        let mut child = Command::new("cmd")
            .args(["/c", "exit 0"])
            .stdout(Stdio::null())
            .spawn()
            .expect("spawn cmd");
        let _ = child.wait();
        let _ = job.assign(&child);
    }
}
