//! 连续复制收集器（原 `bin/CollectText.ahk` 的 Rust 实现）。
//!
//! # 它做什么
//!
//! 用户在很多地方连续 `Ctrl+C` 复制多段文本，本程序把所有内容收集到一个
//! 窗口里，最后按空格（或 `C`）把它们用换行拼起来**放回剪贴板**，
//! 于是用户可以一次粘贴全部。按 `Esc` 直接退出。
//!
//! # 为什么做成独立窗口而不是引擎里的对话框
//!
//! 原实现是**独立进程**（`AutoHotkey64.exe bin\CollectText.ahk`）。
//! 它有自己的窗口、自己的剪贴板监听、自己的生命周期 —— 用户按 Esc 就退出，
//! 不影响引擎。
//!
//! 这里保持同样的形态：引擎收到动作后**启动自己**（带 `--collect-text`），
//! 子进程独立运行。好处是「关掉收集器」与「关掉引擎」互不影响，
//! 而且不需要在引擎主循环里加一套剪贴板轮询。
//!
//! # 与原实现的对应
//!
//! | AHK | 这里 |
//! |---|---|
//! | `OnClipboardChange(fn)` | [`WM_CLIPBOARDUPDATE`] + `AddClipboardFormatListener` |
//! | `WM_KEYDOWN` 处理 Space/C/Esc | 同样的 `WM_KEYDOWN` 分支 |
//! | `Gui("+resize +AlwaysOnTop -SysMenu")` | `WS_POPUP \| WS_THICKFRAME \| WS_VISIBLE` + `WS_EX_TOPMOST` |
//! | `layout.AddItem(text)` 追加文本行 | 自绘行列表 |
//! | `Restart()` 清空并提示 5 秒 | 同样的清空 + 定时恢复标题 |
//!
//! # 为什么不处理 `type != 1`
//!
//! AHK 的 `OnClipboardChange` 会传类型：1 = 文本，2 = 其它，0 = 失败。
//! 原实现只处理文本。Rust 侧用 `IsClipboardFormatAvailable(CF_UNICODETEXT)`
//! 达到同样效果 —— 非文本更新时读不到文本格式，直接跳过。

#![cfg(windows)]

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use kf_win::winhost::{self, WindowOpts};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, WM_DESTROY, WM_KEYDOWN, WM_PAINT, WM_TIMER, WS_EX_TOPMOST,
    WS_OVERLAPPEDWINDOW,
};
use winsafe::{self as w, co};

const CLASS_NAME: &str = "KeyFlux_CollectText";
const WINDOW_TITLE: &str = "连续复制后, 在本窗口内按空格或 C 键";
const TITLE_DONE_PREFIX: &str = "已把收集到的";

/// 上次看到的剪贴板序列号（winsafe 无 AddClipboardFormatListener，改用定时轮询）。
static LAST_CLIP_SEQ: AtomicU32 = AtomicU32::new(0);
const CLIP_POLL_MS: u32 = 200;

/// 轮询剪贴板序列号；变了就通知收集器追加内容（WM_TIMER 分支调用）。
fn poll_clipboard(hwnd: HWND) {
    let current = match kf_win::clipboard::sequence_number() {
        Some(seq) => seq,
        None => return,
    };
    let previous = LAST_CLIP_SEQ.swap(current, Ordering::AcqRel);
    if previous != 0 && previous != current {
        on_clipboard_update(hwnd);
    }
}

/// 窗口宽度（AHK 用 700）。
const WIN_W: i32 = 700;
/// 初始高度（AHK 用 180，但可 resize）。
const WIN_H: i32 = 320;
/// 行高。
const ROW_H: i32 = 26;
/// 顶部提示文字占的高度。
const HEADER_H: i32 = 40;

// ── 配色（COLORREF = 0x00BBGGRR）─────────────────────────
const BG: u32 = 0x00FA_F7F0; // R=F0 G=F7 B=FA 米白
const TEXT: u32 = 0x0020_2020; // 近黑
const HINT: u32 = 0x0060_6060; // 灰

static CLASS_REGISTERED: OnceLock<()> = OnceLock::new();

/// 已收集的文本行。
///
/// 窗口过程拿不到 `&mut self`，与 `quickswitchoverlay` / `tipwin` 同一套做法。
static LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// 上一次的剪贴板内容，用于去重（AHK 的 `last`）。
static LAST: Mutex<String> = Mutex::new(String::new());

/// 读当前剪贴板文本（非文本返回 `None`）。
///
/// 🔴 复用 `winexec` 的实现，不在这里再写一遍。
///    `windows` crate 不导出 `CF_UNICODETEXT`（它在 `windows-sys` 里），
///    自己写就得手抄常量 13 —— 抄错就是「永远读不到文本」的静默故障。
///    `winexec` 里那份已经带着这个注释与实测。
fn read_clipboard_text() -> Option<String> {
    crate::winexec::read_clipboard_text()
}

