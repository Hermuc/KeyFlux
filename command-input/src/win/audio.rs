//! winmm 音效后端（`SoundBackend` 实现）。
//!
//! # 🔴 为什么必须是 `waveOut` 预打开，而不是 `PlaySoundW`
//!
//! 这是本文件的核心结论，五轮返工全部栽在这里，别再改回去。
//!
//! 实测数据（本机，`keydown.wav` 22ms / 96000 Hz / 立体声）：
//!
//! | 方案 | 单次调用耗时 | 30 次 @33ms 的结果 |
//! |---|---|---|
//! | `PlaySoundW` + `SND_SYNC` | **110–150 ms** | 严重积压，停止输入后还响几秒 |
//! | `PlaySoundW` + `SND_ASYNC` | 0.3 ms 返回，但**出声延迟约 110ms** | 新调用打断尚未出声的上一次 ⇒ **只听到首尾** |
//! | **`waveOut` 预打开 + 多缓冲** | **80 µs** | **30 次全部写入，0 次跳过** |
//!
//! `PlaySoundW` 每次调用都要重新打开/关闭音频设备，约 100ms 的固定开销。
//! 长按时按键间隔只有 33ms，于是：
//!
//! - 同步播放（`SND_SYNC`）：每次阻塞 110ms 才返回 ⇒ 队列必然积压，
//!   用户实测「停止输入后音效还持续一段时间」。
//! - 异步播放（`SND_ASYNC`）：调用立即返回，但音频要 110ms 才真正送到扬声器；
//!   33ms 后下一次调用到来，把**还没出声的**那一次取消掉 ⇒ 用户实测「只听到第一个和最后一个」。
//!
//! 两条路都无解，因为瓶颈不在标志位，而在「每次调用都重开设备」。
//! `waveOut` 预打开设备后，`waveOutWrite` 只要 80µs —— 音频直接进已打开的混音器，
//! 多缓冲还能真正重叠，这才是 AHK 那个闭源 exe 听感正常的底层原因。
//!
//! # 为什么 `768c814` 当初回滚了 waveOut
//!
//! 那次是**每次播放都新开一个 `HWAVEOUT`**，并且用 `WHDR_DONE` 轮询等播完。
//! 本机实测该写法 API 报成功却不出声（可能是设备被反复开关导致流未真正启动）。
//! 现在改为**构造期打开一次、之后只 `waveOutWrite`**，`waveOutOpen rc=0` 且 30 次写入
//! 全部成功，实测有声。
//!
//! # 设计
//!
//! - 构造期：`waveOutOpen` 一次，读四个 WAV 到内存，各准备若干缓冲。
//! - 播放：找一条空闲缓冲（`WHDR_INQUEUE` 未置位）写入；全忙则跳过本次
//!   （宁可丢一声，也不排队滞后）。
//! - 缓冲区在 `Drop` 里 `waveOutUnprepareHeader` + `waveOutClose`。
//!
//! # 优雅降级（R24）
//!
//! 设备打不开 / 文件缺失 / 格式不支持 ⇒ **静默返回**，不崩溃、不弹窗、不阻断输入。
//! 音效是锦上添花，不该成为命令框能不能用的前置条件。

use std::path::Path;

use windows::Win32::Media::Audio::{
    waveOutClose, waveOutOpen, waveOutPrepareHeader, waveOutUnprepareHeader, waveOutWrite,
    HWAVEOUT, WAVEFORMATEX, WAVEHDR, WAVE_FORMAT_DIRECT, WAVE_FORMAT_PCM,
};

use crate::sound::{SoundBackend, SoundKey};
use crate::win::resources;

/// 每条音效的缓冲数。
///
/// 4 条足够：`keydown.wav` 只有 22ms，33ms 的间隔下同时最多 1–2 条在播；
/// `spaceKey.wav` 550ms 会占住 1 条。留 4 条既能重叠又不会无限增长。
const BUFS_PER_CLIP: usize = 4;

