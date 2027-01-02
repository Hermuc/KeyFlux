//! GPUI 设置面板入口：日志、字体注册、主题与窗口启动。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use gpui_kit::component::TitleBar;
use gpui_kit::*;

use config_ui_reactor::app::resolve_deployment_root;
use config_ui_reactor::services;
use config_ui_reactor::services::backend::BackendSessionOptions;

mod app;
mod check;
mod delete_confirm;
mod dialogs;
mod markdown;
mod pages;
mod rename_confirm;
mod segmented;
mod theme;
mod toggle;
mod widgets;

const FONT_FILES: [&str; 4] = [
    "MiSans-Regular.ttf",
    "MiSans-Medium.ttf",
    "MiSans-Semibold.ttf",
    "MiSans-Bold.ttf",
];

fn init_logging() {
    let main = std::env::current_exe().ok().and_then(|exe| {
        let dir = exe.parent()?;
        Some(dir.parent()?.parent()?.join("logs").join("panel.log"))
    });
    let mut cfg = match main {
        Some(path) => {
            let mut cfg = kf_log::LogConfig::new("panel", path);
            cfg.mirror_console = cfg!(debug_assertions);
            cfg
        }
        None => kf_log::LogConfig::console_only("panel"),
    };
    cfg.auto_flush = true;
    let _ = kf_log::init(cfg);
    kf_log::install_panic_hook();
    kf_log::log_info!(
        target: "panel",
        "=== KeyFlux GPUI 设置面板启动 === pid={} version={}",
        std::process::id(),
        env!("CARGO_PKG_VERSION")
    );
}

fn font_directories() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(exe_dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    {
        dirs.push(exe_dir.join("fonts"));
        if cfg!(debug_assertions)
            && let Some(parent) = exe_dir.parent()
        {
            dirs.push(parent.join("fonts"));
        }
    }
    if cfg!(debug_assertions) {
        dirs.push(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("config-ui-reactor")
                .join("resources")
                .join("fonts"),
        );
    }
    dirs
}

fn load_fonts(cx: &mut App) -> usize {
    let mut loaded = 0usize;
    let mut seen = Vec::<PathBuf>::new();
    for dir in font_directories() {
        if seen.contains(&dir) {
            continue;
        }
        seen.push(dir.clone());
        let mut bytes = Vec::new();
        for file in FONT_FILES {
            let path = dir.join(file);
            if let Ok(data) = std::fs::read(&path) {
                bytes.push(Cow::Owned(data));
                loaded += 1;
            }
        }
        if !bytes.is_empty() {
            if let Err(error) = cx.text_system().add_fonts(bytes) {
                kf_log::log_error!(target: "panel/fonts", "字体注册失败: {error:?}");
            }
            break;
        }
    }
    kf_log::log_info!(
        target: "panel/fonts",
        "MiSans 字体文件已注册 {} 个",
        loaded
    );
    loaded
}

fn main() {
    init_logging();
    let args: Vec<String> = std::env::args().collect();
    services::transport::set_transport(services::transport::parse_transport(&args));
    // 首帧前预读主题偏好，避免先按系统外观渲染再切到用户固定主题造成闪烁。
    let initial_theme = {
        let options = BackendSessionOptions::parse(&args);
        resolve_deployment_root(&options)
            .as_deref()
            .map(services::ui_prefs::load)
            .unwrap_or_default()
            .theme_mode
    };

    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            load_fonts(cx);
            theme::install(cx, initial_theme);
            cx.bind_keys([
                KeyBinding::new("ctrl-s", app::SaveConfig, Some("SettingsWindow")),
                KeyBinding::new("ctrl-z", app::UndoConfig, Some("SettingsWindow")),
                KeyBinding::new("escape", app::EscapeAction, Some("SettingsWindow")),
            ]);

            let bounds = Bounds::centered(None, size(px(1110.0), px(760.0)), cx);
            let mut options = TitleBar::window_options();
            options.window_bounds = Some(WindowBounds::Windowed(bounds));
            options.window_min_size = Some(size(px(1024.0), px(620.0)));
            // 浅色同样启用 Mica：DWM 按窗口深浅色标记着色，开窗后由
            // `theme::prepare_window` 把标记对齐应用主题（系统深色时也能得到浅色 Mica）。
            options.window_background = WindowBackgroundAppearance::MicaBackdrop;
            if let Some(titlebar) = options.titlebar.as_mut() {
                titlebar.title = Some("KeyFlux Settings".into());
            }
            gpui_kit::open_window(options, cx, |window, cx| {
                theme::prepare_window(window);
                let view = cx.new(|cx| app::SettingsWindow::new(window, cx));
                let focus_handle = view.read(cx).focus_handle.clone();
                window.focus(&focus_handle, cx);
                view
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}
