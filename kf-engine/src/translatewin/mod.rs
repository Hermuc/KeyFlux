//! 翻译结果窗口：Pot 风格的自绘卡片窗口。
//!
//! # 模块划分（低耦合、可单独测试）
//!
//! | 模块 | 职责 |
//! |---|---|
//! | theme | 「素笺 · Sujian」共享卡片主题与 DPI（`crate::theme`，与 Tip 窗 / 菜单 / QuickSwitch 浮层共用） |
//! | layout | 布局矩形与命中测试（纯函数，可单测） |
//! | model | 单窗口状态 Ui（含自管理输入框编辑状态） |
//! | paint | winsafe GDI 绘制（只读 Ui） |
//! | 本文件 | 窗口类、消息循环、事件分发 |
//!
//! # 输入框
//!
//! 旧实现用原生 EDIT 子控件；winhost 不支持安全 `parent_hwnd` 创建子窗口，
//! 因此改为父窗口自管理输入文本：WM_CHAR / WM_IME_CHAR 追加字符，WM_KEYDOWN
//! 处理退格、删除、方向键、回车 / Esc、Ctrl+A/C/V/X；输入区由 `paint` 自绘。
//!
//! # 多窗口
//!
//! 每个窗口一份 `Rc<RefCell<Ui>>`，由窗口过程闭包捕获；不再用全局单例，
//! 同时打开多个翻译窗口也不会互相串内容。

mod layout;
mod model;
mod paint;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kf_win::winhost::{self, WindowOpts};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    VK_A, VK_BACK, VK_C, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT,
    VK_RETURN, VK_RIGHT, VK_SHIFT, VK_UP, VK_V, VK_X,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DROPSHADOW, CS_HREDRAW, CS_VREDRAW, HTCAPTION, HTCLIENT, WM_CHAR, WM_CLOSE, WM_DESTROY,
    WM_ERASEBKGND, WM_IME_CHAR, WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION, WM_IME_STARTCOMPOSITION,
    WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCHITTEST,
    WM_PAINT, WM_SETFOCUS, WM_SYSCHAR, WM_TIMER, WS_EX_TOPMOST, WS_POPUP,
};
use winsafe::{self as w, co};

const CLASS_NAME: &str = "KeyFlux_TranslateWindow";
const WIN_W: i32 = 640;
const WIN_H: i32 = 560;
const TOP_H: i32 = 44;

/// 定时器编号：复制反馈（200ms）。
const TIMER_COPY: usize = 1;
/// 定时器编号：重译超时检查（1s）。
const TIMER_RETRY: usize = 2;
/// 定时器编号：后台重译结果轮询（50ms）。
///
/// winsafe 没有安全 PostMessageW，后台线程只把结果写入 `pending` 槽；
/// 重译期间用定时器把窗口线程唤醒，在 WM_TIMER 里取结果。
const TIMER_POLL: usize = 3;
/// 重译超时：到点还没结果就复位，避免窗口永远停在「翻译中…」。
///
/// 取 30 秒：HTTP 超时是配置里的 timeout_ms（默认 15s 量级），
/// 30 秒足够覆盖正常请求。
const RETRY_TIMEOUT: Duration = Duration::from_secs(30);

/// 重新翻译回调（对外类型别名，避免调用方依赖 model 模块）。
pub type Retranslate = model::Retranslate;

/// 目标语言变更回调（对外别名）。
pub type LangChange = model::LangChange;

fn xy(lparam: isize) -> (i32, i32) {
    let x = (lparam & 0xFFFF) as i16 as i32;
    let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
    (x, y)
}

/// 复制到剪贴板，并按真实结果给出反馈。
fn copy_text(ws: &w::HWND, ui: &mut model::Ui, text: &str) {
    let ok = crate::winexec::write_clipboard_text(text);
    ui.copied_ok = ok;
    ui.copied_until = Some(Instant::now() + Duration::from_millis(900));
    let _ = ws.SetTimer(TIMER_COPY, 200, None);
    let _ = ws.InvalidateRect(None, false);
}

