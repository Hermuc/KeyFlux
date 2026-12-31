//! 命令输入时的跟随提示小窗（`bin/lib/core/InputTipWindow.ahk`，75 行）。
//!
//! # 这个模块做什么
//!
//! 用户在命令框里敲字时，在**鼠标旁边**显示一个小窗，实时回显已输入的内容。
//! 小窗是无边框、置顶、不抢焦点的工具窗，带 DWM 阴影。
//!
//! ```text
//! Show(text, addition=true)  ──> 追加到已有文本 ──> 显示/重定位
//! Show(text, addition=false) ──> 整体替换     ──> 显示/重定位
//! Show("")                   ──> 文本不变      ──> 仅显示/重定位
//! Backspace()                ──> 删掉最后一个字符 ──> 显示/重定位
//! Hide()                     ──> 隐藏
//! ```
//!
//! # 什么时候显示
//!
//! 只在命令框输入链路里出现（`CommandInput`）。不是通用 tooltip，
//! 生命周期严格跟着一次输入会话走。
//!
//! # 为什么按这个形状拆
//!
//! AHK 原实现把「窗口创建」「文本状态」「鼠标定位」「Win32 调用」全塞在一个
//! 75 行的 class 里，导致**任何一行都无法单独验证** —— 想测「退格到空串会怎样」
//! 就得真的开一个 GUI。
//!
//! 这里按可测性切开：
//!
//! | 层 | 内容 | 是否碰 Win32 |
//! |---|---|---|
//! | [`TipConfig`] | 尺寸/偏移的常量与默认值 | 否 |
//! | [`TipState`] | 文本状态机 + 位置计算 | 否 |
//! | [`TipAction`] | 「下一步该对窗口做什么」的意图 | 否 |
//! | [`TipRenderer`] | 真正建窗/画字/移动窗口 | **是**（trait，可 mock） |
//!
//! 前三层在任何平台都能单测；第四层在真实 Windows 上由引擎侧实现，
//! 本 crate 只给契约。
//!
//! # 与 AHK 的对应
//!
//! | AHK | 本模块 |
//! |---|---|
//! | `InputTipWindow.__New()`（`:8-26`） | [`TipConfig::from_ahk_defaults`] |
//! | `this.data` | [`TipState::text`] |
//! | `Show()`（`:28-39`） | [`TipState::show`] |
//! | `ShowWindow()`（`:41-48`） | [`TipConfig::place_near`] |
//! | `Backspace()`（`:50-54`） | [`TipState::backspace`] |
//! | `Hide()`（`:56-58`） | [`TipState::hide`] |
//! | `FrameShadow()`（`:62-75`） | [`TipConfig::dwm_composition_required`] |
//!
//! # 从 AHK 继承过来的踩坑记录
//!
//! 1. 🔴 **`if (text != "")` 不能写成 `if (text)`**（`:29` 原注释）。
//!    AHK 里字符串 `"0"` 与数字 `0` 相等，`if ("0")` 为假 ⇒ 用户输入一个
//!    `0` 时小窗会显示旧内容。本模块用 `is_empty()`，语义无歧义。
//!
//! 2. 🔴 **`SubStr(s, 1, -1)` 在空串上不报错**（`:51` 原注释），返回空串。
//!    移植时若用 `&s[..s.len()-1]` 就会在空串上 **panic**。
//!    见 [`TipState::backspace`]。
//!
//! 3. 🔴 **`DwmIsCompositionEnabled` 返回 false 时直接 return**（`:64-66`）。
//!    阴影是可选装饰，不是功能。DWM 关闭（远程桌面/经典主题）时必须
//!    优雅跳过，不能把整个提示窗拖死。
//!
//! 4. **`FrameShadow` 的 `margin` 缓冲区必须 16 字节**（`:67`）。
//!    `MARGINS` 是 4 个 `UINT`；写成 4 字节会让 `DwmExtendFrameIntoClientArea`
//!    读到栈垃圾，表现为阴影随机变形或不出现。
//!
//! 5. **`DwmSetWindowAttribute(hwnd, 2, &2, 4)`**（`:73`）：attribute 2 是
//!    `DWMWA_NCRENDERING_POLICY`，值 2 是 `DWMNCRP_ENABLED`。这两个 `2`
//!    含义完全不同，写反了就是「设置了但没效果」。
//!
//! # 一个必须在本层解决的坑：位置不能延迟到调用方
//!
//! AHK 的 `Show()` **无条件**调用 `ShowWindow()`（`:38`），而
//! `ShowWindow()` 第一件事就是取鼠标位置（`:43`）。也就是说「显示」
//! 和「定位」在原实现里**不可分离**。
//!
//! 最初本模块的 `show()` 只返回尺寸、x/y 留 0，让调用方自己再调
//! [`TipState::reposition`]。那样一旦调用方忘了第二次调用，窗口就会
//! **跳到屏幕左上角** —— 而且没有任何编译期或运行期提示。
//!
//! 所以 `show()` / `backspace()` 现在**直接接收鼠标位置**：
//! [`TipAction::Show`] 里的坐标永远是真实的，[`apply`] 永远安全。

use std::fmt;

/// AHK 的默认初始文本：**23 个半角空格**（`InputTipWindow.ahk:8`）。
///
/// # 为什么不是空串
///
/// 空串会让窗口在第一次 `Show()` 之前收缩到只有内边距，之后每次追加字符
/// 都要重新 AutoSize 撑开 —— 视觉上是「小窗先长出来再变宽」的抖动。
/// 预置一段空格等于**预留宽度**，字符从左往右填进去，尺寸稳定。
///
/// 23 这个数字本身没有语义，是 AHK 作者手写的。这里原样保留，理由见
/// [`TipConfig::min_width_chars`]。
pub const DEFAULT_TEXT_SPACES: &str = "                       ";

/// 字体族名（`InputTipWindow.ahk:19`）。
///
/// 只有 Windows 实现会用到，但**放在平台无关区**，因为它是配置的一部分，
/// 测试要能断言它没被改掉。
pub const FONT_FAMILY: &str = "Microsoft YaHei UI";

/// 一个点（屏幕坐标，逻辑像素）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Point {
    /// 横坐标。
    pub x: i32,
    /// 纵坐标。
    pub y: i32,
}

impl Point {
    /// 构造。
    pub fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

/// 一个尺寸（宽高，像素）。
///
/// 用 `u32` 而不是 `i32`：宽度为负没有意义，而 AHK 的
/// `AutoSize` 结果永远不会是负数。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Size {
    /// 宽。
    pub w: u32,
    /// 高。
    pub h: u32,
}

impl Size {
    /// 构造。
    pub fn new(w: u32, h: u32) -> Self {
        Self { w, h }
    }

    /// 是否为零尺寸（屏幕信息取不到时用它表示「未知」）。
    pub fn is_empty(&self) -> bool {
        self.w == 0 || self.h == 0
    }
}

/// 窗口在屏幕上的位置与尺寸。
///
/// 对应 `Gui.Show("x... y... AutoSize")` 之后 `WinGetPos` 能读到的四个值。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TipPosition {
    /// 左上角 X。
    pub x: i32,
    /// 左上角 Y。
    pub y: i32,
    /// 宽。
    pub w: u32,
    /// 高。
    pub h: u32,
}

impl TipPosition {
    /// 构造。
    pub fn new(x: i32, y: i32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }

    /// 中心点。
    ///
    /// # 为什么要这个
    ///
    /// `Gui.Show` 的 `Center` 选项（`InputTipWindow.ahk:46`）在本实现里
    /// **显式解析为**「让窗口中心落在 (x, y) 上」，而不是依赖 AHK 的
    /// `Center` 语义 —— 那个语义在 AHK 文档里描述为「居中于父窗口/屏幕」，
    /// 与 `x`/`y` 选项同时出现时的精确行为没有权威说明（〔待确认〕）。
    ///
    /// 用显式中心点换算，行为可测、跨实现一致。
    pub fn center(&self) -> Point {
        Point::new(self.x + (self.w as i32) / 2, self.y + (self.h as i32) / 2)
    }

