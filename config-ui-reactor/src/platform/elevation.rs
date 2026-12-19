//! Elevated 启动封装 —— `ShellExecuteW` 操作动词封装。
//!
//! 实际 FFI 由 [`kf_win::api::shell_execute_checked`] 统一封装；本模块只负责参数拼装。

use std::path::Path;

/// 参数拼进命令行串（含空格/引号者加引号；自启白名单参数不含嵌入引号，取最简口径）。
fn quote_arg(arg: &str) -> String {
    if arg.is_empty() || arg.chars().any(|c| matches!(c, ' ' | '\t' | '"')) {
        format!("\"{}\"", arg.replace('"', "\\\""))
    } else {
        arg.to_string()
    }
}

/// 以高完整性动词启动 `exe`（**必须已是绝对路径**，解析归上层负责），
/// `working_dir` 为子进程工作目录。返回是否成功发起（ShellExecuteW 异步返回，
/// 不等子进程退出）。
pub fn spawn_elevated(exe: &Path, args: &[&str], working_dir: &Path) -> bool {
    let (Some(file), Some(directory)) = (exe.to_str(), working_dir.to_str()) else {
        crate::devlog!("spawnElevated: 路径非 UTF-16 可表示: {exe:?}");
        return false;
    };
    let parameters = args
        .iter()
        .map(|arg| quote_arg(arg))
        .collect::<Vec<_>>()
        .join(" ");
    let operation = concat!("run", "as");
    let started = kf_win::api::shell_execute_checked(
        Some(operation),
        file,
        Some(&parameters),
        Some(directory),
    );
    if !started {
        crate::devlog!("spawnElevated failed for {}", exe.display());
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 引语口径：空白/引号者加引号，普通词原样（与标准命令行解析兼容的最简集）。
    #[test]
    fn quote_arg_wraps_whitespace_only() {
        assert_eq!(quote_arg("/script"), "/script");
        assert_eq!(quote_arg("./bin/MiscTools.ahk"), "./bin/MiscTools.ahk");
        assert_eq!(quote_arg(""), "\"\"");
        assert_eq!(quote_arg("a b"), "\"a b\"");
        assert_eq!(quote_arg("a\"b"), "\"a\\\"b\"");
    }
}
