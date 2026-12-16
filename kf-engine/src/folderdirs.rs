//! 资源管理器目录采集（QS-02）—— QuickSwitch 的**唯一 Shell COM 层**。
//!
//! # 对应 AHK
//!
//! `FolderHistory.ahk`（65 行）三个函数：
//!
//! | AHK | 这里 |
//! |---|---|
//! | `HistCollectExplorerDirs()` | [`collect_explorer_dirs`] |
//! | `HistNoteForegroundExplorer()` | [`note_foreground_explorer`] |
//! | `HistLastForegroundExplorerDir()` | [`last_foreground_dir`] |
//!
//! # 为什么需要它
//!
//! 两个消费方：
//!
//! 1. **候选排序**（`rank::rank_recent` 的 `explorer_dir`）—— 「当前打开的文件夹」
//!    以「刚访问」身份排在候选第一位。
//! 2. **自动跳转**（QS-03）—— 目标就是「最后一次前台的资源管理器目录」。
//!
//! 两者原先都传 `None`，所以这两个行为在 Rust 侧都不存在。
//!
//! # 🔴 成本与调用约束
//!
//! AHK 注释实测**单次枚举约 16 ms**（阶段 0 §3.5）。这个量级绝不能进热键
//! 回调 —— 那会让 `WH_KEYBOARD_LL` 逼近 `LowLevelHooksTimeout`（300ms）。
//! 所以本模块只允许从**主循环的定时分支**调用（`quickswitchpoll` 的轮询路径）。
//!
//! # 错误隔离
//!
//! AHK 原文：「所有 COM 调用 try/catch, 失败静默返回空/不更新, 绝不抛进热键链路」。
//! 这里同样：所有函数返回 `Option`/空 `Vec`，不返回 `Result` ——
//! 采集失败是常态（没有资源管理器窗口、COM 被别的程序占用），
//! 不该让调用方每处都处理错误。

use std::sync::Mutex;

/// 最近一次进入前台的资源管理器目录。
///
/// 对应 AHK `FolderHistoryState.LastForegroundDir`（`FolderHistory.ahk:13-15`）。
static LAST_FOREGROUND_DIR: Mutex<Option<String>> = Mutex::new(None);

/// 返回「最近一次进入前台的资源管理器目录」；无记录时 `None`。
///
/// 对应 `HistLastForegroundExplorerDir()`（`FolderHistory.ahk:63-65`）。
pub fn last_foreground_dir() -> Option<String> {
    LAST_FOREGROUND_DIR.lock().ok().and_then(|g| g.clone())
}

/// 记录「当前前台窗口（若为资源管理器）的目录」。
///
/// 对应 `HistNoteForegroundExplorer()`（`FolderHistory.ahk:40-60`）。
///
/// 供定时器周期调用。返回是否真的更新了（便于日志/测试）。
pub fn note_foreground_explorer() -> bool {
    let Some(dir) = foreground_explorer_dir() else {
        return false;
    };
    if dir.is_empty() {
        return false;
    }
    if let Ok(mut g) = LAST_FOREGROUND_DIR.lock() {
        // 同目录不重复更新：调用方据此决定是否记历史，避免每轮轮询
        // 都把访问计数 +1。
        if g.as_deref() == Some(dir.as_str()) {
            return false;
        }
        *g = Some(dir);
        return true;
    }
    false
}
/// 枚举所有资源管理器窗口的当前目录（去重）。
///
/// 对应 `HistCollectExplorerDirs()`（`FolderHistory.ahk:18-36`）。
///
/// 用 `Shell.Application` 的 `Windows` 集合：每个窗口的
/// `Document.Folder.Self.Path` 就是它当前显示的目录。
///
/// 失败（没有资源管理器、COM 不可用）返回空 `Vec` —— 不报错，见模块文档。
/// 候选构建用它把「当前所有已打开的文件夹」置顶展示。
pub fn collect_explorer_dirs() -> Vec<String> {
    let mut out = Vec::new();
    for (_, path) in enumerate_explorer_windows() {
        if !path.is_empty() && !out.contains(&path) {
            out.push(path);
        }
    }
    out
}

/// 前台窗口若是资源管理器，返回它的当前目录。
///
/// 对应 `HistNoteForegroundExplorer` 里 `win.HWND = fg` 的匹配。
pub fn foreground_explorer_dir() -> Option<String> {
    // 直接取前台句柄：`WindowInfo` 只有 title/class/exe，不含 hwnd。
    // SAFETY: GetForegroundWindow 无入参、无副作用；可能返回空句柄，下面显式处理。
    let h = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
    if h.0.is_null() {
        return None;
    }
    let fg = h.0 as isize;
    enumerate_explorer_windows()
        .into_iter()
        .find(|(h, _)| *h == fg)
        .map(|(_, p)| p)
}

