//! 文件对话框判别（QuickSwitch 的「唯一 Win32 层」）。
//!
//! # 职责边界
//!
//! 只做三件事：判别 `#32770` 是不是可处理的文件对话框、读它的当前目录、跳转到指定目录。
//! 不读历史、不排序、不画浮层 —— 那是上层的事。
//!
//! # 为什么判别要这么严
//!
//! 原实现（`DialogInspector.ahk:39-105`）踩过一次真实事故：
//! 「非保存/另存为的系统窗口也弹插件」。根因是拿 `shellView > 0` 就当文件对话框 ——
//! 属性页、确认框、系统提示弹窗都有 shell 视图类。
//!
//! 现在的判据是**签名控件**：真实打开框必有 `Edit id=1148`，保存框必有 `Edit id=1001`，
//! 文件夹选择器必有 `Edit id=1152` 且**无** `ComboBox id=1136`。宁严勿宽。
//!
//! # 判别顺序有依赖
//!
//! 必须先判文件夹选择器（1152），否则 1152 会被当成文件名输入框。
//! 原实现的注释明确警告过这一点（`DialogInspector.ahk:83-84`）。

// 本模块刚落地，判别层已完整但编排层（`QuickSwitch`）还没接上调用方。
// `#[allow(dead_code)]` 是**临时**的：接线后必须删掉，否则会掩盖真正的死代码。
#![allow(dead_code)]

use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, GetClassNameW, GetDlgCtrlID, GetWindowLongW, GWL_STYLE, WS_VISIBLE,
};

/// 对话框分类。
///
/// 与 `DialogInspector.ahk:19-32` 的 `DialogKind` 常量一一对应。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogKind {
    /// 不是对话框（hwnd 为空）。
    None,
    /// 打开文件对话框（签名：`Edit id=1148`）。
    FileOpen,
    /// 保存文件对话框（签名：`Edit id=1001`）。
    FileSave,
    /// 文件夹选择器（签名：`Edit id=1152` 且无 `ComboBox id=1136`）。
    FolderPicker,
    /// 消息框（无 Edit、有 Static、子控件 ≤ 8）。
    MsgBox,
    /// AHK 自身的警告/错误框（按钮 id ∈ {65400, 65401, 65405, 65411}）。
    AhkWarning,
    /// 其它窗口 —— **不是**文件对话框。
    Other,
}

impl DialogKind {
    /// 是否可被 QuickSwitch 处理。
    ///
    /// 只有三种文件对话框返回 `true`。`MsgBox` / `AhkWarning` / `Other` 一律 `false` ——
    /// 这是「宁严勿宽」的落点。
    pub fn is_file_dialog(self) -> bool {
        matches!(self, Self::FileOpen | Self::FileSave | Self::FolderPicker)
    }

    /// 诊断用名字。
    pub fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::FileOpen => "file_open",
            Self::FileSave => "file_save",
            Self::FolderPicker => "folder_picker",
            Self::MsgBox => "msgbox",
            Self::AhkWarning => "ahk_warning",
            Self::Other => "other",
        }
    }
}

/// 一次子控件扫描的统计结果。
///
/// 抽成独立结构是为了**可测**：判别逻辑本身是纯函数，
/// Win32 枚举在外面做，这里只吃统计结果。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ChildStats {
    /// shell 视图类数量（DUIViewWndClassName / SHELLDLL_DefView / SysListView32 / DirectUIHWND）。
    pub shell_view: u32,
    /// `Edit` 控件数量。
    pub edits: u32,
    /// `Static` 控件数量。
    pub statics: u32,
    /// `RichEdit20W` 数量。
    pub rich: u32,
    /// AHK 警告框按钮数量（id ∈ {65400, 65401, 65405, 65411}）。
    pub ahk_btn: u32,
    /// 有 `ComboBox id=1136`（文件类型过滤器）。
    pub has_combo_1136: bool,
    /// 有 `Edit id=1148`（打开框文件名框）。
    pub has_edit_1148: bool,
    /// 有 `Edit id=1001`（保存框文件名框）。
    pub has_edit_1001: bool,
    /// 有 `Edit id=1152`（文件夹选择器显示框）。
    pub has_edit_1152: bool,
    /// 子控件总数。
    pub total: u32,
}

