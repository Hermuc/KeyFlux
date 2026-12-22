//! misc —— `Shell::update` 的 杂项: 提示条 / 自定义热键消息处理臂 (自 app.rs 逐字迁移, 2026-10-07)。
//!
//! 2026-10-08 批 W3b：**纯臂逻辑**抽为本文件的 `fn`（测试经子模块直测），
//! `handle_misc` 变薄壳。例外（不可脱离窗口测试，保持原样）：`Notice-Ok`
//! （`schedule_notice_clear` 含 `spawn_background` + sleep）。

use super::super::*;
use crate::models::ProtocolStatus;

impl Shell {
    /// `misc` 域消息处理 (由 `update` 转发)。
    pub(in crate::app) fn handle_misc(
        &mut self,
        message: Message,
        context: &ComponentContext<Self>,
    ) {
        match message {
            Message::ClearNotice => self.clear_notice(),
            // 保存成功/失败都**停留在当前页**（旧版失败走模态弹窗、现场保留；此处以
            // 红色页脚提示等价承载），不再把用户踢到全页错误态。
            Message::Notice(result) => match result {
                Ok(text) => {
                    self.notice_error = false;
                    self.notice = Some(text);
                    self.schedule_notice_clear(context);
                }
                Err(reason) => self.notice_show_error(reason),
            },
            // ------------------------------------------------------------- 选中动作页
            Message::CustomHotkeyEdit(row) => self.custom_hotkey_edit(row),
            Message::CustomHotkeyEditClose => self.custom_hotkey_edit_close(),
            // ---------------------------------------------------------- 引擎可观测性
            Message::OpenEngineLog => self.open_engine_log(),
            // ---------------------------------------------------------- B 站协议关联
            Message::BilibiliProtocolRefresh => self.bilibili_protocol_refresh(context),
            Message::BilibiliProtocolLoaded(result) => self.bilibili_protocol_loaded(result),
            Message::BilibiliProtocolRegister => self.bilibili_protocol_register(context),
            Message::BilibiliProtocolUnregister => self.bilibili_protocol_unregister(context),
            Message::BilibiliProtocolDone(result) => self.bilibili_protocol_done(result, context),
            _ => {}
        }
    }

    // ------------------------------------------------------- 抽取的纯逻辑（可测）

    /// 错误提示条**不被自动清除**（红色常驻，用户须自行关闭）；仅普通提示可清。
    fn clear_notice(&mut self) {
        if !self.notice_error {
            self.notice = None;
        }
    }

    /// 错误分支：红条常驻（不走 2 秒自动清除）。
    fn notice_show_error(&mut self, reason: String) {
        self.notice_error = true;
        self.notice = Some(reason);
    }

    /// 编辑目标切换为 keymap id=1 的第 row 行（current_keymap_id 的 override）。
    fn custom_hotkey_edit(&mut self, row: usize) {
        let hotkey = self
            .config
            .as_ref()
            .and_then(|config| config.keymaps.iter().find(|km| km.id == 1))
            .and_then(|keymap| keymap.hotkeys.keys().nth(row).cloned());
        let Some(hotkey) = hotkey else {
            return;
        };
        self.hotkey_editor_row = Some(row);
        self.selected_hotkey = Some(hotkey);
        self.window_group_id = 0;
    }

    fn custom_hotkey_edit_close(&mut self) {
        self.hotkey_editor_row = None;
        self.selected_hotkey = None;
    }

