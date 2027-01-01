//! 唯一 Win32→core 翻译层 (design C §2.7 `wndproc`)。
//!
//! 窗口由 `kf_win::winhost`（win-win + winsafe）托管；本模块导出
//! `handle_message(hwnd, msg, wp, lp, shell) -> Option<isize>`：返回 `Some(r)`
//! 表示已处理，返回 `None` 交默认窗口过程（含 `WM_CLOSE` 默认销毁链）。
//!
//! 分派表 = 协议速查表 (spec.md:162-172) 的逐行翻译, 仅下列分支:
//!   0x401 / 0x402 / 0x403 / WM_CHAR / WM_PAINT / WM_DESTROY
//!   (+ 2026-10-04 结果列表面板: 0x406 WM_COPYDATA / 0x407 / 0x408 / 鼠标三消息)。
//!
//! 保留旧窗口消息路径以兼容外部 AHK 脚本；新引擎改走 `win::control` 的安全命名
//! 管道（同一套协议语义在 UI 线程由 `drain_control` 执行）。
//!
//! 窗口高度与结果列表: `Shell.cur_h` = 当前窗口高 = 基准高 + `geometry::list_extra_px`。

use kf_win::winhost::{self, CopyData};
use kf_win::winsafe::{self as w, co};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    WM_DESTROY, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_TIMER,
};

use crate::config;
use crate::geometry::{self, FrameGeom};
use crate::protocol::{on_event, AppEvent, AppState, Command};
use crate::render::{BackendError, FrameState, RenderBackend};
use crate::results;
use crate::search::bridge::note_channel;
use crate::skin::Skin;
use crate::sound::SoundBackend;
use crate::win::control::{ControlShared, UiCommand};
use crate::win::dpi;
use crate::win::error;

const WM_CLOSE_VAL: u32 = 0x0010;

/// 一进程一窗口 (R31): 全部会话状态挂在唯一 HWND 上。
pub struct Shell {
    /// 皮肤 (R26: 构造期读一次)
    pub skin: Skin,
    /// 会话状态 (文本 + 可见性 + 淡出时长 + 结果列表, R22)
    pub state: AppState,
    /// DPI (R12: on_create 一次定案; dpi.0 = dpiX, dpi.1 = dpiY)
    pub dpi: (f64, f64),
    /// **基准**窗口几何存值 (R12: 0x401 显示用创建期存值 X/Y, 不重算; 高 = 无列表态)
    pub geom: FrameGeom,
    /// 当前窗口高 (基准高 + 结果列表附加高; 无列表时 == geom.h)
    pub cur_h: i32,
    /// 渲染后端 (design C §2.3 唯一渲染缝)
    pub backend: Box<dyn RenderBackend>,
    /// 音效后端 (R24)
    pub sound: Box<dyn SoundBackend>,
    /// 渲染设备是否已初始化 (R23 懒创建: 首个 WM_PAINT / 0x401 预绘)
    pub inited: bool,
    /// IME 组合态 (2026-10-04 扩展: WM_IME_START/END 维护; 0x404 查询; 回车语义判定)
    pub composing: bool,
    /// 0x40C 查询桥旧引擎兼容路径 (WM_COPYDATA 'KFC1'): Everything IPC 客户端缓存
    /// + 共享内存镜像段。新引擎走命名管道后台服务（`bridge::spawn_query_server`）。
    pub ipc: crate::search::bridge::Bridge,
    /// 安全控制通道共享状态（管道服务线程 ↔ UI 线程）。
    pub control: ControlShared,
}

/// FrameState 构造 (字段级借用 —— 宏原地展开, 保证只借 state/skin/dpi/geom,
/// 与 `backend` 的可变借用不相交, 供 init/redraw/paint/resize 复用)。
macro_rules! frame_state {
    ($shell:expr) => {
        FrameState {
            text: $shell.state.text.units(),
            skin: &$shell.skin,
            dpi: $shell.dpi.0,
            width_px: $shell.geom.w,
            height_px: $shell.cur_h,
            base_height_px: $shell.geom.h,
            results: &$shell.state.results,
            badge: $shell.state.badge,
            search_mode: $shell.state.badge.is_some(),
            highlight_query: $shell.state.bridge_query.as_deref(),
        }
    };
}

/// 当前 Shift 是否按下（GetKeyState 同步状态；理由见原实现注释）。
fn shift_is_down() -> bool {
    kf_win::input::is_key_down_sync(0x10)
}

