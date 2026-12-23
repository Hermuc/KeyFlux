//! GPUI 设置面板主题：Argus 信息层级 + VXE 半透明玻璃材质。
//!
//! 界面主题支持「浅色 / 深色 / 跟随系统」三态偏好（持久化于 `data/ui-prefs.json`）；
//! 强调色固定为 VXE 蓝（浅 `#2f80e4` / 深 `#4f97ee`）；浅色下蓝只做填充/图形，
//! 文字类用压暗一档的 `accent_text`（`#1f5fb0`）保证小字对比度；实心选中胶囊
//! 也用 `accent_text` 作填充，让白字在浅色下保持足够对比度。
//! 深色：半透明实体表面（无渐变），由窗口级 Mica 背景提供玻璃质感。
//! 浅色：同样启用窗口级 Mica；通过 `kf-win::set_window_dark_mode` 把窗口深浅色标记
//! 对齐应用主题（gpui 默认按系统外观写 `DWMWA_USE_IMMERSIVE_DARK_MODE`，系统深色时
//! 会把浅色 Mica 染成深色），再经 `Opaque` 刷新 `DWMWA_SYSTEMBACKDROP_TYPE`。
//! 浅色表面按 WinUI/Argus 分层：50% 冷灰画布、70% 白卡、62% 白控件、黑 alpha 描边。
//! 组件层 GPUI Kit 语义令牌和自绘元素共用同一套 [`Palette`]，页面内不再写死颜色。

use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use config_ui_reactor::services::ui_prefs::ThemePreference;
use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::*;
#[cfg(windows)]
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

static DARK_MODE: AtomicBool = AtomicBool::new(false);
/// 已应用到窗口的 DWM 深浅色标记：0 = 未应用，1 = 浅色，2 = 深色。
static APPLIED_CHROME: AtomicU8 = AtomicU8::new(0);
/// 上次同步时窗口的系统外观（0 = 浅色，1 = 深色），用于发现 gpui 在系统主题
/// 变化时重写 `DWMWA_USE_IMMERSIVE_DARK_MODE`。
static APPLIED_APPEARANCE: AtomicU8 = AtomicU8::new(0);

#[derive(Clone, Copy)]
pub struct Palette {
    pub window: Hsla,
    pub ink: Hsla,
    pub ink_soft: Hsla,
    pub muted: Hsla,
    pub faint: Hsla,
    pub line: Hsla,
    pub line_soft: Hsla,
    pub line_strong: Hsla,
    pub card: Hsla,
    pub sidebar: Hsla,
    pub control: Hsla,
    pub control_hover: Hsla,
    pub control_active: Hsla,
    pub accent: Hsla,
    pub accent_hover: Hsla,
    pub accent_active: Hsla,
    pub accent_soft: Hsla,
    pub accent_text: Hsla,
    pub accent_text_hover: Hsla,
    pub on_accent: Hsla,
    pub danger: Hsla,
    pub danger_hover: Hsla,
    pub danger_active: Hsla,
    pub danger_soft: Hsla,
    pub danger_line: Hsla,
    pub on_danger: Hsla,
    pub success: Hsla,
    pub success_soft: Hsla,
    pub success_line: Hsla,
    pub layer: Hsla,
    pub chip: Hsla,
    pub chip_fg: Hsla,
    pub menu: Hsla,
    pub menu_fg: Hsla,
    /// 弹窗卡片：与页面卡片同调的**不透明**浮起层——`card` 是 0.10/0.70 的透明
    /// 玻璃，直接复用会让弹窗底比卡片更暗（透出根背景），所以这里取合成后的实色，
    /// 保证弹窗自身遮住身后内容（`occlude()` 只挡命中、不挡渲染）。
    pub float: Hsla,
    pub nav_hover: Hsla,
    pub nav_active: Hsla,
    pub nav_active_line: Hsla,
    pub selection: Hsla,
    pub scrim: Hsla,
    pub switch_track: Hsla,
    pub switch_thumb: Hsla,
    pub switch_on: Hsla,
    pub switch_glow: Hsla,
    pub dialog_shadow: Hsla,
    pub keycap_empty_bg: Hsla,
    pub keycap_empty_border: Hsla,
    pub keycap_bound_bg: Hsla,
    pub keycap_bound_border: Hsla,
    pub keycap_bound_hover: Hsla,
    pub keycap_bound_ring: Hsla,
    pub keycap_bound_active: Hsla,
    pub keycap_bound_fg: Hsla,
    pub keycap_selected_bg: Hsla,
    pub keycap_selected_border: Hsla,
    pub keycap_selected_fg: Hsla,
    pub keycap_selected_hover_bg: Hsla,
    pub keycap_selected_active_bg: Hsla,
    pub keycap_disabled_bg: Hsla,
    pub keycap_disabled_border: Hsla,
}

