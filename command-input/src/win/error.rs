//! R29: 初始化失败显式化 —— 几何/DPI、COM、渲染设备、动画等核心初始化失败时
//! 弹原版格式错误框并**立即终止** (错误分支无正常返回路径, spec.md:141);
//! 例外按各自条目: 音效缺失 → 静默 (R24), 皮肤损坏 → 默认回落 (R27)。
//!
//! 格式串复刻原版断言宏 @0x1BC40:
//! `Error: {msg}\n\nHRESULT: {:#X}\n\nCode: {}\n\nFile: {}\n\nLine: {}`

use kf_win::winsafe::{self as w, co, prelude::Handle};

/// 弹错误详情框并终止进程 (永不返回)。`file`/`line` 由调用方传 `file!()`/`line!()`。
pub fn fatal(file: &str, line: u32, message: &str, hresult: u32) -> ! {
    let text = format!(
        "Error: {message}\n\nHRESULT: {hresult:#X}\n\nCode: {}\n\nFile: {file}\n\nLine: {line}",
        hresult as i32
    );
    kf_log::log_error!(
        target: "command-input/fatal",
        "Error: {message}\nHRESULT: {hresult:#X}\nCode: {}\nFile: {file}\nLine: {line}",
        hresult as i32
    );
    kf_log::flush();
    let _ = w::HWND::NULL.MessageBox(
        &text,
        "KeyFlux-CommandInput",
        co::MB::OK | co::MB::ICONERROR,
    );
    std::process::exit(1);
}
