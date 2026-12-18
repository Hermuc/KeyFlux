//! 翻译结果窗口：Pot 风格的自绘卡片窗口。
//!
//! # 模块划分（低耦合、可单独测试）
//!
//! | 模块 | 职责 |
//! |---|---|
//! | theme | 「素笺 · Sujian」共享卡片主题与 DPI（`crate::theme`，与 Tip 窗 / 菜单 / QuickSwitch 浮层共用） |
//! | layout | 布局矩形与命中测试（纯函数，可单测） |
//! | model | 单窗口状态 Ui |
//! | paint | GDI 绘制（只读 Ui） |
//! | 本文件 | 窗口类、消息循环、事件分发 |
//!
//! # 多窗口
//!
//! 每个窗口一份 Box<Ui>，指针存进 GWLP_USERDATA；不再用全局单例，
//! 同时打开多个翻译窗口也不会互相串内容。

mod bridge;
mod layout;
mod model;
mod paint;

use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kf_win::api::{
    bind_window_state, call_wndproc_addr, get_wndproc, set_wndproc, with_lparam_mut,
    with_window_user_data, AttachThreadInput, BeginPaint, BitBlt, CreateCompatibleBitmap,
    CreateCompatibleDC, CreateSolidBrush, CreateWindowExW, DefWindowProcW, DeleteDC, DeleteObject,
    DestroyWindow, DispatchMessageW, EndPaint, GetClientRect, GetCurrentThreadId, GetCursorPos,
    GetDpiForSystem, GetForegroundWindow, GetKeyState, GetMessageW, GetParent,
    GetThreadDpiAwarenessContext, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, InvalidateRect, KillTimer, LoadCursorW, PostMessageW,
    PostQuitMessage, RegisterClassW, SelectObject, SendMessageW, SetBkColor, SetFocus,
    SetForegroundWindow, SetTextColor, SetThreadDpiAwarenessContext, SetTimer, SetWindowPos,
    SetWindowTextW, ShowWindow, SystemParametersInfoW, TranslateMessage,
};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{HBRUSH, HDC, HFONT, PAINTSTRUCT, SRCCOPY};
use windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    VK_A, VK_CONTROL, VK_ESCAPE, VK_RETURN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DROPSHADOW, CS_HREDRAW, CS_VREDRAW, EN_CHANGE, ES_AUTOVSCROLL, ES_MULTILINE, HTCAPTION,
    HTCLIENT, HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW, MINMAXINFO, MSG, SWP_NOMOVE, SWP_NOSIZE,
    SW_SHOW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CHAR, WM_CLOSE, WM_COMMAND, WM_CTLCOLOREDIT,
    WM_DESTROY, WM_GETMINMAXINFO, WM_IME_CHAR, WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_NCHITTEST, WM_PAINT, WM_SETFONT, WM_SYSCHAR, WM_TIMER, WNDCLASSW, WS_CHILD,
    WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};

use bridge::WM_RETRANSLATED;

const CLASS_NAME: &str = "KeyFlux_TranslateWindow";
const WIN_W: i32 = 640;
const WIN_H: i32 = 560;
const TOP_H: i32 = 44;

/// 定时器编号：复制反馈（200ms）。
const TIMER_COPY: usize = 1;
/// 定时器编号：重译超时检查（1s）。
const TIMER_RETRY: usize = 2;
/// 重译超时：到点还没结果就复位，避免窗口永远停在「翻译中…」。
///
/// 取 30 秒：原生路径的 HTTP 超时是配置里的 timeout_ms（默认 15s 量级），
/// 插件路径是 Lua 侧传的 `timeout = 15000`。30 秒足够覆盖正常请求。
const RETRY_TIMEOUT: Duration = Duration::from_secs(30);

/// `EM_SETSEL`：windows crate 没有生成这个常量，按 Win32 标准值自定义。
const EM_SETSEL: u32 = 0x00B1;

