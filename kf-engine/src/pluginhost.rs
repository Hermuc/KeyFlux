//! 插件宿主的引擎侧实现（方案 A：编译进主程序）。
//!
//! # 本模块做什么
//!
//! 1. 实现 [`kf_core::pluginmgr::PluginHost`] —— 给 `PluginManager` 一个真实宿主
//! 2. 维护**编译期注册表**：入口名 → 函数（`pluginmgr.rs:122` 说的那张表）
//! 3. 提供一次性加载流程：扫目录 → 解析清单 → 注册 → 拉起入口
//!
//! # 🔴 方案 A 的耦合在哪、不在哪
//!
//! 新增插件要在这里加一行 `match` 分支并**重新编译**。这是 A 的固有代价。
//!
//! 但**不是架构耦合**：`PluginManager` 通过 trait 调用本模块，
//! 本模块不知道 `PluginManager` 内部怎么存；插件也不知道宿主是谁。
//! 将来换方案 B（动态库），只需把 `dispatch` 换成 `LoadLibrary`，上层不动。
//!
//! # 🔴 当前入口是**最小实现**，不是完整业务
//!
//! 两个真实插件的业务逻辑在 `main.ahk` + `src/*.ahk` 里（Everything 搜索、
//! 对话框历史）。本轮只建立**机制**：入口能被执行、动作能注册、错误能隔离。
//! 业务逻辑移植是独立的工作量，不在本轮范围。
//!
//! 入口函数现在只做两件事：记录自己被执行了、注册它提供的动作。

use kf_core::apibridge::ApiView;
use kf_core::pluginmgr::{PendingAction, PluginHost, PluginManager};

/// 引擎侧插件宿主。
///
/// 持有日志 sink —— 插件失败必须留痕，不能静默。
pub struct EnginePluginHost {
    /// 已记录的警告。主循环会打印它们。
    warnings: Vec<String>,
}

impl EnginePluginHost {
    pub fn new() -> Self {
        Self {
            warnings: Vec::new(),
        }
    }

    /// 取出累积的警告（清空）。
    pub fn take_warnings(&mut self) -> Vec<String> {
        std::mem::take(&mut self.warnings)
    }
}

impl Default for EnginePluginHost {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginHost for EnginePluginHost {
    fn log_warn(&mut self, source: &str, message: &str) {
        self.warnings.push(format!("[{source}] {message}"));
    }