/// 枚举 `Shell.Application.Windows`，返回 `(HWND, 目录路径)`。
///
/// # 为什么用强类型 `IShellWindows`
///
/// `windows` crate 的 `Win32_UI_Shell` 特性已启用，`IShellWindows` 有完整
/// 绑定。走 IDispatch 的 `GetIDsOfNames` + `Invoke` 也能做，但每次调用都要
/// 拼字符串名字、手工处理 `VARIANT`，出错时是一堆 `E_FAIL` 而无从定位。
///
/// 所有失败点都返回空 `Vec`：COM 在别人的 STA 里被占用、资源管理器没开、
/// 权限不足 —— 都是常态，不该让调用方处理。
#[cfg(windows)]
fn enumerate_explorer_windows() -> Vec<(isize, String)> {
    use windows::core::Interface;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, IDispatch, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Shell::{IShellWindows, ShellWindows};

    let mut out = Vec::new();

    // SAFETY: CoInitializeEx 无指针参数。重复初始化返回 S_FALSE 也算成功；
    //         失败（例如别的线程已用 MTA 初始化）时下面的 CoCreateInstance 也会失败，
    //         统一走空返回。
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    // SAFETY: ShellWindows 是 CLSID，无入参；失败时返回 Err 走空返回。
    let Ok(shell) =
        (unsafe { CoCreateInstance::<_, IShellWindows>(&ShellWindows, None, CLSCTX_ALL) })
    else {
        return out;
    };

    // SAFETY: shell 是刚创建的有效接口。
    let Ok(count) = (unsafe { shell.Count() }) else {
        return out;
    };

    for i in 0..count {
        // SAFETY: i 在 [0, Count()) 内，是合法下标。
        let Ok(item) = (unsafe { shell.Item(&VARIANT::from(i)) }) else {
            continue;
        };
        // SAFETY: item 来自 Item()，有效。
        let Ok(disp) = item.cast::<IDispatch>() else {
            continue;
        };
        let Some((hwnd, path)) = read_window_dir(&disp) else {
            continue;
        };
        if hwnd != 0 && !path.is_empty() {
            out.push((hwnd, path));
        }
    }
    out
}

/// 从一个 `Shell.Application.Windows` 元素读 `(HWND, 当前目录)`。
///
/// 对应 AHK 的：
///
/// ```ahk
/// if (win.HWND = fg)
///   p := win.Document.Folder.Self.Path
/// ```
///
/// # 为什么必须走 IDispatch
///
/// `Windows` 集合里装的是 `WebBrowser` 对象（IE 的 COM 自动化接口），
/// 它的 `HWND` / `Document` 都是 **dispinterface 属性** —— 没有 vtable
/// 强类型绑定，只能 `GetIDsOfNames` 拿 DISPID 再 `Invoke`。
///
/// 属性链：`HWND`（VT_I4）→ `Document`（IDispatch）→ `Folder`（IDispatch）
/// → `Self`（IDispatch）→ `Path`（VT_BSTR）。
///
/// 任何一环失败都返回 `None`：非资源管理器的 shell 窗口（如「此电脑」
/// 的虚拟文件夹）在这条链上会断，那是正常的。
#[cfg(windows)]
fn read_window_dir(disp: &windows::Win32::System::Com::IDispatch) -> Option<(isize, String)> {
    // HWND 是整数属性。
    let hwnd = disp_get(disp, "HWND")?;
    let hwnd = unsafe { hwnd.Anonymous.Anonymous.Anonymous.lVal } as isize;

    // 属性链：Document → Folder → Self → Path
    let doc = disp_get(disp, "Document")?;
    let doc = unsafe { doc.Anonymous.Anonymous.Anonymous.pdispVal.as_ref() }?;
    let folder = disp_get(doc, "Folder")?;
    let folder = unsafe { folder.Anonymous.Anonymous.Anonymous.pdispVal.as_ref() }?;
    let self_ = disp_get(folder, "Self")?;
    let self_ = unsafe { self_.Anonymous.Anonymous.Anonymous.pdispVal.as_ref() }?;
    let path = disp_get(self_, "Path")?;
    let path = unsafe { path.Anonymous.Anonymous.Anonymous.bstrVal.to_string() };

    Some((hwnd, path))
}

/// 读一个 IDispatch 属性（无参），返回 `VARIANT`。
///
/// # SAFETY 约定
///
/// 返回的 `VARIANT` 可能持有 `IDispatch`/`BSTR` 引用，调用方负责在使用后
/// 释放。这里**不**自动 `VariantClear` —— 因为调用方要取出里面的指针继续
/// 走下一环，提前释放会让指针悬空。
///
/// 属性不存在或调用失败返回 `None`。
#[cfg(windows)]
fn disp_get(
    disp: &windows::Win32::System::Com::IDispatch,
    name: &str,
) -> Option<windows::Win32::System::Variant::VARIANT> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Com::{DISPATCH_PROPERTYGET, DISPPARAMS};
    use windows::Win32::System::Variant::VARIANT;

    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut dispid = 0i32;
    // SAFETY: wide 以 NUL 结尾且在本调用期间存活；dispid 是本地变量。
    unsafe {
        disp.GetIDsOfNames(
            &windows::core::GUID::default(),
            &PCWSTR(wide.as_ptr()),
            1,
            windows::Win32::Globalization::GetUserDefaultUILanguage() as u32,
            &mut dispid,
        )
        .ok()?;
    }

    let mut result = VARIANT::default();
    let params = DISPPARAMS::default();
    // SAFETY: dispid 来自 GetIDsOfNames；result/params 都是本地变量。
    unsafe {
        disp.Invoke(
            dispid,
            &windows::core::GUID::default(),
            windows::Win32::Globalization::GetUserDefaultUILanguage() as u32,
            DISPATCH_PROPERTYGET,
            &params,
            Some(&mut result),
            None,
            None,
        )
        .ok()?;
    }
    Some(result)
}

/// 非 Windows 构建：没有资源管理器。
#[cfg(not(windows))]
fn enumerate_explorer_windows() -> Vec<(isize, String)> {
    Vec::new()
}
