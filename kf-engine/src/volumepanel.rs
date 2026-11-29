//! 音量面板（T2-01）—— Core Audio 自建的无焦点混音器。
//!
//! # 对应 AHK
//!
//! `type2_system.ahk:36-43`：
//! ```ahk
//! SoundControl() {
//!   wnd := WinExist("A")
//!   if wnd {
//!     ActivateOrRun(, "bin\SoundControl.exe", "PreviousWindow " wnd)
//!   } else {
//!     ActivateOrRun(, "bin\SoundControl.exe")
//!   }
//! }
//! ```
//!
//! AHK 拉起的是第三方 `SoundControl.exe`（623 KB 预编译 .NET GUI，无源码）。
//! 这里改成自建，理由见 `kf_core::sysaction` 的模块文档：
//! 「AHK 退场」要求不依赖无源码的二进制。
//!
//! # 三个必须照抄的窗口属性
//!
//! | 属性 | 为什么 |
//! |---|---|
//! | `WS_EX_NOACTIVATE` | 点面板不抢焦点。用户是在别的窗口里按热键调音量，焦点不能被偷走 |
//! | `WS_EX_TOOLWINDOW` | 不出现在 Alt+Tab 与任务栏 |
//! | `WS_EX_TOPMOST` | 置顶，否则被正在用的窗口盖住 |
//!
//! `SW_SHOWNOACTIVATE` 同理 —— 显示但不激活。
//!
//! # 为什么是「点一次开、再点一次关」
//!
//! AHK 的 `SoundControl.exe` 是常驻窗口，再按热键会把它前置。
//! 自建版做成**切换**：面板已开时再按就关掉。
//! 这样用户不用去点关闭按钮 —— 而面板不抢焦点，
//! 用户本来也没法用 Alt+F4 关它。

use std::sync::atomic::{AtomicIsize, Ordering};

/// 面板窗口句柄（0 = 未创建）。
static PANEL_HWND: AtomicIsize = AtomicIsize::new(0);

/// 面板是否当前可见。
pub fn is_open() -> bool {
    PANEL_HWND.load(Ordering::SeqCst) != 0
}