fn refresh_dirty(ui: &mut model::Ui) {
    ui.src_dirty = ui.edit_text != ui.original;
}

/// 用户提交（回车或点「重新翻译」）：以输入框**当前**文本重新翻译。
fn submit_from_edit(ws: &w::HWND, ui: &mut model::Ui) {
    let Some(_text) = ui.edit_commit() else {
        // 空文本：不发请求、不清空原文（否则用户连「改回去」的机会都没有）
        kf_log::try_log_owned(
            kf_log::Level::Info,
            module_path!(),
            "    · [translate] 提交被忽略：原文为空".to_string(),
        );
        return;
    };
    if !ui.can_retry() {
        // 没有重译能力：只同步原文，界面刷新即可。
        let _ = ws.InvalidateRect(None, false);
        return;
    }
    // 重译会按新原文 / 新语言取结果 → 之前「译文已失效」的标记必须清掉，
    // 否则用户会一直看到「待重新翻译」而结果其实已经回来了。
    ui.lang_changed_to = None;
    ui.scroll = 0;
    start_retranslate(ws, ui);
}

fn start_retranslate(ws: &w::HWND, ui: &mut model::Ui) {
    if !ui.can_retry() {
        return;
    }
    let original = ui.original.clone();
    if ui.retranslating {
        // 🔴 翻译进行中又提交：排队（只留最新一次），当前结果回来后自动重发。
        ui.retry_queued = Some(original);
        let _ = ws.InvalidateRect(None, false);
        return;
    }
    ui.retranslating = true;
    ui.retry_deadline = Some(Instant::now() + RETRY_TIMEOUT);
    let _ = ws.SetTimer(TIMER_RETRY, 1000, None);
    let _ = ws.SetTimer(TIMER_POLL, 50, None);

    if let Some(callback) = ui.retranslate.clone() {
        // 后台线程同步调用回调，结果写回 pending 槽；由 TIMER_POLL 唤醒窗口线程取走。
        let pending = Arc::clone(&ui.pending);
        std::thread::spawn(move || {
            let result = callback(&original);
            if let Ok(mut slot) = pending.lock() {
                *slot = Some(result);
            }
        });
    } else {
        ui.retranslating = false;
        ui.retry_deadline = None;
        let _ = ws.KillTimer(TIMER_RETRY);
        let _ = ws.KillTimer(TIMER_POLL);
    }
    let _ = ws.InvalidateRect(None, false);
}

/// 取回后台重译结果（若有），返回是否取到了新结果。
fn apply_pending(ws: &w::HWND, ui: &mut model::Ui) -> bool {
    let mut got = false;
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
            let _ = ws.KillTimer(TIMER_RETRY);
            let _ = ws.KillTimer(TIMER_POLL);
            got = true;
        }
    }
    if got {
        // 翻译期间用户又提交过：现在自动重发**那次提交**的文本。
        //
        // 🔴 不覆盖输入框：用户提交之后可能又改了几笔还没回车，
        //    覆盖会丢掉他的编辑。保留输入框内容，把提示点亮即可。
        if let Some(next) = ui.retry_queued.take() {
            ui.original = next;
            refresh_dirty(ui);
            start_retranslate(ws, ui);
        }
        let _ = ws.InvalidateRect(None, false);
    }
    got
}

/// 应用一次语言选择（鼠标点击与键盘上下选择共用）。
fn apply_lang_pick(ws: &w::HWND, ui: &mut model::Ui, i: usize) {
    let options = layout::lang_options_for(&ui.target_lang);
    let lang = options.get(i).map(String::as_str).unwrap_or("");
    if lang.is_empty() {
        return;
    }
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
            format!("    · [translate] 目标语言 {lang} 未能写入设置（仅本次生效）"),
        );
    }
    let _ = ws.InvalidateRect(None, false);
}

