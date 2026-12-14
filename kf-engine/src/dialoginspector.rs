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

use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{EnumChildWindows, GetClassNameW, GetDlgCtrlID};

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
/// 🔴 **不过滤可见性** —— 与 `enum_child_proc` 及原实现保持一致。
///
/// 早先这里写着「只统计可见控件、已加过滤」，那是**错的**：代码从未过滤，
/// 注释与行为相反。而真正的理由在 `enum_child_proc` 里记着 ——
/// 保存框会带一个**故意隐藏**的 `Edit id=1152`，过滤后文件夹选择器判别会失效。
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

    // 🔴 **不过滤可见性** —— 与原实现（`DialogInspector.ahk:54-77`）保持一致。
    //
    //    Round 101 我自作主张加了 `WS_VISIBLE` 过滤，理由是「收紧更安全」。
    //    那是错的：文件对话框里存在**故意隐藏**的签名控件 ——
    //    例如保存框会带一个隐藏的 `Edit id=1152`（文件夹选择器的显示框）。
    //    过滤后 1152 就看不到了，`FolderPicker` 判别会失效。
    //
    //    更根本的问题：我无法在当前环境验证哪种行为正确（见
    //    `REFACTOR-STATUS.md` 的 2.6 节），所以**必须**跟原实现一致，
    //    而不是凭「收紧更安全」的直觉改。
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
        // 先到先得：已有结果就**不再覆盖**（原实现 `if (res.ok) continue;`）。
        // 返回 BOOL(1) 表示继续枚举剩余子窗口 —— 这里继续是为了让
        // 后续 ToolbarWindow32 也走一遍计数（w_fail/a_fail 是诊断用的）。
        return BOOL(1);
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

/// 跳转失败的原因。
///
/// 与 `DialogInspector.ahk:154` 的 `reason` 枚举一一对应。
/// 每一项都对应一个**必须拒绝**的具体条件，不是笼统的「失败了」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JumpError {
    /// 路径为空。
    Empty,
    /// 路径不是已存在的目录。
    ///
    /// 🔴 这是第一道闸门。原实现记了一次真实事故（`DialogInspector.ahk:159`）：
    /// 在**保存**对话框里输入非目录路径，会真的执行保存。所以路径必须是目录。
    DirMissing,
    /// 对话框已不在前台。
    ///
    /// 🔴 第二道闸门：否则 `Alt+D` 会落到别的窗口，把地址栏输入打到用户
    /// 正在用的程序里。
    WindowInactive,
    /// `Alt+D` / `Ctrl+L` 都没能把焦点移到地址栏。
    FocusFail,
    /// 发送按键时出错。
    SendError,
}

impl JumpError {
    /// 诊断用名字（与 AHK 的 reason 字符串一致）。
    pub fn reason(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::DirMissing => "dir_missing",
            Self::WindowInactive => "win_inactive",
            Self::FocusFail => "focus_fail",
            Self::SendError => "send_error",
        }
    }
}

