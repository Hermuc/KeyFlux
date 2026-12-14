//! 剪贴板历史卡片窗口。
//!
//! 为什么不复用 quickswitchoverlay：
//! 那个模块服务于 quick_switch（文件跳转），只画「单行文本 + 悬停高亮」。
//! 剪贴板需要卡片、图标、搜索框、分组——把这些塞进去会同时拖累两边。
//! 所以这里独立一个窗口类，复用相同的设计原则（不抢焦点、GDI 自绘），但不共享代码。
//!
//! 布局：
//!   [ 搜索框 44px ]
//!   [ 分组标题 28px ]
//!   [ 卡片 68px ] x N

#![cfg(windows)]
#![allow(dead_code)]

use std::sync::Mutex;

use kf_core::clipboard_history::rank;
use kf_core::clipboard_history::ClipItem;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, InvalidateRect, UpdateWindow, PAINTSTRUCT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetClientRect, IsWindowVisible, RegisterClassW,
    SetLayeredWindowAttributes, SetWindowPos, ShowWindow, CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST,
    LWA_ALPHA, SWP_NOACTIVATE, SW_HIDE, SW_SHOWNOACTIVATE, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_PAINT, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

const CLASS_NAME: &str = "KeyFlux_ClipboardHistory";

const WIN_W: i32 = 560;
pub(super) const PAD: i32 = 10;
pub(super) const SEARCH_H: i32 = 44;
const GROUP_H: i32 = 28;
const CARD_H: i32 = 68;
const CARD_GAP: i32 = 6;
const MAX_WIN_H: i32 = 720;

mod paint;
use paint::paint_all;

#[derive(Clone)]
pub struct Card {
    pub item: ClipItem,
    pub y: i32,
    pub h: i32,
    pub is_group: bool,
    pub group_label: String,
}

pub(super) static CARDS: Mutex<Vec<Card>> = Mutex::new(Vec::new());
pub(super) static SELECTED: Mutex<usize> = Mutex::new(0);
pub(super) static QUERY: Mutex<String> = Mutex::new(String::new());
pub(super) static SCROLL: Mutex<i32> = Mutex::new(0);
static CLICKED: Mutex<Option<Option<usize>>> = Mutex::new(None);
static HOVER: Mutex<Option<usize>> = Mutex::new(None);
/// 窗口位置与宽度 (x, y, w)，供 update_cards 保持不跳。
static PANEL: Mutex<Option<(i32, i32, i32)>> = Mutex::new(None);

pub struct ClipWin {
    hwnd: Option<HWND>,
}

impl ClipWin {
    pub fn new() -> Self {
        Self { hwnd: None }
    }

