//! 全局低级键盘 / 鼠标钩子（winsafe 安全封装）。
//!
//! 仅覆盖 `WH_KEYBOARD_LL` / `WH_MOUSE_LL`；WinEvent 钩子 winsafe 尚无安全封装，
//! 由上层后续改为轮询方案。

use std::ffi::c_void;

use winsafe::{self as w, co};

/// 低级键盘钩子的必要字段拷贝。
#[derive(Debug, Clone, Copy)]
pub struct HookKey {
    pub vk_code: u32,
    pub time: u32,
    pub flags: u32,
}

/// 低级鼠标钩子的必要字段拷贝。
#[derive(Debug, Clone, Copy)]
pub struct HookMouse {
    pub x: i32,
    pub y: i32,
    pub mouse_data: u32,
    pub flags: u32,
}

/// 安全读取 `lparam` 指向的原始字节（用 `ReadProcessMemory` 读自身进程，避免裸指针解引用）。
fn read_hook_bytes(lparam: isize, len: usize) -> Option<Vec<u8>> {
    if lparam == 0 {
        return None;
    }
    let mut buf = vec![0u8; len];
    let n = w::HPROCESS::GetCurrentProcess()
        .ReadProcessMemory(lparam as *mut c_void, &mut buf)
        .ok()?;
    if n < len {
        return None;
    }
    Some(buf)
}

/// 读取 `WH_KEYBOARD_LL` 回调的 `lparam`（`KBDLLHOOKSTRUCT`）。
pub fn hook_key(lparam: isize) -> Option<HookKey> {
    let buf = read_hook_bytes(lparam, 20)?;
    let u32_at = |off: usize| -> Option<u32> {
        Some(u32::from_ne_bytes(buf.get(off..off + 4)?.try_into().ok()?))
    };
    Some(HookKey {
        vk_code: u32_at(0)?,
        flags: u32_at(8)?,
        time: u32_at(12)?,
    })
}

/// 读取 `WH_MOUSE_LL` 回调的 `lparam`（`MSLLHOOKSTRUCT`）。
pub fn hook_mouse(lparam: isize) -> Option<HookMouse> {
    let buf = read_hook_bytes(lparam, 20)?;
    let i32_at = |off: usize| -> Option<i32> {
        Some(i32::from_ne_bytes(buf.get(off..off + 4)?.try_into().ok()?))
    };
    let u32_at = |off: usize| -> Option<u32> {
        Some(u32::from_ne_bytes(buf.get(off..off + 4)?.try_into().ok()?))
    };
    Some(HookMouse {
        x: i32_at(0)?,
        y: i32_at(4)?,
        mouse_data: u32_at(8)?,
        flags: u32_at(12)?,
    })
}

/// 低级钩子回调类型（与 `winsafe::HOOKPROC` 一致）。
pub type HookProc = w::HOOKPROC;

/// 已安装的全局钩子，Drop 时自动卸载。
pub struct Hook(w::HHOOK);

impl Hook {
    fn install(id: co::WH, proc: HookProc) -> Result<Self, String> {
        w::HHOOK::SetWindowsHookEx(id, proc, None, None)
            .map(Self)
            .map_err(|e| format!("SetWindowsHookEx failed: {e}"))
    }

    /// 安装全局低级键盘钩子（当前线程）。
    pub fn set_keyboard(proc: HookProc) -> Result<Self, String> {
        Self::install(co::WH::KEYBOARD_LL, proc)
    }

    /// 安装全局低级鼠标钩子（当前线程）。
    pub fn set_mouse(proc: HookProc) -> Result<Self, String> {
        Self::install(co::WH::MOUSE_LL, proc)
    }

    /// 显式卸载；未调用时由 Drop 兜底。
    pub fn unhook(&mut self) {
        let _ = self.0.UnhookWindowsHookEx();
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        let _ = self.0.UnhookWindowsHookEx();
    }
}

/// 传递给钩子链中的下一个钩子。
pub fn call_next(code: i32, wparam: usize, lparam: isize) -> isize {
    w::CallNextHookEx(code, wparam, lparam)
}
