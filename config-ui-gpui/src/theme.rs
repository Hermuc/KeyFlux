//! GPUI 面板主题：沿用 KeyFlux 冷蓝灰色板，控件样式由 GPUI Kit 语义主题承载。

use gpui_kit::component::theme::Theme;
use gpui_kit::*;

pub const PARCHMENT: u32 = 0xf2f5fa;
pub const IVORY: u32 = 0xf9fbfe;
pub const SAND: u32 = 0xe8eef5;
pub const WHITE: u32 = 0xffffff;
pub const NEAR_BLACK: u32 = 0x121415;
pub const CHARCOAL: u32 = 0x464d50;
pub const STONE_GRAY: u32 = 0x7b888c;
pub const ACCENT: u32 = 0x4980db;
pub const ACCENT_HOVER: u32 = 0x6591e7;
pub const ACCENT_SOFT: u32 = 0xe8effb;
pub const ERROR_CRIMSON: u32 = 0xb53333;
pub const ERROR_SOFT: u32 = 0xfbeaea;
pub const MUTED_GREEN: u32 = 0x5e7d5a;
pub const MUTED_GREEN_SOFT: u32 = 0xe3ecec;
pub const BORDER: u32 = 0xe1e6ef;
pub const BORDER_SOFT: u32 = 0xeaecf2;
pub const SIDEBAR: u32 = 0xeef2f8;
pub const CARD: u32 = 0xf9fbfe;
pub const CHIP_SOFT: u32 = 0xeef1f7;

pub fn install(cx: &mut App) {
    Theme::update(cx, |theme| {
        theme.font_family = "MiSans".into();
        theme.font_size = px(14.0);
        theme.radius = px(8.0);
        theme.radius_lg = px(12.0);
        theme.shadow = true;

        theme.colors.background = rgb(PARCHMENT).into();
        theme.colors.foreground = rgb(NEAR_BLACK).into();
        theme.colors.border = rgb(BORDER).into();
        theme.colors.input = rgb(WHITE).into();
        theme.colors.caret = rgb(ACCENT).into();

        theme.colors.primary = rgb(ACCENT).into();
        theme.colors.primary_hover = rgb(ACCENT_HOVER).into();
        theme.colors.primary_active = rgb(ACCENT).into();
        theme.colors.primary_foreground = rgb(WHITE).into();

        theme.colors.accent = rgb(ACCENT_SOFT).into();
        theme.colors.accent_foreground = rgb(NEAR_BLACK).into();

        theme.colors.secondary = rgb(SAND).into();
        theme.colors.secondary_hover = rgb(0xdfe7f2).into();
        theme.colors.secondary_active = rgb(0xd6e0ee).into();
        theme.colors.secondary_foreground = rgb(NEAR_BLACK).into();

        theme.colors.muted = rgb(SAND).into();
        theme.colors.muted_foreground = rgb(STONE_GRAY).into();

        theme.colors.popover = rgb(IVORY).into();
        theme.colors.popover_foreground = rgb(NEAR_BLACK).into();

        theme.colors.button = rgb(WHITE).into();
        theme.colors.button_hover = rgb(SAND).into();
        theme.colors.button_active = rgb(0xdde6f1).into();
        theme.colors.button_foreground = rgb(NEAR_BLACK).into();

        theme.colors.button_primary = rgb(ACCENT).into();
        theme.colors.button_primary_hover = rgb(ACCENT_HOVER).into();
        theme.colors.button_primary_active = rgb(ACCENT).into();
        theme.colors.button_primary_foreground = rgb(WHITE).into();

        theme.colors.button_secondary = rgb(SAND).into();
        theme.colors.button_secondary_hover = rgb(0xdfe7f2).into();
        theme.colors.button_secondary_active = rgb(0xd6e0ee).into();
        theme.colors.button_secondary_foreground = rgb(NEAR_BLACK).into();

        theme.colors.sidebar = rgb(SIDEBAR).into();
        theme.colors.sidebar_foreground = rgb(NEAR_BLACK).into();
        theme.colors.sidebar_border = rgb(BORDER).into();
        theme.colors.sidebar_accent = rgb(0xe3ebf8).into();
        theme.colors.sidebar_accent_foreground = rgb(NEAR_BLACK).into();
        theme.colors.sidebar_primary = rgb(ACCENT).into();
        theme.colors.sidebar_primary_foreground = rgb(WHITE).into();

        theme.colors.title_bar = rgb(IVORY).into();
        theme.colors.title_bar_border = rgb(BORDER).into();

        theme.colors.danger = rgb(ERROR_CRIMSON).into();
        theme.colors.danger_hover = rgb(0xc23c3c).into();
        theme.colors.danger_active = rgb(0x9e2c2c).into();
        theme.colors.danger_foreground = rgb(WHITE).into();

        theme.colors.success = rgb(MUTED_GREEN).into();
        theme.colors.success_foreground = rgb(WHITE).into();
        theme.colors.switch = rgb(0xcfd8e5).into();
        theme.colors.switch_thumb = rgb(WHITE).into();
        theme.colors.selection = rgb(0xdbe7fb).into();
        theme.colors.overlay = rgba(0x12141580).into();
    });
}

pub fn with_alpha(hex: u32, alpha: f32) -> Hsla {
    Hsla::from(rgb(hex)).opacity(alpha)
}

/// 毛玻璃开启时让页面底色带一点透明；关闭时保持不透明冷蓝灰。
pub fn surface_bg(acrylic: bool, hex: u32, alpha: f32) -> Hsla {
    if acrylic {
        with_alpha(hex, alpha)
    } else {
        rgb(hex).into()
    }
}
