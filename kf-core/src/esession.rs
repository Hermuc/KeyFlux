//! Everything 搜索会话的状态机（纯逻辑，不碰 Win32）。
//!
//! # 对应 AHK
//!
//! `plugins/examples/everything_search/src/EverythingSession.ahk`（491 行）。
//! 那个文件把「状态机」「命令框交互」「结果列表」「explorer 启动」全塞在一个类里，
//! 任何一条判定都无法单独验证 —— 想测「按空格第二次会不会重复触发」得真的开命令框。
//!
//! 这里按可测性切开：本模块只做**状态与意图**，产出的 [`Intent`] 由引擎侧执行。
//!
//! # 状态机
//!
//! ```text
//! Armed（会话开始，未输入任何字符）
//!   --触发键(空格)--> Active（搜索模式）
//!   --普通字符----> PassThrough（交给引擎原有缩写语义）
//!
//! Active
//!   --字符/退格--> 检索词变化 -> 重查
//!   --↑↓------> 移动高亮
//!   --回车----> 打开选中项并结束
//!   --Esc----> 取消
//! ```
//!
//! # 三条实测硬约束（`EverythingSession.ahk:35-48`）
//!
//! 1. **活动 InputHook 会看到脚本自身 Send 的按键** —— 取选中文字要发 Ctrl+C，
//!    必须加捕获锁，否则注入的 `c` 会进命令框污染检索词。
//! 2. **回车在 OnChar 里以换行字符出现（Ord=10）** —— 必须过滤控制字符，
//!    否则检索词被塞进换行。
//! 3. **方向键用「仅通知不吞键」** —— 长按/连击回车会产生多次 OnKeyDown，
//!    必须靠守卫链（会话状态 + 去抖 + 路径校验）防重复打开。
//!
//! 第 3 条的代价是真实事故：用户报障「连点/按住 Enter 后成批弹出『文档 - 文件资源管理器』
//! 窗口」。`OpenSelected` 的守卫链就是那次修的。

use std::time::{Duration, Instant};

/// 触发键默认值（`plugin.json` 的 `triggerKey` 默认 `" "`）。
pub const DEFAULT_TRIGGER: char = ' ';

/// 检索词同步间隔（AHK `QUERY_SYNC_MS`，轮询命令框 WM_GETTEXT）。
pub const QUERY_SYNC_MS: u64 = 40;

/// 结果条数上限（AHK `MAX_RESULTS`）。
///
/// 🔴 1000 不是随手定的（`main.ahk:44-47`）：2026-10-04 曾不设上限，
/// 英文短词会导出数万条（实测 `"ge"` = 72,870 条 / 9.4 MB），
/// 逐行 FileExist 拖死引擎线程，且 0x406 载荷超 4 MiB 被静默拒绝（不出列表）。
pub const MAX_RESULTS: u32 = 1000;

/// 「打开选中项」的去抖窗口（毫秒）。
///
/// 对应 AHK `EverythingSession.DEBOUNCE_MS`（`EverythingSession.ahk:393` 引用）。
///
/// # 为什么需要
///
/// `{Enter}` 在引擎模板里是 `KeyOpt("{Enter}", "N")` —— 只保留 OnKeyDown 通知、
/// **不吞键**（`templates/keyflux.tmpl:134`）。于是长按/连击会产生多次通知。
/// 旧实现没有守卫，每次都 `explorer.exe ...`；而高亮项路径为空或已失效时
/// `explorer.exe ""` 会打开资源管理器的默认「文档」目录 ⇒
/// 用户看到**成批同标题窗口**弹出来（2026-09-30 真实故障）。
///
/// # 为什么 400 而不是更短
///
/// 按键自动重复的首次延迟通常 250~500ms（系统设置默认 500ms）。
/// 400ms 能挡住绝大多数连击，又不至于让用户正常按两次回车时
/// 第二次被误吞（那会显得「回车偶尔没反应」）。
pub const DEBOUNCE_MS: u64 = 400;

