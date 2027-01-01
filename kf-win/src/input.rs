//! 键盘/鼠标输入注入与焦点/捕获（winsafe 安全封装）。
//!
//! 只暴露业务需要的最小事件类型（[`KeyStroke`] / [`MouseStroke`]）与操作，
//! 不向调用方泄漏 `INPUT` / `KEYBDINPUT` / `MOUSEINPUT` 等 Win32 裸结构。

use windows::Win32::Foundation::HWND;
use winsafe::{self as w, co};

/// `SendInput` 单次调用上限（经验值 64 足够安全）；超出时分块发送。
const SEND_INPUT_CHUNK: usize = 64;

/// 把动态虚拟键码映射为 winsafe 的 `co::VK` 常量。
///
/// winsafe 的 `co::VK::from_raw` 是 `unsafe`，本 crate 禁止 `unsafe`；
/// 因此这里用显式常量表覆盖 KeyFlux 可能注入/查询的虚拟键，未知值返回 `None`。
fn vk_const(vk: u16) -> Option<co::VK> {
    Some(match vk {
        0x01 => co::VK::LBUTTON,
        0x02 => co::VK::RBUTTON,
        0x03 => co::VK::CANCEL,
        0x04 => co::VK::MBUTTON,
        0x05 => co::VK::XBUTTON1,
        0x06 => co::VK::XBUTTON2,
        0x08 => co::VK::BACK,
        0x09 => co::VK::TAB,
        0x0C => co::VK::CLEAR,
        0x0D => co::VK::RETURN,
        0x10 => co::VK::SHIFT,
        0x11 => co::VK::CONTROL,
        0x12 => co::VK::MENU,
        0x13 => co::VK::PAUSE,
        0x14 => co::VK::CAPITAL,
        0x15 => co::VK::KANA,
        0x16 => co::VK::IME_ON,
        0x17 => co::VK::JUNJA,
        0x18 => co::VK::FINAL,
        0x19 => co::VK::HANJA,
        0x1A => co::VK::IME_OFF,
        0x1B => co::VK::ESCAPE,
        0x1C => co::VK::CONVERT,
        0x1D => co::VK::NONCONVERT,
        0x1E => co::VK::ACCEPT,
        0x1F => co::VK::MODECHANGE,
        0x20 => co::VK::SPACE,
        0x21 => co::VK::PRIOR,
        0x22 => co::VK::NEXT,
        0x23 => co::VK::END,
        0x24 => co::VK::HOME,
        0x25 => co::VK::LEFT,
        0x26 => co::VK::UP,
        0x27 => co::VK::RIGHT,
        0x28 => co::VK::DOWN,
        0x29 => co::VK::SELECT,
        0x2A => co::VK::PRINT,
        0x2B => co::VK::EXECUTE,
        0x2C => co::VK::SNAPSHOT,
        0x2D => co::VK::INSERT,
        0x2E => co::VK::DELETE,
        0x2F => co::VK::HELP,
        0x30 => co::VK::CHAR_0,
        0x31 => co::VK::CHAR_1,
        0x32 => co::VK::CHAR_2,
        0x33 => co::VK::CHAR_3,
        0x34 => co::VK::CHAR_4,
        0x35 => co::VK::CHAR_5,
        0x36 => co::VK::CHAR_6,
        0x37 => co::VK::CHAR_7,
        0x38 => co::VK::CHAR_8,
        0x39 => co::VK::CHAR_9,
        0x41 => co::VK::CHAR_A,
        0x42 => co::VK::CHAR_B,
        0x43 => co::VK::CHAR_C,
        0x44 => co::VK::CHAR_D,
        0x45 => co::VK::CHAR_E,
        0x46 => co::VK::CHAR_F,
        0x47 => co::VK::CHAR_G,
        0x48 => co::VK::CHAR_H,
        0x49 => co::VK::CHAR_I,
        0x4A => co::VK::CHAR_J,
        0x4B => co::VK::CHAR_K,
        0x4C => co::VK::CHAR_L,
        0x4D => co::VK::CHAR_M,
        0x4E => co::VK::CHAR_N,
        0x4F => co::VK::CHAR_O,
        0x50 => co::VK::CHAR_P,
        0x51 => co::VK::CHAR_Q,
        0x52 => co::VK::CHAR_R,
        0x53 => co::VK::CHAR_S,
        0x54 => co::VK::CHAR_T,
        0x55 => co::VK::CHAR_U,
        0x56 => co::VK::CHAR_V,
        0x57 => co::VK::CHAR_W,
        0x58 => co::VK::CHAR_X,
        0x59 => co::VK::CHAR_Y,
        0x5A => co::VK::CHAR_Z,
        0x5B => co::VK::LWIN,
        0x5C => co::VK::RWIN,
        0x5D => co::VK::APPS,
        0x5F => co::VK::SLEEP,
        0x60 => co::VK::NUMPAD0,
        0x61 => co::VK::NUMPAD1,
        0x62 => co::VK::NUMPAD2,
        0x63 => co::VK::NUMPAD3,
        0x64 => co::VK::NUMPAD4,
        0x65 => co::VK::NUMPAD5,
        0x66 => co::VK::NUMPAD6,
        0x67 => co::VK::NUMPAD7,
        0x68 => co::VK::NUMPAD8,
        0x69 => co::VK::NUMPAD9,
        0x6A => co::VK::MULTIPLY,
        0x6B => co::VK::ADD,
        0x6C => co::VK::SEPARATOR,
        0x6D => co::VK::SUBTRACT,
        0x6E => co::VK::DECIMAL,
        0x6F => co::VK::DIVIDE,
        0x70 => co::VK::F1,
        0x71 => co::VK::F2,
        0x72 => co::VK::F3,
        0x73 => co::VK::F4,
        0x74 => co::VK::F5,
        0x75 => co::VK::F6,
        0x76 => co::VK::F7,
        0x77 => co::VK::F8,
        0x78 => co::VK::F9,
        0x79 => co::VK::F10,
        0x7A => co::VK::F11,
        0x7B => co::VK::F12,
        0x7C => co::VK::F13,
        0x7D => co::VK::F14,
        0x7E => co::VK::F15,
        0x7F => co::VK::F16,
        0x80 => co::VK::F17,
        0x81 => co::VK::F18,
        0x82 => co::VK::F19,
        0x83 => co::VK::F20,
        0x84 => co::VK::F21,
        0x85 => co::VK::F22,
        0x86 => co::VK::F23,
        0x87 => co::VK::F24,
        0x90 => co::VK::NUMLOCK,
        0x91 => co::VK::SCROLL,
        0xA0 => co::VK::LSHIFT,
        0xA1 => co::VK::RSHIFT,
        0xA2 => co::VK::LCONTROL,
        0xA3 => co::VK::RCONTROL,
        0xA4 => co::VK::LMENU,
        0xA5 => co::VK::RMENU,
        0xA6 => co::VK::BROWSER_BACK,
        0xA7 => co::VK::BROWSER_FORWARD,
        0xA8 => co::VK::BROWSER_REFRESH,
        0xA9 => co::VK::BROWSER_STOP,
        0xAA => co::VK::BROWSER_SEARCH,
        0xAB => co::VK::BROWSER_FAVORITES,
        0xAC => co::VK::BROWSER_HOME,
        0xAD => co::VK::VOLUME_MUTE,
        0xAE => co::VK::VOLUME_DOWN,
        0xAF => co::VK::VOLUME_UP,
        0xB0 => co::VK::MEDIA_NEXT_TRACK,
        0xB1 => co::VK::MEDIA_PREV_TRACK,
        0xB2 => co::VK::MEDIA_STOP,
        0xB3 => co::VK::MEDIA_PLAY_PAUSE,
        0xB4 => co::VK::LAUNCH_MAIL,
        0xB5 => co::VK::LAUNCH_MEDIA_SELECT,
        0xB6 => co::VK::LAUNCH_APP1,
        0xB7 => co::VK::LAUNCH_APP2,
        0xBA => co::VK::OEM_1,
        0xBB => co::VK::OEM_PLUS,
        0xBC => co::VK::OEM_COMMA,
        0xBD => co::VK::OEM_MINUS,
        0xBE => co::VK::OEM_PERIOD,
        0xBF => co::VK::OEM_2,
        0xC0 => co::VK::OEM_3,
        0xDB => co::VK::OEM_4,
        0xDC => co::VK::OEM_5,
        0xDD => co::VK::OEM_6,
        0xDE => co::VK::OEM_7,
        0xDF => co::VK::OEM_8,
        0xE1 => co::VK::OEM_AX,
        0xE2 => co::VK::OEM_102,
        _ => return None,
    })
}

