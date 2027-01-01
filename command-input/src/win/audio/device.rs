//! cpal（WASAPI）输出设备封装：预打开输出流、内部混音、4 缓冲/音效可重叠。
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
//! | **本模块（预打开 + 混音）** | 微秒级入队 | **30 次全部写入，0 次跳过** |
//!
//! `PlaySoundW` 每次调用都重新打开/关闭音频设备，约 100ms 的固定开销。
//! 长按时按键间隔只有 33ms，于是同步会积压、异步会互相取消 —— 两条路都无解。
//! 瓶颈不在标志位，在设备生命周期。
//!
//! # 为什么用 cpal 而不是 `waveOut*`
//!
//! 旧 `waveOut*` 路径只有裸 FFI，本仓要求零 `unsafe`；
//! cpal 是成熟的安全音频库（内部封装 WASAPI），对外 API 全部安全。
//!
//! # 本模块的职责边界
//!
//! 只管**设备**：打开输出流、预加载音效、内部混音、关闭。
//! 「哪个音效独占、哪个可重叠」是策略问题，在 `policy` 模块。
//! 这样换后端不影响策略，改策略不影响设备。

use std::path::Path;
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, Stream, StreamConfig};

use super::log_fail;

/// 每条音效同时可重叠的声道（缓冲）数。
///
/// 4 条足够：`keydown.wav` 只有 22ms，33ms 间隔下同时最多 1–2 条在播；
/// `spaceKey.wav` 550ms 会占住 1 条。留 4 条既能重叠又不会无限增长。
pub(super) const BUFS_PER_CLIP: usize = 4;

/// 解析后的一条音效：`(PCM, 采样率, 声道数, 位深)`。
pub(super) type ParsedClip = (Vec<u8>, u32, u16, u16);

/// 请求的输出缓冲帧数：96kHz 下约 2.7ms，降低按键音从入队到出声的延迟。
const PREFERRED_BUFFER_FRAMES: u32 = 256;

/// 一条音效的预解码 PCM（已转成输出流的采样率/声道/格式）。
struct ClipData {
    /// 交错排列的 `f32` 采样：`frames * channels` 个。
    samples: Vec<f32>,
    /// 帧数（每帧 = 输出声道数）。
    frames: usize,
}

/// 一条正在播放（或空闲）的声道。
///
/// 每条音效最多 [`BUFS_PER_CLIP`] 条声道；每条声道有独立的播放游标，
/// 所以后触发的一声不会覆盖还在播的上一声。
#[derive(Clone, Copy, Default)]
struct Voice {
    active: bool,
    /// 当前帧下标。
    pos: usize,
}

/// 音频回调线程与 UI 线程共享的混音器。
///
/// 播放只是占用一条空闲声道并清零游标；真正混音在已打开的音频回调里完成。
struct Mixer {
    channels: usize,
    clips: [Option<ClipData>; 4],
    voices: [[Voice; BUFS_PER_CLIP]; 4],
}

impl Mixer {
    fn new(channels: usize) -> Self {
        Self {
            channels: channels.max(1),
            clips: std::array::from_fn(|_| None),
            voices: [[Voice::default(); BUFS_PER_CLIP]; 4],
        }
    }

    fn set_clip(&mut self, slot: usize, clip: ClipData) {
        if let Some(target) = self.clips.get_mut(slot) {
            *target = Some(clip);
        }
        if let Some(voices) = self.voices.get_mut(slot) {
            *voices = [Voice::default(); BUFS_PER_CLIP];
        }
    }

    /// 该槽位是否有声道正在播（含排队/刚开始的）。
    fn is_playing(&self, slot: usize) -> bool {
        self.voices
            .get(slot)
            .is_some_and(|voices| voices.iter().any(|v| v.active))
    }

    /// 找一条空闲声道开始播放。全忙或该槽位没有音效时返回 `false`。
    ///
    /// # 为什么全忙时丢弃而不是排队
    ///
    /// 排队就是 `768c814` 那个「停止输入后还在响」的病。
    /// 22ms 的音效配 4 条声道，正常长按几乎不会走到这里。
    fn play(&mut self, slot: usize) -> bool {
        if self.clips.get(slot).and_then(Option::as_ref).is_none() {
            return false;
        }
        let Some(voices) = self.voices.get_mut(slot) else {
            return false;
        };
        let Some(voice) = voices.iter_mut().find(|v| !v.active) else {
            return false;
        };
        voice.active = true;
        voice.pos = 0;
        true
    }