impl ChildStats {
    /// 记录一个子控件。
    ///
    /// 判别顺序与 `DialogInspector.ahk:54-77` 一致：先按类名累加，
    /// 再独立判断 id 签名（两者不互斥 —— 一个控件可以同时计入 `edits` 和 `has_edit_1148`）。
    pub fn observe(&mut self, class: &str, ctrl_id: i32) {
        self.total += 1;
        match class {
            "DUIViewWndClassName" | "SHELLDLL_DefView" | "SysListView32" | "DirectUIHWND" => {
                self.shell_view += 1;
            }
            "Edit" => self.edits += 1,
            "Static" => self.statics += 1,
            "RichEdit20W" => self.rich += 1,
            _ => {}
        }
        // AHK 警告框按钮（阶段 0 §4 的实测 id 集合）。
        if matches!(ctrl_id, 65400 | 65401 | 65405 | 65411) {
            self.ahk_btn += 1;
        }
        // 🔴 角色判别必须带窗口类：id=1001 同时出现在保存名框(Edit)
        //    与地址栏面包屑(ToolbarWindow32)。只看 id 会误判（原实现注释 §68）。
        if class == "ComboBox" && ctrl_id == 1136 {
            self.has_combo_1136 = true;
        }
        if class == "Edit" && ctrl_id == 1148 {
            self.has_edit_1148 = true;
        }
        if class == "Edit" && ctrl_id == 1001 {
            self.has_edit_1001 = true;
        }
        if class == "Edit" && ctrl_id == 1152 {
            self.has_edit_1152 = true;
        }
    }

    /// 按签名判定分类。
    ///
    /// 纯函数 —— 判别顺序就是安全性所在，有 12 个测试锁住。
    pub fn classify(&self) -> DialogKind {
        // ① AHK 自身警告框优先：它的按钮 id 是独有签名。
        if self.rich > 0 || self.ahk_btn > 0 {
            return DialogKind::AhkWarning;
        }

        if self.shell_view > 0 {
            // ② 文件夹选择器必须先判 —— 否则 1152 会被 ③④ 误当文件名框。
            if self.has_edit_1152 && !self.has_combo_1136 {
                return DialogKind::FolderPicker;
            }
            // ③④ 打开框 / 保存框：靠文件名框 id 区分。
            if self.has_edit_1148 {
                return DialogKind::FileOpen;
            }
            if self.has_edit_1001 {
                return DialogKind::FileSave;
            }
            // ⑤ 有 shell 视图但缺签名控件 —— 属性页/确认框/系统提示。
            //    🔴 这里**不能**兜底成文件对话框：原实现的 FileDialogGeneric
            //    兜底正是误判源（用户报「系统窗口也弹插件」）。
            return DialogKind::Other;
        }

        // ⑥ 消息框：无输入框、有文字、子控件很少。
        if self.edits == 0 && self.statics > 0 && self.total <= 8 {
            return DialogKind::MsgBox;
        }

        DialogKind::Other
    }
}

/// 判别一个窗口。
///
/// 返回 `DialogKind::None` 表示 hwnd 无效。
pub fn classify_window(hwnd: HWND) -> DialogKind {
    if hwnd.0.is_null() {
        return DialogKind::None;
    }
    let stats = scan_children(hwnd);
    stats.classify()
}

/// 枚举子控件并统计。
///
/// 🔴 只统计**可见**控件。隐藏控件（如保存框隐藏的 1152）参与判别会造成误判 ——
/// 原实现在这一点上没有过滤，但它的实测结论依赖「1152 只在文件夹选择器出现」。
/// 这里加可见性过滤是**收紧**，方向安全。
fn scan_children(hwnd: HWND) -> ChildStats {
    let mut stats = ChildStats::default();
    let ptr = &mut stats as *mut ChildStats;
    // SAFETY: ptr 指向本栈帧的 stats，EnumChildWindows 同步执行，
    //         回调期间 stats 存活且独占。
    unsafe {
        let _ = EnumChildWindows(Some(hwnd), Some(enum_child_proc), LPARAM(ptr as isize));
    }
    stats
}

/// `EnumChildWindows` 回调。
unsafe extern "system" fn enum_child_proc(child: HWND, lparam: LPARAM) -> BOOL {
    let stats = &mut *(lparam.0 as *mut ChildStats);

    // 只统计可见控件。
    let style = GetWindowLongW(child, GWL_STYLE) as u32;
    if style & WS_VISIBLE.0 == 0 {
        return BOOL(1); // 继续枚举
    }

    let class = read_class(child);
    let ctrl_id = GetDlgCtrlID(child);
    stats.observe(&class, ctrl_id);
    BOOL(1)
}

/// 读窗口类名。
fn read_class(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    // SAFETY: buf 是 256 个 u16 的本栈缓冲，长度如实传入。
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    if n <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n as usize])
}

