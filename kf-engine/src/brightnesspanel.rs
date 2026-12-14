//! 亮度面板（T2-02）—— 自建的无焦点亮度滑块。
//!
//! # 对应 AHK
//!
//! `type2_system.ahk:45-47`：
//! ```ahk
//! BrightnessControl() {
//!   Run("KeyFlux.exe /script bin\ChangeBrightness.ahk")
//! }
//! ```
//!
//! 那个 `.ahk` 在提交 `336ab79` 被删除（连同 `WindowSpy.ahk` 等五个）。
//! 从 git 历史看，它是 440px 的多显示器面板：EDSF 调亮度、WR 切显示器、C 退出。
//!
//! # 与旧版的三处差异
//!
//! | 旧版 | 这里 | 理由 |
//! |---|---|---|
//! | 键盘 EDSF/WR/C | 鼠标拖滑块 | 面板是 `WS_EX_NOACTIVATE`，拿不到键盘焦点 |
//! | 每块屏一个图标并排 | 单块屏 + 「上一块/下一块」 | 单屏机器上并排是空的 |
//! | 拖动时实时写亮度 | **松手才写** | 见下 |
//!
//! # 🔴 为什么松手才写
//!
//! 实测（2026-11-29）：
//!
//! | 环节 | 耗时 |
//! |---|---|
//! | `WmiSetBrightness` 本身 | 104 ms |
//! | pwsh 进程启动 | 283 ms |
//! | 合计 | **~387 ms** |
//!
//! 拖动时按帧写入会让面板冻住：鼠标已经移到别处，亮度还在追赶几秒前的值。
//! 所以拖动中只更新屏幕数字，松手才真正写盘（见 `kf_core::brightness::DragState`）。
//!
//! # 三个窗口属性
//!
//! `WS_EX_NOACTIVATE`（不抢焦点）+ `WS_EX_TOOLWINDOW`（不进 Alt+Tab）
//! + `WS_EX_TOPMOST`（置顶），与音量面板一致。

use std::sync::atomic::{AtomicIsize, Ordering};

/// 面板窗口句柄（0 = 未创建）。
static PANEL_HWND: AtomicIsize = AtomicIsize::new(0);

/// 当前选中的显示器索引。
static MONITOR_INDEX: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// 面板是否当前可见。
pub fn is_open() -> bool {
    PANEL_HWND.load(Ordering::SeqCst) != 0
}

/// 打开面板；已打开则关闭（切换语义）。
pub fn toggle() -> bool {
    if is_open() {
        close();
        false
    } else {
        open();
        true
    }
}

#[cfg(windows)]
pub fn open() {
    imp::open();
}

#[cfg(windows)]
pub fn close() {
    imp::close();
}

#[cfg(not(windows))]
pub fn open() {}

#[cfg(not(windows))]
pub fn close() {}

