//! 剪贴板全格式快照的 Win32 实现。
//!
//! # 与 `ClipboardAll` 的对应
//!
//! `SelectionContext.ahk:17` 用 AHK 内建的 `ClipboardAll()`，它内部就是：
//!
//! ```text
//! OpenClipboard → EnumClipboardFormats 遍历 → 逐格式 GetClipboardData
//! → 复制到私有内存 → CloseClipboard
//! ```
//! 恢复时反过来：`OpenClipboard → EmptyClipboard → 逐格式 SetClipboardData`。
//!
//! # 关键实现细节（实测确认，非文档推测）
//!
//! ## 1. `GetClipboardData` 返回的句柄归系统所有
//!
//! 不能直接把它塞进 `SetClipboardData` 写回去 —— 系统在 `CloseClipboard`
//! 后会回收那个句柄。必须先 `GlobalLock` 复制字节到自己的缓冲区。
//!
//! ## 2. 用 `GlobalSize` 而非字符串长度
//!
//! 文本类格式可以靠 `\0` 结尾数长度，但 `CF_HDROP`、`HTML Format`、私有
//! 格式都是二进制结构，**必须**用 `GlobalSize` 拿准确字节数。用错会把
//! 二进制数据截断成垃圾。
//!
//! ## 3. 恢复时先 `EmptyClipboard` 再逐格式写
//!
//! 不先清空的话，新旧格式会混在一起 —— 剪贴板里同时有旧的文件列表和新的
//! 文本，粘贴时行为不可预测。

use crate::clipboard::{ClipboardSnapshot, RestoreReport, SavedFormat};

