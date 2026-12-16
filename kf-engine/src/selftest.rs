//! 引擎自检入口（原 `main.rs` 内联）。
//!
//! # 为什么单独一个文件
//!
//! 这五个 `--xxx-test` 子命令各 24-144 行，合计近 300 行，和引擎主流程
//! 没有关系 —— 它们是**验证工具**，只是恰好由同一个二进制提供。
//! 留在 `main.rs` 里会让「入口文件到底在做什么」更难回答。
//!
//! # 它们不是单元测试
//!
//! 这些函数需要真实窗口（文件对话框、命令框进程、托盘），单测覆盖不了，
//! 所以保留为子命令供人工/脚本调用。真正的纯逻辑断言在各自模块的
//! `mod tests` 里。

/// 泵若干条线程消息（自检用）。
///
/// 返回本轮分发的消息数。
///
/// # 为什么需要它
///
/// `WM_PAINT` / `WM_LBUTTONUP` 都是投递到线程消息队列的，
/// 没有 `PeekMessage`+`DispatchMessage` 就不会到达窗口过程。
/// 自检路径没有主循环，必须自己泵。
pub(crate) fn pump_messages_for(budget: usize) -> usize {
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
    };

    let mut n = 0;
    for _ in 0..budget {
        let mut msg = MSG::default();
        // SAFETY: msg 是本栈结构；PM_REMOVE 表示取走。
        let got = unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) };
        if !got.as_bool() {
            break;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        n += 1;
    }
    n
}

