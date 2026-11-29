//! R24: winmm `PlaySoundW` 音效后端 (SoundBackend 实现)。
//!
//! - `PlaySoundW(完整路径, NULL, SND_FILENAME | SND_ASYNC | SND_NODEFAULT)`:
//!   SND_NODEFAULT 保证文件缺失 / 设备不可用时**静默无声** (R24 优雅降级, 不崩溃不弹窗);
//!   SND_ASYNC 不阻塞 WndProc;
//! - 静态链接 winmm 不违反 R24「不应静态硬链接音频库」的本意 (那条针对 xaudio2_9
//!   这类版本相关 DLL; winmm 是系统常驻组件无版本问题 —— design A §3.2 口径;
//!   设计文档预留的后端可换性由 core::sound::SoundBackend trait 保证, 换 XAudio2
//!   动态加载实现不动其他层)。

use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::Win32::Media::Audio::{
    PlaySoundW, SND_ASYNC, SND_FILENAME, SND_NODEFAULT, SND_NOSTOP,
};

use crate::sound::{SoundBackend, SoundKey};
use crate::win::resources;

/// winmm 后端: 构造期解析四条完整路径 (R25: exe 目录基点)。
pub struct WinmmSound {
    /// [show, cancel, spaceKey, keydown] 完整路径 (NUL 结尾 UTF-16)
    files: [Vec<u16>; 4],
}

impl WinmmSound {
    pub fn new(exe_dir: &Path) -> Self {
        let wide_path = |name: &str| -> Vec<u16> {
            resources::sound_file(exe_dir, name)
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        };
        Self {
            files: [
                wide_path("show.wav"),
                wide_path("cancel.wav"),
                wide_path("spaceKey.wav"),
                wide_path("keydown.wav"),
            ],
        }
    }
}

/// 该音效是否要独占总通道（正在播时不打断）。
///
/// # 为什么只有窗口动作独占
///
/// `PlaySoundW` 在一个进程里只有一条通道。`SND_NOSTOP` 能防止快速连按时
/// 把开框音效反复掐断，但用在打字音效上会出反效果：`spaceKey.wav` 长达
/// 0.55 秒，独占会让其后半秒内的所有 `keydown.wav` 静默 ——
/// 用户实测「音效和 AHK 版不一样」。
///
/// 所以只有 Show/Cancel 这类「一次操作用户只听一声」的音效独占，
/// 打字音效保持原样（允许互相打断，与旧 exe / AHK 版一致）。
fn takes_exclusive_channel(key: SoundKey) -> bool {
    matches!(key, SoundKey::Show | SoundKey::Cancel)
}

impl SoundBackend for WinmmSound {
    fn play(&mut self, key: SoundKey) {
        let idx = match key {
            SoundKey::Show => 0,
            SoundKey::Cancel => 1,
            SoundKey::SpaceKey => 2,
            SoundKey::KeyDown => 3,
        };
        let path = &self.files[idx];

        // 🔴 独占通道只给**窗口动作音效**（Show / Cancel），打字音效不必独占。
        //
        // # 为什么必须区分（2026-11-29 用户实测「音效和 AHK 版不一样」）
        //
        // `PlaySoundW` 在同一进程里**只有一条通道**：新的调用会停掉正在播的那个。
        //
        // - `SND_NOSTOP`（正在播就不播新的）能救**开/关框**：这两个是用户主动的
        //   一次操作，快速连按时不加它会被反复掐断、听上去「没有音效」。
        // - 但**绝不能**用在打字音效上：`spaceKey.wav` 有 **0.55 秒**，
        //   加了 `SND_NOSTOP` 之后按一次空格会让后面 0.55 秒内的所有
        //   `keydown.wav` 全部静默 —— 听感就是「打字没声音了」，
        //   与 AHK 版（旧 exe 没有这个标志）不一致。
        //
        // 所以：Show/Cancel 独占，KeyDown/SpaceKey 维持原样（允许互相打断，
        // 这正是 AHK 版的听感）。
        let mut flags = SND_FILENAME | SND_ASYNC | SND_NODEFAULT;
        if takes_exclusive_channel(key) {
            flags |= SND_NOSTOP;
        }

        // 返回值不检查: PlaySound 失败本就静默 (SND_NODEFAULT), R24
        // SAFETY: PlaySoundW 只读一个 NUL 结尾宽字符串（不保留指针）；`path` 在构造期
        // 已保证末尾为 0（wide_path 链上 `once(0)`），且借用覆盖整个调用期间。
        let ok = unsafe {
            PlaySoundW(
                windows::core::PCWSTR::from_raw(path.as_ptr()),
                None,
                flags,
            )
        };
        // 🔴 诊断开关（Round 89g）：`KF_DEBUG_SOUND=1` 时把结果写日志。
        //
        //    默认静默是 R24 的刻意设计（缺文件不该打断用户），但代价是
        //    「没声音」时无从判断是路径错、设备忙、还是会话不对。
        //    正常路径只有一次 env 查询，开销可忽略。
        if std::env::var("KF_DEBUG_SOUND").as_deref() == Ok("1") {
            let shown = String::from_utf16_lossy(&path[..path.len().saturating_sub(1)]);
            let line = format!(
                "[sound] key={key:?} ok={} exists={} path={shown}\n",
                ok.as_bool(),
                std::path::Path::new(&shown).is_file()
            );
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(std::env::temp_dir().join("kf-sound-debug.log"))
            {
                use std::io::Write;
                let _ = f.write_all(line.as_bytes());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 🔴 只有窗口动作音效独占通道。
    ///
    /// 回归 2026-11-29：给所有音效都加 `SND_NOSTOP` 会让 `spaceKey.wav`
    /// （0.55 秒）之后的打字音效全部静默，听感与 AHK 版不一致。
    #[test]
    fn only_window_actions_take_the_exclusive_channel() {
        assert!(takes_exclusive_channel(SoundKey::Show), "开框音效要独占");
        assert!(takes_exclusive_channel(SoundKey::Cancel), "关框音效要独占");
        assert!(
            !takes_exclusive_channel(SoundKey::KeyDown),
            "打字音效不能独占：spaceKey 之后的 keydown 会被静默"
        );
        assert!(
            !takes_exclusive_channel(SoundKey::SpaceKey),
            "空格音效不能独占：它长达 0.55 秒"
        );
    }
}
