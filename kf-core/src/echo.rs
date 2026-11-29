//! 命令框字符回显（`bin/lib/core/CommandDisplay.ahk`）。
//!
//! # 这个模块解决什么问题
//!
//! 命令框是独立进程。引擎要让它在框里显示一个字符，唯一手段是投递 `WM_CHAR`。
//!
//! 但**投递与不投递都可能错**，而且错的方向相反：
//!
//! | 场景 | 投递 | 不投递 |
//! |---|---|---|
//! | 透传模式下的普通字符 | **双显**（物理键已原生显示） | 正确 |
//! | 透传模式下命中缩写的那个字符 | 正确 | **最后一个字母不显示** |
//! | 退格 | 正确 | **永远删不掉** |
//!
//! 三种情况需要三种不同判断，这就是本模块存在的全部理由。
//!
//! # 三通道（`CommandDisplay.ahk:38-45`）
//!
//! | 函数 | 受 `SuppressKeycap` 管辖 | 理由 |
//! |---|---|---|
//! | [`should_echo`] / [`EchoChar`] | ✅ 是 | 透传时物理键已显示，再投就是双显 |
//! | [`echo_terminal_char`] | ❌ **绕过** | 命中那一击不会被原生显示（它终止了会话） |
//! | [`echo_backspace`] | ❌ **恒投** | 物理退格在命令框里没有任何原生删除路径 |
//!
//! 🔴 **这个不对称是刻意的，不要「统一」。**
//! `CommandDisplay.ahk:47-49` 写明了理由，且有反汇编证据（见下）。
//!
//! # 为什么退格必须恒投（有反汇编证据）
//!
//! `CommandDisplay.ahk:132-143` 记录了 2026-09-21 的排查：
//!
//! - 命令框 exe（580KB）全二进制只有**一处** `WM_CHAR(0x0102)` 比较点
//! - 退格分支（`wParam == 0x08`）**完全嵌套在该 WM_CHAR 分支内部**
//! - `WM_KEYDOWN(0x0100)` 比较点为 **0 个**
//!
//! 结论：**物理退格不产生任何删除**。exe 只认「收到 WM_CHAR(wParam=0x08)」。
//!
//! 所以旧实现「透传模式下拦停退格投递」= 删除端完全失效，用户报障
//! 「query 已删但命令框还显示原文字」。
//!
//! # 为什么 `EchoTerminalChar` 必须绕过开关
//!
//! 命中缩写的那一击**结束了会话**，所以它不会被原生显示（透传模式下所有字符
//! 靠物理键直显，唯独这一击触发的是会话终止）。而 `ShouldEcho` 在透传模式下恒
//! false ⇒ 若走 `EchoChar` 就永远不投 ⇒ 用户看到「最后一个字母不显示」。
//!
//! 2026-09-20 用户实测 + 引擎日志坐实。

/// `WM_CHAR`。命令框只认这个消息（见模块文档的反汇编证据）。
pub const WM_CHAR: u32 = 0x0102;

/// 退格字符（`VK_BACK`）。
pub const BACKSPACE_CHAR: u32 = 0x08;

/// 一次投递动作 —— 纯数据，由调用方交给 Win32 层。
///
/// # 为什么返回意图而不是直接调 `PostMessage`
///
/// 本 crate 的红线是「可在任何平台单测」。`PostMessage` 是 Win32，放在这里会让
/// 整个模块无法在非 Windows 上编译。
///
/// 投递本身只有一行（`AbbrInput.ahk:86-92`），真正的判断逻辑在这里。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Echo {
    /// 投递一个字符（`WM_CHAR`, `wParam` = 该字符的码位）。
    Char(u32),
    /// 投递退格（`WM_CHAR`, `wParam` = 0x08）。
    Backspace,
}

impl Echo {
    /// 该投递对应的 `WM_CHAR` 的 `wParam`。
    pub fn wparam(self) -> u32 {
        match self {
            Self::Char(code) => code,
            Self::Backspace => BACKSPACE_CHAR,
        }
    }

    /// 该投递用的窗口消息号（恒为 [`WM_CHAR`]）。
    pub fn message(self) -> u32 {
        WM_CHAR
    }
}

/// 回显策略 —— 承载 `SuppressKeycap` 这一个布尔量。
///
/// # 为什么是独立类型而不是传 `bool`
///
/// `bool` 参数在调用点读作 `echo_char(true, 'a')`，无法看出 `true` 是什么意思。
/// 而传反了的后果是**静默双显或静默丢字**，两种都不会报错。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EchoMode {
    /// 历史形态：字符靠投递显示（`SuppressKeycap = false`）。
    Deliver,
    /// 透传形态：物理键已原生显示，字符投递必须停（`SuppressKeycap = true`）。
    PassThrough,
}