    /// 右边界（不含）。
    pub fn right(&self) -> i32 {
        self.x + self.w as i32
    }

    /// 下边界（不含）。
    pub fn bottom(&self) -> i32 {
        self.y + self.h as i32
    }
}

/// 小窗的静态配置。
///
/// 全部对应 `InputTipWindow.__New()` 的形参与常量（`:8-19`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TipConfig {
    /// 字号（**像素**），默认 16。
    ///
    /// # 🔴 单位是像素，不是磅（Round 68 修）
    ///
    /// AHK 的 `SetFont("s12")` 里 `s12` 是**磅值**：12pt @ 96DPI = 16px。
    ///
    /// 第一版把这个 12 原样存进来当像素用，于是：
    ///
    /// | 位置 | 用的是 | 结果 |
    /// |---|---|---|
    /// | [`estimate_window_size`](TipConfig::estimate_window_size) | 12px | 3 行算出 44px 高 |
    /// | `CreateFontW(-16, ..)` | 16px | 3 行实际需要 48px |
    ///
    /// ⇒ **第三行被裁掉**（截图实测）。
    ///
    /// 改成像素后两处用同一个数，不可能再不一致。AHK 的 12pt 换算成 16px
    /// 在 [`TipConfig::from_ahk_defaults`] 里做，注释标明来源。
    pub font_size: u32,
    /// 行高（像素），默认 21。
    ///
    /// # 🔴 行高 ≠ 字号（Round 68 实测）
    ///
    /// `font_size = 16` 是字体的 **em size**，但 `DrawTextW` 的行距由
    /// `TEXTMETRIC.tmHeight + tmExternalLeading` 决定，**远大于** em size。
    ///
    /// 实测（`System.Drawing.Font('Microsoft YaHei UI', 12).Height`）：
    ///
    /// | 量 | 值 |
    /// |---|---|
    /// | `Font.Size` | 12pt |
    /// | `Font.Height` | **21px** |
    ///
    /// 第一版用 `font_size` 当行高算，3 行算出 54px 而实际需要 63px ——
    /// **第三行被裁掉一半**（截图实测两次）。
    ///
    /// 所以两个量必须分开：`font_size` 给 `CreateFontW`，`line_height` 给尺寸估算。
    pub line_height: u32,
    /// 文本内边距 X，默认 2。
    pub margin_x: u32,
    /// 文本内边距 Y，默认 2。
    pub margin_y: u32,
    /// 相对鼠标的 X 偏移，默认 9。
    pub offset_x: i32,
    /// 相对鼠标的 Y 偏移，默认 7。
    pub offset_y: i32,
    /// 边框宽度（`+Border` 的等效值）。
    pub border: u32,
    /// 单个 ASCII 字符的估算步进宽度（像素）。
    pub ascii_advance: u32,
    /// 窗口最小宽度（以半角字符数计）。
    pub min_width_chars: u32,
    /// 是否要求 DWM 合成开启才画阴影。
    pub dwm_composition_required: bool,
}

impl Default for TipConfig {
    fn default() -> Self {
        Self::from_ahk_defaults()
    }
}

impl TipConfig {
    /// AHK 的默认值，逐项对齐 `InputTipWindow.ahk:8-19`。
    ///
    /// # 偏移量 9 / 7 的来历
    ///
    /// 鼠标热点在箭头**尖端**（左上角），所以提示窗必须往右下挪开一点，
    /// 否则会被箭头本体压住。9/7 是 AHK 作者调出来的经验值 —— 刚好让
    /// 箭头不遮挡第一行字，又不会离得太远显得没关联。
    ///
    /// 这是**手调值，不是计算值**，不要试图「推导」出更好的数字。
    pub fn from_ahk_defaults() -> Self {
        Self {
            // AHK `SetFont("s12")` 的 12 是磅值：12pt @ 96DPI = 16px。
            // 存像素而不是磅，让 estimate 与 CreateFontW 用同一个数。
            font_size: 16,
            // 12pt Microsoft YaHei UI 的实测行高（Font.Height = 21px）。
            // 不是 16 —— 16 是 em size，行距还要加上内部 leading。
            line_height: 21,
            margin_x: 2,
            margin_y: 2,
            offset_x: 9,
            offset_y: 7,
            // `+Border` 在 AHK 里是 1px 系统边框
            border: 1,
            // 12pt 字体里 ASCII 步进约 6px
            ascii_advance: 6,
            // AHK 预置 23 个空格，窗口最小宽度就是这 23 个空格
            min_width_chars: 23,
            dwm_composition_required: true,
        }
    }

    /// 单个字符的估算步进宽度。
    ///
    /// # 为什么非 ASCII 是 ASCII 的两倍
    ///
    /// 生产字体是 JetBrains Maple Mono，**拉丁:CJK = 1:2**（见
    /// `command-input/src/config.rs: FONT_FAMILY` 与字体元数据记录）。
    /// 一个中文字符恰好占两个 ASCII 位宽。
    ///
    /// # 为什么是「估算」而不是精确测量
    ///
    /// 精确测量需要 `GetTextExtentPoint32W`（Win32）。但本函数要给
    /// **位置计算**用，而位置计算必须能在任何平台测 —— 所以用字符数乘
    /// 步进宽度。
    ///
    /// 🔴 代价：emoji、全角标点、组合字符的宽度会算偏。真实实现拿到
    /// `WM_PAINT` 后的实测尺寸时，应以实测值覆盖本估算（见
    /// [`TipConfig::clamp_size`] 的用法）。〔待确认：是否需要为 emoji
    /// 单独分支 —— 目前输入链路里没出现过 emoji〕
    pub fn advance(&self, ch: char) -> u32 {
        if ch.is_ascii() {
            self.ascii_advance
        } else {
            self.ascii_advance.saturating_mul(2)
        }
    }
}

/// 小窗当前的状态（文本 + 是否可见）。
///
/// 对应 AHK 的 `this.data` 与 `this.gui` 的可见性。
///
/// # 为什么把「可见性」也管起来
///
/// AHK 的 `Show()` 无论窗口当前是否可见都会 `Show`（`:38` 无条件调用），
/// `Backspace()` 也一样（`:53`）。这意味着**隐藏状态下按退格会让窗口
/// 重新冒出来**。原实现没觉得这是 bug（退格只可能发生在输入会话里，
/// 那时窗口本就该可见），但 Rust 侧不能默认调用方永远正确 ——
/// 所以状态机显式记录 `shown`，把「隐藏时收到退格」变成一个**有名字的
/// 行为**（[`TipState::backspace`] 仍会返回 `Some`，与 AHK 一致）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TipState {
    config: TipConfig,
    text: String,
    shown: bool,
}

impl Default for TipState {
    fn default() -> Self {
        Self::new()
    }
}

impl TipState {
    /// 用 AHK 默认值新建（文本 = [`DEFAULT_TEXT_SPACES`]，未显示）。
    pub fn new() -> Self {
        Self::with_config(TipConfig::from_ahk_defaults())
    }

    /// 用自定义配置新建。
    pub fn with_config(config: TipConfig) -> Self {
        Self {
            config,
            text: DEFAULT_TEXT_SPACES.to_string(),
            shown: false,
        }
    }

    /// 当前配置。
    pub fn config(&self) -> &TipConfig {
        &self.config
    }

    /// 当前回显文本（可能含未消耗的预置空格）。
    pub fn text(&self) -> &str {
        &self.text
    }

    /// 窗口当前是否可见。
    pub fn is_shown(&self) -> bool {
        self.shown
    }

