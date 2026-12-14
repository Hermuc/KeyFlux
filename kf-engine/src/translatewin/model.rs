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
/// 谁来落盘由调用方决定（Lua 插件路径 = 引擎写 plugin-settings.json）。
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
    /// 原文编辑框（EDIT 子控件）句柄；0 = 尚未创建。
    pub edit_hwnd: isize,
    /// EDIT 的原始窗口过程（子类化前），转发用。
    pub edit_orig_proc: isize,
    /// EDIT 字体；随窗口销毁释放（WM_DESTROY）。
    pub edit_font: isize,
    /// EDIT 背景画刷；主题切换时重建，旧的在重建时释放。
    pub edit_brush: isize,
    /// 窗口编号（注册进 `bridge`，供 `kf.ui.translate_update` 回填译文）。
    pub win_id: u64,
    /// 重译走「主循环桥」（插件路径）：提交后不阻塞，结果由 Lua 侧回填。
    ///
    /// 🔴 为什么不能复用 `retranslate`：它是**同步**回调（后台线程调用后
    ///    立刻拿结果），而 Lua 回调只能在主线程跑、且插件的 HTTP 是异步的。
    pub bridge_retry: bool,
    /// 编辑框内容与「已提交的原文」不一致（决定是否画「回车重新翻译」提示）。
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
            edit_hwnd: 0,
            edit_orig_proc: 0,
            edit_font: 0,
            edit_brush: 0,
            win_id: 0,
            bridge_retry: false,
            src_dirty: false,
            retry_queued: None,
            retry_deadline: None,
            lang_changed_to: None,
        }
    }
}

impl Ui {
    /// 这个窗口能不能重新翻译。
    ///
    /// 两条路：原生路径给同步回调（`retranslate`），插件路径走主循环桥（`bridge_retry`）。
    /// 主按钮文案与回车提交都看这个，而不是只看 `retranslate`。
    pub fn can_retry(&self) -> bool {
        self.retranslate.is_some() || self.bridge_retry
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

    /// 主按钮与回车提交都看 `can_retry`，两条路都要算数。
    #[test]
    fn can_retry_covers_both_paths() {
        let mut ui = Ui::for_test();
        assert!(!ui.can_retry(), "两条路都没接 = 不能重译");
        ui.bridge_retry = true;
        assert!(ui.can_retry(), "插件桥接路径也算能重译");
        ui.bridge_retry = false;
        ui.retranslate = Some(std::sync::Arc::new(|s: &str| Ok(s.to_string())));
        assert!(ui.can_retry(), "原生同步回调路径");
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
