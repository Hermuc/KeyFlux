//! R24: winmm 音效后端 (SoundBackend 实现)。
//!
//! # 为什么不用 `PlaySoundW`
//!
//! `PlaySoundW` 在**一个进程里只有一条通道**：新的调用会立刻停掉正在播的那个。
//! 后果（2026-11-29 用户实测，连续单击 CapsLock）：
//!
//! - 不加 `SND_NOSTOP`：第二次调用把第一次掐断，反复停在音效前段 → 听不到；
//! - 加 `SND_NOSTOP`：正在播就**直接不播**第二次 → 只听得见一次。
//!
//! 两条路都满足不了「每按一次都该有一声」。
//!
//! # 现在的做法：`waveOut` + 每声一条独立通道
//!
//! 每次 `play` 在**独立线程**里 `waveOutOpen` → `waveOutWrite` → 播完 `waveOutClose`。
//! 多个 `HWAVEOUT` 各自独立，声音可以真正叠加/并发 —— 快速连按时每一击都能响。
//!
//! 代价：每声一次设备打开/关闭。实测这些音效只有 22–68ms（spaceKey 550ms），
//! 开关开销在微秒级，可接受。
//!
//! # 优雅降级（R24）
//!
//! 文件缺失 / 设备不可用 / 格式不支持 ⇒ **静默返回**，不崩溃、不弹窗、不阻断输入。
//! 音效是锦上添花，不该成为命令框能不能用的前置条件。

use std::path::Path;

use windows::Win32::Media::Audio::{
    waveOutClose, waveOutOpen, waveOutPrepareHeader, waveOutUnprepareHeader, waveOutWrite,
    CALLBACK_NULL, HWAVEOUT, WAVEFORMATEX, WAVEHDR, WAVE_MAPPER, WHDR_DONE,
};

use crate::sound::{SoundBackend, SoundKey};
use crate::win::resources;

/// 一次播放最多等多久（防设备卡死把线程永久挂住）。
const PLAY_TIMEOUT_MS: u64 = 3000;

/// winmm 后端。
///
/// 构造期把四个 WAV **读进内存**：播放时不再碰磁盘（钩子/UI 线程附近的磁盘 IO
/// 是延迟敏感路径上的大忌），也让「每声一条线程」不必各自读文件。
pub struct WinmmSound {
    /// [show, cancel, spaceKey, keydown] 的完整文件内容；读失败为 `None`（静默）
    clips: [Option<Vec<u8>>; 4],
}

impl WinmmSound {
    pub fn new(exe_dir: &Path) -> Self {
        let load = |name: &str| -> Option<Vec<u8>> {
            std::fs::read(resources::sound_file(exe_dir, name)).ok()
        };
        Self {
            clips: [
                load("show.wav"),
                load("cancel.wav"),
                load("spaceKey.wav"),
                load("keydown.wav"),
            ],
        }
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
        let Some(bytes) = self.clips[idx].clone() else {
            return; // 文件缺失：静默（R24）
        };

        // 🔴 必须独立线程：`waveOutOpen/Write` 后要等播完才能 `waveOutClose`，
        //    在 WndProc 线程上等 = 界面卡住（最长 0.55 秒）。
        //    每条线程一条 HWAVEOUT，这就是「连续单击每次都能响」的实现方式。
        std::thread::spawn(move || {
            if let Err(e) = play_wav_blocking(&bytes) {
                // 播放失败留痕：这是唯一无法从外部观察到的失败。
                if let Ok(mut f) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(std::env::temp_dir().join("kf-sound-fail.log"))
                {
                    use std::io::Write;
                    let _ = writeln!(f, "{key:?}: {e}");
                }
            }
        });
    }
}