fn paint_window(ws: &w::HWND, ui: &model::Ui) {
    let Ok(guard) = ws.BeginPaint() else {
        return;
    };
    let hdc: &w::HDC = &guard;
    let rc = ws.GetClientRect().unwrap_or_default();
    let (w, h) = (rc.right.max(1), rc.bottom.max(1));
    let Ok(mem_guard) = hdc.CreateCompatibleDC() else {
        paint::paint(hdc, ui, w, h);
        return;
    };
    let mem: &w::HDC = &mem_guard;
    if let Ok(bmp) = hdc.CreateCompatibleBitmap(w, h) {
        if let Ok(_old) = mem.SelectObject(&*bmp) {
            paint::paint(mem, ui, w, h);
            let _ = hdc.BitBlt(
                w::POINT::with(0, 0),
                w::SIZE::with(w, h),
                mem,
                w::POINT::with(0, 0),
                co::ROP::SRCCOPY,
            );
        }
    }
}

/// 处理一条窗口消息（winhost 回调：`Some` 拦截，`None` 交给默认窗口过程）。
fn handle_message(
    hwnd: HWND,
    msg: u32,
    wparam: usize,
    lparam: isize,
    state: &Rc<RefCell<model::Ui>>,
) -> Option<isize> {
    let ws = winhost::to_winsafe(hwnd)?;
    let Ok(mut guard) = state.try_borrow_mut() else {
        return None;
    };
    let ui = &mut *guard;

    match msg {
        WM_PAINT => {
            paint_window(&ws, ui);
            Some(0)
        }
        WM_ERASEBKGND => Some(1),
        WM_MOUSEMOVE => {
            let (x, y) = xy(lparam);
            let rc = ws.GetClientRect().unwrap_or_default();
            crate::theme::set_dpi(ui.dpi);
            let rs = layout::rects(rc.right, rc.bottom);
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
                let _ = ws.InvalidateRect(None, false);
            }
            Some(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = xy(lparam);
            let rc = ws.GetClientRect().unwrap_or_default();
            crate::theme::set_dpi(ui.dpi);
            let rs = layout::rects(rc.right, rc.bottom);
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
                        let _ = ws.SetFocus();
                        ui.focused = true;
                        let _ = ws.InvalidateRect(None, false);
                        return Some(0);
                    }
                }
            }

            match hit {
                layout::Hit::Close => {
                    // 销毁由消息循环在回调外执行，避免重入窗口过程拿不到状态。
                    ui.want_close = true;
                    return Some(0);
                }
                layout::Hit::Pin => {
                    ui.pinned = !ui.pinned;
                    let after = if ui.pinned {
                        co::HWND_PLACE::TOPMOST
                    } else {
                        co::HWND_PLACE::NOTOPMOST
                    };
                    let _ = ws.SetWindowPos(
                        w::HwndPlace::Place(after),
                        w::POINT::default(),
                        w::SIZE::default(),
                        co::SWP::NOMOVE | co::SWP::NOSIZE,
                    );
                    let _ = ws.InvalidateRect(None, false);
                }
                layout::Hit::Theme => {
                    ui.dark = !ui.dark;
                    let _ = ws.InvalidateRect(None, false);
                }
                layout::Hit::CopySrc => {
                    // 复制输入框**当前**内容 —— 用户可能改了还没回车，
                    // 这时复制已提交的旧原文会让人以为复制没生效。
                    let text = ui.edit_text.clone();
                    copy_text(&ws, ui, &text);
                }
                layout::Hit::DeleteNewline => {
                    // 纯字符串处理，不改译文；原文变了要让用户看得见。
                    // 🔴 作用在输入框当前内容上（不只是已提交的原文）。
                    let current = ui.edit_text.clone();
                    let merged = model::merge_newlines(&current);
                    if merged != current {
                        ui.original = merged.clone();
                        ui.src_dirty = false;
                        ui.edit_reset_text(&merged);
                        let _ = ws.InvalidateRect(None, false);
                    }
                }
                layout::Hit::CopyDst => {
                    // 译文已过期（切过目标语言）：不要静默复制旧语言的译文，
                    // 那会让用户以为复制的是当前语言的版本。
                    if ui.lang_changed_to.is_none() {
                        let text = ui.translated.clone();
                        copy_text(&ws, ui, &text);
                    }
                }
                layout::Hit::CopyMain => {
                    if ui.lang_changed_to.is_some() {
                        // 同上：过期状态下不复制
                    } else if ui.can_retry() {
                        // 与回车同一条路：用输入框当前文本重新翻译
                        submit_from_edit(&ws, ui);
                    } else {
                        let text = ui.translated.clone();
                        copy_text(&ws, ui, &text);
                    }
                }
                layout::Hit::OpenLangPicker => {
                    if ui.on_lang_change.is_some() {
                        ui.lang_picker_open = !ui.lang_picker_open;
                        ui.lang_picker_hover = None;
                        let _ = ws.InvalidateRect(None, false);
                    }
                }
                layout::Hit::LangPick(i) => apply_lang_pick(&ws, ui, i),
                layout::Hit::None => {}
            }
            // 点任何按钮都会让系统把焦点从窗口夺走；还回去才能继续打字。
            let _ = ws.SetFocus();
            ui.focused = true;
            let _ = ws.InvalidateRect(None, false);
            Some(0)
        }
        WM_MOUSEWHEEL => {
            // 滚轮一格 = WHEEL_DELTA(120)；向上滚 delta 为正，偏移应减小。
            // 夹紧交给 paint 用 max_scroll 计算的上界（这里只知道下界 0）。
            let delta = ((wparam >> 16) & 0xFFFF) as u16 as i16 as i32;
            let steps = delta / 120;
            let max = ui.last_max_scroll.get();
            ui.scroll = (ui.scroll - steps * 48).clamp(0, max);
            let _ = ws.InvalidateRect(None, false);
            Some(0)
        }
        WM_TIMER => {
            if wparam == TIMER_COPY
                && ui
                    .copied_until
                    .map(|t| t <= Instant::now())
                    .unwrap_or(false)
            {
                ui.copied_until = None;
                let _ = ws.KillTimer(TIMER_COPY);
            }
            if wparam == TIMER_POLL {
                apply_pending(&ws, ui);
            }
            if wparam == TIMER_RETRY {
                // 🔴 超时兜底：回调没回填时，别让窗口永远停在「翻译中…」。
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
                    let _ = ws.KillTimer(TIMER_POLL);
                    kf_log::try_log_owned(
                        kf_log::Level::Warn,
                        module_path!(),
                        "    · [translate] 重译超时".to_string(),
                    );
                }
                if ui.retry_deadline.is_none() {
                    let _ = ws.KillTimer(TIMER_RETRY);
                    let _ = ws.KillTimer(TIMER_POLL);
                }
            }
            let _ = ws.InvalidateRect(None, false);
            Some(0)
        }
        WM_KEYDOWN => {
            let vk = wparam as u32;
            let shift = kf_win::input::is_key_down_sync(VK_SHIFT.0);
            let ctrl = kf_win::input::is_key_down_sync(VK_CONTROL.0);

            if vk == VK_ESCAPE.0 as u32 {
                // 🔴 Esc 分两级：列表开着先收列表，再按一次才关窗。
                if ui.lang_picker_open {
                    ui.lang_picker_open = false;
                    ui.lang_picker_hover = None;
                    let _ = ws.InvalidateRect(None, false);
                } else {
                    ui.want_close = true;
                }
                return Some(0);
            }

            // 语言列表展开时：上下选择、回车确认。
            if ui.lang_picker_open && ui.on_lang_change.is_some() {
                let options = layout::lang_options_for(&ui.target_lang);
                let current = ui.lang_picker_hover.unwrap_or_else(|| {
                    options
                        .iter()
                        .position(|o| *o == ui.target_lang)
                        .unwrap_or(0)
                });
                if vk == VK_UP.0 as u32 || vk == VK_DOWN.0 as u32 {
                    let next = if vk == VK_UP.0 as u32 {
                        current.saturating_sub(1)
                    } else {
                        (current + 1).min(options.len().saturating_sub(1))
                    };
                    ui.lang_picker_hover = Some(next);
                    let _ = ws.InvalidateRect(None, false);
                    return Some(0);
                }
                if vk == VK_RETURN.0 as u32 {
                    ui.swallow_char = true;
                    apply_lang_pick(&ws, ui, current);
                    return Some(0);
                }
            }

            match vk {
                v if v == VK_RETURN.0 as u32 => {
                    // TranslateMessage 已经排了一条 WM_CHAR(13)，这里一并吞掉。
                    ui.swallow_char = true;
                    if shift {
                        ui.edit_insert("\n");
                        refresh_dirty(ui);
                    } else {
                        submit_from_edit(&ws, ui);
                    }
                    let _ = ws.InvalidateRect(None, false);
                }
                v if v == VK_BACK.0 as u32 => {
                    if ui.edit_backspace() {
                        refresh_dirty(ui);
                    }
                    let _ = ws.InvalidateRect(None, false);
                }
                v if v == VK_DELETE.0 as u32 => {
                    if ui.edit_delete() {
                        refresh_dirty(ui);
                    }
                    let _ = ws.InvalidateRect(None, false);
                }
                v if v == VK_LEFT.0 as u32 => {
                    ui.edit_move_left();
                    let _ = ws.InvalidateRect(None, false);
                }
                v if v == VK_RIGHT.0 as u32 => {
                    ui.edit_move_right();
                    let _ = ws.InvalidateRect(None, false);
                }
                v if v == VK_HOME.0 as u32 => {
                    ui.edit_move_home();
                    let _ = ws.InvalidateRect(None, false);
                }
                v if v == VK_END.0 as u32 => {
                    ui.edit_move_end();
                    let _ = ws.InvalidateRect(None, false);
                }
                v if v == VK_A.0 as u32 && ctrl => {
                    ui.edit_select_all();
                    let _ = ws.InvalidateRect(None, false);
                }
                v if v == VK_C.0 as u32 && ctrl => {
                    if !ui.edit_text.is_empty() {
                        let _ = crate::winexec::write_clipboard_text(&ui.edit_text);
                    }
                }
                v if v == VK_X.0 as u32 && ctrl => {
                    if ui.edit_select_all {
                        let _ = crate::winexec::write_clipboard_text(&ui.edit_text);
                        ui.edit_text.clear();
                        ui.edit_caret = 0;
                        ui.edit_select_all = false;
                        refresh_dirty(ui);
                        let _ = ws.InvalidateRect(None, false);
                    }
                }
                v if v == VK_V.0 as u32 && ctrl => {
                    if let Some(pasted) = crate::winexec::read_clipboard_text() {
                        let cleaned = pasted.replace("\r\n", "\n").replace('\r', "\n");
                        ui.edit_insert(&cleaned);
                        refresh_dirty(ui);
                        let _ = ws.InvalidateRect(None, false);
                    }
                }
                _ => {}
            }
            Some(0)
        }
        WM_KEYUP => Some(0),
        WM_CHAR => {
            if ui.swallow_char {
                ui.swallow_char = false;
                return Some(0);
            }
            let code = wparam as u32;
            if code < 0x20 || code == 0x7F {
                return Some(0);
            }
            let changed = if code <= 0xFFFF {
                ui.edit_push_utf16(code as u16)
            } else if let Some(ch) = char::from_u32(code) {
                let mut buf = [0u8; 4];
                ui.edit_insert(ch.encode_utf8(&mut buf));
                true
            } else {
                false
            };
            if changed {
                refresh_dirty(ui);
                let _ = ws.InvalidateRect(None, false);
            }
            Some(0)
        }
        WM_IME_CHAR => {
            let code = wparam as u32;
            if code >= 0x20 && code != 0x7F {
                let changed = if code <= 0xFFFF {
                    ui.edit_push_utf16(code as u16)
                } else if let Some(ch) = char::from_u32(code) {
                    let mut buf = [0u8; 4];
                    ui.edit_insert(ch.encode_utf8(&mut buf));
                    true
                } else {
                    false
                };
                if changed {
                    refresh_dirty(ui);
                    let _ = ws.InvalidateRect(None, false);
                }
            }
            Some(0)
        }
        WM_IME_STARTCOMPOSITION => {
            ui.ime_composing = true;
            let _ = ws.InvalidateRect(None, false);
            // 交给默认过程继续管理 IME 组字窗
            None
        }
        WM_IME_COMPOSITION => None,
        WM_IME_ENDCOMPOSITION => {
            ui.ime_composing = false;
            let _ = ws.InvalidateRect(None, false);
            None
        }
        WM_SYSCHAR => Some(0),
        WM_SETFOCUS => {
            ui.focused = true;
            let _ = ws.InvalidateRect(None, false);
            Some(0)
        }
        WM_KILLFOCUS => {
            ui.focused = false;
            let _ = ws.InvalidateRect(None, false);
            Some(0)
        }
        WM_NCHITTEST => {
            let sx = (lparam & 0xFFFF) as i16 as i32;
            let sy = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let wr = ws.GetWindowRect().unwrap_or_default();
            let rc = ws.GetClientRect().unwrap_or_default();
            let x = sx - wr.left;
            let y = sy - wr.top;
            crate::theme::set_dpi(ui.dpi);
            let rs = layout::rects(rc.right, rc.bottom);
            if y < crate::theme::sc(TOP_H)
                && !layout::in_rect(&rs.pin, x, y)
                && !layout::in_rect(&rs.theme, x, y)
                && !layout::in_rect(&rs.close, x, y)
            {
                return Some(HTCAPTION as isize);
            }
            Some(HTCLIENT as isize)
        }
        WM_DESTROY => {
            let _ = ws.KillTimer(TIMER_COPY);
            let _ = ws.KillTimer(TIMER_RETRY);
            let _ = ws.KillTimer(TIMER_POLL);
            winhost::quit_message();
            Some(0)
        }
        WM_CLOSE => {
            ui.want_close = true;
            Some(0)
        }
        _ => None,
    }
}

