//! 播放策略：哪个音效独占、哪个可重叠。
//!
//! # 为什么策略要和设备分开
//!
//! 这两个问题的答案来源完全不同：
//!
//! - **设备**：`PlaySoundW` 每次重开设备要 110ms，所以必须预打开。这是
//!   Win32 的约束，与产品语义无关。
//! - **策略**：窗口动作（弹出/取消）只该响一声，打字音效必须每键一声。
//!   这是产品语义，与用什么 API 无关。
//!
//! 混在一起时，改设备会顺手改到策略 —— 这正是前六轮返工的形态：
//! 每轮都在调「独占还是重叠」（策略），实际病根在「设备重开」（设备）。
//!
//! # 策略表
//!
//! | 音效 | 独占 | 理由 |
//! |---|---|---|
//! | `Show` | ✅ | 用户一次弹出只想听一声 |
//! | `Cancel` | ✅ | 同上 |
//! | `SpaceKey` | ❌ | 长按空格要每下都响 |
//! | `KeyDown` | ❌ | 长按字母要每字一声（本次 bug 的核心诉求） |

use super::SoundKey;

/// 该音效是否独占通道（正在播就不重播）。
///
/// # ⚠️ 改动禁区：`KeyDown` / `SpaceKey` 必须返回 `false`
///
/// 这是那个「长按只有首尾两声音效」bug 的**最后一层**。
/// 前五轮都在调播放标志位，没人想到独占判定也在其中：
///
/// | 音效 | 时长 | 独占后会发生什么 |
/// |---|---|---|
/// | `keydown.wav` | 22ms | 33ms 间隔下大致还行，但抖一下就连丢 |
/// | `spaceKey.wav` | **550ms** | 长按空格时后面十几声全部静默 |
///
/// 用户实测症状：「长按只有第一声和最后一声」。
///
/// 🔴 窗口动作（`Show` / `Cancel`）独占是**对的**：用户一次操作只想听一声。
///    别因为怕出 bug 就把独占整个删掉 —— 那会让弹出/关闭变成回声。
///
/// 回归测试：`typing_sounds_are_never_exclusive`、`window_actions_are_exclusive`。
pub fn is_exclusive(key: SoundKey) -> bool {
    matches!(key, SoundKey::Show | SoundKey::Cancel)
}

/// 音效在设备里的槽位下标。
///
/// 顺序与 `WaveOutDevice::open` 里读文件的顺序**必须一致**：
/// `[show, cancel, spaceKey, keydown]`。
pub fn slot_of(key: SoundKey) -> usize {
    match key {
        SoundKey::Show => 0,
        SoundKey::Cancel => 1,
        SoundKey::SpaceKey => 2,
        SoundKey::KeyDown => 3,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 窗口动作独占。
    #[test]
    fn window_actions_are_exclusive() {
        assert!(is_exclusive(SoundKey::Show));
        assert!(is_exclusive(SoundKey::Cancel));
    }

    /// 打字音效**必须**允许重叠 —— 这是「长按每键一声」的前提。
    #[test]
    fn typing_sounds_are_never_exclusive() {
        assert!(
            !is_exclusive(SoundKey::KeyDown),
            "打字音效独占会让长按只听到第一声和最后一声"
        );
        assert!(
            !is_exclusive(SoundKey::SpaceKey),
            "空格音效 550ms，独占会吞掉后面十几声"
        );
    }

    /// 槽位互不重复，且都在 0..4 内。
    #[test]
    fn slots_are_distinct_and_in_range() {
        let keys = [
            SoundKey::Show,
            SoundKey::Cancel,
            SoundKey::SpaceKey,
            SoundKey::KeyDown,
        ];
        let mut seen = Vec::new();
        for k in keys {
            let s = slot_of(k);
            assert!(s < 4, "槽位越界");
            assert!(!seen.contains(&s), "槽位重复: {s}");
            seen.push(s);
        }
    }
}
