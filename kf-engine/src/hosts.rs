//! 表达式求值与引擎状态的真实宿实现。
//!
//! # 这里放什么
//!
//! `kf-core` 定义了一组 trait（`Host` / `FolderResolver` / `EngineHost`），
//! 把"读文件系统""弹菜单""挂起引擎"这些副作用留给上层实现。本模块就是
//! 那份**接真实 Windows 的实现**。
//!
//! 从 `main.rs` 移出的理由：`main` 是入口与装配，不该同时承载一整组 trait 实现。
//! 移出后 `main.rs` 只剩"接线"，而"这一层怎么做的"在这里。

use kf_core::actionplan::ActionPlan;
use kf_core::config::legacy::LegacyConfig;
use kf_core::expr::{EvalError, Host, Value};
use kf_core::platform::{FolderResolver, KnownFolder};

/// 接真实 Windows 的表达式求值宿主。
pub(crate) struct RealHost {
    working_dir: std::path::PathBuf,
    folders: Box<dyn FolderResolver>,
}

impl RealHost {
    pub(crate) fn new() -> Self {
        #[cfg(windows)]
        let folders: Box<dyn FolderResolver> = Box::new(kf_core::platform::WinFolderResolver);
        #[cfg(not(windows))]
        let folders: Box<dyn FolderResolver> = Box::new(NoopFolders);
        Self {
            working_dir: std::env::current_dir().unwrap_or_default(),
            folders,
        }
    }
}

#[cfg(not(windows))]
pub(crate) struct NoopFolders;
#[cfg(not(windows))]
impl FolderResolver for NoopFolders {
    fn resolve(&self, _f: KnownFolder) -> Option<std::path::PathBuf> {
        None
    }
}

impl Host for RealHost {
    fn builtin_var(&self, name: &str) -> Option<String> {
        match name {
            "A_WorkingDir" => Some(self.working_dir.to_string_lossy().into_owned()),
            "A_Desktop" => self
                .folders
                .resolve(KnownFolder::Desktop)
                .map(|p| p.to_string_lossy().into_owned()),
            "A_MyDocuments" => self
                .folders
                .resolve(KnownFolder::Documents)
                .map(|p| p.to_string_lossy().into_owned()),
            // 时间类：用 Win32 GetLocalTime（chrono 不在依赖里）
            "A_YYYY" | "A_MM" | "A_DD" | "A_Hour" | "A_Min" => {
                let st = local_time();
                Some(match name {
                    "A_YYYY" => format!("{:04}", st.0),
                    "A_MM" => format!("{:02}", st.1),
                    "A_DD" => format!("{:02}", st.2),
                    "A_Hour" => format!("{:02}", st.3),
                    _ => format!("{:02}", st.4),
                })
            }
            _ => None,
        }
    }

    fn call(&self, name: &str, args: &[Value]) -> Result<Value, EvalError> {
        // 这两个是 TypeID 8 的 ahkCode 里用到的宿主函数。
        // 阶段 2 只**记录**调用，真正执行留给后续动作实现。
        match name {
            "CenterAndResizeWindow" => {
                println!("    [host] CenterAndResizeWindow({args:?})");
                Ok(Value::Str(String::new()))
            }
            "ProcessExistSendKeyOrRun" => {
                println!("    [host] ProcessExistSendKeyOrRun({args:?})");
                Ok(Value::Str(String::new()))
            }
            _ => Err(EvalError::UnknownFunc(name.to_string())),
        }
    }
}

/// 本地时间 (年, 月, 日, 时, 分)。
#[cfg(windows)]
pub(crate) fn local_time() -> (u16, u16, u16, u16, u16) {
    let st = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    (st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute)
}

#[cfg(not(windows))]
pub(crate) fn local_time() -> (u16, u16, u16, u16, u16) {
    (1970, 1, 1, 0, 0)
}

/// 执行单个动作（受控验证）。
/// 免疫挂起的动作 id 集合（启动时算好）。
///
/// 🔴 必须在启动时预计算：钩子回调里不能遍历配置（那会拖慢回调，
///    Windows 会因超时卸载钩子）。
pub(crate) static SUSPEND_IMMUNE: std::sync::OnceLock<std::collections::HashSet<String>> =
    std::sync::OnceLock::new();

/// 计算并登记免疫挂起的动作 id。
pub(crate) fn register_suspend_immune(cfg: &LegacyConfig) {
    let host = RealHost::new();
    let mut set = std::collections::HashSet::new();
    for (km, key, act) in cfg.all_actions() {
        if let Ok(ActionPlan::Keyflux { action }) = ActionPlan::from_legacy(act, &host) {
            if action.immune_to_suspend() {
                set.insert(kf_core::binding::make_action_id(&km.name, key));
            }
        }
    }
    if !set.is_empty() {
        println!("  挂起免疫动作: {}", set.len());
    }
    let _ = SUSPEND_IMMUNE.set(set);
}

