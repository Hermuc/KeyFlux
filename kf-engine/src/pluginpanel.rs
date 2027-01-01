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
//! 与 `tiptqueue` 同构：插件调用方只把面板数据投进队列，
//! 主循环取走后开独立线程建窗口。调用方拿不到 `HWND`，也不需要。
//!
//! # 当前能力边界（有意的最小实现）
//!
//! - 只有「标题 + 正文」，**没有按钮**（按钮回调需要完整的 hit-test 与事件回路，
//!   那是下一版）
//! - 正文只读，可滚动（滚轮）
//! - Esc 或点右上角关闭
//!
//! 这三条写在这里，是为了让下一个改它的人知道「没做」与「不做」的区别。

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Mutex;

use crate::gdi::fill_rect;
use kf_plugin_protocol::PanelNode;
use kf_win::winhost::{self, WindowOpts};
use windows::Win32::Foundation::HWND;
use winsafe::{self as w, co};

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
    /// 当前绘制出来的可点击区域（client 坐标，已含滚动偏移）。
    hits: Vec<(w::RECT, PanelEvent)>,
    /// 拖动状态：按下时的鼠标屏幕坐标 + 当时的窗口左上角。
    dragging: Option<((i32, i32), (i32, i32))>,
    /// 鼠标捕获守卫：拖动期间持有，Drop 时自动 `ReleaseCapture`。
    capture: Option<w::guard::ReleaseCaptureGuard>,
}