/// 把 EDIT 的插入点移到末尾（`select_all` = 全选）。
///
/// 🔴🔴 不能用「哨兵」写法（`wParam = -1, lParam = -1`）—— 实测无效。
/// `EM_SETSEL` 的 wParam 按 **32 位**语义解析：传 `0xFFFF_FFFF` 会被当成
/// 起始位置 0，插入点落在文本**开头**，用户一打字就插到原文最前面。
/// 实测（2026-12-05，真实翻译窗）：
///   `EM_SETSEL(0xFFFFFFFF, -1)` → 选区 (0, 0)   ← 错
///   `EM_SETSEL(len, len)`      → 选区 (3, 3)   ← 对
/// 所以这里显式取文本长度。
fn edit_set_caret_to_end(edit: HWND, select_all: bool) {
    if select_all {
        // (0, -1) = 全选：EM_SETSEL 的 wParam/lParam 都是 32 位语义
        let _ = SendMessageW(edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
    } else {
        let len = GetWindowTextLengthW(edit).max(0) as usize;
        let _ = SendMessageW(
            edit,
            EM_SETSEL,
            Some(WPARAM(len)),
            Some(LPARAM(len as isize)),
        );
    }
}

/// 重新翻译回调（对外类型别名，避免调用方依赖 model 模块）。
pub type Retranslate = model::Retranslate;

/// 目标语言变更回调（对外别名）。
pub type LangChange = model::LangChange;

fn xy(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam.0 & 0xFFFF) as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
    (x, y)
}

/// 复制到剪贴板，并按真实结果给出反馈。
///
/// 旧实现无条件显示「已复制」——写剪贴板可能失败（被别的进程占用时
/// `OpenClipboard` 会失败），那样用户会以为复制成功、粘贴出来是旧内容。
fn copy_text(hwnd: HWND, ui: &mut model::Ui, text: &str) {
    let ok = crate::winexec::write_clipboard_text(text);
    ui.copied_ok = ok;
    ui.copied_until = Some(Instant::now() + Duration::from_millis(900));
    let _ = SetTimer(Some(hwnd), 1, 200, None);
    let _ = InvalidateRect(Some(hwnd), None, false);
}

// ── 原文编辑框 ──────────────────────────────────────────────────────────
//
// # 为什么用真 EDIT 控件而不是自绘
//
// 自绘要自己实现光标、选区、IME 组合、剪贴板、撤销 —— 全部重造一遍，
// 而且中文输入法几乎必错。标准 EDIT 控件这些全都有，子类化后只接管
// 「回车 / Esc / Ctrl+A」三个键，其余原样转发给系统过程。

/// 读编辑框当前文本。
///
/// 🔴 只能在**窗口线程**调用：`GetWindowTextW` 是同步发消息，而
/// `SetWindowTextW` 跨线程只是**投递**消息 —— 后台线程读子控件拿到的是
/// 旧值。所以提交时在窗口线程把文本同步进 `ui.original`，后台线程只用它。
fn read_edit_text(ui: &model::Ui) -> String {
    let edit = HWND(ui.edit_hwnd as *mut std::ffi::c_void);
    if edit.0.is_null() {
        return ui.original.clone();
    }
    let len = GetWindowTextLengthW(edit);
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; len as usize + 1];
    let n = GetWindowTextW(edit, &mut buf);
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// 写编辑框文本。
///
/// 🔴 会同步触发父窗口的 `EN_CHANGE`：调用方必须**先**更新 `ui.original`
/// 再调用，否则 dirty 判断会把这次写入当成用户编辑。
fn write_edit_text(ui: &model::Ui, text: &str) {
    let edit = HWND(ui.edit_hwnd as *mut std::ffi::c_void);
    if edit.0.is_null() {
        return;
    }
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let _ = SetWindowTextW(edit, PCWSTR(wide.as_ptr()));
}

/// 按当前主题重建编辑框背景画刷（旧画刷在这里释放）。
///
/// 画刷由父窗口持有并交给 `WM_CTLCOLOREDIT`：每次新建不释放会泄漏 GDI 对象。
fn rebuild_edit_brush(ui: &mut model::Ui) {
    if ui.edit_brush != 0 {
        let _ = DeleteObject(HBRUSH(ui.edit_brush as *mut std::ffi::c_void).into());
        ui.edit_brush = 0;
    }
    let th = crate::theme::of(ui.dark);
    ui.edit_brush = CreateSolidBrush(COLORREF(th.card)).0 as isize;
}