/// 会话状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// 会话已开始，还没输入任何字符。触发键在这个状态才有效。
    Armed,
    /// 搜索模式：触发键已按下，检索词在命令框里累积。
    Active,
    /// 会话已结束。
    Closed,
}

/// 状态机要引擎做的事。
///
/// 本模块只产出意图，不执行 —— 执行需要 Win32，那部分在引擎侧。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Intent {
    /// 吞掉这个键，什么都不做。
    Swallow,
    /// 放行，交给引擎原有语义（缩写模糊匹配 / 字符投递）。
    PassThrough,
    /// 进入搜索模式：激活命令框（0x404）、置前台、显示徽标（0x40A）、清残留列表。
    EnterSearch,
    /// 检索词变了，重查。
    Refresh,
    /// 移动高亮（+1 下 / -1 上）。
    Move(i32),
    /// 打开当前高亮项。
    OpenSelected,
    /// 收起结果列表。
    HideResults,
    /// 用户按 Esc 取消整个会话（关命令框 + 结束搜索模式）。
    ///
    /// # 为什么搜索层必须自己处理 Esc
    ///
    /// 原注释写「Esc 交给引擎（EndKey 会让整个会话结束）」—— 那是 **AHK 的假设**。
    /// AHK 用 InputHook 的 EndKeys 机制，Esc 会让 ih.Wait() 返回；
    /// Rust 引擎**没有 EndKey 机制**（kf-engine / kf-core 里搜不到），
    /// 而生产配置的 CapsLock 模式 31 个子热键里**也没有 Escape**
    /// （实测 config.json：*a..*z / singlePress / *, *. */ *0 *;）。
    ///
    /// 所以「交给引擎」= Esc 变成死键，命令框关不掉。搜索层自己收。
    Cancel,
}

/// Everything 搜索会话。
#[derive(Debug)]
pub struct Session {
    state: State,
    /// 触发键。
    trigger: char,
    /// 本次会话已输入的可打印字符数（用于「触发键必须是第一个字符」）。
    chars_in_session: u32,
    /// 当前检索词（与命令框文本同步）。
    query: String,
    /// 结果条数与当前高亮下标。
    result_count: usize,
    selected: usize,
    /// 捕获锁：取选中文字期间吞掉所有按键。
    capturing: bool,
    /// 上次打开的时间与路径 —— 防重复打开的守卫。
    last_open: Option<(Instant, String)>,
    /// 搜索模式开始时刻（用于诊断）。
    started_at: Option<Instant>,
}

impl Session {
    pub fn new() -> Self {
        Self::with_trigger(DEFAULT_TRIGGER)
    }

