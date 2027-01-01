//! 进程装配壳 (design C §2.7 `app`):
//! dpi → COM → 皮肤 → 单实例 → 管道服务 → 类注册 → 建窗 (初始隐藏) → 消息循环 (常驻)。
//!
//! - `#![windows_subsystem = "windows"]` (release): 独立 GUI 子进程, 无控制台交互 (R1);
//! - 窗口宿主改用 `kf_win::winhost`（win-win 自定义类 + winsafe 安全句柄 + 安全消息泵）；
//! - 后端选择: 环境变量 `CMDINPUT_BACKEND=gdi|dcomp`, 默认 gdi; dcomp 未编译进本二进制
//!   时回退 gdi；
//! - 进程级阴性 (R19): 无网络 / 无注册表 / 无钩子 / 不读命令行参数 (R6)；
//!   2026-12-15 起有意扩展：新增本地文件日志（`logs/command-input.log`，目录可用
//!   `KF_LOG_DIR` 覆盖，轮转与级别由 kf-log 管理）。

use std::cell::RefCell;
use std::rc::Rc;

use kf_win::winhost::{self, WindowOpts};
use kf_win::winsafe::{self as w, co as wco};

use crate::config;
use crate::protocol::AppState;
use crate::render::RenderBackend;
use crate::skin;
use crate::win::audio::WinmmSound;
use crate::win::backend_gdi::GdiBackend;
use crate::win::control::ControlShared;
use crate::win::error;
use crate::win::resources;
use crate::win::single_instance;
use crate::win::wndproc::Shell;

/// 类风格 CS_HREDRAW | CS_VREDRAW = 3（与原 RegisterClassW 一致）。
const CLASS_STYLE: u32 = 0x0001 | 0x0002;
/// Win32 `CW_USEDEFAULT`（创建期由 on_create 一次定位，R11）。
const CW_USEDEFAULT: i32 = i32::MIN;

/// 初始化本地日志（kf-log）：`<exe 上级目录>/logs/command-input.log`（可用 `KF_LOG_DIR` 覆盖目录）。
fn init_logging(exe_dir: &std::path::Path) {
    let log_dir = std::env::var_os("KF_LOG_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            exe_dir
                .parent()
                .map(|dir| dir.join("logs"))
                .unwrap_or_else(|| exe_dir.join("logs"))
        });
    let mut cfg = kf_log::LogConfig::new("command-input", log_dir.join("command-input.log"));
    cfg.mirror_console = cfg!(debug_assertions);
    cfg.auto_flush = true;
    let _ = kf_log::init(cfg);
    kf_log::install_panic_hook();
    kf_log::log_info!(
        target: "command-input",
        "=== KeyFlux 命令框启动 === pid={} version={}",
        std::process::id(),
        env!("CARGO_PKG_VERSION")
    );
}

