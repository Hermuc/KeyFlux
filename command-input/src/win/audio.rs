//! winmm 音效后端（`SoundBackend` 实现）。
//!
//! # 对齐 AHK 版：异步 + 内存缓冲，打字音效允许互相打断
//!
//! 原版（AHK 用的那个闭源 exe）在 `WM_CHAR` 处理里直接调 `PlaySound`，**不带任何标志** ——
//! 也就是默认的 `SND_ASYNC`：新的一次调用会立刻停掉正在播的那个。
//!
//! # 🔴 为什么必须用 `SND_MEMORY` 而不是 `SND_FILENAME`
//!
//! 这是本轮最关键的一条，实测数据（本机，`keydown.wav` 8576 B / 22ms）：
//!
//! | 模式 | 单次 `PlaySoundW` 调用耗时 |
//! |---|---|
//! | `SND_FILENAME` | **206–488 µs**（每次都要读文件、解析 RIFF） |
//! | `SND_MEMORY` | **15–25 µs** |
//!
//! 长按时按键间隔 33ms，两者看起来都够快 —— 但 `SND_ASYNC` 的「打断」发生在
//! **启动阶段**：`SND_FILENAME` 的 200–500µs 里包含读盘与解码，下一次调用到来时
//! 上一次可能还没真正出声就被取消。听感就是「只听到第一声和最后一声」
//! （2026-11-30 用户实测原话）。
//!
//! 改成 `SND_MEMORY` 后音频数据常驻内存，调用即刻进入播放，打断只发生在
//! 真正出声之后 —— 每键一声，与 AHK 版一致。
//!
//! # 走过的弯路（别再回去）
//!
//! | 版本 | 做法 | 结果 |
//! |---|---|---|
//! | `06dd755` | 每次开独立 `HWAVEOUT` 并发 | 本机 API 报成功但不出声 |
//! | `768c814` | 队列 + `SND_SYNC` 阻塞播完 | 每声 131ms（22ms 音频 + 109ms 启动开销）⇒ 长按时严重积压 |
//! | `995e486` | `SND_FILENAME` + `SND_ASYNC` | 每键都有调用，但只听到首尾两声 |
//!
//! `768c814` 的队列理由写的是「AHK 的 `EnterCapslockAbbr` 阻塞，两次 `PlaySound`
//! 不会重叠」。**这个前提是错的**：AHK 引擎根本不碰音效，它只 `PostMessage(WM_CHAR)`
//! 给命令框（`CommandDisplay.ahk:103-108` 的 `EchoChar`），音效由命令框在自己的
//! `WM_CHAR` 处理里同步播放 —— 长按打字时**每 33ms 一次，必然重叠**。
//!
//! # 两类音效的区别
//!
//! - **打字音效**（`KeyDown` / `SpaceKey`）：`SND_ASYNC`，允许互相打断。
//!   这是原版的质感 —— 长按时声音跟着节奏走，不会滞后。
//! - **窗口音效**（`Show` / `Cancel`）：`SND_NOSTOP`，正在播就不重播。
//!   用户一次操作只想听一声；快速连按 CapsLock 时不加它会被反复掐断。
//!
//! # 优雅降级（R24）
//!
//! 文件缺失 / 设备不可用 ⇒ **静默返回**，不崩溃、不弹窗、不阻断输入。
//! 音效是锦上添花，不该成为命令框能不能用的前置条件。

use std::path::Path;

use windows::Win32::Media::Audio::{
    PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT, SND_NOSTOP,
};

use crate::sound::{SoundBackend, SoundKey};
use crate::win::resources;

/// 音效诊断日志（**仅失败时写**，正常路径零开销）。
///
/// # 为什么需要
///
/// 音效这个 bug 反复复发过五轮，每一轮都在改后端，但**没有任何可观测性**：
/// `PlaySoundW` 失败被 `let _ =` 吞掉，文件缺失静默，`play()` 没被调用也看不出来。
/// 结果是每次只能猜。
///
/// | 日志内容 | 含义 |
/// |---|---|
/// | `missing: <path>` | 音效文件不在 exe 目录的 `sound\` 下（部署漏了） |
/// | `bad wav: <path>` | 文件在但不是可用的 WAV（长度/头损坏） |
/// | `PlaySoundW failed` | 数据在但播不出来（设备问题） |
/// | **日志为空** | `play()` 根本没被调用 —— 查协议/触发链路 |
fn log_fail(msg: &str) {
    use std::io::Write;
    let path = std::env::temp_dir().join("kf-commandinput-sound.log");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(f, "{msg}");
    }
}

/// 该音效是否要独占通道（正在播时不打断、也不重播）。
///
/// # 为什么只有窗口动作独占
///
/// `PlaySoundW` 在一个进程里只有一条通道。`SND_NOSTOP` 能防止快速连按时
/// 把开框音效反复掐断，但用在打字音效上会出反效果：`spaceKey.wav` 长达
/// 0.55 秒，独占会让其后半秒内的所有 `keydown.wav` 静默。
///
/// 原版（AHK 用的那个 exe）没有这个标志 —— 打字音效允许互相打断，
/// 那正是长按时「每键一声」的质感来源。
fn takes_exclusive_channel(key: SoundKey) -> bool {
    matches!(key, SoundKey::Show | SoundKey::Cancel)
}

