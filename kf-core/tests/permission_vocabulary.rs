//! 权限词表端到端：新增的 `paths` 能通过真实 register 链路，词表外仍被拒。
//!
//! # 为什么要有集成测试
//!
//! 单元测试只验证 `Permission::parse` 认识 "paths"。但从清单字符串到
//! `PluginManager::register` 之间还有解析、校验、错误上报几层 ——
//! 任何一层漏了，插件声明 paths 仍会被静默丢弃。
//!
//! 第二条测试（词表外仍被拒）是**负向对照**：没有它，把校验改成
//! 「永远通过」也能让第一条绿。

use kf_core::apibridge::ApiView;
use kf_core::eventbus::EventBus;
use kf_core::pluginmgr::{PendingAction, PluginEntry, PluginHost, PluginManager, PluginManifest};

struct FakeHost;

impl PluginHost for FakeHost {
    fn log_warn(&mut self, _source: &str, _message: &str) {}

    fn run_entry(
        &mut self,
        _entry: &PluginEntry,
        _api: &ApiView,
    ) -> Result<Vec<PendingAction>, String> {
        Ok(Vec::new())
    }
}

fn manifest_with(perms: &[&str]) -> PluginManifest {
    PluginManifest {
        id: "t".into(),
        entry: Some(PluginEntry::default()),
        permissions: perms.iter().map(|s| s.to_string()).collect(),
        http_hosts: Vec::new(),
        action_keywords: Vec::new(),
    }
}

#[test]
fn paths_permission_is_accepted_by_register() {
    let mut pm = PluginManager::new();
    let mut host = FakeHost;
    let mut bus = EventBus::new();

    assert!(
        pm.register(manifest_with(&["paths"]), &mut host, &mut bus),
        "带 paths 权限的清单应通过 register"
    );

    let got = pm.get("t").unwrap().permissions();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].as_str(), "paths");
}

#[test]
fn unknown_permission_still_rejected() {
    let mut pm = PluginManager::new();
    let mut host = FakeHost;
    let mut bus = EventBus::new();

    assert!(
        !pm.register(manifest_with(&["admin"]), &mut host, &mut bus),
        "词表外权限应被拒绝（确认 paths 是加进词表，不是放宽了校验）"
    );
}
