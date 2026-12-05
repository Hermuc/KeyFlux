//! 插件 API 权限门控（`bin/lib/plugins/APIBridge.ahk`，`CONTRACTS.md §3.7`）。
//!
//! # 这个模块是安全边界
//!
//! 插件由用户或第三方提供，**不可信**。它们通过一个 API 视图访问引擎能力，
//! 而本模块决定「这个插件到底能碰什么」。
//!
//! 判断错了的后果不是崩溃，是**静默越权** —— 一个只申请了 `window` 权限的插件
//! 偷偷读了用户剪贴板，而没有任何地方会报错。
//!
//! # 权限 → 命名空间映射（`APIBridge.ahk:21-28`）
//!
//! | 权限 | 授予的命名空间 | 理由 |
//! |---|---|---|
//! | `selection` | `selection` | |
//! | `clipboard` | `selection` | 🔴 文件清单经剪贴板 CF_HDROP 取得，同族归并 |
//! | `window` | `window` | |
//! | `run` | `run` + `send` | 🔴 自动化发送是运行类动作的配套能力 |
//! | `settings` | `config` | 权限名与命名空间名不同 |
//! | `events` | `events` | |
//! | `paths` | `paths` | 🔴 只读白名单文件访问（书签等），与 `selection` **刻意分开** |
//!
//! 注意三个不直观的地方：
//!
//! 1. **`clipboard` 不产生 `clipboard` 命名空间**，而是并入 `selection`
//! 2. **`run` 一次授予两个命名空间**（`run` 和 `send`）
//! 3. **`settings` 对应 `config` 命名空间**，名字不一致
//! 4. **`paths` 与 `selection` 不合并**，尽管两者都读用户数据 ——
//!    见下方「为什么 paths 要独立」
//!
//! 这三条都是映射表的设计，不是笔误。任何一条写错，插件就会拿到它没申请的权限
//! 或者拿不到它申请的权限。
//!
//! # 为什么 `paths` 要独立，不和 `selection` 合并
//!
//! 两者都读用户数据，但**敏感度差一个量级**：
//!
//! * `selection`：用户当下选中的文字。范围有限、意图明确。
//! * `paths`：AppData 下的文件。能读到浏览器书签（全部浏览记录浓缩成一份 JSON）、
//!   PowerShell 历史（用户敲过的每条命令）、编辑器配置。
//!
//! 若共用门控，插件说「我要读选中的文字」就顺手拿到「我要读你的浏览记录」——
//! 而用户批准时看到的是前者。最小权限原则要求这两件事分开授权。
//!
//! # `ui.*` 不门控
//!
//! `Tip` / `ConfirmBox` 是基础反馈能力，所有插件可用（`APIBridge.ahk:12`）。
//! 一个连提示都不能弹的插件框架没有实用价值。
//!
//! # 未授权调用：记日志 + 返回空，**不抛出**
//!
//! `APIBridge.ahk:17` 明写「未授权命名空间调用 → 记日志 + 返回空值，不抛出
//! （错误隔离，约束 4）」。
//!
//! 理由：插件写错代码不该让引擎崩。但**必须留痕** —— 静默返回空而不记录，
//! 用户会看到「插件功能不工作」却查不到原因。

use std::collections::BTreeSet;

/// 插件申请的权限（`CONTRACTS §4` 词表，6 项）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Permission {
    /// 读取选中内容。
    Selection,
    /// 读取剪贴板（文件清单）。**归并到 `selection` 命名空间**。
    Clipboard,
    /// 窗口操作。
    Window,
    /// 运行程序与发送按键。**一次授予 `run` + `send`**。
    Run,
    /// 读写插件自己的配置。**对应 `config` 命名空间**。
    Settings,
    /// 订阅事件总线。
    Events,
    /// 只读白名单文件访问（书签 / 历史 / 编辑器配置）。
    ///
    /// 与 `Selection` **刻意分开**：两者都读用户数据，但敏感度差一个量级。
    /// 共用门控会让「我要读选中的文字」顺手拿到「我要读你的浏览记录」。
    Paths,
    /// 对外网络请求。**对应 `network` 命名空间**。
    ///
    /// 🔴 这是唯一能让数据**离开本机**的权限，所以它单独成项、从零授予：
    /// 光有它还不够 —— 插件还必须在 manifest 里列 `httpHosts`，
    /// 运行时只允许访问那些 host（见 `httpclient::validate`）。
    Network,
}