fn rgb_hex(hex: u32) -> Hsla {
    Hsla::from(rgb(hex))
}

fn black_alpha(alpha: f32) -> Hsla {
    rgb_hex(0x000000).opacity(alpha)
}

fn white_alpha(alpha: f32) -> Hsla {
    rgb_hex(0xffffff).opacity(alpha)
}

impl Palette {
    fn light() -> Self {
        let accent = rgb_hex(0x2f80e4);
        let accent_text = rgb_hex(0x1f5fb0);
        let accent_text_hover = rgb_hex(0x164a8c);
        let danger = rgb_hex(0xc42b1c);
        let success = rgb_hex(0x127a42);
        let ink = rgb_hex(0x16181d);
        let ink_soft = rgb_hex(0x3c414c);
        let muted = rgb_hex(0x5a606b);
        let faint = rgb_hex(0x666c79);
        Self {
            // 浅色 Mica 玻璃：根内容层 50% 冷灰（见 apply_kit_theme）+ 70% 白卡
            // + 62% 白控件，黑 alpha 描边/交互态分层（WinUI/Argus 浅色参数）。
            window: rgb_hex(0xf1f2f5),
            ink,
            ink_soft,
            muted,
            faint,
            line: black_alpha(0.085),
            line_soft: black_alpha(0.06),
            line_strong: black_alpha(0.14),
            card: white_alpha(0.70),
            sidebar: rgb_hex(0xeceef1).opacity(0.55),
            control: white_alpha(0.62),
            control_hover: white_alpha(0.78),
            control_active: rgb_hex(0xeceef1).opacity(0.75),
            accent,
            accent_hover: rgb_hex(0x4a91ea),
            accent_active: rgb_hex(0x2369c4),
            accent_text,
            accent_text_hover,
            accent_soft: accent.opacity(0.14),
            on_accent: rgb_hex(0xffffff),
            danger,
            danger_hover: rgb_hex(0xd43a2a),
            danger_active: rgb_hex(0xa72417),
            danger_soft: danger.opacity(0.10),
            danger_line: danger.opacity(0.30),
            on_danger: rgb_hex(0xffffff),
            success,
            success_soft: success.opacity(0.10),
            success_line: success.opacity(0.28),
            layer: black_alpha(0.04),
            chip: black_alpha(0.06),
            chip_fg: ink_soft,
            menu: rgb_hex(0xffffff),
            menu_fg: ink,
            float: rgb_hex(0xf7f8fa),
            nav_hover: black_alpha(0.04),
            nav_active: white_alpha(0.85),
            nav_active_line: black_alpha(0.08),
            selection: accent.opacity(0.22),
            scrim: black_alpha(0.40),
            switch_track: black_alpha(0.24),
            switch_thumb: rgb_hex(0xffffff),
            switch_on: accent,
            switch_glow: rgb_hex(0x6fb0ff),
            dialog_shadow: black_alpha(0.16),
            // 浅色 2D 毛玻璃键帽：冷白底 + 淡边，保证白卡上仍可见。
            keycap_empty_bg: rgb_hex(0xfdfeff),
            keycap_empty_border: black_alpha(0.07),
            keycap_bound_bg: accent.opacity(0.14),
            keycap_bound_border: accent.opacity(0.16),
            keycap_bound_hover: accent.opacity(0.24),
            keycap_bound_ring: accent.opacity(0.42),
            keycap_bound_active: accent.opacity(0.26),
            keycap_bound_fg: accent_text,
            keycap_selected_bg: accent.opacity(0.32),
            keycap_selected_border: accent.opacity(0.55),
            keycap_selected_fg: accent_text_hover,
            keycap_selected_hover_bg: accent.opacity(0.40),
            keycap_selected_active_bg: accent.opacity(0.46),
            keycap_disabled_bg: rgb_hex(0xf7f8fa),
            keycap_disabled_border: black_alpha(0.05),
        }
    }