/// 查询指定虚拟键当前是否按下（`GetAsyncKeyState` 安全封装）。
///
/// 未知虚拟键返回 `false`。
pub fn is_key_down(vk: u16) -> bool {
    vk_const(vk).is_some_and(w::GetAsyncKeyState)
}

/// 查询指定虚拟键在此线程消息队列中的同步按下状态（`GetKeyState` 安全封装）。
///
/// 消息处理过程里（例如 `WM_CHAR`）应使用本函数：`GetKeyState` 反映与当前消息
/// 对应的同步状态，`GetAsyncKeyState` 在快速输入时可能读到已抬起的键。
pub fn is_key_down_sync(vk: u16) -> bool {
    vk_const(vk).is_some_and(|known| w::GetKeyState(known).0)
}

/// 查询指定虚拟键的切换状态（如 CapsLock / NumLock，`GetKeyState` 低位）。
///
/// 未知虚拟键返回 `false`。
pub fn is_key_toggled_sync(vk: u16) -> bool {
    vk_const(vk).is_some_and(|known| w::GetKeyState(known).1)
}

/// 移动鼠标指针到屏幕坐标（`SetCursorPos` 安全封装）。
pub fn set_cursor_pos(x: i32, y: i32) -> Result<(), String> {
    w::SetCursorPos(x, y).map_err(|e| e.to_string())
}