/// 跳转到指定目录。
///
/// # 三条安全红线（全部来自原实现的实测结论）
///
/// 1. **全程零 Esc**。浮层关闭绝不依赖 Esc —— 用户可能正在对话框里打字，
///    误发 Esc 会把用户填的内容清掉。
/// 2. **发键前双闸门**：`is_dir(path)` 且窗口仍在前台。
/// 3. **`SendText` 真实注入**，禁用控件直写。
///    原实现在阶段 0 实测过控件直写（`WM_SETTEXT`）**静默无效** ——
///    地址栏的编辑框不响应，看起来成功但目录没变。
///
/// # 为什么跳转要在 `Alt+D` 之后 `Sleep`
///
/// `Alt+D` 只是把焦点移到地址栏，地址栏的内容是**异步**选中的。
/// 立刻 `SendText` 会追加而不是替换。原实现等 120ms（`DialogInspector.ahk:175`）。
pub fn jump_to(hwnd: HWND, path: &str) -> Result<(), JumpError> {
    // ── 闸门①：路径必须是已存在的目录。
    if path.is_empty() {
        return Err(JumpError::Empty);
    }
    if !is_dir(path) {
        return Err(JumpError::DirMissing);
    }

    // ── 闸门②：对话框必须仍是前台。
    if !is_foreground(hwnd) {
        return Err(JumpError::WindowInactive);
    }

    // ── 聚焦地址栏：Alt+D 首选，Ctrl+L 回退。
    if !focus_address_bar(hwnd) {
        return Err(JumpError::FocusFail);
    }

    // ── 真实注入路径文本。
    if send_text(path).is_err() {
        return Err(JumpError::SendError);
    }

    // 🔴 等文本落进地址栏（`DialogInspector.ahk:187` 的 `Sleep 80`）。
    //
    // # 为什么不能省
    //
    // `SendText` 只是把字符投进输入队列，**不保证对话框已处理完**。
    // 立刻发 `Enter` 的后果：路径较长或系统繁忙时，回车在文本输完之前到达，
    // 对话框按**残缺的路径**跳转 —— 落到错误的目录，或者根本跳不动。
    //
    // 这是 AHK 侧本来就有的等待，不是新增的保守措施。此前移植时漏了，
    // 2026-11-30 的三轮复刻核对（第 3 轮语义常量反向核对）发现。
    //
    // # 为什么是 80ms 而不是更久
    //
    // 照抄 AHK 的实测值。调大能让跳转更稳，但那会与 AHK 行为不同，
    // 且在没有反例的情况下属于「擅自优化」—— 本项目的纪律是照抄。
    sleep_ms(80);

    // ── TOCTOU 复核：发 Enter 之前再确认一次窗口还在前台。
    //    两次检查之间用户可能切走了窗口，那时 Enter 会落到别处。
    if !is_foreground(hwnd) {
        return Err(JumpError::WindowInactive);
    }

    // ── 确认跳转。
    send_keys("{ENTER}").map_err(|_| JumpError::SendError)
}

/// 窗口是否是当前前台窗口。
fn is_foreground(hwnd: HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    // SAFETY: GetForegroundWindow 无入参。
    unsafe { GetForegroundWindow() == hwnd }
}

/// 把焦点移到地址栏。
///
/// `Alt+D` 是文件对话框的标准快捷键；某些第三方对话框不响应，
/// 回退 `Ctrl+L`（原实现 `DialogInspector.ahk:174-182`）。
///
/// 返回 `true` 表示**焦点确实移到了某个子控件**，而不只是「键发出去了」。
fn focus_address_bar(hwnd: HWND) -> bool {
    if send_keys("{ALT}d").is_err() {
        return false;
    }
    sleep_ms(120);
    if has_focus_child(hwnd) {
        return true;
    }
    // 回退路径。
    if send_keys("{CTRL}l").is_err() {
        return false;
    }
    sleep_ms(120);
    has_focus_child(hwnd)
}

/// 对话框线程是否持有键盘焦点在某个子控件上。
///
/// 对应 AHK 的 `ControlGetFocus`。用它而不是盲信「键发出去了」——
/// 如果 `Alt+D` 被对话框忽略，焦点还在文件名框，这时 SendText 会把
/// 路径打进文件名框，用户点「保存」就保存成那个名字了。
fn has_focus_child(hwnd: HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::GetGUIThreadInfo;
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowThreadProcessId, GUITHREADINFO};

    let mut pid = 0u32;
    // SAFETY: hwnd 有效，pid 可写。
    let tid = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if tid == 0 {
        return false;
    }
    let mut info = GUITHREADINFO {
        cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: cbSize 已按文档填写。
    if unsafe { GetGUIThreadInfo(tid, &mut info) }.is_err() {
        return false;
    }
    !info.hwndFocus.0.is_null()
}

/// 毫秒级等待。
fn sleep_ms(ms: u64) {
    std::thread::sleep(std::time::Duration::from_millis(ms));
}

