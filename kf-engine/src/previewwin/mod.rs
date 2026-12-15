//! 文件预览：自建独立窗口。
//!
//! # 为什么是自建窗而不是外部程序
//!
//! 窗口位置、内容渲染、生命周期全部由引擎掌握，不依赖第三方程序的行为。
//! 外部方案的教训见 `docs/PREVIEW-DEFECT-AND-FIX.md`（历史记录）。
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
///
/// # 返回
///
/// `true` = 已弹出预览；`false` = 该目标不值得预览，**没有弹窗**。
///
/// # 为什么在这里设门
///
/// 搜索结果的 `path` 不保证是文件 —— `ms-settings:`、`shell:`、
/// `steam://`、URL、裸命令、不存在的路径都会传进来（实测全部会弹窗）。
///
/// 门必须设在**弹窗之前**：弹出来再说「不支持」本身就是干扰，
/// 用户要的是「别弹」。
///
/// # 三道判据（全部在弹窗**之前**）
///
/// 1. `looks_like_fs_path` —— 纯字符串，排除协议/虚拟命名空间/相对路径
/// 2. 文件系统上真实存在
/// 3. **扩展名在常见白名单内**（`classify` 不给 `None`）
///
/// 第 3 道是用户 2026-12-06 的要求：「预览窗口应仅在常见的扩展名时才出现」。
/// 没有它的话，`.xyz` / `.db` / `.bin` 会弹出窗口然后显示一句
/// 「系统未注册处理器」—— 那正是要避免的无意义干扰。
pub fn preview(path: &str, is_folder: bool) -> bool {
    if !kf_core::preview::looks_like_fs_path(path) {
        kf_log::try_log_owned(
            kf_log::Level::Debug,
            module_path!(),
            format!("  · [preview skip] 非文件系统路径: {path}"),
        );
        return false;
    }
    let p = std::path::Path::new(path);
    if !p.exists() {
        kf_log::try_log_owned(
            kf_log::Level::Debug,
            module_path!(),
            format!("  · [preview skip] 路径不存在: {path}"),
        );
        return false;
    }
    // 罕见/未知扩展名不预览（classify 返回 None）
    let kind = kf_core::preview::classify(path, is_folder);
    if kind == kf_core::preview::PreviewKind::None {
        kf_log::try_log_owned(
            kf_log::Level::Debug,
            module_path!(),
            format!("  · [preview skip] 非常见格式，不预览: {path}"),
        );
        return false;
    }

    let box_rect =
        crate::commandbox::command_box_rect().map(|r| (r.left, r.top, r.right, r.bottom));
    window::show_or_update(path, is_folder, box_rect);
    true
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
