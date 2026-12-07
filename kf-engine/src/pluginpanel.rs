//! 插件长文本面板（`kf.ui.panel`）。
//!
//! # 解决什么问题
//!
//! 插件原来只有两种输出：`kf.ui.tip` 一行提示、`kf.suggest` 候选列表。
//! 想展示一段**长文本**（译文、摘要、日志片段）没有地方放 —— 这是
//! 「三条插件层限制」里的最后一条。
//!
//! # 为什么不复用 `translatewin`
//!
//! `translatewin` 的 `paint(hdc, ui: &model::Ui, …)` 里 `Ui` 是**翻译专用**结构
//! （original / translated / provider / retranslate / copied_until…）。
//! 让插件用它，等于把翻译的业务字段暴露给插件 —— 加一个字段就要考虑插件兼容。
//!
//! 所以这里用**中立模型** `Panel`（标题 + 正文），绘制也自己实现。
//! 共享的只有 `crate::gdi::fill_rect` 这一个真正通用的原语。
//!
//! # 线程模型
//!
//! 与 `tiptqueue` / `selection_capture` 同构：Lua 只把面板数据投进队列，
//! 主循环取走后开独立线程建窗口。Lua 回调拿不到 `HWND`，也不需要。
//!
//! # 当前能力边界（有意的最小实现）
//!
//! - 只有「标题 + 正文」，**没有按钮**（按钮回调需要完整的 hit-test 与事件回路，
//!   那是下一版）
//! - 正文只读，可滚动（滚轮）
//! - Esc 或点右上角关闭
//!
//! 这三条写在这里，是为了让下一个改它的人知道「没做」与「不做」的区别。

use std::sync::Mutex;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreateSolidBrush,
    DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, GetMonitorInfoW, MonitorFromPoint,
    SelectObject, SetBkMode, SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET,
    DEFAULT_PITCH, DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE, DT_WORDBREAK, FF_DONTCARE,
    MONITORINFO, MONITOR_DEFAULTTONEAREST, OUT_DEFAULT_PRECIS, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetCursorPos,
    GetMessageW, GetWindowLongPtrW, LoadCursorW, PostQuitMessage, RegisterClassW,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, CS_DROPSHADOW, CS_HREDRAW,
    CS_VREDRAW, GWLP_USERDATA, HTCAPTION, HWND_TOPMOST, IDC_ARROW, MSG, SWP_NOMOVE, SWP_NOSIZE,
    SW_SHOW, WM_CHAR, WM_DESTROY, WM_IME_CHAR, WM_KEYDOWN, WM_MOUSEWHEEL, WM_NCHITTEST, WM_PAINT,
    WM_SYSCHAR, WNDCLASSW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};

const CLASS_NAME: &str = "KeyFlux_PluginPanel";
const WIN_W: i32 = 620;
const WIN_H: i32 = 460;
const PAD: i32 = 18;

/// 配色（COLORREF，见 gdi 模块头注释：0x00BBGGRR）。
const CARD: u32 = 0x00FF_FFFF;
const BORDER: u32 = 0x00E6_E6E8;
const TEXT: u32 = 0x001F_1F1F;
const MUTED: u32 = 0x007A_7A7A;

/// 单窗口状态。
struct PanelState {
    panel: Panel,
    scroll: i32,
    max_scroll: i32,
}

/// 读取窗口上挂的 `PanelState` 指针。
///
/// **只读指针值，不解引用** —— 所以函数本身是安全的；解引用仍由调用点
/// 用 `unsafe` 承担，且必须保证窗口尚未走到 `WM_NCDESTROY`（那里会
/// `Box::from_raw` 释放并把 `GWLP_USERDATA` 清零）。
fn state_ptr(hwnd: HWND) -> *mut PanelState {
    // SAFETY: 仅读取本模块在创建窗口时写入的指针值，不解引用；无其他契约。
    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PanelState }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 创建字体。
