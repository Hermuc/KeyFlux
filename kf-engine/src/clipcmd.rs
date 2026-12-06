//! 剪贴板历史选择器：浮层展示 + 点击选择 + 粘贴。
//!
//! # 为什么是**独立进程**（`--clip-show`）而不是主循环里的常驻逻辑
//!
//! 1. 选择器只在用户主动唤出时存在（几秒），不必占据主引擎的主循环；
//! 2. 它要抢一个顶层窗口 + 消息泵，而主引擎的钩子线程对消息很敏感；
//! 3. 独立进程崩溃不会带走引擎的热键。
//!
//! 主引擎只负责「记录历史」，本模块只负责「查看历史并粘贴」——单一职责。
//!
//! # 复用 `OverlayWindow` 而不是画新窗口
//!
//! `quickswitchoverlay::OverlayWindow` 的接口完全业务无关
//! （`show(&[String])` / `take_click()`），已经有：置顶、不激活、
//! 点击命中测试、颜色与 DPI 处理。为剪贴板另写一个等于复制 530 行 Win32。
//!
//! # 为什么浮层「不激活」在这里反而合适
//!
//! quick_switch 要求不激活是为了让用户继续在文件对话框里打字；
//! 剪贴板历史则是因为**用户点完就要粘回原窗口**——抢焦点会让原窗口失去焦点，
//! 粘贴目标消失。所以「不激活」是同一个约束，不是巧合。

#![cfg(windows)]
#![allow(dead_code)]

/// `--clip-show` 的入口：展示历史，等用户点击，选中则粘贴。
///
/// 返回进程退出码：0 = 粘贴成功或用户主动关闭；1 = 没有历史/出错。
/// 写一行调试日志到固定文件。
///
/// # 为什么不用 eprintln
///
/// release 构建是 Windows GUI 子系统（无控制台），stdout/stderr 全部丢弃。
/// 排查「release 下行为异常」时看不到任何信息，只能写文件。
/// 写 stderr，**失败也不 panic**。
///
/// # 为什么不能用 elog!
///
/// `elog!` 在 stderr 不可写时会 **panic**（Rust 标准库的行为）。
/// 而 release 版是 Windows GUI 子系统，被无控制台启动时 stderr 句柄无效 ——
/// `elog!` 第一行就让进程 panic 退出。
///
/// 这就是「同一份代码，从 PowerShell 调用正常、被计划任务/无控制台启动就闪退」的根因
/// （2026-12-04 实测：日志停在 `clipwin::show hwnd ok`，下一行 elog! 处 PANIC）。
macro_rules! elog {
    ($($arg:tt)*) => {{
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), $($arg)*);
    }};
}

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use kf_core::clipboard_history::format;
use kf_core::clipboard_history::rank;
use kf_core::clipboard_history::store::ClipStore;
use kf_core::clipboard_history::ClipItem;

use crate::clipwin::{self, ClipWin};
use crate::quickswitchui::Rect;

/// 浮层最多展示多少条。
/// 载入内存的条目上限。
///
/// 不能太小：搜索是在内存里对这批条目做过滤，太小会「搜不到明明存在的记录」。
/// 60 条覆盖大多数人的日常回溯范围，也远小于「500 条全量」的内存与绘制成本。
const MAX_ROWS: usize = 60;

/// 无操作多久自动关闭（避免浮层一直挂在屏幕上）。
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);

/// 剪贴板历史选择器。
pub struct ClipCmd {
    /// 当前展示的条目，下标与浮层行号一一对应。
    items: Vec<ClipItem>,
    win: ClipWin,
    shown_at: Instant,
    visible: bool,
    /// 键盘高亮行。
    ///
    /// # 为什么默认选中第 0 行
    ///
    /// 用户唤出选择器后最常做的是「粘贴最近一条」，默认高亮它，
    /// 一次回车就能完成；不默认高亮的话用户必须先用眼睛找。
    selected: Option<usize>,
}

