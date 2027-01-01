//! 安全窗口宿主：基于 `win-win` 的 `WindowProc` trait 创建自定义类窗口，经 winsafe
//! 安全句柄操作窗口。
//!
//! - 自定义窗口类名、样式与 `WindowProc` 回调全部是安全 API；裸 WNDPROC/类注册
//!   的 unsafe 封装隔离在 `win-win` 依赖内。
//! - 原始 `windows::HWND` 与 winsafe `HWND` 按句柄值反查（`EnumWindows` /
//!   `EnumChildWindows`），因为 winsafe `HWND` 的唯一安全构造入口是 Windows 查询。
//! - 消息泵复用 `windows-window` 的安全 `pump()` / `run_with()`，支持任意类窗口。

use std::cell::RefCell;
use std::collections::HashSet;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Mutex;

use win_win::{WindowBuilder, WindowClass, WindowProc};
use windows::Win32::Foundation::HWND;
use winsafe as w;

/// `WS_VISIBLE` 值（调用方拼 style 时可用）。
pub const WS_VISIBLE: u32 = 0x1000_0000;

static REGISTERED_CLASSES: Mutex<Option<HashSet<String>>> = Mutex::new(None);

fn mark_class_registered(name: &str) -> bool {
    let mut guard = REGISTERED_CLASSES.lock().unwrap_or_else(|e| e.into_inner());
    let set = guard.get_or_insert_with(HashSet::new);
    set.insert(name.to_string())
}

/// 注册自定义窗口类（同进程同名只真正注册一次；已存在视为成功）。
pub fn register_class(name: &str, class_style: u32) -> Result<(), String> {
    if !mark_class_registered(name) {
        return Ok(());
    }
    let mut builder = WindowClass::builder(name);
    if class_style != 0 {
        builder = builder.class_style(class_style);
    }
    match builder.build() {
        Ok(_) => Ok(()),
        // 类可能已由旧代码/其它模块注册；`WindowClass::from_name` 仍可用。
        Err(_) => Ok(()),
    }
}

/// 把原始 `windows::HWND` 转成 winsafe 安全句柄。
pub fn to_winsafe(hwnd: HWND) -> Option<w::HWND> {
    to_winsafe_raw(hwnd.0 as isize)
}

/// 按原始句柄值反查 winsafe 句柄。
pub fn to_winsafe_raw(raw: isize) -> Option<w::HWND> {
    if raw == 0 {
        return None;
    }
    let mut found: Option<w::HWND> = None;
    let _ = w::EnumWindows(|top: w::HWND| {
        if top.ptr() as isize == raw {
            found = Some(top);
            return false;
        }
        let mut child_hit: Option<w::HWND> = None;
        top.EnumChildWindows(|child: w::HWND| {
            if child.ptr() as isize == raw {
                child_hit = Some(child);
                false
            } else {
                true
            }
        });
        if child_hit.is_some() {
            found = child_hit;
            return false;
        }
        true
    });
    found
}

/// 把 winsafe 安全句柄转回原始 `windows::HWND`。
pub fn from_winsafe(hwnd: &w::HWND) -> HWND {
    HWND(hwnd.ptr().cast())
}

/// 创建窗口选项。
pub struct WindowOpts<'a> {
    pub class_name: &'a str,
    pub title: &'a str,
    /// 若 `true` 则设置 `WS_VISIBLE`。
    pub visible: bool,
    pub style: u32,
    pub ex_style: u32,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

struct Proc<F> {
    handler: RefCell<F>,
}

impl<F> WindowProc for Proc<F>
where
    F: FnMut(HWND, u32, usize, isize) -> Option<isize> + 'static,
{
    fn window_proc(
        &self,
        hwnd: winapi::shared::windef::HWND,
        msg: winapi::shared::minwindef::UINT,
        wparam: winapi::shared::minwindef::WPARAM,
        lparam: winapi::shared::minwindef::LPARAM,
    ) -> Option<winapi::shared::minwindef::LRESULT> {
        let convertible = HWND(hwnd as *mut c_void);
        if let Ok(mut handler) = self.handler.try_borrow_mut() {
            handler(convertible, msg, wparam, lparam)
        } else {
            // 重入消息（同一次回调内同步 SendMessage）：交默认窗口过程。
            None
        }
    }
}