/// 把当前文本缓冲快照发布给控制服务线程（读回不唤醒 UI）。
fn publish_text(shell: &Shell) {
    shell
        .control
        .set_text(String::from_utf16_lossy(shell.state.text.units()));
}

/// 窗口创建后初始化: R11 几何一次定案 (R12: 之后不再查询); 列表可视行数按屏幕收敛。
pub(crate) fn on_create(hwnd: HWND, shell: &mut Shell) -> Result<(), String> {
    let (dx, dy) =
        dpi::monitor_dpi(hwnd).map_err(|hr| format!("GetDpiForWindow failed (HRESULT {hr:#X})"))?;
    let sw = w::GetSystemMetrics(co::SM::CXSCREEN);
    let sh = w::GetSystemMetrics(co::SM::CYSCREEN);
    let geom = geometry::window_rect(dx, dy, sw, sh, &shell.skin);
    shell.dpi = (dx, dy);
    shell.geom = geom;
    shell.cur_h = geom.h;
    shell
        .state
        .results
        .set_visible_max(geometry::max_list_rows(dx, sh, geom.y, geom.h));
    let ws = winhost::to_winsafe(hwnd).ok_or_else(|| "window handle not found".to_string())?;
    ws.SetWindowPos(
        w::HwndPlace::None,
        w::POINT {
            x: geom.x,
            y: geom.y,
        },
        w::SIZE {
            cx: geom.w,
            cy: geom.h,
        },
        co::SWP::NOZORDER | co::SWP::NOACTIVATE,
    )
    .map_err(|e| format!("SetWindowPos failed: {e}"))?;
    publish_text(shell);
    Ok(())
}

/// 指令执行 (Win32 侧)。渲染失败 → R29 弹窗终止。
fn execute(shell: &mut Shell, hwnd: HWND, cmds: Vec<Command>) {
    let ws = winhost::to_winsafe(hwnd);
    for cmd in cmds {
        match cmd {
            Command::PlaySound(key) => shell.sound.play(key),
            Command::Redraw { pre_show } => {
                if let Err(e) = redraw(shell, hwnd, ws.as_ref(), pre_show) {
                    error::fatal(file!(), line!(), &format!("render failed: {e}"), e.hresult);
                }
            }
            Command::RedrawRows { prev } => {
                if let Err(e) = repaint_rows(shell, hwnd, prev) {
                    error::fatal(file!(), line!(), &format!("render failed: {e}"), e.hresult);
                }
            }
            Command::Relayout => {
                if let Err(e) = relayout(shell, ws.as_ref()) {
                    error::fatal(
                        file!(),
                        line!(),
                        &format!("relayout failed: {e}"),
                        e.hresult,
                    );
                }
            }
            Command::ShowWindow => {
                if let Some(h) = ws.as_ref() {
                    let _ = h.SetWindowPos(
                        w::HwndPlace::Place(co::HWND_PLACE::TOPMOST),
                        w::POINT {
                            x: shell.geom.x,
                            y: shell.geom.y,
                        },
                        w::SIZE { cx: 0, cy: 0 },
                        co::SWP::NOSIZE | co::SWP::NOACTIVATE | co::SWP::SHOWWINDOW,
                    );
                }
            }
            Command::BeginFade { duration_secs } => shell.backend.fade_out(duration_secs),
            Command::HideWindow => {
                if let Some(h) = ws.as_ref() {
                    h.ShowWindow(co::SW::HIDE);
                }
                shell.backend.on_hidden();
            }
            Command::Quit => w::PostQuitMessage(0),
        }
    }
}

fn invalidate(ws: Option<&w::HWND>) {
    if let Some(h) = ws {
        let _ = h.InvalidateRect(None, false);
    }
}

/// 结果列表结构变化 (项集/展开/收起): 重算窗口高 → 需要时 SetWindowPos + 后端区域重建
/// → 同步预绘。
fn relayout(shell: &mut Shell, ws: Option<&w::HWND>) -> Result<(), BackendError> {
    let h = shell.geom.h + geometry::list_extra_px(shell.state.results.visible_rows(), shell.dpi.0);
    if h != shell.cur_h {
        shell.cur_h = h;
        if let Some(hwnd_ws) = ws {
            let _ = hwnd_ws.SetWindowPos(
                w::HwndPlace::Place(co::HWND_PLACE::TOPMOST),
                w::POINT {
                    x: shell.geom.x,
                    y: shell.geom.y,
                },
                w::SIZE {
                    cx: shell.geom.w,
                    cy: h,
                },
                co::SWP::NOACTIVATE,
            );
        }
        if shell.inited {
            let st = frame_state!(shell);
            shell.backend.resize(&st)?;
        }
    }
    if shell.inited {
        let st = frame_state!(shell);
        shell.backend.pre_show(&st)?;
    }
    invalidate(ws);
    Ok(())
}