    pub fn with_trigger(trigger: char) -> Self {
        Self {
            state: State::Closed,
            trigger,
            chars_in_session: 0,
            query: String::new(),
            result_count: 0,
            selected: 0,
            capturing: false,
            last_open: None,
            started_at: None,
        }
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    pub fn result_count(&self) -> usize {
        self.result_count
    }

    pub fn is_active(&self) -> bool {
        self.state == State::Active
    }

    /// 会话开始（命令框弹出）。对应 `OnSessionBegin`（`EverythingSession.ahk:77`）。
    pub fn begin(&mut self) {
        self.state = State::Armed;
        self.chars_in_session = 0;
        self.query.clear();
        self.result_count = 0;
        self.selected = 0;
        self.capturing = false;
        self.started_at = None;
    }

    /// 会话结束。对应 `OnSessionEnd`（`:95`）。
    pub fn end(&mut self) {
        self.state = State::Closed;
        self.capturing = false;
        self.started_at = None;
    }

    /// 置/清捕获锁。取选中文字期间必须为 true。
    pub fn set_capturing(&mut self, on: bool) {
        self.capturing = on;
    }

    /// 处理一个输入字符。
    ///
    /// 对应 `OnChar`（`:162-212`）。返回值表示「是否消费该字符」—— 与 AHK 一致。
    pub fn on_char(&mut self, c: char) -> (Intent, bool) {
        if self.state == State::Closed {
            return (Intent::PassThrough, false);
        }
        // 捕获锁：取选中文字时的 Ctrl+C 会被钩子看到，一律吞掉。
        if self.capturing {
            return (Intent::Swallow, true);
        }
        // 🔴 控制字符不是检索词的一部分（硬约束 2：回车在 OnChar 里是换行）。
        if (c as u32) < 32 && c != ' ' {
            return (Intent::PassThrough, false);
        }

        if self.state == State::Armed {
            // 触发键必须是**本次会话的第一个字符**。
            if self.chars_in_session > 0 {
                return (Intent::PassThrough, false);
            }
            self.chars_in_session += 1;
            if c != self.trigger {
                return (Intent::PassThrough, false);
            }
            self.state = State::Active;
            self.started_at = Some(Instant::now());
            // 消费触发键本身（空格不投递到命令框）。
            return (Intent::EnterSearch, true);
        }

        // Active：输入由命令框原生持有，检索词经轮询同步；这里只负责消费，
        // 防止引擎做缩写模糊匹配 / 双份回显。
        (Intent::Swallow, true)
    }

    /// 处理一个按键（非字符）。
    ///
    /// 对应 `OnKey`（`:212-274`）。返回 `Some(Intent)` 表示消费，`None` 表示放行。
    pub fn on_key(&mut self, vk: u16) -> Option<Intent> {
        if self.state != State::Active {
            return None;
        }
        if self.capturing {
            return Some(Intent::Swallow);
        }
        match vk {
            // Enter：打开选中项
            0x0D => Some(Intent::OpenSelected),
            // ↑ / ↓：移动高亮
            0x26 => Some(Intent::Move(-1)),
            0x28 => Some(Intent::Move(1)),
            // Esc 由搜索层收（引擎没有 EndKey 机制，见 Intent::Cancel 的注释）。
            0x1B => Some(Intent::Cancel),
            // 退格：交给命令框，检索词经轮询同步
            0x08 => Some(Intent::Swallow),
            _ => None,
        }
    }

    /// 检索词变化（从命令框轮询读到）。
    ///
    /// 只有真正变了才返回 `Refresh` —— 轮询每 40ms 一次，无变化时不该重查。
    pub fn on_query_synced(&mut self, text: &str) -> Option<Intent> {
        if self.state != State::Active {
            return None;
        }
        if text == self.query {
            return None;
        }
        self.query = text.to_string();
        // 检索词变了，高亮回到第一项。
        self.selected = 0;
        Some(Intent::Refresh)
    }

    /// 搜索结果回来了。
    pub fn set_results(&mut self, count: usize) {
        self.result_count = count;
        if self.selected >= count {
            self.selected = count.saturating_sub(1);
        }
    }

    /// 移动高亮。返回移动后的下标。
    pub fn move_selection(&mut self, delta: i32) -> usize {
        if self.result_count == 0 {
            return 0;
        }
        let n = self.result_count as i64;
        let mut s = self.selected as i64 + delta as i64;
        // 循环滚动（AHK 的 `Move` 也是循环的）。
        if s < 0 {
            s = n - 1;
        } else if s >= n {
            s = 0;
        }
        self.selected = s as usize;
        self.selected
    }

    /// 尝试「打开选中项」。返回要打开的路径，或 `None` 表示被守卫挡下。
    ///
    /// # 守卫链（`EverythingSession.ahk:388`）
    ///
    /// 真实事故：用户连点/按住 Enter，成批弹出「文档 - 文件资源管理器」窗口。
    /// 原因是长按 Enter 产生多次 OnKeyDown，每次 `explorer.exe ""`（路径为空时）
    /// 都打开资源管理器的默认文档目录。
    ///
    /// 三道守卫：
    ///   1. 会话必须还在 Active
    ///   2. 同一路径 300ms 内不重复打开（连击去抖）
    ///   3. 路径不能为空
    pub fn try_open(&mut self, path: &str, now: Instant) -> Option<String> {
        if self.state != State::Active {
            return None;
        }
        if path.trim().is_empty() {
            return None;
        }
        // 🔴 ESE-10（2026-11-29 审计）：去抖**不看路径**，只看时间。
        //
        // AHK `EverythingSession.ahk:393`：
        // ```ahk
        // if (A_TickCount - this.lastOpenTick < EverythingSession.DEBOUNCE_MS)
        //   return false
        // ```
        // `DEBOUNCE_MS` = 400。注意它只比时间戳，**不比较路径** ——
        // 因为真实故障是「按住回车」产生的一串通知，那些通知的路径可能
        // 因为高亮被同步移动而不同，按路径比较就漏掉了。
        //
        // 旧实现是「同一路径 300ms」，两个参数都不对：
        //   · 300 vs 400 —— 阈值偏小，连击仍能漏过去
        //   · 按路径比较 —— 高亮在连击间隙变化时去抖完全失效
        // 后果就是 AHK 注释里记录的真实故障：「成批弹出资源管理器窗口」。
        if let Some((t, _)) = &self.last_open {
            if now.duration_since(*t) < Duration::from_millis(DEBOUNCE_MS) {
                return None;
            }
        }
        self.last_open = Some((now, path.to_string()));
        Some(path.to_string())
    }
}

impl Default for Session {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn armed() -> Session {
        let mut s = Session::new();
        s.begin();
        s
    }