    /// 显示或更新文本，并给出下一步该做什么。
    ///
    /// 对应 `InputTipWindow.ahk:28-39`。
    ///
    /// # 参数
    ///
    /// - `text`：要写入的内容。**空串表示「不改文本」**（`:30`）
    /// - `addition`：`true` 追加到尾部，`false` 整体替换（`:31-35`）
    /// - `mouse`：当前鼠标屏幕坐标（对应 `:43` 的 `GetPosRelativeScreen`）
    /// - `screen`：主屏尺寸；传 `Size::new(0,0)` 表示取不到，此时不夹紧
    ///
    /// # 为什么必须传鼠标位置
    ///
    /// 见模块文档最后一段：`Show` 与 `ShowWindow` 在 AHK 里不可分离。
    /// 让 `show` 只返回尺寸，会把「忘调 reposition ⇒ 窗口跳到左上角」
    /// 变成一个无人察觉的 bug。
    ///
    /// # 错误
    ///
    /// 文本为空时返回 [`TipError::EmptyText`]。
    ///
    /// # 🔴 为什么空文本是错误而不是「静默不动」
    ///
    /// AHK 的 `Show("")` 是合法的：不改文本，只重定位（`:38` 仍会调用
    /// `ShowWindow`）。但一个**永远为空**的窗口没有任何意义 —— 它只会
    /// 在鼠标旁边闪一块空白小窗。
    ///
    /// 所以区分两种情况：
    ///
    /// - 文本已空时又给空串 ⇒ 拒绝（调用方传错了参数）
    /// - 已有非空文本，再给空串 ⇒ 视为「仅重定位」（AHK 的真实用法）
    ///
    /// # 例子
    ///
    /// ```text
    /// show("a", true)   -> Show, text = "a"
    /// show("", true)    -> Show, text = "a"（不变）
    /// show("b", false)  -> Show, text = "b"
    /// ```
    pub fn show(
        &mut self,
        text: &str,
        addition: bool,
        mouse: Point,
        screen: Size,
    ) -> Result<TipAction, TipError> {
        let new_text = if text.is_empty() {
            if self.text.is_empty() {
                // 🔴 空 + 空：没有任何可显示的内容，不能弹出一个空窗
                return Err(TipError::EmptyText);
            }
            // 空串 = 不改文本，只重定位（AHK :30 的 if (text != "") 分支跳过）
            self.text.clone()
        } else if addition {
            // AHK :32 —— this.data := this.data text
            let mut s = self.text.clone();
            s.push_str(text);
            s
        } else {
            // AHK :34 —— this.data := text
            text.to_string()
        };

        self.text = new_text;
        self.shown = true;
        Ok(TipAction::Show(
            self.config.place_near(&self.text, mouse, screen),
        ))
    }

    /// 删掉最后一个字符并重绘。
    ///
    /// 对应 `InputTipWindow.ahk:50-54`。
    ///
    /// # 参数
    ///
    /// `mouse` / `screen` 同 [`TipState::show`]：AHK 的 `:53` 也调
    /// `ShowWindow`，所以必须能定位。
    ///
    /// # 返回
    ///
    /// - `None`：文本已空且窗口未显示，无事可做
    /// - `Some(TipAction::Show(..))`：还有内容，重绘
    /// - `Some(TipAction::Hide)`：删到空了，收窗
    ///
    /// # 🔴 为什么删到空要 Hide 而不是显示空窗
    ///
    /// AHK 原实现会继续 `Show` 一个只剩内边距的小方块（`:52-53`）。
    /// 那是个 1~2px 的空窗残点，看起来像屏幕脏了。这里改为收窗。
    ///
    /// # 🔴 空串上调用不能 panic
    ///
    /// `SubStr("", 1, -1)` 返回空串（`:51` 原注释明确说了这点）。
    /// 这里用 `pop()` 天然安全 —— 空 `String` 上 `pop()` 返回 `None`。
    pub fn backspace(&mut self, mouse: Point, screen: Size) -> Option<TipAction> {
        if self.text.is_empty() {
            // 防御分支：正常路径不可达（show 拒绝空文本，删到空会立刻 shown=false）。
            // 保留是因为「空文本 + 已显示」在将来若被别的路径造出来，
            // 继续 Show 一个空窗比直接收窗更糟。
            return if self.shown {
                self.shown = false;
                Some(TipAction::Hide)
            } else {
                None
            };
        }

        self.text.pop();

        if self.text.is_empty() {
            self.shown = false;
            return Some(TipAction::Hide);
        }

        // 🔴 与 AHK :53 一致：退格无条件重新显示。
        //    隐藏状态下退格会让窗口重现 —— 这是原实现的行为，测试钉住了它。
        self.shown = true;
        Some(TipAction::Show(
            self.config.place_near(&self.text, mouse, screen),
        ))
    }

    /// 隐藏窗口。对应 `InputTipWindow.ahk:56-58`。
    ///
    /// # 为什么重复调用无害
    ///
    /// AHK 的 `Gui.Hide()` 对已隐藏的窗口是空操作。这里也保持幂等 ——
    /// 调用方不需要自己判 `is_shown()`。
    pub fn hide(&mut self) -> TipAction {
        self.shown = false;
        TipAction::Hide
    }

    /// 重定位到鼠标附近（文本不变）。
    ///
    /// 未显示时返回 `None` —— 一个隐藏的窗口没有「位置」可言，
    /// 给它算位置只会让调用方以为窗口还在。
    pub fn reposition(&mut self, mouse: Point, screen: Size) -> Option<TipAction> {
        if !self.shown {
            return None;
        }
        Some(TipAction::Reposition(
            self.config.place_near(&self.text, mouse, screen),
        ))
    }
}

impl TipConfig {
    /// 按文本长度估算窗口尺寸（`AutoSize` 的等效计算）。
    ///
    /// # 公式
    ///
    /// ```text
    /// 宽 = max(最长行的宽 + chrome, 最小宽 + chrome)
    /// 高 = 行数 * 字号 + chrome_y
    /// chrome = 2*内边距 + 2*边框
    /// ```
    ///
    /// # 🔴 必须按行拆分（Round 68 修）
    ///
    /// 第一版把全部字符累加成宽度、高度只算一行，结果多行文本被算成
    /// 一个**超宽的单行窗口**：`FuzzyStrategy` 显示的 3 行候选里，
    /// 只有第一行能看见，其余被裁掉。
    ///
    /// 根因是我按「AHK 的 `AutoSize` 也是这么算的」推断 —— 但 AHK 的 `AutoSize`
    /// 让 **GUI 控件自己撑开**，多行文本控件会自己换行撑高。手写估算必须自己拆行。
    /// 这是「照抄公式」与「照抄行为」的差别。
    ///
    /// # 为什么行高用字号而不是字号*1.2
    ///
    /// 用 `字号 * 1.2` 会让窗口比文本高一截 —— 视觉上文字浮在中间偏上。
    /// 用字号本身与 `DT_VCENTER` 的居中绘制一致。
    ///
    /// 🔴 全部用 `saturating_*`：文本来自用户输入，长度理论上无上限。
    /// 普通 `+` 在 debug 构建里会 panic，在 release 里静默回绕成
    /// 一个极小的宽度 —— 两种都不能接受。
    pub fn estimate_window_size(&self, text: &str) -> Size {
        // 按行拆分：宽度取**最长行**，高度按**行数**累加。
        // 空串算 1 行（否则高度是 0，窗口不可见）。
        let mut text_w: u32 = 0;
        let mut lines: u32 = 1;
        let mut line_w: u32 = 0;
        for ch in text.chars() {
            if ch == '\n' {
                text_w = text_w.max(line_w);
                line_w = 0;
                lines = lines.saturating_add(1);
            } else {
                line_w = line_w.saturating_add(self.advance(ch));
            }
        }
        text_w = text_w.max(line_w);
        self.window_size_from_measured(text_w, lines)
    }