/// Redraw 指令: pre_show = 0x401 的同步预绘, 否则 InvalidateRect 走下一绘制周期。
fn redraw(
    shell: &mut Shell,
    hwnd: HWND,
    ws: Option<&w::HWND>,
    pre_show: bool,
) -> Result<(), BackendError> {
    if !shell.inited {
        init_backend(shell, hwnd)?;
    }
    if pre_show {
        let st = frame_state!(shell);
        shell.backend.pre_show(&st)?;
    }
    invalidate(ws);
    Ok(())
}

/// WM_PAINT: 全窗口自绘 + ValidateRect (R23, 在 backend 内完成)。
fn on_paint(shell: &mut Shell, hwnd: HWND) -> Result<(), BackendError> {
    if !shell.inited {
        init_backend(shell, hwnd)?;
    }
    let st = frame_state!(shell);
    shell.backend.paint(&st)
}

/// 选择变化的增量重绘 (Command::RedrawRows)。
fn repaint_rows(shell: &mut Shell, hwnd: HWND, prev: i32) -> Result<(), BackendError> {
    if !shell.inited {
        init_backend(shell, hwnd)?;
    }
    let sel = shell.state.results.selected();
    let mut rows: Vec<usize> = Vec::with_capacity(2);
    if prev >= 0 {
        rows.push(prev as usize);
    }
    if sel >= 0 && rows.last() != Some(&(sel as usize)) {
        rows.push(sel as usize);
    }
    let st = frame_state!(shell);
    shell.backend.repaint_rows(&st, &rows)
}

/// R23: 渲染资源懒创建 (首个 WM_PAINT / 0x401 预绘时); 失败 → R29。
fn init_backend(shell: &mut Shell, hwnd: HWND) -> Result<(), BackendError> {
    let st = frame_state!(shell);
    shell.backend.init(hwnd.0 as usize, &st)?;
    shell.inited = true;
    Ok(())
}

// ---- 结果列表面板的鼠标交互 ----

/// 客户区坐标 → 结果行 (0 基)。不在结果区 / 落在底部留白 / 越界 = None。
fn hit_row(shell: &Shell, x: i32, y: i32) -> Option<usize> {
    let n = shell.state.results.len();
    if n == 0 {
        return None;
    }
    let dpi = shell.dpi.0;
    let inset = geometry::band_inset_px(dpi);
    if x < inset || x >= shell.geom.w - inset {
        return None;
    }
    let list_top = geometry::query_bottom_px(shell.geom.h, dpi) + geometry::list_separator_px(dpi);
    if y < list_top {
        return None;
    }
    let row_h = geometry::list_row_h_px(dpi).max(1);
    let idx = ((y - list_top) / row_h) as usize;
    let (start, end) = shell.state.results.window();
    if idx >= end - start {
        return None;
    }
    Some(start + idx)
}

/// lParam 的低/高 16 位 → 客户区坐标 (带符号)。
fn client_xy(lparam: isize) -> (i32, i32) {
    let v = lparam as u32;
    (
        (v & 0xFFFF) as u16 as i16 as i32,
        ((v >> 16) & 0xFFFF) as u16 as i16 as i32,
    )
}

/// 命令框 → 引擎的回推：wParam = 1 基行号, lParam = 1 点选 / 2 高亮变化。
/// 经安全命名管道发送（`\\.\pipe\KeyFlux-CommandInput-Notify-v1`），失败静默。
fn notify_engine(row_1based: usize, kind: i32) {
    crate::win::control::notify_engine(row_1based, kind);
}

/// 高亮移动 (悬停/滚轮共用): 本地立即重绘 + 回推引擎同步其 index。
fn move_selection(shell: &mut Shell, hwnd: HWND, row: usize) {
    if shell.state.results.selected() == row as i32 {
        return;
    }
    let cmds = on_event(AppEvent::SetSelection(row as i32), &mut shell.state);
    execute(shell, hwnd, cmds);
    notify_engine(row + 1, 2);
}