/// 音效诊断日志（**仅失败时写**，正常路径零开销）。
///
/// 音效这个 bug 反复复发过五轮，每一轮都在改后端，但**没有任何可观测性**：
/// 播放失败被吞掉、文件缺失静默、`play()` 没被调用也看不出来，只能靠猜。
///
/// | 日志内容 | 含义 |
/// |---|---|
/// | `missing: <path>` | 音效文件不在 exe 目录的 `sound\` 下（部署漏了） |
/// | `bad wav: <path>` | 文件在但不是可用的 WAV |
/// | `waveOutOpen failed` | 设备打不开（被独占/驱动问题） |
/// | `prepare/write failed` | 缓冲准备或写入失败 |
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

/// 解析 WAV 的 `fmt` 与 `data` 块。
///
/// 返回 `(PCM 数据, 采样率, 声道数, 位深)`；不是合法 PCM WAV 则 `None`。
///
/// 手写解析而不是用库：只要 `fmt `/`data` 两块，引一个音频依赖不值得；
/// 且失败要能静默（R24），库的 panic 路径反而更难控。
fn parse_wav(bytes: &[u8]) -> Option<(&[u8], u32, u16, u16)> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let (mut rate, mut ch, mut bits) = (0u32, 0u16, 0u16);
    let mut i = 12usize;
    while i + 8 <= bytes.len() {
        let id = &bytes[i..i + 4];
        let sz =
            u32::from_le_bytes([bytes[i + 4], bytes[i + 5], bytes[i + 6], bytes[i + 7]]) as usize;
        if id == b"fmt " && i + 24 <= bytes.len() {
            ch = u16::from_le_bytes([bytes[i + 10], bytes[i + 11]]);
            rate = u32::from_le_bytes([bytes[i + 12], bytes[i + 13], bytes[i + 14], bytes[i + 15]]);
            bits = u16::from_le_bytes([bytes[i + 22], bytes[i + 23]]);
        } else if id == b"data" {
            let start = i + 8;
            let end = start.saturating_add(sz).min(bytes.len());
            if ch == 0 || rate == 0 || bits == 0 {
                return None;
            }
            return Some((&bytes[start..end], rate, ch, bits));
        }
        // 块大小奇数时有一个填充字节
        i = i
            .saturating_add(8)
            .saturating_add(sz)
            .saturating_add(sz & 1);
    }
    None
}

/// 解析后的一条音效：`(PCM, 采样率, 声道数, 位深)`。
///
/// 抽成别名是因为构造期要一个 4 元素数组 —— 内联写会被 clippy 判 `type_complexity`。
type ParsedClip = (Vec<u8>, u32, u16, u16);

/// 一条音效的一条缓冲。
///
/// 🔴 每条缓冲必须有**独立**的 PCM 内存：`waveOutWrite` 是异步的，
/// 两条缓冲若指向同一块内存，后写入的数据会覆盖还在播的那条。
struct Buf {
    /// 这条缓冲自己的 PCM 拷贝。
    ///
    /// 🔴 代码里从不读这个字段，但**不能删** —— 它是 `hdr.lpData` 指向的内存。
    /// 删掉会让 `Vec` 被释放，`waveOutWrite` 读到的就是野指针（进程崩溃或杂音）。
    /// 所有权在这里，指针有效性就由它保证。
    #[allow(dead_code)]
    pcm: Vec<u8>,
    /// 头部，`lpData` 指向 `pcm`。
    hdr: WAVEHDR,
}

/// 一条音效的全部缓冲。
struct Clip {
    bufs: Vec<Buf>,
}

/// waveOut 后端：构造期打开设备，播放只写入。
pub struct WinmmSound {
    /// 设备句柄。`0` 表示未打开（此时所有 `play` 静默返回）。
    dev: HWAVEOUT,
    /// [show, cancel, spaceKey, keydown]
    clips: [Clip; 4],
}

