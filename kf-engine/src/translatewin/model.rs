//! 翻译窗口的数据模型。

use std::cell::Cell;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::translatewin::layout::Hit;

/// 重新翻译回调：输入原文，返回新译文或错误文本。
///
/// 用回调而不是直接依赖 translatehost，窗口层与翻译实现解耦（低耦合）。
pub type Retranslate = Arc<dyn Fn(&str) -> Result<String, String> + Send + Sync>;

/// 目标语言变更回调：新语言 → 是否已成功持久化。
///
/// 用回调是为了让窗口层不依赖「插件设置存在哪」—— 窗口只负责选，
/// 谁来落盘由调用方决定（引擎写 plugin-settings.json）。
pub type LangChange = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// 单个窗口的完整状态。每个窗口一份，不再使用全局单例（多窗口互不干扰）。
pub struct Ui {
    pub original: String,
    pub translated: String,
    pub provider: String,
    pub dark: bool,
    pub pinned: bool,
    pub hot: Hit,
    /// 译文滚动偏移（像素）。
    pub scroll: i32,
    /// 上一次绘制算出的最大可滚动量。
    ///
    /// 只有绘制时才知道文本高度，而滚轮处理需要这个上界来夹紧 scroll；
    /// 缺了它，向下滚过头后 scroll 会停在超出 max 的值上，再向上滚要先
    /// 「还清」超出的部分，表现为滚轮半天不动。
    pub last_max_scroll: Cell<i32>,
    /// 复制成功的截止时间；None 表示没有进行中的反馈。
    pub copied_until: Option<Instant>,
    /// 上一次复制是否成功（失败时提示「复制失败」而不是「已复制」）。
    pub copied_ok: bool,
    /// 是否正在重新翻译。
    pub retranslating: bool,
    /// 重新翻译回调（None 时按钮显示「复制译文」）。
    pub retranslate: Option<Retranslate>,
    /// 后台线程回传结果的槽。
    pub pending: Arc<Mutex<Option<Result<String, String>>>>,
    /// 当前目标语言（显示在语言栏右侧）。
    ///
    /// 🔴 以前这里画的是硬编码字面量「简体中文」—— 用户把设置改成
    ///    English 后窗口仍显示「简体中文」，是明摆着的谎。
    pub target_lang: String,
    /// 语言列表是否展开。
    pub lang_picker_open: bool,
    /// 语言列表当前悬停项。
    pub lang_picker_hover: Option<usize>,
    /// 语言变更回调；`None` 时语言栏退化回只读展示。
    pub on_lang_change: Option<LangChange>,
    /// 本窗口创建时的 DPI。
    ///
    /// # 🔴 为什么存进 Ui 而不是只用全局
    ///
    /// `theme::DPI` 是进程级 AtomicI32。多显示器**不同缩放**时开两个翻译窗，
    /// 第二个窗口 `set_dpi` 会把第一个窗口的全局值也改掉 ⇒ 第一个窗口
    /// 重绘时按别人的 DPI 算布局，整体错位。
    /// 每次绘制/命中前用本窗口自己的值恢复一次，就不会串。
    pub dpi: i32,
    /// 自管理原文输入框的当前文本（不再使用子 EDIT 控件）。
    pub edit_text: String,
    /// 输入光标（`edit_text` 的字节下标，始终落在字符边界）。
    pub edit_caret: usize,
    /// 全选状态（Ctrl+A / 提交后的临时选区）。
    pub edit_select_all: bool,
    /// 供 WM_CHAR / WM_IME_CHAR 拼 UTF-16 代理对用。
    pub pending_high: Option<u16>,
    /// 已消费 Enter 的 KEYDOWN，随后的 WM_CHAR(13) 需要吞掉。
    pub swallow_char: bool,
    /// 输入法组字进行中（隐藏自绘光标，避免闪）。
    pub ime_composing: bool,
    /// 窗口当前是否有键盘焦点（决定是否画输入光标）。
    pub focused: bool,
    /// 请求关闭窗口（由窗口线程的消息循环在回调外执行销毁）。
    pub want_close: bool,
    /// 输入框内容与「已提交的原文」不一致（决定是否画「回车重新翻译」提示）。
    pub src_dirty: bool,
    /// 翻译进行中时用户又提交了一次：排队等当前请求结束后自动重发。
    ///
    /// 🔴 没有它的话，翻译期间再按回车会被 `retranslating` 静默丢弃 ——
    ///    用户改完文本按回车「什么都没发生」，只能再按一次碰运气。
    pub retry_queued: Option<String>,
    /// 本次重译的截止时间：到点还没结果就复位，避免永远停在「翻译中…」。
    pub retry_deadline: Option<Instant>,
    /// 已经把目标语言改成什么（`Some` = 译文已过期）。
    ///
    /// # 🔴 为什么需要它
    ///
    /// 切换目标语言后，窗口里**没有能力自己重新翻译**（翻译需要
    /// URL / 模型 / API Key，那是插件的职责，窗口不知道）。
    /// 如果只是把语言标签改掉、旧译文留着，用户看到的是
    /// 「English + 一段中文」—— 标签和内容对不上，比原来的硬编码更误导。
    ///
    /// 所以切完语言就把窗口标成「译文已过期」，译区改画提示。
    ///
    /// （早先这里是个 `lang_toast` 字段：写了却从来没画，纯死数据。自查发现后删掉。）
    pub lang_changed_to: Option<String>,
}

