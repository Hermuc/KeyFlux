//! 选中动作页视图构件（无状态布局；回调由调用方注入）。
//!
//! 旧实现：`Views/SelectedActionPageView.axaml`（33KB）+ `SelectedActionPageViewModel.cs`。
//!
//! # 当前骨架（2026-12-13 定版）
//!
//! 页头（标题 + 无外框的「热键输入 / 开关 / ON-OFF」三件 + 三个入口按钮）
//! → 说明条（Sand 横幅）→ **两张聚合卡**（文本特征 / 文件后缀）。
//!
//! 每张聚合卡 = 卡头（标题 + 组数徽标 + ▸ / ✕）→ 分段控件（灰轨道，宽度随内容）
//! + 轨道外「＋」→ 详情区（行为行 / 后缀 token 行）。
//!
//! ⚠️ 2026-10-01 冷色化：本页曾「出现大量暖色」（截图实测 terracotta `#C96442` 约 1.1 万像素），
//!   现已全部换成 [`theme::ACCENT`] / `ACCENT_HOVER`（冷蓝，与 WinUI 系统强调色同族，
//!   开关的蓝不再与自绘强调色打架）。语义色（✕ 危险红 / ON 状态绿）保持不变。
//!
//! # 与旧版的结构性差异（reactor 0.100 能力约束，已记 `16/18 号`）
//! * **无 `HotkeyCapture`**：reactor `TextBox` 没有键盘事件回调（#19）。
//!   2026-12-13 起改用进程内低级键盘钩子（`platform::keyhook`）做**捕获按钮**，
//!   见 [`hotkey_strip`]；此前的手输框已废弃。
//! * **无 `WrapPanel`**：后缀 token 行按估宽手动分行（`wrap_ext_tokens`）。
//! * **无失焦事件**：后缀新增输入框的「点外侧收起」靠页面根容器的指针兜底实现。

use windows_reactor::*;

use crate::services::i18n;
use crate::services::selected_action::TypeToggle;
use crate::theme;

/// 页级输入框描边色（2026-09-23 三轮定色：Sand 与 StoneGray 之间的暖中灰；
/// 2026-10-01 随主题描边冷色化 —— 保 L* 78.81 / 对白底对比度 1.76 不变，b* +8.16 → −8.16）。
const INPUT_STROKE: Color = Color::rgb(0xbb, 0xc4, 0xd2);

/// 聚合卡外框（旧 `Border.type-card`：Ivory 面 + 淡冷边 2px + 圆角 4 + Padding 12 + 底距 8）。
pub fn type_card(body: View) -> View {
    Border::new()
        .padding(Thickness::uniform(12.0))
        .margin(Thickness::new(0.0, 0.0, 0.0, 8.0))
        .background(theme::ivory())
        .border_brush(theme::border_faint())
        .border_thickness(theme::card_border())
        .corner_radius(theme::radius_card())
        .content(body)
}

/// 页头热键区（2026-12-12 两次改）：**无外框**的「键帽 + 开关 + ON/OFF」三件横排。
///
/// # 为什么从「卡片」改成「页头一行」
///
/// 原实现是独立卡片：标题行 + 全宽输入框，占 76px 高、760px 宽。
/// 而它只承载一个按键值 —— 一个字段占一整张卡，是页面里最刺眼的浪费。
///
/// 现在收进页头右侧，与「匹配类型 / 管理行为… / 添加规则」并排：
/// 高度降到 29px（与按钮同高），宽度随内容，页面少一层卡片。
///
/// # 为什么连白框也不要（2026-12-12 第三次改）
///
/// 第二版还留着一层白色圆角 Border 把三件套在一起。用户指出「这个框里面有三个部分，
/// 把它们单独取出来，移出框」—— 那个框只是给「热键」这一个字段设的容器，却顺带圈住了
/// 开关和 ON/OFF。现在三件直接排在页头上，各自独立。
///
/// # 为什么没有 ✕ 清除按钮（2026-12-12 二次改）
///
/// 首版胶囊尾部挂了一个红 ✕ 用于清空热键。用户看截图后明确要求去掉：
/// 「不需要图片中的红色 X」。
///
/// 去掉它**不损失能力**：键帽本身就是 `TextBox`，把内容删空即等于清除热键
/// （`on_text_changed` 收到空串，与旧 ✕ 回调走同一条 `SaHotkey` 归一路径）。
/// 反而少了一个常驻的语义危险色，页头不再有红色。
///
/// 键帽样式参考 Flow Launcher 的 HotkeyControl.xaml：它把热键渲染成
/// 紧凑按键块（Padding 10 5 / CornerRadius 5），而不是文本框。
pub fn hotkey_strip<C1, C2>(
    hotkey: &str,
    enable: bool,
    capturing: bool,
    on_capture: C1,
    on_enable: C2,
) -> View
where
    C1: IntoUnitCallback,
    C2: IntoPayloadCallback<bool>,
{
    // 键帽（2026-12-12 第三次改）：**裸 TextBox，不套任何 Border**。
    //
    // 用户要求：「图1这个框的样式改成图2同款大小和颜色」（图2 = 「匹配类型」按钮）。
    //
    // # 为什么不能「Border 包 TextBox」
    //
    // 上一版是外层 Border 画底色描边、内层 TextBox 设边框 0。实测（用户截图）
    // 点一下就变成**框中框**：外层灰底一圈 + 内层白底输入框一圈，还多一条焦点蓝线。
    // 根因：WinUI TextBox 的模板在**聚焦态**用 `TextControlBackgroundFocused` /
    // `TextControlBorderThemeThicknessFocused` 覆盖控件属性 —— 我们设的 background /
    // border_thickness 只在非聚焦态生效，一聚焦内层就自己画出白底与蓝边。
    // 而 reactor 的 TextBox **不支持 `resource_overrides`**（只有 Button 支持），
    // 压不掉模板的聚焦态画刷。
    //
    // # 现在的做法
    //
    // 不套外层 Border，让 TextBox 自己当键帽：WinUI 输入框默认就是白底 + 1px 浅灰
    // 描边 + 圆角 4，与页头按钮同款；聚焦时那条蓝线是输入框应有的焦点反馈，
    // 不再叠成两层框。
    //
    // 🔴 仍用 TextBox 而不是纯文本：reactor 的 TextBox 是唯一能编辑的输入控件
    //    （没有 HotkeyCapture，#19 约束）。
    // 🔴 宽度必须显式给 TextBox：它的默认宽度会撑满可用空间，
    //    实测曾把整个胶囊顶到 300px 宽（截图对比后定位）。
    // 2026-12-13 改（待办 3）：手输框 → **捕获按钮**。
    //
    // 用户要求：「自定义按钮，按下按钮后自动检测用户按下的按键，可以是组合键，
    // 也可以是单独按键」。TextBox 做不到 —— reactor 没有键盘事件（#19），
    // 唯一能拿到「用户按了什么键」的办法是进程内的低级键盘钩子，
    // 见 `crate::platform::keyhook`。
    //
    // 按钮外观沿用上一版键帽的白底 + 1px 描边 + 圆角 4（与页头其它按钮同款）。
    let label = if capturing {
        "请按键…".to_string()
    } else if hotkey.is_empty() {
        "点击设置".to_string()
    } else {
        hotkey.to_string()
    };
    let keycap: View = Button::new()
        .vertical_alignment(VerticalAlignment::Center)
        .on_click(on_capture)
        .content(
            TextBlock::new()
                .text(label)
                .font_size(13.0)
                .foreground(theme::near_black()),
        );

    // 2026-12-12 二次改：**去掉外层白色圆角框**。
    //
    // 用户看截图后要求：「现在这个框里面有三个部分，快捷键，开关，开关提示词(ON/OFF)。
    // 把它们单独取出来，移出框，功能要不变」。
    //
    // 白框原本是给「热键」这一个字段套的容器，却同时裹住了开关与 ON/OFF 两件与之
    // 无关的控件 —— 一个框圈住三件不同性质的东西，是页面里最后一层多余的嵌套。
    // 去掉后三件直接排在页头，只剩键帽自己那层蓝底（那是键帽造型，不是容器）。
    //
    // 🔴 不设 height：固定高度会把开关压扁（实测开关变成一条线）。
    StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(8.0)
        .vertical_alignment(VerticalAlignment::Center)
        .children((
            keycap,
            crate::ui::compact_switch(enable, on_enable),
            crate::ui::on_off_indicator(enable),
        ))
}