#[cfg(windows)]
mod imp {
    use super::{MONITOR_INDEX, PANEL_HWND};
    use kf_core::brightness::{BrightnessSlider, DragState};
    use std::sync::atomic::Ordering;
    use std::sync::Mutex;
    use windows::core::w;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, EndPaint, FillRect, GetStockObject, SelectObject, SetBkMode, SetTextColor,
        TextOutW, BLACK_BRUSH, DEFAULT_GUI_FONT, DKGRAY_BRUSH, HBRUSH, LTGRAY_BRUSH, PAINTSTRUCT,
        TRANSPARENT,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, GetSystemMetrics, RegisterClassW,
        ShowWindow, SM_CXSCREEN, SM_CYSCREEN, SW_SHOWNOACTIVATE, WM_DESTROY, WM_LBUTTONDOWN,
        WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
        WS_EX_TOPMOST, WS_POPUP,
    };

    /// 窗口类名。必须唯一。
    const CLASS: windows::core::PCWSTR = w!("KeyFluxBrightnessPanel");

    const PANEL_W: i32 = 440;
    const PANEL_H: i32 = 150;

    /// 滑块左边缘 x。
    const SLIDER_LEFT: i32 = 30;
    /// 滑块垂直中心 y。
    const SLIDER_Y: i32 = 96;
    /// 滑块宽度。
    const SLIDER_W: i32 = PANEL_W - SLIDER_LEFT * 2;

    /// 拖拽状态。`Mutex` 因为窗口过程是 `extern "system"`，拿不到 `&mut`。
    static DRAG: Mutex<DragState> = Mutex::new(DragState {
        dragging: false,
        pending: 0,
    });

    /// 拖动开始时记住的原始亮度（用于判断「值有没有变」）。
    static ORIGINAL: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

    fn slider() -> BrightnessSlider {
        BrightnessSlider::new(SLIDER_LEFT, SLIDER_Y, SLIDER_W)
    }

    /// 读当前选中屏的亮度百分比；失败时返回 50（中性值，不假装是 0 或 100）。
    fn current_percent() -> i32 {
        match super::super::brightness::detect() {
            Ok((_, list)) => {
                let idx = MONITOR_INDEX
                    .load(Ordering::SeqCst)
                    .min(list.len().saturating_sub(1));
                list.get(idx).map(|m| m.percent()).unwrap_or(50)
            }
            Err(_) => 50,
        }
    }

    pub fn open() {
        if PANEL_HWND.load(Ordering::SeqCst) != 0 {
            return;
        }
        // SAFETY: 无参。
        let hinst = unsafe { GetModuleHandleW(None) }.unwrap_or_default();

        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        // SAFETY: wc 有效。重复注册返回 0，类已存在时仍可建窗。
        unsafe {
            RegisterClassW(&wc);
        }

        // SAFETY: 无参。
        let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
        let x = (sw - PANEL_W) / 2;
        let y = (sh - PANEL_H) / 2;

        // SAFETY: 参数均有效。
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                CLASS,
                w!("显示器亮度调节"),
                WS_POPUP,
                x,
                y,
                PANEL_W,
                PANEL_H,
                None,
                None,
                Some(hinst.into()),
                None,
            )
        };
        let Ok(hwnd) = hwnd else {
            return;
        };
        if hwnd.0.is_null() {
            return;
        }
        PANEL_HWND.store(hwnd.0 as isize, Ordering::SeqCst);

        // SAFETY: hwnd 有效。显示但不激活。
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
    }

    pub fn close() {
        let raw = PANEL_HWND.swap(0, Ordering::SeqCst);
        if raw == 0 {
            return;
        }
        // 关闭时取消未完成的拖动，避免写一个用户已经放弃的值。
        if let Ok(mut d) = DRAG.lock() {
            d.cancel();
        }
        // SAFETY: hwnd 来自本模块。
        unsafe {
            let _ = DestroyWindow(HWND(raw as *mut _));
        }
    }

    fn invalidate() {
        let raw = PANEL_HWND.load(Ordering::SeqCst);
        if raw == 0 {
            return;
        }
        use windows::Win32::Graphics::Gdi::InvalidateRect;
        // SAFETY: hwnd 有效；NULL rect = 整个客户区。
        unsafe {
            let _ = InvalidateRect(Some(HWND(raw as *mut _)), None, true);
        }
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_PAINT => {
                paint(hwnd);
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let mx = (lp.0 & 0xFFFF) as i16 as i32;
                let my = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
                if slider().hit(mx, my) {
                    let cur = current_percent();
                    ORIGINAL.store(cur, Ordering::SeqCst);
                    if let Ok(mut d) = DRAG.lock() {
                        d.begin(cur);
                        d.update(slider().percent_at(mx));
                    }
                    invalidate();
                }
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                // 只在拖动中响应 —— `WS_EX_NOACTIVATE` 窗口也会收到
                // 鼠标移动消息，不判拖动状态会让数字随鼠标乱跳。
                let dragging = DRAG.lock().map(|d| d.dragging).unwrap_or(false);
                if dragging {
                    let mx = (lp.0 & 0xFFFF) as i16 as i32;
                    if let Ok(mut d) = DRAG.lock() {
                        d.update(slider().percent_at(mx));
                    }
                    invalidate();
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let orig = ORIGINAL.load(Ordering::SeqCst);
                let to_write = DRAG.lock().ok().and_then(|mut d| d.end(orig));
                if let Some(pct) = to_write {
                    // 🔴 这里会阻塞 ~387ms（pwsh + WMI）。
                    //    放在松手后而不是拖动中，就是为了只付一次代价。
                    let idx = MONITOR_INDEX.load(Ordering::SeqCst);
                    let _ = super::super::brightness::wmi_set(idx, pct);
                }
                invalidate();
                LRESULT(0)
            }
            WM_DESTROY => {
                PANEL_HWND.store(0, Ordering::SeqCst);
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
        }
    }

    fn paint(hwnd: HWND) {
        let mut ps = PAINTSTRUCT::default();
        // SAFETY: ps 可写；hwnd 有效。
        let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
        if hdc.is_invalid() {
            return;
        }

        // 拖动中显示待写值，否则显示真实值 —— 用户看到的数字必须是他松手后生效的那个。
        let (percent, dragging) = match DRAG.lock() {
            Ok(d) if d.dragging => (d.pending, true),
            _ => (current_percent(), false),
        };

        // SAFETY: hdc 在 EndPaint 前有效。
        unsafe {
            let _ = SetBkMode(hdc, TRANSPARENT);
            let _ = SetTextColor(hdc, windows::Win32::Foundation::COLORREF(0x00FF_FFFF));
            let _ = FillRect(
                hdc,
                &RECT {
                    left: 0,
                    top: 0,
                    right: PANEL_W,
                    bottom: PANEL_H,
                },
                HBRUSH(GetStockObject(BLACK_BRUSH).0),
            );
            let _ = SelectObject(hdc, GetStockObject(DEFAULT_GUI_FONT));

            // 标题 + 当前百分比
            let head = if dragging {
                format!("亮度 {percent}%  （松手生效）")
            } else {
                format!("亮度 {percent}%")
            };
            let hw: Vec<u16> = head.encode_utf16().chain(std::iter::once(0)).collect();
            let _ = TextOutW(hdc, SLIDER_LEFT, 30, &hw[..hw.len() - 1]);

            // 滑块底槽
            let s = slider();
            let track = RECT {
                left: s.x,
                top: s.y - 5,
                right: s.x + s.width,
                bottom: s.y + 5,
            };
            let _ = FillRect(hdc, &track, HBRUSH(GetStockObject(DKGRAY_BRUSH).0));

            // 填充
            let filled = RECT {
                left: s.x,
                top: s.y - 5,
                right: s.x + s.fill_width(percent),
                bottom: s.y + 5,
            };
            let _ = FillRect(hdc, &filled, HBRUSH(GetStockObject(LTGRAY_BRUSH).0));

            // 底部提示
            let hint: Vec<u16> = "拖动滑块调节亮度；无效果说明显示器未开 DDC/CI"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let _ = TextOutW(hdc, SLIDER_LEFT, 120, &hint[..hint.len() - 1]);
        }

        // SAFETY: 与 BeginPaint 配对。
        unsafe {
            let _ = EndPaint(hwnd, &ps);
        }
    }
}
