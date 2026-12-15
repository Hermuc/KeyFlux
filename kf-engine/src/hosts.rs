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

// ───────────────────── 引擎状态（EngineHost）─────────────────────

/// 全局挂起标志。
///
/// 🔴 挂起时钩子必须**只放行免疫动作**，否则用户按什么都没反应、也没法解除挂起。
pub(crate) static SUSPENDED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 锁定模式标志。
///
/// # 🔴 它**不影响**子热键（HK-01，2026-11-29 审计）
///
/// 旧注释写「模式表不再响应子热键」，那是误读 AHK。AHK 锁定后
/// `Activate` 仍执行 `keymap.Wait()`（`KeymapManager.ahk:88` 在 `if` 之外），
/// 子热键照常生效 —— `_lockOrUnlock` 的注释直接给了例子：
/// 「锁住后直接执行热键……比如先锁住 Caps 然后直接按 E」。
///
/// 所以这个标志只表示「用户按过 ToggleLock，当前处于锁定态」，
/// 用于显示/日志/`immune_to_suspend` 那类「锁定态下额外放行」的判断。
/// **不要**再拿它去拦热键。
pub(crate) static LOCKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 请求重载配置（主循环看到就重建模式表）。
pub(crate) static RELOAD_REQUESTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 请求退出（动作线程设置，主循环收尾）。
pub static REQUEST_EXIT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 真实引擎状态。
pub struct RealEngineHost;