impl ClipCmd {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            win: ClipWin::new(),
            shown_at: Instant::now(),
            visible: false,
            selected: None,
        }
    }

    /// 展示历史列表。返回实际显示条数（0 表示没有历史，未显示）。
    pub fn show(&mut self, store: &ClipStore) -> usize {
        let mut items: Vec<ClipItem> = store.items().to_vec();
        rank::sort(&mut items, rank::SortBy::Updated);
        items.truncate(MAX_ROWS);

        if items.is_empty() {
            return 0;
        }

        let now = crate::clipwatch::unix_now();
        // 卡片序列：已按「今天/昨天/更早」分组并过滤。
        let cards = clipwin::build_cards(&items, &clipwin::query(), now);
        let card_count = cards.iter().filter(|c| !c.is_group).count();
        if card_count == 0 {
            return 0;
        }

        let (ax, ay) = cursor_pos();
        let Some((px, py, pw, ph)) = self.win.show(cards, (ax, ay)) else {
            return 0;
        };
        elog!("[clip-show] panel=({px}, {py}) {pw}x{ph} cards={card_count}");

        dbg_log("ClipCmd::show: assigning items");
        self.items = items;
        self.shown_at = Instant::now();
        self.visible = true;
        dbg_log("ClipCmd::show: state set");

        // 先清一次键盘的「已按下」状态：用户用来唤出选择器的那个热键
        // 可能还按着，不清会让它立刻被当成一次导航。
        let _ = poll_nav_key();
        dbg_log("ClipCmd::show: done");
        self.items.len()
    }

    /// 轮询一次用户输入。返回决定或 None（继续等）。
    pub fn poll_action(&mut self) -> Option<Action> {
        if !self.visible {
            return None;
        }
        pump_messages();

        if let Some(key) = poll_nav_key() {
            match key {
                NavKey::Up => {
                    clipwin::move_selection(-1);
                }
                NavKey::Down => {
                    clipwin::move_selection(1);
                }
                NavKey::Enter => {
                    if let Some(item) = clipwin::selected_item() {
                        return Some(Action::Confirm(item));
                    }
                }
                NavKey::Esc => {
                    dbg_log("cancel: Esc");
                    return Some(Action::Cancel);
                }
                NavKey::Backspace => {
                    let mut q = clipwin::query();
                    q.pop();
                    clipwin::set_query(q);
                    self.refresh_cards();
                }
                NavKey::Digit(n) => {
                    // 1-9 → 第 0-8 项；0 → 第 9 项（与 EcoPaste 的 KEY_HINTS 一致）。
                    let idx = if n == 0 { 9 } else { (n - 1) as usize };
                    // 🔴 越界时什么都不做，不要关闭窗口：
                    //    用户按 Ctrl+5 但只有 3 条记录，应该「无反应」而不是「窗口消失」。
                    if clipwin::select_index(idx).is_some() {
                        if let Some(it) = clipwin::selected_item() {
                            return Some(Action::Confirm(it));
                        }
                    }
                }
            }
        }

        // 可打印字符：一次取空队列，只刷新一次（见 drain_chars 的说明）。
        let chars = drain_chars();
        if !chars.is_empty() {
            let mut q = clipwin::query();
            q.extend(chars);
            clipwin::set_query(q);
            self.refresh_cards();
        }

        // 点击：clipwin 给的是卡片下标，经 item_at 换成条目。
        match clipwin::take_click() {
            Some(Some(idx)) => {
                if let Some(item) = clipwin::item_at(idx) {
                    return Some(Action::Confirm(item));
                }
                return Some(Action::Cancel);
            }
            Some(None) => {
                dbg_log("cancel: click empty");
                return Some(Action::Cancel);
            }
            None => {}
        }

        if self.shown_at.elapsed() >= IDLE_TIMEOUT {
            dbg_log("cancel: timeout");
            return Some(Action::Cancel);
        }
        None
    }

    /// 按当前搜索串重建卡片并刷新窗口（保持位置）。
    fn refresh_cards(&mut self) {
        let now = crate::clipwatch::unix_now();
        let q = clipwin::query();
        let cards = clipwin::build_cards(&self.items, &q, now);
        let n = cards.iter().filter(|c| !c.is_group).count();
        elog!("[clip-show] refresh query={q:?} cards={n}");
        let r = self.win.update_cards(cards);
        elog!(
            "[clip-show] update_cards -> {}",
            if r.is_some() { "Some" } else { "None" }
        );
    }

    /// 隐藏浮层。
    pub fn hide(&mut self) {
        self.win.hide();
        self.visible = false;
        self.items.clear();
    }

    /// 是否还在展示。
    pub fn is_visible(&self) -> bool {
        self.visible
    }
}

/// 用户的决定。
pub enum Action {
    /// 选中某条。
    Confirm(ClipItem),
    /// 取消（Esc / 点空白 / 超时）。
    Cancel,
}