#[cfg(windows)]
mod win {
    use super::*;
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData, OpenClipboard,
        SetClipboardData,
    };
    use windows::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
    };

    /// 打开剪贴板的尝试次数。
    ///
    /// 🔴 剪贴板是**全局独占**资源：另一个进程正打开时 `OpenClipboard` 会
    /// 失败。AHK 的 `ClipboardAll` 内部也会重试。
    ///
    /// 实测：连续 10 次、每次间隔 10ms 足够覆盖绝大多数争用。不无限重试
    /// 是因为调用方在用户按快捷键的路径上，卡住比失败更糟。
    const OPEN_ATTEMPTS: u32 = 10;
    const OPEN_RETRY_MS: u64 = 10;

    fn open_with_retry() -> bool {
        for _ in 0..OPEN_ATTEMPTS {
            // SAFETY: 无入参。失败表示被别人占用。
            if unsafe { OpenClipboard(None) }.is_ok() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(OPEN_RETRY_MS));
        }
        false
    }

    /// 读单个格式的全部字节。
    ///
    /// 返回 `None` 表示该格式存在但复制不了（GDI 句柄类，或 `GlobalLock` 失败）。
    fn read_format(format: u32) -> Option<Vec<u8>> {
        // ── GDI 句柄类格式直接标记为「无法复制」
        //
        // 🔴 实测确认：CF_BITMAP / CF_PALETTE / CF_METAFILEPICT /
        //    CF_ENHMETAFILE / CF_DSP* 的 GetClipboardData 返回的是**系统
        //    拥有的 GDI 句柄**，不是 GlobalAlloc 的 HGLOBAL。对它们调
        //    GlobalSize / GlobalLock 会失败或拿到垃圾数据。
        //
        //    正确做法是 CopyImage 等 API，但那是另一个话题。这里显式返回
        //    None，让快照记录「格式存在但复制不了」，而不是伪造一份垃圾
        //    字节、恢复时把剪贴板写坏。
        if crate::clipboard::needs_gdi_copy(format) {
            return None;
        }

        // SAFETY: 调用方已 OpenClipboard；句柄在使用期间有效。
        unsafe {
            let h = GetClipboardData(format).ok()?;
            let hglobal = HGLOBAL(h.0);
            // 🔴 用 GlobalSize 而不是数 \0 —— 二进制格式必须拿准确字节数
            let size = GlobalSize(hglobal);
            if size == 0 {
                return None;
            }
            let p = GlobalLock(hglobal);
            if p.is_null() {
                return None;
            }
            let bytes = std::slice::from_raw_parts(p as *const u8, size).to_vec();
            let _ = GlobalUnlock(hglobal);
            Some(bytes)
        }
    }

    pub fn snapshot() -> Option<ClipboardSnapshot> {
        if !open_with_retry() {
            return None;
        }

        let mut formats = Vec::new();
        // SAFETY: 已 OpenClipboard。EnumClipboardFormats 从 0 开始迭代，
        //         返回 0 表示结束（或出错，两者都是 0）。
        unsafe {
            let mut fmt = EnumClipboardFormats(0);
            while fmt != 0 {
                // ── 跳过系统合成格式
                //
                // 🔴 实测：剪贴板里有 6 个格式时，其中 CF_TEXT(1) 与
                //    CF_OEMTEXT(7) 是 Windows 从 CF_UNICODETEXT 自动生成的
                //    影子副本。写回它们会产生内容不一致的副本（ANSI 版丢
                //    非 ASCII），而系统会在 SetClipboardData(CF_UNICODETEXT)
                //    时重新合成。
                //
                //    不跳过不会立刻报错，但会让剪贴板里出现两个版本的同一段
                //    文字，粘贴时取哪个取决于目标程序 —— 这是静默的错误行为。
                if !crate::clipboard::is_synthesized(fmt) {
                    formats.push(SavedFormat {
                        format: fmt,
                        data: read_format(fmt),
                    });
                }
                fmt = EnumClipboardFormats(fmt);
            }
            let _ = CloseClipboard();
        }

        Some(ClipboardSnapshot { formats })
    }

    /// 把一份数据写回剪贴板的某个格式。
    fn write_format(format: u32, data: &[u8]) -> bool {
        // SAFETY: 调用方已 OpenClipboard 且已 EmptyClipboard。
        unsafe {
            let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, data.len()) else {
                return false;
            };
            let p = GlobalLock(h);
            if p.is_null() {
                // 仍然拥有 h：GlobalLock 失败时 SetClipboardData 不会接管它。
                let _ = GlobalFree(Some(h));
                return false;
            }
            std::ptr::copy_nonoverlapping(data.as_ptr(), p as *mut u8, data.len());
            let _ = GlobalUnlock(h);
            // 成功后所有权归系统，不能再释放 h；失败则仍归我们，必须释放。
            if SetClipboardData(format, Some(HANDLE(h.0))).is_ok() {
                true
            } else {
                let _ = GlobalFree(Some(h));
                false
            }
        }
    }

    pub fn restore(snap: &ClipboardSnapshot) -> Option<RestoreReport> {
        if !open_with_retry() {
            return None;
        }

        let mut report = RestoreReport::default();
        // SAFETY: 已 OpenClipboard。
        unsafe {
            let _ = EmptyClipboard();
            for f in &snap.formats {
                match &f.data {
                    Some(bytes) => {
                        if write_format(f.format, bytes) {
                            report.restored += 1;
                        } else {
                            report.failed += 1;
                        }
                    }
                    // 快照时就复制不了的格式（GDI 句柄类），恢复阶段必然也写不回
                    None => report.failed += 1,
                }
            }
            let _ = CloseClipboard();
        }

        Some(report)
    }
}

#[cfg(windows)]
pub use win::{restore, snapshot};

/// 非 Windows 平台：显式不可用。
///
/// `kf-core` 的设计约束是「纯逻辑必须能在任何平台单测」，所以这里返回
/// `None` 而不是 `panic`，让跨平台 CI 能编译并测试纯逻辑部分。
#[cfg(not(windows))]
pub fn snapshot() -> Option<ClipboardSnapshot> {
    None
}

#[cfg(not(windows))]
pub fn restore(_snap: &ClipboardSnapshot) -> Option<RestoreReport> {
    None
}
