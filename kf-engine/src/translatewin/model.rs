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