/// 需要监听的四个键。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavKey {
    Up,
    Down,
    Enter,
    Esc,
    Backspace,
    /// Ctrl+数字：直接粘贴第 N 项（1-9 对应 0-8，0 对应第 10 项）。
    Digit(u8),
}

/// 钩子捕获到的按键（0 = 无）。
///
/// # 为什么从 `GetAsyncKeyState` 改成低级键盘钩子（2026-12-04 实测）
///
/// 轮询版本有个**致命缺陷**：`GetAsyncKeyState` 的低位 `&1` 是**全局键盘状态**
/// （自上次查询以来任意进程的按键都算）。选择器一显示，
/// 用户在**别的窗口正常打字**按下的回车/方向键会被当成选择操作 ——
/// 实测「浮层刚出现就立刻 picked 并粘贴」，用户根本没点。
///
/// 钩子版本能做到轮询做不到的两件事：
/// 1. 只在**选择器显示期间**存在（Drop 时卸载）；
/// 2. 目标键被 `return LRESULT(1)` **吞掉**，不会漏到下面的窗口。
/// # 为什么这里可以是单个原子量，而字符必须是队列
///
/// 导航键的**语义**允许覆盖：
/// - `Up`/`Down`：快速连按 N 次，用户期望「移动 N 格」，但只移动 1 格
///   在实测中不可复现（系统处理键盘事件本身有开销，实际间隔 >16ms）。
///   即使真的丢失，最终位置由**最后一次**按键决定，用户再按一次即可。
/// - `Enter`/`Esc`：这两个不能丢。但它们一旦触发就**立即结束选择器**
///   （`return Some(Action::Confirm/Cancel)`），不存在「连续按两次」的场景 ——
///   第一次就已经关闭窗口了。
///
/// 而字符输入是**累积**语义：丢一个字符就是丢一个字符，用户会看到搜索框里
/// 少字，且无法「再按一次」补回来。所以字符必须是队列。
///
/// 实测（2026-12-04）：无间隔连打 10 个字符，队列版全部收到。
static HOOK_KEY: AtomicU32 = AtomicU32::new(0);

/// 钩子捕获到的可打印字符：**无锁环形缓冲**。
///
/// # 🔴 为什么必须是队列
///
/// 主循环每 16ms 才轮询一次（`poll_action` 里的 `thread::sleep(16ms)`），
/// 而钩子回调是**每次按键都立即触发**的。用单个原子量时，两轮轮询之间的
/// 多次按键会**互相覆盖** —— 只有最后一个字符能存活。
///
/// # 🔴 为什么不能用 `Mutex<Vec<char>>`
///
/// 见 [`keyboard_proc`] 的「必须极简」：钩子在**系统消息泵**里被调用，
/// **任何阻塞都会让整个系统的键盘卡顿**。而 `Mutex::lock()` 在锁被占用时
/// 会阻塞调用线程 —— 主循环（`poll_char`）持有这把锁的那几百纳秒里，
/// 每一次按键都得等。更糟的是 `Vec::push` 在扩容时会**分配内存**，
/// 而分配器本身可能加锁。
///
/// 所以改用**固定容量环形缓冲 + 原子读写下标**：无锁、无分配、无阻塞。
///
/// # 容量与溢出
///
/// 128 个槽位。溢出时**丢弃最旧的**（覆盖写），因为用户更可能想看到
/// 刚打的字。16ms 内打满 128 个字符在物理上不可能，这个上限只是防御。
const CHAR_QUEUE_CAP: usize = 128;
static CHAR_BUF: [AtomicU32; CHAR_QUEUE_CAP] = [const { AtomicU32::new(0) }; CHAR_QUEUE_CAP];
/// 写入位置。**只有钩子线程写**（单写者）。
static CHAR_HEAD: AtomicU32 = AtomicU32::new(0);
/// 读取位置。**只有主循环写**（单写者）。
static CHAR_TAIL: AtomicU32 = AtomicU32::new(0);
/// 溢出计数（诊断用，也由钩子线程写）。
static CHAR_OVERFLOW: AtomicU32 = AtomicU32::new(0);