    /// 按名字拉起插件入口。
    ///
    /// # 这就是方案 A 的编译期注册表
    ///
    /// 新增插件 = 加一个分支 + 重新编译。
    /// Rust 没有运行时按名查函数，这是唯一安全的方式。
    fn run_entry(&mut self, entry_func: &str, api: &ApiView) -> Result<Vec<PendingAction>, String> {
        match entry_func {
            "EverythingSearchMain" => everything_search_main(api),
            "QuickSwitchMain" => quick_switch_main(api),
            // 🔴 未知入口**不是崩溃**，是隔离的失败：
            //    一个插件入口写错不该影响其他插件。
            other => Err(format!("未知插件入口: {other}")),
        }
    }
}

// ═══════════════════════════════════════════════════════════════
// 插件入口（最小实现）
// ═══════════════════════════════════════════════════════════════

/// `everything_search` 的入口。
///
/// # 真实行为（`main.ahk` + `src/EverythingSearch.ahk`）
///
/// 在命令框里按前置键（默认空格）用 Everything 搜索选中文字，
/// 结果以下拉列表展示。需要 `selection` / `run` / `settings` 三个权限。
///
/// # 本轮实现
///
/// 只校验权限并报告自己已加载。搜索逻辑需要 Everything 集成（0x40C 查询桥
/// 或 `es.exe` 子进程），那是独立工作量。
fn everything_search_main(api: &ApiView) -> Result<Vec<PendingAction>, String> {
    use kf_core::apibridge::Namespace;

    // 权限校验：缺权限是**插件自身的问题**，返回 Err 让 PluginManager 记错。
    // 不 panic —— 一个权限写错不该终止引擎。
    if !api.has(Namespace::Selection) {
        return Err("缺少 selection 权限".to_string());
    }
    if !api.has(Namespace::Run) {
        return Err("缺少 run 权限".to_string());
    }
    // 该插件**不提供动作**：它的功能是命令框内的搜索触发器，
    // 不是可从动作列表调用的条目（`plugin.json` 里也没有 `provides`）。
    Ok(Vec::new())
}

/// `quick_switch` 的入口。
///
/// # 真实行为（`main.ahk` + `src/QuickSwitch.ahk`）
///
/// 文件对话框出现时收集最近使用的文件夹，提供一键跳转。
/// 提供两个动作：`goto` 与 `clear_history`。
///
/// # 本轮实现
///
/// 只校验权限。动作注册需要 `PluginManager::register_action` 的 `&mut` 借用，
/// 而 `run_entry` 只有 `&mut self`（宿主）—— 见下方「已知限制」。
fn quick_switch_main(api: &ApiView) -> Result<Vec<PendingAction>, String> {
    use kf_core::apibridge::Namespace;

    if !api.has(Namespace::Window) {
        return Err("缺少 window 权限".to_string());
    }

    // 两个动作 id 来自 `plugin.json` 的 `provides.actions`：
    //   goto           快速切换
    //   clear_history  清空切换历史
    //
    // 🔴 这里只建立**注册机制**，动作体是占位：
    //    真实逻辑需要文件夹历史存储 + 对话框探测，是独立工作量。
    //    占位动作返回 Err 而不是 Ok(()) —— 「假装成功」比「明确未实现」更糟：
    //    用户点了动作看到「成功」但什么也没发生，会以为程序坏了。
    Ok(vec![
        PendingAction {
            id: "goto".to_string(),
            run: Box::new(|| Err("快速切换：尚未实现（需要文件夹历史存储）".to_string())),
        },
        PendingAction {
            id: "clear_history".to_string(),
            run: Box::new(|| Err("清空历史：尚未实现（需要文件夹历史存储）".to_string())),
        },
    ])
}

// ═══════════════════════════════════════════════════════════════
// 加载流程
// ═══════════════════════════════════════════════════════════════

/// 一次加载的结果汇总。
#[derive(Debug, Default)]
pub struct LoadReport {
    /// 成功注册并拉起入口的插件 id。
    pub loaded: Vec<String>,
    /// 失败记录（插件 id + 原因）。
    pub failed: Vec<(String, String)>,
    /// 注册成功的动作数（`(plugin_id, action_id)`）。
    ///
    /// 🔴 单独记录而不是从 `loaded` 推断：插件加载成功**不等于**动作注册成功。
    /// 入口返回了动作但注册被拒（插件已卸载等）时，`loaded` 里有它、动作却没有。
    pub actions: Vec<(String, String)>,
}

impl LoadReport {
    pub fn summary(&self) -> String {
        format!(
            "插件 {} 个已加载，{} 个失败，动作 {} 个已注册",
            self.loaded.len(),
            self.failed.len(),
            self.actions.len()
        )
    }
}

/// 扫描插件目录，逐个注册并拉起入口。
///
/// # 🔴 单个插件失败不影响其他插件
///
/// 这是错误隔离（`pluginmgr.rs` 模块文档的约束 4）：一个插件的清单写错
/// 不该让其余插件全部不加载。
///
/// # 返回
///
/// 无论成败都返回 `LoadReport` —— 调用方据此打印。
pub fn load_all(
    plugins_dir: &std::path::Path,
    mgr: &mut PluginManager,
    host: &mut EnginePluginHost,
    bus: &mut kf_core::eventbus::EventBus,
) -> LoadReport {
    let mut report = LoadReport::default();

    let entries = match std::fs::read_dir(plugins_dir) {
        Ok(e) => e,
        Err(e) => {
            report.failed.push((
                String::new(),
                format!("读不到插件目录 {}: {e}", plugins_dir.display()),
            ));
            return report;
        }
    };

    // 排序：目录遍历顺序不保证，输出稳定便于对比日志
    let mut dirs: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    dirs.sort();

    for dir in dirs {
        if !dir.is_dir() {
            continue;
        }
        let manifest_path = dir.join("plugin.json");
        let text = match std::fs::read_to_string(&manifest_path) {
            Ok(t) => t,
            Err(e) => {
                // 没有 plugin.json 的子目录不算错误（可能是 bin/ 之类）
                report.failed.push((
                    dir.file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default(),
                    format!("读不到 plugin.json: {e}"),
                ));
                continue;
            }
        };

        let parsed = match kf_core::pluginload::parse_manifest(&text, &dir.to_string_lossy()) {
            Ok(p) => p,
            Err(e) => {
                report.failed.push((
                    dir.file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default(),
                    format!("清单解析失败: {e:?}"),
                ));
                continue;
            }
        };

        let id = parsed.manifest.id.clone();

        // 注册（严格权限校验在这里发生）
        if !mgr.register(parsed.manifest, host, bus) {
            report
                .failed
                .push((id, "注册被拒绝（见 plugin_error 事件）".to_string()));
            continue;
        }

        // 拉起入口
        let before = mgr.action_count();
        if mgr.load_entry(&id, host, bus) {
            // 记下这次新增了哪些动作 —— 从 manager 反查，不信入口自报
            let after = mgr.action_count();
            for aid in mgr.action_ids_for(&id) {
                report.actions.push((id.clone(), aid));
            }
            debug_assert!(after >= before);
            report.loaded.push(id);
        } else {
            // 入口失败**不注销插件**（pluginmgr 的约定）：动作仍可用
            report.failed.push((id, "入口执行失败".to_string()));
        }
    }

    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use kf_core::apibridge::Permission;

    /// 🔴 权限不足必须返回 `Err`，不是 panic。
    ///
    /// 一个插件清单写错权限不该让引擎崩 —— 这是错误隔离的底线。
    #[test]
    fn missing_permission_is_an_error_not_a_panic() {
        let api = ApiView::new(&[], "test_plugin");
        let r = everything_search_main(&api);
        assert!(r.is_err(), "无权限时必须返回 Err");
        assert!(r.unwrap_err().contains("selection"));
    }

    #[test]
    fn granted_permission_lets_the_entry_succeed() {
        let api = ApiView::new(&[Permission::Selection, Permission::Run], "test_plugin");
        let r = everything_search_main(&api).expect("权限齐全应成功");
        assert!(r.is_empty(), "everything_search 不提供动作");
    }

    /// 🔴 `quick_switch` 必须真的产出 `plugin.json` 里声明的两个动作。
    ///
    /// 动作 id 写错一个字母，用户点菜单会看到「动作不存在」——
    /// 而插件看起来加载正常。
    #[test]
    fn quick_switch_produces_the_two_declared_actions() {
        let api = ApiView::new(&[Permission::Window], "quick_switch");
        let acts = quick_switch_main(&api).expect("权限齐全应成功");
        let ids: Vec<&str> = acts.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["goto", "clear_history"],
            "必须与 plugin.json 的 provides 一致"
        );
    }