    fn dark() -> Self {
        let accent = rgb_hex(0x4f97ee);
        let keycap_blue = rgb_hex(0x9cc8ff);
        let danger = rgb_hex(0xff6a5c);
        let success = rgb_hex(0x6ee7a8);
        let ink = rgb_hex(0xf4f6f9);
        let ink_soft = rgb_hex(0xc6ccd7);
        let muted = rgb_hex(0xc6ccd7);
        let faint = rgb_hex(0xa2aab8);
        Self {
            window: rgb_hex(0x0c1018),
            ink,
            ink_soft,
            muted,
            faint,
            line: white_alpha(0.16),
            line_soft: white_alpha(0.09),
            line_strong: white_alpha(0.26),
            card: white_alpha(0.10),
            sidebar: white_alpha(0.045),
            control: white_alpha(0.14),
            control_hover: white_alpha(0.20),
            control_active: white_alpha(0.10),
            accent,
            accent_hover: rgb_hex(0x6aa6f5),
            accent_active: rgb_hex(0x3f85db),
            accent_soft: accent.opacity(0.20),
            accent_text: accent,
            accent_text_hover: rgb_hex(0x6aa6f5),
            on_accent: rgb_hex(0xffffff),
            danger,
            danger_hover: rgb_hex(0xff8074),
            danger_active: rgb_hex(0xe85a4d),
            danger_soft: danger.opacity(0.18),
            danger_line: danger.opacity(0.32),
            on_danger: rgb_hex(0xffffff),
            success,
            success_soft: success.opacity(0.16),
            success_line: success.opacity(0.28),
            layer: white_alpha(0.045),
            chip: white_alpha(0.08),
            chip_fg: ink,
            menu: rgb_hex(0x18202c),
            menu_fg: ink,
            // 中性深灰：页面卡片（#16171b）之上提亮一档，不走白 alpha
            // （叠在 #0c1018 蓝底上会带出蓝调，弹窗发蓝即源于此）。
            float: rgb_hex(0x242528),
            nav_hover: white_alpha(0.06),
            nav_active: white_alpha(0.16),
            nav_active_line: white_alpha(0.26),
            selection: accent.opacity(0.20),
            scrim: black_alpha(0.45),
            switch_track: black_alpha(0.32),
            switch_thumb: rgb_hex(0xffffff),
            switch_on: rgb_hex(0x478fe6),
            switch_glow: rgb_hex(0x8fc8ff),
            dialog_shadow: black_alpha(0.45),
            keycap_empty_bg: white_alpha(0.14),
            keycap_empty_border: white_alpha(0.12),
            keycap_bound_bg: accent.opacity(0.16),
            keycap_bound_border: accent.opacity(0.38),
            keycap_bound_hover: accent.opacity(0.24),
            keycap_bound_ring: accent.opacity(0.55),
            keycap_bound_active: accent.opacity(0.28),
            keycap_bound_fg: keycap_blue,
            keycap_selected_bg: accent.opacity(0.30),
            keycap_selected_border: accent.opacity(0.65),
            keycap_selected_fg: keycap_blue,
            keycap_selected_hover_bg: accent.opacity(0.36),
            keycap_selected_active_bg: accent.opacity(0.40),
            keycap_disabled_bg: white_alpha(0.04),
            keycap_disabled_border: white_alpha(0.06),
        }
    }
}

static LIGHT_PALETTE: LazyLock<Palette> = LazyLock::new(Palette::light);
static DARK_PALETTE: LazyLock<Palette> = LazyLock::new(Palette::dark);

pub fn palette() -> &'static Palette {
    if DARK_MODE.load(Ordering::Relaxed) {
        &DARK_PALETTE
    } else {
        &LIGHT_PALETTE
    }
}

pub fn is_dark() -> bool {
    DARK_MODE.load(Ordering::Relaxed)
}

pub fn current_mode() -> ThemeMode {
    if is_dark() {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    }
}

pub fn card_bg() -> Hsla {
    palette().card
}

/// 弹窗卡片底色：不透明实色，与页面卡片同调但能完全遮住身后内容。
pub fn float_bg() -> Hsla {
    palette().float
}

pub fn sidebar_bg() -> Hsla {
    palette().sidebar
}

pub fn nav_active_bg() -> Hsla {
    palette().nav_active
}