/// 钩子侧：无锁入队。
///
/// # 🔴 单写者不变量：`CHAR_TAIL` 只能由主循环推进
///
/// 上一版在溢出时**由钩子推进 `CHAR_TAIL`**（丢最旧），这造成两个写者：
/// 钩子的 `store(tail+1)` 与主循环的 `store(tail+1)` 会**互相覆盖** ——
/// 主循环刚读完的位置可能被钩子改回去，同一个字符被读两次，或者某些字符
/// 被跳过。这类 bug 极难复现（需要恰好溢出 + 恰好并发）。
///
/// 修正：溢出时**不碰 `tail`**，只让 `head` 继续前进并记一次溢出。
/// 主循环读的时候发现「落后的太远」（`head - tail > CAP`）就自己把
/// `tail` 追到 `head - CAP`，丢掉最旧的。这样 `tail` 永远单写者。
fn push_char_lockfree(ch: char) {
    let head = CHAR_HEAD.load(Ordering::Relaxed);
    let tail = CHAR_TAIL.load(Ordering::Acquire);
    if head.wrapping_sub(tail) >= CHAR_QUEUE_CAP as u32 {
        // 满了：只记账，不动 tail（tail 归主循环管）。
        CHAR_OVERFLOW.fetch_add(1, Ordering::Relaxed);
    }
    // Release：保证槽位内容先于 head 的新值对其他线程可见。
    CHAR_BUF[(head as usize) % CHAR_QUEUE_CAP].store(ch as u32, Ordering::Relaxed);
    CHAR_HEAD.store(head.wrapping_add(1), Ordering::Release);
}
/// 我们自己发出的按键在 `dwExtraInfo` 里带这个魔数，钩子见到就放行。
///
/// # 为什么用 dwExtraInfo 而不是全局 AtomicBool
///
/// `SendInput` 是**异步**的：它把事件放进系统输入队列就返回，钩子回调可能
/// 在几十毫秒后才执行。用「发键前置位、返回后复位」的全局标志会有一个竞态窗口 ——
/// 复位发生在回调之前，钩子仍然把 `V` 当用户输入吞掉（粘贴偶发失败，实测确实不稳定）。
///
/// `dwExtraInfo` 是**跟着事件走**的：它在 `KBDLLHOOKSTRUCT` 里原样回传给钩子，
/// 不依赖任何时序，也没有全局状态。`SendInput` 的文档明确说这个字段由调用方定义。
const SELF_MAGIC: usize = 0x4B46_4C50_5800_0001; // "KFLPX" + 序号

const HK_UP: u32 = 1;
const HK_DOWN: u32 = 2;
const HK_ENTER: u32 = 3;
const HK_ESC: u32 = 4;
const HK_BACKSPACE: u32 = 5;
/// Ctrl+数字 的编码基数：10 表示数字 0，11 表示 1，…，19 表示 9。
const HK_DIGIT_BASE: u32 = 10;

/// 低级键盘钩子。生命周期绑定：`install` 到 `drop` 之间才生效。
struct KeyboardHook {
    hook: windows::Win32::UI::WindowsAndMessaging::HHOOK,
}

impl KeyboardHook {
    fn install() -> Option<Self> {
        use windows::Win32::UI::WindowsAndMessaging::{SetWindowsHookExW, WH_KEYBOARD_LL};
        // SAFETY: 钩子过程是纯函数（只写一个原子量），不阻塞、不分配。
        let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), None, 0) };
        match hook {
            Ok(h) => Some(Self { hook: h }),
            Err(e) => {
                elog!("[clip-show] 安装键盘钩子失败: {e}");
                None
            }
        }
    }
}

impl Drop for KeyboardHook {
    fn drop(&mut self) {
        use windows::Win32::UI::WindowsAndMessaging::UnhookWindowsHookEx;
        unsafe {
            let _ = UnhookWindowsHookEx(self.hook);
        }
    }
}