/// `--qs-overlay-test` 自检入口（原 `main()` 内联块，抽出以缩小 main）。
/// 2.59 --qs-overlay-test：浮层渲染自检。
//
/// 用途：浮层窗口层已实现，但「真的画出来了没有」只能真跑才知道。
/// 单元测试能验证几何与命中，验证不了「窗口里有没有像素」。
//
/// 做法：在屏幕左上角造一个假的对话框矩形，显示浮层，
/// 然后回读窗口像素，报告非背景色的像素数。
pub(crate) fn run_qs_overlay_test() {
    println!("=== QuickSwitch 浮层自检 ===");
    let mut ow = crate::quickswitchoverlay::OverlayWindow::new();
    // 造一个 800x600 的假对话框，放在 (200,150)。
    let dlg = crate::quickswitchui::Rect {
        x: 200,
        y: 150,
        w: 800,
        h: 600,
    };
    // 1920x1040 的工作区（1920x1080 减 40px 任务栏）。
    let work = crate::quickswitchui::Rect {
        x: 0,
        y: 0,
        w: 1920,
        h: 1040,
    };
    let rows: Vec<String> = vec![
        "D:\\UserData\\Downloads\t30 次 · 刚刚".to_string(),
        "D:\\PortableApps\\optics-report\t2 次 · 3 天前".to_string(),
        "D:\\Repos\\KeyFlux-source\t1 次 · 11-20".to_string(),
        "C:\\Users\\An1\t5 次 · 昨天".to_string(),
    ];
    match ow.show(dlg, work, &rows) {
        Some(p) => {
            println!(
                "  面板: ({},{}) {}x{} 行={} 放置={}",
                p.x,
                p.y,
                p.w,
                p.h,
                p.rows,
                p.placement.name()
            );
            // 🔴 必须自己跑消息泵，否则 `WM_PAINT` 永远到不了 wndproc。
            //
            //    `WM_PAINT` 是投递到**线程消息队列**的，只有 `PeekMessage`
            //    + `DispatchMessage` 才会把它分发给窗口过程。
            //    早先这里只 `sleep`，结果窗口可见、矩形正确、内容却是
            //    终端窗口的残影 —— 因为 paint 从未被调用过。
            //
            //    主循环本身有消息泵（`pump_once`），所以生产路径没这个问题；
            //    只有这条自检路径需要显式泵。
            for _ in 0..20 {
                pump_messages_for(20);
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            if let Some((cw, ch)) = ow.client_size() {
                println!("  客户区: {cw}x{ch}");
            }
            match ow.debug_state() {
                Some((vis, r, ws)) => println!(
                    "  诊断: IsWindowVisible={vis} WS_VISIBLE={ws} 实际矩形=({},{}) {}x{}",
                    r.x, r.y, r.w, r.h
                ),
                None => println!("  诊断: 无窗口句柄"),
            }
            // ── 光标自检：类光标必须是标准箭头（悬停时不能沿用旧光标/圆圈）。
            if let Some(h) = ow.raw_hwnd() {
                use windows::Win32::UI::WindowsAndMessaging::{
                    GetClassLongPtrW, LoadCursorW, SendMessageW, GCLP_HCURSOR, IDC_ARROW,
                    WM_SETCURSOR,
                };
                let class_cursor = unsafe { GetClassLongPtrW(h, GCLP_HCURSOR) };
                let arrow = unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default();
                println!(
                    "  类光标: 0x{:X} (IDC_ARROW 0x{:X})",
                    class_cursor, arrow.0 as usize
                );
                if class_cursor == arrow.0 as usize {
                    println!("  ✓ 类光标是标准箭头");
                } else {
                    println!("  ✗ 类光标不是标准箭头");
                }
                // 同一线程发 WM_SETCURSOR：wndproc 应显式 SetCursor 并返回 1。
                let ret = unsafe {
                    SendMessageW(
                        h,
                        WM_SETCURSOR,
                        Some(windows::Win32::Foundation::WPARAM(0)),
                        Some(windows::Win32::Foundation::LPARAM(0x0200_0000)),
                    )
                };
                if ret.0 == 1 {
                    println!("  ✓ WM_SETCURSOR 返回 1");
                } else {
                    println!("  ✗ WM_SETCURSOR 返回 {}（期望 1）", ret.0);
                }
            }

            // 命中自检。
            let s = crate::quickswitchui::LayoutSpec::default();
            for (name, px, py) in [
                ("标题区", 10, 5),
                ("第0行", 10, s.chrome_h + 5),
                ("第1行", 10, s.chrome_h + s.row_h + 5),
                ("空白行", 10, s.chrome_h + 6 * s.row_h + 5),
                ("窗口外", -5, 5),
            ] {
                println!("  命中[{name}] -> {:?}", ow.hit(px, py));
            }
            // ── 像素回读：证明真的画了东西
            //
            // 只看「窗口创建成功」不够 —— 空窗口也是创建成功。
            // 必须确认客户区里有非背景色的像素（文字/高亮）。
            match ow.read_back_pixels() {
                Some(hist) => {
                    let total: usize = hist.values().sum();
                    let mut sorted: Vec<_> = hist.iter().collect();
                    sorted.sort_by(|a, b| b.1.cmp(a.1));
                    println!("  像素回读: 采样={total} 不同颜色={}", hist.len());
                    for (c, n) in sorted.iter().take(5) {
                        let c = **c;
                        let n = *n;
                        // COLORREF = 0x00BBGGRR
                        let b = (c >> 16) & 0xFF;
                        let g = (c >> 8) & 0xFF;
                        let r = c & 0xFF;
                        println!("    0x{c:06X} (R{r:02X} G{g:02X} B{b:02X}): {n}");
                    }
                    let bg = crate::quickswitchoverlay::OverlayWindow::bg_colorref();
                    let bg_n = hist.get(&bg).copied().unwrap_or(0);
                    let non_bg = total.saturating_sub(bg_n);
                    println!("  背景色命中: {bg_n} / {total}，非背景: {non_bg}");
                    if total == 0 {
                        println!("  ✗ 失败：一个像素都没读到");
                    } else if bg_n == 0 {
                        println!("  ✗ 失败：背景色一像素未命中 —— 绘制没生效");
                    } else if non_bg == 0 {
                        println!("  ✗ 失败：只有背景色，文字没画出来");
                    } else {
                        println!("  ✓ 通过：底色 {bg_n} px + 内容 {non_bg} px");
                    }
                }
                None => println!("  ✗ 失败：回读返回空"),
            }

            // ── 点击链路自检：模拟点第 1 行，确认能取回行号与路径
            //
            // 不真的发鼠标事件（那需要屏幕坐标且会受 DPI 影响），
            // 而是直接投递 `WM_LBUTTONUP` 到浮层窗口 ——
            // 走的正是真实点击会走的那条 wndproc 分支。
            {
                use windows::Win32::Foundation::{LPARAM, WPARAM};
                use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_LBUTTONUP};
                let s = crate::quickswitchui::LayoutSpec::default();
                let click_y = s.chrome_h + s.row_h + 5; // 第 1 行
                let lp = ((click_y as isize) << 16) | 10isize;
                if let Some(h) = ow.raw_hwnd() {
                    let posted =
                        unsafe { PostMessageW(Some(h), WM_LBUTTONUP, WPARAM(0), LPARAM(lp)) };
                    println!("  投递 WM_LBUTTONUP(第1行) -> {posted:?}");
                    pump_messages_for(20);
                    match ow.take_click() {
                        Some(Some(row)) => {
                            let text = ow.row_text(row).unwrap_or_default();
                            let path = text.split('\t').next().unwrap_or("");
                            println!("  ✓ 点击命中第 {row} 行，路径={path}");
                        }
                        Some(None) => println!("  ✗ 点击未命中任何行"),
                        None => println!("  ✗ 没取到点击记录"),
                    }
                }
            }

            // 🔴 写标记文件供外部抓屏同步：
            //    单纯 sleep 无法与外部脚本对齐（谁先谁后不确定），
            //    标记文件出现 = 浮层已经在屏幕上。
            // 用 temp_dir() 而非硬编码盘符：外部抓屏脚本按同名文件等待，
            // 路径在哪不重要，能跨机器跑才重要。
            let flag = std::env::temp_dir().join("qs_overlay_ready.flag");
            let _ = std::fs::write(&flag, format!("{} {} {} {}", p.x, p.y, p.w, p.h));
            println!("  浮层保持显示 6 秒供截图...");
            // 保持期间持续泵消息：外部悬停/点击时浮层要能响应（光标与高亮）。
            let hold_until = std::time::Instant::now() + std::time::Duration::from_millis(6000);
            while std::time::Instant::now() < hold_until {
                pump_messages_for(50);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let _ = std::fs::remove_file(&flag);
            ow.hide();
            println!("=== 自检结束 ===");
        }
        None => println!("  ✗ 浮层创建失败"),
    }
}

/// `--qs-poll-test` 自检入口（原 `main()` 内联块，抽出以缩小 main）。
/// 2.58 --qs-poll-test：QuickSwitch 轮询自检。
//
/// 用途：轮询已接进主循环，但「切到文件对话框会不会真的 Collect」
/// 只能真跑才能验证 —— 单元测试用的是构造出来的 Foreground。
//
/// 用法：`kf-engine --qs-poll-test`，它会连续采样若干次并打印每次的结果。
/// 期间请切换前台窗口（打开一个「打开文件」对话框再切回）。
pub(crate) fn run_qs_poll_test(config_path: &str) {
    println!("=== QuickSwitch 轮询自检（每 800ms 采样一次，共 12 次 ≈ 10 秒）===");
    println!("  提示：期间打开一个「打开文件」对话框，看是否触发 Collect。");
    let mut st = crate::quickswitchui::PollState::new();
    // 自检在插件加载之前，`plugins_dir` 还没建 —— 就地按同样的规则推。
    // 🔴 规则必须与主循环一致：`<config 目录>/plugins`。
    let pdir = std::path::Path::new(&config_path)
        .parent()
        .map(|p| p.join("plugins"))
        .unwrap_or_else(|| std::path::PathBuf::from("plugins"));
    let hist = crate::pluginhost::quick_switch_history_path(&pdir);
    println!("  历史文件: {}", hist.display());
    for i in 0..12 {
        let fg = crate::quickswitchpoll::sample_foreground();
        // 自检**不**自动跳转：它会真的发 Alt+D + SendText，打到用户当前窗口。
        let out = crate::quickswitchpoll::poll_once(
            &mut st,
            &crate::quickswitchpoll::PollSettings::default(),
            Some(hist.as_path()),
            None,
        );
        println!(
            "  [{:>2}] hwnd=0x{:x} dialog={} explorer={} -> {} ({})",
            i + 1,
            fg.hwnd,
            fg.is_file_dialog as u8,
            fg.is_explorer as u8,
            match out.action {
                crate::quickswitchui::PollAction::None => "None",
                crate::quickswitchui::PollAction::HideOverlay => "HideOverlay",
                crate::quickswitchui::PollAction::NoteExplorer => "NoteExplorer",
                crate::quickswitchui::PollAction::Collect => "Collect",
                crate::quickswitchui::PollAction::ShowOverlay => "ShowOverlay",
            },
            out.summary()
        );
        std::thread::sleep(std::time::Duration::from_millis(
            crate::quickswitchpoll::DEFAULT_POLL_INTERVAL_MS,
        ));
    }
    println!("=== 自检结束 ===");
}

/// `--box-test` 自检入口（原 `main()` 内联块，抽出以缩小 main）。
/// 2.56 --box-test：命令框连通性自检。
//
/// 用途：`find_command_box()` 走 `FindWindowW`，而探针用 `EnumWindows` 能看到
/// 窗口却 `FindWindowW` 找不到 —— 这种「窗口存在但查不到」必须由**引擎自己**
/// 判定，跨进程探针分不清是权限、窗口站还是类名不匹配。
//
/// 输出：句柄、`WM_GETTEXTLENGTH` 返回值、一次真实 `WM_GETTEXT` 读回。
pub(crate) fn run_box_test() {
    println!("=== 命令框连通性自检 ===");
    match crate::commandbox::find_command_box() {
        Some(h) => {
            println!("  find_command_box -> hwnd={:?}", h.0);
            let text = crate::commandbox::read_box_text(h);
            println!("  read_box_text    -> {:?}", text);
        }
        None => {
            println!("  find_command_box -> None（FindWindowW 查不到）");
            println!("  尝试启动命令框...");
            match crate::commandbox::ensure_running() {
                Ok(outcome) => println!("  ensure_running -> {outcome:?}"),
                Err(e) => println!("  ensure_running -> Err({e})"),
            }
            // 给它 2 秒建窗
            std::thread::sleep(std::time::Duration::from_millis(2000));
            match crate::commandbox::find_command_box() {
                Some(h) => println!("  重试 -> hwnd={:?}", h.0),
                None => println!("  重试 -> 仍然 None"),
            }
        }
    }
}

/// `--menu-test` 自检入口（原 `main()` 内联块，抽出以缩小 main）。
pub(crate) fn run_menu_test(args: &[String]) {
    use kf_core::samenu::{build_menu, MenuEntryRef};
    let refs = [
        MenuEntryRef {
            key: 1,
            name: "第一项 alpha",
        },
        MenuEntryRef {
            key: 2,
            name: "第二项 beta",
        },
        MenuEntryRef {
            key: 3,
            name: "第三项 gamma",
        },
    ];
    let layout = build_menu(&refs).expect("build_menu 失败");
    println!("  菜单文本:\n{}", layout.text());

    let auto = !args.iter().any(|a| a == "--menu-test-wait");
    if auto {
        // 模拟用户按 `2`：等窗口出来再投键。
        let h = std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(600));
            crate::push_menu_key(0x32, true); // '2'
        });
        let chosen = crate::actionhost::run_menu(&layout);
        let _ = h.join();
        match chosen {
            Some(i) => println!("  ✓ 选中下标 {i}（期望 1 = 第二项）"),
            None => println!("  ✗ 取消（期望选中）"),
        }
        return;
    }
    let chosen = crate::actionhost::run_menu(&layout);
    println!("  结果: {chosen:?}");
}

