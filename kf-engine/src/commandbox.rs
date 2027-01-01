//! 命令框驱动：引擎侧安全 IPC（命名管道）。
//!
//! 引擎与命令框之间的协议只有命令框的命名管道：安全控制管道
//! `\\.\pipe\KeyFlux-CommandInput-Control-v1`（协议见 `command-input/src/win/control.rs`，
//! 请求 `[len u32 LE][op u8][payload]` / 应答 `[len u32 LE][status u8][payload]`）。
//! 2027-01-01 起 AHK 时代的窗口消息族（0x401..0x40C、`WM_COPYDATA`、`WM_GETTEXT`）
//! 已在命令框侧删除；本模块的 `OP_*` 常量即管道 op 码，不再存在窗口消息号。
//!
//! 公共函数签名保持不变（`main.rs` / `esearchcmd.rs` 无需修改）：
//! - `find_command_box()` 用 winsafe 安全 `FindWindow`（供调用方传句柄 / 判断存活）；
//! - `command_box_rect()` / `read_box_text*` / `is_ime_composing()` 从管道查询；
//! - `bring_to_foreground` / `foreground_hwnd` 用 winsafe 安全焦点 API。
//!
//! 权限说明：管道连接受同样的完整性级别（UIPI 之外的文件/管道 ACL）约束；不同
//! 权限运行会连接失败并返回「命令框未运行」提示（旧实现区分 ERROR_ACCESS_DENIED
//! 的「被拒绝」文案，现统一为连接失败）。

use std::time::{Duration, Instant};

use kf_win::api::{PipeClient, PipeError};
use kf_win::winsafe::{self as w};
use windows::Win32::Foundation::HWND;

/// 命令框窗口类名（`command-input/src/config.rs` 附近烧录，UTF-16）。
pub const WINDOW_CLASS: &str = "MyKeymap_Command_Input";

// ---- 控制管道协议（`command-input/src/win/control.rs` 镜像：同源 op 码）----

const CONTROL_PIPE_NAME: &str = r"\\.\pipe\KeyFlux-CommandInput-Control-v1";
/// 显示 + 清空 + show 音效。
pub const OP_SHOW: u8 = 0x01;
/// 淡出隐藏，不清空。
pub const OP_HIDE: u8 = 0x02;
/// cancel 音效 + 立即隐藏，不清空。
pub const OP_CANCEL: u8 = 0x03;
/// 搜索激活：SetForegroundWindow + SetFocus。
pub const OP_ACTIVATE: u8 = 0x04;
/// 查询 IME 组合态，1 = 组合中。
pub const OP_SEARCH_STATE: u8 = 0x06;
/// 追加一个 UTF-16 码元。
pub const OP_CHAR: u8 = 0x07;
/// 结果列表整表替换（KFR3 载荷）。
pub const OP_RESULTS: u8 = 0x08;
/// 高亮某一行（0 基；`-1` = 无高亮）。
pub const OP_SELECT: u8 = 0x09;
/// 收起结果列表。
pub const OP_CLEAR_RESULTS: u8 = 0x0A;
/// 显示搜索徽标（payload 必须带字形 ID，不能是 0）。
pub const OP_BADGE_SHOW: u8 = 0x0B;
/// 隐藏搜索徽标。
pub const OP_BADGE_HIDE: u8 = 0x0C;
/// 读回命令框文本。
pub const OP_READ_TEXT: u8 = 0x0D;
/// 查询命令框窗口矩形。
pub const OP_RECT: u8 = 0x0E;
/// 存活探测。
pub const OP_PING: u8 = 0x10;
/// 放大镜徽标的字形 ID（命令框 `badge::GLYPH_MAGNIFIER`）。
pub const GLYPH_MAGNIFIER: u32 = 1;

const CONTROL_TIMEOUT: Duration = Duration::from_millis(500);
const TIMEOUT_ERROR: &str = "命令框响应超时";
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;

struct Response {
    data: Vec<u8>,
}

// `post(op, a, b)` 的历史名保留：`a`/`b` 按 op 解释（见各调用点），已经一律是管道 op 码。
fn encode_request(op: u8, payload: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(5 + payload.len());
    let len = u32::try_from(1 + payload.len()).unwrap_or(u32::MAX);
    frame.extend_from_slice(&len.to_le_bytes());
    frame.push(op);
    frame.extend_from_slice(payload);
    frame
}

