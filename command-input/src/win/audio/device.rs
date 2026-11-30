//! `waveOut` 设备封装：打开一次、多缓冲轮转、写入即播。
//!
//! # 为什么是「预打开」而不是 `PlaySoundW`
//!
//! 这是音效 bug 修了六轮才收敛的核心结论，**不要再改回去**。
//!
//! 实测（本机，`keydown.wav` 音频本身 22ms）：
//!
//! | 方案 | 单次调用耗时 | 30 次 @33ms 结果 |
//! |---|---|---|
//! | `PlaySoundW` + `SND_SYNC` | **110–150 ms** | 积压，停止输入后还响 |
//! | `PlaySoundW` + `SND_ASYNC` | 0.3ms 返回，但**出声延迟约 110ms** | 新调用取消尚未出声的上一次 ⇒ 只听到首尾 |
//! | **本模块（预打开 + 轮转）** | **80 µs** | **30 次全部写入，0 次跳过** |
//!
//! `PlaySoundW` 每次调用都重新打开/关闭音频设备，约 100ms 的固定开销。
//! 长按时按键间隔只有 33ms，于是同步会积压、异步会互相取消 —— 两条路都无解。
//! 瓶颈不在标志位，在设备生命周期。
//!
//! # 本模块的职责边界
//!
//! 只管**设备**：打开、准备缓冲、写入、关闭。
//! 「哪个音效独占、哪个可重叠」是策略问题，在 `policy` 模块。
//! 这样换后端（WASAPI）不影响策略，改策略不影响设备。

use std::path::Path;

use windows::Win32::Media::Audio::{
    waveOutClose, waveOutOpen, waveOutPrepareHeader, waveOutUnprepareHeader, waveOutWrite,
    HWAVEOUT, WAVEFORMATEX, WAVEHDR, WAVE_FORMAT_DIRECT, WAVE_FORMAT_PCM,
};

use super::log_fail;

/// 每条音效的缓冲数。
///
/// 4 条足够：`keydown.wav` 只有 22ms，33ms 间隔下同时最多 1–2 条在播；
/// `spaceKey.wav` 550ms 会占住 1 条。留 4 条既能重叠又不会无限增长。
pub(super) const BUFS_PER_CLIP: usize = 4;

/// 解析后的一条音效：`(PCM, 采样率, 声道数, 位深)`。
pub(super) type ParsedClip = (Vec<u8>, u32, u16, u16);

/// 一条音效的一条缓冲。
///
/// 🔴 每条缓冲必须有**独立**的 PCM 内存：`waveOutWrite` 是异步的，
/// 两条缓冲若指向同一块内存，后写入的数据会覆盖还在播的那条。
struct Buf {
    /// 这条缓冲自己的 PCM 拷贝。
    ///
    /// 🔴 代码里从不读这个字段，但**不能删** —— 它是 `hdr.lpData` 指向的内存。
    /// 删掉会让 `Vec` 被释放，`waveOutWrite` 读到的就是野指针。
    #[allow(dead_code)]
    pcm: Vec<u8>,
    hdr: WAVEHDR,
}

/// 一条音效的全部缓冲。
struct Clip {
    bufs: Vec<Buf>,
}

/// `waveOut` 设备。构造即打开，`Drop` 即关闭。
pub struct WaveOutDevice {
    /// 设备句柄。`is_invalid()` 表示未打开（此时所有写入静默返回）。
    dev: HWAVEOUT,
    /// `[show, cancel, spaceKey, keydown]`
    clips: [Clip; 4],
}

