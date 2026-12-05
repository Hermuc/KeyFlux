//! 翻译结果窗口：Pot 风格的自绘卡片窗口。
//!
//! # 模块划分（低耦合、可单独测试）
//!
//! | 模块 | 职责 |
//! |---|---|
//! | theme | 深/浅配色、系统主题探测（不依赖窗口） |
//! | layout | 布局矩形与命中测试（纯函数，可单测） |
//! | model | 单窗口状态 Ui |
//! | paint | GDI 绘制（只读 Ui） |
//! | 本文件 | 窗口类、消息循环、事件分发 |
//!
//! # 多窗口
//!
//! 每个窗口一份 Box<Ui>，指针存进 GWLP_USERDATA；不再用全局单例，
//! 同时打开多个翻译窗口也不会互相串内容。

mod layout;
mod model;
mod paint;
pub(crate) mod theme;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
    EndPaint, InvalidateRect, SelectObject, PAINTSTRUCT, SRCCOPY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetCursorPos,
    GetMessageW, GetWindowLongPtrW, GetWindowRect, KillTimer, LoadCursorW, PostMessageW,
    PostQuitMessage, RegisterClassW, SetTimer, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, TranslateMessage, CS_DROPSHADOW, CS_HREDRAW, CS_VREDRAW,
    GWLP_USERDATA, HTCAPTION, HTCLIENT, HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW, MINMAXINFO, MSG,
    SWP_NOMOVE, SWP_NOSIZE, SW_SHOW, WINDOW_STYLE, WM_APP, WM_CLOSE, WM_DESTROY, WM_GETMINMAXINFO,
    WM_CHAR, WM_IME_CHAR, WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCHITTEST,
    WM_PAINT, WM_SYSCHAR, WM_TIMER, WNDCLASSW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};

const CLASS_NAME: &str = "KeyFlux_TranslateWindow";
const WIN_W: i32 = 640;
const WIN_H: i32 = 560;
const TOP_H: i32 = 44;
const WM_RETRANSLATED: u32 = WM_APP + 1;

/// 重新翻译回调（对外类型别名，避免调用方依赖 model 模块）。
pub type Retranslate = model::Retranslate;

/// 目标语言变更回调（对外别名）。
pub type LangChange = model::LangChange;

unsafe fn ui_ptr(hwnd: HWND) -> *mut model::Ui {
    GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut model::Ui
}

fn xy(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam.0 & 0xFFFF) as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
    (x, y)
}

/// 复制到剪贴板，并按真实结果给出反馈。
///
/// 旧实现无条件显示「已复制」——写剪贴板可能失败（被别的进程占用时
/// `OpenClipboard` 会失败），那样用户会以为复制成功、粘贴出来是旧内容。
unsafe fn copy_text(hwnd: HWND, ui: &mut model::Ui, text: &str) {
    let ok = crate::winexec::write_clipboard_text(text);
    ui.copied_ok = ok;
    ui.copied_until = Some(Instant::now() + Duration::from_millis(900));
    let _ = SetTimer(Some(hwnd), 1, 200, None);
    let _ = InvalidateRect(Some(hwnd), None, false);
}

unsafe fn start_retranslate(hwnd: HWND, ui: &mut model::Ui) {
    let Some(callback) = ui.retranslate.clone() else {
        return;
    };
    if ui.retranslating {
        return;
    }
    ui.retranslating = true;
    let original = ui.original.clone();
    let pending = Arc::clone(&ui.pending);
    let hwnd_raw = hwnd.0 as isize;
    std::thread::spawn(move || {
        let result = callback(&original);
        if let Ok(mut slot) = pending.lock() {
            *slot = Some(result);
        }
        let target = HWND(hwnd_raw as *mut std::ffi::c_void);
        let _ = PostMessageW(Some(target), WM_RETRANSLATED, WPARAM(0), LPARAM(0));
    });
    let _ = InvalidateRect(Some(hwnd), None, false);
}