/// 可靠地把窗口推到前台并取得键盘焦点。
///
/// # 为什么不能只调 SetForegroundWindow
///
/// Windows 有「前台激活锁」：非前台进程调用 SetForegroundWindow 会被
/// 静默拒绝（返回 false，窗口只闪烁任务栏）。标准解法是 AttachThreadInput
/// 把本线程挂到「当前前台窗口所属线程」的输入队列上，设置完立刻 Detach。
fn force_foreground(ws: &w::HWND) {
    let fg = w::HWND::GetForegroundWindow();
    let my_tid = w::GetCurrentThreadId();
    let fg_tid = fg.map(|f| f.GetWindowThreadProcessId().0).unwrap_or(0);
    let attached =
        fg_tid != 0 && fg_tid != my_tid && kf_win::input::attach_thread_input(my_tid, fg_tid, true);
    ws.SetForegroundWindow();
    ws.SetFocus();
    if attached {
        let _ = kf_win::input::attach_thread_input(my_tid, fg_tid, false);
    }
}

/// 把窗口放在鼠标附近，并夹紧到工作区。
fn place_near(anchor: (i32, i32), w: i32, h: i32) -> (i32, i32) {
    let (left, top, right, bottom) = kf_win::api::primary_work_area().unwrap_or((0, 0, 0, 0));
    let (ax, ay) = anchor;
    let mut x = ax + 16;
    let mut y = ay + 16;
    if x + w > right {
        x = right - w - 8;
    }
    if y + h > bottom {
        y = bottom - h - 8;
    }
    if x < left {
        x = left + 8;
    }
    if y < top {
        y = top + 8;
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
    ));
}

