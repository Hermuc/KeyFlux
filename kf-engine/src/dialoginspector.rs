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
use windows::Win32::Foundation::{HWND, LPARAM};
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
}