#[cfg(test)]
impl Ui {
    /// 测试用最小实例（不创建窗口）。
    pub fn for_test() -> Self {
        Ui {
            original: String::new(),
            translated: String::new(),
            provider: String::new(),
            dark: false,
            pinned: false,
            hot: Hit::None,
            scroll: 0,
            last_max_scroll: std::cell::Cell::new(0),
            copied_until: None,
            copied_ok: true,
            retranslating: false,
            retranslate: None,
            pending: Arc::new(Mutex::new(None)),
            target_lang: "简体中文".to_string(),
            lang_picker_open: false,
            lang_picker_hover: None,
            on_lang_change: None,
            dpi: 96,
            edit_text: String::new(),
            edit_caret: 0,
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
        }
    }
}

impl Ui {
    /// 这个窗口能不能重新翻译（有同步回调即可）。
    /// 主按钮文案与回车提交都看这个。
    pub fn can_retry(&self) -> bool {
        self.retranslate.is_some()
    }

    // ── 自管理输入框的编辑操作（取代原 EDIT 子控件）──────────────────

    fn clamp_caret(&mut self) {
        let len = self.edit_text.len();
        let mut caret = self.edit_caret.min(len);
        while caret > 0 && !self.edit_text.is_char_boundary(caret) {
            caret -= 1;
        }
        self.edit_caret = caret;
    }

    /// 同步「已提交原文」→「输入框文本」，光标放到末尾。
    pub fn edit_reset_text(&mut self, text: &str) {
        self.edit_text.clear();
        self.edit_text.push_str(text);
        self.edit_caret = self.edit_text.len();
        self.edit_select_all = false;
        self.pending_high = None;
    }

    /// 在光标处插入文本（替换全选内容）。
    pub fn edit_insert(&mut self, s: &str) {
        if self.edit_select_all {
            self.edit_text.clear();
            self.edit_caret = 0;
            self.edit_select_all = false;
        }
        self.clamp_caret();
        let caret = self.edit_caret;
        self.edit_text.insert_str(caret, s);
        self.edit_caret = caret + s.len();
    }