/// 在 WAV 字节里找一个 chunk 的**数据段**（不含 8 字节头）。
fn find_chunk<'a>(data: &'a [u8], name: &[u8; 4]) -> Option<&'a [u8]> {
    if data.len() < 12 || &data[0..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        return None;
    }
    let mut i = 12usize;
    while i + 8 <= data.len() {
        let id = &data[i..i + 4];
        let size = u32::from_le_bytes([data[i + 4], data[i + 5], data[i + 6], data[i + 7]]) as usize;
        let body_start = i + 8;
        let body_end = body_start.checked_add(size)?;
        if body_end > data.len() {
            return None; // 截断：宁可静默也不要越界
        }
        if id == name {
            return Some(&data[body_start..body_end]);
        }
        // chunk 头 8 字节 + 数据；奇数长度补 1 字节对齐
        i = body_end + (size & 1);
    }
    None
}

/// 用 `waveOut` 播放一段 WAV（阻塞到播完或超时）。返回是否真的播放了。
///
/// # 为什么每次新开设备
///
/// 复用同一个 `HWAVEOUT` 会让同种音效互相打断（又回到 `PlaySound` 的老问题）。
/// 每次独立打开，多个音效就能同时发声。
fn play_wav_blocking(bytes: &[u8]) -> Result<(), String> {
    let Some(fmt) = find_chunk(bytes, b"fmt ") else {
        return Err("no fmt chunk".into());
    };
    let Some(pcm) = find_chunk(bytes, b"data") else {
        return Err("no data chunk".into());
    };
    if fmt.len() < 16 || pcm.is_empty() {
        return Err("fmt too short or empty pcm".into());
    }

    let wf = WAVEFORMATEX {
        wFormatTag: u16::from_le_bytes([fmt[0], fmt[1]]),
        nChannels: u16::from_le_bytes([fmt[2], fmt[3]]),
        nSamplesPerSec: u32::from_le_bytes([fmt[4], fmt[5], fmt[6], fmt[7]]),
        nAvgBytesPerSec: u32::from_le_bytes([fmt[8], fmt[9], fmt[10], fmt[11]]),
        nBlockAlign: u16::from_le_bytes([fmt[12], fmt[13]]),
        wBitsPerSample: u16::from_le_bytes([fmt[14], fmt[15]]),
        cbSize: if fmt.len() >= 18 {
            u16::from_le_bytes([fmt[16], fmt[17]])
        } else {
            0
        },
    };

    let mut hwo = HWAVEOUT::default();
    // CALLBACK_NULL = 0：不需要回调，靠轮询 WHDR_DONE
    let open_rc = unsafe { waveOutOpen(Some(&mut hwo), WAVE_MAPPER, &wf, None, None, CALLBACK_NULL) };
    if open_rc != 0 {
        return Err(format!("waveOutOpen rc={open_rc}")); // 设备忙/不可用
    }

    // 缓冲区与 WAVEHDR 必须存活到播放结束 —— waveOut 只持有指针。
    let mut pcm_buf = pcm.to_vec();
    let mut hdr = WAVEHDR {
        lpData: windows::core::PSTR(pcm_buf.as_mut_ptr()),
        dwBufferLength: pcm_buf.len() as u32,
        ..Default::default()
    };

    let hdr_size = std::mem::size_of::<WAVEHDR>() as u32;
    let prepared = unsafe { waveOutPrepareHeader(hwo, &mut hdr, hdr_size) } == 0;
    if !prepared {
        let _ = unsafe { waveOutClose(hwo) };
        return Err("waveOutPrepareHeader failed".into());
    }
    let write_rc = unsafe { waveOutWrite(hwo, &mut hdr, hdr_size) };
    if write_rc != 0 {
        let _ = unsafe { waveOutUnprepareHeader(hwo, &mut hdr, hdr_size) };
        let _ = unsafe { waveOutClose(hwo) };
        return Err(format!("waveOutWrite rc={write_rc}"));
    }

    // 等播完。`WHDR_DONE` 置位即完成。
    //
    // 🔴 **必须用 `read_volatile` 读 `dwFlags`**（2026-11-29 实测缺陷）
    //
    //    `dwFlags` 由 waveOut 驱动**通过指针异步写入**，Rust 侧没有任何赋值。
    //    编译器看不出它会被外部修改，于是把值缓存在寄存器里 —— 普通
    //    `while hdr.dwFlags & WHDR_DONE == 0` 会立刻判定为「已完成」（或永远
    //    不变），循环**不等**就往下走，紧接着 `waveOutClose` 把还在播的设备关掉。
    //
    //    实测：14 次播放全部返回 Ok，但相邻时间戳只差 **2ms**，而 keydown.wav
    //    有 22ms —— 声音在刚起头时就被掐断，听感就是「长按没声」。
    //
    //    `read_volatile` 强制每次都从内存读，才能真的等到 WHDR_DONE。
    //    （clippy 的 while_immutable_condition 也是这个盲区；改成 volatile 后不再报。）
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(PLAY_TIMEOUT_MS);
    loop {
        // SAFETY: hdr 在本次调用期间存活，驱动写入 dwFlags 是 waveOut 的契约。
        let flags = unsafe {
            // WAVEHDR 是 packed 结构，`&hdr.dwFlags` 会产生未对齐引用（E0793）。
            // `addr_of!` 只算地址、不建引用，再 read_volatile 读一次内存。
            std::ptr::read_volatile(std::ptr::addr_of!(hdr.dwFlags))
        };
        if flags & WHDR_DONE != 0 {
            break;
        }
        if std::time::Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }

    let _ = unsafe { waveOutUnprepareHeader(hwo, &mut hdr, hdr_size) };
    let _ = unsafe { waveOutClose(hwo) };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 解析 RIFF 头：能取出 fmt / data 两个 chunk。
    ///
    /// 用最小的合成 WAV 而不是磁盘文件 —— 测试不该依赖部署树的资源。
    fn tiny_wav() -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(b"RIFF");
        v.extend_from_slice(&36u32.to_le_bytes()); // 文件长 - 8
        v.extend_from_slice(b"WAVE");
        // fmt chunk: PCM, 1ch, 8000Hz, 16bit
        v.extend_from_slice(b"fmt ");
        v.extend_from_slice(&16u32.to_le_bytes());
        v.extend_from_slice(&1u16.to_le_bytes()); // PCM
        v.extend_from_slice(&1u16.to_le_bytes()); // mono
        v.extend_from_slice(&8000u32.to_le_bytes());
        v.extend_from_slice(&16000u32.to_le_bytes());
        v.extend_from_slice(&2u16.to_le_bytes());
        v.extend_from_slice(&16u16.to_le_bytes());
        // data chunk: 4 个静音采样
        v.extend_from_slice(b"data");
        v.extend_from_slice(&4u32.to_le_bytes());
        v.extend_from_slice(&[0u8; 4]);
        v
    }

    #[test]
    fn find_chunk_reads_fmt_and_data() {
        let wav = tiny_wav();
        let fmt = find_chunk(&wav, b"fmt ").expect("应找到 fmt");
        assert_eq!(fmt.len(), 16);
        assert_eq!(u16::from_le_bytes([fmt[0], fmt[1]]), 1, "PCM");
        assert_eq!(u32::from_le_bytes([fmt[4], fmt[5], fmt[6], fmt[7]]), 8000);

        let data = find_chunk(&wav, b"data").expect("应找到 data");
        assert_eq!(data.len(), 4);
    }

    /// 不是 RIFF 的垃圾数据必须返回 None，不能 panic、不能越界。
    #[test]
    fn find_chunk_rejects_garbage() {
        assert!(find_chunk(b"", b"fmt ").is_none());
        assert!(find_chunk(b"NOTARIFF....", b"fmt ").is_none());
        // 真截断：只剩 RIFF 头 + chunk id + size，body 不完整
        let full = tiny_wav();
        let truncated = &full[..20]; // 12(RIFF/WAVE) + 8(fmt 头) = 20，fmt body 一个字节都没有
        assert!(find_chunk(truncated, b"fmt ").is_none());
    }

    /// 缺文件时构造不 panic，播放静默返回。
    #[test]
    fn missing_files_stay_silent() {
        let mut s = WinmmSound::new(Path::new("Z:\\definitely-not-here"));
        // 四个 clip 都应为 None
        assert!(s.clips.iter().all(|c| c.is_none()));
        // 播放不 panic
        s.play(SoundKey::Show);
        s.play(SoundKey::KeyDown);
    }
}