/// 面板交互事件；主循环 drain 后转发给插件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PanelEventKind {
    Button(String),
    List(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanelEvent {
    pub plugin_id: String,
    pub title: String,
    pub kind: PanelEventKind,
}

static EVENTS: Mutex<Vec<PanelEvent>> = Mutex::new(Vec::new());

// 面板状态按 HWND 存在 `kf_win::state` 的线程局部注册表里（全程安全 Rust，
// 不经过 `GWLP_USERDATA` 裸指针；`WM_DESTROY` 时显式移除）。

/// 投递一个面板事件（窗口线程调用）。
fn push_event(event: PanelEvent) {
    if let Ok(mut g) = EVENTS.try_lock() {
        while g.len() >= 32 {
            g.remove(0);
        }
        g.push(event);
    }
}

/// 取走面板事件（主循环调用）。
pub fn take_events() -> Vec<PanelEvent> {
    match EVENTS.try_lock() {
        Ok(mut g) => std::mem::take(&mut *g),
        Err(_) => Vec::new(),
    }
}

/// 创建字体。
///
/// 🔴 用 `CLEARTYPE_QUALITY` 而不是 `PROOF_QUALITY`：分层窗口上 ClearType
/// 的彩色亚像素边会与背景混不干净（翻译窗口踩过，6 倍放大可见橙/蓝条纹）。
/// 这里同样用分层窗口，所以必须灰度抗锯齿。
fn make_font(size: i32, weight: i32) -> Option<w::guard::DeleteObjectGuard<w::HFONT>> {
    kf_win::paint::make_font("Microsoft YaHei UI", size, weight, co::QUALITY::CLEARTYPE).ok()
}

/// 画文字（自动换行）。
fn text_block(hdc: &w::HDC, s: &str, rc: &mut w::RECT, color: u32, flags: co::DT) {
    let _ = hdc.SetBkMode(co::BKMODE::TRANSPARENT);
    let _ = hdc.SetTextColor(kf_win::paint::colorref(color));
    let _ = hdc.DrawText(s, rc, flags);
}

/// 按节点树绘制正文，并记录可点击区域。
fn paint_nodes(hdc: &w::HDC, st: &mut PanelState, left: i32, right: i32, top: i32, bottom: i32) {
    st.hits.clear();
    let view_h = bottom - top;
    let mut y = top - st.scroll;
    let width = (right - left).max(1);
    let Some(body_font) = make_font(14, 400) else {
        return;
    };
    let Ok(_old_font) = hdc.SelectObject(&*body_font) else {
        return;
    };
    let measure = |text: &str| -> i32 {
        kf_win::paint::measure_text_height(hdc, text, width, co::DT::WORDBREAK | co::DT::NOPREFIX)
    };
    for node in &st.panel.nodes {
        match node {
            PanelNode::Text { text } | PanelNode::Markdown { text } => {
                let h = measure(text);
                if h > 0 {
                    let mut rc = w::RECT {
                        left,
                        top: y,
                        right,
                        bottom: y + h,
                    };
                    text_block(
                        hdc,
                        text,
                        &mut rc,
                        TEXT,
                        co::DT::WORDBREAK | co::DT::NOPREFIX,
                    );
                    y += h + 8;
                }
            }
            PanelNode::Separator => {
                fill_rect(hdc, left, y, right, y + 1, BORDER);
                y += 12;
            }
            PanelNode::Buttons { items } => {
                let mut x = left;
                for button in items {
                    let rc = w::RECT {
                        left: x,
                        top: y,
                        right: x + 110,
                        bottom: y + 30,
                    };
                    if let Ok(brush) =
                        w::HBRUSH::CreateSolidBrush(kf_win::paint::colorref(0x00F0_F0F0))
                    {
                        let _ = hdc.FillRect(rc, &brush);
                    }
                    let mut label = w::RECT {
                        left: rc.left + 8,
                        top: rc.top + 6,
                        right: rc.right - 8,
                        bottom: rc.bottom - 4,
                    };
                    text_block(
                        hdc,
                        &button.label,
                        &mut label,
                        TEXT,
                        co::DT::SINGLELINE | co::DT::NOPREFIX,
                    );
                    st.hits.push((
                        rc,
                        PanelEvent {
                            plugin_id: st.panel.plugin_id.clone(),
                            title: st.panel.title.clone(),
                            kind: PanelEventKind::Button(button.id.clone()),
                        },
                    ));
                    x += 118;
                }
                y += 38;
            }
            PanelNode::List { items } => {
                for (index, item) in items.iter().enumerate() {
                    let rc = w::RECT {
                        left,
                        top: y,
                        right,
                        bottom: y + 28,
                    };
                    if index % 2 == 0 {
                        if let Ok(brush) =
                            w::HBRUSH::CreateSolidBrush(kf_win::paint::colorref(0x00FA_FAFA))
                        {
                            let _ = hdc.FillRect(rc, &brush);
                        }
                    }
                    let mut text_rc = w::RECT {
                        left: left + 8,
                        top: y + 5,
                        right: right - 8,
                        bottom: y + 25,
                    };
                    text_block(
                        hdc,
                        item,
                        &mut text_rc,
                        TEXT,
                        co::DT::SINGLELINE | co::DT::END_ELLIPSIS | co::DT::NOPREFIX,
                    );
                    st.hits.push((
                        rc,
                        PanelEvent {
                            plugin_id: st.panel.plugin_id.clone(),
                            title: st.panel.title.clone(),
                            kind: PanelEventKind::List(index),
                        },
                    ));
                    y += 28;
                }
                y += 8;
            }
        }
    }
    let total = y - top + st.scroll;
    st.max_scroll = (total - view_h).max(0);
}

/// 把一帧面板内容画到给定 DC（客户区坐标 `rc`）。
fn render(hdc: &w::HDC, st: &mut PanelState, rc: w::RECT) {
    let Ok(mem) = hdc.CreateCompatibleDC() else {
        return;
    };
    let Ok(bmp) = hdc.CreateCompatibleBitmap(rc.right, rc.bottom) else {
        return;
    };
    let Ok(_old_bmp) = mem.SelectObject(&*bmp) else {
        return;
    };

    // 卡片底：**整窗**填满 CARD 色。
    //
    // 🔴 这里以前是 FillRgn(CreateRoundRectRgn(...,16,16)) —— 只填一个 16px 圆角区域，
    //    区域外留空。而窗口类没设 hbrBackground（NULL），BitBlt 又会把整个 mem
    //    贴到窗口上，于是**区域外那圈贴的是未初始化的黑色**。
    //    以前靠 SetWindowRgn(16px) 把那圈裁掉了，所以看不出来；
    //    改用 DWM 圆角（约 8px）后，8~16px 这圈就暴露成黑边/脏边。
    //    现在整窗填满，外缘交给 DWM 的圆角裁。
    fill_rect(&mem, 0, 0, rc.right, rc.bottom, CARD);

    // 标题
    {
        let mut title_rc = w::RECT {
            left: PAD,
            top: PAD,
            right: rc.right - PAD,
            bottom: PAD + 26,
        };
        if let Some(title_font) = make_font(17, 700) {
            let _old_font = mem.SelectObject(&*title_font);
            text_block(
                &mem,
                &st.panel.title,
                &mut title_rc,
                TEXT,
                co::DT::SINGLELINE | co::DT::END_ELLIPSIS | co::DT::NOPREFIX,
            );
        }
    }

    // 分隔线
    fill_rect(&mem, PAD, PAD + 30, rc.right - PAD, PAD + 31, BORDER);

    // 正文（滚动）
    let body_top = PAD + 38;
    // 裁剪到正文视口，防止滚动时画到标题上
    // 🔴 底部留 22px 给提示行：不留的话正文会盖住它（实测：提示只露出半行）。
    let body_bottom = rc.bottom - PAD - 22;
    let saved = mem.SaveDC().ok();
    let clip = w::HRGN::CreateRectRgn(w::RECT {
        left: PAD,
        top: body_top,
        right: rc.right - PAD,
        bottom: body_bottom,
    })
    .ok();
    if let Some(clip) = clip.as_ref() {
        let _ = mem.SelectClipRgn(clip);
    }

    paint_nodes(&mem, st, PAD, rc.right - PAD, body_top, body_bottom);

    // 🔴 必须先把 clip 从 DC 里摘掉（RestoreDC），再删 GDI 对象。
    if let Some(saved) = saved {
        let _ = mem.RestoreDC(saved);
    }
    drop(clip);

    if st.scroll > st.max_scroll {
        st.scroll = st.max_scroll;
    }

    // 底部提示
    let mut hint_rc = w::RECT {
        left: PAD,
        top: rc.bottom - PAD - 4,
        right: rc.right - PAD,
        bottom: rc.bottom - PAD + 16,
    };
    text_block(
        &mem,
        "按 Esc 关闭",
        &mut hint_rc,
        MUTED,
        co::DT::SINGLELINE | co::DT::NOPREFIX,
    );

    let _ = hdc.BitBlt(
        w::POINT { x: 0, y: 0 },
        w::SIZE {
            cx: rc.right,
            cy: rc.bottom,
        },
        &mem,
        w::POINT { x: 0, y: 0 },
        co::ROP::SRCCOPY,
    );
}

fn paint(hwnd: &w::HWND, st: &mut PanelState) {
    let Ok(hdc) = hwnd.BeginPaint() else {
        return;
    };
    let rc = hwnd.GetClientRect().unwrap_or_default();
    if rc.right <= 0 || rc.bottom <= 0 {
        return;
    }
    render(&hdc, st, rc);
}

/// `winhost` 窗口消息处理：`Some(result)` 拦截，`None` 交默认窗口过程。
fn wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: usize,
    lparam: isize,
    ws_cell: &Rc<RefCell<Option<Rc<w::HWND>>>>,
) -> Option<isize> {
    let current_ws = || -> Option<Rc<w::HWND>> { ws_cell.borrow().clone() };
    match msg {
        m if m == co::WM::PAINT.raw() => {
            let ws = current_ws()?;
            // 状态缺失或重入借用失败：交默认过程完成更新区校验，避免 WM_PAINT 死循环。
            kf_win::state::with(hwnd, |st: &mut PanelState| paint(&ws, st))?;
            Some(0)
        }
        m if m == co::WM::MOUSEWHEEL.raw() => {
            let delta = ((wparam >> 16) & 0xFFFF) as i16 as i32;
            let ws = current_ws();
            // 🔴 max_scroll 只在 paint 里算出来。若窗口刚建好还没画过，
            //    它是 0 ⇒ clamp(0,0) 把滚动整个吃掉，用户第一次滚轮**毫无反应**。
            //    以前用 UpdateWindow 同步触发 WM_PAINT，但 winhost 的窗口过程
            //    做了防重入借用，同步重入拿不到我们的回调；这里直接用 GetDC
            //    画一帧把 max_scroll 算出来（不经过重入窗口过程）。
            let need_force_paint =
                kf_win::state::with(hwnd, |st: &mut PanelState| st.max_scroll == 0)
                    .unwrap_or(false);
            if need_force_paint {
                if let Some(ws) = ws.as_ref() {
                    let _ = ws.InvalidateRect(None, false);
                    kf_win::state::with(hwnd, |st: &mut PanelState| {
                        if let Ok(hdc) = ws.GetDC() {
                            if let Ok(rc) = ws.GetClientRect() {
                                if rc.right > 0 && rc.bottom > 0 {
                                    render(&hdc, st, rc);
                                }
                            }
                        }
                    });
                }
            }
            kf_win::state::with(hwnd, |st: &mut PanelState| {
                st.scroll = (st.scroll - (delta / 120) * 48).clamp(0, st.max_scroll);
            });
            if let Some(ws) = ws.as_ref() {
                let _ = ws.InvalidateRect(None, false);
            }
            Some(0)
        }
        m if m == co::WM::KEYDOWN.raw() => {
            if wparam == 0x1B {
                if let Some(ws) = current_ws() {
                    let _ = ws.DestroyWindow();
                } else {
                    let _ = winhost::destroy_window(hwnd);
                }
            }
            Some(0)
        }
        // 无编辑控件的自绘窗口：吞掉字符消息，否则 DefWindowProc 会发出系统「叮」声。
        m if m == co::WM::CHAR.raw()
            || m == co::WM::SYSCHAR.raw()
            || m == co::WM::IME_CHAR.raw() =>
        {
            Some(0)
        }
        m if m == co::WM::NCHITTEST.raw() => {
            // 有按钮/列表：客户区必须返回 HTCLIENT，否则收不到点击。
            let _ = lparam;
            Some(co::HT::CLIENT.raw() as isize)
        }
        m if m == co::WM::LBUTTONDOWN.raw() => {
            // 标题栏 44px 内拖动窗口；正文区域留给按钮/列表点击。
            //
            // 原实现发 WM_NCLBUTTONDOWN(HTCAPTION) 进入系统移动循环；winsafe 0.0.29
            // 的 `SendMessage` 是 unsafe，这里改成自管理的捕获 + SetWindowPos 拖动。
            if let Some(ws) = current_ws() {
                if let (Ok(point), Ok(window_rect)) = (w::GetCursorPos(), ws.GetWindowRect()) {
                    if point.y - window_rect.top < 44 {
                        let capture = ws.SetCapture();
                        kf_win::state::with(hwnd, move |st: &mut PanelState| {
                            st.dragging =
                                Some(((point.x, point.y), (window_rect.left, window_rect.top)));
                            st.capture = Some(capture);
                        });
                    }
                }
            }
            Some(0)
        }
        m if m == co::WM::MOUSEMOVE.raw() => {
            let dragging = kf_win::state::with(hwnd, |st: &mut PanelState| st.dragging).flatten();
            if let Some(((sx, sy), (wx, wy))) = dragging {
                if let Some(ws) = current_ws() {
                    if let Ok(p) = w::GetCursorPos() {
                        let nx = wx + (p.x - sx);
                        let ny = wy + (p.y - sy);
                        let _ = ws.SetWindowPos(
                            w::HwndPlace::None,
                            w::POINT { x: nx, y: ny },
                            w::SIZE::default(),
                            co::SWP::NOSIZE | co::SWP::NOZORDER | co::SWP::NOACTIVATE,
                        );
                    }
                }
            }
            Some(0)
        }
        m if m == co::WM::LBUTTONUP.raw() => {
            let had_drag = kf_win::state::with(hwnd, |st: &mut PanelState| {
                let was = st.dragging.take().is_some();
                let _ = st.capture.take();
                was
            })
            .unwrap_or(false);
            if had_drag {
                // 拖过标题栏后松手不算点击。
                return Some(0);
            }
            let Some(ws) = current_ws() else {
                return Some(0);
            };
            let hit =
                if let (Ok(mut point), Ok(window_rect)) = (w::GetCursorPos(), ws.GetWindowRect()) {
                    point.x -= window_rect.left;
                    point.y -= window_rect.top;
                    kf_win::state::with(hwnd, |st: &mut PanelState| {
                        st.hits
                            .iter()
                            .find(|(rect, _)| {
                                point.x >= rect.left
                                    && point.x < rect.right
                                    && point.y >= rect.top
                                    && point.y < rect.bottom
                            })
                            .map(|(_, event)| event.clone())
                    })
                    .flatten()
                } else {
                    None
                };
            if let Some(event) = hit {
                push_event(event);
            }
            Some(0)
        }
        m if m == co::WM::DESTROY.raw() => {
            // 窗口销毁时显式移除状态。
            let _ = kf_win::state::remove::<PanelState>(hwnd);
            let _ = ws_cell.borrow_mut().take();
            winhost::quit_message();
            Some(0)
        }
        _ => None,
    }
}

