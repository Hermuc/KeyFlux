//! Windows 执行器：把 [`Executor`] 的调用落到 Win32。
//!
//! # 三条安全设计
//!
//! 1. **默认禁止输入注入**。`kf_engine::winexec` 只在调用方显式打开
//!    `allow_input` 时才调 `SendInput`；否则返回错误。理由：注入错键不会崩，
//!    只会把错误的字符打进用户正在编辑的文档。
//! 2. **回环防护**。Rust 的 `SendInput` 与 AHK 不同 —— 它**不会**临时卸载任何
//!    钩子，所以我们自己装的 `WH_KEYBOARD_LL` 会收到自己发出的键。若不拦，
//!    一次注入会触发一次判定 → 再一次注入 → 无限循环。
//!    `INJECTING` 计数器在注入期间置位，钩子回调据此跳过。
//! 3. **dry-run**。`dry_run = true` 时只打印将要发送的 INPUT，不真正注入。

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use kf_core::executor::{ExecError, Executor};
use kf_core::mouse::MouseAction;
use kf_core::sendseq::{parse_keys_to_send, InputOp, SendStep};
use kf_core::winaction::WindowActionId;
use kf_core::WinMatch;

// ───────────────────────── 回环防护 ─────────────────────────

static INJECTING: AtomicUsize = AtomicUsize::new(0);

/// 当前是否正在注入按键。钩子回调必须据此跳过。
pub fn is_injecting() -> bool {
    INJECTING.load(Ordering::SeqCst) > 0
}

struct InjectGuard;

impl InjectGuard {
    fn enter() -> Self {
        INJECTING.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

impl Drop for InjectGuard {
    fn drop(&mut self) {
        INJECTING.fetch_sub(1, Ordering::SeqCst);
    }
}

// ───────────────────────── 工具 ─────────────────────────

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

// ───────────────────────── 执行器 ─────────────────────────

/// Windows 执行器。
pub struct WinExecutor {
    /// 是否允许真实输入注入（默认 false）
    pub allow_input: bool,
    /// 只打印不执行
    pub dry_run: bool,
}

impl WinExecutor {
    /// 新建。两个开关都默认关闭 —— 想真正执行必须显式打开。
    pub fn new() -> Self {
        Self {
            allow_input: false,
            dry_run: true,
        }
    }

    /// 从环境变量读取配置。
    ///
    /// - `KF_ALLOW_INPUT=1` → 允许注入
    /// - `KF_EXEC_DRY=0`   → 关闭 dry-run（真正执行）
    pub fn from_env() -> Self {
        let allow = std::env::var("KF_ALLOW_INPUT")
            .map(|v| v == "1")
            .unwrap_or(false);
        let dry = std::env::var("KF_EXEC_DRY")
            .map(|v| v != "0")
            .unwrap_or(true);
        Self {
            allow_input: allow,
            dry_run: dry,
        }
    }

    /// 把 [`InputOp`] 序列展开成 `INPUT` 数组。
    fn build_inputs(ops: &[InputOp]) -> Vec<windows::Win32::UI::Input::KeyboardAndMouse::INPUT> {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
            VIRTUAL_KEY,
        };

        let mut out = Vec::new();
        for op in ops {
            match op {
                InputOp::KeyDown(vk) => out.push(INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VIRTUAL_KEY(*vk),
                            wScan: 0,
                            dwFlags: Default::default(),
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                }),
                InputOp::KeyUp(vk) => out.push(INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VIRTUAL_KEY(*vk),
                            wScan: 0,
                            dwFlags: KEYEVENTF_KEYUP,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                }),
                InputOp::Text(s) => {
                    // Unicode 注入：每个 UTF-16 码元一对 down/up
                    for u in s.encode_utf16() {
                        for flags in [Default::default(), KEYEVENTF_KEYUP] {
                            out.push(INPUT {
                                r#type: INPUT_KEYBOARD,
                                Anonymous: INPUT_0 {
                                    ki: KEYBDINPUT {
                                        wVk: VIRTUAL_KEY(0),
                                        wScan: u,
                                        dwFlags: KEYEVENTF_UNICODE | flags,
                                        time: 0,
                                        dwExtraInfo: 0,
                                    },
                                },
                            });
                        }
                    }
                }
            }
        }
        out
    }

    /// 居中并调整大小。对齐 AHK `CenterAndResizeWindow`：
    /// 先还原最大化状态，再用**工作区**（不含任务栏）计算居中。
    fn center_window(
        &self,
        hwnd: windows::Win32::Foundation::HWND,
        w: i32,
        h: i32,
    ) -> Result<(), ExecError> {
        use windows::Win32::Foundation::RECT;
        use windows::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            IsZoomed, SetWindowPos, ShowWindow, SWP_NOACTIVATE, SWP_NOZORDER, SW_RESTORE,
        };

        // SAFETY: 所有句柄来自系统调用；RECT/MONITORINFO 均为可写局部变量。
        unsafe {
            if IsZoomed(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(mon, &mut mi).as_bool() {
                return Err(ExecError::Platform("GetMonitorInfoW failed".into()));
            }
            let wa: RECT = mi.rcWork;
            let avail_w = wa.right - wa.left;
            let avail_h = wa.bottom - wa.top;
            let win_w = w.min(avail_w);
            let win_h = h.min(avail_h);
            let x = wa.left + (avail_w - win_w) / 2;
            let y = wa.top + (avail_h - win_h) / 2;
            SetWindowPos(
                hwnd,
                None,
                x,
                y,
                win_w,
                win_h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
            .map_err(|e| ExecError::Platform(format!("SetWindowPos: {e}")))?;
        }
        Ok(())
    }

    /// 切换置顶。
    fn toggle_topmost(&self, hwnd: windows::Win32::Foundation::HWND) -> Result<(), ExecError> {
        use windows::Win32::UI::WindowsAndMessaging::{
            GetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE, HWND_NOTOPMOST, HWND_TOPMOST,
            SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, WS_EX_TOPMOST,
        };

        // SAFETY: 句柄有效；GetWindowLongPtrW 只读扩展样式。
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            let is_top = (ex & WS_EX_TOPMOST.0) != 0;
            let target = if is_top { HWND_NOTOPMOST } else { HWND_TOPMOST };
            SetWindowPos(
                hwnd,
                Some(target),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            )
            .map_err(|e| ExecError::Platform(format!("SetWindowPos(topmost): {e}")))?;
        }
        Ok(())
    }

    /// 真正注入一批 INPUT。
    fn inject(&mut self, ops: &[InputOp]) -> Result<(), ExecError> {
        use windows::Win32::UI::Input::KeyboardAndMouse::SendInput;

        let inputs = Self::build_inputs(ops);
        if inputs.is_empty() {
            return Ok(());
        }

        if self.dry_run {
            println!("    [dry-run] 将注入 {} 个 INPUT: {:?}", inputs.len(), ops);
            return Ok(());
        }

        // SendInput 单次调用有上限（经验值 64 足够安全），分块发送
        const CHUNK: usize = 64;
        let _guard = InjectGuard::enter();
        for chunk in inputs.chunks(CHUNK) {
            // SAFETY: chunk 是有效切片；cbSize 为 INPUT 的实际大小。
            let sent = unsafe {
                SendInput(
                    chunk,
                    std::mem::size_of::<windows::Win32::UI::Input::KeyboardAndMouse::INPUT>()
                        as i32,
                )
            };
            if sent as usize != chunk.len() {
                return Err(ExecError::Platform(format!(
                    "SendInput 只发送了 {sent}/{} 项（可能被 UIPI 阻止）",
                    chunk.len()
                )));
            }
        }
        Ok(())
    }
}