/// Sand 说明横幅（旧 960 说明条共用造型：Sand 面 + 圆角 4 + Padding 12,8）。
pub fn hint_bar(text: &str) -> View {
    Border::new()
        .background(theme::sand())
        .corner_radius(theme::radius_panel())
        .padding(Thickness::new(12.0, 8.0, 12.0, 8.0))
        .content(
            TextBlock::new()
                .text(text.to_string())
                .font_size(13.0)
                .foreground(theme::solid(theme::DARK_SLATE))
                .text_wrapping(TextWrapping::Wrap),
        )
}

/// 页头右侧动作行：管理匹配类型（2519）/ 管理行为（1083）/ 添加映射（1105）
/// （复刻旧 `SelectedActionPageView.axaml:349-368` 页头三按钮）。
pub fn page_actions<M, B, A>(on_match_types: M, on_behaviors: B, on_add: A) -> View
where
    M: IntoUnitCallback,
    B: IntoUnitCallback,
    A: IntoUnitCallback,
{
    StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(8.0)
        .children((
            Button::new()
                .on_click(on_match_types)
                .content(TextBlock::new().text(i18n::t("2519"))),
            Button::new()
                .on_click(on_behaviors)
                .content(TextBlock::new().text(i18n::t("1083"))),
            {
                // CTA（旧「＋ 添加规则」）：强调蓝实底 + 白字 + PointerOver 提亮
                let cta_overrides = ResourceOverrides::new()
                    .set("ButtonBackground", theme::ACCENT)
                    .set("ButtonForeground", theme::WHITE)
                    .set("ButtonBorderBrush", theme::ACCENT)
                    .set("ButtonBackgroundPointerOver", theme::ACCENT_HOVER)
                    .set("ButtonForegroundPointerOver", theme::WHITE)
                    .set("ButtonBorderBrushPointerOver", theme::ACCENT_HOVER);
                let cta: View = Button::new()
                    .resource_overrides(cta_overrides)
                    .on_click(on_add)
                    .content(
                        TextBlock::new()
                            .text(format!("＋ {}", i18n::t("1105")))
                            .foreground(theme::WHITE),
                    );
                cta
            },
        ))
}

/// 聚合卡头：标题 + 组数徽标。
///
/// 2026-12-12 曾按原型加上 ▸ / ✕ 两个 22×22 小按钮；2026-12-13（待办 4）用户要求
/// 「移除上图中的这 2 个按钮」，删除改为右键分组标签触发（见 `toggles_row`），
/// 于是卡头回到「标题 + 组数」两件。
pub fn card_header(title: &str, count: usize) -> View {
    let title_block: View = StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(8.0)
        .vertical_alignment(VerticalAlignment::Center)
        .children((
            TextBlock::new()
                .text(title.to_string())
                .font_size(13.0)
                .font_weight(FontWeight::SEMI_BOLD)
                .foreground(theme::accent_solid())
                .vertical_alignment(VerticalAlignment::Center),
            Border::new()
                .background(theme::solid(theme::CHIP_SOFT))
                .corner_radius(CornerRadius::uniform(8.0))
                .padding(Thickness::new(6.0, 1.0, 6.0, 1.0))
                .vertical_alignment(VerticalAlignment::Center)
                .content(
                    TextBlock::new()
                        .text(i18n::t_fmt("2624", &[&count.to_string()]))
                        .font_size(10.5)
                        .foreground(theme::stone_gray())
                        .vertical_alignment(VerticalAlignment::Center),
                ),
        ));

    // 2026-12-13（待办 4）：**去掉卡头的 ▸ 与 ✕ 两个按钮**。
    //
    // 用户要求：「移除上图中的这 2 个按钮」，改为右键分组标签时提示是否删除。
    // 删掉后卡头只剩「标题 + 组数徽标」，右键删除的入口在分组标签上（见 `toggles_row`）。
    title_block
}

