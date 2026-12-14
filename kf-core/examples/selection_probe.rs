//! 端到端实测：真的发 Ctrl+C，真的读剪贴板。
//!
//! 用法：先在记事本/浏览器里选中一段文字，然后在 3 秒内保持选中，
//! 运行本程序。它会发 Ctrl+C 并把结果打出来。
//!
//! 🔴 这个程序会动真实剪贴板，但**会还原**。

fn main() {
    println!("=== get_selection 端到端实测 ===\n");
    println!("请在 3 秒内到别的窗口选中一段文字（保持选中状态）...");
    for i in (1..=3).rev() {
        println!("  {i}...");
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    println!();

    let t0 = std::time::Instant::now();
    match kf_core::selection_platform::get_selection() {
        Ok(outcome) => {
            let elapsed = t0.elapsed().as_millis();
            println!("✓ 成功，耗时 {elapsed}ms");
            println!("  类型: {:?}", outcome.selection.kind);
            let c = &outcome.selection.content;
            let preview: String = c.chars().take(120).collect();
            println!("  内容: {preview:?}");
            println!("  长度: {} 字符", c.chars().count());
            match outcome.restore {
                Some(r) => println!("  剪贴板还原: restored={} failed={}", r.restored, r.failed),
                None => println!("  ⚠ 剪贴板还原失败"),
            }
            // 顺便验证类型匹配
            for t in ["url", "path", "magnet", "bilibili", "plain"] {
                if kf_core::textmatch::match_text_type(t, c) {
                    println!("  匹配类型: {t}");
                }
            }
        }
        Err(e) => {
            let elapsed = t0.elapsed().as_millis();
            println!("✗ 失败，耗时 {elapsed}ms: {e:?}");
            println!();
            println!("  可能原因：");
            println!("    ClipboardBusy    —— 剪贴板被别的程序占用");
            println!("    NoContent        —— 没有选中任何东西，或目标程序不响应 Ctrl+C");
            println!("    UnsupportedFormat —— 选中了图片等非文本内容");
        }
    }
}