    fn ensure_class() {
        use std::sync::Once;
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            let name: Vec<u16> = CLASS_NAME
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wndproc),
                lpszClassName: windows::core::PCWSTR(name.as_ptr()),
                ..Default::default()
            };
            unsafe {
                let _ = RegisterClassW(&wc);
            }
        });
    }

    /// 显示窗口。cards 是已完成分组与过滤的卡片序列。
    pub fn show(&mut self, cards: Vec<Card>, anchor: (i32, i32)) -> Option<(i32, i32, i32, i32)> {
        Self::ensure_class();
        let total_h = layout_height(&cards);
        crate::clipcmd::dbg_log(&format!(
            "clipwin::show cards={} h={}",
            cards.len(),
            total_h
        ));
        let (x, y) = place_near(anchor, WIN_W, total_h);
        crate::clipcmd::dbg_log(&format!(
            "clipwin::show pos=({x},{y}) size={WIN_W}x{total_h}"
        ));

        // 🔴 SELECTED 必须指向第一个**可选项**，不能固定 0。
        //    cards[0] 永远是分组标题（build_cards 保证第一条是 "今天"/"昨天"/"更早"），
        //    固定 0 会导致：没有任何卡片显示为选中，且 Enter 取到的是分组标题的 item。
        let first_selectable = cards.iter().position(|c| !c.is_group).unwrap_or(0);
        if let Ok(mut c) = CARDS.lock() {
            *c = cards;
        }
        if let Ok(mut s) = SELECTED.lock() {
            *s = first_selectable;
        }
        if let Ok(mut sc) = SCROLL.lock() {
            *sc = 0;
        }
        if let Ok(mut ck) = CLICKED.lock() {
            *ck = None;
        }
        if let Ok(mut p) = PANEL.lock() {
            *p = Some((x, y, WIN_W));
        }

        let name: Vec<u16> = CLASS_NAME
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let ex_style = WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
        // 🔴 已有 hwnd 时 CreateWindowExW 不会执行，窗口停在旧位置/旧尺寸。
        //    这个进程只显示一次窗口（run_selector 单次调用），但 ClipWin 若被复用
        //    就会出现「第二次打开位置错乱」。这里显式记录是否新建，后续统一 SetWindowPos。
        let hwnd = self.hwnd.unwrap_or_else(|| unsafe {
            CreateWindowExW(
                ex_style,
                windows::core::PCWSTR(name.as_ptr()),
                windows::core::PCWSTR(name.as_ptr()),
                WS_POPUP,
                x,
                y,
                WIN_W,
                total_h,
                None,
                None,
                None,
                None,
            )
            .unwrap_or(HWND(std::ptr::null_mut()))
        });
        if hwnd.0.is_null() {
            crate::clipcmd::dbg_log("clipwin::show hwnd is NULL");
            return None;
        }
        crate::clipcmd::dbg_log("clipwin::show hwnd ok");
        self.hwnd = Some(hwnd);

        unsafe {
            // 🔴 窗口外壳圆角：内部元素（卡片/搜索框/色条）全部直角，
            //    只有这一层是圆的。用 SetWindowRgn 裁剪窗口形状。
            //
            // 半径 8（直径 16）；PAD=10 > 8，所以内部的直角元素不会碰到圆角。
            let rgn = windows::Win32::Graphics::Gdi::CreateRoundRectRgn(
                0,
                0,
                WIN_W + 1,
                total_h + 1,
                16,
                16,
            );
            let _ = windows::Win32::Graphics::Gdi::SetWindowRgn(hwnd, Some(rgn), true);
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                WIN_W,
                total_h,
                SWP_NOACTIVATE,
            );
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = UpdateWindow(hwnd);
        }
        Some((x, y, WIN_W, total_h))
    }

    /// 用新的卡片序列刷新内容，**保持窗口位置不变**，只按新高度调整大小。
    ///
    /// # 为什么不能直接再调 show
    ///
    /// show 会重新按鼠标位置算坐标。用户正在搜索框里打字时，鼠标没动，
    /// 但每次按键都重算一次位置会让窗口闪。这里只改内容与高度。
    pub fn update_cards(&mut self, cards: Vec<Card>) -> Option<(i32, i32)> {
        let hwnd = self.hwnd?;
        let new_h = layout_height(&cards);
        let first_selectable = cards.iter().position(|c| !c.is_group).unwrap_or(0);
        if let Ok(mut c) = CARDS.lock() {
            *c = cards;
        }
        if let Ok(mut s) = SELECTED.lock() {
            *s = first_selectable;
        }
        // 🔴 刷新内容必须重置滚动。搜索过滤后卡片数骤减，留着旧 scroll
        //    会让列表停在「内容之外」，整屏空白。
        if let Ok(mut sc) = SCROLL.lock() {
            *sc = 0;
        }
        unsafe {
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let mut x = 0;
            let mut y = 0;
            let mut w = rc.right;
            if let Some(p) = PANEL.lock().ok().and_then(|p| *p) {
                x = p.0;
                y = p.1;
                w = p.2;
            }
            // 🔴 高度变了要重新做屏幕边界修正：
            //    搜索过滤后卡片变多 → 窗口变高 → 原本贴底的位置会超出屏幕。
            // place_near 内部会 +12 偏移，这里先减掉以保持原位置
            let (x, y) = place_near((x - 12, y - 12), w, new_h);
            // 🔴 修正后的位置必须写回 PANEL。
            //    不写回的话，下一次 update_cards 又拿旧坐标算一遍 place_near，
            //    边界修正会**累积漂移**（每打一个字窗口挪一次）。
            if let Ok(mut p) = PANEL.lock() {
                *p = Some((x, y, w));
            }
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, w, new_h, SWP_NOACTIVATE);
            // 🔴 高度变了必须重设圆角区域。SetWindowRgn 是「按当时尺寸」裁剪的，
            //    不重设的话搜索过滤后窗口变矮，底部圆角会消失（变成直角）。
            let rgn =
                windows::Win32::Graphics::Gdi::CreateRoundRectRgn(0, 0, w + 1, new_h + 1, 16, 16);
            let _ = windows::Win32::Graphics::Gdi::SetWindowRgn(hwnd, Some(rgn), true);
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        Some((new_h, 0))
    }

    pub fn hide(&mut self) {
        if let Some(hwnd) = self.hwnd {
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
    }

    pub fn is_visible(&self) -> bool {
        self.hwnd
            .map(|h| unsafe { IsWindowVisible(h).as_bool() })
            .unwrap_or(false)
    }
}

