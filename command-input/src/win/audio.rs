//! winmm 音效后端（`SoundBackend` 实现）。
//!
//! # 对齐 AHK 版：异步播放，打字音效允许互相打断
//!
//! 原版（AHK 用的那个闭源 exe）在 `WM_CHAR` 处理里直接调 `PlaySound`，**不带任何标志** ——
//! 也就是默认的 `SND_ASYNC`：新的一次调用会立刻停掉正在播的那个。
//!
//! 这里曾经走了很远的弯路（四轮改动），根因是**误判了 AHK 的行为**：
//!
//! | 版本 | 做法 | 结果 |
//! |---|---|---|
//! | `06dd755` | 每次开独立 `HWAVEOUT` 并发 | 本机 API 报成功但不出声 |
//! | `768c814` | 队列 + `SND_SYNC` 阻塞播完 | 每声 **131ms**（22ms 音频 + 109ms 启动开销）⇒ 长按时严重积压 |
//!
//! 队列方案的理由写的是「AHK 的 `EnterCapslockAbbr` 阻塞，两次 `PlaySound` 不会重叠」。
//! **这个前提是错的**：AHK 引擎根本不碰音效，它只 `PostMessage(WM_CHAR)` 给命令框
//! （`CommandDisplay.ahk:103-108` 的 `EchoChar`），音效由命令框在自己的 `WM_CHAR`
//! 处理里同步播放 —— 长按打字时**每 33ms 一次，必然重叠**。
//!
//! 原版能听清是因为：`keydown.wav` 只有 **22ms**，比按键间隔（33ms）还短。
//! 异步播放 + 打断旧声，每键正好一声，停止打字就安静。
//!
//! # 两类音效的区别
//!
//! - **打字音效**（`KeyDown` / `SpaceKey`）：`SND_ASYNC`，允许互相打断。
//!   这是原版的质感 —— 长按时声音跟着节奏走，不会滞后。
//! - **窗口音效**（`Show` / `Cancel`）：`SND_NOSTOP`，正在播就不重播。
//!   用户一次操作只想听一声；快速连按 CapsLock 时不加它会被反复掐断。
//!
//! # 为什么不用 `SND_SYNC`
//!
//! 本机实测：22ms 的 `keydown.wav` 用 `SND_SYNC` 要 **131ms** 才返回
//! （Windows 音频栈每次调用有约 110ms 的启动开销）。长按每秒约 30 个字符，
//! 同步播放根本跟不上，队列必然积压 —— 这就是用户听到的「停止输入后音效还持续一段时间」。
//!
//! # 优雅降级（R24）
//!
//! 文件缺失 / 设备不可用 ⇒ **静默返回**，不崩溃、不弹窗、不阻断输入。
//! 音效是锦上添花，不该成为命令框能不能用的前置条件。

use std::path::Path;

use windows::Win32::Media::Audio::{
    PlaySoundW, SND_ASYNC, SND_FILENAME, SND_NODEFAULT, SND_NOSTOP,
};

use crate::sound::{SoundBackend, SoundKey};
use crate::win::resources;

/// 音效诊断日志（**仅失败时写**，正常路径零开销）。
///
/// # 为什么需要
///
/// 音效这个 bug 反复复发过四轮，每一轮都在改后端，但**没有任何可观测性**：
/// `PlaySoundW` 失败被 `let _ =` 吞掉，文件缺失静默，`play()` 没被调用也看不出来。
/// 结果是每次只能猜。
///
/// 四次失败面都不同，靠日志能一次分清：
///
/// | 日志内容 | 含义 |
/// |---|---|
/// | `missing: <path>` | 音效文件不在 exe 目录的 `sound\` 下（部署漏了） |
/// | `PlaySoundW failed` | 文件在但播不出来（设备独占/格式问题） |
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

/// winmm 后端：构造期解析四条路径。
pub struct WinmmSound {
    /// [show, cancel, spaceKey, keydown] 完整路径（NUL 结尾 UTF-16）。
    ///
    /// 存成 `&'static` 是因为要长期持有 —— 用 `Box::leak` 换永久生命周期，
    /// 代价是每次 `new` 泄漏约 300 字节（进程生命周期内至多几次）。
    files: [&'static [u16]; 4],
}

impl WinmmSound {
    pub fn new(exe_dir: &Path) -> Self {
        let leak = |name: &str| -> &'static [u16] {
            let wide: Vec<u16> = resources::sound_file(exe_dir, name)
                .as_os_str()
                .encode_wide_utf16()
                .chain(std::iter::once(0))
                .collect();
            Box::leak(wide.into_boxed_slice())
        };
        let files = [
            leak("show.wav"),
            leak("cancel.wav"),
            leak("spaceKey.wav"),
            leak("keydown.wav"),
        ];

        // 启动自检：4 个文件缺哪个就记哪个（只在缺失时写日志）。
        //
        // 这一条专治「部署漏文件」：`bin\sound\*.wav` 曾经不在 `make sync-out`
        // 的 robocopy 白名单里（只带 *.ahk/*.exe/*.ps1/*.txt/*.dll），
        // 新部署或重建部署树时整个 sound 目录不会过去 ⇒ 四个音效全哑。
        for name in ["show.wav", "cancel.wav", "spaceKey.wav", "keydown.wav"] {
            let p = resources::sound_file(exe_dir, name);
            if !p.is_file() {
                log_fail(&format!("missing: {}", p.display()));
            }
        }

        Self { files }
    }
}

/// 异步播放一条音效（立即返回）。失败静默（R24），但留痕。
fn play_async(path: &[u16], flags: u32) {
    // SAFETY: path 以 NUL 结尾且为 `&'static`（播放期间必然有效）；
    // SND_ASYNC 不等播完，但 winmm 会持有该缓冲区引用直到播完或被打断 ——
    // 因为路径是 `&'static`，跨调用存活没有问题。
    let ok = unsafe {
        PlaySoundW(
            windows::core::PCWSTR::from_raw(path.as_ptr()),
            None,
            windows::Win32::Media::Audio::SND_FLAGS(flags),
        )
    };
    if !ok.as_bool() {
        let s = String::from_utf16_lossy(path);
        let s = s.trim_end_matches('\0');
        log_fail(&format!("PlaySoundW failed: {s}"));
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
        let path = self.files[idx];

        let base = SND_FILENAME.0 | SND_NODEFAULT.0 | SND_ASYNC.0;
        let flags = if takes_exclusive_channel(key) {
            base | SND_NOSTOP.0
        } else {
            base
        };
        play_async(path, flags);
    }
}

/// `OsStr` → UTF-16 的便捷扩展（避免在模块顶部多一个 import）。
trait EncodeWideUtf16 {
    fn encode_wide_utf16(&self) -> Box<dyn Iterator<Item = u16> + '_>;
}

impl EncodeWideUtf16 for std::ffi::OsStr {
    fn encode_wide_utf16(&self) -> Box<dyn Iterator<Item = u16> + '_> {
        use std::os::windows::ffi::OsStrExt;
        Box::new(self.encode_wide())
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