fn connect_error(e: PipeError) -> String {
    match e {
        PipeError::NotRunning => "命令框未运行".to_string(),
        PipeError::Busy => "命令框忙（管道忙）".to_string(),
        PipeError::Timeout => TIMEOUT_ERROR.to_string(),
        PipeError::Disconnected => "命令框连接断开".to_string(),
        PipeError::OutOfMemory => "管道运行时初始化失败（内存不足）".to_string(),
        PipeError::Bind => "管道绑定失败".to_string(),
    }
}

/// 发送一次控制请求并读取应答（单请求单连接，服务端处理一帧即关闭）。
fn control_request(op: u8, payload: &[u8], timeout: Duration) -> Result<Response, String> {
    let client = PipeClient::connect(CONTROL_PIPE_NAME).map_err(connect_error)?;
    let deadline = Instant::now() + timeout;
    let request = encode_request(op, payload);
    client
        .write_all(&request, deadline)
        .map_err(|e| format!("控制管道写入失败: {}", connect_error(e)))?;
    let mut len_buf = [0u8; 4];
    client
        .read_exact(&mut len_buf, deadline)
        .map_err(|e| match e {
            PipeError::Timeout => TIMEOUT_ERROR.to_string(),
            other => format!("控制管道读取失败: {}", connect_error(other)),
        })?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > MAX_RESPONSE_BYTES {
        return Err(format!("控制管道应答长度非法: {len}"));
    }
    let mut buf = vec![0u8; len];
    client.read_exact(&mut buf, deadline).map_err(|e| match e {
        PipeError::Timeout => TIMEOUT_ERROR.to_string(),
        other => format!("控制管道读取失败: {}", connect_error(other)),
    })?;
    let status = buf[0];
    match status {
        0 => Ok(Response {
            data: buf[1..].to_vec(),
        }),
        2 => Err(TIMEOUT_ERROR.to_string()),
        other => Err(format!("命令框返回错误（status={other}）")),
    }
}

fn winsafe_from_windows(hwnd: HWND) -> Option<w::HWND> {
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
    found
}

fn windows_from_winsafe(hwnd: &w::HWND) -> HWND {
    HWND(hwnd.ptr())
}

/// 找到命令框窗口（winsafe 安全 `FindWindow`）。
///
/// 返回 `None` 表示命令框没在运行 —— 调用方应降级，而不是卡住等待。
pub fn find_command_box() -> Option<HWND> {
    let class = w::AtomStr::from_str(WINDOW_CLASS);
    let found = w::HWND::FindWindow(Some(class), None).ok().flatten()?;
    Some(windows_from_winsafe(&found))
}

/// 取命令框窗口的屏幕矩形（物理像素，左闭右开；经控制管道查询）。
pub fn command_box_rect() -> Option<kf_core::windowgeom::WindowRect> {
    let resp = control_request(OP_RECT, &[], CONTROL_TIMEOUT).ok()?;
    if resp.data.len() < 16 {
        return None;
    }
    let d = &resp.data;
    let left = i32::from_le_bytes([d[0], d[1], d[2], d[3]]);
    let top = i32::from_le_bytes([d[4], d[5], d[6], d[7]]);
    let right = i32::from_le_bytes([d[8], d[9], d[10], d[11]]);
    let bottom = i32::from_le_bytes([d[12], d[13], d[14], d[15]]);
    Some(kf_core::windowgeom::WindowRect::new(
        left, top, right, bottom,
    ))
}