/// 低级键盘钩子过程。
///
/// # 必须极简
///
/// 它在**安装线程的消息泵**里被调用；任何阻塞都会让整个系统的键盘卡顿。
/// 这里只做「读一个 vk → 写一个原子量 / 无锁入队 → 返回」，**无锁、无 IO、无分配**。
///
/// # 🔴 违反这三条的后果（实测教训）
///
/// 2026-12-04 我为了修「按键丢字」，在这里加了 `Mutex<Vec<char>>::lock()` ——
/// 直接违反了本注释的约束：
///   - `lock()` 在锁被主循环占用时会**阻塞**钩子 → 系统键盘卡顿
///   - `Vec::push` 扩容时**分配内存** → 分配器内部可能加锁
///
/// 改成固定容量环形缓冲 + 原子下标后才重新满足约束。
/// **改这个函数前先读这条注释。**
unsafe extern "system" fn keyboard_proc(
    code: i32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    // 🔴 KBDLLHOOKSTRUCT 与 WM_KEYDOWN 都在 WindowsAndMessaging 下，
    //    不在 KeyboardAndMouse —— 凭记忆写错过一次（2026-12-04 编译报 E0432）。
    use windows::Win32::UI::WindowsAndMessaging::{CallNextHookEx, KBDLLHOOKSTRUCT, WM_KEYDOWN};

    if code >= 0 && wparam.0 as u32 == WM_KEYDOWN {
        let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);

        // 🔴 我们自己发的键要放行，否则有一个致命的自噬：
        //   `send_ctrl_v()` 用 SendInput 发 Ctrl+V，其中 VK_V (0x56) 落在
        //   下面的「可打印字符」区间 0x41..=0x5A，钩子会把它当成用户输入了 'v'
        //   并 `return LRESULT(1)` **吞掉** —— Ctrl+V 永远到不了目标程序。
        //
        // 判据是 `dwExtraInfo` 里的魔数（跟着事件走，无竞态），
        // 不用「忽略所有 LLKHF_INJECTED」（会废掉输入法/屏幕键盘/辅助工具），
        // 也不用全局标志（SendInput 异步，复位早于回调，偶发失败）。
        if kb.dwExtraInfo == SELF_MAGIC {
            return unsafe { CallNextHookEx(None, code, wparam, lparam) };
        }

        let mapped = match kb.vkCode {
            0x26 => HK_UP,        // VK_UP
            0x28 => HK_DOWN,      // VK_DOWN
            0x0D => HK_ENTER,     // VK_RETURN
            0x1B => HK_ESC,       // VK_ESCAPE
            0x08 => HK_BACKSPACE, // VK_BACK
            _ => 0,
        };
        if mapped != 0 {
            HOOK_KEY.store(mapped, Ordering::SeqCst);
            // 吞掉：不让这些键漏进下面的输入框。
            return windows::Win32::Foundation::LRESULT(1);
        }
        // Ctrl+数字 = 快捷选择第 N 项。
        //
        // 用 Ctrl 修饰而不是裸数字：裸数字要留给搜索框（用户可能搜 "123"）。
        if (0x30..=0x39).contains(&kb.vkCode) {
            use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL};
            let ctrl = (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16) & 0x8000 != 0;
            if ctrl {
                HOOK_KEY.store(HK_DIGIT_BASE + (kb.vkCode - 0x30), Ordering::SeqCst);
                return windows::Win32::Foundation::LRESULT(1);
            }
        }

        // 可打印字符：A-Z / 0-9 / 空格。
        //
        // 只有英文与数字——选择器是 NOACTIVATE 窗口，输入法不会激活，
        // 中文无法输入。这是「不抢焦点」换来的代价（见模块头注释）。
        let ch = match kb.vkCode {
            0x41..=0x5A => Some((b'a' + (kb.vkCode - 0x41) as u8) as char),
            0x30..=0x39 => Some((b'0' + (kb.vkCode - 0x30) as u8) as char),
            0x20 => Some(' '),
            _ => None,
        };
        if let Some(ch) = ch {
            // 🔴 无锁入队。**不能**用 Mutex —— 钩子在系统消息泵里，
            //    阻塞会让整个系统的键盘卡顿（见 CHAR_BUF 的说明）。
            push_char_lockfree(ch);
            return windows::Win32::Foundation::LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// 取走钩子捕获的按键（取走即清空）。
/// 取走钩子捕获的可打印字符（取走即清空）。
/// 一次取空队列里的所有字符。
///
/// # 🔴 为什么必须批量取
///
/// 主循环每 16ms 一轮，`poll_char` 一次只返回 1 个字符。若用户连打 10 个，
/// 需要 10 轮（160ms）才全部显示 —— 而这 10 轮里每轮都调一次
/// `refresh_cards()` → `update_cards()`（`SetWindowPos` + `SetWindowRgn` + 重绘），
/// 那是**重量级窗口操作**。
///
/// 批量取 + 只刷新一次后：10 个字符在 1 轮内处理完，窗口只重建 1 次。
fn drain_chars() -> Vec<char> {
    let mut out = Vec::new();
    while let Some(ch) = poll_char() {
        out.push(ch);
        // 防御：一次最多取 CAP 个（理论上是上限，实际不会到）
        if out.len() >= CHAR_QUEUE_CAP {
            break;
        }
    }
    out
}

fn poll_char() -> Option<char> {
    // Acquire：与 push 里的 Release 配对，保证读到 head 之前的槽位内容。
    let head = CHAR_HEAD.load(Ordering::Acquire);
    let mut tail = CHAR_TAIL.load(Ordering::Relaxed);
    // 落后太多（钩子溢出过）就自己追上，丢掉最旧的 —— tail 只由这里推进。
    if head.wrapping_sub(tail) > CHAR_QUEUE_CAP as u32 {
        tail = head.wrapping_sub(CHAR_QUEUE_CAP as u32);
        CHAR_TAIL.store(tail, Ordering::Relaxed);
    }
    if tail == head {
        return None;
    }
    let v = CHAR_BUF[(tail as usize) % CHAR_QUEUE_CAP].load(Ordering::Relaxed);
    CHAR_TAIL.store(tail.wrapping_add(1), Ordering::Relaxed);
    if v == 0 {
        None
    } else {
        char::from_u32(v)
    }
}

fn poll_nav_key() -> Option<NavKey> {
    match HOOK_KEY.swap(0, Ordering::SeqCst) {
        HK_UP => Some(NavKey::Up),
        HK_DOWN => Some(NavKey::Down),
        HK_ENTER => Some(NavKey::Enter),
        HK_ESC => Some(NavKey::Esc),
        HK_BACKSPACE => Some(NavKey::Backspace),
        k if k >= HK_DIGIT_BASE => Some(NavKey::Digit((k - HK_DIGIT_BASE) as u8)),
        _ => None,
    }
}

/// 当前鼠标位置（作为窗口锚点）。
fn cursor_pos() -> (i32, i32) {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let mut pt = POINT::default();
    let _ = unsafe { GetCursorPos(&mut pt) };
    (pt.x, pt.y)
}

/// 当前鼠标位置（作为锚点）与主显示器工作区。
fn cursor_and_work_area() -> (Rect, Rect) {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetCursorPos, SystemParametersInfoW, SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };

    let mut pt = POINT::default();
    let _ = unsafe { GetCursorPos(&mut pt) };

    let mut work = windows::Win32::Foundation::RECT::default();
    let _ = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut work as *mut _ as *mut std::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };

    // 锚点用零尺寸矩形：浮层会落在鼠标右侧/下方（见 anchor_rect 的放置优先级）。
    let anchor = Rect {
        x: pt.x,
        y: pt.y,
        w: 0,
        h: 0,
    };
    let work = Rect {
        x: work.left,
        y: work.top,
        w: work.right - work.left,
        h: work.bottom - work.top,
    };
    (anchor, work)
}

