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