/// 方形图形小按钮（原型 `.ibtn` 22×22 / `.bctl` 24×24）。
///
/// # 为什么用 Border 而不是 Button（2026-12-12 实测）
///
/// 首版用 `Button` + `resource_overrides(ghost_button_overrides())` + `.width/.height`，
/// 部署后截图里**整个按钮不出现**（卡头右侧 ▸ ✕、行为行右侧 ↑ ↓ ✕ 全空白），
/// 而同一次改动里用 Border 承载的「＋」正常显示。
/// 结论：在固定 22/24 边长下 Button 模板不落字形，改用 `Border + on_pointer_pressed`。
fn square_icon_button<C: IntoUnitCallback>(
    glyph: &str,
    font_size: f64,
    color: Color,
    enabled: bool,
    size: f64,
    on_click: C,
) -> View {
    let on_click = on_click.into_unit_callback();
    // 禁用态置灰（与 [`crate::ui::icon_button`] 同一约定：禁用不按原色渲染，
    // 否则「看着能点、点了没反应」）。
    let glyph_color = if enabled { color } else { theme::STONE_GRAY };

    // 🔴 顺序不能反：`content()` 返回的是 `View`，一旦设了内容就再没有
    //    `on_pointer_pressed` 可用 ⇒ 必须先挂事件、最后设内容。
    let mut hit = Border::new()
        .width(size)
        .height(size)
        .corner_radius(CornerRadius::uniform(3.0))
        .vertical_alignment(VerticalAlignment::Center);
    if enabled {
        hit = hit.on_pointer_pressed(move |_info: PointerEventInfo| {
            let _accepted = on_click.call(());
        });
    }
    hit.content(
        TextBlock::new()
            .text(glyph.to_string())
            .font_size(font_size)
            .foreground(theme::solid(glyph_color))
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Center),
    )
}

/// 类型分组行：**分段控件**（灰轨道 + 白色选中段）+ 轨道外「＋」。
///
/// 宽度由外层 `Grid` 的 `Auto` 列按内容真实测量，右对齐留白；
/// 分段与「＋」都用 `Border + on_pointer_pressed` 承载点击（Button 的
/// `ControlCornerRadius` 资源覆盖实测不生效）。
pub fn toggles_row<F, C, A>(
    toggles: &[TypeToggle],
    selected_id: &str,
    mut make_callback: F,
    on_add: A,
) -> View
where
    F: FnMut(String) -> C,
    C: IntoPayloadCallback<PointerEventInfo>,
    A: IntoUnitCallback,
{
    // 2026-12-12 改：描边胶囊 → 分段控件（Segmented Control）+ 轨道外「＋」。
    //
    // # 为什么改
    //
    // 原实现是「每个分组一个描边胶囊」，散落排列。问题有三：
    //   ① 描边本身是"框感"的来源，卡片里再套一圈框，层次显脏
    //   ② 五个独立胶囊视觉上不聚拢，像五个按钮而不是"一组互斥选项"
    //   ③ 选中态与未选中态都用描边，靠填充色区分，对比不够
    //
    // 分段控件把它们装进一条灰轨道，选中项变白 —— 这是
    // iOS/macOS 与 Flow Launcher 设置页的共同做法。
    //
    // # 宽度自适应（不是均分撑满）
    //
    // 🔴 曾误用 flex:1 均分撑满整行，两字标签被拉到 180px，中间空得能跑马。
    //    「轨道要对齐」不等于「轨道要填满」——宽度 = 内容总和，右侧自然留白。
    const TRACK_PAD: f64 = 2.0;
    const ITEM_SPACING: f64 = 1.0;
    /// 轨道与「＋」之间的间距（原型 `.segwrap` gap:7px）。
    const ADD_GAP: f64 = 7.0;

    let items: Vec<(usize, View)> = toggles
        .iter()
        .enumerate()
        .map(|(index, toggle)| {
            let is_selected = toggle.id == selected_id;
            let callback = make_callback(toggle.id.clone());
            (index, build_segment(toggle, is_selected, callback))
        })
        .collect();

    // 轨道：灰底 + 圆角 5 + 内距 2。**不给 width** —— 宽度由外层 Grid 的 Auto 列测量。
    let track: View = Border::new()
        .background(theme::solid(theme::SEGMENT_TRACK))
        .corner_radius(CornerRadius::uniform(5.0))
        .padding(Thickness::uniform(TRACK_PAD))
        .vertical_alignment(VerticalAlignment::Center)
        .content(
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(ITEM_SPACING)
                .keyed_children(items),
        );

    // 轨道外「＋」（原型 `.segadd`）：26×26 / chip 底 / 圆角 4 / 强调蓝 14px 半粗。
    //
    // 它在轨道**外面**——新增的是一个与现有分组并列的新分组，不属于这组互斥选项。
    // 🔴 同样不能用 horizontal_alignment 让它自然收缩（父 StackPanel 会横向拉伸），
    //    必须显式给宽高。
    const ADD_SIZE: f64 = 26.0;
    // 🔴 IntoUnitCallback 不是 Fn：先转成 Callback<()> 才能在闭包里调。
    let on_add = on_add.into_unit_callback();
    let add: View = Border::new()
        .width(ADD_SIZE)
        .height(ADD_SIZE)
        .background(theme::solid(theme::CHIP_SOFT))
        .corner_radius(CornerRadius::uniform(4.0))
        .vertical_alignment(VerticalAlignment::Center)
        .on_pointer_pressed(move |_info: PointerEventInfo| {
            let _accepted = on_add.call(());
        })
        .content(
            TextBlock::new()
                .text("＋")
                .font_size(14.0)
                .font_weight(FontWeight::SEMI_BOLD)
                .foreground(theme::accent_solid())
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Center),
        );

    // 🔴 宽度交给 Grid 的 Auto 列**真实测量**，不做任何手写估算。
    //
    // 这里踩过两次坑，都记录在案：
    //   ① `horizontal_alignment(Left)` 无效 —— 父 StackPanel 会把子元素横向拉伸，
    //      渲染成一条通栏灰带（用户截图确认）；
    //   ② 改用 `estimate_width` 手写估算 —— 系数（ASCII 9 / 非 ASCII 17）偏大，
    //      轨道算得比内容宽，最后一项右侧留出一条空带
    //      （用户截图：「纯文本」右侧有空白. 文件后缀框同样问题）。
    //
    // `GridLength::Auto` 由 WinUI 布局引擎按内容实际测量：父容器拉伸的只是
    // Auto 列**之外**的剩余空间，轨道与「＋」本身仍贴着内容宽度排布。
    Grid::new()
        .columns([GridLength::Auto, GridLength::Auto])
        .column_spacing(ADD_GAP)
        .horizontal_alignment(HorizontalAlignment::Left)
        .children((track, Border::new().grid_column(1).content(add)))
}