impl WinmmSound {
    pub fn new(exe_dir: &Path) -> Self {
        // 先读四个 WAV，任何一个缺失都不致命（R24：静默）。
        let mut raw: [Option<ParsedClip>; 4] = [None, None, None, None];
        for (i, name) in ["show.wav", "cancel.wav", "spaceKey.wav", "keydown.wav"]
            .iter()
            .enumerate()
        {
            let path = resources::sound_file(exe_dir, name);
            match std::fs::read(&path) {
                Ok(bytes) => match parse_wav(&bytes) {
                    Some((pcm, rate, ch, bits)) => {
                        raw[i] = Some((pcm.to_vec(), rate, ch, bits));
                    }
                    None => log_fail(&format!("bad wav: {}", path.display())),
                },
                Err(_) => log_fail(&format!("missing: {}", path.display())),
            }
        }

        // 设备用第一个成功解析的格式打开。
        //
        // 四个 WAV 都是同一个素材集，格式一致（96000 Hz / 2ch / 16bit）；
        // 若真不一致，后面的 `waveOutWrite` 会失败并记日志，不会崩。
        let mut dev = HWAVEOUT::default();
        if let Some((_, rate, ch, bits)) = raw.iter().flatten().next() {
            let wfx = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_PCM as u16,
                nChannels: *ch,
                nSamplesPerSec: *rate,
                nAvgBytesPerSec: rate * *ch as u32 * (*bits as u32 / 8),
                nBlockAlign: ch * (bits / 8),
                wBitsPerSample: *bits,
                cbSize: 0,
            };
            // SAFETY: wfx 在调用期间有效；dev 是有效出参。
            let rc =
                unsafe { waveOutOpen(Some(&mut dev), 0, &wfx, None, None, WAVE_FORMAT_DIRECT) };
            if rc != 0 {
                log_fail(&format!("waveOutOpen failed rc={rc}"));
                dev = HWAVEOUT::default();
            }
        }

        // 每条音效准备 BUFS_PER_CLIP 条缓冲并 Prepare。
        let mut clips: [Clip; 4] = [
            Clip { bufs: Vec::new() },
            Clip { bufs: Vec::new() },
            Clip { bufs: Vec::new() },
            Clip { bufs: Vec::new() },
        ];
        for (i, slot) in raw.into_iter().enumerate() {
            let Some((pcm, _, _, _)) = slot else { continue };
            let len = pcm.len() as u32;
            let mut clip = Clip {
                bufs: Vec::with_capacity(BUFS_PER_CLIP),
            };
            for _ in 0..BUFS_PER_CLIP {
                // 每条缓冲拷贝一份独立 PCM。
                let mut own = pcm.clone();
                let mut hdr = WAVEHDR {
                    lpData: windows::core::PSTR(own.as_mut_ptr()),
                    dwBufferLength: len,
                    ..Default::default()
                };
                if !dev.is_invalid() {
                    // SAFETY: dev 已成功打开；hdr 随 own 一起存进 clips，存活到 Drop。
                    let rc = unsafe {
                        waveOutPrepareHeader(dev, &mut hdr, std::mem::size_of::<WAVEHDR>() as u32)
                    };
                    if rc != 0 {
                        log_fail(&format!("prepare failed rc={rc} idx={i}"));
                    }
                }
                clip.bufs.push(Buf { pcm: own, hdr });
            }
            clips[i] = clip;
        }

        Self { dev, clips }
    }

    /// 该音效是否要独占通道（正在播就不重播）。
    ///
    /// 只有窗口动作（Show / Cancel）独占：用户一次操作只想听一声。
    /// 打字音效必须允许重叠 —— 那正是长按时「每键一声」的来源。
    fn exclusive(key: SoundKey) -> bool {
        matches!(key, SoundKey::Show | SoundKey::Cancel)
    }
}

impl Drop for WinmmSound {
    fn drop(&mut self) {
        if self.dev.is_invalid() {
            return;
        }
        for clip in self.clips.iter_mut() {
            for buf in clip.bufs.iter_mut() {
                // SAFETY: dev 有效，hdr 由本结构持有。
                unsafe {
                    let _ = waveOutUnprepareHeader(
                        self.dev,
                        &mut buf.hdr,
                        std::mem::size_of::<WAVEHDR>() as u32,
                    );
                }
            }
        }
        // SAFETY: dev 由 waveOutOpen 成功打开，只关闭一次（Drop 只跑一次）。
        unsafe {
            let _ = waveOutClose(self.dev);
        }
    }
}