/// 从地址栏文本里抠出路径。
///
/// # 为什么要「抠」而不是直接用
///
/// 地址栏面包屑（`ToolbarWindow32`）的窗口文本不是干净的路径 —— 前面可能带
/// 「地址:」「Address:」之类的前缀，中间可能有不可见字符。
///
/// 原实现（`DialogInspector.ahk:287-295`）的做法：找第一个形如 `X:\` 或 `\\server`
/// 的位置，从那里截到末尾。这样不用猜前缀是什么语言。
///
/// 返回 `None` 表示文本里没有路径样的东西 —— **不猜**，让调用方走降级路径。
pub fn extract_path(text: &str) -> Option<String> {
    if text.is_empty() {
        return None;
    }
    let bytes = text.as_bytes();

    // ① 驱动器路径：字母 + ':' + 分隔符。
    for i in 0..bytes.len().saturating_sub(2) {
        let b = bytes[i];
        let sep = bytes[i + 2] == b'\\' || bytes[i + 2] == b'/';
        if b.is_ascii_alphabetic() && bytes[i + 1] == b':' && sep {
            return Some(text[i..].trim().to_string());
        }
    }

    // ② UNC 路径：两个反斜杠后面还跟非反斜杠（排除单个反斜杠与结尾）。
    for i in 0..bytes.len().saturating_sub(2) {
        if bytes[i] == b'\\' && bytes[i + 1] == b'\\' && bytes[i + 2] != b'\\' {
            return Some(text[i..].trim().to_string());
        }
    }

    None
}

/// 读地址栏用的 API 变体。
///
/// # 为什么两个都要试
///
/// `WM_GETTEXT`（Unicode）和 `WM_GETTEXT`（ANSI，即 `SendMessageA`）在不同
/// Windows 版本 / 不同区域设置下返回的内容不一样。原实现两个都读、取第一个
/// 能过 `DirExist` 的（`DialogInspector.ahk:124-142`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathVariant {
    /// Unicode（`SendMessageW`）。
    Wide,
    /// ANSI（`SendMessageA`）。
    Ansi,
}

/// 读取对话框当前目录的结果。
///
/// 对应 `DialogInspector.ahk:115-150` 的返回结构。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadDirResult {
    /// 读到的目录；`None` 表示没读到。
    pub path: Option<String>,
    /// 读到的路径来自哪个 API 变体（诊断用）。
    pub variant: Option<PathVariant>,
    /// W 变体读到了路径样文本但过不了目录校验的次数。
    pub w_fail: u32,
    /// A 变体同上。
    pub a_fail: u32,
}

impl ReadDirResult {
    fn empty() -> Self {
        Self {
            path: None,
            variant: None,
            w_fail: 0,
            a_fail: 0,
        }
    }

    /// 是否读到了可用目录。
    pub fn ok(&self) -> bool {
        self.path.is_some()
    }
}
/// 读对话框当前目录。
///
/// 只读地址栏面包屑的窗口文本，**不抢焦点、不发键**（原实现的设计约束，
/// `DialogInspector.ahk:113`）。这样即使后续跳转失败，也不会扰动用户。
pub fn read_dir(hwnd: HWND) -> ReadDirResult {
    if hwnd.0.is_null() {
        return ReadDirResult::empty();
    }
    let mut res = ReadDirResult::empty();
    let ptr = &mut res as *mut ReadDirResult;
    // SAFETY: ptr 指向本栈帧的 res，EnumChildWindows 同步执行。
    unsafe {
        let _ = EnumChildWindows(Some(hwnd), Some(read_dir_proc), LPARAM(ptr as isize));
    }
    res
}

/// `read_dir` 的枚举回调。
unsafe extern "system" fn read_dir_proc(child: HWND, lparam: LPARAM) -> BOOL {
    let res = &mut *(lparam.0 as *mut ReadDirResult);

    // 只认地址栏面包屑。
    if read_class(child) != "ToolbarWindow32" {
        return BOOL(1);
    }

    let wide = read_window_text(child, true);
    let ansi = read_window_text(child, false);

    let pw = extract_path(&wide);
    let pa = extract_path(&ansi);

    let okw = pw.as_deref().map(is_dir).unwrap_or(false);
    let oka = pa.as_deref().map(is_dir).unwrap_or(false);

    if pw.is_some() && !okw {
        res.w_fail += 1;
    }
    if pa.is_some() && !oka {
        res.a_fail += 1;
    }

    if res.ok() {
        return BOOL(1); // 已有结果，继续枚举但不覆盖
    }

    // 优先 ANSI：原实现就是这个顺序（`DialogInspector.ahk:134-142`），
    // 因为某些版本的地址栏只对 SendMessageA 返回正确文本。
    if oka {
        res.path = pa;
        res.variant = Some(PathVariant::Ansi);
    } else if okw {
        res.path = pw;
        res.variant = Some(PathVariant::Wide);
    }
    BOOL(1)
}