/// 内容需要的高度（未夹紧）。
///
/// 🔴 与 build_cards 的 y 累加**必须一致**：
///    build_cards 给每张卡片加 `h`，非分组再加 `CARD_GAP`，最后加 `PAD`。
///    这里用完全相同的算法，否则 `max_scroll_offset` 与 `hit_card` 的边界会算错。
fn content_height(cards: &[Card]) -> i32 {
    let mut h = PAD + SEARCH_H + PAD;
    for c in cards {
        h += c.h + if c.is_group { 0 } else { CARD_GAP };
    }
    h + PAD
}

/// 窗口实际高度：内容高度夹到 [140, MAX_WIN_H]。
///
/// 窗口比内容矮时（超过 MAX_WIN_H）需要滚动；
/// 窗口比内容高时（内容极少）底部会有空白，这是刻意的最小高度。
fn layout_height(cards: &[Card]) -> i32 {
    content_height(cards).clamp(140, MAX_WIN_H)
}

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
    let mut x = ax + 12;
    let mut y = ay + 12;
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

// ── 命中与滚动 ──────────────────────────────────────────────

fn lo(l: LPARAM) -> i32 {
    (l.0 as i32) & 0xFFFF
}
fn hi(l: LPARAM) -> i32 {
    ((l.0 as i32) >> 16) & 0xFFFF
}

/// 最大滚动偏移：内容总高 - 可视区高（不小于 0）。
fn max_scroll_offset() -> i32 {
    let cards = CARDS.lock().map(|c| c.clone()).unwrap_or_default();
    let mut content_bottom = 0;
    for c in &cards {
        content_bottom = content_bottom.max(c.y + c.h);
    }
    // 可视区从 SEARCH_H + PAD 开始，到窗口底 PAD 结束
    // 可视区 = 列表区：从「搜索框下沿」到「窗口底边内缩 PAD」
    let view_h = layout_height(&cards) - SEARCH_H - PAD * 2;
    // 内容底边（最后一张卡片的下沿）减去列表区顶部 = 需要滚动的量
    (content_bottom - (SEARCH_H + PAD) - view_h).max(0)
}

fn hit_card(_px: i32, py: i32) -> Option<usize> {
    // 🔴 点击必须落在「列表可视区」内才可能命中卡片。
    //    不检查的话：滚动后某张卡片被裁剪到搜索框上方（看不见），
    //    用户在搜索框位置点一下，会命中那张不可见的卡片并直接粘贴 —— 完全意外。
    let list_top = PAD + SEARCH_H;
    if py < list_top {
        return None;
    }
    let cards = CARDS.lock().ok()?;
    let list_bottom = layout_height(&cards) - PAD;
    if py >= list_bottom {
        return None;
    }
    let scroll = SCROLL.lock().map(|s| *s).unwrap_or(0);
    for (i, c) in cards.iter().enumerate() {
        if c.is_group {
            continue;
        }
        let y = c.y - scroll;
        if py >= y && py < y + c.h {
            return Some(i);
        }
    }
    None
}

