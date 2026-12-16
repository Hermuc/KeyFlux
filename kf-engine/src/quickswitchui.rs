//! QuickSwitch 浮层 UI（外三层之「浮层」层）。
//!
//! # 职责边界（`QuickSwitchUI.ahk:7-16`）
//!
//! 入参 = 候选数组 + 锚点矩形 + 模式；
//! 唯一出参 = 回调 `on_pick(path)` / `on_toggle_history()`。
//!
//! 本层**不读对话框、不判断闸门、不发键、不持有对话框句柄**。
//!
//! # 为什么「不激活」是硬要求
//!
//! 浮层用 `WS_EX_NOACTIVATE` 显示。显示后**对话框保持前台**，
//! 用户在文件名框里的键入全部落入对话框 —— 这样用户可以在浮层显示时继续打字。
//!
//! 反过来（浮层抢焦点）会让用户打一半的文件名跑进浮层，是灾难。
//!
//! # 分层
//!
//! 本模块只有**纯逻辑**：锚点几何、命中测试、轮询状态机。Win32 窗口层在
//! [`crate::quickswitchoverlay`]（`WS_EX_NOACTIVATE` + GDI 自绘，与 `menusurface` 同款）。
//! 分开是为了让这部分能脱离窗口测试。

// ── 浮层锚点几何 ─────────────────────────────────────────────
//
// 这一部分是**纯计算**：给定对话框矩形与显示器工作区，算出浮层该放哪。
// 不含任何 Win32 句柄，因此可以脱离窗口测试。
//
// 对应 `QuickSwitchUI.ahk:84-153` 的 `QSUIAnchorRect`。

/// 对话框矩形（屏幕坐标）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// 浮层放置位置。
///
/// 优先级顺序就是枚举顺序 —— 越靠前越优先（`QuickSwitchUI.ahk:82`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// 对话框右侧。首选，因为不遮挡对话框内容。
    Right,
    /// 对话框下方。
    Below,
    /// 对话框上方。
    Above,
    /// 兜底：覆盖标题栏区域，且**降为 4 行**。
    ///
    /// 只在三种方向都放不下时使用。降行数是必须的 ——
    /// 否则浮层会盖住地址栏/文件列表/文件名框，用户没法操作对话框。
    Fallback,
}

impl Placement {
    pub fn name(self) -> &'static str {
        match self {
            Self::Right => "right",
            Self::Below => "below",
            Self::Above => "above",
            Self::Fallback => "fallback",
        }
    }
}

/// 浮层几何参数。
///
/// 默认值来自 `QuickSwitchUI.ahk:28-29`、`:90-96`。
#[derive(Debug, Clone, Copy)]
pub struct LayoutSpec {
    /// 默认行数。
    pub rows: i32,
    /// 空间不足时的行数。
    pub rows_compact: i32,
    /// 与对话框的间距。
    pub gap: i32,
    /// 期望宽度。
    pub want_w: i32,
    /// 最小可接受宽度。
    pub min_w: i32,
    /// 单行高度。
    pub row_h: i32,
    /// 标题栏 + 按钮区的固定高度。
    pub chrome_h: i32,
    /// 高度下限（低于这个就没法用了）。
    pub min_h: i32,
    /// 底部面包屑区高度（显示当前对话框目录）。
    pub footer_h: i32,
}

impl Default for LayoutSpec {
    fn default() -> Self {
        Self {
            rows: 8,
            rows_compact: 4,
            gap: 8,
            want_w: 480,
            min_w: 240,
            row_h: 26,
            chrome_h: 48,
            min_h: 80,
            footer_h: 24,
        }
    }
}

impl LayoutSpec {
    /// 按设置覆盖行数（`overlayRows` / `overlayRowsCompact`）。
    ///
    /// 0 或负数会被钳到 1 —— 面板高度至少一行，否则算出的矩形没有意义。
    pub fn with_rows(mut self, rows: i32, rows_compact: i32) -> Self {
        self.rows = rows.max(1);
        self.rows_compact = rows_compact.max(1);
        self
    }
}

/// 算出的浮层矩形。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PanelRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    /// 这个尺寸下能放几行。
    pub rows: i32,
    pub placement: Placement,
}