    /// 退格：全选时清空，否则删光标前一个字符。返回是否修改。
    pub fn edit_backspace(&mut self) -> bool {
        if self.edit_select_all {
            let changed = !self.edit_text.is_empty();
            self.edit_text.clear();
            self.edit_caret = 0;
            self.edit_select_all = false;
            return changed;
        }
        self.clamp_caret();
        if self.edit_caret == 0 {
            return false;
        }
        let end = self.edit_caret;
        let start = self.edit_text[..end]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0);
        self.edit_text.replace_range(start..end, "");
        self.edit_caret = start;
        true
    }

    /// Delete：删光标后一个字符。返回是否修改。
    pub fn edit_delete(&mut self) -> bool {
        if self.edit_select_all {
            let changed = !self.edit_text.is_empty();
            self.edit_text.clear();
            self.edit_caret = 0;
            self.edit_select_all = false;
            return changed;
        }
        self.clamp_caret();
        if self.edit_caret >= self.edit_text.len() {
            return false;
        }
        let start = self.edit_caret;
        let end = start
            + self.edit_text[start..]
                .chars()
                .next()
                .map_or(0, char::len_utf8);
        self.edit_text.replace_range(start..end, "");
        true
    }

    pub fn edit_move_left(&mut self) {
        self.edit_select_all = false;
        self.clamp_caret();
        self.edit_caret = self.edit_text[..self.edit_caret]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0);
    }

    pub fn edit_move_right(&mut self) {
        self.edit_select_all = false;
        self.clamp_caret();
        if self.edit_caret < self.edit_text.len() {
            let step = self.edit_text[self.edit_caret..]
                .chars()
                .next()
                .map_or(0, char::len_utf8);
            self.edit_caret += step;
        }
    }

    pub fn edit_move_home(&mut self) {
        self.edit_select_all = false;
        self.clamp_caret();
        let before = &self.edit_text[..self.edit_caret];
        self.edit_caret = before.rfind('\n').map(|i| i + 1).unwrap_or(0);
    }

    pub fn edit_move_end(&mut self) {
        self.edit_select_all = false;
        self.clamp_caret();
        let after = &self.edit_text[self.edit_caret..];
        self.edit_caret = match after.find('\n') {
            Some(i) => self.edit_caret + i,
            None => self.edit_text.len(),
        };
    }

    pub fn edit_select_all(&mut self) {
        self.edit_select_all = true;
    }

    /// 按 UTF-16 码元追加字符（WM_CHAR / WM_IME_CHAR）。返回是否改动了文本。
    pub fn edit_push_utf16(&mut self, unit: u16) -> bool {
        if let Some(hi) = self.pending_high.take() {
            if (0xDC00..=0xDFFF).contains(&unit) {
                let cp = 0x1_0000 + (((hi as u32) - 0xD800) << 10) + ((unit as u32) - 0xDC00);
                if let Some(ch) = char::from_u32(cp) {
                    let mut buf = [0u8; 4];
                    self.edit_insert(ch.encode_utf8(&mut buf));
                    return true;
                }
            }
        }
        if (0xD800..=0xDBFF).contains(&unit) {
            self.pending_high = Some(unit);
            return false;
        }
        if let Some(ch) = char::from_u32(unit as u32) {
            let mut buf = [0u8; 4];
            self.edit_insert(ch.encode_utf8(&mut buf));
            true
        } else {
            false
        }
    }

    /// 提交时取当前输入框文本（规范化后写回）。
    pub fn edit_commit(&mut self) -> Option<String> {
        let raw = self.edit_text.clone();
        let text = normalize_submit(&raw)?;
        self.original = text.clone();
        self.src_dirty = false;
        if text != raw {
            self.edit_reset_text(&text);
        } else {
            self.edit_select_all = false;
        }
        Some(text)
    }
}

// ── 提交 ────────────────────────────────────────────────────────────────

/// 规范化用户提交的原文：`None` = 空文本，不发起翻译。
///
/// # 为什么 trim
///
/// 用户在编辑框里很容易留下首尾空白/空行（尤其从原文末尾接着打字）。
/// 那些字符对翻译没有意义，却会让「提交后的原文」和编辑框内容对不上，
/// 提示永远显示「原文已修改」。trim 之后写回编辑框，两边保持一致。
///
/// **内部换行保留** —— 用户可能故意分段（Shift+回车）。
pub fn normalize_submit(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

// ── 删换行 ──────────────────────────────────────────────────────────────

/// 是否 CJK 字符（含中文、日文假名、韩文、全角标点）。
///
/// 用途只有一个：判断换行合并时**该不该补空格**。
/// 英文 `a\nb` 合并成 `a b` 才对；中文 `这是\n一句话` 合并成
/// `这是 一句话` 就是明显的多余空格。
fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x3000..=0x303F     // 中文标点
        | 0x3040..=0x30FF   // 日文假名
        | 0x3400..=0x4DBF   // 扩展 A
        | 0x4E00..=0x9FFF   // 基本汉字
        | 0xAC00..=0xD7AF   // 韩文音节
        | 0xF900..=0xFAFF   // 兼容汉字
        | 0xFF00..=0xFFEF   // 全角
    )
}