/// 浮起玻璃控件：常态底色（浅色半透明白，深色轻微提亮）。
pub fn raised_bg() -> Hsla {
    if is_dark() {
        white_alpha(0.16)
    } else {
        white_alpha(0.85)
    }
}

/// 浮起玻璃控件：按下/选中时的压低底色。
pub fn raised_active() -> Hsla {
    if is_dark() {
        white_alpha(0.10)
    } else {
        white_alpha(0.62)
    }
}

/// 浮起玻璃控件：边缘描边色。
pub fn raised_border() -> Hsla {
    if is_dark() {
        white_alpha(0.24)
    } else {
        black_alpha(0.16)
    }
}

/// 强调/开启态浮起控件：柔和强调底色。
pub fn raised_accent_bg() -> Hsla {
    let accent = palette().accent;
    if is_dark() {
        accent.opacity(0.18)
    } else {
        accent.opacity(0.16)
    }
}

/// 强调控件悬停态底色。
pub fn raised_accent_hover_bg() -> Hsla {
    let accent = palette().accent;
    if is_dark() {
        accent.opacity(0.26)
    } else {
        accent.opacity(0.22)
    }
}

/// 强调控件按下态底色。
pub fn accent_pressed_bg() -> Hsla {
    let accent = palette().accent;
    if is_dark() {
        accent.opacity(0.34)
    } else {
        accent.opacity(0.28)
    }
}

/// 危险控件悬停态底色（浅色压到 0.10，保证 `danger` 前景仍 ≥4.5）。
pub fn danger_hover_bg() -> Hsla {
    let danger = palette().danger;
    if is_dark() {
        danger.opacity(0.24)
    } else {
        danger.opacity(0.10)
    }
}

/// 危险控件按下态底色（浅色 0.14，`danger` 前景约 4.5）。
pub fn danger_pressed_bg() -> Hsla {
    let danger = palette().danger;
    if is_dark() {
        danger.opacity(0.32)
    } else {
        danger.opacity(0.14)
    }
}

/// 开关外层阴影：深色常态投影，开启时叠两层克制的荧光光晕、悬停增强为三层；
/// 浅色不做荧光（亮色叠亮底只会发雾），只留轻投影，悬停补一层很淡的强调外晕。
pub fn switch_shadow(checked: bool, hovered: bool) -> Vec<BoxShadow> {
    let dark = is_dark();
    let mut shadows = vec![BoxShadow {
        color: if dark {
            black_alpha(0.28)
        } else {
            black_alpha(0.10)
        },
        offset: point(px(0.0), px(1.0)),
        blur_radius: px(3.0),
        spread_radius: px(0.0),
        inset: false,
    }];
    if !dark {
        if checked && hovered {
            shadows.push(BoxShadow {
                color: palette().accent.opacity(0.12),
                offset: point(px(0.0), px(0.0)),
                blur_radius: px(6.0),
                spread_radius: px(0.0),
                inset: false,
            });
        }
        return shadows;
    }
    if checked {
        let p = palette();
        let glow = |color: Hsla, blur: f32, spread: f32| BoxShadow {
            color,
            offset: point(px(0.0), px(0.0)),
            blur_radius: px(blur),
            spread_radius: px(spread),
            inset: false,
        };
        if hovered {
            // 悬停：近晕贴边勾亮，中晕出彩，远晕把荧光融进背景。
            shadows.push(glow(p.switch_glow.opacity(0.56), 9.0, 1.0));
            shadows.push(glow(p.accent.opacity(0.40), 18.0, 2.0));
            shadows.push(glow(p.accent.opacity(0.22), 30.0, 3.0));
        } else {
            // 常态：偏白的亮蓝紧贴轨道边缘，薄薄一层主题色中晕，不做大范围扩散。
            shadows.push(glow(p.switch_glow.opacity(0.32), 6.0, 0.0));
            shadows.push(glow(p.accent.opacity(0.16), 11.0, 0.0));
        }
    }
    shadows
}

