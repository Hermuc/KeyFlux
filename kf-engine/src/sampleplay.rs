// ═══════════════════════════════════════════════════════════════
// 引擎侧：请求文件的读取与执行（SA-08）
// ═══════════════════════════════════════════════════════════════

/// 上一次执行过的 `seq`，用于去重。
///
/// 对应 AHK `SelectedAction.PlayLastSeq`（`Sample.ahk:117`）。
///
/// 🔴 为什么需要它：文件删除与重新读取之间存在竞态 —— 后端写完、引擎读到、
/// 引擎删文件，若删除失败（占用/权限），下一次 tick 会再读到同一请求。
/// 记下 seq 就能跳过重复执行。
static PLAY_LAST_SEQ: std::sync::Mutex<Option<u64>> = std::sync::Mutex::new(None);

/// 请求文件路径：`%TEMP%\kf_play_request.json`（`Sample.ahk:95`）。
fn request_path() -> Option<std::path::PathBuf> {
    let temp = std::env::var_os("TEMP").or_else(|| std::env::var_os("TMP"))?;
    Some(std::path::PathBuf::from(temp).join("kf_play_request.json"))
}

/// 读一次请求文件；有新的请求就返回并**删除文件**。
///
/// 对应 `Sample.ahk:94-123` 的 `WatchPlayRequest`：
///
/// | 情况 | AHK | 这里 |
/// |---|---|---|
/// | 文件不存在 | 直接返回 | `None` |
/// | 读取失败 | 记日志 + 删文件 | `None` + 删文件 |
/// | 格式异常 | 删文件 | `None` + 删文件 |
/// | seq 重复 | 跳过 | `None`（文件已删） |
/// | 正常 | 执行后删 | `Some(req)`，调用方执行前已删 |
///
/// 🔴 **先删后执行**（与 AHK `:121-122` 同序）：执行可能耗时（打开程序、
/// 写剪贴板），期间若文件还在，下一次 tick 会重复触发。
pub fn take_request() -> Option<kf_core::sampleplay::PlayRequest> {
    let path = request_path()?;
    if !path.exists() {
        return None;
    }
    let content = match std::fs::read_to_string(&path) {
        Ok(c) => c,
        Err(e) => {
            // 文件存在却读不出（后端写入中途被抢读 / 被占用 / 权限）。
            // 删文件避免 250ms 一次的 tick 无限重试，并留痕。
            println!("  · 示例播放请求读取失败: {e}");
            let _ = std::fs::remove_file(&path);
            return None;
        }
    };
    // 无论解析成败都先删：保证幂等、不残留。
    let _ = std::fs::remove_file(&path);

    let req = match kf_core::sampleplay::parse_request(&content) {
        Some(r) => r,
        None => {
            println!("  · 示例播放请求格式异常，已忽略");
            return None;
        }
    };

    // seq 去重
    if let Ok(mut last) = PLAY_LAST_SEQ.lock() {
        if *last == Some(req.seq) && req.seq != 0 {
            return None;
        }
        *last = Some(req.seq);
    }
    Some(req)
}

/// 执行一次示例播放。
///
/// 对应 `Sample.ahk:17-42` 的 `PlaySample`。
///
/// # 流程
///
/// 1. 按 `type_id` 在配置里找**条件值相同**的组（`find_group_by_value`）
/// 2. 没找到 ⇒ 提示「未匹配类型」
/// 3. 按 `sample_is_text` 决定样例是文本还是文件
/// 4. 执行组内**首条**（等价菜单序号 1）
pub fn play(
    req: &kf_core::sampleplay::PlayRequest,
    rules: &[kf_core::selectedaction::Rule],
    custom: &kf_core::custommatch::CustomMatchTable,
    host: &mut super::actionhost::WinActionHost,
) {
    use kf_core::selection::SelectionKind;

    if rules.is_empty() {
        println!("  · 示例播放：未配置选中动作");
        return;
    }

    let entries: Vec<kf_core::sadispatch::Entry> = rules.iter().map(|r| r.entry.clone()).collect();
    let Some((start, _end)) = kf_core::sampleplay::find_group_by_value(&entries, &req.type_id)
    else {
        println!("  · 示例播放：条件值 {:?} 未匹配到任何组", req.type_id);
        return;
    };

    let is_text = kf_core::sampleplay::sample_is_text(&req.type_id, custom);
    let (kind, content) = if is_text {
        let desktop = super::winexec::desktop_path();
        (
            SelectionKind::Text,
            kf_core::sampleplay::sample_text(&req.type_id, &desktop),
        )
    } else {
        // 文件样例用桌面目录（AHK `:34` 的 `A_Desktop`）。
        (SelectionKind::File, super::winexec::desktop_path())
    };

    println!(
        "  · 示例播放: {} → {} 样例（组内首条）",
        req.type_id,
        if is_text { "文本" } else { "文件" }
    );
    let _ = kind;
    let rule = &rules[start];
    match kf_core::selectedaction::execute(rule, &content, host) {
        kf_core::selectedaction::Executed::Done => {}
        kf_core::selectedaction::Executed::UnknownAction(a) => {
            println!("  · 示例播放：未知动作 {a}");
        }
        kf_core::selectedaction::Executed::Failed(e) => {
            println!("  · 示例播放失败: {e}");
        }
    }
}