/// 单条键盘注入事件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyStroke {
    /// 按下/抬起某个虚拟键；虚拟键码须在安全映射表内。
    Key {
        /// 虚拟键码（`VK_*`）。
        vk: u16,
        /// `true` = 抬起，`false` = 按下。
        up: bool,
    },
    /// 以 `KEYEVENTF_UNICODE` 注入一个 UTF-16 码元。
    Unicode {
        /// UTF-16 码元。
        unit: u16,
        /// `true` = 抬起，`false` = 按下。
        up: bool,
    },
}

/// 单条鼠标注入事件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseStroke {
    /// 相对移动 `(dx, dy)` 像素。
    Move {
        /// 水平位移。
        dx: i32,
        /// 垂直位移。
        dy: i32,
    },
    /// 滚轮滚动；`delta` 带符号（一个刻度 = 120）。
    Wheel {
        /// 带符号滚动量。
        delta: i32,
        /// `true` = 水平滚轮（`MOUSEEVENTF_HWHEEL`）。
        horizontal: bool,
    },
    /// 鼠标按键按下/抬起。
    Button {
        /// 按键。
        button: MouseButton,
        /// `true` = 抬起，`false` = 按下。
        down: bool,
    },
}

/// 鼠标按键。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    /// 左键。
    Left,
    /// 右键。
    Right,
    /// 中键。
    Middle,
}

fn key_event(vk: u16, up: bool) -> Result<w::HwKbMouse, String> {
    let known = vk_const(vk).ok_or_else(|| format!("SendInput: 未知虚拟键 0x{vk:02X}"))?;
    Ok(w::HwKbMouse::Kb(w::KEYBDINPUT {
        wVk: known,
        dwFlags: if up {
            co::KEYEVENTF::KEYUP
        } else {
            co::KEYEVENTF::NoValue
        },
        ..Default::default()
    }))
}

