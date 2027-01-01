//! KeyFlux 的 Win32 安全封装层。
//!
//! # 定位
//!
//! 本 crate 是 KeyFlux 的 **Win32 安全封装层**：全部 Win32 调用经 winsafe /
//! windows-window / win-win 及必要安全 crate（rfd / clipboard-win / image /
//! win32job / tokio 命名管道等）完成，本 crate 以 `unsafe_code = "forbid"`
//! 编译期锁死零 `unsafe`。
//!
//! # 颜色
//!
//! `color: u32` 参数一律是 Windows `COLORREF`（`0x00BBGGRR`），不是 RGB。

#![forbid(unsafe_code)]

/// 计划任务名 —— launcher、设置面板与安装脚本的同一真源。
pub const TASK_NAME: &str = "KeyFlux";

#[cfg(windows)]
pub mod api;
#[cfg(windows)]
pub use winsafe;
#[cfg(windows)]
pub mod clipboard;
#[cfg(windows)]
pub mod hook;
#[cfg(windows)]
pub mod input;
#[cfg(windows)]
pub mod knownfolder;
#[cfg(windows)]
pub mod paint;
#[cfg(windows)]
pub mod piliplus;
#[cfg(windows)]
pub mod regkey;
#[cfg(windows)]
pub mod shortcut;
#[cfg(windows)]
pub mod state;
#[cfg(windows)]
mod strings;
#[cfg(windows)]
mod window;
#[cfg(windows)]
pub mod winhost;

#[cfg(windows)]
pub use paint::FONT_FACE;
#[cfg(windows)]
pub use strings::wide;
#[cfg(windows)]
pub use window::{
    destroy_window, foreground_window, invalidate_rect, is_window, message_box_error,
    set_foreground_window, set_window_dark_mode, show, show_restore, show_window, window_class,
    window_rect, window_text, window_thread_process_id, window_visible,
};