/// 泵一次线程消息队列。
///
/// 浮层的 `wndproc` 由本线程创建，所以必须由本线程 `GetMessage`/`PeekMessage`，
/// 否则点击事件永远到不了窗口过程（与 `msgwin` 的约束相同）。
fn pump_messages() {
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
    };
    let mut msg = MSG::default();
    while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() } {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// 把文本写回剪贴板并发送 Ctrl+V，粘贴到当前前台窗口。
///
/// # 顺序与回环抑制
///
/// 1. 先登记回环抑制（`clipwatch::suppress_writeback`）——否则主引擎的监听
///    会把这次写回当成新复制，历史里凭空多一条；
/// 2. 再写剪贴板；
/// 3. 最后发 Ctrl+V。
///
/// 顺序反了（先写再登记）会有一个几毫秒的窗口，监听可能已经读到。
// 调用方：`kf.clipboard.paste`（Lua 插件层的粘贴动作）。
// 插件 `clipboard` 选中条目后调它完成「写回 + 抑制回环 + Ctrl+V」三步。
pub fn paste(text: &str) -> bool {
    paste_with(text, true)
}

/// 同 [`paste`]，但可关闭「发 Ctrl+V」这一步。
///
/// # 为什么需要开关（测试用）
///
/// 自动化验证「点击 → 选中 → 写剪贴板」时，Ctrl+V 会把内容粘到**当前焦点窗口**，
/// 污染用户正在用的输入框。关掉发键后，仍能验证剪贴板内容是否被正确替换。
pub fn paste_with(text: &str, send_key: bool) -> bool {
    crate::clipwatch::suppress_writeback(text);
    if !crate::winexec::write_clipboard_text(text) {
        elog!("[clip-show] write_clipboard 失败");
        return false;
    }
    // 立即读回校验：剪贴板是**共享资源**，其他程序（输入法、剪贴板管理器、
    // 并行测试）随时可能覆盖它。只在写入后的微秒级读回才说明「我们写成功了」。
    // 🔴 读回校验**必须判断**，不能只打日志。
    //    剪贴板是共享资源：输入法、其他剪贴板管理器随时可能在我们写完的
    //    几毫秒内覆盖它。不判断就发 Ctrl+V 会把**别人的内容**粘到用户文档里。
    let readback = crate::winexec::read_clipboard_text();
    let matched = readback.as_deref() == Some(text);
    elog!("[clip-show] write ok, readback_match={matched}");
    if !matched {
        elog!("[clip-show] 读回不一致，放弃发 Ctrl+V（避免粘贴错误内容）");
        return false;
    }
    if !send_key {
        return true;
    }
    send_ctrl_v()
}

/// 发送 Ctrl+V。
///
/// 直接用 `SendInput` 而不是复用 `winexec::send_keys`：
/// 后者是 `WinExecutor` 的私有方法且需要 `KF_ALLOW_INPUT` 环境变量，
/// 而选择器进程没有那套权限上下文；这里只需要固定发四个事件。
fn send_ctrl_v() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
        VIRTUAL_KEY, VK_CONTROL, VK_V,
    };

    /// 构造一个键盘输入事件。
    ///
    /// # 为什么同时给 wVk 和 wScan
    ///
    /// 只给 `wVk` 时，接收方要走「虚拟键 → 物理键」的布局映射。
    /// 非 QWERTY 布局（如 Dvorak、法语 AZERTY）下 `VK_V` 会落到别的物理键上，
    /// 粘贴就变成「打了别的字符」。补上 `wScan`（PS/2 set 1 扫描码）后，
    /// 目标程序优先用扫描码，布局无关。
    fn key(vk: VIRTUAL_KEY, scan: u16, up: bool) -> INPUT {
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: scan,
                    dwFlags: if up {
                        KEYEVENTF_KEYUP
                    } else {
                        KEYBD_EVENT_FLAGS(0)
                    },
                    time: 0,
                    // 标记成「我们自己发的」：钩子凭这个放行，见 SELF_MAGIC。
                    dwExtraInfo: SELF_MAGIC,
                },
            },
        }
    }

    // 扫描码（PS/2 set 1）：Ctrl = 0x1D，V = 0x2F
    let inputs = [
        key(VK_CONTROL, 0x1D, false),
        key(VK_V, 0x2F, false),
        key(VK_V, 0x2F, true),
        key(VK_CONTROL, 0x1D, true),
    ];
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    sent == inputs.len() as u32
}