/// 构造窗口状态（不创建窗口）。
fn make_ui(
    original: String,
    translated: String,
    provider_label: &str,
    retranslate: Option<Retranslate>,
    target_lang: Option<String>,
    on_lang_change: Option<model::LangChange>,
    dark: Option<bool>,
) -> Box<model::Ui> {
    let pending: Arc<Mutex<Option<Result<String, String>>>> = Arc::new(Mutex::new(None));
    let edit_text = original.clone();
    let edit_caret = edit_text.len();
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
        edit_text,
        edit_caret,
        edit_select_all: false,
        pending_high: None,
        swallow_char: false,
        ime_composing: false,
        focused: false,
        want_close: false,
        src_dirty: false,
        retry_queued: None,
        retry_deadline: None,
        lang_changed_to: None,
    })
}

/// 在独立线程里创建窗口并跑消息循环（立即返回）。
fn spawn_window(ui: Box<model::Ui>) {
    std::thread::spawn(move || {
        // DPI 感知由可执行清单声明为 PerMonitorV2（覆盖进程内全部线程，见
        // kf-engine/build.rs）。系统 DPI 取自主显示器（语义同 GetDpiForSystem）。
        let dpi = kf_win::api::system_dpi();
        crate::theme::set_dpi(dpi);
        let win_w = crate::theme::sc(WIN_W);
        let win_h = crate::theme::sc(WIN_H);
        kf_log::try_log_owned(
            kf_log::Level::Info,
            module_path!(),
            format!("    · [translate] dpi={dpi} win={win_w}x{win_h}"),
        );

        let _ = winhost::register_class(CLASS_NAME, (CS_HREDRAW | CS_VREDRAW | CS_DROPSHADOW).0);
        let pt = w::GetCursorPos().unwrap_or_default();
        let (x, y) = place_near((pt.x, pt.y), win_w, win_h);
        let state = Rc::new(RefCell::new(*ui));
        let state_for_proc = Rc::clone(&state);
        let opts = WindowOpts {
            class_name: CLASS_NAME,
            title: "KeyFlux 翻译",
            visible: false,
            style: WS_POPUP.0,
            ex_style: WS_EX_TOPMOST.0,
            x,
            y,
            width: win_w,
            height: win_h,
        };
        let hwnd = match winhost::create_window(opts, move |h, msg, wp, lp| {
            handle_message(h, msg, wp, lp, &state_for_proc)
        }) {
            Ok(h) => h,
            Err(error) => {
                kf_log::try_log_owned(
                    kf_log::Level::Warn,
                    module_path!(),
                    format!("    · [translate] 窗口创建失败: {error}"),
                );
                return;
            }
        };
        let Some(ws) = winhost::to_winsafe(hwnd) else {
            let _ = winhost::destroy_window(hwnd);
            return;
        };
        let _ = ws.ShowWindow(co::SW::SHOW);
        // 抢前台焦点：只调 SetForegroundWindow 在「前台锁」下会被静默拒绝，
        // 导致 Esc 收不到（实测：窗口显示正常但 Esc 关不掉）。
        force_foreground(&ws);
        let _ = ws.SetWindowPos(
            w::HwndPlace::Place(co::HWND_PLACE::TOPMOST),
            w::POINT::default(),
            w::SIZE::default(),
            co::SWP::NOMOVE | co::SWP::NOSIZE,
        );
        let _ = ws.InvalidateRect(None, false);

        let _ = winhost::run_loop(|| {
            // 关闭请求由消息循环在窗口过程之外执行，避免 DestroyWindow 同步
            // 重入 WM_DESTROY 时拿不到窗口状态。
            let want_close = state.borrow().want_close;
            if want_close {
                let _ = ws.DestroyWindow();
                winhost::quit_message();
            }
            false
        });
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