    #[test]
    fn trigger_key_enters_search_only_as_first_char() {
        let mut s = armed();
        // 第一个字符是空格 → 进入搜索
        let (i, consumed) = s.on_char(' ');
        assert_eq!(i, Intent::EnterSearch);
        assert!(consumed, "触发键必须被消费（不投递到命令框）");
        assert_eq!(s.state(), State::Active);
    }

    /// 🔴 ESE-10：去抖**不看路径**，只看时间（AHK `:393`）。
    ///
    /// # 为什么这条测试重要
    ///
    /// 旧实现是「同一路径 300ms 内只开一次」。真实故障是「按住回车」，
    /// 那串通知的路径**可能因为高亮被同步移动而不同** —— 按路径比较时
    /// 去抖完全失效，每次都 `explorer.exe ...`，用户看到成批窗口弹出来。
    ///
    /// 所以这里刻意用**不同路径**验证：第二次也必须被挡。
    #[test]
    fn open_debounce_ignores_path_and_only_checks_time() {
        let mut s = armed();
        s.on_char(' '); // 进搜索
        let t0 = Instant::now();
        assert!(s.try_open("C:\\a\\one.txt", t0).is_some(), "首次应放行");
        // 不同路径，但距上次只有 100ms —— 仍要拒绝。
        let t1 = t0 + Duration::from_millis(100);
        assert!(
            s.try_open("C:\\a\\two.txt", t1).is_none(),
            "去抖必须不看路径：连击时高亮可能已变化"
        );
        // 同一路径也一样拒绝。
        assert!(s.try_open("C:\\a\\one.txt", t1).is_none());
    }

    /// 去抖窗口是 400ms（AHK `DEBOUNCE_MS`），不是 300。
    #[test]
    fn open_debounce_window_is_400ms() {
        assert_eq!(
            DEBOUNCE_MS, 400,
            "与 AHK EverythingSession.DEBOUNCE_MS 一致"
        );

        let mut s = armed();
        s.on_char(' ');
        let t0 = Instant::now();
        assert!(s.try_open("p", t0).is_some());
        // 399ms：仍拒绝
        assert!(s.try_open("p", t0 + Duration::from_millis(399)).is_none());
        // 400ms：放行（边界是 >=，不是 >）
        assert!(
            s.try_open("p", t0 + Duration::from_millis(400)).is_some(),
            "到点应放行，否则用户会觉得回车偶尔没反应"
        );
    }