/// 读窗口文本（`WM_GETTEXT`）。
fn read_window_text(hwnd: HWND, wide: bool) -> String {
    use windows::Win32::UI::WindowsAndMessaging::{
        SendMessageA, SendMessageW, WM_GETTEXT, WM_GETTEXTLENGTH,
    };

    // SAFETY: 先问长度再分配，缓冲按长度给足。
    unsafe {
        let len = if wide {
            SendMessageW(hwnd, WM_GETTEXTLENGTH, Some(WPARAM(0)), Some(LPARAM(0))).0
        } else {
            // 🔴 SendMessageA 的 wparam/lparam 是裸值，不是 Option（与 SendMessageW 不同）。
            SendMessageA(hwnd, WM_GETTEXTLENGTH, WPARAM(0), LPARAM(0)).0
        };
        let n = len as usize;
        // 防御异常长度：地址栏文本不会有几万字符。
        if n == 0 || n > 4096 {
            return String::new();
        }

        if wide {
            let mut buf = vec![0u16; n + 1];
            SendMessageW(
                hwnd,
                WM_GETTEXT,
                Some(WPARAM(buf.len())),
                Some(LPARAM(buf.as_mut_ptr() as isize)),
            );
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            String::from_utf16_lossy(&buf[..end])
        } else {
            let mut buf = vec![0u8; n + 1];
            SendMessageA(
                hwnd,
                WM_GETTEXT,
                WPARAM(buf.len()),
                LPARAM(buf.as_mut_ptr() as isize),
            );
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            decode_ansi(&buf[..end])
        }
    }
}

/// 解码 ANSI 字节。
///
/// # 为什么不用 `String::from_utf8_lossy`
///
/// 中文 Windows 的 ANSI 代码页是 936（GBK）。路径里有中文时，
/// UTF-8 解码会把它们全变成替换字符，而 `is_dir` 校验就会失败 ——
/// 用户看到的现象是「中文路径的对话框读不出目录」。
fn decode_ansi(bytes: &[u8]) -> String {
    use windows::Win32::Globalization::{
        MultiByteToWideChar, CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS,
    };
    if bytes.is_empty() {
        return String::new();
    }
    // SAFETY: 先问所需长度再分配，两次调用之间字节数组不变。
    unsafe {
        // flags 是枚举类型 MULTI_BYTE_TO_WIDE_CHAR_FLAGS，0 表示默认行为。
        let need = MultiByteToWideChar(CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), bytes, None);
        if need <= 0 {
            return String::from_utf8_lossy(bytes).into_owned();
        }
        let mut out = vec![0u16; need as usize];
        let got = MultiByteToWideChar(
            CP_ACP,
            MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0),
            bytes,
            Some(&mut out),
        );
        if got <= 0 {
            return String::from_utf8_lossy(bytes).into_owned();
        }
        String::from_utf16_lossy(&out[..got as usize])
    }
}

/// 路径是否是已存在的目录。
fn is_dir(path: &str) -> bool {
    std::path::Path::new(path).is_dir()
}
#[cfg(test)]
mod tests {
    use super::*;

    fn stats() -> ChildStats {
        ChildStats::default()
    }

    #[test]
    fn empty_hwnd_is_none() {
        assert_eq!(
            classify_window(HWND(std::ptr::null_mut())),
            DialogKind::None
        );
        assert!(!DialogKind::None.is_file_dialog());
    }

    #[test]
    fn ahk_warning_wins_over_shell_view() {
        // AHK 警告框可能同时有 shell 视图类，但按钮 id 是独有签名，优先级最高。
        let mut s = stats();
        s.observe("SHELLDLL_DefView", 0);
        s.observe("Button", 65400);
        assert_eq!(s.classify(), DialogKind::AhkWarning);
        assert!(!s.classify().is_file_dialog());
    }

    #[test]
    fn richedit_alone_means_ahk_warning() {
        let mut s = stats();
        s.observe("RichEdit20W", 0);
        assert_eq!(s.classify(), DialogKind::AhkWarning);
    }

    #[test]
    fn folder_picker_is_classified_before_file_open() {
        // 🔴 判别顺序的核心测试：1152 + shell 视图，无 1136。
        //    若顺序错了会先命中 FileOpen 分支（如果还有 1148）或直接漏判。
        let mut s = stats();
        s.observe("SHELLDLL_DefView", 0);
        s.observe("Edit", 1152);
        assert_eq!(s.classify(), DialogKind::FolderPicker);
        assert!(s.classify().is_file_dialog());
    }

