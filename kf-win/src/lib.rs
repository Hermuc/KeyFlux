//! KeyFlux 的 Win32 安全封装层。
//!
//! # 定位
//!
//! 所有 `windows` crate 的 `unsafe` 调用集中在本 crate；上层（`kf-engine` /
//! `command-input`）只调用 safe 函数或 RAII 类型。每个封装的返回类型尽量是
//! 业务类型（`bool`、`Vec<u16>`、`String`、`i32`）或自有的 RAII 句柄，不把
//! 裸 `HWND` / `HDC` 的生命周期责任泄漏给调用方 —— 窗口过程等必须拿裸句柄的
//! 边界除外。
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

#![forbid(unsafe_op_in_unsafe_fn)]

#[cfg(windows)]
pub mod api;
#[cfg(windows)]
mod gdi;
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
    set_foreground_window, show, show_restore, show_window, window_class, window_rect, window_text,
    window_thread_process_id, window_visible,
};