/// 合并排队的 WM_MOUSEMOVE（只处理最后一条，避免中间帧全量渲染）。
fn coalesce_mousemove(hwnd: HWND, lparam: isize) -> isize {
    let Some(ws) = winhost::to_winsafe(hwnd) else {
        return lparam;
    };
    let mut last = lparam;
    let mut msg = w::MSG::default();
    while w::PeekMessage(
        &mut msg,
        Some(&ws),
        WM_MOUSEMOVE,
        WM_MOUSEMOVE,
        co::PM::REMOVE,
    ) {
        last = msg.lParam;
    }
    last
}

/// 9 个协议消息共用的臂：`on_event` 产出的命令序列交给 `execute`，统一返回 0。
fn dispatch_event(shell: &mut Shell, hwnd: HWND, event: AppEvent) -> isize {
    let cmds = on_event(event, &mut shell.state);
    execute(shell, hwnd, cmds);
    0
}

/// 前台 + 焦点: IME 组合窗跟随本窗口, 上屏中文经 WM_CHAR 进入文本缓冲。
fn activate_for_search(hwnd: HWND) -> isize {
    if let Some(ws) = winhost::to_winsafe(hwnd) {
        let _ = ws.SetForegroundWindow();
    }
    let _ = kf_win::input::set_focus(hwnd);
    0
}

/// 读回通道: 文本缓冲按 UTF-16 写入调用方缓冲 (系统跨进程编组), 返回拷贝码元数 (不含 NUL)。
fn copy_text_out(shell: &Shell, cap: usize, lparam: isize) -> usize {
    if lparam == 0 || cap == 0 {
        return 0;
    }
    winhost::write_utf16_raw(lparam as *mut u16, cap, shell.state.text.units())
}

fn run_set_results(
    shell: &mut Shell,
    hwnd: HWND,
    items: Vec<crate::results::Item>,
    selected: i32,
    style: results::RowStyle,
) {
    let cmds = on_event(
        AppEvent::SetResults {
            items,
            selected,
            style,
        },
        &mut shell.state,
    );
    execute(shell, hwnd, cmds);
}

/// 0x406 = WM_COPYDATA: dwData 魔数 + 载荷 → 结果列表。
fn on_results_data(shell: &mut Shell, hwnd: HWND, cds: &CopyData) -> isize {
    let size = cds.cb_data;
    let magic = cds.dw_data as u32;
    if (magic != results::PAYLOAD_MAGIC && magic != results::PAYLOAD_MAGIC_V2)
        || size > results::MAX_PAYLOAD_BYTES
    {
        return 0;
    }
    let Some((items, selected, style)) = results::decode_payload(&cds.bytes) else {
        return 0;
    };
    // 0x406 = 引擎推送路径：查询词就是用户输入，清掉桥记录。
    shell.state.bridge_query = None;
    run_set_results(shell, hwnd, items, selected, style);
    1
}

/// 结果载荷（复制/控制管道共用）：校验魔数与长度后落地。
fn apply_results_payload(shell: &mut Shell, hwnd: HWND, magic: u32, bytes: &[u8]) {
    if (magic != results::PAYLOAD_MAGIC && magic != results::PAYLOAD_MAGIC_V2)
        || bytes.len() > results::MAX_PAYLOAD_BYTES
    {
        return;
    }
    let Some((items, selected, style)) = results::decode_payload(bytes) else {
        return;
    };
    shell.state.bridge_query = None;
    run_set_results(shell, hwnd, items, selected, style);
}

/// WM_COPYDATA 分流: dwData = 'KFC1' → 旧引擎的 0x40C 查询桥兼容路径; 其余交 0x406。
fn on_copydata(shell: &mut Shell, hwnd: HWND, lparam: isize) -> isize {
    // WM_COPYDATA 的 lParam 只有经 SendMessage 才由系统编组。
    if !winhost::in_send_message() {
        return 0;
    }
    let Some(cds) = winhost::copy_data(lparam, results::MAX_PAYLOAD_BYTES) else {
        return 0;
    };
    if (cds.dw_data as u32) == crate::search::bridge::QUERY_MAGIC {
        return on_ipc_query(shell, hwnd, &cds);
    }
    on_results_data(shell, hwnd, &cds)
}