impl Permission {
    /// 从配置字符串解析。未知权限返回 `None`（该权限被忽略）。
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "selection" => Some(Self::Selection),
            "clipboard" => Some(Self::Clipboard),
            "window" => Some(Self::Window),
            "run" => Some(Self::Run),
            "settings" => Some(Self::Settings),
            "events" => Some(Self::Events),
            "paths" => Some(Self::Paths),
            "network" => Some(Self::Network),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Selection => "selection",
            Self::Clipboard => "clipboard",
            Self::Window => "window",
            Self::Run => "run",
            Self::Settings => "settings",
            Self::Events => "events",
            Self::Paths => "paths",
            Self::Network => "network",
        }
    }

    /// 该权限授予哪些命名空间。
    ///
    /// 对应 `APIBridge.PermNamespace`（`APIBridge.ahk:21-28`）。
    pub fn namespaces(self) -> &'static [Namespace] {
        match self {
            Self::Selection => &[Namespace::Selection],
            // 🔴 2026-12-05 起 clipboard 有独立命名空间（原先并入 selection，
            //    导致声明 selection 的插件拿到全部剪贴板历史读写权）。
            Self::Clipboard => &[Namespace::Clipboard],
            Self::Window => &[Namespace::Window],
            // 🔴 run 一次授予两个
            Self::Run => &[Namespace::Run, Namespace::Send],
            // 🔴 settings 对应 config，名字不同
            Self::Settings => &[Namespace::Config],
            Self::Events => &[Namespace::Events],
            Self::Paths => &[Namespace::Paths],
            Self::Network => &[Namespace::Network],
        }
    }

    /// 全部八种权限（`CONTRACTS §4` 词表；`paths` 为 2026-12-02 新增、`network` 为 2026-12-04 新增）。
    pub const ALL: [Permission; 8] = [
        Self::Selection,
        Self::Clipboard,
        Self::Window,
        Self::Run,
        Self::Settings,
        Self::Events,
        Self::Paths,
        Self::Network,
    ];
}

/// API 命名空间（`CONTRACTS §3.7`）。
///
/// # 🔴 2026-12-05：`Clipboard` 从 `Selection` 里拆出来
///
/// 原实现把 `Permission::Clipboard` 也映射到 `Namespace::Selection`，
/// 于是**声明 `selection` 的插件拿到了全部剪贴板历史**的读写权：
/// 读全部历史（含密码/密钥）、删除、清空、置顶、模拟 Ctrl+V 粘贴。
/// 而 `translate` 这种「只要划词翻译」的插件声明的正是 `selection`。
///
/// 拆分后：
/// · `selection` = 读**当前选中**的内容（划词翻译、取词动作）
/// · `clipboard` = 读写**剪贴板历史**（收录策略、历史浮层）
///
/// 与 `Paths` 从 `Selection` 拆出来是同一类理由（见 `Permission::Paths`）：
/// 「我要读选中的文字」不该顺手拿到「我要读你的浏览记录」。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Namespace {
    /// `selection.*` —— 选中文本与文件。
    Selection,
    /// `clipboard.*` —— 剪贴板历史读写（2026-12-05 从 `Selection` 拆出）。
    Clipboard,
    /// `window.*` —— 窗口操作。
    Window,
    /// `run.*` —— 运行程序。
    Run,
    /// `send.*` —— 发送按键。
    Send,
    /// `config.*` —— 插件配置。
    Config,
    /// `events.*` —— 事件订阅。
    Events,
    /// `paths.*` —— 只读白名单文件访问。
    Paths,
    /// `http.*` —— 对外网络请求（host 白名单在 manifest 的 httpHosts）。
    Network,
}

impl Namespace {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Selection => "selection",
            Self::Clipboard => "clipboard",
            Self::Window => "window",
            Self::Run => "run",
            Self::Send => "send",
            Self::Config => "config",
            Self::Events => "events",
            Self::Paths => "paths",
            Self::Network => "network",
        }
    }
}

/// 某个插件的 API 视图 —— 决定它能访问哪些命名空间。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiView {
    granted: BTreeSet<Namespace>,
    permissions: Vec<Permission>,
    plugin_id: String,
    /// HTTP host 白名单（来自 manifest 的 `httpHosts`）。
    ///
    /// 默认空 = **一个地址都不允许**（fail-closed）。用 `with_http_hosts`
    /// 显式设置 —— 不给 `new` 加参数是为了不破坏既有调用点（测试有十几处）。
    http_hosts: Vec<String>,
}