unsafe fn paint_window(hwnd: HWND, ui: &model::Ui) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let mem = CreateCompatibleDC(Some(hdc));
    let bmp = CreateCompatibleBitmap(hdc, rc.right.max(1), rc.bottom.max(1));
    let old = SelectObject(mem, bmp.into());
    paint::paint(mem, ui, rc.right, rc.bottom);
    let _ = BitBlt(hdc, 0, 0, rc.right, rc.bottom, Some(mem), 0, 0, SRCCOPY);
    let _ = SelectObject(mem, old);
    let _ = DeleteObject(bmp.into());
    let _ = DeleteDC(mem);
    let _ = EndPaint(hwnd, &ps);
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let ptr = ui_ptr(hwnd);
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let ui = &mut *ptr;
    match msg {
        WM_PAINT => {
            paint_window(hwnd, ui);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = xy(lparam);
            let mut r = RECT::default();
            let _ = GetClientRect(hwnd, &mut r);
            crate::translatewin::theme::set_dpi(ui.dpi);
            let rs = layout::rects(r.right, r.bottom);
            let hit = layout::hit_test(&rs, x, y);
            let mut dirty = false;
            if ui.hot != hit {
                ui.hot = hit;
                dirty = true;
            }
            // 语言列表展开时，悬停要高亮列表项（而不是底下的按钮）
            if ui.lang_picker_open && ui.on_lang_change.is_some() {
                let mut hover = None;
                for (i, rc) in layout::lang_picker_rects(&rs, layout::lang_options_for(&ui.target_lang).len()) {
                    if layout::in_rect(&rc, x, y) {
                        hover = Some(i);
                        break;
                    }
                }
                if ui.lang_picker_hover != hover {
                    ui.lang_picker_hover = hover;
                    dirty = true;
                }
            }
            if dirty {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = xy(lparam);
            let mut r = RECT::default();
            let _ = GetClientRect(hwnd, &mut r);
            crate::translatewin::theme::set_dpi(ui.dpi);
            let rs = layout::rects(r.right, r.bottom);
            let mut hit = layout::hit_test(&rs, x, y);

            // 🔴 语言列表画在最上层 ⇒ 命中判断也必须最先。
            //    否则会点穿到被它遮住的按钮（比如译文卡的复制）。
            if ui.lang_picker_open && ui.on_lang_change.is_some() {
                let mut picked = None;
                for (i, rc) in layout::lang_picker_rects(&rs, layout::lang_options_for(&ui.target_lang).len()) {
                    if layout::in_rect(&rc, x, y) {
                        picked = Some(i);
                        break;
                    }
                }
                match picked {
                    Some(i) => hit = layout::Hit::LangPick(i),
                    None => {
                        // 点列表外 = 收起列表，且**不**把这次点击算作别的按钮
                        ui.lang_picker_open = false;
                        let _ = InvalidateRect(Some(hwnd), None, false);
                        return LRESULT(0);
                    }
                }
            }

            match hit {
                layout::Hit::Close => {
                    let _ = DestroyWindow(hwnd);
                }
                layout::Hit::Pin => {
                    ui.pinned = !ui.pinned;
                    let after = if ui.pinned {
                        HWND_TOPMOST
                    } else {
                        HWND_NOTOPMOST
                    };
                    let _ = SetWindowPos(hwnd, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                layout::Hit::Theme => {
                    ui.dark = !ui.dark;
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                layout::Hit::CopySrc => {
                    let text = ui.original.clone();
                    copy_text(hwnd, ui, &text);
                }
                layout::Hit::DeleteNewline => {
                    // 纯字符串处理，不改译文；原文变了要让用户看得见
                    let merged = model::merge_newlines(&ui.original);
                    if merged != ui.original {
                        ui.original = merged;
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                layout::Hit::CopyDst => {
                    // 译文已过期（切过目标语言）：不要静默复制旧语言的译文，
                    // 那会让用户以为复制的是当前语言的版本。
                    if ui.lang_changed_to.is_none() {
                        let text = ui.translated.clone();
                        copy_text(hwnd, ui, &text);
                    }
                }
                layout::Hit::CopyMain => {
                    if ui.lang_changed_to.is_some() {
                        // 同上：过期状态下不复制
                    } else if ui.retranslate.is_some() {
                        start_retranslate(hwnd, ui);
                    } else {
                        let text = ui.translated.clone();
                        copy_text(hwnd, ui, &text);
                    }
                }
                layout::Hit::OpenLangPicker => {
                    if ui.on_lang_change.is_some() {
                        ui.lang_picker_open = !ui.lang_picker_open;
                        ui.lang_picker_hover = None;
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                layout::Hit::LangPick(i) => {
                    let options = layout::lang_options_for(&ui.target_lang);
                    let lang = options.get(i).map(String::as_str).unwrap_or("");
                    if !lang.is_empty() {
                        let saved = ui
                            .on_lang_change
                            .as_ref()
                            .map(|f| f(lang))
                            .unwrap_or(false);
                        // 只有真的改了语言才标记「译文过期」；
                        // 点的是当前项就当收起列表，不要误伤。
                        if ui.target_lang != lang {
                            ui.lang_changed_to = Some(lang.to_string());
                            // 提示文本比旧译文短，滚动位置要归零，
                            // 否则会停在一个超出新内容高度的位置（滚轮也拉不回来）
                            ui.scroll = 0;
                        }
                        ui.target_lang = lang.to_string();
                        ui.lang_picker_open = false;
                        ui.lang_picker_hover = None;
                        if !saved {
                            crate::hooklog::push(format!(
                                "    · [translate] 目标语言 {lang} 未能写入设置（仅本次生效）"
                            ));
                        }
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                layout::Hit::None => {}
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            // 滚轮一格 = WHEEL_DELTA(120)；向上滚 delta 为正，偏移应减小。
            // 夹紧交给 paint 用 max_scroll 计算的上界（这里只知道下界 0）。
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let steps = delta / 120;
            let max = ui.last_max_scroll.get();
            ui.scroll = (ui.scroll - steps * 48).clamp(0, max);
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_TIMER => {
            if ui
                .copied_until
                .map(|t| t <= Instant::now())
                .unwrap_or(false)
            {
                ui.copied_until = None;
                let _ = KillTimer(Some(hwnd), 1);
            }
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_RETRANSLATED => {
            if let Ok(mut slot) = ui.pending.lock() {
                if let Some(result) = slot.take() {
                    match result {
                        Ok(text) => {
                            ui.translated = text;
                            ui.scroll = 0;
                        }
                        Err(error) => {
                            ui.translated = format!("翻译失败：{error}");
                        }
                    }
                    ui.retranslating = false;
                }
            }
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 == 0x1B {
                // 🔴 Esc 分两级：列表开着先收列表，再按一次才关窗。
                //    早先无条件关窗 —— 用户想收起列表，结果整个翻译窗没了。
                if ui.lang_picker_open {
                    ui.lang_picker_open = false;
                    ui.lang_picker_hover = None;
                    let _ = InvalidateRect(Some(hwnd), None, false);
                } else {
                    let _ = DestroyWindow(hwnd);
                }
            }
            LRESULT(0)
        }
        // 无编辑控件的自绘窗口：吞掉字符消息，否则 DefWindowProc 会发出系统「叮」声。
        // （这三个是常量，不能写成模式绑定，用值匹配）
        m if m == WM_CHAR || m == WM_SYSCHAR || m == WM_IME_CHAR => LRESULT(0),
        WM_NCHITTEST => {
            let sx = (lparam.0 & 0xFFFF) as i16 as i32;
            let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut wr = RECT::default();
            let _ = GetWindowRect(hwnd, &mut wr);
            let x = sx - wr.left;
            let y = sy - wr.top;
            let mut r = RECT::default();
            let _ = GetClientRect(hwnd, &mut r);
            crate::translatewin::theme::set_dpi(ui.dpi);
            let rs = layout::rects(r.right, r.bottom);
            if y < crate::translatewin::theme::sc(TOP_H)
                && !layout::in_rect(&rs.pin, x, y)
                && !layout::in_rect(&rs.theme, x, y)
                && !layout::in_rect(&rs.close, x, y)
            {
                return LRESULT(HTCAPTION as isize);
            }
            LRESULT(HTCLIENT as isize)
        }
        WM_GETMINMAXINFO => {
            let info = lparam.0 as *mut MINMAXINFO;
            if !info.is_null() {
                (*info).ptMinTrackSize.x = 480;
                (*info).ptMinTrackSize.y = 420;
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(Some(hwnd), 1);
            let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn register_class() {
    use std::sync::OnceLock;
    static REG: OnceLock<()> = OnceLock::new();
    REG.get_or_init(|| unsafe {
        let name: Vec<u16> = CLASS_NAME
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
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


/// 可靠地把窗口推到前台并取得键盘焦点。
///
/// # 为什么不能只调 SetForegroundWindow
///
/// Windows 有「前台激活锁」：非前台进程调用 SetForegroundWindow 会被
/// 静默拒绝（返回 false，窗口只闪烁任务栏）。实测后果是窗口画出来了，
/// 但键盘焦点还在原窗口，Esc 收不到、窗口关不掉。
///
/// 标准解法是 AttachThreadInput 把本线程挂到「当前前台窗口所属线程」的
/// 输入队列上，此时系统认为我们是前台线程，SetForegroundWindow 才会生效；
/// 设置完立刻 Detach，避免共享输入队列带来的副作用。
unsafe fn force_foreground(hwnd: HWND) {
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId, SetForegroundWindow as SetFg,
    };

    let fg = GetForegroundWindow();
    let mut fg_pid = 0u32;
    let fg_tid = if fg.0.is_null() {
        0
    } else {
        GetWindowThreadProcessId(fg, Some(&mut fg_pid))
    };
    let my_tid = GetCurrentThreadId();

    let attached = fg_tid != 0 && fg_tid != my_tid && AttachThreadInput(my_tid, fg_tid, true).as_bool();
    let _ = SetFg(hwnd);
    let _ = SetFocus(Some(hwnd));
    if attached {
        let _ = AttachThreadInput(my_tid, fg_tid, false);
    }
}

/// 把窗口放在鼠标附近，并夹紧到工作区。
fn place_near(anchor: (i32, i32), w: i32, h: i32) -> (i32, i32) {
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };
    let mut work = RECT::default();
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut work as *mut _ as *mut std::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    let (ax, ay) = anchor;
    let mut x = ax + 16;
    let mut y = ay + 16;
    if x + w > work.right {
        x = work.right - w - 8;
    }
    if y + h > work.bottom {
        y = work.bottom - h - 8;
    }
    if x < work.left {
        x = work.left + 8;
    }
    if y < work.top {
        y = work.top + 8;
    }
    (x, y)
}

/// 显示一个 Pot 风格的翻译结果窗口（独立线程，立即返回）。
///
/// retranslate 为 None 时，蓝色主按钮退化为「复制译文」。
pub fn show_result(
    original: String,
    translated: String,
    provider_label: &str,
    retranslate: Option<Retranslate>,
) {
    // 没有语言变更回调 = 语言栏只读（沿用旧行为）
    show_result_with_lang(
        original,
        translated,
        provider_label,
        retranslate,
        None,
        None,
        None,
    );
}

/// 带目标语言 / 语言变更能力的版本。
///
/// `target_lang` 显示在语言栏右侧；`on_lang_change` 为 `None` 时该栏只读。
pub fn show_result_with_lang(
    original: String,
    translated: String,
    provider_label: &str,
    retranslate: Option<Retranslate>,
    target_lang: Option<String>,
    on_lang_change: Option<model::LangChange>,
    // 强制主题；None = 跟随系统（生产路径）。
    // 只有 --translate-demo 会传 Some —— 调样式时要在同一台机器上
    // 同时看到深浅两套，而系统主题只有一个。
    dark: Option<bool>,
) {
    let ui = Box::new(model::Ui {
        original,
        translated,
        provider: provider_label.to_string(),
        dark: dark.unwrap_or_else(theme::system_prefers_dark),
        pinned: false,
        hot: layout::Hit::None,
        scroll: 0,
        last_max_scroll: std::cell::Cell::new(0),
        copied_until: None,
        copied_ok: true,
        retranslating: false,
        retranslate,
        pending: Arc::new(Mutex::new(None)),
        target_lang: target_lang.unwrap_or_else(|| "简体中文".to_string()),
        lang_picker_open: false,
        lang_picker_hover: None,
        on_lang_change,
        dpi: crate::translatewin::theme::dpi(),
        lang_changed_to: None,
    });
    std::thread::spawn(move || unsafe {
        // 🔴🔴 这一段是「文字发糊」的根因修复，改动前必读：
        //
        // 引擎进程**没有** DPI 感知声明（没有 manifest，也没调
        // SetProcessDpiAwarenessContext），所以进程默认是 DPI-UNAWARE。
        // 在 125% 缩放下，Windows 会把本进程所有窗口的位图**整体拉伸**
        // 到 125% —— 文字就是这一步糊掉的（不是字体质量问题）。
        // 实测证据：GetProcessDpiAwareness(kf-engine) = 0 (UNAWARE)。
        //
        // 主线程在 apply_global_settings() 里调过 SetThreadDpiAwarenessContext，
        // 但那个 API **只影响调用线程**；本窗口在独立线程创建，收不到。
        //
        // 所以必须在本线程、**创建任何窗口之前**设 DPI 感知，再按真实 DPI
        // 缩放所有尺寸（否则 PMv2 下 640×560 变成物理像素，窗口会变小）。
        let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let dpi = GetDpiForSystem() as i32;
        crate::translatewin::theme::set_dpi(dpi);
        let win_w = crate::translatewin::theme::sc(WIN_W);
        let win_h = crate::translatewin::theme::sc(WIN_H);
        crate::hooklog::push(format!(
            "    · [translate] dpi={dpi} win={win_w}x{win_h} awareness={:?}",
            windows::Win32::UI::HiDpi::GetThreadDpiAwarenessContext()
        ));

        register_class();
        let name: Vec<u16> = CLASS_NAME
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let title: Vec<u16> = "KeyFlux 翻译"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let (x, y) = place_near((pt.x, pt.y), win_w, win_h);
        let raw = Box::into_raw(ui);
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST,
            PCWSTR(name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WINDOW_STYLE(WS_POPUP.0 | WS_VISIBLE.0),
            x,
            y,
            win_w,
            win_h,
            None,
            None,
            None,
            None,
        );
        let Ok(hwnd) = hwnd else {
            drop(Box::from_raw(raw));
            return;
        };
        if hwnd.0.is_null() {
            drop(Box::from_raw(raw));
            return;
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);
        // 圆角交给 DWM（见 dwmround.rs：区域裁剪与分层窗口都在
        // 微软「永远不给圆角」的名单里）。
        crate::dwmround::apply_round_corners(hwnd);
        let _ = ShowWindow(hwnd, SW_SHOW);
        // 抢前台焦点：只调 SetForegroundWindow 在「前台锁」下会被静默拒绝，
        // 导致 Esc 收不到（实测：窗口显示正常但 Esc 关不掉）。
        // AttachThreadInput 临时并入当前前台线程的输入队列后再设焦点，
        // 这是 Windows 下唯一稳定可行的做法。
        force_foreground(hwnd);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE,
        );
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
}

/// 服务显示名（窗口标题用）。
pub fn provider_label(provider: &str) -> &'static str {
    match provider {
        "baidu" => "百度",
        "caiyun" => "彩云",
        "youdao" => "有道",
        "openai" => "AI",
        _ => "翻译",
    }
}

/// 自测报告：验证新增控件的**命中几何**。
///
/// # 为什么需要它
///
/// 验证点击通常要跨进程发鼠标消息，但引擎跑在管理员权限（计划任务
/// Highest），普通权限的测试进程发消息会被 **UIPI 拦掉**（实测：
/// `GetForegroundWindow` 已确认是目标窗口，鼠标事件仍无反应）。
/// 所以把「命中几何」这一层单独抽出来在本进程内验证 —— 剩下
/// 「鼠标消息 → hit_test」是 Windows 标准路径，与已工作的 CopySrc 同构。
pub fn selftest_report() -> String {
    let mut out = Vec::new();
    crate::translatewin::theme::set_dpi(96);
    let (w, h) = (640, 560);
    let r = layout::rects(w, h);

    // 1) 删换行按钮中心必须命中 DeleteNewline
    let cx = (r.del_nl.left + r.del_nl.right) / 2;
    let cy = (r.del_nl.top + r.del_nl.bottom) / 2;
    let hit = layout::hit_test(&r, cx, cy);
    out.push(format!(
        "del_nl rect=({},{}..{},{}) center=({cx},{cy}) hit={hit:?} {}",
        r.del_nl.left, r.del_nl.top, r.del_nl.right, r.del_nl.bottom,
        if hit == layout::Hit::DeleteNewline { "OK" } else { "FAIL" }
    ));

    // 2) 删换行按钮**不能**重叠「复制」的文字区
    //    文字框宽 48（19 号字两个字约 38），起点是 copy_src.right + 4
    let copy_text_left = r.copy_src.right + 4;
    let copy_text_right = copy_text_left + 48;
    out.push(format!(
        "overlap check: copy_text={copy_text_left}..{copy_text_right} del_nl.left={} {}",
        r.del_nl.left,
        if r.del_nl.left >= copy_text_right { "OK" } else { "FAIL(重叠)" }
    ));

    // 3) 语言栏中心命中 OpenLangPicker
    let lx = (r.lang_dst.left + r.lang_dst.right) / 2;
    let ly = (r.lang_dst.top + r.lang_dst.bottom) / 2;
    let lhit = layout::hit_test(&r, lx, ly);
    out.push(format!(
        "lang_dst center=({lx},{ly}) hit={lhit:?} {}",
        if lhit == layout::Hit::OpenLangPicker { "OK" } else { "FAIL" }
    ));

    // 4) 语言列表每一项的中心都能命中对应的 LangPick(i)
    let options = layout::lang_options_for("简体中文");
    let items = layout::lang_picker_rects(&r, options.len());
    let mut all_ok = true;
    for (i, rc) in &items {
        let ix = (rc.left + rc.right) / 2;
        let iy = (rc.top + rc.bottom) / 2;
        let mut picked = None;
        for (j, rc2) in layout::lang_picker_rects(&r, options.len()) {
            if layout::in_rect(&rc2, ix, iy) {
                picked = Some(j);
                break;
            }
        }
        if picked != Some(*i) {
            all_ok = false;
            out.push(format!("  item {i} center=({ix},{iy}) picked={picked:?} FAIL"));
        }
    }
    out.push(format!(
        "lang_picker items={} {}",
        items.len(),
        if all_ok { "OK" } else { "FAIL" }
    ));

    // 6) 自定义语言（不在 6 个常用项里）必须出现在列表最前
    let custom = layout::lang_options_for("文言文");
    out.push(format!(
        "custom lang list[0]={:?} len={} {}",
        custom.first(),
        custom.len(),
        if custom.first().map(String::as_str) == Some("文言文") && custom.len() == 7 {
            "OK"
        } else {
            "FAIL"
        }
    ));

    // 5) merge_newlines 走一遍真实样例
    let sample = "This is line one.\nThis is line two.\n这是第三行中文。\n这是第四行中文。";
    let merged = model::merge_newlines(sample);
    out.push(format!("merge_newlines => {:?}", merged));
    out.push(format!(
        "merged_has_newline={} {}",
        merged.contains('\n'),
        if !merged.contains('\n') { "OK" } else { "FAIL" }
    ));

    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_labels_are_stable() {
        assert_eq!(provider_label("baidu"), "百度");
        assert_eq!(provider_label("caiyun"), "彩云");
        assert_eq!(provider_label("youdao"), "有道");
        assert_eq!(provider_label("openai"), "AI");
        assert_eq!(provider_label("unknown"), "翻译");
    }
}