/// 打开面板；已打开则关闭（切换语义）。
///
/// 返回操作后的可见状态。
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
    use super::PANEL_HWND;
    use std::sync::atomic::Ordering;
    use windows::core::w;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, EndPaint, GetStockObject, SelectObject, SetBkMode, SetTextColor, TextOutW,
        BLACK_BRUSH, DEFAULT_GUI_FONT, HBRUSH, PAINTSTRUCT, TRANSPARENT,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, GetSystemMetrics, RegisterClassW,
        ShowWindow, SM_CXSCREEN, SM_CYSCREEN, SW_SHOWNOACTIVATE, WM_DESTROY, WM_LBUTTONDBLCLK,
        WM_LBUTTONDOWN, WM_PAINT, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
        WS_POPUP,
    };

    /// 窗口类名。必须唯一，撞名会让 `RegisterClassW` 失败。
    const CLASS: windows::core::PCWSTR = w!("KeyFluxVolumePanel");

    /// 面板尺寸（像素）。
    ///
    /// 宽度取 380：够放下「msedge.exe  45%」这样的行；
    /// 高度按最多 6 个会话算（6×48 + 标题 40 + 边距）。
    const PANEL_W: i32 = 380;
    const PANEL_H: i32 = 340;

    /// 最多显示几行。超出部分不显示 —— 混音器里通常 3~5 个会话，
    /// 6 行已经够；再多会把面板撑出屏幕。
    const MAX_ROWS: usize = 6;

    /// 每行高度。
    const ROW_H: i32 = 44;

    /// 第一行顶部 y（标题下方）。
    const ROW_TOP: i32 = 56;

    /// 滑块左边缘 x。
    const SLIDER_LEFT: i32 = 20;

    /// 滑块宽度。
    const SLIDER_W: i32 = PANEL_W - SLIDER_LEFT * 2;

    pub fn open() {
        if PANEL_HWND.load(Ordering::SeqCst) != 0 {
            return;
        }

        // SAFETY: 无参调用；失败返回 NULL 由下面判。
        let hinst = unsafe { GetModuleHandleW(None) }.unwrap_or_default();

        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        // SAFETY: wc 在调用期间有效。重复注册返回 0，但类已存在时仍可建窗。
        unsafe {
            RegisterClassW(&wc);
        }

        // 定位到屏幕右下角（系统音量面板的位置），留 24px 边距。
        // SAFETY: 两个 GetSystemMetrics 无参。
        let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
        let x = sw - PANEL_W - 24;
        let y = sh - PANEL_H - 80;

        // SAFETY: 所有参数在本调用内有效。
        // 本版本的 `CreateWindowExW` 返回 `Result<HWND>`，失败即 `Err`。
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                CLASS,
                w!("音量"),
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

        // SAFETY: hwnd 有效。`SW_SHOWNOACTIVATE` 显示但不激活。
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
    }

    pub fn close() {
        let raw = PANEL_HWND.swap(0, Ordering::SeqCst);
        if raw == 0 {
            return;
        }
        let hwnd = HWND(raw as *mut _);
        // SAFETY: hwnd 来自本模块的 CreateWindowExW。
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_PAINT => {
                paint(hwnd);
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                // 点面板里的某一行滑块 ⇒ 按 x 位置设音量。
                on_click(lp, false);
                LRESULT(0)
            }
            WM_LBUTTONDBLCLK => {
                // 双击某一行 ⇒ 切换该会话静音。
                //
                // 双击而不是单击：单击已经用于「定位音量」，
                // 若单击同时切静音，拖滑块时会不停开关静音。
                on_click(lp, true);
                LRESULT(0)
            }
            WM_DESTROY => {
                PANEL_HWND.store(0, Ordering::SeqCst);
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
        }
    }

    /// 滑块矩形：行号 → 几何。
    ///
    /// 与 `paint` 里的布局必须一致 —— 两处都从 `ROW_H` 与 `SLIDER_LEFT` 算，
    /// 不各自硬编码数字。
    fn slider_geom(row: usize) -> kf_core::audiosession::SliderGeom {
        kf_core::audiosession::SliderGeom::new(
            SLIDER_LEFT,
            ROW_TOP + row as i32 * ROW_H + 22,
            SLIDER_W,
        )
    }

    /// 处理鼠标左键：找到被点的那一行，按 x 换算音量。
    ///
    /// `lp` 的低 16 位是 x、高 16 位是 y（客户区坐标）。
    fn on_click(lp: LPARAM, toggle_mute: bool) {
        let x = (lp.0 & 0xFFFF) as i16 as i32;
        let y = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;

        for row in 0..MAX_ROWS {
            let g = slider_geom(row);
            if g.hit(x, y) {
                // 索引与 `paint` 用同一个排序 ⇒ 行的序号就是会话索引。
                if toggle_mute {
                    // 先读当前静音状态再取反 —— 面板不缓存状态，
                    // 缓存会在用户用系统混音器改过之后变成陈旧值。
                    if let Ok(list) = super::super::audio::enumerate_sessions() {
                        if let Some(s) = kf_core::audiosession::order_for_panel(&list).get(row) {
                            let _ = super::super::audio::set_session_mute(row, !s.muted);
                        }
                    }
                } else {
                    let v = kf_core::audiosession::quantize_volume(g.volume_at(x));
                    let _ = super::super::audio::set_session_volume(row, v);
                }
                invalidate();
                return;
            }
        }
    }

    /// 让面板重绘。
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

    /// 绘制面板内容。
    ///
    /// # 必须 `BeginPaint`/`EndPaint`
    ///
    /// 只用 `GetDC` 的话更新区域永远不被清空 ⇒ `WM_PAINT` 无限重发 ⇒
    /// 面板卡死。这是 Win32 的固定要求。
    fn paint(hwnd: HWND) {
        let mut ps = PAINTSTRUCT::default();
        // SAFETY: ps 可写；hwnd 有效。
        let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
        if hdc.is_invalid() {
            return;
        }

        // SAFETY: hdc 来自 BeginPaint，在 EndPaint 前有效。
        unsafe {
            let _ = SetBkMode(hdc, TRANSPARENT);
            let _ = SetTextColor(hdc, windows::Win32::Foundation::COLORREF(0x00FF_FFFF));
            let brush = HBRUSH(GetStockObject(BLACK_BRUSH).0);
            let _ = windows::Win32::Graphics::Gdi::FillRect(
                hdc,
                &windows::Win32::Foundation::RECT {
                    left: 0,
                    top: 0,
                    right: PANEL_W,
                    bottom: PANEL_H,
                },
                brush,
            );
            let font = GetStockObject(DEFAULT_GUI_FONT);
            let _ = SelectObject(hdc, font);

            // 标题
            let title: Vec<u16> = "音量".encode_utf16().chain(std::iter::once(0)).collect();
            let _ = TextOutW(hdc, 20, 14, &title[..title.len() - 1]);

            // 会话列表
            match super::super::audio::enumerate_sessions() {
                Ok(list) => {
                    for (row, s) in kf_core::audiosession::order_for_panel(&list)
                        .iter()
                        .take(MAX_ROWS)
                        .enumerate()
                    {
                        let y = ROW_TOP + row as i32 * ROW_H;
                        let name = if s.is_system() {
                            "系统声音".to_string()
                        } else {
                            let n = super::super::audio::process_name_of(s.pid);
                            if n.is_empty() {
                                format!("pid {}", s.pid)
                            } else {
                                n
                            }
                        };
                        let mute = if s.muted { " [静音]" } else { "" };
                        let line = format!("{name}  {}%{mute}", s.volume_percent());
                        let w: Vec<u16> = line.encode_utf16().chain(std::iter::once(0)).collect();
                        let _ = TextOutW(hdc, SLIDER_LEFT, y, &w[..w.len() - 1]);

                        // 滑块：底槽 + 填充。用 `SliderGeom` 算宽度，
                        // 与 `on_click` 的命中判定共用同一份几何。
                        let g = slider_geom(row);
                        let track = windows::Win32::Foundation::RECT {
                            left: g.x,
                            top: g.y - 4,
                            right: g.x + g.width,
                            bottom: g.y + 4,
                        };
                        let _ = windows::Win32::Graphics::Gdi::FillRect(
                            hdc,
                            &track,
                            HBRUSH(GetStockObject(windows::Win32::Graphics::Gdi::DKGRAY_BRUSH).0),
                        );
                        let filled = windows::Win32::Foundation::RECT {
                            left: g.x,
                            top: g.y - 4,
                            right: g.x + g.fill_width(s.volume),
                            bottom: g.y + 4,
                        };
                        let _ = windows::Win32::Graphics::Gdi::FillRect(
                            hdc,
                            &filled,
                            HBRUSH(GetStockObject(windows::Win32::Graphics::Gdi::LTGRAY_BRUSH).0),
                        );
                    }
                }
                Err(e) => {
                    let line = format!("读取音频会话失败: {e}");
                    let w: Vec<u16> = line.encode_utf16().chain(std::iter::once(0)).collect();
                    let _ = TextOutW(hdc, SLIDER_LEFT, ROW_TOP, &w[..w.len() - 1]);
                }
            }
        }

        // SAFETY: 与 BeginPaint 配对。
        unsafe {
            let _ = EndPaint(hwnd, &ps);
        }
    }
}
