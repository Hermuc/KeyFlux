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
    #[cfg(windows)]
    {
        // 直接取前台句柄：`WindowInfo` 只有 title/class/exe，不含 hwnd。
        let fg = winsafe::HWND::GetForegroundWindow()?.ptr() as isize;
        enumerate_explorer_windows()
            .into_iter()
            .find(|(h, _)| *h == fg)
            .map(|(_, p)| p)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// 取 `IDispatch` 的一个无参属性，返回 winsafe 的高层 `Variant`。
#[cfg(windows)]
fn get_property(disp: &winsafe::IDispatch, name: &str) -> Option<winsafe::Variant> {
    use winsafe::prelude::*;

    disp.invoke_get(name, &[]).ok()
}

/// 取 `IDispatch` 的一个无参属性并期望它是 `IDispatch`。
#[cfg(windows)]
fn get_dispatch_property(disp: &winsafe::IDispatch, name: &str) -> Option<winsafe::IDispatch> {
    match get_property(disp, name)? {
        winsafe::Variant::Dispatch(d) => Some(d),
        _ => None,
    }
}

/// 取 `IDispatch` 的一个无参整数属性。
///
/// `HWND` 在不同 Shell 版本上可能以 `VT_I4` 或 `VT_I8` 返回。
#[cfg(windows)]
fn get_integer_property(disp: &winsafe::IDispatch, name: &str) -> Option<i64> {
    match get_property(disp, name)? {
        winsafe::Variant::I4(n) => Some(n.into()),
        winsafe::Variant::I8(n) => Some(n),
        _ => None,
    }
}

/// 取 `IDispatch` 的一个无参字符串属性。
#[cfg(windows)]
fn get_bstr_property(disp: &winsafe::IDispatch, name: &str) -> Option<String> {
    match get_property(disp, name)? {
        winsafe::Variant::Bstr(s) => Some(s),
        _ => None,
    }
}

/// 调用集合的 `Item(index)`，返回元素对象。
///
/// `ShellWindows.Item` 是 `IDispatch` 方法（`DISPATCH_METHOD`）。
#[cfg(windows)]
fn item_dispatch(windows: &winsafe::IDispatch, index: i32) -> Option<winsafe::IDispatch> {
    use winsafe::{self as w, prelude::*};

    let index = w::Variant::I4(index);
    match windows.invoke_method("Item", &[&index]).ok()? {
        w::Variant::Dispatch(d) => Some(d),
        _ => None,
    }
}

/// 枚举 `Shell.Application.Windows`，返回 `(HWND, 目录路径)`。
///
/// 用 winsafe 的安全 COM API：`CoCreateInstance::<IDispatch>` 创建
/// `Shell.Application`，再经 `IDispatch::invoke_method` 取 `Windows` 集合。
///
/// 所有失败点都返回空 `Vec`：COM 在别人的 STA 里被占用、资源管理器没开、
/// 权限不足 —— 都是常态，不该让调用方处理。
#[cfg(windows)]
fn enumerate_explorer_windows() -> Vec<(isize, String)> {
    use winsafe::{self as w, co, prelude::*};

    let mut out = Vec::new();

    // 🔴 引擎线程可能已由别的模块初始化过 COM：
    //    * 同模式重复初始化 → S_FALSE（guard 配对释放）
    //    * 不同模式已初始化 → RPC_E_CHANGED_MODE，但已有 apartment 仍可用；
    //      winsafe 的 guard 会无条件 CoUninitialize，必须 forget 以免破坏已有 apartment。
    let Ok(com) = w::CoInitializeEx(co::COINIT::APARTMENTTHREADED) else {
        return out;
    };
    if com.hr() == co::HRESULT::RPC_E_CHANGED_MODE {
        std::mem::forget(com);
    }

    let Ok(clsid) = w::CLSIDFromProgID("Shell.Application") else {
        return out;
    };
    let Ok(shell) =
        w::CoCreateInstance::<w::IDispatch>(&clsid, None::<&w::IUnknown>, co::CLSCTX::ALL)
    else {
        return out;
    };
    // `Shell.Application.Windows` 是零参方法（不是 propget）。
    let Some(windows) = shell
        .invoke_method("Windows", &[])
        .ok()
        .and_then(|v| match v {
            w::Variant::Dispatch(d) => Some(d),
            _ => None,
        })
    else {
        return out;
    };
    let Some(count) = get_integer_property(&windows, "Count") else {
        return out;
    };

    for i in 0..count as i32 {
        let Some(disp) = item_dispatch(&windows, i) else {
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
/// 属性链：`HWND`（VT_I4/VT_I8）→ `Document`（IDispatch）→ `Folder`（IDispatch）
/// → `Self`（IDispatch）→ `Path`（VT_BSTR）。
///
/// 任何一环失败都返回 `None`：非资源管理器的 shell 窗口（如「此电脑」
/// 的虚拟文件夹）在这条链上会断，那是正常的。
#[cfg(windows)]
fn read_window_dir(disp: &winsafe::IDispatch) -> Option<(isize, String)> {
    // HWND 是整数属性。
    let hwnd = get_integer_property(disp, "HWND")? as isize;

    // 属性链：Document → Folder → Self → Path
    let doc = get_dispatch_property(disp, "Document")?;
    let folder = get_dispatch_property(&doc, "Folder")?;
    let self_ = get_dispatch_property(&folder, "Self")?;
    let path = get_bstr_property(&self_, "Path")?;

    Some((hwnd, path))
}

/// 非 Windows 构建：没有资源管理器。
#[cfg(not(windows))]
fn enumerate_explorer_windows() -> Vec<(isize, String)> {
    Vec::new()
}