/// `--qs-test`：QuickSwitch 对话框层自检。
///
/// 单元测试用的是构造出来的 `ChildStats`，不是真实窗口；这个入口让它在真机上
/// 跑一遍：列出当前所有 `#32770` 窗口，逐个判别并读目录。
///
/// 用法：先打开一个文件对话框，再运行 `kf-engine --qs-test`。
pub(crate) fn run_qs_test() {
    println!("=== QuickSwitch 对话框层自检 ===");
    let mut found = 0u32;
    for hwnd in crate::dialoginspector::all_dialog_windows() {
        found += 1;
        let kind = crate::dialoginspector::classify_window(hwnd);
        let title = crate::dialoginspector::window_title(hwnd);
        println!("  hwnd={:?}", hwnd.0);
        println!("    标题: {title}");
        println!(
            "    分类: {} (可处理={})",
            kind.name(),
            kind.is_file_dialog()
        );
        if kind.is_file_dialog() {
            let d = crate::dialoginspector::read_dir(hwnd);
            match &d.path {
                Some(p) => println!("    目录: {p}  (变体={:?})", d.variant),
                None => println!(
                    "    目录: 读不到  (w_fail={}, a_fail={})",
                    d.w_fail, d.a_fail
                ),
            }
        }
    }
    if found == 0 {
        println!("  （没找到 #32770 窗口 —— 先打开一个文件对话框再试）");
    } else {
        println!("  共 {found} 个对话框窗口");
    }
}