    /// 按**实测的**最长行像素宽与行数构造窗口尺寸。
    ///
    /// # 为什么需要它
    ///
    /// [`advance`](Self::advance) 只是字符估算：ASCII 按 6px、非 ASCII 按
    /// 12px。实际绘制字体 Microsoft YaHei UI 16px 的汉字约 16px，长中文单行
    /// 会被估算成偏窄的窗口，`DrawTextW` 在窄矩形里直接裁掉右侧文字（无省略号）。
    /// 渲染层用 GDI 实测出最长行宽后调用本函数，chrome / 最小宽 / 行高的口径
    /// 与 [`estimate_window_size`](Self::estimate_window_size) 完全一致。
    ///
    /// `lines` 为 0 时按 1 行算（与空文本口径一致）。
    pub fn window_size_from_measured(&self, max_line_width: u32, lines: u32) -> Size {
        let chrome_x = self
            .margin_x
            .saturating_mul(2)
            .saturating_add(self.border.saturating_mul(2));
        let chrome_y = self
            .margin_y
            .saturating_mul(2)
            .saturating_add(self.border.saturating_mul(2));

        // 🔴 最小宽度必须**含 chrome**。
        //    写成 `min_w = chars * advance`（不含 chrome）会让空文本比
        //    23 个空格窄 6px —— 首次 Show 时窗口会突然变宽 6px，视觉上是
        //    「小窗跳了一下」。由 preset_spaces_do_not_change_the_initial_width
        //    这个测试钉住。
        let min_w = self
            .min_width_chars
            .saturating_mul(self.ascii_advance)
            .saturating_add(chrome_x);

        Size::new(
            max_line_width.saturating_add(chrome_x).max(min_w),
            self.line_height
                .saturating_mul(lines.max(1))
                .saturating_add(chrome_y),
        )
    }

    /// 把想要的尺寸夹进屏幕。
    ///
    /// # 为什么需要
    ///
    /// 用户可以在命令框里粘贴一整段文本。不夹的话窗口宽度会超过屏幕，
    /// 右半边永远看不见 —— 而提示窗没有滚动条。
    ///
    /// 屏幕尺寸为 0 时（取不到）原样返回，不做任何限制。
    pub fn clamp_size(&self, desired: Size, screen: Size) -> Size {
        if screen.is_empty() {
            return desired;
        }
        Size::new(desired.w.min(screen.w), desired.h.min(screen.h))
    }

    /// 计算提示窗应该出现在哪里（相对鼠标 + 屏幕内夹紧）。
    ///
    /// 对应 `InputTipWindow.ahk:43-46`：
    ///
    /// ```text
    /// GetPosRelativeScreen(&xpos, &ypos, "Mouse")   ; 鼠标屏幕坐标
    /// xpos += this.offsetX
    /// ypos += this.offsetY
    /// this.gui.Show("... x" xpos " y" ypos)
    /// ```
    ///
    /// # 与 AHK 的差异：加上了屏幕内夹紧
    ///
    /// AHK 原实现**不夹紧**。鼠标贴到屏幕右下角时，`xpos+9` 会让窗口
    /// 大半跑到屏幕外 —— 用户看不见刚敲的字，而提示窗存在的唯一目的
    /// 就是让用户看见。
    ///
    /// 这是有意修正，不是遗漏。已登记：`docs/CONTRACTS.md` §6.1（ST-05）。
    ///
    /// 🔴 2026-11-30 补记：此前只在代码注释里说明，`CONTRACTS.md` 里查不到 ——
    /// 而本项目的纪律是「偏离必须有登记」。代码注释不算登记，因为查不到。
    ///
    /// # 夹紧规则
    ///
    /// ```text
    /// x = clamp(mouse.x + offset_x, offset_x, screen.w - win.w)
    /// ```
    ///
    /// - 下界用 `offset_x` 而不是 0：保持「箭头不遮挡首字」这个设计
    /// - 上界用 `screen.w - win.w`：整个窗口必须在屏内
    /// - 窗口比屏幕还宽时，上界小于下界 ⇒ 取 `offset_x`（贴左边，
    ///   右边被截 —— 总比看不见开头好）
    pub fn place_near(&self, text: &str, mouse: Point, screen: Size) -> TipPosition {
        let win = nonzero(self.estimate_window_size(text));

        let (w, h) = if screen.is_empty() {
            (win.w, win.h)
        } else {
            (win.w.min(screen.w), win.h.min(screen.h))
        };

        // 屏幕尺寸取不到时不夹紧，只做偏移（与 AHK 行为一致）
        let (x, y) = if screen.is_empty() {
            (
                mouse.x.saturating_add(self.offset_x),
                mouse.y.saturating_add(self.offset_y),
            )
        } else {
            (
                clamp_axis(
                    mouse.x.saturating_add(self.offset_x),
                    self.offset_x,
                    screen.w,
                    w,
                ),
                clamp_axis(
                    mouse.y.saturating_add(self.offset_y),
                    self.offset_y,
                    screen.h,
                    h,
                ),
            )
        };

        TipPosition::new(x, y, w, h)
    }

    /// 用实测尺寸替换已算好的位置里的窗口尺寸，并重新夹进屏幕。
    ///
    /// # 为什么需要它
    ///
    /// [`place_near`](Self::place_near) 用字符估算算尺寸；渲染层拿到真实字体
    /// 测量结果后通常更宽（汉字实测约 16px，估算只有 12px）。只改 `w/h`
    /// 不重夹紧会让右边缘越出屏幕；这里保留原来的锚点 `pos.x/y`（未被边界
    /// 夹紧时位置不变），只按新尺寸重新做与 `place_near` 相同的屏幕夹紧。
    /// 窗口比屏幕还大时与 `place_near` 同口径：贴 `offset` 放，超出部分由
    /// 屏幕边界自然裁掉。
    pub fn fit_position(&self, pos: TipPosition, win: Size, screen: Size) -> TipPosition {
        let win = nonzero(win);
        if screen.is_empty() {
            return TipPosition::new(pos.x, pos.y, win.w, win.h);
        }
        let w = win.w.min(screen.w);
        let h = win.h.min(screen.h);
        TipPosition::new(
            clamp_axis(pos.x, self.offset_x, screen.w, w),
            clamp_axis(pos.y, self.offset_y, screen.h, h),
            w,
            h,
        )
    }
}

/// 把一条轴上的坐标夹进屏幕。
///
/// `low` 是设计上的最小偏移（不是 0），`avail` 是屏幕尺寸，`extent` 是窗口尺寸。
fn clamp_axis(raw: i32, low: i32, avail: u32, extent: u32) -> i32 {
    let high = avail as i32 - extent as i32;
    if high < low {
        // 窗口比可用空间还大：贴着 low 放，超出部分自然被截
        low
    } else {
        raw.clamp(low, high)
    }
}

/// 保证尺寸至少 1x1。
///
/// `CreateWindowEx` 接受 0 尺寸窗口，但那个窗口**永远不可见**且不产生
/// `WM_PAINT` —— 表现为「调了 Show 却什么都没出现」，且没有任何报错。
fn nonzero(s: Size) -> Size {
    Size::new(s.w.max(1), s.h.max(1))
}

/// 一次状态变更后，渲染器该执行的**意图**。
///
/// # 为什么要返回意图而不是直接调 Win32
///
/// 状态机只描述「应该发生什么」，由 [`TipRenderer`] 决定怎么做。
/// 这样测试可以断言意图序列，而不需要真实窗口。
///
/// 对应 AHK 里 `ShowWindow()` / `gui.Hide()` 两个副作用点。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TipAction {
    /// 显示（或更新）窗口。坐标永远真实（见模块文档最后一段）。
    Show(TipPosition),
    /// 仅移动，不重绘文本。
    Reposition(TipPosition),
    /// 隐藏。
    Hide,
}

/// 状态机拒绝执行的请求。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TipError {
    /// 没有任何可显示的文本。
    EmptyText,
}

impl fmt::Display for TipError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyText => write!(f, "提示窗没有可显示的文本"),
        }
    }
}

impl std::error::Error for TipError {}

