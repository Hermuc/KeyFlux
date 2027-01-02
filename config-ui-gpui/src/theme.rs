//! GPUI 设置面板主题：Argus 信息层级 + Tern 式单层中性玻璃材质。
//!
//! 界面主题支持「浅色 / 深色 / 跟随系统」三态偏好（持久化于 `data/ui-prefs.json`）；
//! 强调色固定为 VXE 蓝（浅 `#2f80e4` / 深 `#4f97ee`）；浅色下蓝只做填充/图形，
//! 文字类用压暗一档的 `accent_text`（`#1f5fb0`）保证小字对比度；强调色只用于焦点环、
//! 主操作与开启态，导航选中与分组容器走中性亮度台阶。
//! 深/浅色：深色根遮罩为中性近实色 `#111214@0.88`；浅色内容层与标题栏统一实色冷灰
//! `#eef0f4`（不叠透明层，避免 Mica/壁纸色透上来混成脏灰），侧栏、白卡、控件走亮度
//! 台阶 + 细描边。线条分为 `line_soft`(4.5%) / `line`(8%) / `line_strong`(12%)。
//! 通过 `kf_win::apply_window_chrome` 把窗口深浅色标记与系统背板类型对齐应用主题
//! （浅色 Opaque / 深色 Mica）；组件层 GPUI Kit 语义令牌和自绘元素共用 [`Palette`]。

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
    pub window_veil: Hsla,
    pub root_bg: Hsla,
    pub title_bar_bg: Hsla,
    pub card_border: Option<Hsla>,
    pub control_border: Hsla,
    pub input_border: Hsla,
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
    pub selection: Hsla,
    pub scrim: Hsla,
    pub switch_track: Hsla,
    pub switch_thumb: Hsla,
    pub switch_on: Hsla,
    pub segment_track: Hsla,
    pub segment_thumb: Hsla,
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
        let ink = rgb_hex(0x181a1f);
        let ink_soft = rgb_hex(0x444a55);
        let muted = rgb_hex(0x666c77);
        let faint = rgb_hex(0x8a8f9a);
        let window = rgb_hex(0xeef0f4);
        let line = black_alpha(0.08);
        let line_strong = black_alpha(0.12);
        Self {
            // 浅色中性表面：实色冷灰窗底 `#eef0f4`，侧栏 `#f6f7f9`，卡片纯白 `#ffffff`；
            // 线条拆成 divider(4.5%) / border(8%) / hover(12%)。
            window,
            window_veil: window,
            root_bg: window,
            title_bar_bg: window,
            card_border: Some(line),
            control_border: line_strong,
            input_border: line_strong,
            ink,
            ink_soft,
            muted,
            faint,
            line,
            line_soft: black_alpha(0.045),
            line_strong,
            card: rgb_hex(0xffffff),
            sidebar: rgb_hex(0xf6f7f9),
            control: rgb_hex(0xffffff),
            control_hover: rgb_hex(0xf4f5f7),
            control_active: rgb_hex(0xeceef1),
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
            layer: black_alpha(0.035),
            chip: black_alpha(0.055),
            chip_fg: ink_soft,
            menu: rgb_hex(0xffffff),
            menu_fg: ink,
            float: rgb_hex(0xf7f8fa),
            nav_hover: black_alpha(0.04),
            nav_active: rgb_hex(0xe9ebee),
            selection: accent.opacity(0.22),
            scrim: black_alpha(0.35),
            switch_track: black_alpha(0.22),
            switch_thumb: rgb_hex(0xffffff),
            switch_on: accent,
            segment_track: rgb_hex(0xe6e8ee),
            segment_thumb: rgb_hex(0xffffff),
            dialog_shadow: black_alpha(0.12),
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
        let ink = rgb_hex(0xf2f3f5);
        let ink_soft = rgb_hex(0xb9bcc4);
        let muted = rgb_hex(0x8e919a);
        let faint = rgb_hex(0x6a6d76);
        let window = rgb_hex(0x111214);
        let line = white_alpha(0.075);
        let control = rgb_hex(0x222329);
        Self {
            // 中性灰表面：不再用白 alpha 叠在蓝黑底上；页面/侧栏/分组/控件走亮度台阶。
            window,
            window_veil: window.opacity(0.88),
            root_bg: window.opacity(0.0),
            title_bar_bg: window.opacity(0.0),
            card_border: None,
            control_border: line.opacity(0.0),
            input_border: control,
            ink,
            ink_soft,
            muted,
            faint,
            line,
            line_soft: white_alpha(0.045),
            line_strong: white_alpha(0.12),
            card: rgb_hex(0x1b1c20),
            sidebar: rgb_hex(0x16171b),
            control,
            control_hover: rgb_hex(0x2a2b31),
            control_active: rgb_hex(0x1d1e23),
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
            layer: white_alpha(0.035),
            chip: white_alpha(0.06),
            chip_fg: ink_soft,
            menu: rgb_hex(0x1c1d21),
            menu_fg: ink,
            // 中性深灰：页面卡片（#16171b）之上提亮一档，不走白 alpha
            // （叠在 #0c1018 蓝底上会带出蓝调，弹窗发蓝即源于此）。
            float: rgb_hex(0x242528),
            nav_hover: white_alpha(0.045),
            nav_active: white_alpha(0.075),
            selection: accent.opacity(0.20),
            scrim: black_alpha(0.38),
            switch_track: white_alpha(0.18),
            switch_thumb: rgb_hex(0xffffff),
            switch_on: rgb_hex(0x478fe6),
            segment_track: rgb_hex(0x17181c),
            segment_thumb: rgb_hex(0x2b2c32),
            dialog_shadow: black_alpha(0.35),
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

/// 卡片描边色：浅色 8% 细边，深色为 None（不加边框，几何尺寸不变）。
pub fn card_border_color() -> Option<Hsla> {
    palette().card_border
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

/// 浮起玻璃控件：常态底色（中性控制表面，不叠白 alpha）。
pub fn raised_bg() -> Hsla {
    palette().control
}

/// 浮起玻璃控件：按下/选中时的压低底色。
pub fn raised_active() -> Hsla {
    palette().control_active
}

/// 浮起玻璃控件：边缘描边色（色板直读：浅色 12% 细边，深色透明）。
pub fn raised_border() -> Hsla {
    palette().control_border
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

/// 开关阴影：只留一层轻投影，不再叠加荧光光晕（与 Tern 设置页的安静开关一致）。
pub fn switch_shadow(_checked: bool, _hovered: bool) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: if is_dark() {
            black_alpha(0.20)
        } else {
            black_alpha(0.08)
        },
        offset: point(px(0.0), px(1.0)),
        blur_radius: px(2.0),
        spread_radius: px(0.0),
        inset: false,
    }]
}

/// 开关描边：开启态强调色细描边、关闭态强 hairline。
pub fn switch_border(checked: bool, hovered: bool) -> Hsla {
    if checked {
        palette().accent.opacity(if hovered { 1.0 } else { 0.9 })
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

/// 窗口根遮罩：色板直读（深色近实色半透明压 Mica，浅色实色防壁纸透色）。
pub fn veil() -> Hsla {
    palette().window_veil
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
/// 分段滑轨轨道底色：比卡片沉一档。
pub fn segment_track() -> Hsla {
    palette().segment_track
}
/// 分段滑轨选中药丸底色：比卡片亮一档（浅色为白）。
pub fn segment_thumb() -> Hsla {
    palette().segment_thumb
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
        // 组件层平面化；仅弹窗/提醒保留轻阴影，开关不再叠加荧光光晕。
        theme.shadow = false;
        theme.focus_ring = true;

        // 根背景、输入边框与标题栏令牌均直读色板，浅深差异集中在 `Palette` 字段维护。
        theme.colors.background = p.root_bg;
        theme.colors.foreground = p.ink;
        theme.colors.border = p.line;
        theme.colors.input = p.input_border;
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
        theme.colors.sidebar_border = p.line_soft;
        theme.colors.sidebar_accent = p.nav_active;
        theme.colors.sidebar_accent_foreground = p.ink;
        theme.colors.sidebar_primary = p.accent;
        theme.colors.sidebar_primary_foreground = p.on_accent;

        theme.colors.title_bar = p.title_bar_bg;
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

/// 窗口背板材质：浅色用实色不透明（Opaque），深色用 Mica；首帧创建与运行时切换共用。
pub fn backdrop_appearance() -> WindowBackgroundAppearance {
    if is_dark() {
        WindowBackgroundAppearance::MicaBackdrop
    } else {
        WindowBackgroundAppearance::Opaque
    }
}

/// 把应用主题同步到窗口级 DWM 属性与 GPUI 背板外观：
/// `kf_win::apply_window_chrome` 一次写入深浅色标记与系统背板类型
/// （浅色 `DWMSBT_NONE` / 深色 `DWMSBT_MAINWINDOW`），再单次设置 GPUI 背板外观。
///
/// 返回是否同步成功；失败时不记为已应用，下次 `sync` 会重试。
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
        applied = kf_win::apply_window_chrome(hwnd, dark, dark);
        if !applied {
            kf_log::log_warn!(
                target: "panel/theme",
                "设置窗口 DWM 主题或背板失败（hwnd={hwnd:#x}, dark={dark}），将在下次同步重试"
            );
        }
    }
    window.set_background_appearance(backdrop_appearance());
    applied
}

/// 非 Windows 目标没有 DWM 属性，只刷新窗口背景外观。
#[cfg(not(windows))]
fn apply_window_chrome(window: &mut Window, dark: bool) -> bool {
    let _ = dark;
    window.set_background_appearance(backdrop_appearance());
    true
}

/// 开窗后首帧前调用：按应用主题设置窗口深浅色与背板，避免首帧闪错色。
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