    /// 空路径永远拒绝 —— 这是「成批文档窗口」的直接来源。
    ///
    /// `explorer.exe ""` 会打开默认「文档」目录，所以空路径必须在
    /// 到达 explorer 之前就被挡下（AHK `:401`）。
    #[test]
    fn open_rejects_empty_path() {
        let mut s = armed();
        s.on_char(' ');
        let t0 = Instant::now();
        assert!(s.try_open("", t0).is_none());
        assert!(s.try_open("   ", t0).is_none(), "纯空白同样拒绝");
    }
    #[test]
    fn trigger_key_after_other_char_does_not_enter_search() {
        // 用户先打了字母再按空格：不该进搜索模式。
        let mut s = armed();
        let (i1, _) = s.on_char('a');
        assert_eq!(i1, Intent::PassThrough);
        let (i2, _) = s.on_char(' ');
        assert_eq!(i2, Intent::PassThrough, "空格不是第一个字符，不该触发搜索");
        assert_eq!(s.state(), State::Armed);
    }

    #[test]
    fn control_chars_are_not_part_of_query() {
        // 硬约束 2：回车在 OnChar 里以换行出现，不能进检索词。
        let mut s = armed();
        let (i, consumed) = s.on_char('\n');
        assert_eq!(i, Intent::PassThrough);
        assert!(!consumed, "控制字符不该被消费");
    }

    #[test]
    fn capturing_swallows_everything() {
        // 硬约束 1：取选中文字期间发 Ctrl+C，注入的 'c' 不能进命令框。
        let mut s = armed();
        s.set_capturing(true);
        let (i, consumed) = s.on_char('c');
        assert_eq!(i, Intent::Swallow);
        assert!(consumed);
    }

    #[test]
    fn query_change_triggers_refresh_but_same_query_does_not() {
        let mut s = armed();
        s.on_char(' ');
        assert_eq!(s.on_query_synced("abc"), Some(Intent::Refresh));
        // 轮询每 40ms 一次，没变就不该重查
        assert_eq!(s.on_query_synced("abc"), None);
        assert_eq!(s.on_query_synced("abcd"), Some(Intent::Refresh));
    }

    #[test]
    fn selection_wraps_around() {
        let mut s = armed();
        s.on_char(' ');
        s.set_results(3);
        assert_eq!(s.move_selection(1), 1);
        assert_eq!(s.move_selection(1), 2);
        // 到底了回到 0
        assert_eq!(s.move_selection(1), 0);
        // 从 0 往上回到末尾
        assert_eq!(s.move_selection(-1), 2);
    }

    #[test]
    fn empty_path_is_never_opened() {
        // 真实事故：explorer.exe "" 会打开「文档」目录。
        let mut s = armed();
        s.on_char(' ');
        assert_eq!(s.try_open("", Instant::now()), None);
        assert_eq!(s.try_open("   ", Instant::now()), None);
    }

    #[test]
    fn rapid_repeat_open_is_debounced() {
        // 真实事故：连点 Enter 成批弹出资源管理器窗口。
        let mut s = armed();
        s.on_char(' ');
        let t0 = Instant::now();
        assert!(s.try_open("C:\\a.txt", t0).is_some(), "第一次应该打开");
        assert_eq!(s.try_open("C:\\a.txt", t0), None, "300ms 内重复必须被挡");
        // 过了去抖窗口就允许
        let t1 = t0 + Duration::from_millis(400);
        assert!(s.try_open("C:\\a.txt", t1).is_some());
    }

    #[test]
    fn open_requires_active_session() {
        let mut s = Session::new();
        assert_eq!(s.try_open("C:\\a.txt", Instant::now()), None);
    }

    #[test]
    fn enter_maps_to_open_and_arrows_to_move() {
        let mut s = armed();
        s.on_char(' ');
        assert_eq!(s.on_key(0x0D), Some(Intent::OpenSelected));
        assert_eq!(s.on_key(0x26), Some(Intent::Move(-1)));
        assert_eq!(s.on_key(0x28), Some(Intent::Move(1)));
        // Esc 由搜索层收 —— 引擎没有 EndKey 机制，交给它就是死键。
        assert_eq!(s.on_key(0x1B), Some(Intent::Cancel));
    }

    #[test]
    fn keys_do_nothing_before_search_mode() {
        let mut s = armed();
        assert_eq!(s.on_key(0x0D), None, "未进搜索模式时回车不该被拦");
    }
}