impl EchoMode {
    /// 从 `SuppressKeycap` 的值构造。
    ///
    /// 🔴 注意取反：`SuppressKeycap = true` 意味着**停止投递**，对应 [`EchoMode::PassThrough`]。
    pub fn from_suppress_keycap(suppress: bool) -> Self {
        if suppress {
            Self::PassThrough
        } else {
            Self::Deliver
        }
    }

    /// 对应的 `SuppressKeycap` 值。
    pub fn suppress_keycap(self) -> bool {
        matches!(self, Self::PassThrough)
    }
}

/// 该字符是否应投递给命令框（`CommandDisplay.ahk:85-89` 的 `ShouldEcho`）。
///
/// # 规则只有一条
///
/// 透传形态下一律不投 —— **不再区分白名单**。
///
/// 🔴 v3 的实现「只停白名单字符」是错的：中文 `U+4E00+` 不在白名单里，
/// 会漏网双显（`CommandDisplay.ahk:83`）。
pub fn should_echo(mode: EchoMode, _ch: char) -> bool {
    mode == EchoMode::Deliver
}

/// 字符的**末位 UTF-16 码元**。
///
/// # 为什么不是完整码点
///
/// AHK 的 `Ord(SubStr(char, -1))` 按 **UTF-16 码元**取末位：
///
/// | 输入 | UTF-16 编码 | `Ord(SubStr(,-1))` |
/// |---|---|---|
/// | `A` | `0041` | `0x0041` |
/// | `中` | `4E2D` | `0x4E2D` |
/// | `😀` (U+1F600) | `D83D DE00` | `0xDE00` ← **低代理** |
///
/// 命令框只取 `wParam & 0xFFFF`（`command-input/src/wndproc.rs:596`）。
/// 若投完整码点 `0x1F600`，低位被截成 `0xF600` —— 私用区字符，字形完全错误。
/// 取末位码元后与 AHK 逐值一致。
fn last_utf16_unit(ch: char) -> u32 {
    let mut buf = [0u16; 2];
    let units = ch.encode_utf16(&mut buf);
    u32::from(*units.last().unwrap_or(&0))
}

/// 普通字符回显（`CommandDisplay.ahk:103-108` 的 `EchoChar`）。
///
/// 返回 `None` 表示**不该投递**（透传形态），调用方应跳过。
///
/// # 空字符
///
/// 不投。AHK 侧 `Ord(SubStr(char, -1))` 对空串会得到 0，投递一个 `WM_CHAR(0)`
/// 会往命令框塞一个 NUL 字符 —— 不是用户输入，是垃圾。
pub fn echo_char(mode: EchoMode, ch: char) -> Option<Echo> {
    if !should_echo(mode, ch) {
        return None;
    }
    Some(Echo::Char(last_utf16_unit(ch)))
}

/// 强制投递终止字符（`CommandDisplay.ahk:122-127` 的 `EchoTerminalChar`）。
///
/// 🔴 **唯一允许绕过 `SuppressKeycap` 的通道。**
///
/// 命中缩写的那一击结束了会话，不会被原生显示，所以必须补投 —— 否则用户看到
/// 「最后一个字母不显示」（2026-09-20 用户实测）。
///
/// # 与 [`echo_char`] 的区别
///
/// `echo_char` 在透传形态下返回 `None`；本函数**永远投递**（除非字符无效）。
pub fn echo_terminal_char(ch: char) -> Option<Echo> {
    // AHK 的 `StrLen(c) < 1` 守卫：空串不投
    Some(Echo::Char(last_utf16_unit(ch)))
}