/// 0x40C = WM_COPYDATA (dwData='KFC1', T0') 旧引擎兼容路径。
fn on_ipc_query(shell: &mut Shell, hwnd: HWND, cds: &CopyData) -> isize {
    let size = cds.cb_data;
    if (cds.dw_data as u32) != crate::search::bridge::QUERY_MAGIC || size > 64 * 1024 {
        note_channel(
            "down",
            &format!("precheck: dwData={:#x} cbData={size}", cds.dw_data),
        );
        return 0;
    }
    let Some(req) = crate::search::bridge::decode_query(&cds.bytes) else {
        note_channel("down", &format!("decode_query 失败: cbData={size}"));
        return 0;
    };
    let mut hits = match shell.ipc.query(&req) {
        Some(hits) => hits,
        None => return 0,
    };
    crate::search::ranking::rank(&mut hits, &req.text);
    if !shell.ipc.write_mirror(&hits) {
        note_channel("down", "write_mirror 失败（共享内存段）");
        return 0;
    }
    note_channel("ok", &format!("query+mirror ok: hits={}", hits.len()));
    let items = crate::search::bridge::hits_to_items(&hits);
    let selected = if items.is_empty() {
        results::NO_SELECTION
    } else {
        0
    };
    shell.state.bridge_query = Some(req.text.encode_utf16().collect());
    run_set_results(shell, hwnd, items, selected, results::RowStyle::Stacked);
    1
}

/// 滚轮滚动结果列表：内容滚动，同时高亮钉在鼠标下。
fn wheel_scroll_list(shell: &mut Shell, hwnd: HWND, wparam: usize) -> bool {
    if shell.state.results.is_empty() {
        return false;
    }
    let delta = ((wparam >> 16) & 0xFFFF) as u16 as i16 as i32;
    let step = if delta > 0 { -WHEEL_STEP } else { WHEEL_STEP };
    let anchor = cursor_row_of(shell, hwnd);
    shell.state.results.wheel_scroll(step, anchor)
}

/// 滚轮一次滚动几行（一格）。
const WHEEL_STEP: i32 = 3;

/// 鼠标指针所在的绝对行号（0 基）；不在结果区 = None。
fn cursor_row_of(shell: &Shell, hwnd: HWND) -> Option<usize> {
    let pt = w::GetCursorPos().ok()?;
    let ws = winhost::to_winsafe(hwnd)?;
    let pt = ws.ScreenToClient(pt).ok()?;
    hit_row(shell, pt.x, pt.y)
}

/// 处理 WM_CHAR（窗口消息与控制管道共用）。
fn handle_char(shell: &mut Shell, hwnd: HWND, ch: u16) {
    let badge_on = shell.state.badge.is_some();
    let shift = shift_is_down();
    let out = if badge_on {
        crate::inputcase::normalize_search_char(ch, shift)
    } else {
        ch
    };
    dispatch_event(shell, hwnd, AppEvent::Char(out));
    publish_text(shell);
}

fn handle_lbutton(shell: &mut Shell, hwnd: HWND, lparam: isize) -> Option<isize> {
    let (x, y) = client_xy(lparam);
    let row = hit_row(shell, x, y)?;
    move_selection(shell, hwnd, row);
    notify_engine(row + 1, 1);
    Some(0)
}

fn handle_mousemove(shell: &mut Shell, hwnd: HWND, lparam: isize) {
    let (x, y) = client_xy(coalesce_mousemove(hwnd, lparam));
    if let Some(row) = hit_row(shell, x, y) {
        move_selection(shell, hwnd, row);
    }
}

fn handle_wheel(shell: &mut Shell, hwnd: HWND, wparam: usize) -> Option<isize> {
    if shell.state.results.is_empty() {
        return None;
    }
    let before_sel = shell.state.results.selected();
    let before_win = shell.state.results.window();
    if wheel_scroll_list(shell, hwnd, wparam) {
        let now_win = shell.state.results.window();
        let cmds = if now_win != before_win {
            vec![Command::Redraw { pre_show: false }]
        } else {
            vec![Command::RedrawRows { prev: before_sel }]
        };
        execute(shell, hwnd, cmds);
        let now = shell.state.results.selected();
        if now >= 0 && now != before_sel {
            notify_engine(now as usize + 1, 2);
        }
    }
    Some(0)
}

fn on_paint_message(shell: &mut Shell, hwnd: HWND) -> isize {
    match on_paint(shell, hwnd) {
        Ok(()) => 0,
        Err(e) => error::fatal(file!(), line!(), &format!("render failed: {e}"), e.hresult),
    }
}

