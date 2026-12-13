//! 选项页视图构件（keymap id=4「Settings」）。
//!
//! 与旧 `Views/SettingsPageView.axaml` 的对应：手风琴分区卡（点击头部开合）+ 左列
//! 「快捷键方案」卡（方案行内直接编辑名称/触发键/开关）。全部走 theme.rs 的 Claude 令牌。

use windows_reactor::*;

use crate::services::i18n;
use crate::theme;

/// 分区卡：头部按钮开合，展开时渲染 `body`（不展开时不渲染，控件随建随弃）。
///
/// 几何对齐旧 `Border.settingsCard`：Ivory 面 + 淡冷边 2px + 圆角 14 + Padding 16；
/// 头部标题 15 SemiBold（旧 `.sectionHeader`）；卡间距 16（旧右列 `Spacing="16"`）。
pub fn section_card<C: IntoUnitCallback>(
    title: impl Into<String>,
    open: bool,
    on_toggle: C,
    body: View,
) -> View {
    let indicator = if open { "-" } else { "+" };
    // 头部按钮做 ghost 透明化（WinUI Button 默认模板自带底色边框，否则标题看着
    // 像大卡里又嵌了一个小框；全 8 视觉态规则见 crate::ui::ghost_button_overrides）
    let header: View = Button::new()
        .resource_overrides(crate::ui::ghost_button_overrides())
        .on_click(on_toggle)
        .content(
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .children((
                    TextBlock::new()
                        .text(indicator)
                        .font_size(theme::FONT_CARD_TITLE)
                        .foreground(theme::solid(theme::ACCENT)),
                    TextBlock::new()
                        .text(title.into())
                        .font_size(theme::FONT_CARD_TITLE)
                        .font_weight(FontWeight::SEMI_BOLD)
                        .foreground(theme::near_black()),
                )),
        );

    let mut children: Vec<(usize, View)> = vec![(0, header)];
    if open {
        children.push((1, body));
    }

    Border::new()
        .padding(theme::pad_md())
        .margin(Thickness::new(0.0, 0.0, 0.0, 16.0))
        .background(theme::ivory())
        .border_brush(theme::border_faint())
        .border_thickness(theme::card_border())
        .corner_radius(theme::radius_card())
        .content(StackPanel::new().spacing(8.0).keyed_children(children))
}

/// 标签 + 控件行（旧字段标签列宽 176）。
pub fn field_row(label: impl Into<String>, control: View) -> View {
    Grid::new()
        .columns([GridLength::Pixel(176.0), GridLength::STAR])
        .children((
            TextBlock::new()
                .text(label.into())
                .font_size(theme::FONT_BODY)
                .foreground(theme::solid(theme::CHARCOAL))
                .vertical_alignment(VerticalAlignment::Center),
            Border::new().grid_column(1).content(control),
        ))
}

/// 文本框行。
pub fn text_field<C: IntoPayloadCallback<String>>(
    label: impl Into<String>,
    value: &str,
    on_change: C,
) -> View {
    let control: View = TextBox::new()
        .text(value.to_string())
        .min_width(200.0)
        .on_text_changed(on_change)
        .into();
    field_row(label, control)
}

/// 宽标签 + 定宽窄框的文本框行。
///
/// 供标签超长且值很短的卡片使用 (首用 = 滚轮参数卡 713-715): 714 标签 19 字在
/// [`field_row`] 的 176px 标签列被截断, 且数值框 ("0.2"/"0.03"/"1") 撑满 STAR 列
/// 过宽 —— 双症状同一张卡 (用户报障 2026-10-05)。采用**定宽 + 左对齐**口径:
/// 定宽比 max_width 好 —— 不会随内容自适应参差（快捷键方案名称框也曾用同一口径，
/// 该卡已于 2026-12-14 移除）。
/// 288px 容下最长标签 (实测 ≈260); 150px 对数值绰绰有余, 更长输入框内滚动。
pub fn text_field_wide_label<C: IntoPayloadCallback<String>>(
    label: impl Into<String>,
    value: &str,
    on_change: C,
) -> View {
    let control: View = TextBox::new()
        .text(value.to_string())
        .width(150.0)
        .horizontal_alignment(HorizontalAlignment::Left)
        .on_text_changed(on_change)
        .into();
    Grid::new()
        .columns([GridLength::Pixel(288.0), GridLength::STAR])
        .children((
            TextBlock::new()
                .text(label.into())
                .font_size(theme::FONT_BODY)
                .foreground(theme::solid(theme::CHARCOAL))
                .vertical_alignment(VerticalAlignment::Center),
            Border::new().grid_column(1).content(control),
        ))
}