fn mouse_event(stroke: MouseStroke) -> w::HwKbMouse {
    let (dx, dy, mouse_data, flags) = match stroke {
        MouseStroke::Move { dx, dy } => (dx, dy, 0, co::MOUSEEVENTF::MOVE),
        MouseStroke::Wheel { delta, horizontal } => (
            0,
            0,
            delta as u32,
            if horizontal {
                co::MOUSEEVENTF::HWHEEL
            } else {
                co::MOUSEEVENTF::WHEEL
            },
        ),
        MouseStroke::Button { button, down } => {
            let flags = match (button, down) {
                (MouseButton::Left, false) => co::MOUSEEVENTF::LEFTDOWN,
                (MouseButton::Left, true) => co::MOUSEEVENTF::LEFTUP,
                (MouseButton::Right, false) => co::MOUSEEVENTF::RIGHTDOWN,
                (MouseButton::Right, true) => co::MOUSEEVENTF::RIGHTUP,
                (MouseButton::Middle, false) => co::MOUSEEVENTF::MIDDLEDOWN,
                (MouseButton::Middle, true) => co::MOUSEEVENTF::MIDDLEUP,
            };
            (0, 0, 0, flags)
        }
    };
    w::HwKbMouse::Mouse(w::MOUSEINPUT {
        dx,
        dy,
        mouseData: mouse_data,
        dwFlags: flags,
        ..Default::default()
    })
}

fn send_all(events: &[w::HwKbMouse]) -> Result<(), String> {
    for chunk in events.chunks(SEND_INPUT_CHUNK) {
        let sent = match w::SendInput(chunk) {
            Ok(n) => n as usize,
            Err(e) => return Err(format!("SendInput: {e}")),
        };
        if sent != chunk.len() {
            return Err(format!(
                "SendInput 只发送了 {sent}/{} 项（可能被 UIPI 阻止）",
                chunk.len()
            ));
        }
    }
    Ok(())
}

/// 发送一批键盘事件（按 64 条分块 `SendInput`）。
///
/// 先用 [`vk_const`] 校验全部虚拟键，任一未知键立即返回 `Err`，不会发半批事件。
pub fn send_key_events(events: &[KeyStroke]) -> Result<(), String> {
    let mut converted = Vec::with_capacity(events.len());
    for event in events {
        converted.push(match *event {
            KeyStroke::Key { vk, up } => key_event(vk, up)?,
            KeyStroke::Unicode { unit, up } => w::HwKbMouse::Kb(w::KEYBDINPUT {
                wVk: co::VK::NoValue,
                wScan: unit,
                dwFlags: if up {
                    co::KEYEVENTF::UNICODE | co::KEYEVENTF::KEYUP
                } else {
                    co::KEYEVENTF::UNICODE
                },
                ..Default::default()
            }),
        });
    }
    send_all(&converted)
}

/// 发送一批鼠标事件（按 64 条分块 `SendInput`）。
pub fn send_mouse_events(events: &[MouseStroke]) -> Result<(), String> {
    let converted: Vec<w::HwKbMouse> = events.iter().copied().map(mouse_event).collect();
    send_all(&converted)
}

/// 发送若干键盘事件；仅当全部事件都成功入队时返回 `true`。
fn send(events: &[w::HwKbMouse]) -> bool {
    matches!(w::SendInput(events), Ok(n) if n as usize == events.len())
}

/// Ctrl+C 的四个事件：Ctrl↓ C↓ C↑ Ctrl↑。
///
/// 🔴 顺序不能错：Ctrl 必须最先按下、最后抬起。
fn ctrl_c_events() -> [w::HwKbMouse; 4] {
    [
        w::HwKbMouse::Kb(w::KEYBDINPUT {
            wVk: co::VK::CONTROL,
            ..Default::default()
        }),
        w::HwKbMouse::Kb(w::KEYBDINPUT {
            wVk: co::VK::CHAR_C,
            ..Default::default()
        }),
        w::HwKbMouse::Kb(w::KEYBDINPUT {
            wVk: co::VK::CHAR_C,
            dwFlags: co::KEYEVENTF::KEYUP,
            ..Default::default()
        }),
        w::HwKbMouse::Kb(w::KEYBDINPUT {
            wVk: co::VK::CONTROL,
            dwFlags: co::KEYEVENTF::KEYUP,
            ..Default::default()
        }),
    ]
}

/// 向系统输入队列发送 Ctrl+C：Ctrl↓ C↓ C↑ Ctrl↑。
///
/// 🔴 四个事件必须齐全，少一个抬起事件会让 Ctrl 或 C 留在按下状态。任一事件未
/// 能入队（`SendInput` 失败或返回数量不足）时返回 `false`。
pub fn send_ctrl_c() -> bool {
    send(&ctrl_c_events())
}