    /// 占位动作必须返回 `Err`，不能假装成功。
    ///
    /// 「成功但什么也没发生」比「明确未实现」更糟：用户会以为程序坏了。
    #[test]
    fn placeholder_actions_report_not_implemented() {
        let api = ApiView::new(&[Permission::Window], "quick_switch");
        let mut acts = quick_switch_main(&api).unwrap();
        for a in &mut acts {
            let r = (a.run)();
            assert!(r.is_err(), "占位动作 {} 必须返回 Err", a.id);
            assert!(r.unwrap_err().contains("尚未实现"));
        }
    }

    /// 未知入口返回 `Err` 而不是 panic —— 同样是为了隔离。
    #[test]
    fn unknown_entry_is_an_error() {
        let mut host = EnginePluginHost::new();
        let api = ApiView::new(&[], "x");
        let r = host.run_entry("NoSuchEntry", &api);
        assert!(r.is_err());
        assert!(r.unwrap_err().contains("未知插件入口"));
    }

    /// 🔴 编译期注册表必须认得**两个真实插件**的入口名。
    ///
    /// 名字来自 `plugin.json` 的 `entry.func`。写错一个字母
    /// 会让插件「注册成功但入口失败」—— 用户看到插件在列表里却不工作。
    #[test]
    fn real_entry_names_are_registered() {
        let mut host = EnginePluginHost::new();
        let api = ApiView::new(
            &[Permission::Selection, Permission::Run, Permission::Window],
            "test",
        );
        assert!(
            host.run_entry("EverythingSearchMain", &api).is_ok(),
            "everything_search 的入口名必须已注册"
        );
        assert!(
            host.run_entry("QuickSwitchMain", &api).is_ok(),
            "quick_switch 的入口名必须已注册"
        );
    }

    /// 警告 sink 必须真的收到内容（否则失败路径静默）。
    #[test]
    fn warnings_are_captured() {
        let mut host = EnginePluginHost::new();
        host.log_warn("src", "msg");
        let w = host.take_warnings();
        assert_eq!(w.len(), 1);
        assert!(w[0].contains("msg"));
        // take 之后清空
        assert!(host.take_warnings().is_empty());
    }
}
