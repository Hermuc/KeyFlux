//! 结果列表面板 (命令框本体的向下延伸; 纯逻辑, 零 Win32, 可脱离窗口 cargo test)。
//!
//! 为什么在命令框里而不是另一个窗口 (2026-10-04 用户需求):
//!   历史形态由插件 (AHK) 自建一个 `Gui + ListView` 浮层挂在命令框下方, 再用
//!   `SetWindowRgn` 的「耳朵」裁切去拼轮廓假装连体 —— 视觉上仍是**两个独立组件**
//!   (接缝、圆角、阴影各自为政)。用户要求「列表必须是命令框自身的向下延伸」,
//!   参照 Flow Launcher / uTools 的单窗长高形态。
//!   故: 命令框窗口在结果出现时**自身向下长高**, 同一个圆角白框内
//!   [查询区 | 分隔线 | 结果行] 一体绘制; 列表状态 (项集/高亮/滚动) 由本模块持有,
//!   插件只经消息把数据推进来 (协议见 `config::APP_RESULTS_DATA` 等)。
//!
//! 职责边界: 本模块只做**数据与窗口**的推导 (哪些行可见 / 滚动到哪 / 载荷编解码),
//!   像素尺寸由 `geometry` 推、绘制由 `win::backend_gdi` 做。

/// 结果行展示数据 (2026-10-04 二版: Flow Launcher 双行版式)。
///
/// * `title`    = 文件名 (含后缀) —— 上行, 主文字色 (黑);
/// * `subtitle` = 完整路径 —— 下行, 灰 (小一号); 同时是**图标提取键**
///   (命令框按路径经 `SHGetFileInfoW` 取系统文件图标, 与 Flow Launcher 的
///   「UI 层自提图标」同架构; 空 = 无图标无路径, 单行居中, 供提示行)。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub title: String,
    pub subtitle: String,
}

impl Item {
    pub fn new(title: impl Into<String>, subtitle: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            subtitle: subtitle.into(),
        }
    }

    /// 单行提示 (无路径无图标, 行内垂直居中)。
    pub fn hint(text: impl Into<String>) -> Self {
        Self::new(text, "")
    }
}

/// 0x406 载荷魔数: 字节序 = `K` `F` `R` `3` (小端 u32 → 0x3352_464B)。
///
/// 三版 = 二版 + 头里的 `style` (行版式)。魔数即版本号:
/// 旧框收到 KFR3 一律拒收 (静默忽略), 新框收到 KFR3/KFR2 都收。
pub const PAYLOAD_MAGIC: u32 = 0x3352_464B;

/// 二版魔数 `KFR2` —— **仍然接收**。
///
/// 为什么保留: `everything_search` 插件仍按二版发 (双行 + 路径图标键), 且它是随包
/// 分发的独立文件, 不该为命令框的一次内部演进同步改。旧版=无 style 字段 ⇒ 按
/// [`RowStyle::Stacked`] 解释即可, 语义完全等价于加字段之前。
pub const PAYLOAD_MAGIC_V2: u32 = 0x3252_464B;

/// 载荷头字节数 = 魔数(4) + selected(4) + count(4) + style(4)。
pub const HEADER_BYTES: usize = 16;

/// 二版载荷头字节数 (无 style 字段; 解码兼容用)。
pub const HEADER_BYTES_V2: usize = 12;

/// 结果行的版式。同一次 0x406 内所有行共用一种 —— 版式是**这一批结果**的属性,
/// 不是单行属性 (混排会让行高/基线各自为政, 视觉上必然散)。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum RowStyle {
    /// 双行 + 左侧图标 (Flow Launcher 版式): 标题在上、副标题在下。
    /// 副标题同时是**图标提取键** (路径) —— 文件搜索结果用这一档。
    #[default]
    Stacked,
    /// 单行: 标题靠左、副标题(=备注)靠右并右对齐、无图标。
    /// 缩写候选用这一档: 候选词只有 2~3 字符, 双行会把行高浪费在空白上;
    /// 且备注不是路径, 交给 `SHGetFileInfoW` 只会白留一块图标位。
    Inline,
}