impl Default for WinExecutor {
    fn default() -> Self {
        Self::new()
    }
}

impl Executor for WinExecutor {
    fn send_keys(&mut self, keys: &str) -> Result<(), ExecError> {
        if !self.allow_input {
            return Err(ExecError::Platform(
                "input injection disabled (set KF_ALLOW_INPUT=1 to enable)".into(),
            ));
        }
        let steps = parse_keys_to_send(keys).map_err(|e| ExecError::Platform(e.to_string()))?;
        for step in steps {
            match step {
                SendStep::Sleep(ms) => {
                    if !self.dry_run {
                        std::thread::sleep(Duration::from_millis(ms));
                    } else {
                        println!("    [dry-run] sleep {ms}ms");
                    }
                }
                SendStep::Send(ops) => self.inject(&ops)?,
            }
        }
        Ok(())
    }

    fn activate_window(&mut self, m: &WinMatch) -> Result<bool, ExecError> {
        if self.dry_run {
            println!("    [dry-run] activate_window {m:?}");
            return Ok(false);
        }
        Err(ExecError::NotImplemented("activate_window"))
    }

    fn run(&mut self, target: &str, args: Option<&str>) -> Result<(), ExecError> {
        use windows::core::PCWSTR;
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        if self.dry_run {
            println!("    [dry-run] run target={target:?} args={args:?}");
            return Ok(());
        }

        let verb = to_wide("open");
        let t = to_wide(target);
        let a = args.map(to_wide);
        let a_ptr = a
            .as_ref()
            .map(|v| PCWSTR(v.as_ptr()))
            .unwrap_or(PCWSTR::null());

        // SAFETY: 两个字符串均以 NUL 结尾且在本调用期间存活；ShellExecuteW 不保留入参。
        let r = unsafe {
            ShellExecuteW(
                None,
                PCWSTR(verb.as_ptr()),
                PCWSTR(t.as_ptr()),
                a_ptr,
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        // HINSTANCE 截断为 isize：<= 32 为 SE_ERR_* 失败码
        if (r.0 as isize) <= 32 {
            return Err(ExecError::Platform(format!(
                "ShellExecuteW 失败: SE_ERR {}",
                r.0 as isize
            )));
        }
        Ok(())
    }

    fn window_action(&mut self, action: WindowActionId) -> Result<(), ExecError> {
        use windows::Win32::UI::WindowsAndMessaging::{
            GetForegroundWindow, ShowWindow, SW_MAXIMIZE, SW_MINIMIZE,
        };

        if self.dry_run {
            println!("    [dry-run] window_action {action:?}");
            return Ok(());
        }
        if !action.is_implemented() {
            return Err(ExecError::NotImplemented("window_action (not ported yet)"));
        }

        // SAFETY: GetForegroundWindow 无入参；返回空句柄时下面显式报错。
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.0.is_null() {
            return Err(ExecError::WindowNotFound("<foreground>".into()));
        }

        match action {
            WindowActionId::Minimize => {
                unsafe {
                    let _ = ShowWindow(hwnd, SW_MINIMIZE);
                }
                Ok(())
            }
            WindowActionId::Maximize => {
                unsafe {
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                }
                Ok(())
            }
            WindowActionId::Center1200x800 => self.center_window(hwnd, 1200, 800),
            WindowActionId::Center1370x930 => self.center_window(hwnd, 1370, 930),
            WindowActionId::ToggleTopMost => {
                // 🔴 只切置顶，**不动**最大化/还原状态。
                // 早期版本这里误调了 ShowWindow(SW_RESTORE)，会把用户最大化的
                // 窗口打回原尺寸 —— AHK 的 ToggleWindowTopMost 不做这件事。
                self.toggle_topmost(hwnd)
            }
            _ => Err(ExecError::NotImplemented("window_action (not ported yet)")),
        }
    }

    fn mouse_action(&mut self, action: MouseAction) -> Result<(), ExecError> {
        if self.dry_run {
            println!("    [dry-run] mouse_action {action:?}");
            return Ok(());
        }
        Err(ExecError::NotImplemented("mouse_action"))
    }

    fn system_action(&mut self, _value_id: i64) -> Result<(), ExecError> {
        Err(ExecError::NotImplemented("system_action"))
    }

    fn keyflux(&mut self, _value_id: i64) -> Result<(), ExecError> {
        Err(ExecError::NotImplemented("keyflux"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_locked_down() {
        let e = WinExecutor::new();
        assert!(!e.allow_input, "默认必须禁止注入");
        assert!(e.dry_run, "默认必须 dry-run");
    }

    #[test]
    fn send_keys_refused_without_permission() {
        let mut e = WinExecutor::new();
        let r = e.send_keys("{tab}");
        assert!(matches!(r, Err(ExecError::Platform(_))));
    }

    #[test]
    fn inject_guard_is_balanced_and_nestable() {
        assert!(!is_injecting());
        {
            let _g1 = InjectGuard::enter();
            assert!(is_injecting());
            {
                let _g2 = InjectGuard::enter();
                assert!(is_injecting());
            }
            assert!(is_injecting(), "内层释放后外层仍应置位");
        }
        assert!(!is_injecting(), "全部释放后必须归零");
    }

    #[test]
    fn build_inputs_expands_text_to_unicode_pairs() {
        let ops = vec![InputOp::Text("ab".into())];
        let inputs = WinExecutor::build_inputs(&ops);
        assert_eq!(inputs.len(), 4, "2 个字符 × (down+up)");
    }

    #[test]
    fn build_inputs_handles_cjk() {
        let ops = vec![InputOp::Text("你好".into())];
        let inputs = WinExecutor::build_inputs(&ops);
        assert_eq!(inputs.len(), 4, "2 个 BMP 字符 × 2");
    }

    #[test]
    fn build_inputs_key_pair() {
        let ops = vec![InputOp::KeyDown(0x09), InputOp::KeyUp(0x09)];
        assert_eq!(WinExecutor::build_inputs(&ops).len(), 2);
    }

    #[test]
    fn dry_run_does_not_inject() {
        let mut e = WinExecutor {
            allow_input: true,
            dry_run: true,
        };
        assert!(e.send_keys("{tab}").is_ok());
        assert!(!is_injecting(), "dry-run 不应置位注入标志");
    }

    #[test]
    fn run_dry_run_is_noop() {
        let mut e = WinExecutor::new();
        assert!(e.run("notepad.exe", None).is_ok());
    }
}