/// 开关行。
pub fn toggle_row<C: IntoPayloadCallback<bool>>(
    label: impl Into<String>,
    is_on: bool,
    on_change: C,
) -> View {
    let control: View = crate::ui::compact_switch(is_on, on_change);
    field_row(label, control)
}

/// 复选行。
pub fn check_row<C: IntoPayloadCallback<bool>>(
    label: impl Into<String>,
    checked: bool,
    on_change: C,
) -> View {
    CheckBox::new()
        .is_checked(checked)
        .margin(Thickness::new(0.0, 0.0, 0.0, 10.0))
        .on_is_checked_changed(on_change)
        .content(TextBlock::new().text(label.into()))
}

/// 下拉行（按索引选中/回调）。
///
/// ComboBox 须显式 Stretch 才会与同列的 TextBox 等宽（TextBox 默认撑满 STAR 列，
/// ComboBox 默认按 min_width 渲染 ⇒ 快捷键方案行比触发延时行窄，用户报障 2026-10-03）。
pub fn combo_row<C: IntoPayloadCallback<Option<usize>>>(
    label: impl Into<String>,
    items: &[String],
    selected: usize,
    on_change: C,
) -> View {
    let control: View = ComboBox::new()
        .items_source(items.to_vec())
        .selected_index(selected)
        .min_width(180.0)
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .on_selection_changed(on_change)
        .into();
    field_row(label, control)
}

/// 标签 + 控件 + 行尾按钮 (三列: 标签 100 | 控件 STAR | 按钮 Auto)。
///
/// 命令框字体卡 (2503) 用户定版 2026-10-05: 「浏览」「恢复默认」从各自下面的独立
/// 按钮行移到对应控件 (路径框 / 字重下拉) 的右侧, 四行并两行; 随后用户再定版
/// 「框向左延伸一点」—— 标签列按本卡短标签 (字体文件/字重, 最长 4 字 ≈64px) 收窄
/// 到 100px, 控件随之左移加宽。🔴 本行族只适配 ≤5 字的短标签; 长标签用
/// [`field_row`] (176) / [`text_field_wide_label`] (288)。
pub fn field_row_with_end_button<B: IntoUnitCallback>(
    label: impl Into<String>,
    control: View,
    button_text: impl Into<String>,
    on_button: B,
) -> View {
    Grid::new()
        .columns([GridLength::Pixel(100.0), GridLength::STAR, GridLength::Auto])
        .children((
            TextBlock::new()
                .text(label.into())
                .font_size(theme::FONT_BODY)
                .foreground(theme::solid(theme::CHARCOAL))
                .vertical_alignment(VerticalAlignment::Center),
            Border::new().grid_column(1).content(control),
            Button::new()
                .grid_column(2)
                .margin(Thickness::new(8.0, 0.0, 0.0, 0.0))
                .on_click(on_button)
                .content(TextBlock::new().text(button_text.into())),
        ))
}

/// 文本框 + 行尾按钮。
pub fn text_field_end_button<C: IntoPayloadCallback<String>, B: IntoUnitCallback>(
    label: impl Into<String>,
    value: &str,
    on_change: C,
    button_text: impl Into<String>,
    on_button: B,
) -> View {
    let control: View = TextBox::new()
        .text(value.to_string())
        .min_width(200.0)
        .on_text_changed(on_change)
        .into();
    field_row_with_end_button(label, control, button_text, on_button)
}

/// 下拉 + 行尾按钮 (ComboBox 显式 Stretch, 口径同 [`combo_row`])。
pub fn combo_row_end_button<C: IntoPayloadCallback<Option<usize>>, B: IntoUnitCallback>(
    label: impl Into<String>,
    items: &[String],
    selected: usize,
    on_change: C,
    button_text: impl Into<String>,
    on_button: B,
) -> View {
    let control: View = ComboBox::new()
        .items_source(items.to_vec())
        .selected_index(selected)
        .min_width(180.0)
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .on_selection_changed(on_change)
        .into();
    field_row_with_end_button(label, control, button_text, on_button)
}