/// 分段控件里的单个分段（Border 承载造型与命中）。
///
/// 选中 = 白底 + 半粗字 + 极淡投影感（用更浅的底模拟）；未选 = 透明底灰字。
fn build_segment(
    toggle: &TypeToggle,
    is_selected: bool,
    on_click: impl IntoPayloadCallback<PointerEventInfo>,
) -> View {
    let (background, foreground, weight) = if is_selected {
        (theme::WHITE, theme::NEAR_BLACK, FontWeight::SEMI_BOLD)
    } else {
        // 未选中：与轨道同色（视觉上"没有块"），只留文字
        (theme::SEGMENT_TRACK, theme::CHARCOAL, FontWeight::NORMAL)
    };

    Border::new()
        .corner_radius(CornerRadius::uniform(4.0))
        .background(theme::solid(background))
        .padding(Thickness::new(13.0, 4.0, 13.0, 4.0))
        .vertical_alignment(VerticalAlignment::Center)
        .on_pointer_pressed(on_click)
        .content(
            TextBlock::new()
                .text(toggle.label.clone())
                .font_size(12.0)
                .font_weight(weight)
                .foreground(theme::solid(foreground))
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Center),
        )
}

/// 详情面板的一行行为编辑器（配 [`row_editor`] 子卡使用），复刻旧 `EntryRowVm` 截图造型：
/// 行为名胶囊头（菜单序 + 显示名）→ `[序号方块 | 行为下拉 | ↑ | ↓ | ✕]` →
/// 无参行为显示 1013+1014 提示（有参行为显示模板框 1012）→ 工作目录框（占位 1015，全宽）。
#[allow(clippy::too_many_arguments)]
pub fn entry_row<C1, C2, C3, C4, C5, C6>(
    index: usize,
    switch_items: Vec<String>,
    switch_selected: Option<usize>,
    value: &str,
    working_dir: &str,
    is_no_value: bool,
    can_up: bool,
    can_down: bool,
    on_switch: C1,
    on_value: C2,
    on_working_dir: C3,
    on_up: C4,
    on_down: C5,
    on_remove: C6,
) -> View
where
    C1: IntoPayloadCallback<Option<usize>>,
    C2: IntoPayloadCallback<String>,
    C3: IntoPayloadCallback<String>,
    C4: IntoUnitCallback,
    C5: IntoUnitCallback,
    C6: IntoUnitCallback,
{
    let badge = entry_badge(index);
    let switch_combo = entry_switch_combo(switch_items, switch_selected, on_switch);
    let selector = entry_selector_row(
        badge,
        switch_combo,
        can_up,
        can_down,
        on_up,
        on_down,
        on_remove,
    );
    let body = entry_value_body(is_no_value, value, on_value);
    let working = entry_working_dir(working_dir, on_working_dir);

    // 2026-12-12 去嵌套：删掉 entry_pill（行为名胶囊头）。
    //
    // 它是「1 磁力链接下载」外面那圈白底描边胶囊 —— 纯装饰，与下方的
    // 行为下拉框重复表达同一件事（行为名），且是页面里第三层"框"。
    // 用户反馈"框中框太多"，这是最明显的一处。
    StackPanel::new()
        .spacing(8.0)
        .children((selector, body, working))
}

/// 序号小方块（2026-12-12 对齐原型 `.bnum`：18×18 / chip 底 / 圆角 3 / 10px 粗体）。
///
/// 此前是 26×26 + Sand 底 + 强调蓝字 —— 比原型大一号且偏暖，是卡里最抢眼的块。
/// 原型里它只是行首的一个小标号，不该抢行为名的视觉重心。
fn entry_badge(index: usize) -> View {
    Border::new()
        .width(18.0)
        .height(18.0)
        .corner_radius(CornerRadius::uniform(3.0))
        .background(theme::solid(theme::CHIP_SOFT))
        .vertical_alignment(VerticalAlignment::Center)
        .content(
            TextBlock::new()
                .text((index + 1).to_string())
                .font_size(10.0)
                .font_weight(FontWeight::BOLD)
                .foreground(theme::solid(theme::CHARCOAL))
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Center),
        )
}

/// 行为名（2026-12-12 改：无框文本 + 点击弹菜单切换）。
///
/// # 为什么不用 ComboBox
///
/// reactor 的 `ComboBox` **不暴露任何样式方法**（无 `border_brush`、无 `background`、
/// 无 `resource_overrides`），所以「去描边与箭头」在 ComboBox 上做不到。
///
/// 改用 `Button` + `Menu`：`Button` 支持 `resource_overrides` 覆盖成无底无框，
/// `.menu()` 挂 MenuFlyout（点击弹出，回传被选项 label）。
/// 视觉与原型的纯文本一致，切换能力保留。
fn entry_switch_combo<C1: IntoPayloadCallback<Option<usize>>>(
    switch_items: Vec<String>,
    switch_selected: Option<usize>,
    on_switch: C1,
) -> View {
    let on_switch = on_switch.into_payload_callback();
    let current_label = switch_selected
        .and_then(|index| switch_items.get(index))
        .cloned()
        .unwrap_or_default();

    // Menu 的 key 必须唯一 ⇒ 用下标；回调收到的是 **label**，故按 label 反查下标。
    let menu_items: Vec<MenuItem> = switch_items
        .iter()
        .enumerate()
        .map(|(index, label)| MenuItem::item(index, label.clone()))
        .collect();
    let labels = switch_items.clone();
    let menu = Menu::new(menu_items, move |label: String| {
        let index = labels.iter().position(|item| *item == label);
        let _accepted = on_switch.call(index);
    });

    Button::new()
        .resource_overrides(
            crate::ui::ghost_button_overrides()
                .set("ButtonPadding", Thickness::new(0.0, 4.0, 0.0, 4.0)),
        )
        .horizontal_content_alignment(HorizontalAlignment::Left)
        .vertical_content_alignment(VerticalAlignment::Center)
        .content(
            TextBlock::new()
                .text(current_label)
                .font_size(12.5)
                .foreground(theme::near_black()),
        )
        .menu(menu)
}

