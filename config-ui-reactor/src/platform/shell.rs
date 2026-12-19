//! 用系统默认关联程序打开路径 —— `ShellExecuteW`（默认 `open` 动词）封装。
//!
//! 实际 FFI 由 [`kf_win::api::shell_execute_checked`] 统一封装。

use std::path::Path;

/// 用系统默认关联程序打开 `path`（文件或目录；**应为绝对路径**，解析归上层负责）。
/// 返回是否成功发起（ShellExecuteW 异步返回，不等目标程序退出）。
pub fn open_path(path: &Path) -> bool {
    let Some(target) = path.to_str() else {
        crate::devlog!("openPath: 路径非 UTF-16 可表示: {path:?}");
        return false;
    };
    let started = kf_win::api::shell_execute_checked(Some("open"), target, None, None);
    if !started {
        crate::devlog!(
            "openPath: 打开 {} 失败（ShellExecuteW 返回失败码）",
            path.display()
        );
        return false;
    }
    true
}