/// 说明文字（无绑定提示，如 763/911）。
pub fn hint_row(text: impl Into<String>) -> View {
    TextBlock::new()
        .text(text.into())
        .font_size(theme::FONT_CAPTION)
        .foreground(theme::stone_gray())
        .text_wrapping(TextWrapping::Wrap)
        .into()
}

// ------------------------------------------- 「快捷键方案」三列契约（表头 ⇄ 数据行共用）

// ------------------------------------------- 「自定义热键」两列契约（表头 ⇄ 数据行共用）

/// 热键列宽（表头与数据行共用，分改会错位）。
const HOTKEY_COL_HOTKEY: f64 = 100.0;
/// 功能按钮宽（用户定版 2026-10-03：撑满整列太宽，收窄为定宽）。
const HOTKEY_COL_FUNCTION: f64 = 200.0;
/// 功能列与热键列的间距（用户定版：适当空开、不要太大）。
const HOTKEY_GAP: f64 = 12.0;

/// 「自定义热键」列头（404 触发键 / 1117 功能）。
///
/// 「功能」标签与数据行的功能按钮同起点：列宽/缩进一律取
/// [`HOTKEY_COL_HOTKEY`] / [`HOTKEY_GAP`]，与 [`hotkey_row`] 同源。
pub fn hotkey_header() -> View {
    Grid::new()
        .columns([GridLength::Pixel(HOTKEY_COL_HOTKEY), GridLength::STAR])
        .children((
            TextBlock::new()
                .text(i18n::t("404"))
                .font_size(theme::FONT_CAPTION)
                .foreground(theme::stone_gray()),
            Border::new()
                .grid_column(1)
                .margin(Thickness::new(HOTKEY_GAP, 0.0, 0.0, 0.0))
                .content(
                    TextBlock::new()
                        .text(i18n::t("1117"))
                        .font_size(theme::FONT_CAPTION)
                        .foreground(theme::stone_gray()),
                ),
        ))
}

/// 「自定义热键」行：热键(404) 内联编辑 + 功能(1117) **可点击编辑**（复刻旧版
/// 「点击弹 ActionEditorWindow」交互）+ 行删除。
pub fn hotkey_row<C, E, D>(
    hotkey: &str,
    function: &str,
    on_change: C,
    on_edit: E,
    on_delete: D,
) -> View
where
    C: IntoPayloadCallback<String>,
    E: IntoUnitCallback,
    D: IntoUnitCallback,
{
    let hotkey_box: View = TextBox::new()
        .text(hotkey.to_string())
        .min_width(110.0)
        .on_text_changed(on_change)
        .into();
    // 功能按钮定宽（用户定版 2026-10-03：撑满整列太宽）。与热键列的间距走
    // [`HOTKEY_GAP`]，列头「功能」标签同起点（见 [`hotkey_header`]）。
    let function_button: View = Button::new()
        .on_click(on_edit)
        .width(HOTKEY_COL_FUNCTION)
        .horizontal_alignment(HorizontalAlignment::Left)
        .horizontal_content_alignment(HorizontalAlignment::Left)
        .vertical_content_alignment(VerticalAlignment::Center)
        .content(
            TextBlock::new()
                .text(if function.is_empty() {
                    "-".to_string()
                } else {
                    function.to_string()
                })
                .font_size(theme::FONT_BODY)
                .foreground(theme::solid(theme::CHARCOAL))
                .text_wrapping(TextWrapping::Wrap),
        );
    let delete: View = crate::ui::icon_button("✕", 15.0, theme::ERROR_CRIMSON, true, on_delete);

    Grid::new()
        .columns([
            GridLength::Pixel(HOTKEY_COL_HOTKEY),
            GridLength::STAR,
            GridLength::Auto,
        ])
        .margin(Thickness::new(0.0, 0.0, 0.0, 2.0))
        .children((
            hotkey_box,
            Border::new()
                .grid_column(1)
                .margin(Thickness::new(HOTKEY_GAP, 0.0, 0.0, 0.0))
                .content(function_button),
            Border::new()
                .grid_column(2)
                .margin(Thickness::new(4.0, 0.0, 0.0, 0.0))
                .content(delete),
        ))
}