/// 计算浮层位置。
///
/// `work` 是目标显示器的工作区（已排除任务栏）。
///
/// # 为什么右侧优先
///
/// 对话框的主要操作区在中间和底部（文件列表、文件名框、按钮）。
/// 右侧通常是空的，不遮挡任何东西。
pub fn anchor_rect(dlg: Rect, work: Rect, spec: LayoutSpec) -> PanelRect {
    let panel_h = spec.chrome_h + spec.rows * spec.row_h + spec.footer_h;

    // ① 右侧。
    let rx = dlg.x + dlg.w + spec.gap;
    if rx + spec.min_w <= work.x + work.w {
        let aw = spec.want_w.min(work.x + work.w - rx - spec.gap);
        let ah = panel_h.min(work.y + work.h - dlg.y - spec.gap);
        return PanelRect {
            x: rx,
            y: dlg.y,
            w: aw,
            h: ah.max(spec.min_h),
            rows: spec.rows,
            placement: Placement::Right,
        };
    }

    // ② 下方。
    let by = dlg.y + dlg.h + spec.gap;
    if by + spec.min_h <= work.y + work.h {
        let aw = dlg.w.min(spec.want_w);
        let ah = panel_h.min(work.y + work.h - by - spec.gap);
        return PanelRect {
            x: dlg.x,
            y: by,
            w: aw,
            h: ah.max(spec.min_h),
            rows: spec.rows,
            placement: Placement::Below,
        };
    }

    // ③ 上方。
    let ay = dlg.y - spec.gap - panel_h;
    if ay >= work.y {
        return PanelRect {
            x: dlg.x,
            y: ay,
            w: dlg.w.min(spec.want_w),
            h: panel_h,
            rows: spec.rows,
            placement: Placement::Above,
        };
    }

    // ④ 兜底：压到工作区顶部，**降为 4 行**。
    let rows = spec.rows_compact;
    let compact_h = spec.chrome_h + rows * spec.row_h + spec.footer_h;
    let fy = dlg.y.max(work.y);
    let aw = dlg.w.min(spec.want_w);
    let ah = compact_h.min(work.y + work.h - fy - spec.gap);
    PanelRect {
        x: dlg.x,
        y: fy,
        w: aw,
        h: ah.max(spec.min_h),
        rows,
        placement: Placement::Fallback,
    }
}

// ── 命中测试（纯逻辑，可脱离窗口测试）──────────────────────
//
// 浮层是自绘的，没有子控件，所以「点到了哪一行」必须自己算。
// 这一层只做算术，不碰 Win32 —— 因此能用单元测试穷举边界。

/// 点击落在第几行。
///
/// # 为什么返回 `Option` 而不是用 -1 表示「没点中」
///
/// 负数哨兵在 Rust 里是反模式：调用方很容易忘了检查而直接下标，
/// 于是 `rows[-1]` 变成 panic 或（在有符号转换处）一个巨大的 usize。
/// `Option` 让「没点中」在类型层面必须被处理。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitResult {
    /// 点在某一行上（0 基）。
    Row(usize),
    /// 点在窗口内但不在任何行上（标题区、行间空隙、超出候选数）。
    Inside,
    /// 点在窗口外。
    Outside,
}

/// 判定一个窗口内坐标落在哪一行。
///
/// `panel` 是 [`anchor_rect`] 算出的矩形，`px`/`py` 是**窗口内**坐标
/// （左上角为 0,0），不是屏幕坐标 —— 转换由调用方做，本函数保持纯算术。
///
/// `candidate_count` 是实际候选数：行高固定，但最后几行可能没有内容。
/// 点在空白行上要算 [`HitResult::Inside`]，不能算命中 ——
/// 否则用户点空白处会跳到某个不相干的目录。
pub fn hit_test(
    panel: PanelRect,
    spec: LayoutSpec,
    px: i32,
    py: i32,
    candidate_count: usize,
) -> HitResult {
    if px < 0 || py < 0 || px >= panel.w || py >= panel.h {
        return HitResult::Outside;
    }
    // 标题区（chrome）不算行。
    let rel = py - spec.chrome_h;
    if rel < 0 {
        return HitResult::Inside;
    }
    // 底部面包屑区不算行。
    if rel >= panel.rows * spec.row_h {
        return HitResult::Inside;
    }
    let row = (rel / spec.row_h) as usize;
    if row >= candidate_count {
        return HitResult::Inside;
    }
    HitResult::Row(row)
}