    /// 「查看引擎日志」：解析部署树的 `logs/engine_error.log` 并用系统默认程序打开。
    /// 文件不存在时给一条**带期望路径**的红条（可操作性 —— 而不是点了没反应）。
    fn open_engine_log(&mut self) {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(std::path::Path::to_path_buf))
            .unwrap_or_default();
        let cwd = std::env::current_dir().unwrap_or_default();
        let (path, exists) = resolve_engine_log(&exe_dir, &cwd);
        if exists {
            let _ = platform::shell::open_path(&path);
            return;
        }
        self.notice_show_error(i18n::t_fmt("2602", &[&path.to_string_lossy()]));
    }

    // ---------------------------------------------------------- B 站协议关联

    /// 刷新 B 站链接（`bilibili://`）协议关联状态。
    pub(in crate::app) fn bilibili_protocol_refresh(&mut self, context: &ComponentContext<Self>) {
        if self.bilibili_protocol_loading {
            return;
        }
        let Some(port) = self.port else {
            self.bilibili_protocol_loading = false;
            self.notice_show_error("未连接后端，无法检测 B 站链接关联".to_string());
            return;
        };
        self.bilibili_protocol_loading = true;
        let _ = context.spawn_background(move |_token| {
            let api = crate::services::transport::new_settings_api(port);
            let response = api.get_bilibili_protocol();
            Message::BilibiliProtocolLoaded(protocol_result(response))
        });
    }

    /// 协议关联状态加载完成：成功写入快照，失败给红条但保留旧快照。
    fn bilibili_protocol_loaded(&mut self, result: Result<ProtocolStatus, String>) {
        self.bilibili_protocol_loading = false;
        match result {
            Ok(status) => self.bilibili_protocol = Some(status),
            Err(error) => self.notice_show_error(format!("获取 B 站链接关联状态失败：{error}")),
        }
    }

    /// 把本机 PiliPlus 关联为 `bilibili://` 协议处理器。
    fn bilibili_protocol_register(&mut self, context: &ComponentContext<Self>) {
        if self.bilibili_protocol_loading {
            return;
        }
        let Some(port) = self.port else {
            self.bilibili_protocol_loading = false;
            self.notice_show_error("未连接后端，无法关联 B 站链接".to_string());
            return;
        };
        self.bilibili_protocol_loading = true;
        let _ = context.spawn_background(move |_token| {
            let api = crate::services::transport::new_settings_api(port);
            let response = api.register_bilibili_protocol();
            Message::BilibiliProtocolDone(protocol_result(response))
        });
    }

    /// 取消 `bilibili://` 协议关联。
    fn bilibili_protocol_unregister(&mut self, context: &ComponentContext<Self>) {
        if self.bilibili_protocol_loading {
            return;
        }
        let Some(port) = self.port else {
            self.bilibili_protocol_loading = false;
            self.notice_show_error("未连接后端，无法取消 B 站链接关联".to_string());
            return;
        };
        self.bilibili_protocol_loading = true;
        let _ = context.spawn_background(move |_token| {
            let api = crate::services::transport::new_settings_api(port);
            let response = api.unregister_bilibili_protocol();
            Message::BilibiliProtocolDone(protocol_result(response))
        });
    }

    /// 协议关联 / 取消关联完成：刷新快照并给出结果提示。
    fn bilibili_protocol_done(
        &mut self,
        result: Result<ProtocolStatus, String>,
        context: &ComponentContext<Self>,
    ) {
        self.bilibili_protocol_loading = false;
        match result {
            Ok(status) => {
                let message = if status.registered && status.is_pili_plus {
                    "已关联 PiliPlus".to_string()
                } else if status.registered {
                    "当前 bilibili:// 关联指向其它程序".to_string()
                } else {
                    "已取消关联".to_string()
                };
                self.bilibili_protocol = Some(status);
                self.notice_error = false;
                self.notice = Some(message);
                self.schedule_notice_clear(context);
            }
            Err(error) => self.notice_show_error(format!("B 站链接关联操作失败：{error}")),
        }
    }
}

/// `ApiResponse<ProtocolStatus>` → 结果：成功取强类型值，失败优先取后端 `message`。
fn protocol_result(
    response: crate::services::api::ApiResponse<ProtocolStatus>,
) -> Result<ProtocolStatus, String> {
    let success = response.success;
    let status_code = response.status;
    match response.value {
        Some(status) if success => Ok(status),
        _ => Err(response
            .error_message
            .unwrap_or_else(|| format!("HTTP {status_code}"))),
    }
}

