//! [`kf_core::openpolicy::OpenEnv`] 的 Win32 实现。
//!
//! # 为什么单独一个文件
//!
//! 决策逻辑在 `kf_core::openpolicy`（纯逻辑、可单测）。这里只放平台查询：
//! 快捷方式解析、进程存在性、窗口激活、ShellExecute。
//! 两者分开后，策略改动不会碰到 Win32 代码，平台实现也不会污染单测。
//!
//! # 快捷方式解析为什么要 COM
//!
//! `.lnk` 是二进制文件，目标路径只存在于 Shell 的链接数据里。
//! Windows 只提供 `IShellLink` 一条官方路径 —— 自己解二进制格式等于重写
//! 一份不完整的解析器。
//!
//! # 失败一律返回 None（不 panic、不报错）
//!
//! 解析不出目标就当作「这不是程序目标」，调用方会直接启动它 ——
//! 这正是修复前的行为，属于**不劣化**的兜底。

use kf_core::openpolicy::OpenEnv;

/// 真实环境（无状态，可随时构造）。
#[derive(Debug, Clone, Copy, Default)]
pub struct RealOpenEnv;

impl OpenEnv for RealOpenEnv {
    fn resolve_exe_name(&self, target: &str) -> Option<String> {
        let ext = std::path::Path::new(target)
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase());
        match ext.as_deref() {
            // 目标本身就是可执行文件：文件名即可。
            Some("exe") => file_name_lower(target),
            // 开始菜单快捷方式：要读链接里的真实目标。
            Some("lnk") => shortcut_target_exe(target),
            // 目录 / URL / `shell:` 协议 / 无扩展名 —— 不是程序目标。
            _ => None,
        }
    }

    fn process_exists(&self, exe: &str) -> bool {
        crate::winexec::process_exists_by_name(exe)
    }

    fn activate_by_process(&mut self, exe: &str) -> bool {
        crate::winexec::activate_window_by_process(exe).is_ok()
    }

    /// 启动后轮询等窗口出现，再强制置前。
    ///
    /// 🔴 用 `wait_and_focus_by_process` 而**不是** `activate_window_by_process`：
    ///    后者的语义是「已在前台就最小化」（切窗口用），对「刚启动的东西」是反效果。
    fn bring_to_front(&mut self, exe: &str, wait_ms: u64) -> bool {
        crate::winexec::wait_and_focus_by_process(exe, wait_ms)
    }

    fn launch(
        &mut self,
        target: &str,
        args: Option<&str>,
        working_dir: Option<&str>,
    ) -> Result<(), String> {
        match working_dir {
            // 指定了工作目录：`shell_execute_in` 会先切 cwd 再 ShellExecute。
            // 设置面板靠这个找同目录的后端 `settings.exe`。
            Some(dir) => crate::winexec::shell_execute_in(target, args, dir),
            None => crate::winexec::shell_execute(target, args),
        }
    }
}

/// 取路径的文件名部分并转小写（`D:\x\Foo.EXE` → `foo.exe`）。
fn file_name_lower(path: &str) -> Option<String> {
    let name = path.rsplit(['\\', '/']).next()?.trim();
    if name.is_empty() {
        return None;
    }
    Some(name.to_ascii_lowercase())
}