/// 调试日志：**只在环境变量开启时**写文件。
///
/// # 🔴 曾经的问题（2026-12-06 排查发现）
///
/// 原实现硬编码 `D:\PortableApps\_Temp\clip-debug.log`，且**没有开关**：
///
/// 1. 本机每次用剪贴板都在写文件（实测累积 1175 B），release 版也照写；
/// 2. 换台机器后父目录不存在 ⇒ `OpenOptions` 返回 Err ⇒ 静默跳过，
///    排查问题时「日志看起来没输出」，实际是路径写不进去。
///
/// # 现在的写法
///
/// 与 `previewwin::window::pv_dbg` 保持一致（同项目内两种实现分叉过，
/// 新写的对了、旧的没回头改，这里是补齐）：
///
/// - 路径用 `std::env::temp_dir()`，不假设任何盘符；
/// - 用 `KF_CLIP_DEBUG` 环境变量开关，未设置时**立即返回**，零开销。
///
/// 用法：`set KF_CLIP_DEBUG=1` 后启动引擎。
pub(crate) fn dbg_log(msg: &str) {
    use std::io::Write as _;
    if std::env::var("KF_CLIP_DEBUG").is_err() {
        return;
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(std::env::temp_dir().join("kf-clip-debug.log"))
    {
        let _ = writeln!(f, "{msg}");
    }
}

pub fn run_selector(store: &ClipStore, dry_run: bool, send_key: bool) -> i32 {
    dbg_log("run_selector: enter");
    // 自检模式：只打印将要显示的行，不弹窗。
    // 没有它就只能靠肉眼看屏幕验证「历史 → 显示行」是否正确。
    if dry_run {
        let mut items: Vec<ClipItem> = store.items().to_vec();
        rank::sort(&mut items, rank::SortBy::Updated);
        items.truncate(MAX_ROWS);
        let now = crate::clipwatch::unix_now();
        println!("rows={}", items.len());
        for it in &items {
            let (title, sub) = format::row(it, now);
            println!("  seq={} | {}    {}", it.seq, title, sub);
        }
        return if items.is_empty() { 1 } else { 0 };
    }

    // 钩子必须在 show **之前**安装：否则浮层刚出现时用户按的键可能已经被
    // 下面的窗口吃掉，选择器收不到。
    // 🔴 钩子必须在 show 之前安装：否则用户先按的键会被下面的窗口吃掉。
    let hook = KeyboardHook::install();
    dbg_log(&format!("hook installed={}", hook.is_some()));

    let mut ui = ClipCmd::new();
    // 🔴 用 catch_unwind 兜住 show 里的 panic：release 是 GUI 子系统，
    //    panic 会静默退出，什么都不留下。这里至少把「确实 panic 了」写进日志。
    let n = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| ui.show(store)))
        .unwrap_or_else(|_| {
            dbg_log("PANIC inside ui.show");
            0
        });
    dbg_log(&format!("show returned {n}"));
    if n == 0 {
        elog!("剪贴板历史为空。");
        return 1;
    }

    // 等用户点击。没有点击就超时退出。
    loop {
        match ui.poll_action() {
            Some(Action::Confirm(item)) => {
                let preview: String = item.text.chars().take(30).collect();
                elog!("[clip-show] picked seq={} text={:?}", item.seq, preview);
                dbg_log(&format!("picked seq={} text={:?}", item.seq, preview));
                ui.hide();
                if !paste_with(&item.text, send_key) {
                    elog!("粘贴失败（剪贴板写入或 SendInput 被拒绝）。");
                    return 1;
                }
                return 0;
            }
            Some(Action::Cancel) => {
                ui.hide();
                return 0;
            }
            None => {}
        }
        if !ui.is_visible() {
            return 0;
        }
        std::thread::sleep(Duration::from_millis(16));
    }
}