/// X 字形荧光光斑：沿 X 两条笔画分布的 3px 小点各挂这组阴影，叠加成贴字形的辉光
/// （不用 26×26 圆角方块底板/方块阴影）。结构与开启态开关悬停的三层光晕一致
/// （blur 9/18/30、spread 1/2/3），按 125% 实机像素校准到与蓝色开关悬停同强度：
/// 仅深色启用，单点 alpha 取 `danger_hover` 0.44 + `danger` 0.32/0.24（9 点沿笔画重叠叠出亮度）；
/// 浅色返回空集（白底叠红只会成粉红污点）。
pub fn danger_x_glow_dot() -> Vec<BoxShadow> {
    // 浅色不做荧光点阵：白底上叠红只会成粉红污点，悬停只保留红色字形。
    if !is_dark() {
        return Vec::new();
    }
    let p = palette();
    let glow = |color: Hsla, blur: f32, spread: f32| BoxShadow {
        color,
        offset: point(px(0.0), px(0.0)),
        blur_radius: px(blur),
        spread_radius: px(spread),
        inset: false,
    };
    vec![
        glow(p.danger_hover.opacity(0.44), 9.0, 1.0),
        glow(p.danger.opacity(0.32), 18.0, 2.0),
        glow(p.danger.opacity(0.24), 30.0, 3.0),
    ]
}

/// 开关描边：深色开启时亮蓝描边（悬停更亮）；浅色开启用实心强调蓝，关闭沿用中性描边。
pub fn switch_border(checked: bool, hovered: bool) -> Hsla {
    if checked {
        if is_dark() {
            switch_glow().opacity(if hovered { 0.85 } else { 0.58 })
        } else {
            palette().accent
        }
    } else {
        line_strong()
    }
}

pub fn dialog_shadow() -> Vec<BoxShadow> {
    let dark = is_dark();
    let mut shadows = vec![BoxShadow {
        color: palette().dialog_shadow,
        offset: point(px(0.0), if dark { px(24.0) } else { px(16.0) }),
        blur_radius: px(if dark { 50.0 } else { 48.0 }),
        spread_radius: px(0.0),
        inset: false,
    }];
    if !dark {
        // 浅色补一层近距小阴影，让弹窗边缘“贴住”而不是化成一圈灰晕。
        shadows.push(BoxShadow {
            color: black_alpha(0.06),
            offset: point(px(0.0), px(2.0)),
            blur_radius: px(8.0),
            spread_radius: px(0.0),
            inset: false,
        });
    }
    shadows
}

/// 窗口根遮罩：深色用半透明窗底色压住 Mica 让玻璃卡片叠上去；浅色根内容层由
/// GPUI Kit `theme.colors.background`（50% 冷灰）提供，这里保持透明避免叠两层盖住 Mica。
pub fn veil() -> Hsla {
    if is_dark() {
        palette().window.opacity(0.80)
    } else {
        palette().window.opacity(0.0)
    }
}

pub fn ink() -> Hsla {
    palette().ink
}
pub fn ink_soft() -> Hsla {
    palette().ink_soft
}
pub fn muted() -> Hsla {
    palette().muted
}
pub fn faint() -> Hsla {
    palette().faint
}
pub fn line() -> Hsla {
    palette().line
}
pub fn line_soft() -> Hsla {
    palette().line_soft
}
pub fn line_strong() -> Hsla {
    palette().line_strong
}
pub fn accent() -> Hsla {
    palette().accent
}
pub fn accent_active() -> Hsla {
    palette().accent_active
}
pub fn accent_soft() -> Hsla {
    palette().accent_soft
}
/// 浅色文字用强调色：压暗一档保证小字对比度（`accent` 只做填充/图形）。
pub fn accent_text() -> Hsla {
    palette().accent_text
}
pub fn accent_text_hover() -> Hsla {
    palette().accent_text_hover
}
pub fn accent_line() -> Hsla {
    if is_dark() {
        palette().accent.opacity(0.34)
    } else {
        palette().accent.opacity(0.45)
    }
}
pub fn switch_on() -> Hsla {
    palette().switch_on
}
pub fn switch_glow() -> Hsla {
    palette().switch_glow
}
pub fn control() -> Hsla {
    palette().control
}
pub fn danger() -> Hsla {
    palette().danger
}
pub fn danger_soft() -> Hsla {
    palette().danger_soft
}
pub fn danger_line() -> Hsla {
    palette().danger_line
}
pub fn success() -> Hsla {
    palette().success
}
pub fn success_soft() -> Hsla {
    palette().success_soft
}
pub fn success_line() -> Hsla {
    palette().success_line
}
pub fn layer() -> Hsla {
    palette().layer
}
pub fn chip() -> Hsla {
    palette().chip
}
pub fn chip_fg() -> Hsla {
    palette().chip_fg
}
pub fn scrim() -> Hsla {
    palette().scrim
}