/// 创建自定义类窗口；回调返回 `Some(result)` 拦截，`None` 交默认窗口过程。
pub fn create_window<F>(opts: WindowOpts<'_>, handler: F) -> Result<HWND, String>
where
    F: FnMut(HWND, u32, usize, isize) -> Option<isize> + 'static,
{
    let class = WindowClass::from_name(opts.class_name);
    let style = if opts.visible {
        opts.style | WS_VISIBLE
    } else {
        opts.style & !WS_VISIBLE
    };
    let builder = WindowBuilder::new(
        Proc {
            handler: RefCell::new(handler),
        },
        &class,
    )
    .name(opts.title)
    .style(style)
    .ex_style(opts.ex_style)
    .position(opts.x, opts.y)
    .size(opts.width, opts.height);
    let raw = builder.build();
    if raw.is_null() {
        return Err(format!(
            "CreateWindowEx failed for class {:?}",
            opts.class_name
        ));
    }
    Ok(HWND(raw as *mut c_void))
}

/// 销毁窗口（winsafe 安全调用；失败返回 `false`）。
pub fn destroy_window(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    let Some(ws) = to_winsafe(hwnd) else {
        return false;
    };
    ws.DestroyWindow().is_ok()
}

/// 抽干当前线程消息队列（不阻塞）；返回 `false` 表示收到 `WM_QUIT`。
pub fn pump() -> bool {
    windows_window::pump()
}

/// 运行消息循环：每次消息处理完后调用 `on_tick`；返回 `true` 时立即继续抽队列，
/// 返回 `false` 时阻塞等待下一条消息。
pub fn run_loop(mut on_tick: impl FnMut() -> bool) -> Result<(), String> {
    windows_window::run_with(|| Ok(on_tick())).map_err(|err| format!("message loop failed: {err}"))
}

/// 投递线程退出消息（供后台线程结束本线程的 `run_loop`）。
pub fn quit_message() {
    windows_window::quit();
}

/// `WM_COPYDATA` 的 `COPYDATASTRUCT` 字段拷贝。
#[derive(Debug, Clone)]
pub struct CopyData {
    pub dw_data: usize,
    pub cb_data: usize,
    pub bytes: Vec<u8>,
}

/// 安全读取 `WM_COPYDATA` 的 `lparam` 指向的 `COPYDATASTRUCT`（经自身进程内存读取，
/// 不直接解引用裸指针）。
pub fn copy_data(lparam: isize, max_bytes: usize) -> Option<CopyData> {
    if lparam == 0 {
        return None;
    }
    let ptr_size = size_of::<usize>();
    let proc = w::HPROCESS::GetCurrentProcess();
    let mut header = vec![0u8; ptr_size * 3];
    let read = proc
        .ReadProcessMemory(lparam as *mut c_void, &mut header)
        .ok()?;
    if read < header.len() {
        return None;
    }
    let dw_data = usize::from_ne_bytes(header[0..ptr_size].try_into().ok()?);
    let cb_data = u32::from_ne_bytes(header[ptr_size..ptr_size + 4].try_into().ok()?) as usize;
    let lp_data = usize::from_ne_bytes(header[ptr_size * 2..ptr_size * 3].try_into().ok()?);
    let len = cb_data.min(max_bytes);
    let mut bytes = vec![0u8; len];
    if len > 0 {
        if lp_data == 0 {
            return None;
        }
        let got = proc
            .ReadProcessMemory(lp_data as *mut c_void, &mut bytes)
            .ok()?;
        if got < len {
            return None;
        }
    }
    Some(CopyData {
        dw_data,
        cb_data,
        bytes,
    })
}

/// 当前窗口过程是否在处理经 `SendMessage` 发来的消息。
pub fn in_send_message() -> bool {
    w::InSendMessage()
}

/// 按 `WM_GETTEXT` 语义把 `src` 写入调用方缓冲（NUL 结尾），返回写入码元数（不含 NUL）。
///
/// 通过自身进程 `WriteProcessMemory` 写入目标缓冲；`dst == NULL` 或 `cap == 0` 返回 0。
pub fn write_utf16_raw(dst: *mut u16, cap: usize, src: &[u16]) -> usize {
    if dst.is_null() || cap == 0 {
        return 0;
    }
    let want = src.len().min(cap - 1);
    let mut buf = Vec::with_capacity((want + 1) * 2);
    for unit in &src[..want] {
        buf.extend_from_slice(&unit.to_ne_bytes());
    }
    buf.extend_from_slice(&0u16.to_ne_bytes());
    let Ok(written) = w::HPROCESS::GetCurrentProcess().WriteProcessMemory(dst as *mut c_void, &buf)
    else {
        return 0;
    };
    if written < buf.len() {
        return 0;
    }
    want
}