/// 引擎错误日志路径解析（纯函数，可测）。面板 exe 位于 `<root>/bin/ui`（部署契约），
/// 引擎工作目录 = `<root>`，日志 = `<root>/logs/engine_error.log`。依序试三个候选，
/// 返回（首个存在的路径, 是否存在）；都不存在时返回**首个候选**（供提示里给出期望路径）。
fn resolve_engine_log(
    exe_dir: &std::path::Path,
    cwd: &std::path::Path,
) -> (std::path::PathBuf, bool) {
    let candidates = [
        exe_dir
            .join("..")
            .join("..")
            .join("logs")
            .join("engine_error.log"),
        cwd.join("..").join("logs").join("engine_error.log"),
        cwd.join("logs").join("engine_error.log"),
    ];
    if let Some(found) = candidates.iter().find(|path| path.is_file()) {
        return (found.clone(), true);
    }
    (candidates[0].clone(), false)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 错误提示条是**常驻**的：ClearNotice 不得清掉红色提示（防「报错一闪而过」）；
    /// 普通提示才可清。
    #[test]
    fn clear_notice_only_when_not_error() {
        let mut shell = Shell {
            notice: Some("错误信息".to_string()),
            notice_error: true,
            ..Shell::default()
        };
        shell.clear_notice();
        assert!(shell.notice.is_some(), "错误提示不得被 ClearNotice 清除");

        shell.notice_error = false;
        shell.clear_notice();
        assert!(shell.notice.is_none(), "普通提示应可被清除");
    }

    /// 错误分支置红条；Ok 分支置非红（Ok 的自动清除属 spawn 侧，不在本测试范围）。
    #[test]
    fn notice_error_branch_sets_sticky_notice() {
        let mut shell = Shell::default();
        shell.notice_show_error("保存失败".to_string());
        assert!(shell.notice_error);
        assert_eq!(shell.notice.as_deref(), Some("保存失败"));
    }

    /// 自定义热键编辑 = 按 row 取 keymap id=1 的第 row 个热键名 + 重置窗口分组；
    /// 越界 row 必须 no-op；Close 清编辑态。
    #[test]
    fn custom_hotkey_edit_maps_row_and_close_clears() {
        let keymap = crate::models::config::Keymap {
            id: 1,
            hotkeys: [
                ("*a".to_string(), Vec::new()),
                ("*b".to_string(), Vec::new()),
            ]
            .into_iter()
            .collect(),
            ..Default::default()
        };
        let config = crate::models::config::Config {
            keymaps: vec![keymap],
            ..Default::default()
        };
        let mut shell = Shell {
            config: Some(config),
            ..Shell::default()
        };

        shell.custom_hotkey_edit(1);
        assert_eq!(shell.hotkey_editor_row, Some(1));
        assert_eq!(shell.selected_hotkey.as_deref(), Some("*b"));
        assert_eq!(shell.window_group_id, 0);

        shell.custom_hotkey_edit_close();
        assert!(shell.hotkey_editor_row.is_none());
        assert!(shell.selected_hotkey.is_none());

        // 越界 row：no-op（不得打开编辑器）
        shell.custom_hotkey_edit(99);
        assert!(shell.hotkey_editor_row.is_none());
    }

    /// 引擎日志路径解析：都不存在时给出**首个候选**（面板 exe 上两级 + logs）且 exists=false
    /// —— 提示里必须有期望路径，否则用户不知道去哪找。
    #[test]
    fn resolve_engine_log_falls_back_to_first_candidate() {
        // 用本次进程专属的临时路径（保证不存在），不依赖宿主机的某个目录
        let root = std::env::temp_dir().join(format!("kf-no-such-root-{}", std::process::id()));
        assert!(!root.exists(), "前提：临时根目录不应存在");
        let exe_dir = root.join("bin").join("ui");
        let cwd = root.join("bin");
        let (path, exists) = resolve_engine_log(&exe_dir, &cwd);
        assert!(!exists, "临时路径不存在，应报告不存在");
        let normalized = path.to_string_lossy().replace('\\', "/");
        assert!(
            normalized.ends_with("logs/engine_error.log"),
            "回退路径应指向 logs/engine_error.log，实际: {normalized}"
        );
        assert!(
            normalized.contains("bin/ui/../../logs"),
            "回退 = 首个候选（面板 exe 上两级），实际: {normalized}"
        );
    }

    fn protocol_status(registered: bool, is_pili_plus: bool) -> ProtocolStatus {
        ProtocolStatus {
            registered,
            command: "cmd".to_string(),
            exe: "exe".to_string(),
            is_pili_plus,
            piliplus_exe: "piliplus.exe".to_string(),
        }
    }

    /// Loaded(Ok)：写入快照并清 loading。
    #[test]
    fn bilibili_protocol_loaded_ok_updates_status() {
        let status = protocol_status(true, true);
        let mut shell = Shell {
            bilibili_protocol_loading: true,
            ..Shell::default()
        };
        shell.bilibili_protocol_loaded(Ok(status.clone()));
        assert!(!shell.bilibili_protocol_loading);
        assert_eq!(shell.bilibili_protocol, Some(status));
    }

    /// Loaded(Err)：置红条且保留原有快照。
    #[test]
    fn bilibili_protocol_loaded_err_keeps_status() {
        let previous = protocol_status(true, false);
        let mut shell = Shell {
            bilibili_protocol: Some(previous.clone()),
            bilibili_protocol_loading: true,
            ..Shell::default()
        };
        shell.bilibili_protocol_loaded(Err("boom".to_string()));
        assert!(!shell.bilibili_protocol_loading);
        assert!(shell.notice_error);
        assert_eq!(shell.bilibili_protocol, Some(previous));
        assert!(
            shell
                .notice
                .as_deref()
                .is_some_and(|text| text.contains("boom"))
        );
    }

    /// Done(Ok)：更新快照并显示非错误提示（自动清除任务仅入队，不阻塞）。
    #[test]
    fn bilibili_protocol_done_ok_updates_status_and_notice() {
        let context: ComponentContext<Shell> = ComponentContext::default();
        let status = protocol_status(true, true);
        let mut shell = Shell {
            bilibili_protocol_loading: true,
            notice_error: true,
            notice: Some("旧错误".to_string()),
            ..Shell::default()
        };
        shell.bilibili_protocol_done(Ok(status.clone()), &context);
        assert!(!shell.bilibili_protocol_loading);
        assert_eq!(shell.bilibili_protocol, Some(status));
        assert!(!shell.notice_error);
        assert_eq!(shell.notice.as_deref(), Some("已关联 PiliPlus"));
    }

    /// Done(Ok) 且取消后仍关联到其它程序：提示“指向其它程序”，不谎称仍关联 PiliPlus。
    #[test]
    fn bilibili_protocol_done_reports_other_program_when_still_registered() {
        let context: ComponentContext<Shell> = ComponentContext::default();
        let status = protocol_status(true, false);
        let mut shell = Shell {
            bilibili_protocol_loading: true,
            ..Shell::default()
        };
        shell.bilibili_protocol_done(Ok(status.clone()), &context);
        assert_eq!(shell.bilibili_protocol, Some(status));
        assert!(!shell.notice_error);
        assert_eq!(
            shell.notice.as_deref(),
            Some("当前 bilibili:// 关联指向其它程序")
        );
    }

    /// Done(Ok) 且已完全取消：显示“已取消关联”。
    #[test]
    fn bilibili_protocol_done_reports_unregistered() {
        let context: ComponentContext<Shell> = ComponentContext::default();
        let status = protocol_status(false, false);
        let mut shell = Shell {
            bilibili_protocol_loading: true,
            ..Shell::default()
        };
        shell.bilibili_protocol_done(Ok(status.clone()), &context);
        assert_eq!(shell.bilibili_protocol, Some(status));
        assert!(!shell.notice_error);
        assert_eq!(shell.notice.as_deref(), Some("已取消关联"));
    }

    /// Done(Err)：置红条并保留原快照。
    #[test]
    fn bilibili_protocol_done_err_sets_error_notice() {
        let context: ComponentContext<Shell> = ComponentContext::default();
        let mut shell = Shell {
            bilibili_protocol_loading: true,
            ..Shell::default()
        };
        shell.bilibili_protocol_done(Err("failed".to_string()), &context);
        assert!(!shell.bilibili_protocol_loading);
        assert!(shell.notice_error);
        assert!(
            shell
                .notice
                .as_deref()
                .is_some_and(|text| text.contains("failed"))
        );
    }
}