    /// 把当前活跃声道的采样混入 `data`（回调缓冲区，交错 `f32`）。
    fn render(&mut self, data: &mut [f32]) {
        if !self.voices.iter().flatten().any(|v| v.active) {
            data.fill(0.0);
            return;
        }
        let channels = self.channels;
        let frames = data.len() / channels;
        for frame in 0..frames {
            let base = frame * channels;
            for ch in 0..channels {
                let mut sum = 0.0f32;
                for slot in 0..self.clips.len() {
                    let Some(clip) = &self.clips[slot] else {
                        continue;
                    };
                    for voice in &self.voices[slot] {
                        if voice.active {
                            if let Some(sample) = clip.samples.get(voice.pos * channels + ch) {
                                sum += *sample;
                            }
                        }
                    }
                }
                data[base + ch] = sum.clamp(-1.0, 1.0);
            }
            for slot in 0..self.clips.len() {
                let Some(clip) = &self.clips[slot] else {
                    continue;
                };
                let total = clip.frames;
                for voice in &mut self.voices[slot] {
                    if voice.active {
                        voice.pos += 1;
                        if voice.pos >= total {
                            voice.active = false;
                        }
                    }
                }
            }
        }
        // 缓冲区长度理论上总是声道数的整数倍；万一有尾巴，保持静音。
        for sample in &mut data[frames * channels..] {
            *sample = 0.0;
        }
    }
}

/// cpal 输出设备。构造即打开输出流并预加载全部音效，`Drop` 即停止并关闭。
pub struct AudioDevice {
    /// 已启动的输出流；`None` 表示设备不可用（此时所有播放静默返回）。
    stream: Option<Stream>,
    /// 与音频回调共享的混音器。
    mixer: Arc<Mutex<Mixer>>,
}

impl AudioDevice {
    /// 打开设备并预加载全部音效。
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

        let Some((_, src_rate, src_ch, _)) = raw.iter().flatten().next() else {
            return Self {
                stream: None,
                mixer: Arc::new(Mutex::new(Mixer::new(2))),
            };
        };
        let src_rate = *src_rate;
        let src_ch = *src_ch;

        let host = cpal::default_host();
        let Some(device) = host.default_output_device() else {
            log_fail("no output device");
            return Self {
                stream: None,
                mixer: Arc::new(Mutex::new(Mixer::new(2))),
            };
        };

        // 优先用素材自身的采样率/声道打开输出流：Windows 的 WASAPI 会自动重采样到
        // 设备混音格式，避免应用层重采样损失音质；失败再退回设备默认配置。
        let mut configs = Vec::with_capacity(4);
        push_config(
            &mut configs,
            StreamConfig {
                channels: src_ch,
                sample_rate: src_rate,
                buffer_size: BufferSize::Fixed(PREFERRED_BUFFER_FRAMES),
            },
        );
        push_config(
            &mut configs,
            StreamConfig {
                channels: src_ch,
                sample_rate: src_rate,
                buffer_size: BufferSize::Default,
            },
        );
        if let Ok(default_cfg) = device.default_output_config() {
            let base = default_cfg.config();
            push_config(
                &mut configs,
                StreamConfig {
                    buffer_size: BufferSize::Fixed(PREFERRED_BUFFER_FRAMES),
                    ..base
                },
            );
            push_config(&mut configs, base);
        }

        for cfg in configs {
            let mixer = Arc::new(Mutex::new(Mixer::new(usize::from(cfg.channels))));
            match build_stream(&device, cfg, Arc::clone(&mixer)) {
                Ok(stream) => {
                    load_clips(&mixer, &raw, cfg.sample_rate, cfg.channels);
                    match stream.play() {
                        Ok(()) => {
                            return Self {
                                stream: Some(stream),
                                mixer,
                            };
                        }
                        Err(err) => log_fail(&format!("stream play failed: {err}")),
                    }
                }
                Err(err) => log_fail(&format!("stream open failed: {err}")),
            }
        }

        log_fail("audio output unavailable");
        Self {
            stream: None,
            mixer: Arc::new(Mutex::new(Mixer::new(2))),
        }
    }

    /// 设备是否可用。
    pub fn is_open(&self) -> bool {
        self.stream.is_some()
    }

    /// 该槽位是否有声道正在播。
    pub fn is_playing(&self, slot: usize) -> bool {
        self.mixer.lock().is_ok_and(|mixer| mixer.is_playing(slot))
    }

    /// 往指定槽位写一次。全忙或设备未开时静默返回 `false`。
    pub fn play(&mut self, slot: usize) -> bool {
        if !self.is_open() {
            return false;
        }
        self.mixer.lock().is_ok_and(|mut mixer| mixer.play(slot))
    }
}

impl Drop for AudioDevice {
    fn drop(&mut self) {
        if let Some(stream) = self.stream.take() {
            let _ = stream.pause();
            drop(stream);
        }
    }
}

/// 把候选配置加入列表（去重）。
fn push_config(configs: &mut Vec<StreamConfig>, cfg: StreamConfig) {
    if !configs.contains(&cfg) {
        configs.push(cfg);
    }
}

/// 在指定配置上创建 `f32` 输出流；回调从共享混音器取采样。
fn build_stream(
    device: &cpal::Device,
    config: StreamConfig,
    mixer: Arc<Mutex<Mixer>>,
) -> Result<Stream, cpal::Error> {
    device.build_output_stream::<f32, _, _>(
        config,
        move |data, _| match mixer.lock() {
            Ok(mut mixer) => mixer.render(data),
            Err(_) => data.fill(0.0),
        },
        |err| log_fail(&format!("stream error: {err}")),
        None,
    )
}

