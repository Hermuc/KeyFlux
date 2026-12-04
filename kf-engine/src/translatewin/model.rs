//! 翻译窗口的数据模型。

use std::cell::Cell;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::translatewin::layout::Hit;

/// 重新翻译回调：输入原文，返回新译文或错误文本。
///
/// 用回调而不是直接依赖 translatehost，窗口层与翻译实现解耦（低耦合）。
pub type Retranslate = Arc<dyn Fn(&str) -> Result<String, String> + Send + Sync>;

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
}