/// Applies the current mode's palette to GPUI Kit's semantic tokens.
fn apply_kit_theme(cx: &mut App) {
    let p = palette();
    Theme::update(cx, |theme| {
        theme.font_family = "MiSans".into();
        theme.font_size = px(13.0);
        theme.radius = px(8.0);
        theme.radius_lg = px(12.0);
        // 组件层平面化；开关荧光光晕与弹窗阴影走自绘 shadow。
        theme.shadow = false;
        theme.focus_ring = true;

        // 深色窗口根背景保持透明让 Mica 透出；浅色用 50% 冷灰内容层（WinUI
        // LayerFillColorDefault 等价）——既让 Mica 透出，又给 `input_background()`
        // 留出淡底色，不会让输入框变透明。
        theme.colors.background = if is_dark() {
            p.window.opacity(0.0)
        } else {
            p.window.opacity(0.50)
        };
        theme.colors.foreground = p.ink;
        theme.colors.border = p.line;
        // `input` 在 GPUI Kit 里主要当输入框/按钮边框色，也被 InputGroup/NumberInput
        // 当禁用或步进按钮的淡填充底色；浅色需要实边框，用 `line_strong`。
        theme.colors.input = if is_dark() { p.control } else { p.line_strong };
        theme.colors.caret = p.accent;

        theme.colors.primary = p.accent;
        theme.colors.primary_hover = p.accent_hover;
        theme.colors.primary_active = p.accent_active;
        theme.colors.primary_foreground = p.on_accent;

        theme.colors.accent = p.nav_hover;
        theme.colors.accent_foreground = p.ink;

        theme.colors.secondary = p.control;
        theme.colors.secondary_hover = p.control_hover;
        theme.colors.secondary_active = p.control_active;
        theme.colors.secondary_foreground = p.ink;

        theme.colors.muted = p.layer;
        theme.colors.muted_foreground = p.muted;

        theme.colors.popover = p.menu;
        theme.colors.popover_foreground = p.menu_fg;

        theme.colors.button = p.control;
        theme.colors.button_hover = p.control_hover;
        theme.colors.button_active = p.control_active;
        theme.colors.button_foreground = p.ink;

        theme.colors.button_primary = p.accent;
        theme.colors.button_primary_hover = p.accent_hover;
        theme.colors.button_primary_active = p.accent_active;
        theme.colors.button_primary_foreground = p.on_accent;

        theme.colors.button_secondary = p.control;
        theme.colors.button_secondary_hover = p.control_hover;
        theme.colors.button_secondary_active = p.control_active;
        theme.colors.button_secondary_foreground = p.ink;

        theme.colors.sidebar = p.sidebar;
        theme.colors.sidebar_foreground = p.ink;
        theme.colors.sidebar_border = p.line;
        theme.colors.sidebar_accent = p.nav_active;
        theme.colors.sidebar_accent_foreground = p.ink;
        theme.colors.sidebar_primary = p.accent;
        theme.colors.sidebar_primary_foreground = p.on_accent;

        theme.colors.title_bar = p.window.opacity(0.0);
        theme.colors.title_bar_border = p.line_soft;

        theme.colors.danger = p.danger;
        theme.colors.danger_hover = p.danger_hover;
        theme.colors.danger_active = p.danger_active;
        theme.colors.danger_foreground = p.on_danger;
        theme.colors.button_danger = p.danger;
        theme.colors.button_danger_hover = p.danger_hover;
        theme.colors.button_danger_active = p.danger_active;
        theme.colors.button_danger_foreground = p.on_danger;

        theme.colors.success = p.success;
        theme.colors.success_foreground = p.on_accent;
        theme.colors.switch = p.switch_track;
        theme.colors.switch_thumb = p.switch_thumb;
        theme.colors.selection = p.selection;
        theme.colors.overlay = p.scrim;

        theme.colors.group_box = p.layer;
        theme.colors.list = p.window.opacity(0.0);
        theme.colors.list_hover = p.nav_hover;
        theme.colors.list_active = if is_dark() {
            p.nav_active
        } else {
            p.accent_soft
        };
        theme.colors.list_active_border = p.accent;
        theme.colors.link = p.accent_text;
        theme.colors.link_hover = p.accent_text_hover;
        theme.colors.ring = p.accent_text;
        theme.colors.scrollbar = p.window.opacity(0.0);
        theme.colors.scrollbar_thumb = p.line_strong;
        theme.colors.scrollbar_thumb_hover = p.muted;
    });
}