/// 提示窗渲染器：把 [`TipAction`] 落到真实窗口上。
///
/// # 为什么是 trait
///
/// 这是本模块**唯一**需要 Win32 的地方。抽成 trait 后：
///
/// - 纯逻辑测试用 mock 实现，任何平台可跑
/// - Windows 实现留在引擎侧，`kf-core` 不引入 `Win32_UI_WindowsAndMessaging`
///   feature（`Cargo.toml` 目前没有，本模块也不该为了它去加）
///
/// # 实现者需要保证的事
///
/// 1. 窗口创建**一次**，之后复用 —— 每次 `Show` 都重建窗口会让
///    提示窗闪烁，并且抢走 Z 序
/// 2. `Show`/`Reposition` 必须**不激活窗口**（`SW_SHOWNOACTIVATE`）。
///    激活会把焦点从命令框抢走，用户的下一个按键就打不进去了
/// 3. 置顶必须每次 `Show` 后重新确认（AHK 在 `:47` 也这么做了）——
///    新出现的全屏窗口会把自己的 Z 序排到最前
/// 4. DWM 阴影失败必须**静默降级**（`InputTipWindow.ahk:64-66`），
///    不能因为拿不到阴影就不显示提示窗
pub trait TipRenderer {
    /// 显示（必要时创建）窗口，按 `pos` 定位并绘制 `text`。
    fn show(&mut self, pos: TipPosition, text: &str);
    /// 仅移动窗口。
    fn reposition(&mut self, pos: TipPosition);
    /// 隐藏窗口。
    fn hide(&mut self);
}