/// 「路径变量」列头（909 变量名 / 910 路径）——旧表头在说明行下方、行区上方。
pub fn pathvar_header() -> View {
    Grid::new()
        .columns([GridLength::Pixel(112.0), GridLength::STAR])
        .children((
            TextBlock::new()
                .text(i18n::t("909"))
                .font_size(theme::FONT_CAPTION)
                .foreground(theme::stone_gray()),
            Border::new().grid_column(1).content(
                TextBlock::new()
                    .text(i18n::t("910"))
                    .font_size(theme::FONT_CAPTION)
                    .foreground(theme::stone_gray()),
            ),
        ))
}

/// 「路径变量」行：变量名(909) / 路径(910) / 删除(912)。
pub fn pathvar_row<N, V, D>(name: &str, value: &str, on_name: N, on_value: V, on_delete: D) -> View
where
    N: IntoPayloadCallback<String>,
    V: IntoPayloadCallback<String>,
    D: IntoUnitCallback,
{
    let name_box: View = TextBox::new()
        .text(name.to_string())
        .min_width(110.0)
        .on_text_changed(on_name)
        .into();
    let value_box: View = TextBox::new()
        .text(value.to_string())
        .min_width(220.0)
        .on_text_changed(on_value)
        .into();
    let delete: View = Button::new()
        .on_click(on_delete)
        .content(TextBlock::new().text(i18n::t("912")));

    Grid::new()
        .columns([GridLength::Pixel(112.0), GridLength::STAR, GridLength::Auto])
        .margin(Thickness::new(0.0, 0.0, 0.0, 2.0))
        .children((
            name_box,
            Border::new().grid_column(1).content(value_box),
            Border::new().grid_column(2).content(delete),
        ))
}

/// 「程序分组」行：组名(602) / 条件(605-608 下拉) / 窗口标识符(603) / 删除(✕)。
///
/// 单行四列 (2026-10-06 用户报障「标识符显示不完整」→ 首版两行被否「要和其他框
/// 同一行」)：可用宽的前提是右列 460 → 520（见 `views.rs::settings_page`——单行
/// 四控件需 ~440 DIP，460 卡内 380 放不下，这是标识符一直被裁的根因）。
/// 列宽用**加权 STAR**：标识符列 (Star 1.35) 比组名列 (Star 1.0) 宽 ~35% ——
/// `ahk_exe xxx.exe` 比常规组名长；条件列固定 88（文案已简化：前台/存在/非前台/
/// 不存在，"非前台" 3 字 + ComboBox 内边距 ≈ 76，72 会裁成 `前㊓`——2026-10-06
/// 用户复测报障），删除 = ✕ 图标钮 (Auto)。
pub fn group_row<N, V, C, D>(
    name: &str,
    value: &str,
    condition_index: usize,
    on_name: N,
    on_value: V,
    on_condition: C,
    on_delete: D,
) -> View
where
    N: IntoPayloadCallback<String>,
    V: IntoPayloadCallback<String>,
    C: IntoPayloadCallback<Option<usize>>,
    D: IntoUnitCallback,
{
    let conditions: Vec<String> = ["605", "606", "607", "608"]
        .iter()
        .map(|key| i18n::t(key))
        .collect();
    let name_box: View = TextBox::new()
        .text(name.to_string())
        .on_text_changed(on_name)
        .into();
    // ComboBox 不自动撑满 (布局陷阱 #1) ⇒ 显式 Stretch 填满固定列
    let condition: View = ComboBox::new()
        .items_source(conditions)
        .selected_index(condition_index)
        .min_width(76.0)
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .on_selection_changed(on_condition)
        .into();
    let value_box: View = TextBox::new()
        .text(value.to_string())
        .on_text_changed(on_value)
        .into();
    let delete: View = crate::ui::icon_button("✕", 15.0, theme::ERROR_CRIMSON, true, on_delete);

    Grid::new()
        .columns([
            GridLength::Star(1.0),
            GridLength::Pixel(88.0),
            GridLength::Star(1.35),
            GridLength::Auto,
        ])
        .margin(Thickness::new(0.0, 0.0, 0.0, 2.0))
        .children((
            name_box,
            Border::new().grid_column(1).content(condition),
            Border::new().grid_column(2).content(value_box),
            Border::new().grid_column(3).content(delete),
        ))
}

/// 「命令框皮肤」字段行：标签（键号文案）+ 文本框。
pub fn skin_row<C: IntoPayloadCallback<String>>(
    label: impl Into<String>,
    value: &str,
    on_change: C,
) -> View {
    text_field(label, value, on_change)
}
