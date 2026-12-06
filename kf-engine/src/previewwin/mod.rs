//! 文件预览：自建独立窗口。
//!
//! # 为什么不再用 QuickLook（2026-12-06 用户决定）
//!
//! 旧方案把预览交给外部 QuickLook，遇到三个无法在外部解决的缺陷
//! （详见 `docs/PREVIEW-DEFECT-AND-FIX.md`）：
//!
//! 1. 位置被 QuickLook 的 `PositionWindow` 覆盖；
//! 2. 防抖 900ms 导致有效率仅 6.6%；
//! 3. `Switch` 换内容后必然漂移（R 分支重算）。
//!
//! 自建窗由我们自己 `SetWindowPos`，三个问题从根上消失。
//!
//! # 分层
//!
//! | 文件 | 职责 | 碰 Win32 |
//! |---|---|---|
//! | `model.rs` | 内容枚举 | 否 |
//! | `theme.rs` | 配色 | 是（读注册表） |
//! | `layout.rs` | 几何纯函数 | 否 |
//! | `content.rs` | 读文件/列目录 | 是（文件系统） |
//! | `wic.rs` | 图片解码 | 是（COM） |
//! | `paint.rs` | GDI 绘制 | 是 |
//! | `handler.rs` | 系统预览处理器 | 是（COM） |
//! | `window.rs` | 窗口与消息循环 | 是 |
//!
//! 纯逻辑判定在 `kf_core::preview`（零 Win32，可跨平台单测）。

pub mod content;
pub mod handler;
pub mod layout;
pub mod model;
pub mod paint;
pub mod theme;
pub mod wic;
pub mod window;

/// 显示或更新预览（供引擎与插件桥调用）。
pub fn preview(path: &str, is_folder: bool) {
    let box_rect =
        crate::commandbox::command_box_rect().map(|r| (r.left, r.top, r.right, r.bottom));
    window::show_or_update(path, is_folder, box_rect);
}

/// 关闭预览窗。
pub fn close() {
    window::close();
}

/// 预览窗是否可见。
pub fn is_visible() -> bool {
    window::is_visible()
}

/// 钩子侧按键处理（见 `window::hook_key`）。
///
/// 返回 `true` = 已消费，调用方应吞掉该键。
pub fn hook_key(vk: u16, down: bool) -> bool {
    window::hook_key(vk, down)
}