impl RowStyle {
    pub fn as_u32(self) -> u32 {
        match self {
            RowStyle::Stacked => 0,
            RowStyle::Inline => 1,
        }
    }

    /// 未知值返回 `None` —— 由调用方整体拒收该消息 (协议带版本, 不猜)。
    pub fn from_u32(value: u32) -> Option<Self> {
        match value {
            0 => Some(RowStyle::Stacked),
            1 => Some(RowStyle::Inline),
            _ => None,
        }
    }
}

/// selected 字段的「无高亮」哨兵 (提示行: 有内容但不可选)。
pub const NO_SELECTION: i32 = -1;

/// 载荷字节数上限 (防御: 恶意/错误发送方不得让命令框按 cbData 申请巨量内存)。
pub const MAX_PAYLOAD_BYTES: usize = 4 * 1024 * 1024;

/// 结果列表状态 (会话级; 与文本缓冲同生命周期, R22 的扩展)。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResultsState {
    items: Vec<Item>,
    /// 0 基高亮下标; `NO_SELECTION` = 无高亮 (提示行)
    selected: i32,
    /// 可视窗口起始行 (0 基); 由 `select`/`set_visible_rows` 自动收敛
    scroll: usize,
    /// 可视行数上限 (创建期按屏幕高度定案, 见 `geometry::max_list_rows`)
    visible_max: usize,
    /// 这一批结果的行版式 (见 [`RowStyle`])
    style: RowStyle,
}

impl Default for ResultsState {
    fn default() -> Self {
        Self::new(0)
    }
}

impl ResultsState {
    pub fn new(visible_max: usize) -> Self {
        Self {
            items: Vec::new(),
            selected: NO_SELECTION,
            scroll: 0,
            visible_max,
            style: RowStyle::default(),
        }
    }

    /// 当前批次的版式 (渲染层据此选行内布局)。
    pub fn style(&self) -> RowStyle {
        self.style
    }

    /// 可视行数上限 (创建期定案)。
    pub fn visible_max(&self) -> usize {
        self.visible_max
    }

