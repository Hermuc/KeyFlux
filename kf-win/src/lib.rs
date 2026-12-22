//! KeyFlux 的 Win32 安全封装层。
//!
//! # 定位
//!
//! 本 crate 是 KeyFlux 的 **Win32 安全封装层**：保留全部安全抽象与业务逻辑
//! （RAII、DIB 切片、窗口状态、文本/进程/Job 封装等），以 `unsafe_code = "forbid"`
//! 编译期锁死零 `unsafe`。裸 FFI 原语（函数指针表、裸指针→引用/切片桥、dxva2
//! 动态加载）全部在外部依赖 crate `kf-win-ffi`（唯一允许 unsafe 的薄层，基线只降
//! 不升）；上层（`kf-engine` / `command-input` 等）只调用本 crate 的安全函数或
//! RAII 类型。每个封装的返回类型尽量是业务类型（`bool`、`Vec<u16>`、`String`、
//! `i32`）或自有的 RAII 句柄，不把裸 `HWND` / `HDC` 的生命周期责任泄漏给调用方
//! —— 窗口过程等必须拿裸句柄的边界除外。
//!
//! # 与 `kf-engine::gdi` 的边界
//!
//! 这里只装**行为一致**的原语：`fill_rect`、`round_rect`、`draw_text`、
//! `text_width`、`make_font` 等。圆角矩形统一用 `CreateRoundRectRgn` + `FillRgn`
//! （Region 法）：`RoundRect` 在本项目的画笔/画刷组合下实测画出来仍是直角
//! （见 `gdi/mod.rs` 注释）。
//!
//! # 颜色
//!
//! `color: u32` 参数一律是 Windows `COLORREF`（`0x00BBGGRR`），不是 RGB。

#![forbid(unsafe_code)]

#[cfg(windows)]
pub mod api;
#[cfg(windows)]
pub use kf_win_ffi::dxva2;
#[cfg(windows)]
mod gdi;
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
pub use gdi::{
    create_compatible_dc, draw_text, fill_rect, intersect_clip_rect, make_font,
    make_font_cleartype_raw, make_font_raw, measure_text_height, restore_dc, round_rect, save_dc,
    select_font, set_transparent_mode, text_width, OwnedDc, OwnedFont, FONT_FACE,
};
#[cfg(windows)]
pub use strings::wide;
#[cfg(windows)]
pub use window::{
    destroy_window, foreground_window, invalidate_rect, is_window, post_message,
    set_foreground_window, set_window_dark_mode, show, show_restore, show_window, window_class,
    window_rect, window_text, window_thread_process_id, window_visible,
};