/// 创建原文编辑框（EDIT 子控件）并子类化。
fn create_src_edit(hwnd: HWND, ui: &mut model::Ui) {
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    crate::theme::set_dpi(ui.dpi);
    let rs = layout::rects(rc.right, rc.bottom);
    let class: Vec<u16> = "EDIT".encode_utf16().chain(std::iter::once(0)).collect();
    let text: Vec<u16> = ui
        .original
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // 🔴 不加 WS_VSCROLL：自绘卡片里出现一条系统滚动条会破坏观感。
    //    ES_AUTOVSCROLL 保证内容超长时仍可用滚轮/方向键滚动。
    //    不加 ES_WANTRETURN：回车由子类过程接管（提交重译），Shift+回车才换行。
    let edit = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        PCWSTR(class.as_ptr()),
        PCWSTR(text.as_ptr()),
        WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | ES_MULTILINE as u32 | ES_AUTOVSCROLL as u32),
        rs.src_edit.left,
        rs.src_edit.top,
        rs.src_edit.right - rs.src_edit.left,
        rs.src_edit.bottom - rs.src_edit.top,
        Some(hwnd),
        None,
        None,
        None,
    );
    let Ok(edit) = edit else {
        kf_log::try_log_owned(
            kf_log::Level::Warn,
            module_path!(),
            "    · [translate] 原文编辑框创建失败".to_string(),
        );
        return;
    };
    if edit.0.is_null() {
        kf_log::try_log_owned(
            kf_log::Level::Warn,
            module_path!(),
            "    · [translate] 原文编辑框创建失败（空句柄）".to_string(),
        );
        return;
    }
    // 字体与原正文一致（16 号 Microsoft YaHei UI），按当前 DPI 缩放。
    let font = paint::make_font(16, 400, crate::theme::FONT_FAMILY);
    ui.edit_font = font.0 as isize;
    let _ = SendMessageW(
        edit,
        WM_SETFONT,
        Some(WPARAM(font.0 as usize)),
        Some(LPARAM(1)),
    );
    rebuild_edit_brush(ui);
    // 子类化：保存原过程，转发时用。子窗口随父窗口销毁，无需恢复。
    ui.edit_orig_proc = get_wndproc(edit);
    EDIT_ORIG_PROC.with(|p| p.store(ui.edit_orig_proc, Ordering::SeqCst));
    set_wndproc(edit, Some(edit_proc));
    ui.edit_hwnd = edit.0 as isize;
}

thread_local! {
    /// EDIT 子类保存的原始窗口过程（每线程一个翻译窗）。
    static EDIT_ORIG_PROC: AtomicIsize = const { AtomicIsize::new(0) };
}

/// 编辑框的子类过程：只接管 回车 / Esc / Ctrl+A，其余原样转发。
///
/// 不需要 Ui 的消息直接转发给原 EDIT 过程：父窗口可能正持有 `&mut Ui`
/// （例如 `GetWindowTextW` 触发的同步 WM_GETTEXT），不能再借用父状态。
extern "system" fn edit_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let orig = EDIT_ORIG_PROC.with(|p| p.load(Ordering::SeqCst));
    if orig == 0 {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let forward = || call_wndproc_addr(orig, hwnd, msg, wparam, lparam);
    if msg != WM_KEYDOWN && msg != WM_CHAR {
        return forward();
    }
    let shift = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
    let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
    match msg {
        WM_KEYDOWN => {
            let vk = wparam.0 as u32;
            if vk == VK_ESCAPE.0 as u32 {
                // 🔴 焦点在编辑框里时父窗口收不到 Esc —— 必须转发，
                //    否则「先收语言列表、再关窗」的两级 Esc 就废了。
                let parent = GetParent(hwnd).unwrap_or_default();
                if parent.0.is_null() {
                    return forward();
                }
                return SendMessageW(parent, WM_KEYDOWN, Some(wparam), Some(lparam));
            }
            if vk == VK_A.0 as u32 && ctrl {
                // 标准 EDIT 不支持 Ctrl+A 全选（常见抱怨），这里补上。
                edit_set_caret_to_end(hwnd, true);
                return LRESULT(0);
            }
            if vk == VK_RETURN.0 as u32 && !shift {
                let parent = GetParent(hwnd).unwrap_or_default();
                if parent.0.is_null() {
                    return forward();
                }
                // 回车 = 以编辑框当前文本重新翻译
                if with_window_user_data::<model::Ui, LRESULT>(parent, |ui| {
                    submit_from_edit(parent, ui);
                    LRESULT(0)
                })
                .is_some()
                {
                    return LRESULT(0);
                }
                return forward();
            }
            forward()
        }
        WM_CHAR => {
            // 🔴 只拦 KEYDOWN 不够：`TranslateMessage` 已经生成了 WM_CHAR，
            //    多行 EDIT 是在 WM_CHAR 里插入换行的。
            //    Shift+回车（换行）放行，其余回车一律吞掉。
            if wparam.0 as u32 == 13 && !shift {
                return LRESULT(0);
            }
            forward()
        }
        _ => forward(),
    }
}

