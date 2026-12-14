//! GDI 绘制原语（跨窗口共享）。
//!
//! # 这个模块只装什么
//!
//! 只装**参数与行为完全一致**的原语。当前只有一个：`fill_rect`。
//!
//! # 为什么不把 `round_rect` 也放进来（重要）
//!
//! 两个窗口各有一份 `round_rect`，但**实现不同、行为不同**：
//!
//! | 模块 | 实现 | 依据 |
//! |---|---|---|
//! | `translatewin/paint.rs:40` | `RoundRect`（画笔 + 画刷） | 在该窗口的绘制顺序下圆角正常（截图验证） |
//! | `clipwin/paint.rs:42` | `CreateRoundRectRgn` + `FillRgn`（区域法） | 注释原文：「实测 RoundRect 在本项目的画笔/画刷组合下**画出来仍是直角**（6 倍放大确认）」 |
//!
//! 把它们合并成一个函数，必然要给某个调用方塞一个「我这不需要」的参数，
//! 或者悄悄改掉一个窗口的渲染结果 —— 那是**假抽象**，比重复更糟。
//! 什么时候两者真的需要同一套圆角，什么时候再合并。
//!
//! # 🔴 颜色是 COLORREF，不是 RGB
//!
//! `color: u32` 参数是 **Windows `COLORREF` 格式（0x00BBGGRR）**。
//!
//! 证据：`translatewin/theme.rs:32` 的 `accent: 0x00DE6000` ——
//! 按 COLORREF 读是 `#0060DE`（方案记录的用户偏好中蓝），
//! 按 RGB 读会变成橙色。
//!
//! 本模块**刻意不提供 rgb() 转换函数**：一旦提供，就会有人以为参数是 RGB
//! 而传入 `0xFF0000`，结果画出蓝色。宁可让调用方自己写 `COLORREF(x)`，
//! 那个类型名本身就是提醒。
//!
//! # 与 `kf_core` 的边界
//!
//! 这里全是 Win32 GDI 调用，所以属 `kf-engine`，不进 `kf-core`
//! （后者要保持「不碰 Win32、任意平台可测」）。

use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::{CreateSolidBrush, DeleteObject, FillRect, HDC};

/// 用纯色填充一个矩形（无边框）。
///
/// `color` 必须是 `COLORREF`（见模块头注释）。
///
/// # Safety
/// `hdc` 必须是有效的设备上下文。
pub unsafe fn fill_rect(hdc: HDC, l: i32, t: i32, r: i32, b: i32, color: u32) {
    let brush = unsafe { CreateSolidBrush(COLORREF(color)) };
    let rc = RECT {
        left: l,
        top: t,
        right: r,
        bottom: b,
    };
    unsafe {
        FillRect(hdc, &rc, brush);
        let _ = DeleteObject(brush.into());
    }
}

#[cfg(test)]
mod tests {
    /// 🔴 守护「颜色是 COLORREF 不是 RGB」这条约定。
    ///
    /// 这条测试不测代码，测的是**主题常量与解释方式的对应关系**。
    /// 如果有人把 theme.rs 的 accent 改成 0x0060DE（RGB 写法），
    /// 界面上的强调色就会从蓝变成橙 —— 这个断言会立刻失败。
    #[test]
    fn theme_accent_is_coloref_not_rgb() {
        // 🔴 必须读**生产常量**，不能写字面量。
        //
        // 第一版这条测试是 `let v = 0x00DE_6000; 拆开断言` —— 那是同义反复：
        // 把 theme.rs 里的 accent 改成 RGB 写法 0x0060DE，测试照样通过，
        // 而界面会从蓝变橙。读真常量才守得住。
        let v = crate::translatewin::theme::LIGHT.accent;

        // COLORREF 是 0x00BBGGRR
        let b = (v >> 16) & 0xFF;
        let g = (v >> 8) & 0xFF;
        let r = v & 0xFF;
        assert_eq!(
            (r, g, b),
            (0x00, 0x60, 0xDE),
            "LIGHT.accent 按 COLORREF 应是 #0060DE 中蓝；若变成橙色说明有人按 RGB 写了它"
        );
    }
}