/// 把本线程输入队列临时附加到目标线程（`AttachThreadInput` 安全封装）。
pub fn attach_thread_input(attach_id: u32, attach_to_id: u32, do_attach: bool) -> bool {
    w::AttachThreadInput(attach_id, attach_to_id, do_attach).is_ok()
}

/// 从裸窗口句柄找回同指针的 winsafe `HWND`。
///
/// winsafe 0.0.29 没有从裸指针安全构造 `HWND` 的入口（`from_ptr` 是 `unsafe`），
/// 而调用方（窗口过程、`windows` crate 建出的窗口）只持有 `windows::HWND`。
/// 这里通过系统枚举（仅返回合法 `HWND`）按指针相等反查，全程安全。
fn winsafe_hwnd(hwnd: HWND) -> Option<w::HWND> {
    if hwnd.0.is_null() {
        return None;
    }
    let mut found: Option<w::HWND> = None;
    let _ = w::EnumWindows(|top: w::HWND| {
        if top.ptr() == hwnd.0 {
            found = Some(top);
            false
        } else {
            true
        }
    });
    if found.is_some() {
        return found;
    }
    let _ = w::EnumWindows(|top: w::HWND| {
        let mut child_hit: Option<w::HWND> = None;
        top.EnumChildWindows(|child: w::HWND| {
            if child.ptr() == hwnd.0 {
                child_hit = Some(child);
                false
            } else {
                true
            }
        });
        if let Some(child) = child_hit {
            found = Some(child);
            false
        } else {
            true
        }
    });
    found
}

/// 把键盘焦点设到 `hwnd`（`SetFocus` 安全封装）；返回前一个焦点窗口。
///
/// 找不到目标窗口时返回 `None`（不崩溃、不静默改错窗口）。
pub fn set_focus(hwnd: HWND) -> Option<HWND> {
    let target = winsafe_hwnd(hwnd)?;
    target.SetFocus().map(|prev| HWND(prev.ptr()))
}

/// 鼠标捕获的 RAII 守卫；`Drop` 时自动 `ReleaseCapture`。
pub type CaptureGuard = w::guard::ReleaseCaptureGuard;

/// 把鼠标捕获设到 `hwnd`（`SetCapture` 安全封装）。
///
/// 返回的 [`CaptureGuard`] 存活期间保持捕获；丢弃即释放捕获。
pub fn set_capture(hwnd: HWND) -> Option<CaptureGuard> {
    let target = winsafe_hwnd(hwnd)?;
    Some(target.SetCapture())
}

#[cfg(test)]
mod tests {
    use winsafe::{self as w, co};

    use super::{vk_const, KeyStroke};

    #[test]
    fn ctrl_c_events_order_and_flags() {
        let events = super::ctrl_c_events();
        let expected = [
            (co::VK::CONTROL, false),
            (co::VK::CHAR_C, false),
            (co::VK::CHAR_C, true),
            (co::VK::CONTROL, true),
        ];
        for (event, (vk, up)) in events.iter().zip(expected) {
            let w::HwKbMouse::Kb(kb) = event else {
                panic!("expected keyboard event");
            };
            assert_eq!(kb.wVk, vk);
            assert_eq!(kb.dwFlags.has(co::KEYEVENTF::KEYUP), up);
        }
    }

    #[test]
    fn dynamic_vk_mapping_covers_common_keys_and_rejects_unknown() {
        assert_eq!(vk_const(0x41), Some(co::VK::CHAR_A));
        assert_eq!(vk_const(0xA2), Some(co::VK::LCONTROL));
        assert_eq!(vk_const(0x14), Some(co::VK::CAPITAL));
        assert_eq!(vk_const(0xFFFF), None);
    }

    #[test]
    fn unknown_vk_is_rejected_before_sending() {
        let events = [KeyStroke::Key {
            vk: 0xFFFF,
            up: false,
        }];
        let err = super::send_key_events(&events).unwrap_err();
        assert!(err.contains("未知虚拟键"), "实际错误: {err}");
    }
}