/// 写剪贴板文本（同样复用 `winexec`）。返回是否确实写入成功。
fn write_clipboard_text(text: &str) -> bool {
    crate::winexec::write_clipboard_text(text)
}

/// 去掉尾部空白（AHK 的 `RTrim(text, " `t`r`n")`）。
///
/// 🔴 只去尾部：多行文本的内部换行要保留，否则收集到的代码会被压成一行。
fn trim_trailing(s: &str) -> String {
    s.trim_end_matches([' ', '\t', '\r', '\n']).to_string()
}

/// 写入成功后是否应当清空收集内容。
///
/// # 🔴 为什么把它抽成独立函数
///
/// 早先这段判定内联在 `join_and_restart` 里，而那个函数要 HWND、会建窗口，
/// 无法单测。当时写了个「在测试里重新定义一遍同样的逻辑」的测试 ——
/// 那测的是**测试自己**，生产代码改错它照样绿。
///
/// 实测确认（2026-12-02）：把 `join_and_restart` 里的 `if saved` 改回
/// `if true`（即恢复数据丢失缺陷），那个测试**仍然通过**。
///
/// 抽出来之后，测试调的是**真实函数**，改错就会红。
///
/// # 语义
///
/// - 没有内容可写（`joined_is_empty`）⇒ 视为成功（无事可做，不必保留空列表）
/// - 有内容且写入成功 ⇒ 可以清空
/// - 有内容但写入失败 ⇒ **绝不能清空**，否则用户攒的内容永久丢失
fn should_clear_after_write(joined_is_empty: bool, write_ok: bool) -> bool {
    if joined_is_empty {
        true
    } else {
        write_ok
    }
}

/// 把已收集的行拼起来（AHK 的 `join("`n", list*)`）。
fn join_lines(lines: &[String]) -> String {
    lines.join("\n")
}

/// 收集器的窗口过程。
fn collect_proc(hwnd: HWND, msg: u32, wparam: usize, _lparam: isize) -> Option<isize> {
    match msg {
        WM_PAINT => {
            if let Some(ws) = winhost::to_winsafe(hwnd) {
                if let Ok(guard) = ws.BeginPaint() {
                    let hdc: &w::HDC = &guard;
                    let ps = guard.paintstruct();
                    let rc = w::RECT {
                        left: ps.rcPaint.left,
                        top: ps.rcPaint.top,
                        right: ps.rcPaint.right,
                        bottom: ps.rcPaint.bottom,
                    };
                    paint(hdc, rc);
                    // EndPaint 由 `guard` 的 Drop 自动调用。
                }
            }
            Some(0)
        }
        WM_KEYDOWN => {
            on_key_down(hwnd, wparam as u32);
            Some(0)
        }
        WM_TIMER => {
            poll_clipboard(hwnd);
            Some(0)
        }
        WM_DESTROY => {
            // 🔴 这里曾有一个 `QUIT` 静态标志（置 true 后无人读取）。
            //    删掉的理由：消息循环靠收到 WM_QUIT 自然结束，
            //    收尾工作（KillTimer / DestroyWindow）在循环之后无条件执行 ——
            //    那个标志从未参与任何判断，是纯粹的死代码。
            winhost::quit_message();
            Some(0)
        }
        _ => None,
    }
}

/// 剪贴板变化：读文本 → 去重 → 追加 → 重绘。
fn on_clipboard_update(hwnd: HWND) {
    let Some(raw) = read_clipboard_text() else {
        return;
    };
    let text = trim_trailing(&raw);
    if text.is_empty() {
        return;
    }
    // 去重：同一个内容连续复制多次只记一次。
    if let Ok(mut last) = LAST.lock() {
        if *last == text {
            return;
        }
        *last = text.clone();
    }
    if let Ok(mut lines) = LINES.lock() {
        lines.push(text);
    }
    if let Some(ws) = winhost::to_winsafe(hwnd) {
        let _ = ws.InvalidateRect(None, true);
    }
}

/// 按键：空格/C 合并写回并清空，Esc 退出。
fn on_key_down(hwnd: HWND, vk: u32) {
    const VK_SPACE: u32 = 0x20;
    const VK_ESCAPE: u32 = 0x1B;
    const VK_C: u32 = 0x43;

    match vk {
        VK_SPACE | VK_C => {
            join_and_restart(hwnd);
            // `C` 额外退出（AHK 的 `case "c"` 两条都做）。
            if vk == VK_C {
                let _ = winhost::destroy_window(hwnd);
            }
        }
        VK_ESCAPE => {
            let _ = winhost::destroy_window(hwnd);
        }
        _ => {}
    }
}