/// 把硬换行合并成一段：**删换行**。
///
/// 从 PDF / 终端 / 聊天记录复制来的文本常被硬换行切碎，一段话十几行，
/// 直接拿去翻译会让模型在断句上出错。Pot 的 `translate.delete_newline`
/// 就是干这个的。
///
/// 规则：
/// 1. `\r\n` / `\r` / `\n` 一律视为空白；
/// 2. 连续空白压成一个空格；
/// 3. **两侧都是 CJK 时不补空格**（中文换行合并后不该多出空格）；
/// 4. 首尾空白丢弃。
///
/// 幂等：对已经是单行的文本调用不会改变它。
pub fn merge_newlines(s: &str) -> String {
    let flat: String = s.replace("\r\n", " ").replace(['\r', '\n'], " ");
    let cs: Vec<char> = flat.chars().collect();
    let mut out = String::with_capacity(flat.len());
    let mut i = 0;
    while i < cs.len() {
        if cs[i] == ' ' {
            let mut j = i;
            while j < cs.len() && cs[j] == ' ' {
                j += 1;
            }
            let prev = out.chars().last();
            let next = cs.get(j).copied();
            let keep = match (prev, next) {
                (Some(p), Some(n)) => !(is_cjk(p) && is_cjk(n)),
                // 开头或结尾的空白丢弃
                _ => false,
            };
            if keep {
                out.push(' ');
            }
            i = j;
        } else {
            out.push(cs[i]);
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod submit_tests {
    use super::{normalize_submit, Ui};

    #[test]
    fn trims_edges_but_keeps_inner_newlines() {
        assert_eq!(normalize_submit("  hello  ").as_deref(), Some("hello"));
        assert_eq!(normalize_submit("a\nb").as_deref(), Some("a\nb"));
        assert_eq!(normalize_submit("\n\n  x  \n").as_deref(), Some("x"));
    }

    #[test]
    fn blank_is_rejected() {
        assert_eq!(normalize_submit(""), None);
        assert_eq!(normalize_submit("   "), None);
        assert_eq!(normalize_submit("\n\t \n"), None);
    }

    #[test]
    fn unicode_survives() {
        assert_eq!(normalize_submit("  你好 😀  ").as_deref(), Some("你好 😀"));
    }

    /// 自管理输入框的基本编辑语义（退格 / 删除 / 插入 / 提交规范化）。
    #[test]
    fn self_managed_edit_basics() {
        let mut ui = Ui::for_test();
        ui.edit_reset_text("你好");
        assert!(!ui.edit_backspace() || ui.edit_text == "你");
        assert!(ui.edit_backspace());
        assert_eq!(ui.edit_text, "");
        assert!(!ui.edit_backspace(), "空文本退格不产生改动");
        ui.edit_insert("ab");
        ui.edit_move_left();
        ui.edit_insert("中");
        assert_eq!(ui.edit_text, "a中b");
        ui.edit_move_home();
        assert!(ui.edit_delete());
        assert_eq!(ui.edit_text, "中b");
        ui.edit_select_all();
        ui.edit_insert("x");
        assert_eq!(ui.edit_text, "x");
        ui.edit_reset_text("  hello  ");
        assert_eq!(ui.edit_commit().as_deref(), Some("hello"));
        assert_eq!(ui.edit_text, "hello");
        assert_eq!(ui.edit_caret, ui.edit_text.len());
    }

    /// 代理对经两个 UTF-16 码元拼接为一个字符。
    #[test]
    fn utf16_surrogate_pair_survives() {
        let mut ui = Ui::for_test();
        assert!(!ui.edit_push_utf16(0xD83D));
        assert!(ui.edit_push_utf16(0xDE00));
        assert_eq!(ui.edit_text, "😀");
    }

    /// 主按钮与回车提交都看 `can_retry`。
    #[test]
    fn can_retry_requires_callback() {
        let mut ui = Ui::for_test();
        assert!(!ui.can_retry(), "没有回调 = 不能重译");
        ui.retranslate = Some(std::sync::Arc::new(|s: &str| Ok(s.to_string())));
        assert!(ui.can_retry(), "有同步回调 = 能重译");
    }
}

#[cfg(test)]
mod merge_newlines_tests {
    use super::merge_newlines;

    #[test]
    fn english_gets_space() {
        assert_eq!(merge_newlines("hello\nworld"), "hello world");
    }

    #[test]
    fn chinese_gets_no_space() {
        assert_eq!(merge_newlines("这是\n一句话"), "这是一句话");
    }

    #[test]
    fn multiple_blank_lines_collapse() {
        assert_eq!(merge_newlines("a\n\n\n\nb"), "a b");
        assert_eq!(merge_newlines("这是\n\n\n一句话"), "这是一句话");
    }

    #[test]
    fn crlf_and_cr_handled() {
        assert_eq!(merge_newlines("a\r\nb"), "a b");
        assert_eq!(merge_newlines("a\rb"), "a b");
    }

    #[test]
    fn trims_edges() {
        assert_eq!(merge_newlines("  a  "), "a");
        assert_eq!(merge_newlines("\nabc\n"), "abc");
    }

    #[test]
    fn idempotent_on_single_line() {
        assert_eq!(merge_newlines("已经是单行了"), "已经是单行了");
        assert_eq!(merge_newlines("already one line"), "already one line");
    }

    #[test]
    fn mixed_cjk_latin_single_space() {
        assert_eq!(merge_newlines("中文\nEnglish"), "中文 English");
    }

    #[test]
    fn empty_stays_empty() {
        assert_eq!(merge_newlines(""), "");
        assert_eq!(merge_newlines("\n\n"), "");
    }
}