    /// 重设可视行数上限 (on_create 拿到屏幕尺寸后调用一次); 会重新收敛滚动。
    pub fn set_visible_max(&mut self, n: usize) {
        self.visible_max = n.max(1);
        self.clamp_scroll();
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    pub fn item(&self, index: usize) -> Option<&Item> {
        self.items.get(index)
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// 0 基高亮下标; `NO_SELECTION` = 无。
    pub fn selected(&self) -> i32 {
        self.selected
    }

    pub fn scroll(&self) -> usize {
        self.scroll
    }

    /// 实际可见行数 = min(项数, 上限)。
    pub fn visible_rows(&self) -> usize {
        self.items.len().min(self.visible_max)
    }

    /// 可视行的 `[start, end)` 半开区间 (行号即 items 下标)。
    pub fn window(&self) -> (usize, usize) {
        let end = (self.scroll + self.visible_rows()).min(self.items.len());
        (self.scroll, end)
    }

    /// 整表替换 (0x406)。高亮越界时收敛; `-1` 保留为「无高亮」。
    ///
    /// 版式固定为 [`RowStyle::Stacked`] (双行) —— 仅测试与「未带 style」的旧协议路径用;
    /// 生产入口是 [`ResultsState::set_with`]。
    pub fn set(&mut self, items: Vec<Item>, selected: i32) {
        self.set_with(items, selected, RowStyle::Stacked);
    }

    /// 整表替换 + 指定版式 (0x406 KFR3)。`style` 与项集同批生效, 不单独存储 ——
    /// 避免「版式是上一批的、项是这一批的」这种半新半旧状态。
    pub fn set_with(&mut self, items: Vec<Item>, selected: i32, style: RowStyle) {
        self.items = items;
        self.style = style;
        self.scroll = 0;
        self.selected = NO_SELECTION; // select() 会按新项集收敛
        self.select(selected);
    }

    /// 移动高亮 (0x407)。@returns 是否发生了变化 (未变化时调用方无需重绘)。
    pub fn select(&mut self, selected: i32) -> bool {
        let n = self.items.len() as i32;
        let clamped = if n == 0 {
            NO_SELECTION
        } else {
            selected.clamp(NO_SELECTION, n - 1)
        };
        let changed = clamped != self.selected;
        self.selected = clamped;
        let scrolled = self.clamp_scroll();
        changed || scrolled
    }

    /// 收起 (0x408 / 0x401 / 隐藏): 清空项集与状态。@returns 是否原本非空。
    pub fn clear(&mut self) -> bool {
        let had = !self.items.is_empty() || self.scroll != 0;
        self.items.clear();
        self.selected = NO_SELECTION;
        self.scroll = 0;
        had
    }

    /// 按滚轮滚动列表，并把高亮**钉在鼠标所在的那一行**（2026-12-06 新增）。
    ///
    /// # 为什么需要专门的方法
    ///
    /// `select()` 只保证「高亮行在可视窗口内」，高亮在窗口内时**不滚动**。
    /// 而滚轮要的是「内容动、高亮跟着内容走」：
    ///
    /// ```text
    /// 滚动前  scroll=0  可视 [0,5)  鼠标在第 3 行
    /// 滚一格  scroll=3  可视 [3,8)  鼠标下变成第 6 行
    /// ```
    ///
    /// 若只调 `select(3)`，3 已在窗口内 → 不滚动 → 滚轮毫无反应。
    ///
    /// # 参数
    ///
    /// - `delta`：正数向下滚，负数向上滚（单位：行）。
    /// - `anchor_row`：鼠标当前指向的**绝对行号**（滚动前算出的）；
    ///   滚动后高亮 = 该行 + delta，即「鼠标下仍然是同一屏位置的那一项」。
    ///
    /// @returns 是否发生了变化（滚动或高亮任一变化）。
    pub fn wheel_scroll(&mut self, delta: i32, anchor_row: Option<usize>) -> bool {
        let n = self.items.len();
        if n == 0 {
            return false;
        }
        let vis = self.visible_rows();
        if vis == 0 {
            return false;
        }

        let before_scroll = self.scroll;
        let before_sel = self.selected;

        // 1) 滚动窗口
        let max_scroll = n.saturating_sub(vis) as i32;
        let new_scroll = (self.scroll as i32 + delta).clamp(0, max_scroll);
        self.scroll = new_scroll as usize;

        // 2) 高亮跟随内容：鼠标下的那一项滚走了，它原来的屏幕位置现在
        //    显示的是另一项 —— 高亮应当跟到那一项上，保持「鼠标下永远高亮」。
        //    在顶部/底部滚动被 clamp 时，实际位移为 0，高亮不得再动。
        let effective = new_scroll - before_scroll as i32;
        if effective != 0 {
            if let Some(anchor) = anchor_row {
                let target = (anchor as i32 + effective).clamp(0, n as i32 - 1);
                self.selected = target;
            } else if self.selected >= 0 {
                // 鼠标不在列表上 → 高亮跟着内容一起滚，但不越界。
                let t = (self.selected + effective).clamp(0, n as i32 - 1);
                self.selected = t;
            }
        }

        // 3) 收敛：确保高亮落在可视窗口内（正常情况下已经满足）。
        self.clamp_scroll();

        before_scroll != self.scroll || before_sel != self.selected
    }

    /// 滚动收敛: 高亮行必需落在可视窗口内; 无高亮时保持在有效范围。
    /// @returns 是否移动了滚动窗口。
    fn clamp_scroll(&mut self) -> bool {
        let before = self.scroll;
        let vis = self.visible_rows();
        if vis == 0 || self.items.len() <= vis {
            self.scroll = 0;
            return before != self.scroll;
        }
        if self.selected >= 0 {
            let s = self.selected as usize;
            if s < self.scroll {
                self.scroll = s;
            } else if s >= self.scroll + vis {
                self.scroll = s + 1 - vis;
            }
        }
        let max_scroll = self.items.len() - vis;
        if self.scroll > max_scroll {
            self.scroll = max_scroll;
        }
        before != self.scroll
    }
}

/// 0x406 载荷编码 (现行引擎侧编码见 `kf-core/src/resultpayload.rs`；旧 AHK 的
/// `ResultList.BuildPayload` 曾是本函数的镜像，已随 AHK 退役。两端**逐字节**必须一致
/// —— 单测锁定格式)。
///
/// 布局 (全小端):
/// ```text
///   [0..4)   魔数 'KFR3'
///   [4..8)   selected  i32  (-1 = 无高亮; 0 基)
///   [8..12)  count     u32
///   [12..16) style     u32  (0 = 双行+图标 / 1 = 单行+右注)
///   重复 count 次: [title_len u32][title UTF-8][sub_len u32][sub UTF-8]
/// ```
pub fn encode_payload(items: &[Item], selected: i32, style: RowStyle) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_BYTES + 48 * items.len());
    out.extend_from_slice(&PAYLOAD_MAGIC.to_le_bytes());
    out.extend_from_slice(&selected.to_le_bytes());
    out.extend_from_slice(&(items.len() as u32).to_le_bytes());
    out.extend_from_slice(&style.as_u32().to_le_bytes());
    for it in items {
        let t = it.title.as_bytes();
        let s = it.subtitle.as_bytes();
        out.extend_from_slice(&(t.len() as u32).to_le_bytes());
        out.extend_from_slice(t);
        out.extend_from_slice(&(s.len() as u32).to_le_bytes());
        out.extend_from_slice(s);
    }
    out
}