/// 一行在窗口内的矩形（用于绘制与命中高亮）。
///
/// 🔴 只给测试用：绘制在 [`crate::quickswitchoverlay`] 里按同一公式自己算，
///    这里保留一份是为了断言「画在哪就该点到哪」（`hit_test` 与它一致）。
#[cfg(test)]
pub fn row_rect(panel: PanelRect, spec: LayoutSpec, row: usize) -> Rect {
    Rect {
        x: 0,
        y: spec.chrome_h + row as i32 * spec.row_h,
        w: panel.w,
        h: spec.row_h,
    }
}

// ── 轮询状态机 ─────────────────────────────────────────────
//
// 对应 `QuickSwitch.ahk:166-217` 的 `_QuickSwitchPoll`。
//
// 这一层是**纯逻辑**：给定「前台窗口 + 是否是文件对话框 + 句柄」，
// 决定「要不要采集、要不要显示浮层」。Win32 枚举在外面。

/// 一次轮询看到的前台状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Foreground {
    /// 前台窗口句柄（0 = 没有前台窗口）。
    pub hwnd: isize,
    /// 是不是文件对话框（`#32770` 且签名匹配）。
    pub is_file_dialog: bool,
    /// 是不是资源管理器窗口（`CabinetWClass` / `ExploreWClass`）。
    pub is_explorer: bool,
}

/// 轮询要做的事。
///
/// 每一项对应原实现的一个分支，不是笼统的「更新」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PollAction {
    /// 什么都不做。
    None,
    /// 隐藏浮层（对话框消失）。
    HideOverlay,
    /// 记录资源管理器当前目录到历史。
    ///
    /// 🔴 **只在句柄变化时**做 —— 每 tick 都枚举 Shell 会明显卡顿
    /// （原实现的设计 D6，`QuickSwitch.ahk:183-187`）。
    NoteExplorer,
    /// 新对话框出现：采集一次（读目录 + 载历史 + 排序）。
    ///
    /// 🔴 **只在句柄跳变时**做 —— 采集含磁盘 IO，每 tick 做会卡。
    Collect,
    /// 显示浮层（对话框已就位、`autoShow` 打开、浮层尚未显示）。
    ///
    /// 🔴 这个变体原先**缺失**，是个真 bug：
    ///    `tick` 在 `auto_show` 时把 `overlay_visible` 置 `true` 就返回 `None`，
    ///    等于「标记为已显示，但没有任何东西去显示它」。
    ///    状态与副作用脱节，浮层永远不会出现 —— 而且日志里一片安静，无从排查。
    ///
    ///    AHK 在同一个 tick 里直接调 `_QuickSwitchShowOverlay`
    ///    （`QuickSwitch.ahk:190-191`），没有「标记状态等别人渲染」这一层。
    ShowOverlay,
}

/// 轮询状态。
///
/// 跨 tick 保留的部分，对应 `QSSTATE` 的几个字段。
#[derive(Debug, Default)]
pub struct PollState {
    dialog_hwnd: isize,
    last_explorer_fg: isize,
    overlay_visible: bool,
    /// 本对话框实例是否已经尝试过显示浮层。
    ///
    /// 与 `overlay_visible` 分开：空候选时浮层没法显示（`show_qs_overlay`
    /// 直接返回），若只看 `overlay_visible`，下一 tick 会再次要求显示，
    /// 形成每 800ms 一次的空转。用这个标记记住「已经试过了」，
    /// 新对话框出现时重置。
    overlay_attempted: bool,
    /// 🔴 QS-03：本对话框实例是否已自动跳转过。
    ///
    /// 对应 AHK `QSSTATE.autoJumped`（`QuickSwitch.ahk:177` 在新对话框出现时
    /// 重置为 `false`，`:257` 跳过后置 `true`）。
    ///
    /// 没有它，每次轮询都会尝试跳转 —— 用户手动换目录后又被拽回去。
    auto_jumped: bool,
}

impl PollState {
    pub fn new() -> Self {
        Self::default()
    }

    /// 浮层当前是否处于「已显示」状态（只给测试用）。
    #[cfg(test)]
    pub fn overlay_visible(&self) -> bool {
        self.overlay_visible
    }

    pub fn dialog_hwnd(&self) -> isize {
        self.dialog_hwnd
    }

    /// 设置当前对话框句柄（手动 `show` 动作在轮询尚未采到对话框时用）。
    pub fn set_dialog_hwnd(&mut self, hwnd: isize) {
        self.dialog_hwnd = hwnd;
    }

    /// 本对话框实例是否已自动跳转过（QS-03）。
    pub fn auto_jumped(&self) -> bool {
        self.auto_jumped
    }