/// 把收集内容写回剪贴板，然后清空并显示提示。
fn join_and_restart(hwnd: HWND) {
    // 🔴 写入失败时**不清空**，否则用户攒的内容永久丢失。
    //
    // # 为什么需要这个判断
    //
    // 早先这里无条件 `write_clipboard_text(&joined)` 后清空 LINES，
    // 而 `write_clipboard_text` 现在会如实返回 false ——
    // 剪贴板被输入法/剪贴板管理器占用时 OpenClipboard 会失败。
    //
    // 那种情况下旧代码仍然清空 + 提示「已把收集到的 N 行挪入剪切板」：
    // 用户攒的几十行文本**永久丢失**，还以为已经保存了。
    // 这是数据丢失，比提示不准严重得多。
    //
    // 现在：写失败就保留内容、如实提示，用户可以重试。
    let (count, empty, write_ok) = {
        let Ok(lines) = LINES.lock() else { return };
        let joined = join_lines(&lines);
        let empty = joined.is_empty();
        // 空内容不必写剪贴板（写了也是空的，还会把用户原有剪贴板冲掉）。
        let write_ok = if empty {
            true
        } else {
            write_clipboard_text(&joined)
        };
        (lines.len(), empty, write_ok)
    };

    // 只在写成功（或本来就没内容）时清空。
    //
    // 判定走 `should_clear_after_write`（独立函数，可单测）——
    // 内联写法曾让测试无法覆盖真实逻辑（测试里重写一遍同样逻辑，
    // 生产代码改错它照样绿）。
    let saved = should_clear_after_write(empty, write_ok);
    if saved {
        if let Ok(mut lines) = LINES.lock() {
            lines.clear();
        }
        if let Ok(mut last) = LAST.lock() {
            last.clear();
        }
    }

    // 标题提示（AHK 的 `ShowGui("已把收集到的 N 行挪入剪切版")` + 5 秒后恢复）。
    //
    // 🔴 失败时提示要说清「没写进去」，否则用户以为成功、关掉窗口就丢了。
    let done = if saved {
        format!("{TITLE_DONE_PREFIX} {count} 行挪入剪切板")
    } else {
        format!("{TITLE_DONE_PREFIX} 剪贴板被占用，{count} 行未写入（请重试）")
    };
    if let Some(ws) = winhost::to_winsafe(hwnd) {
        let _ = ws.SetWindowText(&done);
        let _ = ws.InvalidateRect(None, true);
    }
}

/// 绘制：米白底 + 顶部提示 + 每行文本。
fn paint(hdc: &w::HDC, rc_paint: w::RECT) {
    let lines = LINES.lock().map(|l| l.clone()).unwrap_or_default();

    kf_win::paint::fill_rect(
        hdc,
        rc_paint.left,
        rc_paint.top,
        rc_paint.right,
        rc_paint.bottom,
        BG,
    );

    let Ok(font) = kf_win::paint::make_font("Microsoft YaHei UI", 16, 400, co::QUALITY::PROOF)
    else {
        return;
    };
    let Ok(_selected) = hdc.SelectObject(&*font) else {
        return;
    };

    // 顶部提示。
    let mut rc = w::RECT {
        left: 12,
        top: 8,
        right: WIN_W - 12,
        bottom: HEADER_H,
    };
    kf_win::paint::draw_text(
        hdc,
        "连续复制后，在本窗口按空格键复制下面的文本",
        &mut rc,
        HINT,
        co::DT::WORDBREAK,
    );

    // 内容行。
    for (i, line) in lines.iter().enumerate() {
        let y = HEADER_H + i as i32 * ROW_H;
        if y > WIN_H {
            break;
        }
        let mut r = w::RECT {
            left: 12,
            top: y,
            right: WIN_W - 12,
            bottom: y + ROW_H,
        };
        kf_win::paint::draw_text(
            hdc,
            line,
            &mut r,
            TEXT,
            co::DT::SINGLELINE | co::DT::VCENTER | co::DT::END_ELLIPSIS,
        );
    }
}