/// `[序号小方块 | 行为名 | ↑ ↓ ✕]` 选择行（2026-12-12 对齐原型 `.brow`）。
///
/// * 序号与行为名间距 9px（原型 `.brow` gap:9px）
/// * ↑↓✕ 统一成 24×24 小方块（原型 `.bctl`），收进一个横排，不再各占一列
/// * 五个布局 Border 减到三个：Grid 必须靠 Border 承载 `grid_column`（`View` 未实现
///   `LayoutControl`），所以只能合并、不能完全去掉
fn entry_selector_row<C4, C5, C6>(
    badge: View,
    switch_combo: View,
    can_up: bool,
    can_down: bool,
    on_up: C4,
    on_down: C5,
    on_remove: C6,
) -> View
where
    C4: IntoUnitCallback,
    C5: IntoUnitCallback,
    C6: IntoUnitCallback,
{
    let actions: View = StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(1.0)
        .vertical_alignment(VerticalAlignment::Center)
        .children((
            square_icon_button("↑", 13.0, theme::CHARCOAL, can_up, 24.0, on_up),
            square_icon_button("↓", 13.0, theme::CHARCOAL, can_down, 24.0, on_down),
            square_icon_button("✕", 13.0, theme::ERROR_CRIMSON, true, 24.0, on_remove),
        ));

    Grid::new()
        .columns([GridLength::Auto, GridLength::STAR, GridLength::Auto])
        .children((
            Border::new()
                .vertical_alignment(VerticalAlignment::Center)
                .content(badge),
            Border::new()
                .grid_column(1)
                .margin(Thickness::new(9.0, 0.0, 0.0, 0.0))
                .vertical_alignment(VerticalAlignment::Center)
                .content(switch_combo),
            Border::new()
                .grid_column(2)
                .vertical_alignment(VerticalAlignment::Center)
                .content(actions),
        ))
}

/// 无参行为：1013+1014 提示（复刻旧 `.axaml:75-77`）；有参行为：模板框（1012）。
fn entry_value_body<C2: IntoPayloadCallback<String>>(
    is_no_value: bool,
    value: &str,
    on_value: C2,
) -> View {
    if is_no_value {
        // 对齐原型 `.bhint`：10.5px 灰字，左内距对齐到行为名起点（序号 18 + gap 9 = 27）。
        TextBlock::new()
            .text(format!("{}{}", i18n::t("1013"), i18n::t("1014")))
            .font_size(10.5)
            .foreground(theme::stone_gray())
            .text_wrapping(TextWrapping::Wrap)
            .margin(Thickness::new(27.0, 0.0, 0.0, 2.0))
            .into()
    } else {
        // 标签列用 Auto：1012 文案「目标命令 / URL / 脚本」远超原定宽 64 DIP，
        // 文字被右侧输入框压住截断（用户报障 2026-10-03）；Auto 按实际墨迹自适应
        Grid::new()
            .columns([GridLength::Auto, GridLength::STAR])
            .row_spacing(6.0)
            .children((
                TextBlock::new()
                    .text(i18n::t("1012"))
                    .font_size(theme::FONT_CAPTION)
                    .foreground(theme::stone_gray())
                    .vertical_alignment(VerticalAlignment::Center)
                    .margin(Thickness::new(0.0, 0.0, 8.0, 0.0)),
                Border::new().grid_column(1).content(
                    TextBox::new()
                        .text(value.to_string())
                        .border_brush(theme::solid(INPUT_STROKE))
                        .on_text_changed(on_value),
                ),
            ))
    }
}

/// 工作目录：全宽 + 占位 1015（旧 `.axaml:81-83` 的 placeholder 造型）。
fn entry_working_dir<C3: IntoPayloadCallback<String>>(
    working_dir: &str,
    on_working_dir: C3,
) -> View {
    TextBox::new()
        .text(working_dir.to_string())
        .placeholder_text(i18n::t("1015"))
        .border_brush(theme::solid(INPUT_STROKE))
        .on_text_changed(on_working_dir)
        .into()
}

/// 行为编辑行的容器（2026-12-12 改：**去掉外框**）。
///
/// # 为什么去掉白框
///
/// 原实现给每个行为条目套一层白底 + 描边 + 圆角 + 14px 内距的"子卡"，
/// 于是页面出现「页 → 卡 → 白框 → 条目 → 输入框」五层嵌套 ——
/// 用户反馈"框中框太多，结构过于复杂"。
///
/// 现在只保留垂直内距与底部分隔线：条目直接铺在卡片上，层次降到三层。
/// 参照 PowerToys 设置页：它的卡片内没有任何嵌套容器，内容直接铺开。
pub fn row_editor(body: View) -> View {
    Border::new()
        .padding(Thickness::new(0.0, 10.0, 0.0, 10.0))
        .border_brush(theme::border_faint())
        .border_thickness(Thickness::new(0.0, 0.0, 0.0, 1.0))
        .content(body)
}