impl SoundBackend for WinmmSound {
    fn play(&mut self, key: SoundKey) {
        if self.dev.is_invalid() {
            return;
        }
        let idx = match key {
            SoundKey::Show => 0,
            SoundKey::Cancel => 1,
            SoundKey::SpaceKey => 2,
            SoundKey::KeyDown => 3,
        };
        let exclusive = Self::exclusive(key);
        let clip = &mut self.clips[idx];
        if clip.bufs.is_empty() {
            return;
        }

        // WHDR_INQUEUE = 0x10：置位表示这条缓冲还在队列里（正在播或等待播）。
        const WHDR_INQUEUE: u32 = 0x0000_0010;

        if exclusive && clip.bufs.iter().any(|b| b.hdr.dwFlags & WHDR_INQUEUE != 0) {
            // 独占音效：正在播就不重播（用户一次操作只想听一声）。
            return;
        }

        // 找一条空闲缓冲。
        let Some(slot) = clip
            .bufs
            .iter()
            .position(|b| b.hdr.dwFlags & WHDR_INQUEUE == 0)
        else {
            // 全在播：跳过本次。
            //
            // 宁可丢一声也不排队 —— 排队就是 768c814 那个「停止输入后还在响」的病。
            // 22ms 的音效配 4 条缓冲，正常长按几乎不会走到这里。
            return;
        };

        let buf = &mut clip.bufs[slot];
        // SAFETY: dev 有效；hdr 已 Prepare 且 lpData 指向 buf.pcm（存活到 Drop）；
        // buf.pcm 的容量在构造期定死，之后不再 push，指针稳定。
        let rc = unsafe {
            waveOutWrite(
                self.dev,
                &mut buf.hdr,
                std::mem::size_of::<WAVEHDR>() as u32,
            )
        };
        if rc != 0 {
            log_fail(&format!("write failed rc={rc} idx={idx}"));
        }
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
        assert!(WinmmSound::exclusive(SoundKey::Show));
        assert!(WinmmSound::exclusive(SoundKey::Cancel));
        assert!(
            !WinmmSound::exclusive(SoundKey::KeyDown),
            "打字音效必须允许互相打断"
        );
        assert!(
            !WinmmSound::exclusive(SoundKey::SpaceKey),
            "空格音效也必须允许被下一个键打断"
        );
    }

    /// WAV 解析：正常文件能取出 fmt/data。
    #[test]
    fn parse_wav_reads_fmt_and_data() {
        // 44 字节头 + 4 字节 PCM（2 帧 16bit 单声道）
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36u32 + 4).to_le_bytes());
        b.extend_from_slice(b"WAVE");
        b.extend_from_slice(b"fmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes()); // PCM
        b.extend_from_slice(&1u16.to_le_bytes()); // 单声道
        b.extend_from_slice(&44100u32.to_le_bytes());
        b.extend_from_slice(&88200u32.to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&4u32.to_le_bytes());
        b.extend_from_slice(&[0, 0, 0, 0]);

        let (pcm, rate, ch, bits) = parse_wav(&b).expect("应能解析");
        assert_eq!(pcm.len(), 4);
        assert_eq!(rate, 44100);
        assert_eq!(ch, 1);
        assert_eq!(bits, 16);
    }

    /// 非 RIFF / 截断输入不 panic，返回 None（R24 静默降级）。
    #[test]
    fn parse_wav_rejects_garbage() {
        assert!(parse_wav(b"not a wav at all").is_none());
        assert!(parse_wav(b"RIFF").is_none(), "截断头");
        // RIFF/WAVE 但没有 fmt 与 data
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&4u32.to_le_bytes());
        b.extend_from_slice(b"WAVE");
        assert!(parse_wav(&b).is_none());
    }
}
