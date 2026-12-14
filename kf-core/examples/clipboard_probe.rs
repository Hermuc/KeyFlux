//! 剪贴板快照的实测程序。
//!
//! 这不是单测 —— 它读写**真实系统剪贴板**，需要在真机上跑。
//! 用法：`cargo run --example clipboard_probe`
//!
//! # 它会做什么
//!
//! 1. 记录剪贴板当前状态（用户原有内容）
//! 2. 写入一段已知文本，验证能读回
//! 3. 快照，然后清空剪贴板，再恢复，验证内容一致
//! 4. **恢复用户原有内容**
//!
//! 🔴 第 4 步是必须的：这个程序会动用户的真实剪贴板，必须还原。

fn main() {
    println!("=== 剪贴板快照实测 ===\n");

    // 1. 先记录用户原有内容
    let original = kf_core::clipboard_win::snapshot();
    match &original {
        Some(s) => {
            println!("[1] 原有剪贴板: {} 个格式", s.formats.len());
            for f in &s.formats {
                let kind = match f.format {
                    1 => "CF_TEXT",
                    2 => "CF_BITMAP",
                    3 => "CF_METAFILEPICT",
                    9 => "CF_PALETTE",
                    13 => "CF_UNICODETEXT",
                    14 => "CF_ENHMETAFILE",
                    15 => "CF_HDROP",
                    16 => "CF_LOCALE",
                    17 => "CF_DIBV5",
                    n if n >= 0xC000 => "注册格式",
                    _ => "其它",
                };
                let size = f.data.as_ref().map(|d| d.len());
                println!(
                    "    格式 {:#06x} {:<18} {}",
                    f.format,
                    kind,
                    match size {
                        Some(n) => format!("{n} 字节"),
                        None => "无法复制".to_string(),
                    }
                );
            }
        }
        None => println!("[1] 原有剪贴板: 读取失败（被占用？）"),
    }

    // 2. 写入测试文本
    println!("\n[2] 写入测试文本...");
    write_test_text("KeyFlux clipboard probe 测试文本 12345");
    let after_write = kf_core::clipboard_win::snapshot();
    match &after_write {
        Some(s) => {
            println!("    写入后: {} 个格式", s.formats.len());
            if let Some(data) = s.get(13) {
                let text = utf16_lossy(data);
                println!("    CF_UNICODETEXT 读回: {text:?}");
                if text.contains("KeyFlux clipboard probe") {
                    println!("    ✓ 写入-读取 一致");
                } else {
                    println!("    ✗ 写入-读取 不一致");
                }
            } else {
                println!("    ✗ 读不到 CF_UNICODETEXT");
            }
        }
        None => println!("    ✗ 快照失败"),
    }

    // 3. 快照 → 清空 → 恢复 → 验证
    println!("\n[3] 快照 → 清空 → 恢复...");
    let snap = kf_core::clipboard_win::snapshot().expect("快照失败");
    clear_clipboard();
    let cleared = kf_core::clipboard_win::snapshot();
    println!(
        "    清空后: {} 个格式",
        cleared.as_ref().map(|s| s.formats.len()).unwrap_or(0)
    );

    let report = kf_core::clipboard_win::restore(&snap).expect("恢复失败");
    println!(
        "    恢复报告: restored={} failed={}",
        report.restored, report.failed
    );

    let after_restore = kf_core::clipboard_win::snapshot().expect("快照失败");
    if let Some(data) = after_restore.get(13) {
        let text = utf16_lossy(data);
        println!("    恢复后读回: {text:?}");
        if text.contains("KeyFlux clipboard probe") {
            println!("    ✓ 恢复成功");
        } else {
            println!("    ✗ 恢复内容不对");
        }
    } else {
        println!("    ✗ 恢复后读不到 CF_UNICODETEXT");
    }

    // 4. 还原用户原有剪贴板
    println!("\n[4] 还原用户原有剪贴板...");
    match original {
        Some(s) => {
            let r = kf_core::clipboard_win::restore(&s);
            match r {
                Some(rep) => println!(
                    "    还原报告: restored={} failed={}",
                    rep.restored, rep.failed
                ),
                None => println!("    ✗ 还原失败（剪贴板被占用）"),
            }
        }
        None => println!("    ! 原本就读取失败，跳过还原"),
    }

    println!("\n=== 完成 ===");
}

/// 把 CF_UNICODETEXT 的字节按 UTF-16LE 解码。
fn utf16_lossy(data: &[u8]) -> String {
    let units: Vec<u16> = data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .take_while(|&u| u != 0)
        .collect();
    String::from_utf16_lossy(&units)
}

/// 写一段测试文本到剪贴板。
fn write_test_text(text: &str) {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = wide.len() * 2;
    unsafe {
        if OpenClipboard(None).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, bytes) {
            let p = GlobalLock(h);
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), p as *mut u16, wide.len());
                let _ = GlobalUnlock(h);
                let _ = SetClipboardData(13, Some(HANDLE(h.0)));
            }
        }
        let _ = CloseClipboard();
    }
}

/// 清空剪贴板。
fn clear_clipboard() {
    use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard};
    unsafe {
        if OpenClipboard(None).is_ok() {
            let _ = EmptyClipboard();
            let _ = CloseClipboard();
        }
    }
}