/// 「添加行为」行：覆盖行为下拉 + 添加按钮。
/// `hint` = 禁用原因（1107 满 9 / 1119 全部已加），无则不渲染。
pub fn add_behavior_row<C1, C2>(
    covering_labels: Vec<String>,
    selected: Option<usize>,
    can_add: bool,
    hint: Option<String>,
    on_pick: C1,
    on_add: C2,
) -> View
where
    C1: IntoPayloadCallback<Option<usize>>,
    C2: IntoUnitCallback,
{
    let combo: View = ComboBox::new()
        .min_width(200.0)
        .is_enabled(can_add)
        .items_source(covering_labels)
        .selected_index(selected)
        .on_selection_changed(on_pick)
        .into();

    let mut children: Vec<(usize, View)> = vec![
        (0, combo),
        (
            1,
            Button::new()
                .is_enabled(can_add)
                .on_click(on_add)
                .content(TextBlock::new().text(i18n::t("1106"))),
        ),
    ];
    if let Some(hint) = hint {
        children.push((
            children.len(),
            TextBlock::new()
                .text(hint)
                .font_size(theme::FONT_CAPTION)
                .foreground(theme::accent_solid())
                .vertical_alignment(VerticalAlignment::Center)
                .into(),
        ));
    }

    StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(12.0)
        .margin(Thickness::new(0.0, 8.0, 0.0, 0.0))
        .keyed_children(children)
}

/// 文件后缀编辑器（2026-12-12 改：逗号串 → **可删 token 列表**）。
///
/// # 为什么改
///
/// 原实现是一个文本框装 `jpg,jpeg,png,gif,...` 一整串。问题：
///   ① 一坨文本看不出有几个后缀，要数逗号
///   ② 删某一个后缀得手工改字符串，容易多删/漏删逗号
///   ③ 与上方分组控件（分段）视觉语言不统一
///
/// 现在每个后缀是一个 token（浅底 + 可点的 ✕），尾部是一个**二态入口**：
/// 收起态只有「＋」方块，点一下原地展开成输入框，回车提交后收回「＋」。
/// 参照 WinUI 的 TokenizingTextBox —— 把「一坨文本」变成「一个个可操作的单元」。
///
/// # 编辑模型
///
/// 删除 = 把该 token 去掉后用 `,` 重新拼接，仍走原来的 `on_value` 回调
/// （数据源与落盘逻辑零改动，只是渲染形态变了）；
/// 新增 = 展开态里回车 → [`ext_add_tail`] 的 `on_submit` → Shell 追加并收起。
#[allow(clippy::too_many_arguments)]
pub fn exts_editor(
    current_index: usize,
    display_text: String,
    draft: Option<(usize, String)>,
    adding: bool,
    input_ref: &windows_reactor::ElementRef<TextBox>,
    on_value: windows_reactor::Callback<(usize, String)>,
    on_add_open: windows_reactor::Callback<()>,
    on_add_submit: windows_reactor::Callback<(usize, String)>,
) -> View {
    let _ = draft; // 草稿状态由 Shell 持有；此处只按 display_text 渲染

    let exts: Vec<String> = display_text
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();

    // 🔴 Callback 不是 Copy ⇒ 多个 token 各要一份删除回调，用 Rc 共享同一实例。
    let on_value = std::rc::Rc::new(on_value);

    let mut rows = ext_token_rows(current_index, &exts, &on_value);
    let tail_index = rows.len();
    rows.push((
        tail_index,
        ext_add_tail(
            current_index,
            adding,
            input_ref,
            &on_add_open,
            &on_add_submit,
        ),
    ));
    StackPanel::new().spacing(5.0).keyed_children(rows)
}

/// 后缀 token 行（按估宽手动换行 —— reactor 无 WrapPanel）。
fn ext_token_rows(
    current_index: usize,
    exts: &[String],
    on_value: &std::rc::Rc<windows_reactor::Callback<(usize, String)>>,
) -> Vec<(usize, View)> {
    let mut rows: Vec<(usize, View)> = Vec::new();
    for (row_index, row) in wrap_ext_tokens(exts).into_iter().enumerate() {
        let mut cells: Vec<(usize, View)> = Vec::new();
        for (cell_index, index) in row.into_iter().enumerate() {
            let ext = exts[index].clone();
            let remaining: Vec<String> = exts
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != index)
                .map(|(_, e)| e.clone())
                .collect();
            let joined = remaining.join(",");
            // 🔴 2026-12-13 修（用户截图：jpg 比 ✕ 低一截）。
            //
            // 旧实现用 `icon_button`（Button + ghost 覆盖）。Button 的模板里有
            // 自身的内边距与 content 对齐，字号 9 的字形在 22px 高的按钮里垂直居中后，
            // 视觉中心与旁边字号 11 的裸 TextBlock 对不上 —— 用户看到「文字比 ✕ 低」。
            //
            // 改成与 `square_icon_button` 同源的 `Border + on_pointer_pressed + TextBlock`：
            // 两边都是「裸 TextBlock 放在 Grid 单元格里」，行高由各自内容决定，
            // `vertical_alignment(Center)` 就是同一套基线，不靠 margin 凑像素。
            let remove: View = {
                let cb = std::rc::Rc::clone(on_value);
                let joined_for_remove = joined.clone();
                // 🔴 必须补回 Button 模板的默认内边距（`8,4,8,4`）。
                //
                // 2026-12-13 用户实测：「怎么框变小了」——`ghost_button_overrides` 只覆盖
                // 颜色、**不动 padding**，所以旧的 `icon_button` 一直吃着 WinUI Button
                // 的默认内边距。换成裸 `Border + TextBlock` 后那圈留白消失，
                // ✕ 的占位从约 25 DIP 缩到 11 DIP，整个 chip 跟着变窄。
                let hit = Border::new()
                    .corner_radius(CornerRadius::uniform(3.0))
                    .padding(Thickness::new(8.0, 4.0, 8.0, 4.0))
                    .vertical_alignment(VerticalAlignment::Center)
                    .on_pointer_pressed(move |_info: PointerEventInfo| {
                        let _ = cb.call((current_index, joined_for_remove.clone()));
                    });
                hit.content(
                    TextBlock::new()
                        .text("✕".to_string())
                        // 🔴 必须与后缀文字**同字号（11）**，不能用 9/10。
                        //
                        // 2026-12-13 实测：字号不同时，两者的**行框高度**不同，
                        // 各自 `vertical_alignment(Center)` 居中的是各自的行框中心，
                        // 而 `✕` 无降部、`jpg` 的 j/g 有降部 ⇒ 墨迹中心差 10px（4x 图）≈ 2 DIP，
                        // 用户看到的就是「文字比 ✕ 低」。
                        // 同字号后行框一致，居中基准才真正相同。
                        .font_size(11.0)
                        .foreground(theme::solid(theme::STONE_GRAY))
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .vertical_alignment(VerticalAlignment::Center),
                )
            };
            cells.push((cell_index, ext_token(ext, remove)));
        }
        rows.push((
            row_index,
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(5.0)
                .keyed_children(cells),
        ));
    }
    rows
}