    /// 标记「本对话框实例已自动跳过」。
    pub fn mark_auto_jumped(&mut self) {
        self.auto_jumped = true;
    }

    /// 自动跳转的目标：最后一次前台的资源管理器目录（QS-02 提供）。
    ///
    /// 返回 `None` 时 `decide_auto_jump` 会判「没有目标目录」并跳过。
    /// 这里查 [`crate::folderdirs::last_foreground_dir`] 而不是缓存进字段：
    /// 那个状态由定时器更新，本结构不需要再存一份。
    pub fn last_explorer_dir(&self) -> Option<String> {
        crate::folderdirs::last_foreground_dir()
    }

    /// 推进一个 tick，返回该做的事。
    ///
    /// `auto_show` 来自设置 `autoShow`（默认 true）。
    pub fn tick(&mut self, fg: Foreground, auto_show: bool) -> PollAction {
        if !fg.is_file_dialog {
            let mut act = PollAction::None;
            if self.overlay_visible {
                self.overlay_visible = false;
                act = PollAction::HideOverlay;
            }
            self.dialog_hwnd = 0;

            // 前台是资源管理器时每轮都要求记录：同一窗口内导航或切回同一
            // 窗口时句柄不变、只有目录变了，靠 poll_once 里的
            // `note_foreground_explorer` 比较目录是否真的变化来去重。
            if fg.is_explorer && act == PollAction::None {
                self.last_explorer_fg = fg.hwnd;
                act = PollAction::NoteExplorer;
            }
            return act;
        }

        if self.dialog_hwnd != fg.hwnd {
            self.dialog_hwnd = fg.hwnd;
            self.overlay_visible = false;
            self.overlay_attempted = false;
            // 🔴 QS-03：新对话框实例 —— 重置「已自动跳过」标记。
            //
            // 对应 AHK `QuickSwitch.ahk:177` 的 `QSSTATE.autoJumped := false`。
            // 不清零的话，用户关掉一个对话框再开另一个，第二个就不会自动跳了。
            self.auto_jumped = false;
            return PollAction::Collect;
        }

        // 🔴 返回动作，而不是只改状态。
        //
        //    早先这里是「置 overlay_visible = true，返回 None」——
        //    状态说「浮层已显示」，但没有任何代码去显示它。
        //    调用方拿到 None 也不会做任何事，浮层永远不出现。
        if auto_show && !self.overlay_visible && !self.overlay_attempted {
            self.overlay_visible = true;
            self.overlay_attempted = true;
            return PollAction::ShowOverlay;
        }

        PollAction::None
    }

    /// 标记浮层已隐藏（用户点了关闭）。
    ///
    /// 隐藏后允许下一 tick 重新显示（与 AHK 的自动重开一致）。
    #[cfg(test)]
    pub fn mark_overlay_hidden(&mut self) {
        self.overlay_visible = false;
        self.overlay_attempted = false;
    }

    /// 标记浮层已由点选/跳转关闭：本对话框内不再自动重开。
    ///
    /// 与 [`mark_overlay_hidden`] 的区别：这里置 `overlay_attempted = true`，
    /// 避免跳转成功后下一 tick 又把浮层弹回来。新对话框会重置。
    pub fn mark_overlay_dismissed(&mut self) {
        self.overlay_visible = false;
        self.overlay_attempted = true;
    }

    /// 标记浮层已显示（Collect 后直接显示浮层的路径用）。
    pub fn mark_overlay_shown(&mut self) {
        self.overlay_visible = true;
        self.overlay_attempted = true;
    }

    /// 标记本对话框实例的浮层尝试结束（空候选、没有对话框句柄等）。
    ///
    /// 不再重试显示，避免每轮轮询都白白构建候选。新对话框会重置。
    pub fn mark_overlay_empty(&mut self) {
        self.overlay_visible = false;
        self.overlay_attempted = true;
    }

