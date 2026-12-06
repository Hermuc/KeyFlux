//! `kf-engine` 的独立子命令实现（不需要配置、不需要钩子）。
//!
//! 从 `main.rs` 拆出（P1 模块化，2026-12-01）。这些子命令的共同点：
//! **在配置加载之前**就要能跑 —— 它们是验收工具，配置坏了也得能用。
//! `main()` 里的分派顺序因此有硬约束，详见 `main.rs` 的注释。

use crate::brightness;
/// `--brightness` 子命令。返回进程退出码。
pub(crate) fn run_brightness(spec: &str) -> i32 {
    let (backend, list) = match brightness::detect() {
        Ok(v) => v,
        Err(e) => {
            eprintln!("亮度探测失败: {e}");
            return 3;
        }
    };
    println!("后端: {}", backend.name());
    for (i, m) in list.iter().enumerate() {
        println!("  [{i}] {} = {}%", m.id, m.percent());
    }

    if spec == "list" {
        return 0;
    }

    // 第一块屏作为「当前屏」。多屏选择留给 GUI 面板。
    let Some(cur) = list.first() else {
        eprintln!("没有可调的显示器");
        return 3;
    };
    let now = cur.percent();
    let target = if let Some(rest) = spec.strip_prefix('+') {
        match rest.parse::<i32>() {
            Ok(step) => kf_core::brightness::inc(now, step),
            Err(_) => {
                eprintln!("无法解析增量: {rest}");
                return 2;
            }
        }
    } else if let Some(rest) = spec.strip_prefix('-') {
        match rest.parse::<i32>() {
            Ok(step) => kf_core::brightness::dec(now, step),
            Err(_) => {
                eprintln!("无法解析减量: {rest}");
                return 2;
            }
        }
    } else {
        match spec.parse::<i32>() {
            Ok(v) => v.clamp(0, 100),
            Err(_) => {
                eprintln!("用法: --brightness <list|+N|-N|N>");
                return 2;
            }
        }
    };

    // 只有 WMI 后端实现了写入；DDC/CI 是已知缺口（见 brightness.rs）。
    match backend {
        brightness::Backend::Wmi => match brightness::wmi_set(0, target) {
            Ok(()) => {
                println!("亮度: {now}% -> {target}%");
                0
            }
            Err(e) => {
                eprintln!("设置亮度失败: {e}");
                3
            }
        },
        // 🔴 DDC/CI 写入（2026-12-02 补，HK-22）
        //
        // 此前这里是「尚未实现」直接返回 3。外接显示器多数只支持 DDC/CI
        // （WMI 看不到它们），所以用户按亮度键毫无反应且看到一行报错。
        //
        // 现在走 dxva2：动态加载，拿不到符号就报错（不崩）。
        // 本机是笔记本内置屏，**这条路径未在本机验证** —— 见 brightness.rs
        // 模块文档的说明。
        brightness::Backend::DdcCi => match brightness::ddc_set(0, target) {
            Ok(()) => {
                println!("亮度（DDC/CI）: {now}% -> {target}%");
                0
            }
            Err(e) => {
                eprintln!("设置亮度失败（DDC/CI）: {e}");
                3
            }
        },
    }
}

/// `--commandbox` 子命令。返回进程退出码。
pub(crate) fn run_commandbox(cmd: &str) -> i32 {
    use crate::commandbox as cb;
    // find 不需要命令框已在运行；其余都需要。
    if cmd == "find" {
        match cb::find_command_box() {
            Some(h) => {
                println!("命令框已运行 (hwnd={:?})", h.0);
                0
            }
            None => {
                println!("命令框未运行（类名 {}）", cb::WINDOW_CLASS);
                1
            }
        }
    } else {
        let r = match cmd {
            "show" => cb::show(),
            "hide" => cb::hide(),
            "cancel" => cb::cancel(),
            "activate" => cb::activate_search(),
            "ime" => match cb::is_ime_composing() {
                Ok(true) => {
                    println!("IME 组合中");
                    return 0;
                }
                Ok(false) => {
                    println!("IME 未组合");
                    return 0;
                }
                Err(e) => Err(e),
            },
            other => {
                eprintln!("未知子命令: {other}");
                eprintln!("用法: --commandbox <find|show|hide|cancel|activate|ime>");
                return 2;
            }
        };
        match r {
            Ok(()) => {
                println!("{cmd} 已发送");
                0
            }
            Err(e) => {
                eprintln!("{cmd} 失败: {e}");
                3
            }
        }
    }
}