/// 处理控制管道队列（UI 线程 `WM_TIMER` 唤醒后调用）。
fn drain_control(shell: &mut Shell, hwnd: HWND) {
    let cmds = shell.control.take_pending();
    for cmd in cmds {
        match cmd {
            UiCommand::Show => {
                dispatch_event(shell, hwnd, AppEvent::ShowClear);
                publish_text(shell);
            }
            UiCommand::Hide => {
                dispatch_event(shell, hwnd, AppEvent::HideFade);
            }
            UiCommand::Cancel => {
                dispatch_event(shell, hwnd, AppEvent::CancelHide);
            }
            UiCommand::Activate => {
                let _ = activate_for_search(hwnd);
            }
            UiCommand::ActivateSync(ack) => {
                let _ = activate_for_search(hwnd);
                let _ = ack.send(());
            }
            UiCommand::Char(ch) => handle_char(shell, hwnd, ch),
            UiCommand::Results { magic, payload } => {
                apply_results_payload(shell, hwnd, magic, &payload);
            }
            UiCommand::Select(index) => {
                dispatch_event(shell, hwnd, AppEvent::SetSelection(index));
            }
            UiCommand::ClearResults => {
                dispatch_event(shell, hwnd, AppEvent::ClearResults);
            }
            UiCommand::BadgeShow(glyph) => {
                dispatch_event(shell, hwnd, AppEvent::ShowBadge(glyph));
            }
            UiCommand::BadgeHide => {
                dispatch_event(shell, hwnd, AppEvent::HideBadge);
            }
            UiCommand::Close => {
                dispatch_event(shell, hwnd, AppEvent::Destroy);
            }
        }
    }
}

/// 窗口过程转发：返回 `Some(r)` 拦截，返回 `None` 交默认窗口过程。
pub(crate) fn handle_message(
    hwnd: HWND,
    msg: u32,
    wp: usize,
    lp: isize,
    shell: &mut Shell,
) -> Option<isize> {
    // WM_CLOSE 不进入自定义处理：返回 None 交 DefWindowProc 默认销毁 → WM_DESTROY。
    if msg == WM_CLOSE_VAL {
        return None;
    }
    if msg == WM_TIMER {
        drain_control(shell, hwnd);
        return Some(0);
    }
    match msg {
        config::APP_SHOW => {
            let r = dispatch_event(shell, hwnd, AppEvent::ShowClear);
            publish_text(shell);
            Some(r)
        }
        config::APP_HIDE => Some(dispatch_event(shell, hwnd, AppEvent::HideFade)),
        config::APP_CANCEL => Some(dispatch_event(shell, hwnd, AppEvent::CancelHide)),
        config::WM_CHAR_VAL => {
            handle_char(shell, hwnd, (wp & 0xFFFF) as u16);
            Some(0)
        }
        config::APP_SEARCH_ACTIVATE => Some(activate_for_search(hwnd)),
        config::APP_SEARCH_STATE => Some(shell.composing as isize),
        config::WM_GETTEXT_VAL => {
            if winhost::in_send_message() {
                Some(copy_text_out(shell, wp, lp) as isize)
            } else {
                Some(0)
            }
        }
        config::WM_GETTEXTLENGTH_VAL => Some(shell.state.text.len() as isize),
        config::WM_IME_START => {
            shell.composing = true;
            shell.control.set_composing(true);
            None
        }
        config::WM_IME_END => {
            shell.composing = false;
            shell.control.set_composing(false);
            None
        }
        config::APP_RESULTS_DATA => Some(on_copydata(shell, hwnd, lp)),
        config::APP_RESULTS_SELECT => Some(dispatch_event(
            shell,
            hwnd,
            AppEvent::SetSelection(wp as i32),
        )),
        config::APP_RESULTS_CLEAR => Some(dispatch_event(shell, hwnd, AppEvent::ClearResults)),
        config::APP_BADGE_SHOW => Some(dispatch_event(shell, hwnd, AppEvent::ShowBadge(wp as u32))),
        config::APP_BADGE_HIDE => Some(dispatch_event(shell, hwnd, AppEvent::HideBadge)),
        WM_LBUTTONDOWN => handle_lbutton(shell, hwnd, lp),
        WM_MOUSEMOVE => {
            handle_mousemove(shell, hwnd, lp);
            None
        }
        WM_MOUSEWHEEL => handle_wheel(shell, hwnd, wp),
        WM_PAINT => Some(on_paint_message(shell, hwnd)),
        WM_DESTROY => Some(dispatch_event(shell, hwnd, AppEvent::Destroy)),
        _ => None,
    }
}