impl kf_core::enginehost::EngineHost for RealEngineHost {
    /// 暂停 / 恢复热键。
    ///
    /// # 🔴 必须同时改托盘图标（2026-12-03）
    ///
    /// 此前这里只翻 `SUSPENDED` 原子量，**不换托盘图标** ——
    /// 用热键 `!+'` 暂停时，用户看不出任何变化（引擎是 GUI 子系统，
    /// `println!` 那行根本看不到）。用户报「希望暂停时托盘图标变灰」。
    ///
    /// 托盘菜单那条路径（`main.rs` 的 `TrayCommand::TogglePause`）早就会换，
    /// 两条路径因此**行为不一致**：菜单暂停图标变灰，热键暂停不变。
    ///
    /// 现在两条都走这里：状态 + 图标一起改，不会再漂移。
    ///
    /// # 为什么还留着 `SUSPENDED`
    ///
    /// 它与 `tray::PAUSED` 是**两个不同语义**：
    ///
    /// | 状态 | 语义 | 谁读 |
    /// |---|---|---|
    /// | `SUSPENDED` | 热键逻辑挂起（只放行免疫动作） | 钩子里的 `is_suspended()` |
    /// | `tray::PAUSED` | 托盘 UI 状态（勾选 + 提示文字） | 托盘菜单 |
    ///
    /// 托盘菜单暂停时还会把 `INTERCEPT` 置 false（整个钩子放行），
    /// 热键暂停则保留拦截、只放行免疫动作 —— 两者降级程度不同，
    /// 但**用户可见效果都是「热键失效」**，所以图标应当一致。
    fn toggle_suspend(&mut self) -> bool {
        use std::sync::atomic::Ordering;
        let now = !SUSPENDED.load(Ordering::SeqCst);
        SUSPENDED.store(now, Ordering::SeqCst);

        // 图标与提示文字跟着走，让状态看得见。
        crate::tray::set_paused(now);
        if !crate::tray::set_icon_by_file(if now { "logo2.ico" } else { "logo.ico" }) {
            kf_log::try_log_owned(
                kf_log::Level::Warn,
                module_path!(),
                "  ! 托盘图标切换失败（图标文件缺失？）".to_string(),
            );
        }

        kf_log::try_log_owned(
            kf_log::Level::Info,
            module_path!(),
            format!(
                "  {} KeyFlux",
                if now {
                    "⏸ 已挂起"
                } else {
                    "▶ 已恢复"
                }
            ),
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
        //
        // 🔴 2026-12-13 修：面板已经开着时必须**激活**它，不能再开一个。
        //    用户实测「大多数程序都能切窗口，只有 se 会打开新的设置面板」——
        //    因为这条命令走的是内建 `KeyFluxAction::OpenSettings`，直接 ShellExecute，
        //    没经过 `openpolicy`（此前只接了命令框应用搜索那条路）。
        let mut env = crate::openenv::RealOpenEnv;
        kf_core::openpolicy::open_or_activate(&mut env, "bin\\ui\\KeyFlux.Settings.exe", None, None)
            .map(|_| ())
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

/// 「当前前台窗口在排除组里」标志（HK-06）。
///
/// # 为什么是原子量而不是每次现算
///
/// 判定发生在**钩子回调**里。算一次需要 `GetForegroundWindow` +
/// `GetWindowTextW` + `GetClassNameW` + `OpenProcess`/`QueryFullProcessImageNameW`
/// 四次系统调用 —— 在每次按键的回调里做有 `LowLevelHooksTimeout`（约 300ms）
/// 风险，超时后系统会**卸载钩子**（表现为「按键突然全部失效」）。
///
/// 所以由主循环定时采集、写进这个原子量，钩子只做一次原子读。
///
/// # 语义
///
/// `true` = 焦点在 `options.windowGroups` 里 `id == -1`（🚫 Exclude）组的窗口上
/// ⇒ KeyFlux 的所有热键失效（对应 AHK `KeymapManager.GlobalKeymap.DisabledAt`）。
pub(crate) static EXCLUDED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 当前是否处于「被排除的窗口」中（供钩子判定使用）。
pub(crate) fn is_excluded() -> bool {
    EXCLUDED.load(std::sync::atomic::Ordering::SeqCst)
}

/// 最近一次采集到的前台窗口信息（HK-07 的窗口守卫用）。
///
/// # 为什么用 `RwLock` 而不是原子量
///
/// 守卫判定需要 `title`/`class`/`exe` 三个字符串，无法塞进原子量。
///
/// # 🔴 为什么这个锁是安全的
///
/// 1. **写极少**：主循环每 250ms 写一次。
/// 2. **读也极少**：只有**带守卫的绑定**才读（`HotkeyGuard::allows` 在
///    `is_unguarded()` 时直接返回，不碰窗口）。
///    实测生产配置 248 条绑定里**有守卫的是 0 条**，所以钩子热路径
///    当前根本不会走到这里。
/// 3. **临界区极短**：一次 `Option<WindowInfo>` 的克隆，无 IO、无分配放大。
///
/// 即便如此，读失败（锁中毒）也**不能 panic** —— 钩子回调 panic 会让
/// 整个引擎失去响应。所以用 `unwrap_or(None)`。
static CURRENT_WINDOW: std::sync::RwLock<Option<kf_core::WindowInfo>> =
    std::sync::RwLock::new(None);

/// 主循环调用：更新缓存的前台窗口信息。
pub(crate) fn set_current_window(info: Option<kf_core::WindowInfo>) {
    if let Ok(mut w) = CURRENT_WINDOW.write() {
        *w = info;
    }
}

/// 钩子调用：取缓存的前台窗口信息。
///
/// 锁中毒时返回 `None`（有守卫的绑定被拦下，无守卫的照常通过）——
/// 绝不 panic。
pub(crate) fn current_window() -> Option<kf_core::WindowInfo> {
    CURRENT_WINDOW.read().ok().and_then(|g| g.clone())
}

// 🔴 HK-01：`is_locked()` 已删除 —— 它唯一的调用点是钩子里「锁定后拦截子热键」
//    那段逻辑，而那段逻辑本身是误读 AHK（见 `LOCKED` 的文档）。
//    保留它只会诱使后来者再写一遍同样的错误拦截。

/// 是否有人请求重载。
pub(crate) fn take_reload_request() -> bool {
    RELOAD_REQUESTED.swap(false, std::sync::atomic::Ordering::SeqCst)
}