/// 显示一个插件面板（独立线程，立即返回）。
pub fn show(panel: Panel) {
    std::thread::spawn(move || {
        let class_style = (co::CS::HREDRAW | co::CS::VREDRAW | co::CS::DROPSHADOW).raw();
        let _ = winhost::register_class(CLASS_NAME, class_style);

        let pt = w::GetCursorPos().unwrap_or_default();
        // 放在鼠标附近并夹紧到显示器工作区
        let mon = w::HMONITOR::MonitorFromPoint(pt, co::MONITOR::DEFAULTTONEAREST);
        let work = mon.GetMonitorInfo().map(|mi| mi.rcWork).unwrap_or(w::RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        });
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

        let ws_cell: Rc<RefCell<Option<Rc<w::HWND>>>> = Rc::new(RefCell::new(None));
        let handler_cell = Rc::clone(&ws_cell);
        let opts = WindowOpts {
            class_name: CLASS_NAME,
            title: "KeyFlux",
            visible: false,
            style: co::WS::POPUP.raw(),
            ex_style: co::WS_EX::TOPMOST.raw(),
            x,
            y,
            width: WIN_W,
            height: WIN_H,
        };
        let hwnd =
            match winhost::create_window(opts, move |h: HWND, msg: u32, wp: usize, lp: isize| {
                wndproc(h, msg, wp, lp, &handler_cell)
            }) {
                Ok(h) => h,
                Err(e) => {
                    kf_log::try_log_owned(
                        kf_log::Level::Warn,
                        module_path!(),
                        format!("    · [panel] 创建窗口失败: {e}"),
                    );
                    return;
                }
            };
        kf_log::try_log_owned(
            kf_log::Level::Info,
            module_path!(),
            format!("    · [panel] 窗口已创建 hwnd={:?}", hwnd.0),
        );
        let Some(ws) = winhost::to_winsafe(hwnd) else {
            kf_log::try_log_owned(
                kf_log::Level::Warn,
                module_path!(),
                "    · [panel] 无法取得 winsafe 窗口句柄".to_string(),
            );
            let _ = winhost::destroy_window(hwnd);
            return;
        };
        let ws = Rc::new(ws);
        *ws_cell.borrow_mut() = Some(Rc::clone(&ws));

        kf_win::state::set(
            hwnd,
            PanelState {
                panel,
                scroll: 0,
                max_scroll: 0,
                hits: Vec::new(),
                dragging: None,
                capture: None,
            },
        );
        ws.ShowWindow(co::SW::SHOW);
        let _ = ws.SetWindowPos(
            w::HwndPlace::Place(co::HWND_PLACE::TOPMOST),
            w::POINT::default(),
            w::SIZE::default(),
            co::SWP::NOMOVE | co::SWP::NOSIZE,
        );

        kf_log::try_log_owned(
            kf_log::Level::Info,
            module_path!(),
            "    · [panel] 进入消息循环".to_string(),
        );
        let result = winhost::run_loop(|| false);
        kf_log::try_log_owned(
            kf_log::Level::Info,
            module_path!(),
            format!("    · [panel] 消息循环退出 ret={result:?}"),
        );
    });
}