///
/// 🔴 用 `CLEARTYPE_QUALITY` 而不是 `PROOF_QUALITY`：分层窗口上 ClearType
/// 的彩色亚像素边会与背景混不干净（翻译窗口踩过，6 倍放大可见橙/蓝条纹）。
/// 这里同样用分层窗口，所以必须灰度抗锯齿。
unsafe fn make_font(size: i32, weight: i32) -> windows::Win32::Graphics::Gdi::HFONT {
    let face = wide("Microsoft YaHei UI");
    unsafe {
        CreateFontW(
            -size,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            u32::from(DEFAULT_PITCH.0) | u32::from(FF_DONTCARE.0),
            PCWSTR(face.as_ptr()),
        )
    }
}

/// 画文字（自动换行）。
unsafe fn text_block(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    s: &str,
    rc: &mut RECT,
    color: u32,
    flags: windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT,
) {
    unsafe {
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, COLORREF(color));
        let mut w: Vec<u16> = s.encode_utf16().collect();
        DrawTextW(hdc, &mut w, rc, flags);
    }
}

unsafe fn paint(hwnd: HWND, st: &mut PanelState) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        if rc.right <= 0 || rc.bottom <= 0 {
            let _ = EndPaint(hwnd, &ps);
            return;
        }
        let mem = CreateCompatibleDC(Some(hdc));
        let bmp = CreateCompatibleBitmap(hdc, rc.right, rc.bottom);
        let old = SelectObject(mem, bmp.into());

        // 卡片底：**整窗**填满 CARD 色。
        //
        // 🔴 这里以前是 FillRgn(CreateRoundRectRgn(...,16,16)) —— 只填一个 16px 圆角区域，
        //    区域外留空。而窗口类没设 hbrBackground（NULL），BitBlt 又会把整个 mem
        //    贴到窗口上，于是**区域外那圈贴的是未初始化的黑色**。
        //
        //    以前靠 SetWindowRgn(16px) 把那圈裁掉了，所以看不出来；
        //    改用 DWM 圆角（约 8px）后，8~16px 这圈就暴露成黑边/脏边。
        //
        //    现在整窗填满，外缘交给 DWM 的圆角裁 —— 两个圆角半径不需要一致，
        //    因为内容层是实心的，DWM 只负责把最外面 8px 裁圆。
        let bg_brush = CreateSolidBrush(COLORREF(CARD));
        let _ = FillRect(mem, &rc, bg_brush);
        let _ = DeleteObject(bg_brush.into());

        // 标题
        let mut title_rc = RECT {
            left: PAD,
            top: PAD,
            right: rc.right - PAD,
            bottom: PAD + 26,
        };
        let title_font = make_font(17, 700);
        let old_font = SelectObject(mem, title_font.into());
        text_block(
            mem,
            &st.panel.title,
            &mut title_rc,
            TEXT,
            DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        let _ = SelectObject(mem, old_font);
        let _ = DeleteObject(title_font.into());

        // 分隔线
        crate::gdi::fill_rect(mem, PAD, PAD + 30, rc.right - PAD, PAD + 31, BORDER);

        // 正文（滚动）
        let body_top = PAD + 38;
        let mut body_rc = RECT {
            left: PAD,
            top: body_top - st.scroll,
            right: rc.right - PAD,
            // 高度给足，让 DrawTextW 知道可用宽度；超出视口的部分由裁剪区挡掉
            bottom: body_top + 20000 + st.scroll,
        };
        // 裁剪到正文视口，防止滚动时画到标题上
        // 🔴 底部留 22px 给提示行：不留的话正文会盖住它（实测：提示只露出半行）。
        let body_bottom = rc.bottom - PAD - 22;
        let clip = windows::Win32::Graphics::Gdi::CreateRectRgn(
            PAD,
            body_top,
            rc.right - PAD,
            body_bottom,
        );
        let _ = windows::Win32::Graphics::Gdi::SelectClipRgn(mem, Some(clip));

        let body_font = make_font(14, 400);
        let old_bf = SelectObject(mem, body_font.into());
        text_block(
            mem,
            &st.panel.body,
            &mut body_rc,
            TEXT,
            DT_WORDBREAK | DT_NOPREFIX,
        );
        let _ = SelectObject(mem, old_bf);
        let _ = DeleteObject(body_font.into());

        // 🔴 必须先把 clip 从 DC 里摘掉，再删 GDI 对象。
        //
        // 两个错误叠在一起过（2026-12-04 自查发现）：
        //   1. 不调 SelectClipRgn(None) ⇒ clip 一直生效，**后面画的底部提示被整条裁掉**
        //      （症状：窗口底部看不到「按 Esc 关闭」，截图里只有一行被切掉的字）
        //   2. 在 clip 仍被 DC 选中时 DeleteObject ⇒ GDI 文档明确禁止，
        //      对象删除失败（句柄泄漏），且 DC 仍指向一个已删除的区域
        let _ = windows::Win32::Graphics::Gdi::SelectClipRgn(mem, None);
        let _ = DeleteObject(clip.into());

        // 计算滚动上界：正文总高 - 视口高
        let view_h = body_bottom - body_top;
        let mut measure = RECT {
            left: PAD,
            top: 0,
            right: rc.right - PAD,
            bottom: 20000,
        };
        let mf = make_font(14, 400);
        let om = SelectObject(mem, mf.into());
        let mut w: Vec<u16> = st.panel.body.encode_utf16().collect();
        DrawTextW(
            mem,
            &mut w,
            &mut measure,
            DT_WORDBREAK | DT_NOPREFIX | windows::Win32::Graphics::Gdi::DT_CALCRECT,
        );
        let _ = SelectObject(mem, om);
        let _ = DeleteObject(mf.into());
        st.max_scroll = (measure.bottom - measure.top - view_h).max(0);
        if st.scroll > st.max_scroll {
            st.scroll = st.max_scroll;
        }

        // 底部提示
        let mut hint_rc = RECT {
            left: PAD,
            top: rc.bottom - PAD - 4,
            right: rc.right - PAD,
            bottom: rc.bottom - PAD + 16,
        };
        text_block(
            mem,
            "按 Esc 关闭",
            &mut hint_rc,
            MUTED,
            DT_SINGLELINE | DT_NOPREFIX,
        );

        let _ = BitBlt(hdc, 0, 0, rc.right, rc.bottom, Some(mem), 0, 0, SRCCOPY);
        let _ = SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        let _ = EndPaint(hwnd, &ps);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                let ptr = state_ptr(hwnd);
                if !ptr.is_null() {
                    paint(hwnd, &mut *ptr);
                }
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let ptr = state_ptr(hwnd);
                if !ptr.is_null() {
                    let st = &mut *ptr;
                    let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as i32;
                    // 🔴 max_scroll 只在 paint 里算出来。若窗口刚建好还没画过，
                    //    它是 0 ⇒ clamp(0,0) 把滚动整个吃掉，用户第一次滚轮**毫无反应**。
                    //    这里先强制画一次把上界算出来，再滚。
                    if st.max_scroll == 0 {
                        let _ =
                            windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
                        let _ = windows::Win32::Graphics::Gdi::UpdateWindow(hwnd);
                    }
                    st.scroll = (st.scroll - (delta / 120) * 48).clamp(0, st.max_scroll);
                    let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
                }
                LRESULT(0)
            }
            WM_KEYDOWN => {
                if wparam.0 == 0x1B {
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            // 无编辑控件的自绘窗口：吞掉字符消息，否则 DefWindowProc 会发出系统「叮」声。
            m if m == WM_CHAR || m == WM_SYSCHAR || m == WM_IME_CHAR => LRESULT(0),
            WM_NCHITTEST => {
                // 整窗可拖动（没有按钮，所以不需要区分客户区）
                let _ = lparam;
                LRESULT(HTCAPTION as isize)
            }
            WM_DESTROY => {
                let ptr = state_ptr(hwnd);
                if !ptr.is_null() {
                    // 🔴 先清 USERDATA 再释放：销毁过程中仍可能有消息进来
                    // （WM_NCDESTROY 等），残留指针会让它们读到已释放内存。
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Box::from_raw(ptr));
                }
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

fn register_class() {
    use std::sync::OnceLock;
    static REG: OnceLock<()> = OnceLock::new();
    REG.get_or_init(|| unsafe {
        let name = wide(CLASS_NAME);
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW | CS_DROPSHADOW,
            lpfnWndProc: Some(wndproc),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(name.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
    });
}

/// 显示一个插件面板（独立线程，立即返回）。
pub fn show(panel: Panel) {
    std::thread::spawn(move || unsafe {
        register_class();
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        // 放在鼠标附近并夹紧到显示器工作区
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(mon, &mut mi);
        let work = mi.rcWork;
        let mut x = pt.x + 20;
        let mut y = pt.y + 20;
        if x + WIN_W > work.right {
            x = work.right - WIN_W - 8;
        }
        if y + WIN_H > work.bottom {
            y = work.bottom - WIN_H - 8;
        }
        if x < work.left {
            x = work.left + 8;
        }
        if y < work.top {
            y = work.top + 8;
        }

        let raw = Box::into_raw(Box::new(PanelState {
            panel,
            scroll: 0,
            max_scroll: 0,
        }));
        let cls = wide(CLASS_NAME);
        let title = wide("KeyFlux");
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST,
            PCWSTR(cls.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP | WS_VISIBLE,
            x,
            y,
            WIN_W,
            WIN_H,
            None,
            None,
            None,
            None,
        );
        let Ok(hwnd) = hwnd else {
            crate::hooklog::push(format!("    · [panel] CreateWindowExW 失败: {hwnd:?}"));
            drop(Box::from_raw(raw));
            return;
        };
        if hwnd.0.is_null() {
            crate::hooklog::push("    · [panel] CreateWindowExW 返回空句柄".to_string());
            drop(Box::from_raw(raw));
            return;
        }
        crate::hooklog::push(format!("    · [panel] 窗口已创建 hwnd={:?}", hwnd.0));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);
        // 圆角交给 DWM（见 dwmround.rs 的说明：区域裁剪与分层窗口
        // 都在微软「永远不给圆角」的名单里）。
        crate::dwmround::apply_round_corners(hwnd);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE,
        );

        crate::hooklog::push("    · [panel] 进入消息循环".to_string());
        let mut msg = MSG::default();
        loop {
            let r = GetMessageW(&mut msg, None, 0, 0);
            if !r.as_bool() {
                crate::hooklog::push(format!("    · [panel] 消息循环退出 ret={}", r.0));
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
}

/// 一个待显示的面板。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Panel {
    /// 标题（单行，超出截断）。
    pub title: String,
    /// 正文（多行，自动换行，可滚动）。
    pub body: String,
}

/// 待显示面板队列上限。
///
/// 比 tip 更小：面板是**大块内容**，同时堆 3 个已经不合理。
const MAX_PENDING: usize = 2;

static PENDING: Mutex<Vec<Panel>> = Mutex::new(Vec::new());

/// 投递一个面板（可在插件回调里调用）。
///
/// 用 `try_lock`：插件回调跑在主循环里，等锁就是死锁（`tiptqueue` 同款理由）。
/// 队列满时**替换掉最旧的一条** —— 新面板反映的是插件的最新状态，
/// 旧的已经过时。
pub fn push(panel: Panel) {
    if let Ok(mut g) = PENDING.try_lock() {
        while g.len() >= MAX_PENDING {
            g.remove(0);
        }
        g.push(panel);
    }
}

/// 取走所有待显示面板（主循环调用）。
pub fn take() -> Vec<Panel> {
    match PENDING.try_lock() {
        Ok(mut g) => std::mem::take(&mut *g),
        Err(_) => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn push_then_take_round_trips() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _ = take();
        push(Panel {
            title: "T".into(),
            body: "B".into(),
        });
        let got = take();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].title, "T");
        assert_eq!(got[0].body, "B");
        assert!(take().is_empty());
    }

    /// 队列满时应**丢最旧的**，保留最新的。
    #[test]
    fn full_queue_drops_oldest() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _ = take();
        for i in 0..(MAX_PENDING + 2) {
            push(Panel {
                title: format!("t{i}"),
                body: String::new(),
            });
        }
        let got = take();
        assert_eq!(got.len(), MAX_PENDING, "不得超过上限");
        assert_eq!(
            got.last().unwrap().title,
            format!("t{}", MAX_PENDING + 1),
            "最新的必须保留"
        );
        assert_ne!(got[0].title, "t0", "最旧的应被丢弃");
    }
}