    #[test]
    fn folder_picker_requires_no_combo_1136() {
        // 有 1136（文件类型过滤器）说明是文件对话框而非文件夹选择器。
        let mut s = stats();
        s.observe("SHELLDLL_DefView", 0);
        s.observe("Edit", 1152);
        s.observe("ComboBox", 1136);
        // 1152 不算文件名框，1148/1001 都没有 → 落到 Other。
        assert_eq!(s.classify(), DialogKind::Other);
    }

    #[test]
    fn edit_1148_means_file_open() {
        let mut s = stats();
        s.observe("SHELLDLL_DefView", 0);
        s.observe("Edit", 1148);
        assert_eq!(s.classify(), DialogKind::FileOpen);
        assert!(s.classify().is_file_dialog());
    }

    #[test]
    fn edit_1001_means_file_save() {
        let mut s = stats();
        s.observe("SHELLDLL_DefView", 0);
        s.observe("Edit", 1001);
        assert_eq!(s.classify(), DialogKind::FileSave);
        assert!(s.classify().is_file_dialog());
    }

    #[test]
    fn ctrl_id_1001_without_edit_class_is_not_save() {
        // 🔴 角色判别必须带窗口类：id=1001 也出现在地址栏面包屑(ToolbarWindow32)。
        let mut s = stats();
        s.observe("SHELLDLL_DefView", 0);
        s.observe("ToolbarWindow32", 1001);
        assert_eq!(s.classify(), DialogKind::Other);
        assert!(!s.classify().is_file_dialog());
    }

    #[test]
    fn shell_view_without_signature_is_not_a_file_dialog() {
        // 这是那次真实事故的回归测试：属性页/确认框/系统提示也有 shell 视图类。
        let mut s = stats();
        s.observe("SHELLDLL_DefView", 0);
        s.observe("DirectUIHWND", 0);
        s.observe("Button", 1);
        assert_eq!(s.classify(), DialogKind::Other);
        assert!(!s.classify().is_file_dialog());
    }

    #[test]
    fn msgbox_needs_no_edit_and_few_children() {
        let mut s = stats();
        s.observe("Static", 0);
        s.observe("Button", 1);
        assert_eq!(s.classify(), DialogKind::MsgBox);
        assert!(!s.classify().is_file_dialog());
    }

    #[test]
    fn msgbox_with_too_many_children_is_other() {
        let mut s = stats();
        for _ in 0..9 {
            s.observe("Static", 0);
        }
        assert_eq!(s.classify(), DialogKind::Other);
    }

    #[test]
    fn msgbox_with_edit_is_not_msgbox() {
        let mut s = stats();
        s.observe("Static", 0);
        s.observe("Edit", 0);
        assert_eq!(s.classify(), DialogKind::Other);
    }

    #[test]
    fn only_three_kinds_are_file_dialogs() {
        for k in [
            DialogKind::None,
            DialogKind::MsgBox,
            DialogKind::AhkWarning,
            DialogKind::Other,
        ] {
            assert!(!k.is_file_dialog(), "{} 不该是文件对话框", k.name());
        }
        for k in [
            DialogKind::FileOpen,
            DialogKind::FileSave,
            DialogKind::FolderPicker,
        ] {
            assert!(k.is_file_dialog(), "{} 该是文件对话框", k.name());
        }
    }

    #[test]
    fn extract_drive_path_with_backslash() {
        assert_eq!(
            extract_path(r"地址: D:\Games").as_deref(),
            Some(r"D:\Games")
        );
    }

    #[test]
    fn extract_drive_path_with_forward_slash() {
        assert_eq!(extract_path("D:/Games").as_deref(), Some("D:/Games"));
    }

    #[test]
    fn extract_path_skips_non_path_prefix() {
        // 前缀是什么语言都不用猜 —— 找第一个驱动器样的位置。
        assert_eq!(
            extract_path("Address: C:\\Users").as_deref(),
            Some(r"C:\Users")
        );
    }

    #[test]
    fn extract_unc_path() {
        assert_eq!(
            extract_path(r"\\server\share\dir").as_deref(),
            Some(r"\\server\share\dir")
        );
    }

    #[test]
    fn extract_rejects_plain_text() {
        // 没有路径样文本 —— 返回 None，**不猜**。
        assert_eq!(extract_path("Hello World"), None);
        assert_eq!(extract_path(""), None);
        assert_eq!(extract_path("C:"), None, "驱动器号后必须有分隔符");
    }

    #[test]
    fn extract_trims_trailing_space() {
        assert_eq!(extract_path(r"D:\Games   ").as_deref(), Some(r"D:\Games"));
    }
}