/// 该动作 id 是否免疫挂起。
pub(crate) fn is_suspend_immune(action_id: &str) -> bool {
    SUSPEND_IMMUNE
        .get()
        .map(|s| s.contains(action_id))
        .unwrap_or(false)
}

/// 锁定模式下仍可用的动作 id 集合（启动时算好）。
///
/// 🔴 与 `SUSPEND_IMMUNE` 同款理由：钩子回调里不能遍历配置。
///
/// 锁定后模式表不再响应子热键（`KeymapManager.ahk:105`），但**锁定键自身
/// 必须仍可响应** —— 否则用户锁上就再也解不开，只能杀进程。
pub(crate) static LOCK_IMMUNE: std::sync::OnceLock<std::collections::HashSet<String>> =
    std::sync::OnceLock::new();

/// 计算并登记锁定模式下仍可用的动作 id。
///
/// 只放行 `ToggleLock`（解锁）与 `Reload`（配置改坏了还能救回来）。
/// 不放行 `Exit`：锁定时误按退出会让人以为程序崩了。
pub(crate) fn register_lock_immune(cfg: &LegacyConfig) {
    let host = RealHost::new();
    let mut set = std::collections::HashSet::new();
    for (km, key, act) in cfg.all_actions() {
        if let Ok(ActionPlan::Keyflux { action }) = ActionPlan::from_legacy(act, &host) {
            if action.immune_to_lock() {
                set.insert(kf_core::binding::make_action_id(&km.name, key));
            }
        }
    }
    let _ = LOCK_IMMUNE.set(set);
}

/// 该动作在锁定时是否仍可执行。
pub(crate) fn is_lock_immune(action_id: &str) -> bool {
    LOCK_IMMUNE
        .get()
        .map(|s| s.contains(action_id))
        .unwrap_or(false)
}

// ───────────────────── 引擎状态（EngineHost）─────────────────────

/// 全局挂起标志。
///
/// 🔴 挂起时钩子必须**只放行免疫动作**，否则用户按什么都没反应、也没法解除挂起。
pub(crate) static SUSPENDED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 锁定模式标志：模式表不再响应子热键。
pub(crate) static LOCKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 请求重载配置（主循环看到就重建模式表）。
pub(crate) static RELOAD_REQUESTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 请求退出（动作线程设置，主循环收尾）。
pub static REQUEST_EXIT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 真实引擎状态。
pub struct RealEngineHost;

impl kf_core::enginehost::EngineHost for RealEngineHost {
    fn toggle_suspend(&mut self) -> bool {
        use std::sync::atomic::Ordering;
        let now = !SUSPENDED.load(Ordering::SeqCst);
        SUSPENDED.store(now, Ordering::SeqCst);
        println!(
            "  {} KeyFlux",
            if now {
                "⏸ 已挂起"
            } else {
                "▶ 已恢复"
            }
        );
        now
    }

    fn is_suspended(&self) -> bool {
        SUSPENDED.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn reload(&mut self) -> kf_core::enginehost::EngineOutcome {
        RELOAD_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
        println!("  ↻ 请求重载配置");
        kf_core::enginehost::EngineOutcome::ShouldReload
    }

    fn exit(&mut self) -> kf_core::enginehost::EngineOutcome {
        println!("  ⏻ 请求退出");
        kf_core::enginehost::EngineOutcome::ShouldExit
    }

    fn open_settings(&mut self) -> Result<(), String> {
        // AHK 的 KeyFluxOpenSettings 是 Run(bin\ui\KeyFlux.Settings.exe)。
        // 路径相对引擎工作目录，与 AHK 一致。
        crate::winexec::shell_execute("bin\\ui\\KeyFlux.Settings.exe", None)
    }

    fn toggle_lock(&mut self) -> bool {
        use std::sync::atomic::Ordering;
        let now = !LOCKED.load(Ordering::SeqCst);
        LOCKED.store(now, Ordering::SeqCst);
        println!(
            "  {} 模式锁定",
            if now {
                "🔒 已锁定"
            } else {
                "🔓 已解锁"
            }
        );
        now
    }
}

/// 当前是否挂起（供钩子判定使用）。
pub(crate) fn is_suspended() -> bool {
    SUSPENDED.load(std::sync::atomic::Ordering::SeqCst)
}

/// 当前是否锁定模式表。
pub(crate) fn is_locked() -> bool {
    LOCKED.load(std::sync::atomic::Ordering::SeqCst)
}

/// 是否有人请求重载。
pub(crate) fn take_reload_request() -> bool {
    RELOAD_REQUESTED.swap(false, std::sync::atomic::Ordering::SeqCst)
}