/// `--clip-test` 子命令：在不启动引擎的情况下验证剪贴板历史的持久化。
///
/// # 为什么需要它
///
/// 「能编译」与「重启后数据还在」是两件不同的事。没有这个入口时，
/// 只能靠人工复制粘贴来验证，且无法在 CI/脚本里断言。
///
/// 用法：
/// - `--clip-test path`          打印历史文件路径
/// - `--clip-test dump`          打印全部条目（seq | count | 前 40 字符）
/// - `--clip-test add <text>`    手动写入一条并落盘
pub(crate) fn run_clip_test(
    cmd: &str,
    dir: &std::path::Path,
    args: &[String],
    config_path: &str,
) -> i32 {
    use kf_core::clipboard_history::store::ClipStore;

    let mut store = match ClipStore::open(dir) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("打开剪贴板历史失败: {e}");
            return 1;
        }
    };

    match cmd {
        "path" => {
            println!("{}", store.path().display());
            0
        }
        "dump" => {
            println!("file: {}", store.path().display());
            println!("count: {}", store.len());
            for item in store.items() {
                let preview: String = item.text.chars().take(40).collect();
                let preview = preview.replace('\n', "\\n");
                println!(
                    "seq={} count={} bytes={} created={} pinned={} | {}",
                    item.seq, item.count, item.bytes, item.created, item.pinned, preview
                );
            }
            0
        }
        "add" => {
            // 文本取 --clip-test 之后的下一个位置参数
            let Some(pos) = args.iter().position(|a| a == "--clip-test") else {
                eprintln!("内部错误：找不到 --clip-test");
                return 1;
            };
            let Some(text) = args.get(pos + 2) else {
                eprintln!("用法: --clip-test add <text>");
                return 1;
            };
            // 🔴 自检必须走与生产路径**完全相同**的过滤，否则「自检通过」是假的。
            //
            // 修复前这里用的是硬编码 `CLIPBOARD_MAX_TEXT_BYTES` 且**忽略**
            // `excludeSensitive` 配置，与生产路径 `accept_check(text, max_bytes,
            // collect_sensitive)` 分叉：
            //   - 用户把 maxTextBytes 调大后，自检仍然按 64KB 拒绝
            //   - 用户关掉 excludeSensitive 后，自检仍然拒绝敏感内容
            // 两种情况都会让自检报出「生产不会拒绝」的拒绝，误导排查。
            let cfg = crate::read_clip_config(config_path);
            if let Err(reason) =
                crate::clipwatch::accept_check(text, cfg.max_text_bytes, !cfg.exclude_sensitive)
            {
                match reason {
                    crate::clipwatch::Reject::TooLong { bytes, max } => {
                        eprintln!(
                            "拒绝：{bytes} 字节超过上限 {max}（config.json 的 maxTextBytes）"
                        );
                    }
                    crate::clipwatch::Reject::Sensitive => {
                        eprintln!("拒绝：疑似密钥内容（config.json 的 excludeSensitive=true）");
                    }
                }
                return 1;
            }

            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            match store.upsert(text, now) {
                Ok(o) => {
                    println!(
                        "ok seq={} deduplicated={} total={}",
                        o.item.seq,
                        o.deduplicated,
                        store.len()
                    );
                    if let Err(e) = store.sync() {
                        eprintln!("sync 失败: {e}");
                        return 1;
                    }
                    0
                }
                Err(e) => {
                    eprintln!("写入失败: {e}");
                    1
                }
            }
        }
        "cleanup" => {
            // 按 config.json 的 clipboard 段执行一次清理（与主循环里的定期清理同逻辑）。
            //
            // 为什么单独给一个入口：主循环每小时才跑一次，验证「配置生效 + 过期/超限删除」
            // 时不可能等一小时；且用户想立刻腾空间时也能用。
            let cfg = crate::read_clip_config(config_path);
            let cutoff = crate::clipwatch::unix_now() - cfg.retention_days * 86_400;
            let expired = store.remove_older_than(cutoff);
            let overflow = store.trim_to(cfg.max_entries);
            // 🔴 也要检查「文件膨胀」：去重命中会追加一行，反复复制同一内容
            //    会让文件行数远超逻辑条数（实测 100 次复制 → 100 行、1 条）。
            //    只按 expired/overflow 判断的话这里永远是 0，永远不压缩。
            let bloated = store.needs_compact();
            let rows_before = store.rows();
            if expired + overflow > 0 || bloated {
                match store.compact() {
                    Ok(()) => {
                        if bloated && expired + overflow == 0 {
                            eprintln!("压缩历史：{rows_before} 行 → {} 条", store.len());
                        }
                    }
                    Err(e) => {
                        eprintln!("压缩失败: {e}");
                        return 1;
                    }
                }
            }
            println!(
                "ok expired={} overflow={} remaining={} (maxCount={} retentionDays={})",
                expired,
                overflow,
                store.len(),
                cfg.max_entries,
                cfg.retention_days
            );
            0
        }
        other => {
            eprintln!("未知子命令: {other}");
            eprintln!("用法: --clip-test <path|dump|add|cleanup> [text]");
            2
        }
    }
}
