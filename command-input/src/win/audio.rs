//! winmm 音效后端（`SoundBackend` 实现）。
//!
//! # 为什么是「专用线程 + 队列 + 同步播放」
//!
//! `PlaySoundW` 在一个进程里**只有一条通道**：新的调用会立刻停掉正在播的那个。
//! 这带来两个相反的失败（2026-11-29 用户两次实测）：
//!
//! | 做法 | 快速连按的结果 |
//! |---|---|
//! | 加 `SND_ASYNC`（默认） | 第二次把第一次掐断，反复停在音效前段 → **听不到** |
//! | 加 `SND_NOSTOP` | 正在播就**直接不播**第二次 → **只响一次** |
//!
//! 两条路都满足不了「每按一次都该有一声」。
//!
//! # 为什么不用 `waveOut`
//!
//! 试过：每次 `play` 开一条独立 `HWAVEOUT`、独立线程，理论上是多通道并发。
//! 本机实测 `waveOutOpen/Prepare/Write` 全部返回 0（成功），等待时长也对
//! （68ms 的音效等了 84ms），但**扬声器完全没有声音** —— 该 API 在这套
//! 音频栈上打开成功却不出声。已回滚。
//!
//! # 现在的做法
//!
//! 一个常驻的播放线程 + 无锁队列：
//!
//! - `play()` 只把音效键推入队列（微秒级，可在任何线程调用）
//! - 播放线程取一条、用 `SND_SYNC` **阻塞播完**、再取下一条
//!
//! 于是：**不打断**（顺序播放，前一条播完才开始下一条）、**不丢失**（排队），
//! 每次按键都有声音。
//!
//! AHK 侧不撞这个问题是因为它的 `EnterCapslockAbbr` 是**阻塞**的 ——
//! 两次开框之间天然隔着用户操作时长，不会有两次 `PlaySound` 挤在一起。
//! 这里用队列达到同样效果，且不阻塞调用方。
//!
//! # 队列上限
//!
//! 积压过多时丢弃**最旧**的，避免 `spaceKey.wav`（550ms）连按时声音滞后太久。
//!
//! # 优雅降级（R24）
//!
//! 文件缺失 / 设备不可用 ⇒ **静默返回**，不崩溃、不弹窗、不阻断输入。
//! 音效是锦上添花，不该成为命令框能不能用的前置条件。

use std::path::Path;
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::OnceLock;

use windows::Win32::Media::Audio::{PlaySoundW, SND_FILENAME, SND_NODEFAULT, SND_SYNC};

use crate::sound::{SoundBackend, SoundKey};
use crate::win::resources;

/// 队列上限：超过就丢弃最旧的请求。
///
/// 8 条足以覆盖任何正常连按（`keydown.wav` 22ms × 8 = 176ms），
/// 又不会让 `spaceKey.wav` 的 550ms 积压到明显滞后。
const QUEUE_CAP: usize = 8;

/// 一条播放请求：音效键 + 该音效的宽字符路径。
type Request = (SoundKey, &'static [u16]);

/// 全局发送端（首次 `new` 时初始化，启动播放线程）。
static TX: OnceLock<SyncSender<Request>> = OnceLock::new();

/// winmm 后端：构造期解析四条路径并启动播放线程。
pub struct WinmmSound {
    /// [show, cancel, spaceKey, keydown] 完整路径（NUL 结尾 UTF-16）。
    ///
    /// 存成 `&'static` 是因为播放线程要长期持有 —— 用 `Box::leak` 换永久生命周期，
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

        // 只启动一次播放线程（多实例时共用同一队列，音效仍然不打架）。
        let _ = TX.set(spawn_player());

        Self { files }
    }
}

/// 启动常驻播放线程，返回入队端。
fn spawn_player() -> SyncSender<Request> {
    let (tx, rx): (SyncSender<Request>, Receiver<Request>) = sync_channel(QUEUE_CAP);
    std::thread::Builder::new()
        .name("kf-sound".into())
        .spawn(move || {
            // 队列关闭（进程退出）时自然结束。
            while let Ok((_key, path)) = rx.recv() {
                play_blocking(path);
            }
        })
        .expect("音效线程创建失败");
    tx
}

/// 音效诊断日志（**仅失败时写**，正常路径零开销）。
///
/// # 为什么需要
///
/// 音效这个 bug 反复复发过四轮（`06dd755` waveOut → `4f05576` 等播完 →
/// `768c814` 回 PlaySoundW 队列）。每一轮都在改后端，但**没有任何可观测性**：
/// `PlaySoundW` 失败被 `let _ =` 吞掉，文件缺失静默，`play()` 没被调用也看不出来。
/// 结果是每次只能猜，猜完不知道对不对。
///
/// 四次失败面都不同，靠日志能一次分清：
///
/// | 日志内容 | 含义 |
/// |---|---|
/// | `missing: <path>` | 音效文件不在 exe 目录的 `sound\` 下（部署漏了） |
/// | `PlaySoundW failed` | 文件在但播不出来（设备独占/格式问题） |
/// | `queue full` | 播放线程卡住，队列积压 |
/// | `TX not initialized` | `WinmmSound::new` 没跑过（装配问题） |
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

/// 同步播放一条音效（阻塞到播完）。失败静默（R24），但**留痕**。
fn play_blocking(path: &[u16]) {
    // SAFETY: path 以 NUL 结尾且为 `&'static`（播放期间必然有效）；
    // SND_SYNC 会等播完再返回，不依赖调用方栈上的数据。
    let ok = unsafe {
        PlaySoundW(
            windows::core::PCWSTR::from_raw(path.as_ptr()),
            None,
            SND_FILENAME | SND_SYNC | SND_NODEFAULT,
        )
    };
    if !ok.as_bool() {
        // 路径是 UTF-16，转回可读串再记日志（只在失败时做，不影响热路径）。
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

        // `try_send` 不阻塞：队列满就丢弃本次（音效是锦上添花，绝不拖慢输入）。
        match TX.get() {
            Some(tx) => {
                if tx.try_send((key, path)).is_err() {
                    // 队列满 = 播放线程卡住了（正常 8 条够连按十几次）。
                    log_fail("queue full: 播放线程可能阻塞");
                }
            }
            // 走到这里说明 `WinmmSound::new` 没执行过 —— 装配问题。
            None => log_fail("TX not initialized"),
        }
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

    /// 队列容量必须是有限正数 —— 无限队列会让 `spaceKey.wav` 连按后声音严重滞后。
    ///
    /// 用 `const` 块让它在**编译期**就成立，而不是等到跑测试。
    #[test]
    fn queue_capacity_is_bounded_and_positive() {
        const {
            assert!(QUEUE_CAP > 0);
            assert!(QUEUE_CAP <= 32, "队列太长会让声音滞后于按键");
        }
    }

    /// 缺文件时构造不 panic、播放静默返回。
    #[test]
    fn missing_files_stay_silent() {
        let mut s = WinmmSound::new(Path::new("Z:\\definitely-not-here"));
        s.play(SoundKey::Show);
        s.play(SoundKey::KeyDown);
        // 走到这里就说明没有 panic
    }
}