/// 一条常驻内存的音效。
///
/// `bytes` 是**完整的 WAV 文件内容**（含 RIFF 头）—— `SND_MEMORY` 要的就是这个，
/// 不是裸 PCM。缓冲区必须在播放期间保持有效，所以存成 `&'static`。
struct Clip {
    bytes: &'static [u8],
}

/// winmm 后端：构造期把四个 WAV 读进内存。
///
/// # 为什么构造期读
///
/// 播放发生在 `WM_CHAR` 处理里，是按键热路径。每次 `SND_FILENAME` 调用要读盘
/// 200–500µs，长按时会让声音挤在一起、只听到首尾（见模块文档）。
/// 构造期读一次，之后每次播放只要 15–25µs。
pub struct WinmmSound {
    /// [show, cancel, spaceKey, keydown]
    clips: [Clip; 4],
}

impl WinmmSound {
    pub fn new(exe_dir: &Path) -> Self {
        let load = |name: &str| -> Clip {
            let path = resources::sound_file(exe_dir, name);
            match std::fs::read(&path) {
                Ok(bytes) if !bytes.is_empty() => {
                    // 至少要是 RIFF/WAVE 头，否则 PlaySoundW 会静默失败。
                    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
                        Clip {
                            bytes: Box::leak(bytes.into_boxed_slice()),
                        }
                    } else {
                        log_fail(&format!("bad wav: {}", path.display()));
                        Clip { bytes: &[] }
                    }
                }
                _ => {
                    log_fail(&format!("missing: {}", path.display()));
                    Clip { bytes: &[] }
                }
            }
        };
        let clips = [
            load("show.wav"),
            load("cancel.wav"),
            load("spaceKey.wav"),
            load("keydown.wav"),
        ];
        Self { clips }
    }
}

/// 异步播放一段内存中的 WAV（立即返回）。失败静默（R24），但留痕。
fn play_async(bytes: &'static [u8], flags: u32) {
    // 临时诊断：记录每次调用（含毫秒时间戳），用来数长按时到底调了几次。
    {
        use std::io::Write;
        let path = std::env::temp_dir().join("kf-sound-count.log");
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            let ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            let _ = writeln!(f, "{ms} len={} flags={flags:#x}", bytes.len());
        }
    }
    if bytes.is_empty() {
        return; // 构造期已记过 missing/bad，不再重复刷日志
    }
    // SAFETY: bytes 是 `&'static`（播放期间必然有效）；SND_MEMORY 要求缓冲区
    // 在播完前保持有效 —— `&'static` 满足。PlaySoundW 只读，不会修改它。
    let ok = unsafe {
        PlaySoundW(
            windows::core::PCWSTR::from_raw(bytes.as_ptr() as *const u16),
            None,
            windows::Win32::Media::Audio::SND_FLAGS(flags),
        )
    };
    if !ok.as_bool() {
        log_fail("PlaySoundW failed (SND_MEMORY)");
    }
}

impl SoundBackend for WinmmSound {
    fn play(&mut self, key: SoundKey) {
        let idx = match key {
            SoundKey::Show => 0,
            SoundKey::Cancel => 1,
            SoundKey::SpaceKey => 2,
            SoundKey::KeyDown => 3,
        };
        let clip = &self.clips[idx];

        let base = SND_MEMORY.0 | SND_NODEFAULT.0 | SND_ASYNC.0;
        let flags = if takes_exclusive_channel(key) {
            base | SND_NOSTOP.0
        } else {
            base
        };
        play_async(clip.bytes, flags);
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    /// 缺文件时构造不 panic、播放静默返回（R24）。
    #[test]
    fn missing_files_stay_silent() {
        let mut s = WinmmSound::new(Path::new("Z:\\definitely-not-here"));
        s.play(SoundKey::Show);
        s.play(SoundKey::KeyDown);
        // 走到这里就说明没有 panic
    }

    /// 只有窗口动作（Show / Cancel）独占通道。
    ///
    /// 这条守的是「长按打字每键一声」：打字音效若独占，
    /// `spaceKey.wav` 的 550ms 会让后面十几声 `keydown.wav` 全部静默。
    #[test]
    fn only_window_actions_take_the_exclusive_channel() {
        assert!(takes_exclusive_channel(SoundKey::Show));
        assert!(takes_exclusive_channel(SoundKey::Cancel));
        assert!(
            !takes_exclusive_channel(SoundKey::KeyDown),
            "打字音效必须允许互相打断"
        );
        assert!(
            !takes_exclusive_channel(SoundKey::SpaceKey),
            "空格音效也必须允许被下一个键打断"
        );
    }
}