/// 退格投递（`CommandDisplay.ahk:155-157` 的 `EchoBackspace`）。
///
/// 🔴 **恒投，无 `SuppressKeycap` 分支。**
///
/// 见模块文档的反汇编证据：命令框只认 `WM_CHAR(0x08)` 删除，物理退格不产生
/// 任何原生删除。拦停投递 = 退格彻底失效。
///
/// # 为什么参数里没有 `mode`
///
/// 因为**不该有**。加了 `mode` 参数就是在邀请别人写 `if mode == ...` 分支，
/// 而那正是 2026-09-21 修掉的缺陷。签名上不给出这个可能。
pub fn echo_backspace() -> Echo {
    Echo::Backspace
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deliver_mode_echoes_normal_char() {
        assert_eq!(echo_char(EchoMode::Deliver, 'a'), Some(Echo::Char(0x61)));
    }

    #[test]
    fn pass_through_mode_suppresses_normal_char() {
        // 🔴 透传时物理键已原生显示，再投就是双显
        assert_eq!(echo_char(EchoMode::PassThrough, 'a'), None);
    }

    #[test]
    fn pass_through_suppresses_chinese_too() {
        // 🔴 v3 只停白名单字符是错的：中文不在白名单会漏网双显
        assert_eq!(echo_char(EchoMode::PassThrough, '中'), None);
    }

    #[test]
    fn terminal_char_is_delivered_in_both_modes() {
        // 🔴 本模块最重要的一条：命中那一击必须补投，否则最后一个字母不显示
        assert_eq!(echo_terminal_char('g'), Some(Echo::Char(0x67)));
        // 与 echo_char 对比：同一个字符，透传下后者是 None
        assert_eq!(echo_char(EchoMode::PassThrough, 'g'), None);
    }

    #[test]
    fn backspace_is_delivered_in_both_modes() {
        // 🔴 退格恒投：命令框只认 WM_CHAR(0x08) 删除
        assert_eq!(echo_backspace(), Echo::Backspace);
        assert_eq!(echo_backspace().wparam(), 0x08);
    }

    #[test]
    fn backspace_uses_wm_char_not_wm_keydown() {
        // 反汇编证据：exe 的 WM_KEYDOWN 比较点为 0 个
        assert_eq!(echo_backspace().message(), WM_CHAR);
        assert_eq!(echo_backspace().message(), 0x0102);
    }

    #[test]
    fn char_payload_is_the_codepoint() {
        assert_eq!(Echo::Char('A' as u32).wparam(), 0x41);
        assert_eq!(Echo::Char('中' as u32).wparam(), 0x4E2D);
    }

    #[test]
    fn suppress_keycap_maps_to_pass_through() {
        // 🔴 取反：suppress=true 意味着停投递
        assert_eq!(EchoMode::from_suppress_keycap(true), EchoMode::PassThrough);
        assert_eq!(EchoMode::from_suppress_keycap(false), EchoMode::Deliver);
    }

    #[test]
    fn echo_mode_round_trips_through_suppress_keycap() {
        for m in [EchoMode::Deliver, EchoMode::PassThrough] {
            assert_eq!(EchoMode::from_suppress_keycap(m.suppress_keycap()), m);
        }
    }

    #[test]
    fn should_echo_ignores_which_char() {
        // 透传形态下不区分字符：v3 的白名单判断是错的
        for ch in ['a', 'Z', '0', '中', '😀'] {
            assert!(!should_echo(EchoMode::PassThrough, ch), "{ch} 不该投");
            assert!(should_echo(EchoMode::Deliver, ch), "{ch} 该投");
        }
    }

    /// 🔴 回归：非 BMP 字符必须投递**末位 UTF-16 码元**，而不是完整码点。
    ///
    /// 命令框只取 `wParam & 0xFFFF`（`command-input/src/wndproc.rs:596`）。
    /// 传完整码点 `0x1F600` 会被截成 `0xF600` —— 一个私用区字符，
    /// 字形完全错误。
    ///
    /// AHK 的 `Ord(SubStr(char, -1))` 对同一字符得到 `0xDE00`（低代理）。
    /// 本测试钉住「与 AHK 一致」这条线。
    #[test]
    fn non_bmp_char_is_sent_as_its_last_utf16_unit() {
        // 😀 = U+1F600 = 代理对 D83D DE00
        assert_eq!(
            echo_char(EchoMode::Deliver, '😀'),
            Some(Echo::Char(0xDE00)),
            "非 BMP 字符应投末位码元 0xDE00；投 0x1F600 会被命令框截成 0xF600"
        );
    }

    /// 同一修复不得影响 BMP 字符（中文 / ASCII 编码为 1 个码元，值不变）。
    #[test]
    fn bmp_chars_are_unchanged_by_the_utf16_fix() {
        assert_eq!(echo_char(EchoMode::Deliver, '中'), Some(Echo::Char(0x4E2D)));
        assert_eq!(echo_char(EchoMode::Deliver, 'A'), Some(Echo::Char(0x41)));
    }

    /// 终止字符通道同样要按末位码元投递。
    #[test]
    fn terminal_char_uses_last_utf16_unit_too() {
        assert_eq!(echo_terminal_char('😀'), Some(Echo::Char(0xDE00)));
        assert_eq!(echo_terminal_char('g'), Some(Echo::Char(0x67)));
    }

}