/// 把状态机产出的意图交给渲染器。
///
/// # 为什么单独一个函数
///
/// 状态机与渲染器的接缝只有这一处。真实引擎与测试都走同一条路径，
/// 不会出现「测试测的分发逻辑和生产用的不是同一份」。
///
/// # 参数
///
/// - `text`：`TipAction::Show` 时要绘制的文本。状态机产出的
///   [`TipPosition`] 不含文本，所以由调用方从 [`TipState::text`] 取。
///   传 `""` 表示只有位置、不重绘（`Reposition`/`Hide` 用不到）。
pub fn apply<R: TipRenderer>(renderer: &mut R, action: &TipAction, text: &str) {
    match action {
        TipAction::Show(pos) => renderer.show(*pos, text),
        TipAction::Reposition(pos) => renderer.reposition(*pos),
        TipAction::Hide => renderer.hide(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一台 1920x1200 的屏幕（本机实测分辨率）。
    fn screen() -> Size {
        Size::new(1920, 1200)
    }

    /// 屏幕正中偏上的一点，远离所有边界。
    fn mouse() -> Point {
        Point::new(100, 200)
    }

    // ── 默认值：必须与 AHK 逐项一致 ──

    /// 🔴 退格必须真的让文本变短。
    ///
    /// 这条是补的：34 个测试里没有一条断言「退格后 text 长度减 1」。
    /// 变异「self.text.pop() -> let _ = self.text.pop()」最初**存活**过。
    ///
    /// 根因：其他测试只检查返回的 TipAction 与 shown 标志，没检查内容本身。
    /// 🔴 多行文本的高度必须按行数增长。
    ///
    /// 这条是补的：原实现高度恒为「一行」，多行候选只有第一行可见。
    /// 变异「去掉 lines 累乘」会变红。
    /// 🔴 行高必须大于字号（Round 68 实测）。
    ///
    /// 若两者相等，`DrawTextW` 的实际行距（21px）会超过估算（16px），
    /// 多行文本的最后一行被裁。
    #[test]
    fn line_height_exceeds_font_size() {
        let c = TipConfig::from_ahk_defaults();
        assert!(
            c.line_height > c.font_size,
            "行高 {} 应大于字号 {}",
            c.line_height,
            c.font_size
        );
        // 实测值：12pt Microsoft YaHei UI = 21px 行高
        assert_eq!(c.line_height, 21, "实测 Font.Height = 21px");
    }

    #[test]
    fn multiline_text_grows_height_by_line_count() {
        let c = TipConfig::from_ahk_defaults();
        let one = c.estimate_window_size("a");
        let three = c.estimate_window_size("a\nb\nc");
        assert!(
            three.h > one.h,
            "3 行应比 1 行高，实际 {} vs {}",
            three.h,
            one.h
        );
        // 高度差应正好是 2 个字号（多出 2 行）
        assert_eq!(three.h - one.h, c.line_height * 2);
    }

    /// 🔴 多行文本的宽度取最长行，不是全部字符之和。
    ///
    /// 原实现把所有行拼在一起算宽，3 行 1 字符会得到「3 字符宽」的窗口。
    #[test]
    fn multiline_width_uses_longest_line_not_sum() {
        let c = TipConfig::from_ahk_defaults();
        let a = c.estimate_window_size("a");
        let triple = c.estimate_window_size("a\na\na");
        assert_eq!(a.w, triple.w, "三行各 1 字符，宽度应与单行 1 字符相同");
    }

    /// 最长行决定宽度（不是第一行，也不是最后一行）。
    ///
    /// 🔴 必须用**超过最小宽度**的文本才测得出差异：
    ///    `min_width_chars`（默认 23 字符）会把短文本的宽度撑到同一个值，
    ///    12 个字符的行与 1 个字符的行算出**完全相同**的宽度。
    ///    第一版测试就栽在这里 —— 它断言 12 字符行更宽，实际两者都是最小宽。
    #[test]
    fn width_follows_the_longest_line() {
        let c = TipConfig::from_ahk_defaults();
        // 30 个字符，远超 min_width_chars=23
        let long = "x".repeat(30);
        let short = c.estimate_window_size("a");
        let long_mid = c.estimate_window_size(&format!("a\n{long}\na"));
        assert!(
            long_mid.w > short.w,
            "超长行应撑宽窗口：{} vs {}",
            long_mid.w,
            short.w
        );
    }

    /// 短行差异被最小宽度吸收 —— 这是有意的，不是缺陷。
    #[test]
    fn short_lines_are_absorbed_by_min_width() {
        let c = TipConfig::from_ahk_defaults();
        let one = c.estimate_window_size("a");
        let twelve = c.estimate_window_size("a\nbbbbbbbbbbbb\na");
        assert_eq!(one.w, twelve.w, "12 字符仍在最小宽度内，两者应等宽");
    }

    /// 空文本算 1 行，高度不能是 0。
    #[test]
    fn empty_text_still_has_one_line_of_height() {
        let c = TipConfig::from_ahk_defaults();
        let s = c.estimate_window_size("");
        assert!(s.h >= c.line_height, "空文本高度至少一个行高，实际 {}", s.h);
    }

    #[test]
    fn backspace_actually_removes_last_char() {
        let mut st = TipState::new();
        st.show("abc", false, Point::new(0, 0), Size::new(1920, 1080))
            .expect("非空文本应成功");
        assert_eq!(st.text(), "abc");

        st.backspace(Point::new(0, 0), Size::new(1920, 1080));
        assert_eq!(st.text(), "ab", "退格必须删掉最后一个字符");

        st.backspace(Point::new(0, 0), Size::new(1920, 1080));
        assert_eq!(st.text(), "a");
    }

    /// 退格删中文时按字符（不是按字节）删。
    ///
    /// `String::pop()` 删的是 char，UTF-8 多字节安全。若换成按字节截断，
    /// 中文会被切成半个字符（invalid UTF-8 或乱码）。
    #[test]
    fn backspace_removes_whole_cjk_char() {
        let mut st = TipState::new();
        st.show("中文", false, Point::new(0, 0), Size::new(1920, 1080))
            .expect("非空文本应成功");
        st.backspace(Point::new(0, 0), Size::new(1920, 1080));
        assert_eq!(st.text(), "中", "必须整字删除，不能切半个");
    }

    #[test]
    fn ahk_defaults_are_preserved_exactly() {
        // 逐个点名断言，不用 TipConfig::default() == from_ahk_defaults()
        // 这种自反断言 —— 那样改坏默认值也测不出。
        let c = TipConfig::from_ahk_defaults();
        // AHK 的 12 是磅值，换算成像素是 16（96 DPI）
        assert_eq!(c.font_size, 16, "InputTipWindow.ahk:8 s12 → 12pt = 16px");
        assert_eq!(c.margin_x, 2, ":8 marginX := 2");
        assert_eq!(c.margin_y, 2, ":8 marginY := 2");
        assert_eq!(c.offset_x, 9, ":8 offsetX := 9");
        assert_eq!(c.offset_y, 7, ":8 offsetY := 7");
        assert_eq!(FONT_FAMILY, "Microsoft YaHei UI", ":19");
        assert!(c.dwm_composition_required);
    }

    #[test]
    fn default_text_is_exactly_23_spaces() {
        // 🔴 23 是 AHK 手写的（:8）。改它会连带改变窗口初始宽度，
        //    所以这里同时钉住字符数和「全是空格」。
        assert_eq!(DEFAULT_TEXT_SPACES.chars().count(), 23);
        assert!(
            DEFAULT_TEXT_SPACES.chars().all(|c| c == ' '),
            "必须是纯空格，不能混入制表符或全角空格"
        );
        // 最小宽度按字符数配置，必须与预置文本一致，否则首帧就会跳变
        assert_eq!(
            TipConfig::from_ahk_defaults().min_width_chars,
            23,
            "min_width_chars 必须等于预置空格数"
        );
    }

    #[test]
    fn new_state_starts_unshown_with_default_text() {
        let s = TipState::new();
        assert!(!s.is_shown());
        assert_eq!(s.text(), DEFAULT_TEXT_SPACES);
    }

    // ── show：三条分支 ──

    #[test]
    fn show_with_addition_appends_to_existing_text() {
        // AHK :32 —— this.data := this.data text
        let mut s = TipState::new();
        let _ = s.show("a", true, mouse(), screen()).unwrap();
        let _ = s.show("bc", true, mouse(), screen()).unwrap();
        assert_eq!(s.text(), "                       abc");
        assert!(s.is_shown());
    }

    #[test]
    fn show_without_addition_replaces_text() {
        // AHK :34 —— this.data := text
        let mut s = TipState::new();
        let _ = s.show("a", true, mouse(), screen()).unwrap();
        let _ = s.show("bc", false, mouse(), screen()).unwrap();
        assert_eq!(s.text(), "bc", "替换必须丢掉旧文本，包括预置空格");
    }

    #[test]
    fn show_with_empty_text_keeps_existing_text() {
        // 🔴 AHK :30 的 if (text != "") 跳过赋值，但 :38 仍然 ShowWindow。
        //    这是真实用法：文本没变，只是跟着鼠标重新定位。
        let mut s = TipState::new();
        let _ = s.show("hello", false, mouse(), screen()).unwrap();
        let act = s
            .show("", true, mouse(), screen())
            .expect("已有文本时，空串应视为仅重定位");
        assert_eq!(s.text(), "hello");
        let TipAction::Show(pos) = act else {
            panic!("空串也应产出 Show 意图（AHK :38 无条件调用）");
        };
        assert!(pos.w > 0);
    }

    #[test]
    fn show_always_carries_real_coordinates_not_zero() {
        // 🔴 这条测试防的是「窗口跳到屏幕左上角」：
        //    曾经的实现返回 x/y = 0，让调用方自己再调 reposition。
        //    一旦调用方忘了，窗口就贴到 (0,0)。
        let mut s = TipState::new();
        let act = s.show("a", false, mouse(), screen()).unwrap();
        let TipAction::Show(pos) = act else {
            panic!("应为 Show");
        };
        let c = TipConfig::from_ahk_defaults();
        assert_eq!(pos.x, mouse().x + c.offset_x, "必须应用鼠标偏移");
        assert_eq!(pos.y, mouse().y + c.offset_y);
        assert_ne!((pos.x, pos.y), (0, 0), "绝不能是零坐标");
    }

    #[test]
    fn show_on_empty_state_with_empty_text_is_rejected() {
        // 🔴 空 + 空：没有任何内容可显示，不能弹出一个空方块
        let mut s = TipState::new();
        let _ = s.show("x", false, mouse(), screen()).unwrap();
        let _ = s.backspace(mouse(), screen());
        assert_eq!(s.text(), "");
        assert_eq!(
            s.show("", true, mouse(), screen()),
            Err(TipError::EmptyText)
        );
        assert_eq!(
            s.show("", false, mouse(), screen()),
            Err(TipError::EmptyText)
        );
    }

    #[test]
    fn show_rejects_empty_only_when_text_is_empty_not_on_first_call() {
        // 对照：新建状态有 23 个空格，所以首次传空串**不是**错误
        // （AHK 里 data 初始就有 23 个空格，if (text != "") 跳过但不会崩）
        let mut s = TipState::new();
        assert!(
            s.show("", true, mouse(), screen()).is_ok(),
            "预置空格使首次空串调用合法"
        );
        assert_eq!(s.text(), DEFAULT_TEXT_SPACES, "文本不该被改动");
    }

    #[test]
    fn error_display_is_chinese_and_non_empty() {
        // 错误要能被日志直接读，不能是空的 Debug 串
        let msg = TipError::EmptyText.to_string();
        assert!(!msg.is_empty());
        assert!(msg.contains("文本"), "实际: {msg}");
    }

    // ── backspace：空串边界 ──

    #[test]
    fn backspace_removes_exactly_one_char() {
        let mut s = TipState::new();
        let _ = s.show("abc", false, mouse(), screen()).unwrap();
        let act = s.backspace(mouse(), screen());
        assert_eq!(s.text(), "ab");
        assert!(matches!(act, Some(TipAction::Show(_))));
    }

    #[test]
    fn backspace_on_empty_text_does_not_panic() {
        // 🔴 AHK :51 原注释：SubStr("", 1, -1) 不报错。
        //    Rust 侧若用 &s[..len-1] 会在空串上 panic —— 这里钉住不 panic。
        let mut s = TipState::new();
        let _ = s.show("x", false, mouse(), screen()).unwrap();
        let _ = s.backspace(mouse(), screen()); // -> 空
        assert_eq!(s.text(), "");
        // 再按：不能 panic
        let act = s.backspace(mouse(), screen());
        assert_eq!(act, None, "空且未显示时无事可做");
        assert!(!s.is_shown());
    }

    #[test]
    fn backspace_to_empty_hides_instead_of_showing_a_blank_box() {
        // 与 AHK 的有意差异：删到空就收窗，不留一个 1~2px 的空窗残点
        let mut s = TipState::new();
        let _ = s.show("a", false, mouse(), screen()).unwrap();
        assert!(s.is_shown());
        let act = s.backspace(mouse(), screen());
        assert_eq!(act, Some(TipAction::Hide));
        assert!(!s.is_shown());
    }

    #[test]
    fn backspace_on_hidden_nonempty_state_still_redraws() {
        // 🔴 AHK :52-53 无条件 ShowWindow —— 隐藏状态下退格会让窗口重现。
        //    这里保持同样行为，但测试明确记录这一点。
        let mut s = TipState::new();
        let _ = s.show("ab", false, mouse(), screen()).unwrap();
        let _ = s.hide();
        assert!(!s.is_shown());
        let act = s.backspace(mouse(), screen());
        assert_eq!(s.text(), "a");
        assert!(
            matches!(act, Some(TipAction::Show(_))),
            "与 AHK 一致：退格会重新显示"
        );
        assert!(s.is_shown());
    }

    #[test]
    fn backspace_on_empty_hidden_state_returns_none() {
        // 已空 + 未显示：无事可做
        let mut s = TipState::new();
        let _ = s.show("a", false, mouse(), screen()).unwrap();
        let _ = s.backspace(mouse(), screen()); // 删到空 -> Hide
        assert!(!s.is_shown());
        assert_eq!(s.backspace(mouse(), screen()), None);
    }

    #[test]
    fn backspace_removes_a_whole_cjk_char_not_a_byte() {
        // 🔴 pop() 按 char 而不是 byte —— 汉字是 3 字节，按字节删会切出
        //    非法 UTF-8（Rust 里会 panic，AHK 里会显示半个乱码字）。
        let mut s = TipState::new();
        let _ = s.show("中a", false, mouse(), screen()).unwrap();
        let _ = s.backspace(mouse(), screen());
        assert_eq!(s.text(), "中", "先删 ASCII");
        let _ = s.backspace(mouse(), screen());
        assert_eq!(s.text(), "", "再删汉字，必须整字删除");
    }

    // ── 位置计算 ──

    #[test]
    fn position_applies_ahk_offset_to_mouse() {
        // AHK :44-45 —— xpos += offsetX; ypos += offsetY
        let c = TipConfig::from_ahk_defaults();
        let p = c.place_near("abc", Point::new(100, 200), screen());
        assert_eq!(p.x, 109, "100 + offsetX(9)");
        assert_eq!(p.y, 207, "200 + offsetY(7)");
    }

    #[test]
    fn position_is_clamped_inside_the_screen_at_bottom_right() {
        // 🔴 AHK 不夹紧：鼠标贴右下角时窗口大半跑出屏幕。
        //    这里必须有意修正 —— 提示窗存在的目的就是让用户看见。
        let c = TipConfig::from_ahk_defaults();
        let scr = screen();
        let p = c.place_near("abc", Point::new(1919, 1199), scr);
        assert!(
            p.right() <= scr.w as i32,
            "右边界必须 <= 屏幕宽，实际 {}",
            p.right()
        );
        assert!(
            p.bottom() <= scr.h as i32,
            "下边界必须 <= 屏幕高，实际 {}",
            p.bottom()
        );
        // 仍然保持偏移下界，不能退到 0
        assert!(p.x >= c.offset_x);
        assert!(p.y >= c.offset_y);
    }

    #[test]
    fn position_clamps_to_offset_when_window_is_wider_than_screen() {
        // 窗口比屏幕还宽：上界 < 下界。此时贴 low，让右边被截 ——
        // 总比看不见开头好。
        let c = TipConfig::from_ahk_defaults();
        let scr = screen();
        let wide: String = "x".repeat(2000); // 2000 * 6 = 12000px > 1920
        let p = c.place_near(&wide, Point::new(500, 300), scr);
        assert_eq!(p.x, c.offset_x, "窗口超宽时贴左边");
        assert_eq!(p.w, scr.w, "宽度被夹到屏幕宽");
        // 🔴 注意 right() 会略超屏幕宽：x 被钉在 offset_x 而不是 0，
        //    所以右边多出 offset_x 像素被截掉。这是夹紧规则的直接后果
        //    （见 place_near 文档第 3 条），不是 bug。
        assert_eq!(p.right(), c.offset_x + scr.w as i32);
    }

    #[test]
    fn position_without_screen_info_only_offsets() {
        // 取不到屏幕尺寸时不夹紧，只做偏移（与 AHK 行为一致）
        let c = TipConfig::from_ahk_defaults();
        let p = c.place_near("abc", Point::new(5000, 4000), Size::new(0, 0));
        assert_eq!(p.x, 5009);
        assert_eq!(p.y, 4007);
    }

    #[test]
    fn negative_mouse_coordinates_are_clamped_to_offset() {
        // 多显示器左侧/上方的副屏会给出负坐标。
        // 🔴 夹紧下界是 offset 而不是 0 —— 否则窗口会跑到主屏外。
        let c = TipConfig::from_ahk_defaults();
        let p = c.place_near("abc", Point::new(-100, -100), screen());
        assert_eq!(p.x, c.offset_x);
        assert_eq!(p.y, c.offset_y);
    }

    #[test]
    fn position_center_matches_left_plus_half_size() {
        // Center 语义的显式换算（见 TipPosition::center 的文档）
        let p = TipPosition::new(100, 200, 40, 20);
        assert_eq!(p.center(), Point::new(120, 210));
        assert_eq!(p.right(), 140);
        assert_eq!(p.bottom(), 220);
    }

    // ── 尺寸估算 ──

    #[test]
    fn size_has_a_minimum_width_from_the_preset_spaces() {
        // 空文本也要有最小宽度，否则窗口会缩成一条线
        let c = TipConfig::from_ahk_defaults();
        let s = c.estimate_window_size("");
        let min = c.min_width_chars * c.ascii_advance + c.margin_x * 2 + c.border * 2;
        assert_eq!(s.w, min, "空文本宽度 = 最小宽度");
        assert!(s.w > 0 && s.h > 0);
    }

    #[test]
    fn preset_spaces_do_not_change_the_initial_width() {
        // 🔴 首帧不跳变：预置 23 个空格的宽度必须**正好等于**最小宽度。
        //    若最小宽漏算 chrome，两者差 6px —— 第一次 Show 会突然变宽。
        let c = TipConfig::from_ahk_defaults();
        assert_eq!(
            c.estimate_window_size(DEFAULT_TEXT_SPACES).w,
            c.estimate_window_size("").w,
            "预置空格与空文本必须等宽，否则首帧会跳变"
        );
    }

    #[test]
    fn size_grows_with_text_and_cjk_counts_double() {
        let c = TipConfig::from_ahk_defaults();
        // 🔴 样本用 repeat 生成，不要手写一串汉字。
        //    手写时我连续数错三次（写成 15 个、11 个），而失败信息看着像
        //    「字体 1:2 算错了」，排查方向完全被带偏。
        let ascii_text = "a".repeat(26); // 26*6  = 156
        let cjk_text = "中".repeat(13); // 13*12 = 156
        assert_eq!(ascii_text.chars().count(), 26);
        assert_eq!(cjk_text.chars().count(), 13);
        let ascii = c.estimate_window_size(&ascii_text);
        let cjk = c.estimate_window_size(&cjk_text);
        assert_eq!(
            ascii.w, cjk.w,
            "26 个 ASCII 与 13 个汉字必须等宽（字体 1:2）"
        );
        assert!(ascii.w > c.estimate_window_size("").w, "长文本必须更宽");
    }

    #[test]
    fn height_ignores_text_length_within_one_line() {
        // 单行文本：长度不影响高度，只由**行高** + 内边距决定。
        //
        // 🔴 原断言用的是 `font_size`，而 font_size(16) 是 em size，
        //    不是行高(21)。两者混用正是「第三行被裁」的根因，Round 68 改正。
        let c = TipConfig::from_ahk_defaults();
        let a = c.estimate_window_size("a");
        let b = c.estimate_window_size(&"a".repeat(500));
        assert_eq!(a.h, b.h, "同一行内，高度与文本长度无关");
        assert_eq!(a.h, c.line_height + c.margin_y * 2 + c.border * 2);
    }

    #[test]
    fn clamp_size_never_exceeds_the_screen() {
        let c = TipConfig::from_ahk_defaults();
        let clamped = c.clamp_size(Size::new(5000, 4000), screen());
        assert_eq!(clamped, Size::new(1920, 1200));
        // 小窗口原样返回
        assert_eq!(
            c.clamp_size(Size::new(100, 30), screen()),
            Size::new(100, 30)
        );
        // 屏幕尺寸未知时不限制
        assert_eq!(
            c.clamp_size(Size::new(5000, 4000), Size::new(0, 0)),
            Size::new(5000, 4000)
        );
    }

    #[test]
    fn huge_text_does_not_overflow_width() {
        // 🔴 饱和加法：文本长度无上限，普通 + 在 debug 下 panic。
        //
        // 用「把步进宽度撑到 u32::MAX/2+1」而不是「造一个 7 亿字符的字符串」
        // 来触发溢出 —— 后者要占 700MB 内存，跑得慢还可能 OOM。
        let mut c = TipConfig::from_ahk_defaults();
        c.ascii_advance = u32::MAX / 2 + 1;
        // 🔴 必须同时把 min_width_chars 调小：默认 23 乘以巨大的 advance
        //    本身就会饱和，那样「单字符不饱和」的对照永远不成立。
        c.min_width_chars = 1;
        let s = c.estimate_window_size("ab");
        assert_eq!(s.w, u32::MAX, "溢出必须饱和，不能回绕成小值");

        // 对照：同样配置下一个字符不溢出
        let one = c.estimate_window_size("a");
        assert!(one.w < u32::MAX, "单字符不该饱和");
    }

    #[test]
    fn zero_size_window_is_forced_to_at_least_one_pixel() {
        // CreateWindowEx 接受 0 尺寸，但那个窗口永远不可见且不产生 WM_PAINT
        assert_eq!(nonzero(Size::new(0, 0)), Size::new(1, 1));
        assert_eq!(nonzero(Size::new(0, 50)), Size::new(1, 50));
        assert_eq!(nonzero(Size::new(7, 9)), Size::new(7, 9));
    }

    // ── 状态机：hide / reposition ──

    #[test]
    fn hide_is_idempotent() {
        let mut s = TipState::new();
        let _ = s.show("a", false, mouse(), screen()).unwrap();
        assert_eq!(s.hide(), TipAction::Hide);
        assert!(!s.is_shown());
        // 再隐藏一次不报错
        assert_eq!(s.hide(), TipAction::Hide);
        assert!(!s.is_shown());
    }

    #[test]
    fn reposition_on_hidden_window_returns_none() {
        // 隐藏的窗口没有「位置」可言
        let mut s = TipState::new();
        assert_eq!(s.reposition(Point::new(10, 10), screen()), None);
    }

    #[test]
    fn reposition_after_show_tracks_the_mouse() {
        let mut s = TipState::new();
        let _ = s.show("a", false, mouse(), screen()).unwrap();
        let act = s
            .reposition(Point::new(300, 400), screen())
            .expect("已显示");
        let TipAction::Reposition(p) = act else {
            panic!("应产出 Reposition");
        };
        let c = TipConfig::from_ahk_defaults();
        assert_eq!(p.x, 300 + c.offset_x);
        assert_eq!(p.y, 400 + c.offset_y);
        assert_eq!(s.text(), "a", "重定位不改文本");
    }

    // ── 渲染器分发 ──

    /// 记录收到的调用，供断言使用。
    #[derive(Default)]
    struct MockRenderer {
        calls: Vec<String>,
    }

    impl TipRenderer for MockRenderer {
        fn show(&mut self, pos: TipPosition, text: &str) {
            self.calls.push(format!(
                "show {}x{} @{},{} {:?}",
                pos.w, pos.h, pos.x, pos.y, text
            ));
        }
        fn reposition(&mut self, pos: TipPosition) {
            self.calls.push(format!("reposition @{},{}", pos.x, pos.y));
        }
        fn hide(&mut self) {
            self.calls.push("hide".into());
        }
    }

    #[test]
    fn apply_dispatches_each_variant_to_the_right_renderer_method() {
        // 三条分支都要走到，否则「Reposition 被当成 Show」这类错位测不出
        let mut r = MockRenderer::default();
        apply(&mut r, &TipAction::Show(TipPosition::new(1, 2, 3, 4)), "t");
        apply(
            &mut r,
            &TipAction::Reposition(TipPosition::new(5, 6, 7, 8)),
            "ignored",
        );
        apply(&mut r, &TipAction::Hide, "");
        assert_eq!(
            r.calls,
            vec![
                "show 3x4 @1,2 \"t\"".to_string(),
                "reposition @5,6".to_string(),
                "hide".to_string(),
            ]
        );
    }

    #[test]
    fn full_lifecycle_ends_hidden_and_empty() {
        // 端到端：输入 → 追加 → 退格 → 退格 → 收窗
        let mut s = TipState::new();
        let mut r = MockRenderer::default();

        let a = s.show("h", false, mouse(), screen()).unwrap();
        apply(&mut r, &a, s.text());
        let a = s.show("i", true, mouse(), screen()).unwrap();
        apply(&mut r, &a, s.text());
        assert_eq!(s.text(), "hi");

        let a = s.backspace(mouse(), screen()).unwrap();
        apply(&mut r, &a, s.text());
        let a = s.backspace(mouse(), screen()).unwrap();
        apply(&mut r, &a, s.text());

        assert_eq!(s.text(), "");
        assert!(!s.is_shown());
        assert_eq!(r.calls.last().map(String::as_str), Some("hide"));
        assert_eq!(r.calls.len(), 4, "两次显示 + 一次重绘 + 一次隐藏");
    }

    /// 实测宽度撑开窗口，chrome / 最小宽口径与估算一致。
    ///
    /// 🔴 回归钉：长中文单行在估算里按 12px/字，实测字体约 16px/字；
    /// 渲染层用实测宽调用本函数后，窗口必须明显更宽（否则 DrawTextW 裁字）。
    #[test]
    fn measured_width_grows_window_and_respects_minimum() {
        let c = TipConfig::from_ahk_defaults();
        let chrome_x = c.margin_x * 2 + c.border * 2;
        let chrome_y = c.margin_y * 2 + c.border * 2;

        // 14 个全角字符：估算 14*12+6 = 174px；实测约 14*16+6 = 230px。
        let est = c.estimate_window_size("程序在后台运行，请从托盘打开");
        let measured = c.window_size_from_measured(14 * 16, 1);
        assert_eq!(measured.w, 14 * 16 + chrome_x);
        assert!(
            measured.w > est.w,
            "实测宽必须大于字符估算：{measured:?} vs {est:?}"
        );
        assert_eq!(measured.h, c.line_height + chrome_y, "单行高度口径不变");

        // 窄于最小宽度时仍被最小宽度吸收（最小宽 = 23 个 ASCII 步进 + chrome）。
        let min_w = c.min_width_chars * c.ascii_advance + chrome_x;
        assert_eq!(c.window_size_from_measured(1, 1).w, min_w);
        assert_eq!(c.window_size_from_measured(0, 0).w, min_w);
        assert_eq!(
            c.window_size_from_measured(0, 0).h,
            c.line_height + chrome_y
        );
        // 多行高度按行数累加。
        assert_eq!(
            c.window_size_from_measured(10, 3).h,
            c.line_height * 3 + chrome_y
        );
    }

    /// 实测变宽后仍留在屏幕内：锚点在屏内时不动，贴右缘时左移。
    #[test]
    fn fit_position_expands_in_place_and_clamps_to_screen() {
        let c = TipConfig::from_ahk_defaults();
        let screen = Size::new(1920, 1080);

        // 屏幕中间：锚点不变，只换尺寸。
        let mid = c.fit_position(
            TipPosition::new(500, 400, 100, 30),
            Size::new(250, 60),
            screen,
        );
        assert_eq!(mid, TipPosition::new(500, 400, 250, 60));

        // 鼠标贴右下角，原估算窗口贴着屏边；实测变宽后必须往左/上收回。
        let near_edge = c.place_near(
            "程序在后台运行，请从托盘打开",
            Point::new(1919, 1079),
            screen,
        );
        let fitted = c.fit_position(near_edge, Size::new(400, 100), screen);
        assert_eq!(fitted.right(), 1920, "右缘不得超过屏幕");
        assert_eq!(fitted.bottom(), 1080, "下缘不得超过屏幕");
        assert_eq!(fitted.x, 1920 - 400);
        assert_eq!(fitted.y, 1080 - 100);
        assert!(fitted.x >= c.offset_x);

        // 屏幕尺寸未知（0）时不夹紧。
        let unknown = c.fit_position(
            TipPosition::new(7, 9, 1, 1),
            Size::new(250, 60),
            Size::new(0, 0),
        );
        assert_eq!(unknown, TipPosition::new(7, 9, 250, 60));

        // 窗口比屏幕还大：尺寸被屏幕钳住，位置贴最小偏移。
        let huge = c.fit_position(
            TipPosition::new(500, 400, 10, 10),
            Size::new(5000, 4000),
            screen,
        );
        assert_eq!(huge.w, 1920);
        assert_eq!(huge.h, 1080);
        assert_eq!(huge.x, c.offset_x);
        assert_eq!(huge.y, c.offset_y);
    }
}