impl ApiView {
    /// 按申请的权限构造视图。
    ///
    /// # 未知权限被静默忽略
    ///
    /// 与 AHK 一致（`APIBridge.ahk:48` 的 `Has(p)` 守卫）。一个写了拼错权限名的插件
    /// 会拿不到该权限，而不是整个加载失败 —— 后者会让一个笔误毁掉整个插件。
    pub fn new(permissions: &[Permission], plugin_id: impl Into<String>) -> Self {
        let mut granted = BTreeSet::new();
        for p in permissions {
            for ns in p.namespaces() {
                granted.insert(*ns);
            }
        }
        Self {
            granted,
            permissions: permissions.to_vec(),
            plugin_id: plugin_id.into(),
            http_hosts: Vec::new(),
        }
    }

    /// 设置该插件允许访问的 HTTP host（来自 manifest 的 `httpHosts`）。
    pub fn with_http_hosts(mut self, hosts: Vec<String>) -> Self {
        self.http_hosts = hosts;
        self
    }

    /// 允许访问的 HTTP host 列表。空 = 一个都不允许。
    pub fn http_hosts(&self) -> &[String] {
        &self.http_hosts
    }

    /// 从权限字符串列表构造（配置里的原始形态）。
    ///
    /// 未知字符串被忽略 —— 对应 AHK 的 `Has(p)` 守卫。
    pub fn from_names(permissions: &[&str], plugin_id: impl Into<String>) -> Self {
        let parsed: Vec<Permission> = permissions
            .iter()
            .filter_map(|s| Permission::parse(s))
            .collect();
        Self::new(&parsed, plugin_id)
    }

    /// 是否有某命名空间的访问权。
    pub fn has(&self, ns: Namespace) -> bool {
        self.granted.contains(&ns)
    }

    /// 插件 ID（`config.*` 的作用域隔离键）。
    pub fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    /// 申请的权限列表（原始顺序）。
    pub fn permissions(&self) -> &[Permission] {
        &self.permissions
    }

    /// 实际授予的命名空间集合。
    pub fn granted(&self) -> &BTreeSet<Namespace> {
        &self.granted
    }

    /// 尝试访问某命名空间。
    ///
    /// # 返回
    ///
    /// - 有权限：`Ok(())`，调用方继续执行
    /// - 无权限：`Err(DenialRecord)`，调用方应**记日志后返回空值**，不抛出
    ///
    /// # 🔴 为什么返回错误而不是静默 `false`
    ///
    /// AHK 的 `_deny` 既记日志又返回空串。Rust 侧把「记日志」交给调用方，
    /// 因为日志设施不在本模块。但**必须给出足够信息让调用方记得对** ——
    /// 所以 `DenialRecord` 带上插件 ID 与命名空间。
    pub fn check(&self, ns: Namespace) -> Result<(), DenialRecord> {
        if self.granted.contains(&ns) {
            Ok(())
        } else {
            Err(DenialRecord {
                plugin_id: self.plugin_id.clone(),
                namespace: ns,
            })
        }
    }
}

/// 一次被拒绝的访问（供调用方记日志）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DenialRecord {
    /// 哪个插件。
    pub plugin_id: String,
    /// 它想访问什么。
    pub namespace: Namespace,
}