    /// 关闭采集时的状态复位：返回是否需要隐藏已有浮层。
    pub fn reset_for_disabled(&mut self) -> PollAction {
        let was_visible = self.overlay_visible;
        self.dialog_hwnd = 0;
        self.last_explorer_fg = 0;
        self.overlay_visible = false;
        self.overlay_attempted = false;
        self.auto_jumped = false;
        if was_visible {
            PollAction::HideOverlay
        } else {
            PollAction::None
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    /// 1920×1080 屏幕、任务栏 40px 的典型工作区。
    fn work() -> Rect {
        Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1040,
        }
    }

    /// 居中的 800×600 文件对话框。
    fn dlg() -> Rect {
        Rect {
            x: 560,
            y: 220,
            w: 800,
            h: 600,
        }
    }

    #[test]
    fn prefers_right_side() {
        let r = anchor_rect(dlg(), work(), LayoutSpec::default());
        assert_eq!(r.placement, Placement::Right);
        assert_eq!(r.x, 560 + 800 + 8, "紧贴对话框右侧 + gap");
        assert_eq!(r.y, dlg().y, "与对话框顶部对齐");
    }

    #[test]
    fn right_side_width_is_capped_by_want_w() {
        let r = anchor_rect(dlg(), work(), LayoutSpec::default());
        assert_eq!(r.w, 480, "右侧空间够，用期望宽度");
    }

    #[test]
    fn right_side_width_shrinks_when_space_is_tight() {
        // 对话框右边缘距屏幕只剩 300px —— 比 want_w(420) 小但够 min_w(240)。
        let d = Rect {
            x: 400,
            y: 100,
            w: 1200,
            h: 400,
        };
        let r = anchor_rect(d, work(), LayoutSpec::default());
        assert_eq!(r.placement, Placement::Right);
        assert!(r.w < 420, "空间不足要收缩，实际 {}", r.w);
        assert!(r.w >= 240, "但不能小于 min_w，实际 {}", r.w);
    }

    #[test]
    fn falls_below_when_right_is_too_narrow() {
        // 对话框几乎占满宽度 —— 右侧放不下 min_w。
        let d = Rect {
            x: 0,
            y: 100,
            w: 1700,
            h: 300,
        };
        let r = anchor_rect(d, work(), LayoutSpec::default());
        assert_eq!(r.placement, Placement::Below);
        assert_eq!(r.y, 100 + 300 + 8);
    }

    #[test]
    fn falls_above_when_bottom_is_full() {
        // 对话框占满宽度且贴近底部 —— 右侧与下方都不行。
        let d = Rect {
            x: 0,
            y: 500,
            w: 1700,
            h: 500,
        };
        let r = anchor_rect(d, work(), LayoutSpec::default());
        assert_eq!(r.placement, Placement::Above);
        assert!(
            r.y + r.h <= 500,
            "必须在对话框上方，实际 y={} h={}",
            r.y,
            r.h
        );
    }

    #[test]
    fn fallback_uses_compact_rows() {
        // 对话框撑满整个工作区 —— 三面都没空间。
        let d = Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1040,
        };
        let r = anchor_rect(d, work(), LayoutSpec::default());
        assert_eq!(r.placement, Placement::Fallback);
        assert_eq!(r.rows, 4, "兜底必须降为 4 行，否则盖住对话框内容");
    }

    #[test]
    fn height_never_below_minimum() {
        // 极端：对话框顶部贴着工作区顶部，且右侧够宽。
        let d = Rect {
            x: 0,
            y: 0,
            w: 800,
            h: 1040,
        };
        let r = anchor_rect(d, work(), LayoutSpec::default());
        assert!(r.h >= 80, "高度不得低于 min_h，实际 {}", r.h);
    }

    #[test]
    fn panel_stays_within_work_area() {
        let r = anchor_rect(dlg(), work(), LayoutSpec::default());
        assert!(r.x >= 0 && r.y >= 0);
        assert!(r.x + r.w <= 1920, "不得超出右边界");
        assert!(r.y + r.h <= 1040, "不得超出下边界");
    }

    #[test]
    fn negative_origin_work_area_is_respected() {
        // 多显示器：副屏可能在负坐标。
        let w = Rect {
            x: -1920,
            y: 0,
            w: 1920,
            h: 1040,
        };
        let d = Rect {
            x: -1500,
            y: 200,
            w: 800,
            h: 600,
        };
        let r = anchor_rect(d, w, LayoutSpec::default());
        assert_eq!(r.placement, Placement::Right);
        assert!(r.x + r.w <= 0, "不得越过副屏右边界（x=0 是主屏起点）");
    }

    #[test]
    fn zero_size_dialog_still_produces_valid_rect() {
        // 防御：取不到对话框矩形时（全 0）不能算出负尺寸。
        let d = Rect {
            x: 0,
            y: 0,
            w: 0,
            h: 0,
        };
        let r = anchor_rect(d, work(), LayoutSpec::default());
        assert!(r.w > 0, "宽度必须为正");
        assert!(r.h >= 80, "高度必须 >= min_h");
    }