/// 向命令框投递一条管道命令（不等待 UI 处理；服务端入队即应答）。
/// `op` 取 `OP_*` 常量或 `kf_core::echo::WM_CHAR`（回显转 `OP_CHAR`）。
pub fn post(op: u32, a: usize, _b: isize) -> Result<(), String> {
    match op {
        x if x == OP_SHOW as u32 => control_request(OP_SHOW, &[], CONTROL_TIMEOUT).map(|_| ()),
        x if x == OP_HIDE as u32 => control_request(OP_HIDE, &[], CONTROL_TIMEOUT).map(|_| ()),
        x if x == OP_CANCEL as u32 => control_request(OP_CANCEL, &[], CONTROL_TIMEOUT).map(|_| ()),
        x if x == OP_ACTIVATE as u32 => {
            control_request(OP_ACTIVATE, &[], CONTROL_TIMEOUT).map(|_| ())
        }
        x if x == OP_SEARCH_STATE as u32 => {
            control_request(OP_SEARCH_STATE, &[], CONTROL_TIMEOUT).map(|_| ())
        }
        // `kf_core::echo::WM_CHAR` (0x0102) 与 `OP_CHAR` (0x07) 不同值：按 WM_CHAR 匹配转成 OP_CHAR。
        0x0102 => {
            let unit = a as u16;
            control_request(OP_CHAR, &unit.to_le_bytes(), CONTROL_TIMEOUT).map(|_| ())
        }
        x if x == OP_CHAR as u32 => {
            let unit = a as u16;
            control_request(OP_CHAR, &unit.to_le_bytes(), CONTROL_TIMEOUT).map(|_| ())
        }
        x if x == OP_SELECT as u32 => {
            let index = a as i32;
            control_request(OP_SELECT, &index.to_le_bytes(), CONTROL_TIMEOUT).map(|_| ())
        }
        x if x == OP_CLEAR_RESULTS as u32 => {
            control_request(OP_CLEAR_RESULTS, &[], CONTROL_TIMEOUT).map(|_| ())
        }
        x if x == OP_BADGE_SHOW as u32 => {
            let glyph = a as u32;
            control_request(OP_BADGE_SHOW, &glyph.to_le_bytes(), CONTROL_TIMEOUT).map(|_| ())
        }
        x if x == OP_BADGE_HIDE as u32 => {
            control_request(OP_BADGE_HIDE, &[], CONTROL_TIMEOUT).map(|_| ())
        }
        x if x == OP_RESULTS as u32 => Err("post_results 必须走专用载荷接口".to_string()),
        other => Err(format!("不支持的管道命令 op={other:#04X}")),
    }
}

/// 把 `kf_core::echo` 产出的投递意图发到命令框。
pub fn echo(e: kf_core::echo::Echo) -> Result<(), String> {
    post(e.message(), e.wparam() as usize, 0)
}

/// 显示命令框 (`OP_SHOW`)。
pub fn show() -> Result<(), String> {
    post(OP_SHOW as u32, 0, 0)
}

/// 隐藏命令框 (`OP_HIDE`，不清空）。
pub fn hide() -> Result<(), String> {
    post(OP_HIDE as u32, 0, 0)
}

/// 取消并隐藏命令框 (`OP_CANCEL`，播 cancel 音效）。
pub fn cancel() -> Result<(), String> {
    post(OP_CANCEL as u32, 0, 0)
}

/// 搜索模式激活 (`OP_ACTIVATE`)：让命令框接受 IME 输入。
pub fn activate_search() -> Result<(), String> {
    post(OP_ACTIVATE as u32, 0, 0)
}

/// 查询 IME 是否正在组合 (`OP_SEARCH_STATE`)。
pub fn is_ime_composing() -> Result<bool, String> {
    let resp = control_request(OP_SEARCH_STATE, &[], CONTROL_TIMEOUT)?;
    Ok(resp.data.first().copied().unwrap_or(0) != 0)
}

/// 投递结果列表载荷（KFR3 载荷，走控制管道 `OP_RESULTS`）。
///
/// 推送超时上限（毫秒）：主循环是全机键盘钩子的宿主，服务端应尽快应答。
const POST_RESULTS_TIMEOUT_MS: u32 = 10;

pub fn post_results(payload: &[u8]) -> Result<(), String> {
    let magic = kf_core::resultpayload::PAYLOAD_MAGIC;
    let mut body = Vec::with_capacity(4 + payload.len());
    body.extend_from_slice(&magic.to_le_bytes());
    body.extend_from_slice(payload);
    let timeout = Duration::from_millis(u64::from(POST_RESULTS_TIMEOUT_MS));
    control_request(OP_RESULTS, &body, timeout)
        .map(|_| ())
        .map_err(|e| {
            if e == TIMEOUT_ERROR {
                "命令框忙（推送超时）".to_string()
            } else {
                e
            }
        })
}

/// 当前前台窗口句柄（仅用于会话开始时记录后台窗口，供「切回后台窗口」用）。
pub fn foreground_hwnd() -> Option<isize> {
    w::HWND::GetForegroundWindow().map(|h| h.ptr() as isize)
}

/// 命令框可执行文件名（部署名）。
const COMMAND_INPUT_EXE: &str = "KeyFlux-CommandInput.exe";