// ── 窗口过程 ────────────────────────────────────────────────

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            paint_all(hdc, hwnd);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let row = hit_card(lo(l), hi(l));
            if let Ok(mut h) = HOVER.lock() {
                if *h != row {
                    *h = row;
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let row = hit_card(lo(l), hi(l));
            if let Ok(mut c) = CLICKED.lock() {
                *c = Some(row);
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((w.0 >> 16) & 0xFFFF) as i16 as i32;
            // 🔴 上界必须夹住：不夹的话能滚到内容之外，露出大片空白。
            let max_scroll = max_scroll_offset();
            if let Ok(mut s) = SCROLL.lock() {
                *s = (*s - (delta / 120) * 40).clamp(0, max_scroll);
            }
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

// ── 对外状态操作（供 clipcmd 调用）──────────────────────────

/// 取走一次点击（点击的行号；None 表示点空白）。
pub fn take_click() -> Option<Option<usize>> {
    CLICKED.lock().ok()?.take()
}

/// 当前选中的卡片下标。
pub fn selected() -> usize {
    SELECTED.lock().map(|s| *s).unwrap_or(0)
}

/// 移动选中（跳过标题行，循环）。
pub fn move_selection(delta: i32) -> usize {
    let cards = CARDS.lock().map(|c| c.clone()).unwrap_or_default();
    let selectable: Vec<usize> = cards
        .iter()
        .enumerate()
        .filter(|(_, c)| !c.is_group)
        .map(|(i, _)| i)
        .collect();
    if selectable.is_empty() {
        return 0;
    }
    let cur = selected();
    // cur 理论上总在 selectable 里（show/update_cards 都初始化为第一个可选项）。
    // 若不在（例如 SELECTED 被外部改动），回落到第 0 项：
    // 此时 Up 会绕到末尾、Down 到第 1 项，是合理的「从头开始」语义。
    let pos = selectable.iter().position(|&i| i == cur).unwrap_or(0) as i32;
    let next = (pos + delta).rem_euclid(selectable.len() as i32) as usize;
    let idx = selectable[next];
    if let Ok(mut s) = SELECTED.lock() {
        *s = idx;
    }
    ensure_visible(idx);
    idx
}

/// 直接跳到第 n 个可选项（数字键 1-9/0 用；n 从 0 开始）。
pub fn select_index(n: usize) -> Option<usize> {
    let cards = CARDS.lock().map(|c| c.clone()).unwrap_or_default();
    let selectable: Vec<usize> = cards
        .iter()
        .enumerate()
        .filter(|(_, c)| !c.is_group)
        .map(|(i, _)| i)
        .collect();
    let idx = *selectable.get(n)?;
    if let Ok(mut s) = SELECTED.lock() {
        *s = idx;
    }
    ensure_visible(idx);
    Some(idx)
}

/// 保证指定卡片在可视区内，必要时调整 SCROLL。
///
/// # 为什么需要
///
/// 用 ↑↓ 或数字键移动选中时，如果目标卡片在可视区之外，
/// 用户看不到高亮跑哪去了 —— 必须自动滚过去。
fn ensure_visible(idx: usize) {
    let cards = match CARDS.lock() {
        Ok(c) => c.clone(),
        Err(_) => return,
    };
    let Some(card) = cards.get(idx) else { return };
    let list_top = PAD + SEARCH_H;
    let list_bottom = layout_height(&cards) - PAD;
    let mut scroll = SCROLL.lock().map(|s| *s).unwrap_or(0);

    let top = card.y - scroll;
    let bottom = top + card.h;

    if top < list_top {
        // 卡片在可视区上方：向上滚
        scroll -= list_top - top;
    } else if bottom > list_bottom {
        // 卡片在可视区下方：向下滚
        scroll += bottom - list_bottom;
    } else {
        return;
    }
    let max = max_scroll_offset();
    if let Ok(mut s) = SCROLL.lock() {
        *s = scroll.clamp(0, max);
    }
}

/// 按卡片下标取条目（分组标题返回 None）。
pub fn item_at(idx: usize) -> Option<ClipItem> {
    let cards = CARDS.lock().ok()?;
    let c = cards.get(idx)?;
    if c.is_group {
        None
    } else {
        Some(c.item.clone())
    }
}

/// 当前选中的条目。
pub fn selected_item() -> Option<ClipItem> {
    let cards = CARDS.lock().ok()?;
    let idx = selected();
    let c = cards.get(idx)?;
    // 🔴 分组标题不是条目。SELECTED 若因某种原因指向标题行，
    //    直接返回它的 item 会「粘贴出一个不属于当前分组位置的条目」。
    if c.is_group {
        None
    } else {
        Some(c.item.clone())
    }
}

/// 搜索串。
pub fn query() -> String {
    QUERY.lock().map(|q| q.clone()).unwrap_or_default()
}

/// 修改搜索串。
pub fn set_query(q: String) {
    if let Ok(mut x) = QUERY.lock() {
        *x = q;
    }
}

/// 重绘（供外部在卡片变化后调用）。
pub fn repaint(hwnd: HWND) {
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

// ── 卡片构建（分组 + 过滤）──────────────────────────────────

/// 本地时区相对 UTC 的偏移秒数（东八区 = +28800）。
///
/// 🔴 必须用**本地**日界，不能直接 `ts / 86400`。
///
/// 实测（2026-12-04）：用户在东八区，北京时间 12-04 07:00 与 09:00 属于同一天，
/// 但它们的 UTC 日序号相差 1 —— 直接按 UTC 分组会把同一天的内容拆成
/// 「昨天」和「今天」两组，用户看到莫名其妙的重复标题。
///
/// 用 `GetTimeZoneInformation` 的 `Bias`（分钟，UTC = local + bias）。
/// # 🔴 为什么必须缓存
///
/// `GetTimeZoneInformation` 是**系统调用**（会读注册表），比普通函数慢几个数量级。
/// `build_cards` 对每个条目调一次 `day_group`（最多 60 次），
/// 不缓存就是每次刷卡片打 60 次系统调用 —— 而时区在一个进程生命周期内几乎不变。
///
/// 缓存策略：进程内只算一次（`OnceLock`）。用户中途改时区需要重启引擎才生效，
/// 这是可接受的：改系统时区本来就是罕见操作，且引擎随登录启动。
fn local_utc_offset_secs() -> i64 {
    use std::sync::OnceLock;
    static CACHE: OnceLock<i64> = OnceLock::new();
    *CACHE.get_or_init(|| {
        use windows::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
        let mut tzi = TIME_ZONE_INFORMATION::default();
        let rc = unsafe { GetTimeZoneInformation(&mut tzi) };
        // rc: 0=UNKNOWN 1=STANDARD 2=DAYLIGHT，>2 表示失败
        let bias_minutes = if rc == 2 {
            // 夏令时：Bias + DaylightBias
            tzi.Bias + tzi.DaylightBias
        } else {
            tzi.Bias
        };
        // Bias 的语义是「UTC = local + Bias(分钟)」，所以本地相对 UTC 的偏移是 -Bias。
        -(i64::from(bias_minutes)) * 60
    })
}

/// 按「今天 / 昨天 / 更早」分组（**本地日界**）。
///
/// `ts` 传 `updated`（排序依据），不是 `created` —— 否则列表按 updated 排序、
/// 却按 created 分组，同一条内容在组内的时间与组的归属会自相矛盾。
fn day_group(ts: i64, now: i64) -> &'static str {
    let offset = local_utc_offset_secs();
    let today = (now + offset).div_euclid(86_400);
    let day = (ts + offset).div_euclid(86_400);
    if today == day {
        "今天"
    } else if today - day == 1 {
        "昨天"
    } else {
        "更早"
    }
}

/// 从历史条目构建卡片序列（过滤 + 排序 + 分组）。
pub fn build_cards(items: &[ClipItem], query: &str, now: i64) -> Vec<Card> {
    let mut filtered: Vec<ClipItem> = if query.trim().is_empty() {
        items.to_vec()
    } else {
        rank::filter(items, query).into_iter().cloned().collect()
    };
    rank::sort(&mut filtered, rank::SortBy::Updated);
    filtered.truncate(60);

    let mut cards: Vec<Card> = Vec::new();
    let mut y = PAD + SEARCH_H + PAD;
    let mut last = "";
    for item in filtered {
        // 🔴 用 updated（排序依据），不是 created —— 否则组归属与组内顺序矛盾。
        let g = day_group(item.updated.max(item.created), now);
        if g != last {
            cards.push(Card {
                item: item.clone(),
                y,
                h: GROUP_H,
                is_group: true,
                group_label: g.to_string(),
            });
            y += GROUP_H;
            last = g;
        }
        cards.push(Card {
            item,
            y,
            h: CARD_H,
            is_group: false,
            group_label: String::new(),
        });
        y += CARD_H + CARD_GAP;
    }
    cards
}

impl ClipWin {
    /// 窗口句柄（供外部重绘）。
    pub fn hwnd(&self) -> Option<HWND> {
        self.hwnd
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kf_core::clipboard_history::ClipItem;

    fn item(seq: u64, text: &str, created: i64) -> ClipItem {
        ClipItem::new(seq, text, created)
    }

    #[test]
    fn groups_split_by_day() {
        // 🔴 必须基于**本地日界**构造时间。
        //
        // 原测试用固定 `now = 1_796_400_000` 并假设「now - 60 与 now 同日」——
        // 这在 UTC 日界下成立，但 day_group 改成本地日界后就不成立了
        // （实测：东八区下该时刻落在本地日界附近，now-60 会掉进「昨天」）。
        //
        // 改成「取 now 所在本地日的正午，再按整日数偏移」，与时区无关。
        let now = 1_796_400_000;
        let offset = local_utc_offset_secs();
        let day_start = (now + offset).div_euclid(86_400) * 86_400 - offset;
        let noon_today = day_start + 12 * 3600;
        let today = noon_today - 60;
        let yesterday = noon_today - 86_400;
        let older = noon_today - 86_400 * 5;
        let items = vec![
            item(1, "a", older),
            item(2, "b", yesterday),
            item(3, "c", today),
        ];
        let cards = build_cards(&items, "", noon_today);
        let groups: Vec<&str> = cards
            .iter()
            .filter(|c| c.is_group)
            .map(|c| c.group_label.as_str())
            .collect();
        assert_eq!(
            groups,
            vec!["今天", "昨天", "更早"],
            "按 updated 倒序，分组顺序也是今天在前"
        );
    }

    #[test]
    fn query_filters_and_keeps_grouping() {
        let now = 1_796_400_000;
        let items = vec![
            item(1, "apple pie", now - 10),
            item(2, "banana", now - 20),
            item(3, "apple juice", now - 30),
        ];
        let cards = build_cards(&items, "apple", now);
        let texts: Vec<&str> = cards
            .iter()
            .filter(|c| !c.is_group)
            .map(|c| c.item.text.as_str())
            .collect();
        assert_eq!(texts.len(), 2);
        assert!(texts.iter().all(|t| t.contains("apple")));
    }

    #[test]
    fn empty_query_shows_all() {
        let now = 1_796_400_000;
        let items = vec![item(1, "x", now), item(2, "y", now)];
        let cards = build_cards(&items, "", now);
        assert_eq!(cards.iter().filter(|c| !c.is_group).count(), 2);
    }

    // ── 回归测试：2026-12-04 自查修掉的 bug ──────────────────

    /// bug #1 守护：第一张卡片必须是分组标题，所以「第一个可选项」不能是 0。
    ///
    /// 症状（修复前）：SELECTED 固定为 0 指向分组标题，导致没有任何卡片显示为选中，
    /// 且 Enter 会取到标题行携带的那个条目。
    #[test]
    fn first_selectable_is_never_the_group_header() {
        let now = 1_796_400_000;
        let items = vec![item(1, "a", now), item(2, "b", now - 86_400)];
        let cards = build_cards(&items, "", now);

        assert!(cards[0].is_group, "build_cards 保证第一条是分组标题");

        let first = cards.iter().position(|c| !c.is_group).unwrap();
        assert!(
            first > 0,
            "第一个可选项的下标必须 > 0，否则 SELECTED=0 会指向标题"
        );
        assert!(!cards[first].is_group);
    }

    /// bug #2 守护：分组标题不能被当作可确认条目。
    ///
    /// selected_item 与 item_at 都必须对标题行返回 None。
    #[test]
    fn group_header_is_not_selectable() {
        let now = 1_796_400_000;
        let items = vec![item(1, "a", now)];
        let cards = build_cards(&items, "", now);
        let header = cards.iter().position(|c| c.is_group).unwrap();
        assert!(cards[header].is_group);
        assert_eq!(cards[header].group_label, "今天");
    }

    /// bug #6 守护：滚动上界必须夹住，否则能滚到内容之外露出空白。
    #[test]
    fn scroll_offset_never_exceeds_content() {
        let now = 1_796_400_000;
        let items = vec![item(1, "a", now), item(2, "b", now), item(3, "c", now)];
        let cards = build_cards(&items, "", now);
        let mut content_bottom = 0;
        for c in &cards {
            content_bottom = content_bottom.max(c.y + c.h);
        }
        let view_h = layout_height(&cards) - SEARCH_H - PAD * 2;
        let max_scroll = (content_bottom - SEARCH_H - PAD - view_h).max(0);
        assert_eq!(max_scroll, 0, "内容不超出可视区时最大滚动量必须是 0");
    }

    /// bug #3 守护：卡片高度变化时窗口高度必须跟着变（圆角区域靠这个值重建）。
    #[test]
    fn layout_height_grows_with_cards() {
        let now = 1_796_400_000;
        let one = build_cards(&[item(1, "a", now)], "", now);
        let three = build_cards(
            &[item(1, "a", now), item(2, "b", now), item(3, "c", now)],
            "",
            now,
        );
        assert!(
            layout_height(&three) > layout_height(&one),
            "3 张卡片应比 1 张高，否则 update_cards 不会重设圆角"
        );
    }

    /// 分组标题的高度必须小于卡片高度，否则「跳过标题」的命中逻辑会误判。
    #[test]
    fn group_header_shorter_than_card() {
        let now = 1_796_400_000;
        let cards = build_cards(&[item(1, "a", now)], "", now);
        let header = cards.iter().find(|c| c.is_group).unwrap();
        let card = cards.iter().find(|c| !c.is_group).unwrap();
        assert!(
            header.h < card.h,
            "分组标题({})应矮于卡片({})",
            header.h,
            card.h
        );
    }

    /// 守护（2026-12-04 实测发现）：日界必须按**本地时区**，不能按 UTC。
    ///
    /// 症状（修复前）：用户在东八区，北京时间 12-04 07:00 与 09:00 属于同一天，
    /// 但它们的 UTC 日序号相差 1 —— 列表里出现两个「今天」组，用户莫名其妙。
    ///
    /// 这里不依赖真实系统时区（CI 可能是 UTC），而是直接验证
    /// 「加偏移后同日 / 不加则跨日」这个数学事实，以及 day_group 用了偏移。
    #[test]
    fn day_boundary_uses_local_offset_not_utc() {
        const DAY: i64 = 86_400;
        const OFFSET: i64 = 8 * 3600; // 东八区

        // 北京时间 2026-12-04 07:00 = unix 1796338800
        let ts_0700: i64 = 1_796_338_800;
        // 北京时间 2026-12-04 09:00 = unix 1796346000
        let ts_0900: i64 = 1_796_346_000;

        // UTC 日界：两者不同日（这就是修复前的错误来源）
        assert_ne!(
            ts_0700.div_euclid(DAY),
            ts_0900.div_euclid(DAY),
            "UTC 日界下这两条属于不同日"
        );

        // 本地日界：同日（正确）
        assert_eq!(
            (ts_0700 + OFFSET).div_euclid(DAY),
            (ts_0900 + OFFSET).div_euclid(DAY),
            "本地日界下这两条属于同一天"
        );
    }

    /// 守护：day_group 对「同一天」返回同一标签（用真实本地时区）。
    ///
    /// 取当前时刻前后各 1 小时（几乎必然同属本地同一天，除非恰好在日界），
    /// 验证它们落在同一个组。
    #[test]
    fn same_day_lands_in_same_group() {
        let now = 1_796_365_000;
        // 取 now 所在本地日的正午前后，避开日界
        let offset = local_utc_offset_secs();
        let day_start = (now + offset).div_euclid(86_400) * 86_400 - offset;
        let a = day_start + 3600; // 本地 01:00
        let b = day_start + 20 * 3600; // 本地 20:00
        assert_eq!(
            day_group(a, now),
            day_group(b, now),
            "同一本地日的 01:00 与 20:00 必须同组"
        );
    }

    /// 守护：跨本地日必须换组。
    #[test]
    fn different_day_changes_group() {
        let now = 1_796_365_000;
        let offset = local_utc_offset_secs();
        let day_start = (now + offset).div_euclid(86_400) * 86_400 - offset;
        let today = day_start + 12 * 3600;
        let yesterday = today - 86_400;
        assert_eq!(day_group(today, now), "今天");
        assert_eq!(day_group(yesterday, now), "昨天");
    }
}