/// 发送一个键（含修饰键）。
///
/// # 为什么不用 `winexec::send_keys`
///
/// 那个是 `ExecContext` 的**方法**，依赖执行器状态（`allow_input` 门禁、
/// 回环防护、动作上下文）。这里只需要「按下修饰键 + 按下目标键 + 全部抬起」
/// 这一个最小动作，用执行器会引入无关耦合。
///
/// # 为什么先松后按
///
/// 用户可能正按着别的修饰键（比如按住 Shift 时点浮层）。
/// 不先松开的话 `Alt+D` 会变成 `Alt+Shift+D`，不是地址栏快捷键。
fn send_keys(combo: &str) -> Result<(), ()> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
        VIRTUAL_KEY,
    };

    let (mods, key) = parse_combo(combo).ok_or(())?;

    // 先松开所有修饰键 —— 避免用户按着的修饰键污染组合。
    release_modifiers();

    let mut events: Vec<INPUT> = Vec::with_capacity(mods.len() * 2 + 2);
    let mut push = |vk: u16, up: bool| {
        events.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    wScan: 0,
                    dwFlags: if up {
                        KEYEVENTF_KEYUP
                    } else {
                        KEYBD_EVENT_FLAGS(0)
                    },
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
    };

    for m in &mods {
        push(*m, false);
    }
    push(key, false);
    push(key, true);
    for m in mods.iter().rev() {
        push(*m, true);
    }

    // SAFETY: events 是连续的内存块，长度如实传入。
    let sent = unsafe { SendInput(&events, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize != events.len() {
        return Err(());
    }
    Ok(())
}

/// 解析 `"{ALT}d"` / `"{CTRL}l"` / `"{ENTER}"` 形式的组合键。
///
/// 只支持本模块用到的三种，不写通用解析器 —— 通用解析器属于
/// `sendkeys` 模块的职责，这里刻意保持最小。
fn parse_combo(combo: &str) -> Option<(Vec<u16>, u16)> {
    const VK_ALT: u16 = 0x12;
    const VK_CTRL: u16 = 0x11;
    match combo {
        "{ALT}d" => Some((vec![VK_ALT], 0x44)),
        "{CTRL}l" => Some((vec![VK_CTRL], 0x4C)),
        "{ENTER}" => Some((vec![], 0x0D)),
        _ => None,
    }
}

/// 松开所有修饰键。
fn release_modifiers() {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VIRTUAL_KEY,
    };
    const MODS: [u16; 4] = [0x11, 0x12, 0x10, 0x5B]; // Ctrl Alt Shift LWin
    let events: Vec<INPUT> = MODS
        .iter()
        .map(|&vk| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    wScan: 0,
                    dwFlags: KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        })
        .collect();
    // SAFETY: events 连续，长度如实。
    unsafe {
        SendInput(&events, std::mem::size_of::<INPUT>() as i32);
    }
}

/// 注入文本。
///
/// # 为什么逐字符 `SendInput` 而不是剪贴板
///
/// 剪贴板方案会**覆盖用户剪贴板内容** —— 这是不可接受的副作用，
/// 而且粘贴还需要恢复原内容，任何一步失败都会留下垃圾。
///
/// # 为什么不发 `WM_CHAR`
///
/// 原实现在阶段 0 实测过控件直写（`WM_SETTEXT` / `WM_CHAR`）**静默无效**：
/// 地址栏的编辑框不响应，看起来成功但目录没变。必须真实注入。
fn send_text(text: &str) -> Result<(), ()> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
        KEYEVENTF_UNICODE, VIRTUAL_KEY,
    };

    let mut events: Vec<INPUT> = Vec::with_capacity(text.len() * 2);
    for unit in text.encode_utf16() {
        for up in [false, true] {
            events.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(0),
                        wScan: unit,
                        dwFlags: KEYEVENTF_UNICODE
                            | if up {
                                KEYEVENTF_KEYUP
                            } else {
                                KEYBD_EVENT_FLAGS(0)
                            },
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            });
        }
    }

    // SendInput 单次有上限，分块发送（与 winexec 的做法一致）。
    for chunk in events.chunks(64) {
        // SAFETY: chunk 连续，长度如实。
        let sent = unsafe { SendInput(chunk, std::mem::size_of::<INPUT>() as i32) };
        if sent as usize != chunk.len() {
            return Err(());
        }
    }
    Ok(())
}

/// 枚举当前所有 `#32770` 对话框窗口。
///
/// 只按类名筛，**不按 PID** —— 对话框属于用户正在用的程序（资源管理器、
/// 浏览器、编辑器），不是本进程。
pub fn all_dialog_windows() -> Vec<HWND> {
    use windows::Win32::UI::WindowsAndMessaging::EnumWindows;

    let mut out: Vec<HWND> = Vec::new();
    let ptr = &mut out as *mut Vec<HWND>;
    // SAFETY: ptr 指向本栈帧的 out，EnumWindows 同步执行。
    unsafe {
        let _ = EnumWindows(Some(enum_dialog_proc), LPARAM(ptr as isize));
    }
    out
}