/// `ensure_running` 的结果：调用方必须区分「窗口已可用」与「正在启动」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnsureOutcome {
    /// 窗口已在运行：调用方可以直接 `show()`。
    AlreadyRunning,
    /// 本次刚发起启动，窗口异步建立中（约 0.3-1 秒）：本轮不要 `show()`。
    Started,
    /// 距上次发起启动不足冷却窗口：本次未重复拉起，让调用方稍后再试。
    CoolingDown,
}

/// 命令框启动冷却窗口。
const SPAWN_COOLDOWN_WINDOW: Duration = Duration::from_secs(8);

struct SpawnCooldown {
    last_spawn: std::sync::Mutex<Option<std::time::Instant>>,
}

struct SpawnReservation<'a> {
    cooldown: &'a SpawnCooldown,
    committed: bool,
}

impl SpawnReservation<'_> {
    fn commit(mut self) {
        self.committed = true;
    }
}

impl Drop for SpawnReservation<'_> {
    fn drop(&mut self) {
        if !self.committed {
            self.cooldown.clear();
        }
    }
}

impl SpawnCooldown {
    const fn new() -> Self {
        Self {
            last_spawn: std::sync::Mutex::new(None),
        }
    }

    fn try_acquire(&self) -> Option<SpawnReservation<'_>> {
        self.try_acquire_at(std::time::Instant::now(), SPAWN_COOLDOWN_WINDOW)
    }

    fn try_acquire_at(
        &self,
        now: std::time::Instant,
        window: Duration,
    ) -> Option<SpawnReservation<'_>> {
        let mut g = self
            .last_spawn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(last) = *g {
            if now.saturating_duration_since(last) < window {
                return None;
            }
        }
        *g = Some(now);
        Some(SpawnReservation {
            cooldown: self,
            committed: false,
        })
    }

    fn clear(&self) {
        let mut g = self
            .last_spawn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *g = None;
    }
}

static SPAWN_COOLDOWN: SpawnCooldown = SpawnCooldown::new();

fn resolve_command_input_exe(exe_path: Option<&str>) -> Result<std::path::PathBuf, String> {
    match exe_path {
        Some(p) => Ok(std::path::PathBuf::from(p)),
        None => {
            let exe_dir = std::env::current_exe()
                .map_err(|e| format!("取不到引擎路径: {e}"))?
                .parent()
                .ok_or_else(|| "引擎路径没有父目录".to_string())?
                .to_path_buf();
            Ok(exe_dir.join(COMMAND_INPUT_EXE))
        }
    }
}

/// 确保命令框进程在运行。
pub fn ensure_running() -> Result<EnsureOutcome, String> {
    ensure_running_from(None)
}

/// 同 [`ensure_running`]，但可指定命令框 exe 路径。
pub fn ensure_running_from(exe_path: Option<&str>) -> Result<EnsureOutcome, String> {
    if find_command_box().is_some() {
        return Ok(EnsureOutcome::AlreadyRunning);
    }
    let cmd_input = resolve_command_input_exe(exe_path)?;
    if !cmd_input.exists() {
        return Err(format!("命令框不存在: {}", cmd_input.display()));
    }
    let Some(reservation) = SPAWN_COOLDOWN.try_acquire() else {
        return Ok(EnsureOutcome::CoolingDown);
    };
    crate::winexec::shell_execute(&cmd_input.to_string_lossy(), None)
        .map_err(|e| format!("启动命令框失败: {e}"))?;
    reservation.commit();
    Ok(EnsureOutcome::Started)
}

/// 读命令框当前文本（带超时的控制管道查询）。
///
/// `None` = 超时或失败，调用方应跳过本轮（下轮重试）；`Some("")` = 当前文本为空。
pub fn read_box_text_timeout(_box_hwnd: HWND, timeout_ms: u32) -> Option<String> {
    let timeout = Duration::from_millis(u64::from(timeout_ms));
    let resp = control_request(OP_READ_TEXT, &[], timeout).ok()?;
    let text = String::from_utf8(resp.data).ok()?;
    if text.encode_utf16().count() > 8192 {
        return None; // 超长文本按旧契约返回 None（跳过本轮，不误判为空）
    }
    Some(text)
}

/// 读命令框当前文本（同步控制管道查询；失败返回空串）。
pub fn read_box_text(_box_hwnd: HWND) -> String {
    let Ok(resp) = control_request(OP_READ_TEXT, &[], CONTROL_TIMEOUT) else {
        return String::new();
    };
    let Ok(text) = String::from_utf8(resp.data) else {
        return String::new();
    };
    if text.encode_utf16().count() > 8192 {
        return String::new();
    }
    text
}