/// 库形态入口: 阻塞消息循环直至 WM_QUIT, 返回进程退出码。
pub fn run() -> i32 {
    // ⓪ 日志尽早初始化：后续初始化失败（COM/渲染/皮肤等）才能落盘。
    let exe_dir = resources::exe_dir();
    init_logging(&exe_dir);

    // ① DPI awareness —— 由可执行清单声明 PerMonitorV2（build.rs 嵌入）。

    // ② R2: CoInitializeEx(NULL, 6) = APARTMENTTHREADED | DISABLE_OLE1DDE; 失败不建窗
    let _com =
        match w::CoInitializeEx(wco::COINIT::APARTMENTTHREADED | wco::COINIT::DISABLE_OLE1DDE) {
            Ok(guard) => guard,
            Err(hr) => error::fatal(file!(), line!(), "CoInitializeEx failed", hr.raw()),
        };

    // ③ R25/R27: 皮肤构造期读一次; 缺失 / 损坏 → "" → DEFAULT (fail-safe, 不阻断)
    let skin_text = std::fs::read_to_string(resources::skin_file(&exe_dir)).unwrap_or_default();
    let skin = skin::parse(&skin_text);

    // ④ R30: 命名互斥体 + 旧实例经控制管道退出 → 照常接管
    single_instance::acquire_and_notify();

    // ④b 0x40C 查询服务：后台线程监听命名管道（`\\.\pipe\KeyFlux-CommandInput-Query-v1`）。
    crate::search::bridge::spawn_query_server();

    // ⑤ R24: 音效后端 (cpal/WASAPI; 文件缺失静默)
    let sound = WinmmSound::new(&exe_dir);

    // ⑥ 渲染后端选择 (design C §2.7)
    let backend = select_backend();
    let ex_style = config::WS_EX_BASE | backend.ex_style_additions();

    // ⑦ 安全控制通道：引擎经命名管道驱动命令框（窗口消息路径仍保留给 AHK）
    let control = ControlShared::new();
    if let Err(e) = crate::win::control::spawn_server(control.clone()) {
        kf_log::log_error!(target: "command-input/control", "控制管道启动失败: {e}");
    }

    let shell = Rc::new(RefCell::new(Shell {
        state: AppState::new(skin.hide_animation_duration),
        skin,
        dpi: (config::DIP_BASE_DPI, config::DIP_BASE_DPI),
        geom: Default::default(),
        cur_h: 0,
        backend: Box::new(backend),
        sound: Box::new(sound),
        inited: false,
        composing: false,
        ipc: crate::search::bridge::Bridge::new(),
        control: control.clone(),
    }));

    // ⑧ R3: 注册窗口类（类名 MyKeymap_Command_Input，AHK 兼容；类风格 3）
    if let Err(e) = winhost::register_class(config::CLASS_NAME, CLASS_STYLE) {
        error::fatal(file!(), line!(), &format!("RegisterClass failed: {e}"), 0);
    }

    // ⑨ R4: WS_POPUP + ex-style TOPMOST|NOACTIVATE|TOOLWINDOW|LAYERED; 标题 " ";
    //    初始隐藏（创建后 on_create 一次定位，R11）
    let shell_cb = Rc::clone(&shell);
    let handler = move |hwnd, msg, wp, lp| {
        let Ok(mut sh) = shell_cb.try_borrow_mut() else {
            return None; // 同步重入消息：交默认窗口过程
        };
        crate::win::wndproc::handle_message(hwnd, msg, wp, lp, &mut sh)
    };
    let hwnd = match winhost::create_window(
        WindowOpts {
            class_name: config::CLASS_NAME,
            title: config::WINDOW_TITLE,
            visible: false,
            style: 0x8000_0000, // WS_POPUP
            ex_style,
            x: CW_USEDEFAULT,
            y: CW_USEDEFAULT,
            width: CW_USEDEFAULT,
            height: CW_USEDEFAULT,
        },
        handler,
    ) {
        Ok(hwnd) => hwnd,
        Err(e) => error::fatal(file!(), line!(), &format!("create window failed: {e}"), 0),
    };

    // 绑定窗口句柄给控制服务（早于 UI 循环；命令只入队，不会丢）
    if let Some(ws) = winhost::to_winsafe(hwnd) {
        control.set_hwnd(ws);
    }
    if let Err(e) = {
        let mut sh = shell.borrow_mut();
        crate::win::wndproc::on_create(hwnd, &mut sh)
    } {
        error::fatal(file!(), line!(), &e, 0);
    }

    // ⑩ R1: 安全消息循环（windows-window run_with：Peek/GetMessage + Translate + Dispatch）
    if let Err(e) = winhost::run_loop(|| false) {
        error::fatal(file!(), line!(), &e, 0);
    }
    0
}

/// 渲染后端选择点 (design C §2.7): `CMDINPUT_BACKEND=gdi|dcomp`。
/// v1 仅内置 GDI 后端; "dcomp" 命名时回退 gdi (v2 接入后此处装配新后端)。
fn select_backend() -> GdiBackend {
    match std::env::var("CMDINPUT_BACKEND").as_deref() {
        Ok("dcomp") => GdiBackend::new(),
        _ => GdiBackend::new(),
    }
}