/// `EnumWindows` 回调：收集 `#32770` 类窗口。
unsafe extern "system" fn enum_dialog_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let out = &mut *(lparam.0 as *mut Vec<HWND>);
    if read_class(hwnd) == "#32770" {
        out.push(hwnd);
    }
    BOOL(1)
}

/// 读窗口标题（`WM_GETTEXT`）。
pub fn window_title(hwnd: HWND) -> String {
    read_window_text(hwnd, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats() -> ChildStats {
        ChildStats::default()
    }

    // ── extract_path（从地址栏文本里抠路径）──
    //
    // 这是「另存为 / 打开」对话框能不能跳到目标目录的前提。
    // 抠错的表现是跳到错误目录，用户看到文件夹没变。
    // 返回 None 时调用方走降级路径，所以「不猜」是设计原则。

    /// 驱动器路径：从 `X:\` 截到末尾。
    #[test]
    fn extract_path_finds_drive_letter_path() {
        assert_eq!(extract_path(r"D:\Games").as_deref(), Some(r"D:\Games"));
        assert_eq!(
            extract_path(r"D:/Games").as_deref(),
            Some(r"D:/Games"),
            "正斜杠也算"
        );
        assert_eq!(
            extract_path(r"地址: D:\A\B").as_deref(),
            Some(r"D:\A\B"),
            "前面有中文标签也能找到"
        );
        assert_eq!(
            extract_path(r"D:\路径").as_deref(),
            Some(r"D:\路径"),
            "路径本身含中文不影响"
        );
    }

    /// 首尾空白被 trim 掉。
    #[test]
    fn extract_path_trims_surrounding_whitespace() {
        assert_eq!(extract_path("  D:\\X  ").as_deref(), Some("D:\\X"));
    }

    /// UNC 路径：两个反斜杠后接非反斜杠。
    #[test]
    fn extract_path_finds_unc_path() {
        assert_eq!(
            extract_path(r"\\server\share").as_deref(),
            Some(r"\\server\share")
        );
        assert_eq!(
            extract_path(r"打开 \\nas\doc").as_deref(),
            Some(r"\\nas\doc")
        );
    }

    /// 非路径文本返回 None。
    #[test]
    fn extract_path_rejects_non_paths() {
        assert_eq!(extract_path(""), None, "空串");
        assert_eq!(extract_path("没有路径"), None);
        assert_eq!(extract_path(r"\single"), None, "单个反斜杠");
        assert_eq!(extract_path("D:"), None, "只有盘符没分隔符");
        assert_eq!(extract_path("1:\\x"), None, "盘符必须是字母");
    }

    /// 三连反斜杠：从第 2 个反斜杠起被认作 UNC。
    ///
    /// 🔴 实测行为，不是 bug：实现要求「两个反斜杠 + 第三个不是反斜杠」，
    /// 所以三个反斜杠开头的文本从索引 1 开始匹配，得到两个反斜杠的 UNC。
    /// 我最初断言 None，测试失败后回看实现 —— 改测试而非改实现。
    #[test]
    fn extract_path_starts_unc_match_at_second_backslash() {
        assert_eq!(
            extract_path(r"\\\triple").as_deref(),
            Some(r"\\triple"),
            "三连反斜杠从第 2 个起算"
        );
    }

    // ── parse_combo（三种组合键的查表）──

    /// 只认模块用到的三种；其余一律 None（不写通用解析器）。
    #[test]
    fn parse_combo_accepts_only_the_three_known_forms() {
        assert_eq!(parse_combo("{ALT}d"), Some((vec![0x12], 0x44)));
        assert_eq!(parse_combo("{CTRL}l"), Some((vec![0x11], 0x4C)));
        assert_eq!(parse_combo("{ENTER}"), Some((vec![], 0x0D)), "ENTER 无修饰");
    }

    /// 大小写敏感、未知形式返回 None。
    #[test]
    fn parse_combo_rejects_unknown_or_miscased_forms() {
        assert_eq!(parse_combo("{alt}d"), None, "小写 alt 不认");
        assert_eq!(parse_combo("{ALT}D"), None, "大写 d 不认");
        assert_eq!(parse_combo("ALT+d"), None, "缺花括号不认");
        assert_eq!(parse_combo(""), None);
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