/// 把键盘焦点还给编辑框（点按钮之后调用）。
fn refocus_edit(ui: &model::Ui) {
    if ui.edit_hwnd != 0 {
        let edit = HWND(ui.edit_hwnd as *mut std::ffi::c_void);
        let _ = SetFocus(Some(edit));
    }
}

/// 用户在编辑框按回车（或点「重新翻译」）：以编辑框**当前**文本重新翻译。
fn submit_from_edit(hwnd: HWND, ui: &mut model::Ui) {
    let raw = read_edit_text(ui);
    let Some(text) = model::normalize_submit(&raw) else {
        // 空文本：不发请求、不清空原文（否则用户连「改回去」的机会都没有）
        kf_log::try_log_owned(
            kf_log::Level::Info,
            module_path!(),
            "    · [translate] 提交被忽略：原文为空".to_string(),
        );
        return;
    };
    // 🔴 先更新 original 再写回编辑框：SetWindowTextW 会同步触发 EN_CHANGE，
    //    那时 original 已是新值，dirty 判断才不会把这次写入当成用户编辑。
    ui.original = text.clone();
    ui.src_dirty = false;
    if text != raw {
        write_edit_text(ui, &text);
        // 🔴 SetWindowTextW 会把插入点重置到**开头**（实测：回车后光标跳到最前面）。
        //    提交后用户通常接着改，放回末尾才顺手。
        if ui.edit_hwnd != 0 {
            let edit = HWND(ui.edit_hwnd as *mut std::ffi::c_void);
            edit_set_caret_to_end(edit, false);
        }
    }
    if !ui.can_retry() {
        // 没有重译能力：只同步原文，界面刷新即可。
        let _ = InvalidateRect(Some(hwnd), None, false);
        return;
    }
    // 重译会按新原文 / 新语言取结果 → 之前「译文已失效」的标记必须清掉，
    // 否则用户会一直看到「待重新翻译」而结果其实已经回来了。
    ui.lang_changed_to = None;
    ui.scroll = 0;
    start_retranslate(hwnd, ui);
}

fn start_retranslate(hwnd: HWND, ui: &mut model::Ui) {
    if !ui.can_retry() {
        return;
    }
    let original = ui.original.clone();
    if ui.retranslating {
        // 🔴 翻译进行中又提交：排队（只留最新一次），当前结果回来后自动重发。
        //    直接 return 会把用户的回车静默吞掉 —— 表现为「改了没反应」。
        ui.retry_queued = Some(original);
        let _ = InvalidateRect(Some(hwnd), None, false);
        return;
    }
    ui.retranslating = true;
    ui.retry_deadline = Some(Instant::now() + RETRY_TIMEOUT);
    let _ = SetTimer(Some(hwnd), TIMER_RETRY, 1000, None);

    if let Some(callback) = ui.retranslate.clone() {
        // 原生路径：后台线程同步调用回调，结果写回 pending 槽。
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
    } else if !bridge::request(ui.win_id, &original) {
        // 插件路径：Lua 回调只能在主循环跑、且插件 HTTP 是异步的，
        // 所以只投递请求，译文由 `kf.ui.translate_update` 回填。
        ui.retranslating = false;
        ui.retry_deadline = None;
        ui.translated = "翻译未发起：翻译窗口未注册或已关闭".to_string();
        ui.scroll = 0;
    }
    let _ = InvalidateRect(Some(hwnd), None, false);
}

