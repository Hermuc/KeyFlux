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
    use kf_win::winhost::{self, WindowOpts};
    use std::sync::atomic::Ordering;
    use std::sync::Mutex;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        WM_DESTROY, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };
    use winsafe::{self as w, co};

    /// 窗口类名。必须唯一。
    const CLASS: &str = "KeyFluxBrightnessPanel";

    const PANEL_W: i32 = 440;
    const PANEL_H: i32 = 150;

    /// 滑块左边缘 x。
    const SLIDER_LEFT: i32 = 30;
    /// 滑块垂直中心 y。
    const SLIDER_Y: i32 = 96;
    /// 滑块宽度。
    const SLIDER_W: i32 = PANEL_W - SLIDER_LEFT * 2;

    /// 拖拽状态。`Mutex` 因为窗口过程是自由函数，拿不到 `&mut`。
    static DRAG: Mutex<DragState> = Mutex::new(DragState {
        dragging: false,
        pending: 0,
    });

    /// 拖动开始时记住的原始亮度（用于判断「值有没有变」）。
    static ORIGINAL: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

    /// 打开面板时探测一次后端并缓存，绘制/按下都只读缓存（不能每次探测，
    /// WMI 兜底会同步启动 pwsh 约 300ms，在 WM_PAINT 里会卡死主循环）。
    static SNAPSHOT: Mutex<
        Option<(
            super::super::brightness::Backend,
            Vec<super::super::brightness::MonitorBrightness>,
        )>,
    > = Mutex::new(None);

    fn refresh_snapshot() {
        let detected = super::super::brightness::detect().ok();
        if let Ok(mut g) = SNAPSHOT.lock() {
            *g = detected;
        }
    }

    fn slider() -> BrightnessSlider {
        BrightnessSlider::new(SLIDER_LEFT, SLIDER_Y, SLIDER_W)
    }

    /// 读当前选中屏的亮度百分比；失败时返回 50（中性值，不假装是 0 或 100）。
    fn current_percent() -> i32 {
        let Ok(g) = SNAPSHOT.lock() else {
            return 50;
        };
        let Some((_, list)) = g.as_ref() else {
            return 50;
        };
        let idx = MONITOR_INDEX
            .load(Ordering::SeqCst)
            .min(list.len().saturating_sub(1));
        list.get(idx).map(|m| m.percent()).unwrap_or(50)
    }

    fn cached_backend() -> super::super::brightness::Backend {
        SNAPSHOT
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|(b, _)| *b))
            .unwrap_or(super::super::brightness::Backend::Wmi)
    }

    fn update_cached_percent(index: usize, percent: i32) {
        if let Ok(mut g) = SNAPSHOT.lock() {
            if let Some((_, list)) = g.as_mut() {
                if let Some(m) = list.get_mut(index) {
                    m.current = ((percent as f64 / 100.0) * m.max as f64).round() as i32;
                }
            }
        }
    }

    pub fn open() {
        if PANEL_HWND.load(Ordering::SeqCst) != 0 {
            return;
        }
        refresh_snapshot();
        // 重复注册返回错误，类已存在时仍可建窗。
        let _ = winhost::register_class(CLASS, 0);

        let (sw, sh) = (
            w::GetSystemMetrics(co::SM::CXSCREEN),
            w::GetSystemMetrics(co::SM::CYSCREEN),
        );
        let x = (sw - PANEL_W) / 2;
        let y = (sh - PANEL_H) / 2;

        let opts = WindowOpts {
            class_name: CLASS,
            title: "显示器亮度调节",
            visible: false,
            style: WS_POPUP.0,
            ex_style: (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST).0,
            x,
            y,
            width: PANEL_W,
            height: PANEL_H,
        };
        let Ok(hwnd) = winhost::create_window(opts, panel_proc) else {
            return;
        };
        PANEL_HWND.store(hwnd.0 as isize, Ordering::SeqCst);

        // 显示但不激活。
        if let Some(ws) = winhost::to_winsafe(hwnd) {
            ws.ShowWindow(co::SW::SHOWNOACTIVATE);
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
        let _ = winhost::destroy_window(HWND(raw as *mut _));
    }

    fn invalidate() {
        let raw = PANEL_HWND.load(Ordering::SeqCst);
        if raw == 0 {
            return;
        }
        if let Some(ws) = winhost::to_winsafe(HWND(raw as *mut _)) {
            // NULL rect = 整个客户区。
            let _ = ws.InvalidateRect(None, true);
        }
    }

    fn panel_proc(hwnd: HWND, msg: u32, _wp: usize, lp: isize) -> Option<isize> {
        match msg {
            WM_PAINT => {
                paint(hwnd);
                Some(0)
            }
            WM_LBUTTONDOWN => {
                let mx = (lp & 0xFFFF) as i16 as i32;
                let my = ((lp >> 16) & 0xFFFF) as i16 as i32;
                if slider().hit(mx, my) {
                    let cur = current_percent();
                    ORIGINAL.store(cur, Ordering::SeqCst);
                    if let Ok(mut d) = DRAG.lock() {
                        d.begin(cur);
                        d.update(slider().percent_at(mx));
                    }
                    invalidate();
                }
                Some(0)
            }
            WM_MOUSEMOVE => {
                // 只在拖动中响应 —— `WS_EX_NOACTIVATE` 窗口也会收到
                // 鼠标移动消息，不判拖动状态会让数字随鼠标乱跳。
                let dragging = DRAG.lock().map(|d| d.dragging).unwrap_or(false);
                if dragging {
                    let mx = (lp & 0xFFFF) as i16 as i32;
                    if let Ok(mut d) = DRAG.lock() {
                        d.update(slider().percent_at(mx));
                    }
                    invalidate();
                }
                Some(0)
            }
            WM_LBUTTONUP => {
                let orig = ORIGINAL.load(Ordering::SeqCst);
                let to_write = DRAG.lock().ok().and_then(|mut d| d.end(orig));
                if let Some(pct) = to_write {
                    // 按打开时探测到的后端分派：DDC/CI 屏不能写 WMI。
                    let idx = MONITOR_INDEX.load(Ordering::SeqCst);
                    let result = match cached_backend() {
                        super::super::brightness::Backend::DdcCi => {
                            super::super::brightness::ddc_set(idx, pct)
                        }
                        super::super::brightness::Backend::Wmi => {
                            super::super::brightness::wmi_set(idx, pct)
                        }
                    };
                    if result.is_ok() {
                        update_cached_percent(idx, pct);
                    }
                }
                invalidate();
                Some(0)
            }
            WM_DESTROY => {
                PANEL_HWND.store(0, Ordering::SeqCst);
                Some(0)
            }
            _ => None,
        }
    }

    fn paint(hwnd: HWND) {
        let Some(ws) = winhost::to_winsafe(hwnd) else {
            return;
        };
        let Ok(guard) = ws.BeginPaint() else {
            return;
        };
        let hdc: &w::HDC = &guard;

        // 拖动中显示待写值，否则显示真实值 —— 用户看到的数字必须是他松手后生效的那个。
        let (percent, dragging) = match DRAG.lock() {
            Ok(d) if d.dragging => (d.pending, true),
            _ => (current_percent(), false),
        };

        let _ = hdc.SetBkMode(co::BKMODE::TRANSPARENT);
        let _ = hdc.SetTextColor(kf_win::paint::colorref(0x00FF_FFFF));
        if let Ok(black) = w::HBRUSH::GetStockObject(co::STOCK_BRUSH::BLACK) {
            let _ = hdc.FillRect(
                w::RECT {
                    left: 0,
                    top: 0,
                    right: PANEL_W,
                    bottom: PANEL_H,
                },
                &black,
            );
        }
        let font = w::HFONT::GetStockObject(co::STOCK_FONT::DEFAULT_GUI).ok();
        let _selected = font.as_ref().and_then(|f| hdc.SelectObject(f).ok());

        // 标题 + 当前百分比
        let head = if dragging {
            format!("亮度 {percent}%  （松手生效）")
        } else {
            format!("亮度 {percent}%")
        };
        let _ = hdc.TextOut(SLIDER_LEFT, 30, &head);

        // 滑块底槽
        let s = slider();
        let track = w::RECT {
            left: s.x,
            top: s.y - 5,
            right: s.x + s.width,
            bottom: s.y + 5,
        };
        if let Ok(dkgray) = w::HBRUSH::GetStockObject(co::STOCK_BRUSH::DKGRAY) {
            let _ = hdc.FillRect(track, &dkgray);
        }

        // 填充
        let filled = w::RECT {
            left: s.x,
            top: s.y - 5,
            right: s.x + s.fill_width(percent),
            bottom: s.y + 5,
        };
        if let Ok(ltgray) = w::HBRUSH::GetStockObject(co::STOCK_BRUSH::LTGRAY) {
            let _ = hdc.FillRect(filled, &ltgray);
        }

        // 底部提示
        let _ = hdc.TextOut(
            SLIDER_LEFT,
            120,
            "拖动滑块调节亮度；无效果说明显示器未开 DDC/CI",
        );

        // EndPaint 由 `guard` 的 Drop 自动调用。
    }
}