fn resolve_mode(system: ThemeMode, preference: ThemePreference) -> ThemeMode {
    match preference {
        ThemePreference::Light => ThemeMode::Light,
        ThemePreference::Dark => ThemeMode::Dark,
        ThemePreference::System => system,
    }
}

/// Initial install before the first window exists (uses persisted preference).
pub fn install(cx: &mut App, preference: ThemePreference) {
    let mode = resolve_mode(ThemeMode::from(cx.window_appearance()), preference);
    DARK_MODE.store(mode.is_dark(), Ordering::Relaxed);
    Theme::change(mode, None, cx);
    apply_kit_theme(cx);
}

fn chrome_code(dark: bool) -> u8 {
    u8::from(dark) + 1
}

fn chrome_dirty(dark: bool, appearance: ThemeMode) -> bool {
    APPLIED_CHROME.load(Ordering::Relaxed) != chrome_code(dark)
        || APPLIED_APPEARANCE.load(Ordering::Relaxed) != u8::from(appearance.is_dark())
}

fn mark_chrome(dark: bool, appearance: ThemeMode) {
    APPLIED_CHROME.store(chrome_code(dark), Ordering::Relaxed);
    APPLIED_APPEARANCE.store(u8::from(appearance.is_dark()), Ordering::Relaxed);
}

/// 把应用主题同步到窗口级 DWM 属性：
/// 1) `DWMWA_USE_IMMERSIVE_DARK_MODE` 对齐应用主题（决定 Mica/Acrylic 着色）；
/// 2) 经 `Opaque` → `MicaBackdrop` 刷新 `DWMWA_SYSTEMBACKDROP_TYPE`，让 DWM 按新
///    标记重新着色（直接重设同一值不会生效）。
///
/// 返回 DWM 标记是否写入成功；失败时不记为已应用，下次 `sync` 会重试。
#[cfg(windows)]
fn apply_window_chrome(window: &mut Window, dark: bool) -> bool {
    let hwnd = window
        .window_handle()
        .ok()
        .and_then(|handle| match handle.as_raw() {
            RawWindowHandle::Win32(win32) => Some(win32.hwnd.get()),
            _ => None,
        });
    let mut applied = false;
    if let Some(hwnd) = hwnd {
        applied = kf_win::set_window_dark_mode(hwnd, dark);
        if !applied {
            kf_log::log_warn!(
                target: "panel/theme",
                "设置窗口深浅色标记失败（hwnd={hwnd:#x}, dark={dark}），将保留旧色调并在下次同步重试"
            );
        }
    }
    window.set_background_appearance(WindowBackgroundAppearance::Opaque);
    window.set_background_appearance(WindowBackgroundAppearance::MicaBackdrop);
    applied
}

/// 非 Windows 目标没有 DWM 属性，只刷新窗口背景外观。
#[cfg(not(windows))]
fn apply_window_chrome(window: &mut Window, dark: bool) -> bool {
    let _ = dark;
    window.set_background_appearance(WindowBackgroundAppearance::Opaque);
    window.set_background_appearance(WindowBackgroundAppearance::MicaBackdrop);
    true
}

/// 开窗后首帧前调用：按应用主题设置窗口标记并启用 Mica，避免首帧闪错色。
pub(crate) fn prepare_window(window: &mut Window) {
    let dark = is_dark();
    let appearance = ThemeMode::from(window.appearance());
    if apply_window_chrome(window, dark) {
        mark_chrome(dark, appearance);
    }
}

/// Applies the current preference (System follows window appearance);
/// returns `true` when the resolved mode changed.
pub fn sync(window: &mut Window, cx: &mut App, preference: ThemePreference) -> bool {
    let appearance = ThemeMode::from(window.appearance());
    let mode = resolve_mode(appearance, preference);
    let changed = mode != current_mode();
    let dark = mode.is_dark();
    let dirty = chrome_dirty(dark, appearance);
    if !changed && !dirty {
        return false;
    }
    if changed {
        DARK_MODE.store(dark, Ordering::Relaxed);
        Theme::change(mode, Some(window), cx);
        apply_kit_theme(cx);
    }
    if dirty && apply_window_chrome(window, dark) {
        mark_chrome(dark, appearance);
    }
    changed
}