/// 一个待显示的面板。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Panel {
    /// 所属插件；无归属面板为空。
    pub plugin_id: String,
    /// 标题（单行，超出截断）。
    pub title: String,
    /// 通用节点树。
    pub nodes: Vec<PanelNode>,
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
            plugin_id: String::new(),
            title: "T".into(),
            nodes: Vec::new(),
        });
        let got = take();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].title, "T");
        assert!(take().is_empty());
    }

    /// 面板事件队列：按钮/列表点击必须能完整往返。
    #[test]
    fn panel_events_roundtrip() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _ = take_events();
        push_event(PanelEvent {
            plugin_id: "p".into(),
            title: "T".into(),
            kind: PanelEventKind::Button("ok".into()),
        });
        push_event(PanelEvent {
            plugin_id: "p".into(),
            title: "T".into(),
            kind: PanelEventKind::List(2),
        });
        let got = take_events();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].kind, PanelEventKind::Button("ok".into()));
        assert_eq!(got[1].kind, PanelEventKind::List(2));
        assert!(take_events().is_empty());
    }

    /// 队列满时应**丢最旧的**，保留最新的。
    #[test]
    fn full_queue_drops_oldest() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _ = take();
        for i in 0..(MAX_PENDING + 2) {
            push(Panel {
                plugin_id: String::new(),
                title: format!("t{i}"),
                nodes: Vec::new(),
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