/// 0x406 载荷解码 (KFR3 + KFR2)。任何结构问题 (魔数不符 / 截断 / 超限 / 未知版式)
/// 一律 `None` —— 调用方忽略该消息, 绝不让对端数据把命令框带崩。
pub fn decode_payload(bytes: &[u8]) -> Option<(Vec<Item>, i32, RowStyle)> {
    if bytes.len() < HEADER_BYTES_V2 || bytes.len() > MAX_PAYLOAD_BYTES {
        return None;
    }
    let magic = u32::from_le_bytes(bytes[0..4].try_into().ok()?);
    // 二版没有 style 字段 ⇒ 按双行解释 (与加字段前完全等价)。
    let (style, header) = match magic {
        PAYLOAD_MAGIC => {
            if bytes.len() < HEADER_BYTES {
                return None;
            }
            let raw = u32::from_le_bytes(bytes[12..16].try_into().ok()?);
            (RowStyle::from_u32(raw)?, HEADER_BYTES)
        }
        PAYLOAD_MAGIC_V2 => (RowStyle::Stacked, HEADER_BYTES_V2),
        _ => return None,
    };
    let selected = i32::from_le_bytes(bytes[4..8].try_into().ok()?);
    let count = u32::from_le_bytes(bytes[8..12].try_into().ok()?) as usize;
    let mut off = header;
    let mut items: Vec<Item> = Vec::with_capacity(count.min(1024));
    for _ in 0..count {
        // title
        if off + 4 > bytes.len() {
            return None;
        }
        let tlen = u32::from_le_bytes(bytes[off..off + 4].try_into().ok()?) as usize;
        off += 4;
        if off + tlen > bytes.len() {
            return None;
        }
        let title = String::from_utf8_lossy(&bytes[off..off + tlen]).into_owned();
        off += tlen;
        // subtitle
        if off + 4 > bytes.len() {
            return None;
        }
        let slen = u32::from_le_bytes(bytes[off..off + 4].try_into().ok()?) as usize;
        off += 4;
        if off + slen > bytes.len() {
            return None;
        }
        let subtitle = String::from_utf8_lossy(&bytes[off..off + slen]).into_owned();
        off += slen;
        items.push(Item { title, subtitle });
    }
    Some((items, selected, style))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(n: usize) -> Vec<Item> {
        (0..n)
            .map(|i| Item::new(format!("file{i}.txt"), format!("C:\\dir\\file{i}.txt")))
            .collect()
    }

    /// 载荷往返: 项集/高亮/版式逐字节一致 (与引擎侧格式锁定)。
    #[test]
    fn payload_round_trip() {
        let src = vec![
            Item::new("a", "C:\\a.txt"),
            Item::new("路径.txt", "C:\\中文\\路径.txt"),
            Item::hint(""),
        ];
        let bytes = encode_payload(&src, 1, RowStyle::Inline);
        assert_eq!(&bytes[0..4], b"KFR3");
        // 空提示项贡献 = 两个长度头 (title "" + subtitle ""), 无内容字节
        const HINT_ITEM_BYTES: usize = 8;
        assert_eq!(
            bytes.len(),
            HEADER_BYTES
                + (4 + 1 + 4 + "C:\\a.txt".len())
                + (4 + "路径.txt".len() + 4 + "C:\\中文\\路径.txt".len())
                + HINT_ITEM_BYTES
        );
        let (items, sel, style) = decode_payload(&bytes).expect("decode");
        assert_eq!(items, src);
        assert_eq!(sel, 1);
        assert_eq!(style, RowStyle::Inline);
    }

    /// 二版载荷 (`KFR2`, everything_search 插件仍在发) 必须继续被接收,
    /// 且版式按双行解释 —— 这是"插件零改动"的前提。
    #[test]
    fn decode_accepts_v2_payload() {
        let items = vec![Item::new("a.txt", "C:\\a.txt")];
        // 手工拼 KFR2: 头 12 字节 (无 style) + 项
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"KFR2");
        bytes.extend_from_slice(&0i32.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        for it in &items {
            bytes.extend_from_slice(&(it.title.len() as u32).to_le_bytes());
            bytes.extend_from_slice(it.title.as_bytes());
            bytes.extend_from_slice(&(it.subtitle.len() as u32).to_le_bytes());
            bytes.extend_from_slice(it.subtitle.as_bytes());
        }
        let (decoded, sel, style) = decode_payload(&bytes).expect("v2 必须可解");
        assert_eq!(decoded, items);
        assert_eq!(sel, 0);
        assert_eq!(style, RowStyle::Stacked);
    }

    /// 未知版式 (协议扩展位) ⇒ 整体拒收, 不猜、不降级成双行。
    #[test]
    fn decode_rejects_unknown_style() {
        let mut bytes = encode_payload(&[Item::hint("a")], 0, RowStyle::Stacked);
        bytes[12..16].copy_from_slice(&7u32.to_le_bytes());
        assert!(decode_payload(&bytes).is_none());
    }

    /// 空表 + 无高亮: 合法载荷 (收起指令仍走 0x408, 但空表必须可解)。
    #[test]
    fn payload_empty_and_no_selection() {
        let bytes = encode_payload(&[], NO_SELECTION, RowStyle::Stacked);
        assert_eq!(bytes.len(), HEADER_BYTES);
        let (items, sel, _) = decode_payload(&bytes).expect("decode");
        assert!(items.is_empty());
        assert_eq!(sel, NO_SELECTION);
    }

    /// 解码防御: 魔数不符 (含旧版 KFR1 —— 魔数即版本号) / 截断 / 超限 一律 None。
    #[test]
    fn decode_rejects_malformed() {
        assert!(decode_payload(&[]).is_none());
        assert!(decode_payload(b"XXXX").is_none());
        let mut bad = encode_payload(&[Item::hint("abc")], 0, RowStyle::Stacked);
        bad[0] = b'X';
        assert!(decode_payload(&bad).is_none());
        // 旧版一版载荷 (单字符串布局) 必须被拒 —— KFR1 魔数不符
        let mut old = encode_payload(&[Item::hint("abc")], 0, RowStyle::Stacked);
        old[3] = b'1';
        assert!(decode_payload(&old).is_none());
        let good = encode_payload(&[Item::hint("abc")], 0, RowStyle::Stacked);
        assert!(decode_payload(&good[..good.len() - 1]).is_none()); // 截断
        assert!(decode_payload(&good[..8]).is_none()); // 头不全
        let huge = vec![0u8; MAX_PAYLOAD_BYTES + 1];
        assert!(decode_payload(&huge).is_none());
    }

    /// 解码: count 声明大于实际数据 ⇒ None (不做部分接受)。
    #[test]
    fn decode_rejects_count_overflow() {
        let mut b = encode_payload(&[Item::hint("a")], 0, RowStyle::Stacked);
        b[8..12].copy_from_slice(&9u32.to_le_bytes());
        assert!(decode_payload(&b).is_none());
    }

    /// set: 高亮越界收敛到末行; 空表 → 无高亮。
    #[test]
    fn set_clamps_selection() {
        let mut r = ResultsState::new(12);
        r.set(items(3), 99);
        assert_eq!(r.selected(), 2);
        r.set(items(3), -1);
        assert_eq!(r.selected(), NO_SELECTION);
        r.set(Vec::new(), 0);
        assert_eq!(r.selected(), NO_SELECTION);
        assert!(r.is_empty());
    }

    /// 可视窗口 + 滚动跟随高亮 (列表比可视区长时)。
    #[test]
    fn scroll_follows_selection() {
        let mut r = ResultsState::new(3);
        r.set(items(10), 0);
        assert_eq!(r.visible_rows(), 3);
        assert_eq!(r.window(), (0, 3));
        r.select(2); // 仍在第一屏
        assert_eq!(r.scroll(), 0);
        r.select(3); // 越界 → 下滚一行
        assert_eq!(r.scroll(), 1);
        assert_eq!(r.window(), (1, 4));
        r.select(9); // 末行 → 滚动到最后一屏
        assert_eq!(r.scroll(), 7);
        assert_eq!(r.window(), (7, 10));
        r.select(0); // 回到首行 → 回到顶
        assert_eq!(r.scroll(), 0);
    }

    /// 项数少于可视行数: 永远不滚动。
    #[test]
    fn no_scroll_when_fits() {
        let mut r = ResultsState::new(12);
        r.set(items(4), 3);
        assert_eq!(r.visible_rows(), 4);
        assert_eq!(r.window(), (0, 4));
        r.select(0);
        assert_eq!(r.scroll(), 0);
    }

    /// select 返回「是否发生变化」: 同值不重绘; 变化含滚动。
    #[test]
    fn select_reports_change() {
        let mut r = ResultsState::new(2);
        r.set(items(6), 0);
        assert!(!r.select(0), "同值不应报告变化");
        assert!(r.select(1), "索引变化应报告变化");
        assert!(r.select(5), "仅滚动也应报告变化");
        assert!(!r.select(5));
    }

    /// 可视上限收缩后滚动收敛 (屏幕变矮的兜底路径)。
    #[test]
    fn shrink_visible_max_reclamps_scroll() {
        let mut r = ResultsState::new(6);
        r.set(items(10), 9);
        assert_eq!(r.window(), (4, 10));
        r.set_visible_max(3);
        assert_eq!(r.window(), (7, 10));
    }

    /// clear 报告「原本是否非空」(决定是否值得重排窗口)。
    #[test]
    fn clear_reports_dirty() {
        let mut r = ResultsState::new(4);
        assert!(!r.clear());
        r.set(items(2), 0);
        assert!(r.clear());
        assert!(r.is_empty());
        assert_eq!(r.selected(), NO_SELECTION);
        assert!(!r.clear());
    }

    // ── 滚轮滚动 + 高亮钉在鼠标下（2026-12-06）──────────────────

    /// 造一个 n 项的列表，可视 vis 行。
    fn wheel_fixture(n: usize, vis: usize, selected: i32) -> ResultsState {
        let items: Vec<Item> = (0..n)
            .map(|i| Item::new(format!("f{i}"), format!("C:\\f{i}")))
            .collect();
        let mut st = ResultsState::new(vis);
        st.set_with(items, selected, RowStyle::Stacked);
        st
    }

    /// 核心回归：滚轮向下滚，**高亮跟着内容走**（停在鼠标下）。
    ///
    /// 修复前是 `selected + 3`，只改高亮不改滚动，两者分离。
    #[test]
    fn wheel_scroll_keeps_highlight_under_cursor() {
        let mut st = wheel_fixture(20, 5, 2);
        assert_eq!(st.window(), (0, 5));

        // 鼠标停在第 2 行，向下滚一格（3 行）
        let changed = st.wheel_scroll(3, Some(2));
        assert!(changed);
        // 列表滚了 3 行
        assert_eq!(st.scroll(), 3);
        assert_eq!(st.window(), (3, 8));
        // 高亮 = 鼠标下的那一项（原第 2 行 + 3 = 第 5 行）
        assert_eq!(st.selected(), 5);
    }

    /// 向上滚同样保持高亮在鼠标下。
    #[test]
    fn wheel_scroll_up_keeps_highlight_under_cursor() {
        let mut st = wheel_fixture(20, 5, 8);
        st.wheel_scroll(3, Some(5));
        let scroll_before = st.scroll();
        let sel_before = st.selected();

        let changed = st.wheel_scroll(-3, Some(sel_before as usize));
        assert!(changed);
        assert_eq!(st.scroll(), scroll_before - 3);
        assert_eq!(st.selected(), sel_before - 3);
    }

    /// 滚到顶部/底部时夹紧，不会越界。
    #[test]
    fn wheel_scroll_clamps_at_both_ends() {
        let mut st = wheel_fixture(6, 5, 0);
        // 在顶部继续上滚 → 不动
        st.wheel_scroll(-3, Some(0));
        assert_eq!(st.scroll(), 0);
        assert_eq!(st.selected(), 0);

        // 滚到底
        st.wheel_scroll(10, Some(0));
        assert_eq!(st.scroll(), 1); // 6 项 - 5 可视 = 最大 1
        assert!(st.selected() >= 0 && (st.selected() as usize) < 6);
    }

    /// 鼠标不在列表上（anchor=None）→ 滚轮仍然有效，高亮跟着内容滚。
    ///
    /// 用户常见做法：光标停在输入框里滚列表，不能让滚轮失效。
    #[test]
    fn wheel_scroll_without_anchor_still_scrolls() {
        let mut st = wheel_fixture(20, 5, 2);
        let changed = st.wheel_scroll(3, None);
        assert!(changed);
        assert_eq!(st.scroll(), 3);
        assert_eq!(st.selected(), 5);
    }

    /// 到达边界后继续滚：滚动不变时高亮也不应跳跃。
    #[test]
    fn wheel_scroll_at_boundary_keeps_highlight() {
        let mut st = wheel_fixture(20, 5, 0);
        st.wheel_scroll(15, Some(2));
        assert_eq!(st.scroll(), 15);
        let sel = st.selected();
        assert!(!st.wheel_scroll(3, Some(17)));
        assert_eq!(st.scroll(), 15);
        assert_eq!(st.selected(), sel);
        let mut top = wheel_fixture(20, 5, 0);
        let sel_top = top.selected();
        assert!(!top.wheel_scroll(-3, Some(1)));
        assert_eq!(top.scroll(), 0);
        assert_eq!(top.selected(), sel_top);
    }

    /// 空表滚轮不 panic、不变化。
    #[test]
    fn wheel_scroll_empty_is_noop() {
        let mut st = ResultsState::new(5);
        assert!(!st.wheel_scroll(3, Some(0)));
        assert_eq!(st.scroll(), 0);
        assert_eq!(st.selected(), NO_SELECTION);
    }

    /// 高亮在任何滚动位置都落在可视窗口内（不变量）。
    #[test]
    fn wheel_scroll_highlight_always_visible() {
        let mut st = wheel_fixture(30, 5, 0);
        for step in [3, 3, 3, -3, -3, 3, 3, 3, 3] {
            let anchor = st.selected().max(0) as usize;
            st.wheel_scroll(step, Some(anchor));
            let (start, end) = st.window();
            let sel = st.selected() as usize;
            assert!(
                sel >= start && sel < end,
                "高亮 {sel} 不在可视窗口 [{start}, {end}) 内"
            );
        }
    }
}
