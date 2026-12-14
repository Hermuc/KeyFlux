//! 窗口探测器（HK-18）—— 把窗口信息格式化成可粘贴的匹配条件。
//!
//! # 为什么需要它
//!
//! 用户配置「激活或运行」类动作时要写窗口条件（`ahk_class` / `ahk_exe` / 标题），
//! 而这些值只能从**运行中的窗口**上读出来。没有这个工具，用户只能猜。
//!
//! # 与旧 `WindowSpy.ahk` 的关系
//!
//! 旧版是 225 行的 AHK 脚本，显示标题/类名/进程名之外还有鼠标坐标、窗口矩形、
//! 状态栏文本、控件树文本等。本模块只做**核心部分**：三项标识符 + 三种组合形式。
//!
//! 取舍理由：用户的实际用途是「查窗口类名/标题以便写窗口条件」，
//! 坐标与控件文本对写条件没有帮助。旧脚本在提交 `336ab79` 被删除时
//! 理由就是「没有读者」—— 如果新版把 225 行全部搬过来，
//! 那 90% 的内容同样没有读者。

/// 一个窗口的可展示信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowFacts {
    /// 窗口标题（可能为空 —— 很多辅助窗口没有标题）。
    pub title: String,
    /// 窗口类名（`GetClassNameW`）。
    pub class: String,
    /// 进程可执行文件名（如 `chrome.exe`）。
    pub exe: String,
}

impl WindowFacts {
    pub fn new(title: impl Into<String>, class: impl Into<String>, exe: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            class: class.into(),
            exe: exe.into(),
        }
    }

    /// 三种单标识符形式，每行一个。
    ///
    /// 对应旧 `WindowSpy.ahk:38-40` 的提示：
    /// ```ahk
    /// ▷ 窗口名:      无标题 - 记事本
    /// ▷ 进程名:      ahk_exe notepad.exe
    /// ▷ 窗口类名:   ahk_class Notepad
    /// ```
    ///
    /// # 空值怎么处理
    ///
    /// 标题为空时**不输出标题行** —— 输出一个空的标题行会让用户
    /// 以为「匹配空标题」是个有效条件，而 `WinMatch::matches` 里
    /// `Some("")` 与 `None` 的语义完全不同。
    pub fn identifier_lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        if !self.title.is_empty() {
            out.push(format!("窗口名: {}", self.title));
        }
        out.push(format!("进程名: ahk_exe {}", self.exe));
        out.push(format!("窗口类名: ahk_class {}", self.class));
        out
    }

    /// 最精确的组合条件：`标题 ahk_class 类名 ahk_exe 进程名`。
    ///
    /// 对应旧版提示「也可以组合两个标识符: 记事 ahk_exe notepad.exe (更精确)」。
    ///
    /// # 为什么把三项都放上
    ///
    /// `WinMatch::matches` 是 **AND** 语义：三项都给出来就是「同时满足」。
    /// 这是最不容易误匹配的形式 —— 同类窗口的标题常变（浏览器标签页），
    /// 同进程的类名也可能有多个（主窗 + 对话框）。
    ///
    /// 标题为空时跳过它（同上：不制造假的空标题条件）。
    pub fn combined(&self) -> String {
        let mut parts = Vec::new();
        if !self.title.is_empty() {
            parts.push(self.title.clone());
        }
        parts.push(format!("ahk_class {}", self.class));
        parts.push(format!("ahk_exe {}", self.exe));
        parts.join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notepad() -> WindowFacts {
        WindowFacts::new("无标题 - 记事本", "Notepad", "notepad.exe")
    }

    /// 三项标识符按「窗口名 / 进程名 / 窗口类名」顺序输出。
    #[test]
    fn identifier_lines_cover_all_three_forms() {
        let lines = notepad().identifier_lines();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], "窗口名: 无标题 - 记事本");
        assert_eq!(lines[1], "进程名: ahk_exe notepad.exe");
        assert_eq!(lines[2], "窗口类名: ahk_class Notepad");
    }

    /// 🔴 标题为空时不输出标题行。
    ///
    /// 很多辅助窗口（输入法候选窗、托盘溢出窗）没有标题。
    /// 若输出「窗口名: 」这样一行，用户复制去当条件会得到
    /// `Some("")` —— 而 `WinMatch` 里空串与 `None` 语义不同：
    /// 前者要求标题**恰好为空**，后者不限制标题。
    #[test]
    fn empty_title_is_omitted() {
        let f = WindowFacts::new("", "WorkerW", "explorer.exe");
        let lines = f.identifier_lines();
        assert_eq!(lines.len(), 2, "标题为空时只输出两项");
        assert!(
            !lines.iter().any(|l| l.contains("窗口名")),
            "不该出现标题行"
        );
    }

    /// 组合形式：标题 + 类名 + 进程名，空格分隔。
    #[test]
    fn combined_joins_three_parts() {
        assert_eq!(
            notepad().combined(),
            "无标题 - 记事本 ahk_class Notepad ahk_exe notepad.exe"
        );
    }

    /// 标题为空时组合形式只有两项。
    #[test]
    fn combined_omits_empty_title() {
        let f = WindowFacts::new("", "Chrome_WidgetWin_1", "chrome.exe");
        assert_eq!(
            f.combined(),
            "ahk_class Chrome_WidgetWin_1 ahk_exe chrome.exe"
        );
    }

    /// 标题含空格时原样保留（AHK 的 WinTitle 是子串匹配，空格无害）。
    #[test]
    fn title_with_spaces_is_preserved() {
        let f = WindowFacts::new("文件资源管理器 - D 盘", "CabinetWClass", "explorer.exe");
        assert_eq!(
            f.combined(),
            "文件资源管理器 - D 盘 ahk_class CabinetWClass ahk_exe explorer.exe"
        );
    }
}