    #[test]
    fn every_placement_is_reachable() {
        // 四个分支都要能被真实输入触发，否则就是死代码。
        let cases = [
            (
                Rect {
                    x: 560,
                    y: 220,
                    w: 800,
                    h: 600,
                },
                Placement::Right,
            ),
            (
                Rect {
                    x: 0,
                    y: 100,
                    w: 1700,
                    h: 300,
                },
                Placement::Below,
            ),
            (
                Rect {
                    x: 0,
                    y: 500,
                    w: 1700,
                    h: 500,
                },
                Placement::Above,
            ),
            (
                Rect {
                    x: 0,
                    y: 0,
                    w: 1920,
                    h: 1040,
                },
                Placement::Fallback,
            ),
        ];
        for (d, want) in cases {
            assert_eq!(
                anchor_rect(d, work(), LayoutSpec::default()).placement,
                want
            );
        }
    }
    fn fg_dlg(hwnd: isize) -> Foreground {
        Foreground {
            hwnd,
            is_file_dialog: true,
            is_explorer: false,
        }
    }

    fn fg_explorer(hwnd: isize) -> Foreground {
        Foreground {
            hwnd,
            is_file_dialog: false,
            is_explorer: true,
        }
    }

    fn fg_other(hwnd: isize) -> Foreground {
        Foreground {
            hwnd,
            is_file_dialog: false,
            is_explorer: false,
        }
    }

    #[test]
    fn new_dialog_triggers_collect() {
        let mut s = PollState::new();
        assert_eq!(s.tick(fg_dlg(100), true), PollAction::Collect);
    }

    #[test]
    fn same_dialog_does_not_collect_again() {
        // 🔴 采集含磁盘 IO —— 每个 tick 都做会卡顿。
        let mut s = PollState::new();
        s.tick(fg_dlg(100), true);
        // 第二个 tick 返回 ShowOverlay（浮层还没显示），但**绝不是** Collect。
        assert_eq!(s.tick(fg_dlg(100), true), PollAction::ShowOverlay);
        // 第三个 tick：浮层已显示、句柄没变 —— 真正什么都不做。
        assert_eq!(s.tick(fg_dlg(100), true), PollAction::None);
    }

    #[test]
    fn dialog_switch_triggers_collect() {
        // 用户关掉一个对话框又打开另一个 —— 句柄变了，必须重新采集。
        let mut s = PollState::new();
        s.tick(fg_dlg(100), true);
        assert_eq!(s.tick(fg_dlg(200), true), PollAction::Collect);
    }

    /// 前台是资源管理器时每轮都要检查目录：同一窗口内导航后句柄不变，
    /// 只在句柄变化时记录会漏掉目录更新。目录是否真的变了由
    /// `note_foreground_explorer` 比较后决定是否写历史（避免重复计数）。
    #[test]
    fn explorer_note_runs_every_tick() {
        let mut s = PollState::new();
        assert_eq!(s.tick(fg_explorer(50), true), PollAction::NoteExplorer);
        assert_eq!(s.tick(fg_explorer(50), true), PollAction::NoteExplorer);
        assert_eq!(s.tick(fg_explorer(51), true), PollAction::NoteExplorer);
    }

    #[test]
    fn dialog_disappearing_hides_overlay() {
        let mut s = PollState::new();
        s.tick(fg_dlg(100), true);
        s.tick(fg_dlg(100), true); // 标记 overlay_visible
        assert!(s.overlay_visible());
        assert_eq!(s.tick(fg_other(0), true), PollAction::HideOverlay);
        assert!(!s.overlay_visible());
    }

    #[test]
    fn hide_overlay_wins_over_note_explorer() {
        // 同一 tick 只能返回一个动作；隐藏浮层优先。
        let mut s = PollState::new();
        s.tick(fg_dlg(100), true);
        s.tick(fg_dlg(100), true);
        assert_eq!(s.tick(fg_explorer(77), true), PollAction::HideOverlay);
    }

    #[test]
    fn auto_show_false_does_not_mark_visible() {
        let mut s = PollState::new();
        s.tick(fg_dlg(100), false);
        s.tick(fg_dlg(100), false);
        assert!(!s.overlay_visible(), "autoShow=false 不应标记浮层已显示");
    }