/// 单个后缀 token：chip 底 + 后缀名 + ✕。
///
/// # 2026-12-13 修（用户截图：✕ 偏左、文字不在高度中间）
///
/// 旧实现是横向 `StackPanel`（`spacing(5)`）：
/// * `TextBlock` 没有 `vertical_alignment` ⇒ 靠上；
/// * `✕` 是 `icon_button`（Button），模板高度比文字高 ⇒ 把整行撑高，
///   文字更显得贴在顶部；
/// * `spacing(5)` 让 ✕ 紧贴文字，视觉上挤在左边。
///
/// 改用两列 `Grid`：两列都显式 `vertical_alignment(Center)`，`column_spacing(8)`。
fn ext_token(ext: String, remove: View) -> View {
    // 🔴 外层 Border 是 chip 的浅灰底 —— 不能少。
    //    （改这一版时它一度被我连内容一起替换掉，截图里 token 变成光秃秃的文字。）
    Border::new()
        .background(theme::solid(theme::CHIP_SOFT))
        .corner_radius(CornerRadius::uniform(4.0))
        .padding(Thickness::new(8.0, 3.0, 5.0, 3.0))
        .vertical_alignment(VerticalAlignment::Center)
        .content(
            Grid::new()
                .columns([GridLength::Auto, GridLength::Auto])
                .column_spacing(8.0)
                .vertical_alignment(VerticalAlignment::Center)
                .children((
                    TextBlock::new()
                        .text(ext)
                        .font_size(11.0)
                        .foreground(theme::solid(theme::CHARCOAL))
                        .vertical_alignment(VerticalAlignment::Center),
                    Border::new()
                        .grid_column(1)
                        .vertical_alignment(VerticalAlignment::Center)
                        .content(remove),
                )),
        )
}

/// 后缀列表尾部的**二态入口**（2026-12-13 改：输入框与「＋」按钮合为一个控件）。
///
/// * 收起态（`adding == false`）：只画一个 26×26 的「＋」方块；
/// * 展开态（`adding == true`）：同一个位置换成输入框（占位 2625），回车提交。
///
/// # 回车是怎么判出来的
///
/// 🔴 reactor 的 `TextBox` **没有键盘事件**（无 `on_key_down` / `on_key_press`），
///    所以拿不到「按了回车」这件事本身。可行的替代是：把 TextBox 设成
///    `accepts_return(true)`，回车会作为换行符进入文本，`on_text_changed` 就能
///    在值里看到 `\n` —— 检测到即视为提交。Shell 那边（`sa_exts_add_submit`）
///    会把换行符剥掉再拆分。
///
///    代价是输入框内部是多行模式，但宽度只有 96、高度由内容撑住，视觉上仍是单行。
///
/// # 为什么不再保留第二个「＋」按钮
///
/// 用户要求「这两个小框合并成一个」：未点击时是「＋」方块，点一下变输入框。
/// 所以展开态没有额外的确认按钮 —— 提交只靠回车。
fn ext_add_tail(
    current_index: usize,
    adding: bool,
    input_ref: &windows_reactor::ElementRef<TextBox>,
    on_open: &windows_reactor::Callback<()>,
    on_submit: &windows_reactor::Callback<(usize, String)>,
) -> View {
    if adding {
        let submit = on_submit.clone();
        // 🔴 `horizontal_alignment(Left)` 不能省：外层是**垂直** StackPanel，
        //    它会把子元素横向拉伸；只设 `width` 的话 WinUI 会把定宽元素按 Center 摆放
        //    （实测输入框飘到 token 行下面居中）。
        // 🔴 `element_ref` 供 Shell 在展开后程序化聚焦（见 `sa_exts_add_focus`）。
        TextBox::new()
            .element_ref(input_ref)
            .placeholder_text(i18n::t("2625"))
            .width(96.0)
            .horizontal_alignment(HorizontalAlignment::Left)
            .accepts_return(true)
            .on_text_changed(move |value: String| {
                // 回车 ⇒ 值里出现换行符 ⇒ 提交。打字过程中不含换行，不会误触发。
                if value.contains('\n') || value.contains('\r') {
                    let _ = submit.call((current_index, value));
                }
            })
            .into()
    } else {
        let open = on_open.clone();
        Border::new()
            .width(26.0)
            .height(26.0)
            .background(theme::solid(theme::CHIP_SOFT))
            .corner_radius(CornerRadius::uniform(4.0))
            .horizontal_alignment(HorizontalAlignment::Left)
            .vertical_alignment(VerticalAlignment::Center)
            .on_pointer_pressed(move |_info: PointerEventInfo| {
                let _ = open.call(());
            })
            .content(
                TextBlock::new()
                    .text("＋")
                    .font_size(13.0)
                    .font_weight(FontWeight::SEMI_BOLD)
                    .foreground(theme::accent_solid())
                    .horizontal_alignment(HorizontalAlignment::Center)
                    .vertical_alignment(VerticalAlignment::Center),
            )
    }
}

/// 后缀 token 的按估宽换行（reactor 无 WrapPanel）。
///
/// 返回每行包含的**全局下标**，供删除逻辑反查要剔除的是哪一个。
fn wrap_ext_tokens(exts: &[String]) -> Vec<Vec<usize>> {
    // 卡片内容宽约 736（内容区上限 760 减两侧内距）。
    //
    // 2026-12-13：从 700 收到 660。理由是**估算永远不可能精确**（字号渲染、DPI、
    // 抗锯齿都会漂），而低估的后果是「末位被裁」这种用户一眼可见的缺陷，
    // 高估只是行尾多留白。留 76 DIP 的安全余量换「不可能溢出」。
    const MAX_WIDTH: f64 = 660.0;
    const GAP: f64 = 5.0;

    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    let mut used = 0.0f64;

    for (index, ext) in exts.iter().enumerate() {
        let width = estimate_ext_width(ext);
        let needed = if current.is_empty() {
            width
        } else {
            used + GAP + width
        };
        if !current.is_empty() && needed > MAX_WIDTH {
            rows.push(std::mem::take(&mut current));
            used = width;
        } else {
            used = needed;
        }
        current.push(index);
    }
    if !current.is_empty() {
        rows.push(current);
    }
    rows
}

