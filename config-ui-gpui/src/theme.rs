//! GPUI 设置面板主题：Argus 信息层级 + VXE 半透明玻璃材质。
//!
//! 界面主题支持「浅色 / 深色 / 跟随系统」三态偏好（持久化于 `data/ui-prefs.json`）；
//! 强调色固定为 VXE 蓝（浅 `#2f80e4` / 深 `#4f97ee`）。
//! 表面一律使用半透明实体色（无渐变），由窗口级 Mica/Acrylic 背景提供玻璃质感；
//! 组件层 GPUI Kit 语义令牌和自绘元素共用同一套 [`Palette`]，页面内不再写死颜色。

use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

use config_ui_reactor::services::ui_prefs::ThemePreference;
use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::*;

static DARK_MODE: AtomicBool = AtomicBool::new(false);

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
    pub highlight: Hsla,
    pub edge: Hsla,
    pub card: Hsla,
    pub sidebar: Hsla,
    pub control: Hsla,
    pub control_hover: Hsla,
    pub control_active: Hsla,
    pub accent: Hsla,
    pub accent_hover: Hsla,
    pub accent_active: Hsla,
    pub accent_soft: Hsla,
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
    pub nav_hover: Hsla,
    pub nav_active: Hsla,
    pub nav_active_line: Hsla,
    pub selection: Hsla,
    pub scrim: Hsla,
    pub switch_track: Hsla,
    pub switch_thumb: Hsla,
    pub switch_on: Hsla,
    pub dialog_shadow: Hsla,
    pub keycap_empty_border: Hsla,
    pub keycap_bound_bg: Hsla,
    pub keycap_bound_border: Hsla,
    pub keycap_bound_hover: Hsla,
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
        let danger = rgb_hex(0xc42b1c);
        let success = rgb_hex(0x1a9e57);
        let ink = rgb_hex(0x16181d);
        let ink_soft = rgb_hex(0x3c414c);
        let muted = rgb_hex(0x5b606b);
        let faint = rgb_hex(0x6e7482);
        Self {
            window: rgb_hex(0xf3f3f3),
            ink,
            ink_soft,
            muted,
            faint,
            line: black_alpha(0.10),
            line_soft: black_alpha(0.05),
            line_strong: black_alpha(0.16),
            highlight: white_alpha(0.78),
            edge: black_alpha(0.06),
            card: white_alpha(0.66),
            sidebar: white_alpha(0.40),
            control: white_alpha(0.68),
            control_hover: white_alpha(0.88),
            control_active: white_alpha(0.56),
            accent,
            accent_hover: rgb_hex(0x4a91ea),
            accent_active: rgb_hex(0x2369c4),
            accent_soft: accent.opacity(0.12),
            on_accent: rgb_hex(0xffffff),
            danger,
            danger_hover: rgb_hex(0xd43a2a),
            danger_active: rgb_hex(0xa72417),
            danger_soft: danger.opacity(0.10),
            danger_line: danger.opacity(0.30),
            on_danger: rgb_hex(0xffffff),
            success,
            success_soft: success.opacity(0.10),
            success_line: success.opacity(0.24),
            layer: black_alpha(0.04),
            chip: black_alpha(0.05),
            chip_fg: ink_soft,
            menu: rgb_hex(0xf3f6fb),
            menu_fg: ink,
            nav_hover: black_alpha(0.04),
            nav_active: white_alpha(0.82),
            nav_active_line: black_alpha(0.12),
            selection: accent.opacity(0.15),
            scrim: black_alpha(0.28),
            switch_track: black_alpha(0.16),
            switch_thumb: rgb_hex(0xffffff),
            switch_on: accent,
            dialog_shadow: black_alpha(0.18),
            keycap_empty_border: black_alpha(0.14),
            keycap_bound_bg: success.opacity(0.08),
            keycap_bound_border: success.opacity(0.30),
            keycap_bound_hover: success.opacity(0.14),
            keycap_disabled_bg: black_alpha(0.04),
            keycap_disabled_border: black_alpha(0.05),
        }
    }

    fn dark() -> Self {
        let accent = rgb_hex(0x4f97ee);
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
            highlight: white_alpha(0.18),
            edge: black_alpha(0.28),
            card: white_alpha(0.10),
            sidebar: white_alpha(0.045),
            control: white_alpha(0.14),
            control_hover: white_alpha(0.20),
            control_active: white_alpha(0.10),
            accent,
            accent_hover: rgb_hex(0x6aa6f5),
            accent_active: rgb_hex(0x3f85db),
            accent_soft: accent.opacity(0.20),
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
            nav_hover: white_alpha(0.06),
            nav_active: white_alpha(0.16),
            nav_active_line: white_alpha(0.26),
            selection: accent.opacity(0.20),
            scrim: black_alpha(0.45),
            switch_track: black_alpha(0.32),
            switch_thumb: ink,
            switch_on: rgb_hex(0x3a76c4),
            dialog_shadow: black_alpha(0.45),
            keycap_empty_border: white_alpha(0.18),
            keycap_bound_bg: success.opacity(0.12),
            keycap_bound_border: success.opacity(0.34),
            keycap_bound_hover: success.opacity(0.20),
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

pub fn sidebar_bg() -> Hsla {
    palette().sidebar
}

pub fn nav_active_bg() -> Hsla {
    palette().nav_active
}

/// 浮起玻璃控件：常态底色（浅色偏白实感，深色轻微提亮）。
pub fn raised_bg() -> Hsla {
    if is_dark() {
        white_alpha(0.16)
    } else {
        white_alpha(0.82)
    }
}

/// 浮起玻璃控件：按下/选中时的压低底色。
pub fn raised_active() -> Hsla {
    if is_dark() {
        white_alpha(0.10)
    } else {
        white_alpha(0.70)
    }
}

/// 浮起玻璃控件：边缘描边色。
pub fn raised_border() -> Hsla {
    if is_dark() {
        white_alpha(0.24)
    } else {
        black_alpha(0.12)
    }
}

/// 强调/开启态浮起控件：柔和强调底色。
pub fn raised_accent_bg() -> Hsla {
    let accent = palette().accent;
    if is_dark() {
        accent.opacity(0.18)
    } else {
        accent.opacity(0.14)
    }
}

/// 强调控件悬停态底色。
pub fn raised_accent_hover_bg() -> Hsla {
    let accent = palette().accent;
    if is_dark() {
        accent.opacity(0.26)
    } else {
        accent.opacity(0.20)
    }
}

/// 强调控件按下态底色。
pub fn accent_pressed_bg() -> Hsla {
    let accent = palette().accent;
    if is_dark() {
        accent.opacity(0.34)
    } else {
        accent.opacity(0.26)
    }
}

/// 危险控件悬停态底色。
pub fn danger_hover_bg() -> Hsla {
    let danger = palette().danger;
    if is_dark() {
        danger.opacity(0.24)
    } else {
        danger.opacity(0.16)
    }
}

/// 危险控件按下态底色。
pub fn danger_pressed_bg() -> Hsla {
    let danger = palette().danger;
    if is_dark() {
        danger.opacity(0.32)
    } else {
        danger.opacity(0.22)
    }
}

/// 浮起控件基础阴影：内侧顶部白色高光 + 内侧底部暗边 + 外侧柔和投影。
fn raised_shadow_layers() -> Vec<BoxShadow> {
    let dark = is_dark();
    vec![
        BoxShadow {
            color: if dark {
                white_alpha(0.24)
            } else {
                white_alpha(0.95)
            },
            offset: point(px(0.0), px(1.0)),
            blur_radius: px(0.0),
            spread_radius: px(0.0),
            inset: true,
        },
        BoxShadow {
            color: if dark {
                black_alpha(0.30)
            } else {
                black_alpha(0.06)
            },
            offset: point(px(0.0), px(-1.0)),
            blur_radius: px(0.0),
            spread_radius: px(0.0),
            inset: true,
        },
        BoxShadow {
            color: if dark {
                black_alpha(0.26)
            } else {
                black_alpha(0.10)
            },
            offset: if dark {
                point(px(0.0), px(2.0))
            } else {
                point(px(0.0), px(1.0))
            },
            blur_radius: if dark { px(5.0) } else { px(3.0) },
            spread_radius: px(0.0),
            inset: false,
        },
    ]
}

/// 浮起控件外层阴影。
pub fn raised_shadow() -> Vec<BoxShadow> {
    raised_shadow_layers()
}

/// 按下态内凹阴影：顶部暗影更重，无外侧投影。
pub fn pressed_shadow() -> Vec<BoxShadow> {
    let dark = is_dark();
    vec![
        BoxShadow {
            color: if dark {
                black_alpha(0.36)
            } else {
                black_alpha(0.12)
            },
            offset: point(px(0.0), px(1.0)),
            blur_radius: px(2.0),
            spread_radius: px(0.0),
            inset: true,
        },
        BoxShadow {
            color: if dark {
                white_alpha(0.10)
            } else {
                white_alpha(0.45)
            },
            offset: point(px(0.0), px(-1.0)),
            blur_radius: px(0.0),
            spread_radius: px(0.0),
            inset: true,
        },
    ]
}

/// 强调/开启态浮起阴影：基础结构 + 强调色外光晕。
pub fn accent_shadow() -> Vec<BoxShadow> {
    let mut shadows = raised_shadow_layers();
    shadows.push(BoxShadow {
        color: palette()
            .accent
            .opacity(if is_dark() { 0.30 } else { 0.24 }),
        offset: point(px(0.0), px(2.0)),
        blur_radius: px(6.0),
        spread_radius: px(0.0),
        inset: false,
    });
    shadows
}

/// 危险态浮起阴影：基础结构 + 危险色外光晕。
pub fn danger_shadow() -> Vec<BoxShadow> {
    let mut shadows = raised_shadow_layers();
    shadows.push(BoxShadow {
        color: palette()
            .danger
            .opacity(if is_dark() { 0.24 } else { 0.18 }),
        offset: point(px(0.0), px(2.0)),
        blur_radius: px(6.0),
        spread_radius: px(0.0),
        inset: false,
    });
    shadows
}

/// 开关外层阴影：常态投影，开启时叠加强调色光晕。
pub fn switch_shadow(checked: bool) -> Vec<BoxShadow> {
    let dark = is_dark();
    let mut shadows = vec![BoxShadow {
        color: if dark {
            black_alpha(0.28)
        } else {
            black_alpha(0.14)
        },
        offset: point(px(0.0), px(1.0)),
        blur_radius: px(3.0),
        spread_radius: px(0.0),
        inset: false,
    }];
    if checked {
        shadows.push(BoxShadow {
            color: palette().accent.opacity(if dark { 0.34 } else { 0.28 }),
            offset: point(px(0.0), px(0.0)),
            blur_radius: px(6.0),
            spread_radius: px(0.0),
            inset: false,
        });
    }
    shadows
}

pub fn inset_highlight() -> Vec<BoxShadow> {
    let p = palette();
    vec![
        BoxShadow {
            color: p.highlight,
            offset: point(px(0.0), px(1.0)),
            blur_radius: px(0.0),
            spread_radius: px(0.0),
            inset: true,
        },
        BoxShadow {
            color: p.edge,
            offset: point(px(0.0), px(-1.0)),
            blur_radius: px(0.0),
            spread_radius: px(0.0),
            inset: true,
        },
    ]
}

pub fn dialog_shadow() -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: palette().dialog_shadow,
        offset: point(px(0.0), px(24.0)),
        blur_radius: px(50.0),
        spread_radius: px(0.0),
        inset: false,
    }]
}