    #[test]
    fn dialog_after_other_window_collects() {
        let mut s = PollState::new();
        s.tick(fg_dlg(100), true);
        s.tick(fg_other(0), true);
        assert_eq!(
            s.tick(fg_dlg(100), true),
            PollAction::Collect,
            "对话框重新出现要重新采集"
        );
    }

    /// 点在窗口外 → `Outside`。
    #[test]
    fn hit_test_outside_panel() {
        let p = anchor_rect(dlg(), work(), LayoutSpec::default());
        let s = LayoutSpec::default();
        assert_eq!(hit_test(p, s, -1, 10, 8), HitResult::Outside, "左侧越界");
        assert_eq!(hit_test(p, s, 10, -1, 8), HitResult::Outside, "上方越界");
        assert_eq!(hit_test(p, s, p.w, 10, 8), HitResult::Outside, "右侧越界");
        assert_eq!(hit_test(p, s, 10, p.h, 8), HitResult::Outside, "下方越界");
    }

    /// 标题区不算行。
    ///
    /// 🔴 缺了这条，用户点标题会跳到第一行 —— 看起来像「点空白就跳转」。
    #[test]
    fn hit_test_header_is_not_a_row() {
        let p = anchor_rect(dlg(), work(), LayoutSpec::default());
        let s = LayoutSpec::default();
        assert_eq!(hit_test(p, s, 10, 0, 8), HitResult::Inside);
        assert_eq!(
            hit_test(p, s, 10, s.chrome_h - 1, 8),
            HitResult::Inside,
            "标题区最后 1px 仍是标题"
        );
    }

    /// 每一行的上下边界都要精确。
    #[test]
    fn hit_test_row_boundaries() {
        let p = anchor_rect(dlg(), work(), LayoutSpec::default());
        let s = LayoutSpec::default();
        // 第 0 行从 chrome_h 开始。
        assert_eq!(hit_test(p, s, 10, s.chrome_h, 8), HitResult::Row(0));
        assert_eq!(
            hit_test(p, s, 10, s.chrome_h + s.row_h - 1, 8),
            HitResult::Row(0),
            "第 0 行最后一 px 仍是第 0 行"
        );
        assert_eq!(
            hit_test(p, s, 10, s.chrome_h + s.row_h, 8),
            HitResult::Row(1),
            "下一 px 就是第 1 行"
        );
    }

    /// 🔴 点在超出候选数的空白行 → `Inside`，不能算命中。
    ///
    /// 否则用户点浮层下方的空白会跳到某个不相干的目录。
    #[test]
    fn hit_test_blank_row_beyond_candidates_is_inside() {
        let p = anchor_rect(dlg(), work(), LayoutSpec::default());
        let s = LayoutSpec::default();
        // 只有 2 个候选，但面板有 8 行高。
        let y = s.chrome_h + 5 * s.row_h;
        assert_eq!(hit_test(p, s, 10, y, 2), HitResult::Inside);
        // 第 1 行仍在范围内。
        assert_eq!(
            hit_test(p, s, 10, s.chrome_h + s.row_h, 2),
            HitResult::Row(1)
        );
    }

    /// 零候选时任何点击都不命中。
    #[test]
    fn hit_test_with_no_candidates() {
        let p = anchor_rect(dlg(), work(), LayoutSpec::default());
        let s = LayoutSpec::default();
        assert_eq!(hit_test(p, s, 10, s.chrome_h, 0), HitResult::Inside);
    }

    /// `row_rect` 与 `hit_test` 必须一致 —— 画在哪就该点到哪。
    ///
    /// 这两个函数各算一次行位置，算错一个就会出现「看到的和点到的不是同一行」。
    #[test]
    fn row_rect_agrees_with_hit_test() {
        let p = anchor_rect(dlg(), work(), LayoutSpec::default());
        let s = LayoutSpec::default();
        for row in 0..4usize {
            let r = row_rect(p, s, row);
            let mid = r.y + r.h / 2;
            assert_eq!(
                hit_test(p, s, r.x + 5, mid, 8),
                HitResult::Row(row),
                "第 {row} 行的矩形中点必须命中第 {row} 行"
            );
        }
    }