fn paint_window(hwnd: HWND, ui: &model::Ui) {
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

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let mut destroy = false;
    let result = with_window_user_data::<model::Ui, LRESULT>(hwnd, |ui| match msg {
        WM_PAINT => {
            paint_window(hwnd, ui);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = xy(lparam);
            let mut r = RECT::default();
            let _ = GetClientRect(hwnd, &mut r);
            crate::theme::set_dpi(ui.dpi);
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
                for (i, rc) in
                    layout::lang_picker_rects(&rs, layout::lang_options_for(&ui.target_lang).len())
                {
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
            crate::theme::set_dpi(ui.dpi);
            let rs = layout::rects(r.right, r.bottom);
            let mut hit = layout::hit_test(&rs, x, y);

            // 🔴 语言列表画在最上层 ⇒ 命中判断也必须最先。
            //    否则会点穿到被它遮住的按钮（比如译文卡的复制）。
            if ui.lang_picker_open && ui.on_lang_change.is_some() {
                let mut picked = None;
                for (i, rc) in
                    layout::lang_picker_rects(&rs, layout::lang_options_for(&ui.target_lang).len())
                {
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
                        refocus_edit(ui);
                        return LRESULT(0);
                    }
                }
            }

            match hit {
                layout::Hit::Close => {
                    // DestroyWindow 会同步重入 WM_DESTROY；等当前 Ui 借用
                    // 结束之后再销毁，否则重入的窗口过程拿不到状态。
                    destroy = true;
                    return LRESULT(0);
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
                    // 编辑框的背景画刷与文字色跟着主题走
                    rebuild_edit_brush(ui);
                    if ui.edit_hwnd != 0 {
                        let edit = HWND(ui.edit_hwnd as *mut std::ffi::c_void);
                        let _ = InvalidateRect(Some(edit), None, false);
                    }
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                layout::Hit::CopySrc => {
                    // 复制编辑框**当前**内容 —— 用户可能改了还没回车，
                    // 这时复制已提交的旧原文会让人以为复制没生效。
                    let text = read_edit_text(ui);
                    copy_text(hwnd, ui, &text);
                }
                layout::Hit::DeleteNewline => {
                    // 纯字符串处理，不改译文；原文变了要让用户看得见。
                    // 🔴 作用在编辑框当前内容上（不只是已提交的原文）。
                    let current = read_edit_text(ui);
                    let merged = model::merge_newlines(&current);
                    if merged != current {
                        ui.original = merged.clone();
                        ui.src_dirty = false;
                        write_edit_text(ui, &merged);
                        // 同上：写文本会把插入点重置到开头，放回末尾
                        if ui.edit_hwnd != 0 {
                            let edit = HWND(ui.edit_hwnd as *mut std::ffi::c_void);
                            edit_set_caret_to_end(edit, false);
                        }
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
                    } else if ui.can_retry() {
                        // 与回车同一条路：用编辑框当前文本重新翻译
                        submit_from_edit(hwnd, ui);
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
                        let saved = ui.on_lang_change.as_ref().map(|f| f(lang)).unwrap_or(false);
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
                            kf_log::try_log_owned(
                                kf_log::Level::Warn,
                                module_path!(),
                                format!(
                                    "    · [translate] 目标语言 {lang} 未能写入设置（仅本次生效）"
                                ),
                            );
                        }
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                layout::Hit::None => {}
            }
            // 🔴 点任何按钮都会让系统把焦点从编辑框夺走（DefWindowProc 在
            //    WM_LBUTTONDOWN 里 SetFocus 父窗口），还回去才能继续打字。
            refocus_edit(ui);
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
            if wparam.0 == TIMER_COPY
                && ui
                    .copied_until
                    .map(|t| t <= Instant::now())
                    .unwrap_or(false)
            {
                ui.copied_until = None;
                let _ = KillTimer(Some(hwnd), TIMER_COPY);
            }
            if wparam.0 == TIMER_RETRY {
                // 🔴 超时兜底：插件/Lua 侧没回填时，别让窗口永远停在「翻译中…」。
                let expired = ui
                    .retry_deadline
                    .map(|t| Instant::now() >= t)
                    .unwrap_or(false);
                if expired {
                    ui.retranslating = false;
                    ui.retry_deadline = None;
                    ui.retry_queued = None;
                    ui.translated = "翻译超时：30 秒内没有收到结果".to_string();
                    ui.scroll = 0;
                    kf_log::try_log_owned(
                        kf_log::Level::Warn,
                        module_path!(),
                        "    · [translate] 重译超时".to_string(),
                    );
                }
                if ui.retry_deadline.is_none() {
                    let _ = KillTimer(Some(hwnd), TIMER_RETRY);
                }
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
                            ui.scroll = 0;
                        }
                    }
                    ui.retranslating = false;
                    ui.retry_deadline = None;
                    let _ = KillTimer(Some(hwnd), TIMER_RETRY);
                }
            }
            // 翻译期间用户又提交过：现在自动重发**那次提交**的文本。
            //
            // 🔴 不写回编辑框：用户提交之后可能又改了几笔还没回车，
            //    覆盖会丢掉他的编辑。保留编辑框内容，把提示点亮即可。
            if let Some(next) = ui.retry_queued.take() {
                ui.original = next;
                ui.src_dirty = read_edit_text(ui) != ui.original;
                start_retranslate(hwnd, ui);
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
                    destroy = true;
                }
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            // 编辑框内容变了：只用来决定「原文已修改」提示亮不亮。
            let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
            if code == EN_CHANGE && lparam.0 == ui.edit_hwnd {
                let dirty = read_edit_text(ui) != ui.original;
                if dirty != ui.src_dirty {
                    ui.src_dirty = dirty;
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_CTLCOLOREDIT => {
            // 编辑框跟主题走：背景 = 卡片色，文字 = 正文色（画刷由 Ui 持有）
            let hdc = HDC(wparam.0 as *mut std::ffi::c_void);
            let th = crate::theme::of(ui.dark);
            SetTextColor(hdc, COLORREF(th.text));
            SetBkColor(hdc, COLORREF(th.card));
            LRESULT(ui.edit_brush)
        }
        // 焦点不在编辑框时（点了按钮等）：吞掉字符消息，否则 DefWindowProc
        // 会发出系统「叮」声。（这三个是常量，不能写成模式绑定，用值匹配）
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
            crate::theme::set_dpi(ui.dpi);
            let rs = layout::rects(r.right, r.bottom);
            if y < crate::theme::sc(TOP_H)
                && !layout::in_rect(&rs.pin, x, y)
                && !layout::in_rect(&rs.theme, x, y)
                && !layout::in_rect(&rs.close, x, y)
            {
                return LRESULT(HTCAPTION as isize);
            }
            LRESULT(HTCLIENT as isize)
        }
        WM_GETMINMAXINFO => {
            let _ = with_lparam_mut::<MINMAXINFO, _>(lparam, |info| {
                info.ptMinTrackSize.x = 480;
                info.ptMinTrackSize.y = 420;
            });
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(Some(hwnd), TIMER_COPY);
            let _ = KillTimer(Some(hwnd), TIMER_RETRY);
            // 注销桥：之后的 kf.ui.translate_update 找不到窗口，不会写野槽
            bridge::unregister(ui.win_id);
            // 🔴 释放 GDI 对象：漏一个就是每开一次窗泄漏一个句柄
            if ui.edit_font != 0 {
                let _ = DeleteObject(HFONT(ui.edit_font as *mut std::ffi::c_void).into());
                ui.edit_font = 0;
            }
            if ui.edit_brush != 0 {
                let _ = DeleteObject(HBRUSH(ui.edit_brush as *mut std::ffi::c_void).into());
                ui.edit_brush = 0;
            }
            bind_window_state(hwnd, std::ptr::null_mut());
            EDIT_ORIG_PROC.with(|p| p.store(0, Ordering::SeqCst));
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_CLOSE => {
            destroy = true;
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    });
    if destroy {
        let _ = DestroyWindow(hwnd);
    }
    result.unwrap_or_else(|| DefWindowProcW(hwnd, msg, wparam, lparam))
}

fn register_class() {
    use std::sync::OnceLock;
    static REG: OnceLock<()> = OnceLock::new();
    REG.get_or_init(|| {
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
fn force_foreground(hwnd: HWND) {
    let fg = GetForegroundWindow();
    let mut fg_pid = 0u32;
    let fg_tid = if fg.0.is_null() {
        0
    } else {
        GetWindowThreadProcessId(fg, Some(&mut fg_pid))
    };
    let my_tid = GetCurrentThreadId();

    let attached =
        fg_tid != 0 && fg_tid != my_tid && AttachThreadInput(my_tid, fg_tid, true).as_bool();
    let _ = SetForegroundWindow(hwnd);
    let _ = SetFocus(Some(hwnd));
    if attached {
        let _ = AttachThreadInput(my_tid, fg_tid, false);
    }
}

/// 把窗口放在鼠标附近，并夹紧到工作区。
fn place_near(anchor: (i32, i32), w: i32, h: i32) -> (i32, i32) {
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };
    let mut work = RECT::default();
    let _ = SystemParametersInfoW(
        SPI_GETWORKAREA,
        0,
        Some(&mut work as *mut _ as *mut std::ffi::c_void),
        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
    );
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
    spawn_window(make_ui(
        original,
        translated,
        provider_label,
        retranslate,
        target_lang,
        on_lang_change,
        dark,
        false,
    ));
}

/// 插件路径（`kf.ui.translate`）：重译走主循环桥，返回窗口编号。
///
/// 🔴 与 `show_result_with_lang` 的唯一差别是 `bridge_retry = true`：
/// Lua 回调只能在主线程跑、且插件的 HTTP 是异步的，窗口没法自己同步重译 ——
/// 提交后把请求投给主循环，译文由 `kf.ui.translate_update` 回填。
pub fn show_result_bridged(
    original: String,
    translated: String,
    provider_label: &str,
    target_lang: Option<String>,
    on_lang_change: Option<model::LangChange>,
    dark: Option<bool>,
) -> u64 {
    let ui = make_ui(
        original,
        translated,
        provider_label,
        None,
        target_lang,
        on_lang_change,
        dark,
        true,
    );
    let id = ui.win_id;
    spawn_window(ui);
    id
}

/// 构造窗口状态（不创建窗口）。
#[expect(
    clippy::too_many_arguments,
    reason = "窗口构造参数：每项都是独立输入，凑成结构体反而多一层间接"
)]
fn make_ui(
    original: String,
    translated: String,
    provider_label: &str,
    retranslate: Option<Retranslate>,
    target_lang: Option<String>,
    on_lang_change: Option<model::LangChange>,
    dark: Option<bool>,
    bridge_retry: bool,
) -> Box<model::Ui> {
    let pending: Arc<Mutex<Option<Result<String, String>>>> = Arc::new(Mutex::new(None));
    // 🔴 编号在这里就分配：调用方（主线程）要立刻把它返回给 Lua，
    //    而窗口在另一个线程创建，句柄由窗口线程用 `set_hwnd` 补上。
    let win_id = bridge::register(Arc::clone(&pending));
    Box::new(model::Ui {
        original,
        translated,
        provider: provider_label.to_string(),
        dark: dark.unwrap_or_else(crate::theme::system_prefers_dark),
        pinned: false,
        hot: layout::Hit::None,
        scroll: 0,
        last_max_scroll: std::cell::Cell::new(0),
        copied_until: None,
        copied_ok: true,
        retranslating: false,
        retranslate,
        pending,
        target_lang: target_lang.unwrap_or_else(|| "简体中文".to_string()),
        lang_picker_open: false,
        lang_picker_hover: None,
        on_lang_change,
        dpi: crate::theme::dpi(),
        edit_hwnd: 0,
        edit_orig_proc: 0,
        edit_font: 0,
        edit_brush: 0,
        win_id,
        bridge_retry,
        src_dirty: false,
        retry_queued: None,
        retry_deadline: None,
        lang_changed_to: None,
    })
}

/// RAII：线程退出/异常展开时先清掉窗口上的状态指针，再释放 `Box<Ui>`。
struct StateBinding(HWND);

impl Drop for StateBinding {
    fn drop(&mut self) {
        bind_window_state(self.0, std::ptr::null_mut());
    }
}

/// 在独立线程里创建窗口并跑消息循环（立即返回）。
fn spawn_window(ui: Box<model::Ui>) {
    std::thread::spawn(move || {
        let mut ui = ui;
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
        crate::theme::set_dpi(dpi);
        let win_w = crate::theme::sc(WIN_W);
        let win_h = crate::theme::sc(WIN_H);
        kf_log::try_log_owned(
            kf_log::Level::Info,
            module_path!(),
            format!(
                "    · [translate] dpi={dpi} win={win_w}x{win_h} awareness={:?}",
                GetThreadDpiAwarenessContext()
            ),
        );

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
        let win_id = ui.win_id;
        let Ok(hwnd) = hwnd else {
            bridge::unregister(win_id);
            return;
        };
        if hwnd.0.is_null() {
            bridge::unregister(win_id);
            return;
        }
        // 编辑框在绑定状态前创建：CreateWindowExW 会向父窗口同步发送
        // WM_PARENTNOTIFY，此时不应与本地 `&mut ui` 形成状态别名。
        create_src_edit(hwnd, &mut ui);
        let ui_ptr = &mut *ui as *mut model::Ui;
        bind_window_state(hwnd, ui_ptr.cast());
        let _state_binding = StateBinding(hwnd);
        bridge::set_hwnd(win_id, hwnd.0 as isize);
        // 圆角交给 DWM（见 dwmround.rs：区域裁剪与分层窗口都在
        // 微软「永远不给圆角」的名单里）。
        crate::dwmround::apply_round_corners(hwnd);
        let _ = ShowWindow(hwnd, SW_SHOW);
        // 抢前台焦点：只调 SetForegroundWindow 在「前台锁」下会被静默拒绝，
        // 导致 Esc 收不到（实测：窗口显示正常但 Esc 关不掉）。
        // AttachThreadInput 临时并入当前前台线程的输入队列后再设焦点，
        // 这是 Windows 下唯一稳定可行的做法。
        force_foreground(hwnd);
        // 以下不再直接借用本地 `ui`，全部经状态槽访问。
        let edit_hwnd =
            with_window_user_data::<model::Ui, isize>(hwnd, |ui| ui.edit_hwnd).unwrap_or(0);
        if edit_hwnd != 0 {
            let edit = HWND(edit_hwnd as *mut std::ffi::c_void);
            let _ = SetFocus(Some(edit));
            // 光标停在末尾：打开就能接着打字（追加），不用先点一下
            edit_set_caret_to_end(edit, false);
        }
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
        loop {
            let r = GetMessageW(&mut msg, None, 0, 0);
            if r.0 <= 0 {
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
}

// ── 给 Lua 宿主用的桥入口 ──────────────────────────────────────────────
//
// `bridge` 模块是窗口私有的；Lua 宿主（主线程）只需要这三个入口。

/// 取走排队中的重译请求（主循环每轮调用）。
pub fn take_retry_requests() -> Vec<(u64, String)> {
    bridge::take_requests()
}

/// 回填译文（`kf.ui.translate_update`，主线程调用）。窗口已关闭时返回 false。
pub fn deliver_translation(win_id: u64, result: Result<String, String>) -> bool {
    bridge::deliver(win_id, result)
}

/// 窗口是否还活着（主循环用它决定要不要清理 Lua 回调）。
#[allow(dead_code)] // 原用于清理 Lua 回调；Lua 已移除
pub fn is_window_alive(win_id: u64) -> bool {
    bridge::is_alive(win_id)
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
    crate::theme::set_dpi(96);
    let (w, h) = (640, 560);
    let r = layout::rects(w, h);

    // 1) 删换行按钮中心必须命中 DeleteNewline
    let cx = (r.del_nl.left + r.del_nl.right) / 2;
    let cy = (r.del_nl.top + r.del_nl.bottom) / 2;
    let hit = layout::hit_test(&r, cx, cy);
    out.push(format!(
        "del_nl rect=({},{}..{},{}) center=({cx},{cy}) hit={hit:?} {}",
        r.del_nl.left,
        r.del_nl.top,
        r.del_nl.right,
        r.del_nl.bottom,
        if hit == layout::Hit::DeleteNewline {
            "OK"
        } else {
            "FAIL"
        }
    ));

    // 2) 删换行按钮**不能**重叠「复制」的文字区
    //    文字框宽 48（19 号字两个字约 38），起点是 copy_src.right + 4
    let copy_text_left = r.copy_src.right + 4;
    let copy_text_right = copy_text_left + 48;
    out.push(format!(
        "overlap check: copy_text={copy_text_left}..{copy_text_right} del_nl.left={} {}",
        r.del_nl.left,
        if r.del_nl.left >= copy_text_right {
            "OK"
        } else {
            "FAIL(重叠)"
        }
    ));

    // 3) 语言栏中心命中 OpenLangPicker
    let lx = (r.lang_dst.left + r.lang_dst.right) / 2;
    let ly = (r.lang_dst.top + r.lang_dst.bottom) / 2;
    let lhit = layout::hit_test(&r, lx, ly);
    out.push(format!(
        "lang_dst center=({lx},{ly}) hit={lhit:?} {}",
        if lhit == layout::Hit::OpenLangPicker {
            "OK"
        } else {
            "FAIL"
        }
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
            out.push(format!(
                "  item {i} center=({ix},{iy}) picked={picked:?} FAIL"
            ));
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