/// 单个后缀 token 的估宽（11px 字号下的经验值）。
///
/// # 2026-12-13 修正：原系数严重偏低，行尾溢出被裁
///
/// 用户截图报「右侧后缀框被裁切」。按截图实测（125% 缩放，1 DIP = 1.25 px）：
/// `cpp` / `tsx` 这类 3 字符 token 实测约 77 px ≈ **61.6 DIP**，
/// 而原公式给出 `3 × 6.2 + 32 = 50.6 DIP` —— **低估 18%**。
/// 一行排 10 个 token 就累积少算约 110 DIP，末位必然被裁。
///
/// 原值 6.2 / 32.0 是照「无 padding 的纯文字」估的，漏掉了：
/// chip 两侧内距（8 + 5）、✕ 按钮的实际占位（约 22 DIP 而非 14）、
/// 以及 11px 字号下 ASCII 字符的真实步进（约 9 DIP/字符，不是 6.2）。
///
/// 估小会让行尾多挤一个 token 而被裁（**用户可见的缺陷**），
/// 估大只是少放一个（行尾留白），故一律取偏大值。
fn estimate_ext_width(ext: &str) -> f64 {
    let text: f64 = ext
        .chars()
        .map(|character| if character.is_ascii() { 9.0 } else { 13.0 })
        .sum();
    // chip 左内距 8 + 右内距 5 + ✕ 按钮约 22 + 内部间距 8
    text + 43.0
}

/// 未配置类型的「待配置」提示（2537 + 专属行为缺位提示 2517）。
pub fn pending_hint(has_dedicated: bool) -> View {
    let mut children = vec![
        TextBlock::new()
            .text(i18n::t("2537"))
            .font_size(theme::FONT_CAPTION)
            .foreground(theme::solid(theme::DARK_SLATE)),
    ];

    if !has_dedicated {
        children.push(
            TextBlock::new()
                .text(i18n::t("2517"))
                .font_size(theme::FONT_CAPTION)
                .foreground(theme::stone_gray())
                .text_wrapping(TextWrapping::Wrap)
                .margin(Thickness::new(0.0, 4.0, 0.0, 0.0)),
        );
    }

    // ⚠️ 同上：`Vec<TextBlock>` 不能直接作为 `IntoViews`
    let rows: Vec<(usize, View)> = children
        .into_iter()
        .enumerate()
        .map(|(index, block)| (index, block.into()))
        .collect();
    // 旧「待配置」容器：Sand 面 + 圆角 4 + Padding 10,8 + 字 12 DarkWarm
    Border::new()
        .background(theme::sand())
        .corner_radius(theme::radius_panel())
        .padding(Thickness::new(10.0, 8.0, 10.0, 8.0))
        .content(StackPanel::new().spacing(4.0).keyed_children(rows))
}

// NOTE(测试边界)：本模块**无单元测试** —— 构件需要 `ComponentContext` 产出的 `Callback`
// （`IntoUnitCallback`/`IntoPayloadCallback` 只为 `Callback` 实现），单测环境无法构造。
// 可判定的部分（toggles/覆盖推导/目录推导）已在 `services::selected_action` 覆盖；
// 视图层由真机 UIA + 截图验收（见 `16-Phase3b-选中动作页.md`）。

#[cfg(test)]
mod wrap_tests {
    use super::*;

    /// 🔴 换行的硬约束：**任何一行都不能超过 `MAX_WIDTH`**。
    ///
    /// 2026-12-13 用户报「右侧后缀框被裁切」，根因就是估宽偏小导致行尾溢出。
    /// 这条测试用真实的后缀清单（代码组 20 个）钉住「不超限 + 不丢 token」。
    #[test]
    fn wrap_never_exceeds_max_width() {
        // 上限与 GAP 必须与 `wrap_ext_tokens` 内部一致。
        const MAX_WIDTH: f64 = 660.0;
        const GAP: f64 = 5.0;
        let exts: Vec<String> = [
            "c", "cpp", "h", "hpp", "java", "py", "js", "ts", "jsx", "tsx", "php", "html", "css",
            "scss", "json", "xml", "yml", "yaml", "sh", "bash",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();

        let rows = wrap_ext_tokens(&exts);

        // 1) 一个都不能丢
        let total: usize = rows.iter().map(|row| row.len()).sum();
        assert_eq!(total, exts.len(), "换行不能丢 token");

        // 2) 顺序不能乱
        let flat: Vec<usize> = rows.iter().flat_map(|row| row.iter().copied()).collect();
        assert_eq!(
            flat,
            (0..exts.len()).collect::<Vec<_>>(),
            "换行后顺序必须保持"
        );

        // 3) 每行宽度不超上限 —— 这条是用户可见缺陷的回归防线
        for (index, row) in rows.iter().enumerate() {
            let width: f64 = row
                .iter()
                .map(|i| estimate_ext_width(&exts[*i]))
                .sum::<f64>()
                + (row.len().saturating_sub(1) as f64) * GAP;
            assert!(
                width <= MAX_WIDTH,
                "第 {index} 行宽 {width} 超过上限 {MAX_WIDTH}，会被裁切：{row:?}"
            );
        }
    }

    /// 3 字符 token 的估宽必须贴近实测（约 61 DIP）。
    ///
    /// 原公式给 50.6，低估 18% —— 这是行尾被裁的直接原因。
    #[test]
    fn estimate_is_not_lower_than_measured() {
        for ext in ["cpp", "tsx", "hpp", "css"] {
            let estimated = estimate_ext_width(ext);
            assert!(
                estimated >= 60.0,
                "{ext} 估宽 {estimated} 低于实测的约 61 DIP，会导致累积溢出"
            );
        }
    }
}