    /// 🔴 浮层该显示时必须**返回动作**，不能只改状态。
    ///
    /// 早先 `tick` 把 `overlay_visible` 置 true 就返回 `None` ——
    /// 状态说「已显示」，但没人去显示，浮层永远不出现，日志还一片安静。
    #[test]
    fn auto_show_returns_show_overlay_action() {
        let mut s = PollState::new();
        assert_eq!(s.tick(fg_dlg(100), true), PollAction::Collect, "首见先采集");
        assert_eq!(
            s.tick(fg_dlg(100), true),
            PollAction::ShowOverlay,
            "采集完的下一个 tick 必须返回 ShowOverlay，而不是静默标记"
        );
        // 已经显示后不再重复返回。
        assert_eq!(s.tick(fg_dlg(100), true), PollAction::None);
    }

    /// `autoShow=false` 时永远不返回 `ShowOverlay`。
    #[test]
    fn auto_show_false_never_returns_show_overlay() {
        let mut s = PollState::new();
        s.tick(fg_dlg(100), false);
        assert_eq!(s.tick(fg_dlg(100), false), PollAction::None);
        assert!(!s.overlay_visible());
    }

    /// 用户关掉浮层后，下一 tick 应再次返回 `ShowOverlay`（自动重开）。
    #[test]
    fn reshow_returns_show_overlay_again() {
        let mut s = PollState::new();
        s.tick(fg_dlg(100), true);
        assert_eq!(s.tick(fg_dlg(100), true), PollAction::ShowOverlay);
        s.mark_overlay_hidden();
        assert_eq!(
            s.tick(fg_dlg(100), true),
            PollAction::ShowOverlay,
            "隐藏后必须重新给出 ShowOverlay 动作"
        );
    }

    #[test]
    fn mark_overlay_hidden_allows_reshow() {
        let mut s = PollState::new();
        s.tick(fg_dlg(100), true);
        s.tick(fg_dlg(100), true);
        assert!(s.overlay_visible());
        s.mark_overlay_hidden();
        assert!(!s.overlay_visible());
        s.tick(fg_dlg(100), true);
        assert!(s.overlay_visible(), "隐藏后下一 tick 应重新显示");
    }

    /// 点选/跳转关闭浮层后，本对话框内不再自动重开。
    #[test]
    fn dismissed_overlay_does_not_auto_reopen() {
        let mut s = PollState::new();
        s.tick(fg_dlg(100), true);
        s.tick(fg_dlg(100), true);
        assert!(s.overlay_visible());
        s.mark_overlay_dismissed();
        assert!(!s.overlay_visible());
        assert_eq!(
            s.tick(fg_dlg(100), true),
            PollAction::None,
            "跳转成功后同一对话框内不应自动重开浮层"
        );
        // 新对话框仍会重新采集并显示。
        assert_eq!(s.tick(fg_dlg(200), true), PollAction::Collect);
        assert_eq!(s.tick(fg_dlg(200), true), PollAction::ShowOverlay);
    }

    /// 空候选后调用 mark_overlay_empty：同一对话框内不再反复要求显示。
    #[test]
    fn mark_overlay_empty_stops_retry() {
        let mut s = PollState::new();
        s.tick(fg_dlg(100), true);
        assert_eq!(s.tick(fg_dlg(100), true), PollAction::ShowOverlay);
        s.mark_overlay_empty();
        assert_eq!(
            s.tick(fg_dlg(100), true),
            PollAction::None,
            "空候选后不应每拍都重试 ShowOverlay"
        );
        // 新对话框重置后仍可显示。
        assert_eq!(s.tick(fg_dlg(200), true), PollAction::Collect);
        assert_eq!(s.tick(fg_dlg(200), true), PollAction::ShowOverlay);
    }

    /// 采集关闭（或插件停用）时复位状态，并隐藏残留浮层。
    #[test]
    fn reset_for_disabled_hides_visible_overlay() {
        let mut s = PollState::new();
        s.tick(fg_dlg(100), true);
        s.tick(fg_dlg(100), true);
        assert!(s.overlay_visible());
        assert_eq!(s.reset_for_disabled(), PollAction::HideOverlay);
        assert!(!s.overlay_visible());
        assert_eq!(s.dialog_hwnd(), 0);
        // 再次复位时没有浮层可隐藏。
        assert_eq!(s.reset_for_disabled(), PollAction::None);
    }

    #[test]
    fn dialog_hwnd_resets_when_gone() {
        let mut s = PollState::new();
        s.tick(fg_dlg(100), true);
        assert_eq!(s.dialog_hwnd(), 100);
        s.tick(fg_other(0), true);
        assert_eq!(s.dialog_hwnd(), 0);
    }
}
