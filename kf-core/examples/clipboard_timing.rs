//! 复制耗时实测：不同大小的文本从「写入剪贴板」到「可读回」需要多久。
//!
//! 用途：确认 `TIMEOUT_MS = 400` 是否够用。
//!
//! 这个程序不测 Ctrl+C（那需要前台应用配合），只测**剪贴板本身的往返延迟**：
//! 写入 N 字节 → 立刻读回，记录耗时。这给出了剪贴板机制的下限。

fn main() {
    println!("=== 剪贴板往返耗时实测 ===\n");

    let sizes: &[(usize, &str)] = &[
        (10, "10 字节"),
        (1_000, "1 KB"),
        (10_000, "10 KB"),
        (100_000, "100 KB"),
        (1_000_000, "1 MB"),
        (5_000_000, "5 MB"),
    ];

    // 先保存原有内容，最后还原
    let original = kf_core::clipboard_win::snapshot();

    for (size, label) in sizes {
        // 构造一段可辨识的文本
        let unit = "abcdefghij";
        let text: String = unit
            .repeat(size / unit.len() + 1)
            .chars()
            .take(*size)
            .collect();

        let mut write_times = Vec::new();
        let mut read_times = Vec::new();

        for _ in 0..5 {
            let t0 = std::time::Instant::now();
            write_text(&text);
            write_times.push(t0.elapsed());

            let t1 = std::time::Instant::now();
            let snap = kf_core::clipboard_win::snapshot();
            read_times.push(t1.elapsed());

            let got = snap
                .as_ref()
                .and_then(|s| s.get(13))
                .map(|d| d.len())
                .unwrap_or(0);
            if got == 0 {
                println!("    ✗ {label}: 读不到内容");
            }
        }

        let w_avg = avg(&write_times);
        let r_avg = avg(&read_times);
        println!(
            "  {label:<10} 写入 {:>8.2}ms  读回 {:>8.2}ms  合计 {:>8.2}ms",
            w_avg,
            r_avg,
            w_avg + r_avg
        );
    }

    // 还原
    if let Some(s) = original {
        let _ = kf_core::clipboard_win::restore(&s);
        println!("\n  已还原原有剪贴板");
    }

    println!(
        "\n  参考：TIMEOUT_MS = {}ms",
        kf_core::selection_get::TIMEOUT_MS
    );
}

fn avg(v: &[std::time::Duration]) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.iter().map(|d| d.as_secs_f64() * 1000.0).sum::<f64>() / v.len() as f64
}

fn write_text(text: &str) {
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