/// 把命令框带到前台，并确认焦点真的在它身上（winsafe 安全焦点 API）。
///
/// 调用方必须处在**收到输入事件的上下文**（引擎的低级键盘钩子回调）—— 前台锁
/// 豁免「持有最近输入事件的进程」。直接 `SetForegroundWindow` 失败时按 AHK
/// `SetForegroundWindowEx` 的做法回退：把本线程挂到当前前台线程、把前台线程挂到
/// 目标线程，再重试 `SetForegroundWindow` + `SetFocus`，最后全部脱钩。
/// 全程不阻塞等待任何其它进程（低级钩子回调里做同步 IPC 会冻住全机输入）。
pub fn bring_to_foreground(box_hwnd: HWND) -> bool {
    let Some(ws) = winsafe_from_windows(box_hwnd) else {
        return false;
    };
    if is_foreground(&ws) {
        return true;
    }
    let _ = ws.SetForegroundWindow();
    if is_foreground(&ws) {
        return true;
    }
    let cur_tid = w::GetCurrentThreadId();
    let (target_tid, _pid) = ws.GetWindowThreadProcessId();
    let fg_tid = w::HWND::GetForegroundWindow()
        .map(|fg| fg.GetWindowThreadProcessId().0)
        .unwrap_or(0);
    let attach_cur_fg =
        fg_tid != 0 && fg_tid != cur_tid && w::AttachThreadInput(cur_tid, fg_tid, true).is_ok();
    let attach_fg_target = fg_tid != 0
        && target_tid != 0
        && fg_tid != target_tid
        && w::AttachThreadInput(fg_tid, target_tid, true).is_ok();
    let _ = ws.SetForegroundWindow();
    let _ = ws.SetFocus();
    if attach_fg_target {
        let _ = w::AttachThreadInput(fg_tid, target_tid, false);
    }
    if attach_cur_fg {
        let _ = w::AttachThreadInput(cur_tid, fg_tid, false);
    }
    is_foreground(&ws)
}

fn is_foreground(ws: &w::HWND) -> bool {
    w::HWND::GetForegroundWindow().is_some_and(|fg| fg.ptr() == ws.ptr())
}

/// 探测命令框控制服务是否可用（保留给调试/自检）。
#[allow(dead_code)]
fn ping() -> bool {
    control_request(OP_PING, &[], CONTROL_TIMEOUT).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_op_constants_match_command_input_crate() {
        assert_eq!(OP_SHOW, 0x01);
        assert_eq!(OP_HIDE, 0x02);
        assert_eq!(OP_CANCEL, 0x03);
        assert_eq!(OP_ACTIVATE, 0x04);
        assert_eq!(OP_SEARCH_STATE, 0x06);
        assert_eq!(OP_RESULTS, 0x08);
        assert_eq!(OP_SELECT, 0x09);
        assert_eq!(OP_CLEAR_RESULTS, 0x0A);
        assert_eq!(OP_BADGE_SHOW, 0x0B);
        assert_eq!(OP_BADGE_HIDE, 0x0C);
    }

    #[test]
    fn window_class_is_exact() {
        assert_eq!(WINDOW_CLASS, "MyKeymap_Command_Input");
    }

    #[test]
    fn request_frame_layout() {
        let f = encode_request(OP_CHAR, &[0x41, 0x00]);
        assert_eq!(&f[0..4], &3u32.to_le_bytes());
        assert_eq!(f[4], OP_CHAR);
        assert_eq!(&f[5..], &[0x41, 0x00]);
    }

    #[test]
    fn spawn_cooldown_allows_then_cools_down_until_window_ends() {
        let cd = SpawnCooldown::new();
        let t0 = Instant::now();
        let win = Duration::from_secs(8);
        let first = cd.try_acquire_at(t0, win).expect("首次应允许启动");
        first.commit();
        assert!(cd
            .try_acquire_at(t0 + Duration::from_secs(1), win)
            .is_none());
        assert!(cd.try_acquire_at(t0 + win, win).is_some());
    }

    #[test]
    fn spawn_cooldown_releases_uncommitted_reservation() {
        let cd = SpawnCooldown::new();
        let t0 = Instant::now();
        let win = Duration::from_secs(8);
        {
            let r = cd.try_acquire_at(t0, win).expect("首次应允许启动");
            drop(r);
        }
        assert!(cd
            .try_acquire_at(t0 + Duration::from_millis(1), win)
            .is_some());
    }
}