impl WaveOutDevice {
    /// 打开设备并准备全部缓冲。
    ///
    /// 四个 WAV 从 `exe_dir/sound/` 读取；任何一个缺失都不致命 ——
    /// 缺的那条静默，其余照常。音效是锦上添花，不该成为命令框能不能用的前置条件。
    pub fn open(exe_dir: &Path) -> Self {
        let mut raw: [Option<ParsedClip>; 4] = [None, None, None, None];
        for (i, name) in ["show.wav", "cancel.wav", "spaceKey.wav", "keydown.wav"]
            .iter()
            .enumerate()
        {
            let path = super::sound_file(exe_dir, name);
            match std::fs::read(&path) {
                Ok(bytes) => match super::parse_wav(&bytes) {
                    Some((pcm, rate, ch, bits)) => raw[i] = Some((pcm.to_vec(), rate, ch, bits)),
                    None => log_fail(&format!("bad wav: {}", path.display())),
                },
                Err(_) => log_fail(&format!("missing: {}", path.display())),
            }
        }

        // 设备用第一个成功解析的格式打开。
        //
        // 四个 WAV 同属一个素材集，格式一致（96000 Hz / 2ch / 16bit）；
        // 若真不一致，后面的写入会失败并记日志，不会崩。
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

    /// 设备是否可用。
    pub fn is_open(&self) -> bool {
        !self.dev.is_invalid()
    }

    /// 该槽位是否有缓冲正在播（含排队中）。
    ///
    /// `WHDR_INQUEUE = 0x10`：置位表示这条缓冲还在队列里。
    ///
    /// # ⚠️ 这个标志比音频本身**活得久**，别用它判断「播完了没」
    ///
    /// 2026-11-30 实测（本机，`show.wav`，68ms 音频）：
    ///
    /// ```text
    /// prepare 后        flags=0x2  DONE=false INQUEUE=false
    /// write 立即        flags=0x12 DONE=false INQUEUE=true
    /// t= 82ms           flags=0x12 DONE=false INQUEUE=true   ← 音频早已播完
    /// t= 92ms           flags=0x3  DONE=true  INQUEUE=false  ← 系统才清
    /// ```
    ///
    /// 也就是说：**68ms 的音频，`INQUEUE` 要到 92ms 才清**，多出 24ms 的滞后。
    /// 拿它做「能不能播下一声」的判据时，必须知道这 24ms 存在。
    ///
    /// 🔴 判断「播完」应该看 `WHDR_DONE (0x01)`，不是看 `INQUEUE` 的反面。
    ///    两者在 `t=92ms` 同时翻转，但 `DONE` 的语义是明确的「已完成」，
    ///    而 `INQUEUE` 只是「在队列里」—— 别把否定当肯定用。
    pub fn is_playing(&self, slot: usize) -> bool {
        const WHDR_INQUEUE: u32 = 0x0000_0010;
        self.clips[slot]
            .bufs
            .iter()
            .any(|b| b.hdr.dwFlags & WHDR_INQUEUE != 0)
    }

    /// 找一条空闲缓冲的下标。
    ///
    /// 判据是 `WHDR_INQUEUE` 未置位 —— 即这条缓冲不在队列里。
    /// 注意 `INQUEUE` 的清零比音频结束晚约 24ms（见 [`Self::is_playing`] 的实测表）。
    ///
    /// 返回 `None` 表示四条缓冲全忙，调用方应当**丢弃**这次播放而不是排队。
    fn free_buffer(&self, slot: usize) -> Option<usize> {
        const WHDR_INQUEUE: u32 = 0x0000_0010;
        self.clips[slot]
            .bufs
            .iter()
            .position(|b| b.hdr.dwFlags & WHDR_INQUEUE == 0)
    }

    /// 往指定槽位写一次。全忙或设备未开时静默返回 `false`。
    ///
    /// # 为什么全忙时丢弃而不是排队
    ///
    /// 排队就是 `768c814` 那个「停止输入后还在响」的病。
    /// 22ms 的音效配 4 条缓冲，正常长按几乎不会走到这里。
    pub fn play(&mut self, slot: usize) -> bool {
        if !self.is_open() {
            return false;
        }
        let Some(idx) = self.free_buffer(slot) else {
            return false;
        };
        let buf = &mut self.clips[slot].bufs[idx];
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
            log_fail(&format!("write failed rc={rc} slot={slot}"));
            return false;
        }
        true
    }
}

impl Drop for WaveOutDevice {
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