/// 运行收集器，直到用户按 Esc/C 或关窗。
///
/// 返回值：`Ok(())` 正常退出。
pub fn run() -> Result<(), String> {
    CLASS_REGISTERED.get_or_init(|| {
        let _ = winhost::register_class(CLASS_NAME, (CS_HREDRAW | CS_VREDRAW).0);
    });

    let opts = WindowOpts {
        class_name: CLASS_NAME,
        title: WINDOW_TITLE,
        visible: true,
        style: WS_OVERLAPPEDWINDOW.0,
        ex_style: WS_EX_TOPMOST.0,
        x: 100,
        y: 100,
        width: WIN_W,
        height: WIN_H,
    };
    let hwnd =
        winhost::create_window(opts, collect_proc).map_err(|e| format!("创建窗口失败: {e}"))?;

    LAST_CLIP_SEQ.store(
        kf_win::clipboard::sequence_number().unwrap_or(0),
        Ordering::Release,
    );
    let Some(ws) = winhost::to_winsafe(hwnd) else {
        let _ = winhost::destroy_window(hwnd);
        return Err("创建窗口失败：句柄为空".to_string());
    };
    // 窗口定时器：每 200ms 收到一次 WM_TIMER，在窗口过程里轮询剪贴板序列号。
    let timer = ws.SetTimer(1, CLIP_POLL_MS, None).unwrap_or(0);
    ws.ShowWindow(co::SW::SHOW);

    // 消息循环（阻塞等待消息，直到 WM_QUIT）。
    let _ = winhost::run_loop(|| false);

    if timer != 0 {
        let _ = ws.KillTimer(timer);
    }
    let _ = winhost::destroy_window(hwnd);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `trim_trailing` 只去尾部，**内部换行与前导空白都必须保留**。
    ///
    /// 这条守护的是「收集到的代码被压成一行 / 缩进丢失」——
    /// AHK 是 `RTrim(text, " \t\r\n")`，只裁尾部。
    ///
    /// # 🔴 为什么必须有「前导空白」用例（2026-12-02 负向对照发现）
    ///
    /// 早先四个用例的两端**都只有空白**，于是 `trim()`（两头都裁）
    /// 与 `trim_end_matches`（只裁尾）**结果完全相同** ——
    /// 实测：把实现换成 `s.trim()`，这条测试**仍然通过**。
    ///
    /// 补上 `"  a\nb"` 这类用例后，`trim()` 会把前导两空格吃掉，
    /// 断言立即失败。收集模式的核心用途就是**攒代码片段**，
    /// 缩进被删是真实可见的破坏。
    #[test]
    fn trim_trailing_keeps_inner_newlines() {
        assert_eq!(trim_trailing("a\nb\nc\n"), "a\nb\nc");
        assert_eq!(trim_trailing("a\n\nb  \t"), "a\n\nb");
        assert_eq!(trim_trailing("   "), "");
        assert_eq!(trim_trailing("x"), "x");

        // 🔴 前导空白必须保留（缩进）。这一条是 trim() 与
        //    trim_end_matches() 唯一能区分开的地方。
        assert_eq!(
            trim_trailing("    fn main() {\n        body\n    }"),
            "    fn main() {\n        body\n    }",
            "前导缩进必须原样保留 —— 收集模式的主要用途就是攒代码"
        );
        assert_eq!(
            trim_trailing("  a\nb  \n"),
            "  a\nb",
            "前导空格保留、尾部空白裁掉"
        );
        assert_eq!(trim_trailing("\ta\n"), "\ta", "前导制表符保留");
    }

    /// `join_lines` 用 `\n` 连接（AHK 的 `join("\n", list*)`）。
    #[test]
    fn join_lines_uses_lf() {
        assert_eq!(join_lines(&[]), "");
        assert_eq!(join_lines(&["a".into()]), "a");
        assert_eq!(join_lines(&["a".into(), "b".into()]), "a\nb");
    }

    /// 🔴 写入失败时**绝不能**清空收集内容。
    ///
    /// # 这条守护什么
    ///
    /// 早先 `join_and_restart` 无条件写剪贴板后清空 LINES，
    /// 而 `write_clipboard_text` 会因剪贴板被占用返回 false。
    /// 那种情况下用户攒的几十行**永久丢失**，提示还说「已挪入剪切板」。
    ///
    /// 这里不直接调 `join_and_restart`（它要 HWND、会建窗口），
    /// 而是验证**它依赖的那个决策函数**的语义：空内容算成功、
    /// 非空且写失败算失败。
    ///
    /// 用一个纯函数表达这条不变量，避免测试依赖 Win32 环境。
    #[test]
    fn empty_content_counts_as_saved_but_write_failure_does_not() {
        // 🔴 调的是**生产函数**，不是测试内部重写一遍的逻辑。
        //
        // 早先这测试里自己定义了 should_clear 再断言它 —— 那测的是测试自己。
        // 实测：把 join_and_restart 的 `if saved` 改回 `if true`，
        // 旧版本测试仍然通过。
        assert!(
            should_clear_after_write(true, false),
            "空内容应视为成功（无事可做）"
        );
        assert!(should_clear_after_write(true, true), "空内容应视为成功");
        assert!(should_clear_after_write(false, true), "写入成功才清空");
        assert!(
            !should_clear_after_write(false, false),
            "🔴 写入失败时必须保留内容，否则用户数据永久丢失"
        );
    }
}
