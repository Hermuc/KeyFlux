//! cpal（WASAPI）音效后端。
//!
//! # 分层
//!
//! ```text
//! mod.rs      — SoundKey 映射、WAV 解析、组装 WinmmSound
//! device.rs   — cpal 设备：预打开输出流、内部混音、4 缓冲/音效
//! policy.rs   — 策略：哪个音效独占、哪个可重叠
//! ```
//!
//! 为什么这样分见 `policy.rs` 与 `device.rs` 的模块文档 —— 简言之：
//! **设备约束来自音频 API，策略语义来自产品，两者混在一起就是前六轮返工的形态。**
//!
//! # 对外只有一个入口
//!
//! 业务侧（`wndproc` / `dispatch_event`）只调 [`SoundBackend::play`]，
//! 传一个 [`SoundKey`]。设备生命周期、缓冲轮转、独占判定全在内部。

mod device;
mod policy;

use std::path::Path;

use crate::sound::{SoundBackend, SoundKey};
use crate::win::resources;

use device::AudioDevice;

/// 音效诊断日志（**仅失败时写**，正常路径零开销）。
///
/// 音效这个 bug 反复复发过六轮，每一轮都在改后端，但**没有任何可观测性**：
/// 播放失败被吞掉、文件缺失静默、`play()` 没被调用也看不出来，只能靠猜。
///
/// | 日志内容 | 含义 |
/// |---|---|
/// | `missing: <path>` | 音效文件不在 exe 目录的 `sound\` 下（部署漏了） |
/// | `bad wav: <path>` | 文件在但不是可用的 WAV |
/// | `stream open failed` | 输出流打不开（被独占/驱动问题） |
/// | `stream play failed` / `stream error` | 输出流启动或运行失败 |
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

/// 音效文件路径：`<exe 目录>/sound/<name>`。
fn sound_file(exe_dir: &Path, name: &str) -> std::path::PathBuf {
    resources::sound_file(exe_dir, name)
}

/// 解析 WAV 的 `fmt` 与 `data` 块。
///
/// 返回 `(PCM 数据, 采样率, 声道数, 位深)`；不是合法 PCM WAV 则 `None`。
///
/// 手写解析而不是用库：只要 `fmt `/`data` 两块，引一个音频依赖不值得；
/// 且失败要能静默，库的 panic 路径反而更难控。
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

/// 音效后端（保留历史名 `WinmmSound` 以兼容调用方）。
///
/// 构造期打开 cpal 输出流并预加载全部音效；播放只是在混音器里占用一条空闲声道。
pub struct WinmmSound {
    device: AudioDevice,
}

impl WinmmSound {
    pub fn new(exe_dir: &Path) -> Self {
        Self {
            device: AudioDevice::open(exe_dir),
        }
    }
}

impl SoundBackend for WinmmSound {
    fn play(&mut self, key: SoundKey) {
        let slot = policy::slot_of(key);
        if !self.device.is_open() {
            return;
        }
        // 独占音效：正在播就不重播（用户一次操作只想听一声）。
        if policy::is_exclusive(key) && self.device.is_playing(slot) {
            return;
        }
        let _ = self.device.play(slot);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 缺文件时构造不 panic、播放静默返回（优雅降级）。
    #[test]
    fn missing_files_stay_silent() {
        let mut s = WinmmSound::new(Path::new("Z:\\definitely-not-here"));
        s.play(SoundKey::Show);
        s.play(SoundKey::KeyDown);
        // 走到这里就说明没有 panic
    }

    /// WAV 解析：正常文件能取出 fmt/data。
    #[test]
    fn parse_wav_reads_fmt_and_data() {
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36u32 + 4).to_le_bytes());
        b.extend_from_slice(b"WAVE");
        b.extend_from_slice(b"fmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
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

    /// 非 RIFF / 截断输入不 panic，返回 None（静默降级）。
    #[test]
    fn parse_wav_rejects_garbage() {
        assert!(parse_wav(b"not a wav at all").is_none());
        assert!(parse_wav(b"RIFF").is_none(), "截断头");
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&4u32.to_le_bytes());
        b.extend_from_slice(b"WAVE");
        assert!(parse_wav(&b).is_none());
    }
}