/// 读 `.lnk` 的真实目标，返回其可执行文件名（小写）。
///
/// # 失败路径
///
/// COM 未初始化、不是合法链接、目标是 `%windir%` 变量、目标为空 ——
/// 全部返回 `None`，由调用方退化为「直接启动」。
fn shortcut_target_exe(path: &str) -> Option<String> {
    use windows::core::{Interface, PCWSTR};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, IPersistFile, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED, STGM_READ,
    };
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};

    // SAFETY: 全部是 COM 标准调用；缓冲区在栈上且长度足够；
    // `wide` 以 NUL 结尾，满足 PCWSTR 契约。
    unsafe {
        // 🔴 引擎线程可能已由别的模块初始化过 COM：
        //    * 同模式重复初始化 → 返回 S_FALSE（无害）
        //    * 不同模式已初始化 → RPC_E_CHANGED_MODE，但已有 apartment 仍可用
        //    两种都不能 panic（健壮性要求），所以忽略返回值。
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let file: IPersistFile = link.cast().ok()?;

        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        file.Load(PCWSTR(wide.as_ptr()), STGM_READ).ok()?;

        let mut buf = [0u16; 1024];
        link.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let target = String::from_utf16_lossy(&buf[..end]);
        if target.trim().is_empty() {
            return None;
        }
        file_name_lower(&target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `.exe` 直接取文件名，大小写归一。
    #[test]
    fn exe_target_resolves_to_file_name() {
        let env = RealOpenEnv;
        assert_eq!(
            env.resolve_exe_name(r"D:\install\Foxit Reader\FoxitReader.exe")
                .as_deref(),
            Some("foxitreader.exe")
        );
        assert_eq!(env.resolve_exe_name("Foo.EXE").as_deref(), Some("foo.exe"));
    }

    /// 非程序目标一律 None —— 目录 / URL / 协议不能被当成程序去「激活」。
    #[test]
    fn non_program_targets_are_none() {
        let env = RealOpenEnv;
        assert!(env.resolve_exe_name(r"D:\some\folder").is_none());
        assert!(env.resolve_exe_name("https://example.com").is_none());
        assert!(env.resolve_exe_name("shell:downloads").is_none());
        assert!(env.resolve_exe_name("ms-settings:bluetooth").is_none());
    }

    /// 不存在的 .lnk 不能让进程崩：解析失败返回 None。
    #[test]
    fn missing_lnk_returns_none_instead_of_panicking() {
        let env = RealOpenEnv;
        assert!(env
            .resolve_exe_name(r"C:\definitely\not\here\x.lnk")
            .is_none());
    }

    /// 本机实机验证：真实开始菜单快捷方式能解析出目标 exe。
    ///
    /// `#[ignore]`：依赖本机开始菜单内容，CI 没有。
    /// 手动跑：`cargo test resolve_real -- --ignored --nocapture`
    #[test]
    #[ignore = "本机实机验证，依赖真实开始菜单快捷方式"]
    fn resolve_real_start_menu_shortcut() {
        let env = RealOpenEnv;
        let mut roots = Vec::new();
        if let Ok(p) = std::env::var("ProgramData") {
            roots.push(std::path::Path::new(&p).join("Microsoft\\Windows\\Start Menu\\Programs"));
        }
        if let Ok(p) = std::env::var("APPDATA") {
            roots.push(std::path::Path::new(&p).join("Microsoft\\Windows\\Start Menu\\Programs"));
        }
        let mut checked = 0usize;
        for root in roots {
            let Ok(entries) = std::fs::read_dir(&root) else {
                continue;
            };
            for entry in entries.flatten() {
                if entry.path().extension().and_then(|e| e.to_str()) != Some("lnk") {
                    continue;
                }
                let p = entry.path().to_string_lossy().into_owned();
                if let Some(exe) = env.resolve_exe_name(&p) {
                    println!("lnk={p} -> exe={exe}");
                    checked += 1;
                    if checked >= 5 {
                        return;
                    }
                }
            }
        }
        assert!(
            checked > 0,
            "一个开始菜单快捷方式都没解析出来 —— .lnk 解析没生效"
        );
    }

    /// 本机端到端：面板**没开着**时，`open_or_activate` 应启动它并把它带到前台。
    ///
    /// 手动跑：先关掉设置面板，再 `cargo test real_open_settings -- --ignored --nocapture`
    /// 然后立刻检查任务栏：面板应该在最前面（而不是缩在后台）。
    #[test]
    #[ignore = "本机端到端：需先关闭设置面板"]
    fn real_open_settings_brings_panel_to_front() {
        use kf_core::openpolicy::OpenDecision;
        let mut env = RealOpenEnv;
        assert!(
            !env.process_exists("KeyFlux.Settings.exe"),
            "先关掉设置面板再跑这条"
        );
        // 🔴 用**绝对路径**：`hosts::open_settings` 里的 `bin\ui\KeyFlux.Settings.exe` 是相对
        //    引擎 cwd（= 部署树 bin/）的；测试进程的 cwd 是 kf-engine/，相对路径找不到文件。
        //    这是测试环境的差异，不是生产缺陷 —— 生产由计划任务以部署树为 cwd 启动。
        let target = r"D:\PortableApps\KeyFlux-compiled\bin\ui\KeyFlux.Settings.exe";
        assert!(
            std::path::Path::new(target).is_file(),
            "找不到面板 exe：{target}（先 make sync-out 部署）"
        );
        let d = kf_core::openpolicy::open_or_activate(&mut env, target, None, None)
            .expect("open_or_activate 不该失败");
        println!("decision={d:?}");
        assert_eq!(
            d,
            OpenDecision::LaunchedBecauseNotRunning,
            "面板没开时应该走启动分支"
        );
        assert!(
            env.process_exists("KeyFlux.Settings.exe"),
            "启动后进程应存在"
        );
    }
    /// 本机端到端验证：设置面板已开着时，`se` 那条路径必须激活而不是新开。
    ///
    /// 手动跑：先启动面板，再 `cargo test real_open_settings -- --ignored --nocapture`
    #[test]
    #[ignore = "本机端到端验证，需先启动设置面板"]
    fn real_open_settings_activates_existing_panel() {
        use kf_core::openpolicy::OpenDecision;
        let mut env = RealOpenEnv;
        assert!(
            env.process_exists("KeyFlux.Settings.exe"),
            "KeyFlux.Settings.exe 没在运行 —— 先启动设置面板"
        );
        let d = kf_core::openpolicy::open_or_activate(
            &mut env,
            r"bin\ui\KeyFlux.Settings.exe",
            None,
            None,
        )
        .expect("open_or_activate 不该失败");
        println!("decision={d:?}");
        assert_eq!(
            d,
            OpenDecision::ActivatedExisting,
            "面板已开着时必须激活，不能新开"
        );
    }

    /// 本机端到端验证：**已开着**的程序，决策必须是「激活」而不是「启动」。
    ///
    /// 依赖外部状态（notepad 要先开着），所以 `#[ignore]`。
    /// 手动跑：先打开记事本，再 `cargo test real_open -- --ignored --nocapture`
    #[test]
    #[ignore = "本机端到端验证，需先手动打开记事本"]
    fn real_open_activates_existing_notepad() {
        use kf_core::openpolicy::OpenDecision;
        let mut env = RealOpenEnv;
        if !env.process_exists("notepad.exe") {
            panic!("notepad.exe 没在运行 —— 先手动打开记事本再跑这条");
        }
        let d = kf_core::openpolicy::open_or_activate(&mut env, "notepad.exe", None, None)
            .expect("open_or_activate 不该失败");
        println!("decision={d:?}");
        assert_eq!(
            d,
            OpenDecision::ActivatedExisting,
            "窗口已存在时必须激活，不能重新启动"
        );
    }
}