impl std::fmt::Display for DenialRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "APIBridge denied namespace '{}' (plugin: {})",
            self.namespace.as_str(),
            if self.plugin_id.is_empty() {
                "<unknown>"
            } else {
                &self.plugin_id
            }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_vocabulary_matches_contracts() {
        // CONTRACTS §4 词表：原 6 项，2026-12-02 加 `paths` 成 7 项，
        // 2026-12-04 加 `network` 成 8 项。
        //
        // 🔴 这条数字变更是有意的契约变更，不是笔误 —— 改它的人应当
        //    同时更新 CONTRACTS §4 与 apibridge 模块文档的映射表。
        assert_eq!(Permission::ALL.len(), 8);
        assert!(Permission::ALL.contains(&Permission::Paths));
        assert!(Permission::ALL.contains(&Permission::Network));
    }

    #[test]
    fn every_permission_round_trips() {
        for p in Permission::ALL {
            assert_eq!(Permission::parse(p.as_str()), Some(p));
        }
    }

    #[test]
    fn unknown_permission_is_rejected() {
        assert_eq!(Permission::parse("admin"), None);
        assert_eq!(Permission::parse(""), None);
        assert_eq!(Permission::parse("Selection"), None, "大小写敏感");
    }

    /// 🔴 clipboard 有**独立**命名空间，且不再授予 selection（2026-12-05 拆分）。
    ///
    /// 拆分前 `Permission::Clipboard` 映射到 `Namespace::Selection`，
    /// 于是声明 `selection` 的插件（如只做划词翻译的 `translate`）
    /// 拿到了全部剪贴板历史的读写权 —— 读全部历史（含密码/密钥）、
    /// 删除、清空、置顶、模拟粘贴。
    ///
    /// 这条测试钉住拆分后的边界：两个权限互不越界。
    #[test]
    fn clipboard_and_selection_are_separate_namespaces() {
        assert_eq!(Permission::Clipboard.namespaces(), &[Namespace::Clipboard]);
        assert_eq!(Permission::Selection.namespaces(), &[Namespace::Selection]);

        let clip = ApiView::new(&[Permission::Clipboard], "p1");
        assert!(clip.has(Namespace::Clipboard));
        assert!(
            !clip.has(Namespace::Selection),
            "🔴 clipboard 权限不该再拿到 selection（划词）能力"
        );

        let sel = ApiView::new(&[Permission::Selection], "p2");
        assert!(sel.has(Namespace::Selection));
        assert!(
            !sel.has(Namespace::Clipboard),
            "🔴 selection 权限不该拿到剪贴板历史读写权"
        );
    }

    #[test]
    fn run_grants_both_run_and_send() {
        // 🔴 一次授予两个命名空间
        let v = ApiView::new(&[Permission::Run], "p1");
        assert!(v.has(Namespace::Run));
        assert!(v.has(Namespace::Send), "run 必须同时授予 send");
    }

    #[test]
    fn settings_grants_config_namespace() {
        // 🔴 权限名与命名空间名不同
        let v = ApiView::new(&[Permission::Settings], "p1");
        assert!(v.has(Namespace::Config));
    }

    #[test]
    fn ungranted_namespace_is_denied() {
        // 只申请 window 的插件碰不到 selection
        let v = ApiView::new(&[Permission::Window], "p1");
        assert!(!v.has(Namespace::Selection));
        assert!(v.check(Namespace::Selection).is_err());
    }

    #[test]
    fn no_permissions_grants_nothing() {
        let v = ApiView::new(&[], "p1");
        assert!(v.granted().is_empty());
        for ns in [
            Namespace::Selection,
            Namespace::Window,
            Namespace::Run,
            Namespace::Send,
            Namespace::Config,
            Namespace::Events,
        ] {
            assert!(!v.has(ns), "空权限不该授予 {}", ns.as_str());
        }
    }

    #[test]
    fn all_permissions_grant_every_namespace() {
        let v = ApiView::new(&Permission::ALL, "p1");
        for ns in [
            Namespace::Selection,
            Namespace::Window,
            Namespace::Run,
            Namespace::Send,
            Namespace::Config,
            Namespace::Events,
        ] {
            assert!(v.has(ns), "全部权限应授予 {}", ns.as_str());
        }
    }

    #[test]
    fn denial_record_names_the_plugin_and_namespace() {
        // 🔴 静默返回空而不留痕，用户查不到原因
        let v = ApiView::new(&[Permission::Window], "my-plugin");
        let d = v.check(Namespace::Selection).unwrap_err();
        assert_eq!(d.plugin_id, "my-plugin");
        assert_eq!(d.namespace, Namespace::Selection);
        let msg = d.to_string();
        assert!(msg.contains("selection"), "{msg}");
        assert!(msg.contains("my-plugin"), "{msg}");
    }

    #[test]
    fn empty_plugin_id_shows_as_unknown_in_message() {
        let v = ApiView::new(&[], "");
        let msg = v.check(Namespace::Run).unwrap_err().to_string();
        assert!(msg.contains("<unknown>"), "{msg}");
    }

    #[test]
    fn from_names_ignores_unknown_strings() {
        // 拼错的权限名不该让整个插件加载失败
        let v = ApiView::from_names(&["window", "admin", "selection"], "p1");
        assert_eq!(v.permissions().len(), 2);
        assert!(v.has(Namespace::Window));
        assert!(v.has(Namespace::Selection));
    }

    #[test]
    fn granted_set_has_no_duplicates() {
        // 拆分后两者映射到**不同**命名空间 ⇒ 集合里有两份（2026-12-05 之前是 1）。
        let v = ApiView::new(&[Permission::Selection, Permission::Clipboard], "p1");
        assert_eq!(v.granted().len(), 2);
        assert!(v.has(Namespace::Selection) && v.has(Namespace::Clipboard));

        // 同一权限重复申请仍然只有一份（BTreeSet 去重）。
        let dup = ApiView::new(&[Permission::Run, Permission::Run], "p2");
        assert_eq!(dup.granted().len(), 2, "run 授予 run+send 两个命名空间");
    }
}