/// 窗口根遮罩：先把未知亮度的 Mica/Acrylic 背景压到安全范围，再让玻璃卡片叠上去。
/// 不引入渐变，仅使用当前主题底色的半透明实体层。
pub fn veil() -> Hsla {
    if is_dark() {
        palette().window.opacity(0.80)
    } else {
        palette().window.opacity(0.72)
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
pub fn accent_hover() -> Hsla {
    palette().accent_hover
}
pub fn accent_active() -> Hsla {
    palette().accent_active
}
pub fn accent_soft() -> Hsla {
    palette().accent_soft
}
pub fn accent_line() -> Hsla {
    palette().accent.opacity(0.34)
}
pub fn switch_on() -> Hsla {
    palette().switch_on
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
        theme.shadow = true;
        theme.focus_ring = true;

        // 窗口根背景保持透明，Mica/Acrylic 才能透出到半透明卡片。
        theme.colors.background = p.window.opacity(0.0);
        theme.colors.foreground = p.ink;
        theme.colors.border = p.line;
        theme.colors.input = p.control;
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
        theme.colors.list_active = p.nav_active;
        theme.colors.list_active_border = p.accent;
        theme.colors.link = p.accent;
        theme.colors.link_hover = p.accent_hover;
        theme.colors.ring = p.accent;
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

/// Applies the current preference (System follows window appearance);
/// returns `true` when the resolved mode changed.
pub fn sync(window: &mut Window, cx: &mut App, preference: ThemePreference) -> bool {
    let mode = resolve_mode(ThemeMode::from(window.appearance()), preference);
    if mode == current_mode() {
        return false;
    }
    DARK_MODE.store(mode.is_dark(), Ordering::Relaxed);
    Theme::change(mode, Some(window), cx);
    apply_kit_theme(cx);
    true
}