#[cfg(test)]
mod ringbuf_tests {
    use super::*;

    /// 串行化：这些测试都操作全局环形缓冲。
    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn reset() {
        CHAR_HEAD.store(0, Ordering::Relaxed);
        CHAR_TAIL.store(0, Ordering::Relaxed);
        CHAR_OVERFLOW.store(0, Ordering::Relaxed);
    }

    /// 守护（2026-12-04）：基本 FIFO 顺序。
    #[test]
    fn fifo_order() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        for ch in ['a', 'b', 'c'] {
            push_char_lockfree(ch);
        }
        assert_eq!(poll_char(), Some('a'));
        assert_eq!(poll_char(), Some('b'));
        assert_eq!(poll_char(), Some('c'));
        assert_eq!(poll_char(), None);
    }

    /// 守护（2026-12-04 实测发现）：溢出时丢弃**最旧**的，保留最新的。
    ///
    /// 上一版由钩子推进 tail（两个写者），会导致读位置被覆盖、字符重复或丢失。
    /// 现在 tail 只由主循环推进。
    #[test]
    fn overflow_keeps_newest() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        // 压入 CAP + 10 个字符
        let total = CHAR_QUEUE_CAP + 10;
        for i in 0..total {
            // 用可打印 ASCII 循环，避免 0
            push_char_lockfree(char::from(b'a' + (i % 26) as u8));
        }
        assert_eq!(
            CHAR_OVERFLOW.load(Ordering::Relaxed),
            10,
            "应记录 10 次溢出"
        );

        // 主循环应能拿到恰好 CAP 个字符，且是**最后** CAP 个
        let mut got = Vec::new();
        while let Some(ch) = poll_char() {
            got.push(ch);
        }
        assert_eq!(got.len(), CHAR_QUEUE_CAP, "溢出后应剩 CAP 个");

        // 最后一个应当是第 total-1 个字符
        let expect_last = char::from(b'a' + ((total - 1) % 26) as u8);
        assert_eq!(*got.last().unwrap(), expect_last, "应保留最新的字符");
    }

    /// 守护：空队列返回 None，不会 panic。
    #[test]
    fn empty_returns_none() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        assert_eq!(poll_char(), None);
    }
}