/// 把所有已解析的 WAV 转成输出流格式并装入混音器。
fn load_clips(
    mixer: &Arc<Mutex<Mixer>>,
    raw: &[Option<ParsedClip>; 4],
    out_rate: u32,
    out_ch: u16,
) {
    let Ok(mut mixer) = mixer.lock() else {
        return;
    };
    for (slot, item) in raw.iter().enumerate() {
        let Some((pcm, rate, ch, bits)) = item else {
            continue;
        };
        match build_clip(pcm, *rate, *ch, *bits, out_rate, out_ch) {
            Some(clip) => mixer.set_clip(slot, clip),
            None => log_fail(&format!("unsupported wav format slot={slot}")),
        }
    }
}

/// 把一条 WAV 的 PCM 解码并转成输出流格式。
fn build_clip(
    pcm: &[u8],
    src_rate: u32,
    src_ch: u16,
    bits: u16,
    out_rate: u32,
    out_ch: u16,
) -> Option<ClipData> {
    let channels = usize::from(src_ch);
    let out_channels = usize::from(out_ch);
    if channels == 0 || out_channels == 0 || src_rate == 0 || out_rate == 0 {
        return None;
    }
    let bytes_per_sample = match bits {
        8 => 1,
        16 => 2,
        24 => 3,
        32 => 4,
        _ => return None,
    };
    let frame_bytes = bytes_per_sample * channels;
    let src_frames = pcm.len() / frame_bytes;
    if src_frames == 0 {
        return None;
    }
    let mut decoded = Vec::with_capacity(src_frames * channels);
    for frame in 0..src_frames {
        let base = frame * frame_bytes;
        for ch in 0..channels {
            let offset = base + ch * bytes_per_sample;
            decoded.push(decode_sample(
                &pcm[offset..offset + bytes_per_sample],
                bytes_per_sample,
            ));
        }
    }
    let converted = convert_channels(&decoded, src_frames, channels, out_channels);
    let (samples, frames) = if src_rate == out_rate {
        (converted, src_frames)
    } else {
        resample(&converted, src_frames, out_channels, src_rate, out_rate)
    };
    if frames == 0 || samples.is_empty() {
        return None;
    }
    Some(ClipData { samples, frames })
}

/// 解码一个 PCM 采样为 `[-1.0, 1.0]` 的 `f32`。
fn decode_sample(bytes: &[u8], width: usize) -> f32 {
    match width {
        1 => (f32::from(bytes[0]) - 128.0) / 128.0,
        2 => f32::from(i16::from_le_bytes([bytes[0], bytes[1]])) / 32_768.0,
        3 => {
            let raw = i32::from_le_bytes([0, bytes[0], bytes[1], bytes[2]]);
            let signed = if raw & 0x80_0000 != 0 {
                raw - 0x100_0000
            } else {
                raw
            };
            signed as f32 / 8_388_608.0
        }
        4 => i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f32 / 2_147_483_648.0,
        _ => 0.0,
    }
}

/// 把源声道布局转成输出声道布局（常见情况：同布局直接拷贝，单声道复制，多声道取平均）。
fn convert_channels(src: &[f32], frames: usize, src_ch: usize, out_ch: usize) -> Vec<f32> {
    if src_ch == out_ch {
        return src.to_vec();
    }
    let mut out = Vec::with_capacity(frames * out_ch);
    for frame in 0..frames {
        let base = frame * src_ch;
        if src_ch == 1 {
            let sample = src[base];
            for _ in 0..out_ch {
                out.push(sample);
            }
        } else if out_ch == 1 {
            let sum: f32 = src[base..base + src_ch].iter().sum();
            out.push(sum / src_ch as f32);
        } else {
            for ch in 0..out_ch {
                out.push(src[base + ch % src_ch]);
            }
        }
    }
    out
}

/// 线性插值重采样（仅在设备不接受素材采样率时使用）。
fn resample(
    src: &[f32],
    src_frames: usize,
    channels: usize,
    src_rate: u32,
    out_rate: u32,
) -> (Vec<f32>, usize) {
    let out_frames = ((src_frames as u64 * u64::from(out_rate) + u64::from(src_rate) / 2)
        / u64::from(src_rate)) as usize;
    let out_frames = out_frames.max(1);
    let ratio = f64::from(src_rate) / f64::from(out_rate);
    let mut out = Vec::with_capacity(out_frames * channels);
    for frame in 0..out_frames {
        let pos = frame as f64 * ratio;
        let idx = pos.floor() as usize;
        let frac = (pos - idx as f64) as f32;
        let i0 = idx.min(src_frames - 1);
        let i1 = (idx + 1).min(src_frames - 1);
        for ch in 0..channels {
            let a = src[i0 * channels + ch];
            let b = src[i1 * channels + ch];
            out.push(a + (b - a) * frac);
        }
    }
    (out, out_frames)
}
