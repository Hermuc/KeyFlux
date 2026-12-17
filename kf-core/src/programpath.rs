//! 程序路径补全 —— AHK `Programs.CompleteProgramPath` 的等价实现。
//!
//! # 为什么单独一个模块
//!
//! AHK 原文（`Programs.ahk:45-75`）按顺序试四个来源：
//!
//! ```text
//! 1. A_WorkingDir \ target          （相对路径补全）
//! 2. target                          （已是绝对路径）
//! 3. PATH 环境变量逐项 + "\" + target
//! 4. HKLM\...\App Paths\target       （注册表登记的安装路径）
//! 5. 都不中 ⇒ 原样返回
//! ```
//!
//! 这里把**决策**（试哪个、按什么顺序、命中哪个）放在 `kf-core`，
//! 把**查询**（文件在不在、PATH 是什么、注册表怎么读）留给平台层实现
//! [`PathResolver`]。这样：
//!
//! - 决策逻辑可以用假 resolver 单测，不需要真实文件系统或注册表
//! - Win32 依赖集中在 `kf-engine`，`kf-core` 保持可移植
//!
//! # 为什么必须先短路
//!
//! 生产配置 45 个 target 里有 5 个是协议（`shell:` / `ms-settings:` /
//! `steam://`）。AHK 对它们照样跑完四级检查再原样返回 —— 结果正确但白做
//! 四次无效查询。这里提前判出协议直接返回，语义等价、代价更低。
//!
//! # 🔴 为什么这不是「可选优化」
//!
//! 生产配置 45 个 target 的形态分布（实测）：
//!
//! | 形态 | 数量 | 依赖哪一级 |
//! |---|---|---|
//! | 相对路径（`shortcuts\x.lnk`、`bin\x.exe`） | 26 | 第 1 级 |
//! | 绝对路径（`D:\...`） | 13 | 第 2 级 |
//! | 协议（`shell:` / `ms-settings:` / `steam://`） | 5 | 不需要 |
//! | 裸文件名（`wt.exe`） | 1 | **第 3 级** |
//!
//! 第 3 级（PATH 搜索）缺失时，`wt.exe` 这类动作**直接失效**。
//! 而第 1 级此前是靠「引擎 cwd 恰好等于部署根」这个环境巧合在工作 ——
//! 计划任务改了 `WorkDir`，26 个动作会一起坏掉。

/// 路径补全命中的来源。
///
/// 保留来源而不只返回字符串，是为了让日志能说清「这个路径是怎么找到的」——
/// 排查「某个快捷方式打不开」时，知道它走了第几级比知道最终路径更有用。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgramSource {
    /// 第 1 级：工作目录下的相对路径。
    WorkDir,
    /// 第 2 级：本身就是绝对路径（或已带协议的 URI）。
    Absolute,
    /// 第 3 级：`PATH` 环境变量。
    PathEnv,
    /// 第 4 级：`App Paths` 注册表。
    AppPaths,
    /// 四级都没命中，原样返回。
    Unresolved,
}

impl ProgramSource {
    /// 人类可读的来源名，用于日志。
    pub fn name(self) -> &'static str {
        match self {
            Self::WorkDir => "工作目录",
            Self::Absolute => "绝对路径",
            Self::PathEnv => "PATH",
            Self::AppPaths => "App Paths",
            Self::Unresolved => "未解析",
        }
    }
}

/// 补全结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPath {
    /// 最终要交给 ShellExecute 的路径。
    pub path: String,
    /// 它是怎么找到的。
    pub source: ProgramSource,
}

impl ResolvedPath {
    /// 是否真的解析到了（`Unresolved` 表示原样返回）。
    pub fn is_resolved(&self) -> bool {
        self.source != ProgramSource::Unresolved
    }
}

/// 平台查询接口。
///
/// # 为什么用 trait 而不是直接读文件系统
///
/// 决策有四条分支，每条都要问平台。用 trait 后可以用假实现把四条分支
/// 全部测到 —— 包括「App Paths 命中」这种在 CI 上无法真实构造的情况。
pub trait PathResolver {
    /// 该路径是否存在且**是文件**。
    ///
    /// AHK 的 `FileExist` 对目录也返回非空，但这里只关心可执行目标，
    /// 目录由 `ShellExecute` 自己处理（它会打开资源管理器）。
    fn is_file(&self, path: &str) -> bool;

    /// 当前工作目录（AHK 的 `A_WorkingDir`）。
    fn current_dir(&self) -> String;

    /// `PATH` 环境变量拆成的目录列表（已去掉空项）。
    fn path_dirs(&self) -> Vec<String>;

    /// 查 `App Paths` 注册表，返回登记的可执行文件完整路径。
    ///
    /// 对应 `RegRead("HKLM", "SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\" target)`。
    /// 键不存在时返回 `None`。
    fn app_path(&self, name: &str) -> Option<String>;
}

/// 去掉程序目标外层成对的英文引号（单引号或双引号，并修剪首尾空白）。
///
/// # 为什么需要
///
/// 设置面板的「当窗口不存在时要启动的」输入框允许用户直接粘贴
/// `"D:\Program Files\app.exe"` —— 资源管理器「复制文件地址」给的正是这种
/// 带英文双引号的形式。引号是命令行分隔符，不是路径的一部分：
/// 不剥掉的话，`is_file` / `infer_process_name` 会把引号算进文件名，
/// `ShellExecuteW(lpFile)` 也会拿带引号的串去查文件而失败。
///
/// # 边界
///
/// - 仅当（trim 后）首尾是同一种英文引号（`"` 或 `'`）且内部不含该引号时
///   剥除；不配对、含多段引号（`"a" "b"`）或内部有同名引号（`'D:\O'Brien\x.exe'`）
///   原样保留，避免把命令行串或带引号的合法文件名误当包裹；
/// - 不处理内部引号（Windows 文件名本身不允许 `"`）；
/// - 普通路径只做 trim，原样返回。
pub fn strip_outer_quotes(target: &str) -> &str {
    let trimmed = target.trim();
    for quote in ['"', '\''] {
        if trimmed.len() >= 2 && trimmed.starts_with(quote) && trimmed.ends_with(quote) {
            let inner = &trimmed[1..trimmed.len() - 1];
            if !inner.contains(quote) {
                return inner.trim();
            }
        }
    }
    trimmed
}

/// 判断 target 是否带协议前缀（`shell:`、`ms-settings:`、`steam://`）。
///
/// # 为什么要排除单字母盘符
///
/// `D:\path` 里的 `D:` 长得像协议（`scheme:`）。若直接按「有冒号即协议」
/// 判断，13 个绝对路径会被误判成协议而不做补全 —— 它们本来也不需要补全，
/// 但会走进 `Absolute` 分支而不是协议分支，日志会误导。
///
/// 判据：冒号前是**单个字母**且冒号后紧跟 `\` 或 `/` ⇒ 盘符，不是协议。
pub fn has_uri_scheme(target: &str) -> bool {
    let Some(colon) = target.find(':') else {
        return false;
    };
    let scheme = &target[..colon];
    // 盘符：单字母 + 后面是路径分隔符
    if scheme.len() == 1 && scheme.chars().all(|c| c.is_ascii_alphabetic()) {
        let rest = &target[colon + 1..];
        if rest.starts_with('\\') || rest.starts_with('/') {
            return false;
        }
    }
    // 协议名：字母开头，后续是字母/数字/+/-/.
    !scheme.is_empty()
        && scheme
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.')
}

/// 判断是否是绝对路径（`D:\x`、`\\server\share\x`、`/x`）。
pub fn is_absolute_path(target: &str) -> bool {
    let b = target.as_bytes();
    // 盘符形式：X: 或 X:/
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
    {
        return true;
    }
    // UNC：\\server\share
    if target.starts_with("\\\\") {
        return true;
    }
    // 根相对：\x 或 /x
    target.starts_with('\\') || target.starts_with('/')
}

/// 按 AHK 的四级顺序补全程序路径。
///
/// 对应 `Programs.CompleteProgramPath`（`Programs.ahk:45-75`）。
///
/// # 顺序不能换
///
/// 工作目录优先于绝对路径判断：AHK 原文先拼 `A_WorkingDir \ target` 再判
/// `FileExist(target)`。虽然对已存在的绝对路径两者结果相同，但对
/// **不存在的绝对路径** 结果不同 —— 第 1 级拼出来的必然是垃圾路径（检查失败），
/// 第 2 级也失败，最后走 PATH 与 App Paths。照抄顺序才能保证同样的兜底。
pub fn resolve_with<R: PathResolver + ?Sized>(target: &str, r: &R) -> ResolvedPath {
    // 目标可能来自设置面板输入框：用户会把资源管理器「复制文件地址」
    // 得到的带英文双引号形式粘贴进来（`"D:\...\app.exe"`）。引号不是路径的
    // 一部分，这里统一剥掉，后续四级补全与返回的 path 都基于干净路径。
    let target = strip_outer_quotes(target);
    // 空 target：无从补全，原样返回（调用方会因空串失败，这是 AHK 的行为）。
    if target.is_empty() {
        return ResolvedPath {
            path: String::new(),
            source: ProgramSource::Unresolved,
        };
    }

    // 协议（shell: / ms-settings: / steam://）不需要补全，原样交给 ShellExecute。
    if has_uri_scheme(target) {
        return ResolvedPath {
            path: target.to_string(),
            source: ProgramSource::Absolute,
        };
    }

    // 第 1 级：工作目录 + target
    let cwd = r.current_dir();
    if !cwd.is_empty() {
        let candidate = format!(
            "{}{}{}",
            cwd.trim_end_matches(['\\', '/']),
            std::path::MAIN_SEPARATOR,
            target
        );
        if r.is_file(&candidate) {
            return ResolvedPath {
                path: candidate,
                source: ProgramSource::WorkDir,
            };
        }
    }

    // 第 2 级：target 本身
    if r.is_file(target) {
        return ResolvedPath {
            path: target.to_string(),
            source: ProgramSource::Absolute,
        };
    }

    // 第 3 级：PATH 环境变量
    for dir in r.path_dirs() {
        if dir.is_empty() {
            continue;
        }
        let candidate = format!(
            "{}{}{}",
            dir.trim_end_matches(['\\', '/']),
            std::path::MAIN_SEPARATOR,
            target
        );
        if r.is_file(&candidate) {
            return ResolvedPath {
                path: candidate,
                source: ProgramSource::PathEnv,
            };
        }
    }

    // 第 4 级：App Paths 注册表
    if let Some(p) = r.app_path(target) {
        if r.is_file(&p) {
            return ResolvedPath {
                path: p,
                source: ProgramSource::AppPaths,
            };
        }
    }

    // 都不中：原样返回（AHK `return target`）
    ResolvedPath {
        path: target.to_string(),
        source: ProgramSource::Unresolved,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// 假 resolver：用内存表模拟文件系统 / PATH / 注册表。
    struct Fake {
        files: Vec<String>,
        cwd: String,
        path_dirs: Vec<String>,
        app_paths: HashMap<String, String>,
    }

    impl Fake {
        fn new(cwd: &str) -> Self {
            Self {
                files: Vec::new(),
                cwd: cwd.to_string(),
                path_dirs: Vec::new(),
                app_paths: HashMap::new(),
            }
        }
        fn with_file(mut self, p: &str) -> Self {
            self.files.push(p.to_string());
            self
        }
        fn with_path_dir(mut self, d: &str) -> Self {
            self.path_dirs.push(d.to_string());
            self
        }
        fn with_app_path(mut self, k: &str, v: &str) -> Self {
            self.app_paths.insert(k.to_string(), v.to_string());
            self
        }
    }

    impl PathResolver for Fake {
        fn is_file(&self, path: &str) -> bool {
            self.files.iter().any(|f| f == path)
        }
        fn current_dir(&self) -> String {
            self.cwd.clone()
        }
        fn path_dirs(&self) -> Vec<String> {
            self.path_dirs.clone()
        }
        fn app_path(&self, name: &str) -> Option<String> {
            self.app_paths.get(name).cloned()
        }
    }

    // ---- 协议判定

    /// 盘符不能被当成协议。
    ///
    /// 生产配置 13 个绝对路径都以 D: 开头。若误判成协议，
    /// 它们会跳过全部补全直接返回 —— 结果碰巧也对，但日志来源会错，
    /// 且将来若对绝对路径做额外处理（如展开环境变量）会漏掉。
    #[test]
    fn drive_letters_are_not_uri_schemes() {
        assert!(!has_uri_scheme(r"D:\PortableApps\x.exe"));
        assert!(!has_uri_scheme("D:/PortableApps/x.exe"));
        assert!(!has_uri_scheme(r"C:\Windows\notepad.exe"));
    }

    /// 真正的协议要认出来。
    #[test]
    fn real_uri_schemes_are_detected() {
        assert!(has_uri_scheme("shell:downloads"));
        assert!(has_uri_scheme("shell:RecycleBinFolder"));
        assert!(has_uri_scheme("ms-settings:bluetooth"));
        assert!(has_uri_scheme("steam://rungameid/431960"));
        assert!(has_uri_scheme("http://example.com"));
    }

    /// 无冒号、裸文件名都不是协议。
    #[test]
    fn plain_names_are_not_schemes() {
        assert!(!has_uri_scheme("wt.exe"));
        assert!(!has_uri_scheme(r"shortcuts\QQ.lnk"));
        assert!(!has_uri_scheme(""));
    }

    // ---- 绝对路径判定

    #[test]
    fn absolute_paths_are_recognised() {
        assert!(is_absolute_path(r"D:\x.exe"));
        assert!(is_absolute_path("D:/x.exe"));
        assert!(is_absolute_path(r"\\server\share\x.exe"));
    }

    #[test]
    fn relative_paths_are_not_absolute() {
        assert!(!is_absolute_path(r"shortcuts\QQ.lnk"));
        assert!(!is_absolute_path("wt.exe"));
        assert!(!is_absolute_path("bin/x.exe"));
    }

    // ---- 四级分支

    /// 第 1 级：工作目录下命中。
    #[test]
    fn resolves_against_working_directory_first() {
        let r = Fake::new(r"D:\PortableApps\KeyFlux-compiled")
            .with_file(r"D:\PortableApps\KeyFlux-compiled\shortcuts\QQ.lnk");
        let got = resolve_with(r"shortcuts\QQ.lnk", &r);
        assert_eq!(got.source, ProgramSource::WorkDir);
        assert!(got.path.contains("shortcuts"));
        assert!(got.is_resolved());
    }

    /// 工作目录变了，第 1 级就失效 —— 这正是要修的隐患。
    #[test]
    fn workdir_miss_falls_through_when_cwd_changes() {
        let r = Fake::new(r"C:\Windows\System32")
            .with_file(r"D:\PortableApps\KeyFlux-compiled\shortcuts\QQ.lnk");
        let got = resolve_with(r"shortcuts\QQ.lnk", &r);
        assert_eq!(got.source, ProgramSource::Unresolved);
        assert!(!got.is_resolved());
    }

    /// 第 2 级：绝对路径本身存在。
    #[test]
    fn resolves_absolute_target() {
        let r = Fake::new(r"D:\cwd").with_file(r"D:\install\FoxitReader.exe");
        let got = resolve_with(r"D:\install\FoxitReader.exe", &r);
        assert_eq!(got.source, ProgramSource::Absolute);
    }

    /// 第 3 级：PATH 搜索 —— 这是此前完全缺失的一级。
    ///
    /// 生产配置里 wt.exe 是唯一的裸文件名 target，只能靠这一级找到。
    #[test]
    fn resolves_bare_name_through_path_env() {
        let r = Fake::new(r"D:\cwd")
            .with_path_dir(r"C:\Windows\System32")
            .with_path_dir(r"C:\Users\An1\AppData\Local\Microsoft\WindowsApps")
            .with_file(r"C:\Users\An1\AppData\Local\Microsoft\WindowsApps\wt.exe");
        let got = resolve_with("wt.exe", &r);
        assert_eq!(got.source, ProgramSource::PathEnv);
        assert!(got.path.contains("WindowsApps"));
    }

    /// PATH 里没有时不命中，继续往下走。
    #[test]
    fn path_env_miss_continues() {
        let r = Fake::new(r"D:\cwd").with_path_dir(r"C:\Windows");
        let got = resolve_with("wt.exe", &r);
        assert_eq!(got.source, ProgramSource::Unresolved);
    }

    /// 第 4 级：App Paths 注册表 —— 此前也完全缺失。
    #[test]
    fn resolves_through_app_paths_registry() {
        let r = Fake::new(r"D:\cwd")
            .with_app_path(
                "firefox.exe",
                r"C:\Program Files\Mozilla Firefox\firefox.exe",
            )
            .with_file(r"C:\Program Files\Mozilla Firefox\firefox.exe");
        let got = resolve_with("firefox.exe", &r);
        assert_eq!(got.source, ProgramSource::AppPaths);
    }

    /// App Paths 登记了但文件已被删，不能返回不存在的路径。
    #[test]
    fn app_paths_entry_without_file_is_rejected() {
        let r = Fake::new(r"D:\cwd").with_app_path("gone.exe", r"C:\Deleted\gone.exe");
        let got = resolve_with("gone.exe", &r);
        assert_eq!(got.source, ProgramSource::Unresolved);
        assert_eq!(got.path, "gone.exe");
    }

    /// 协议 target 原样返回，且标记为已解析（不是失败）。
    #[test]
    fn uri_schemes_pass_through_untouched() {
        let r = Fake::new(r"D:\cwd");
        for t in [
            "shell:downloads",
            "ms-settings:bluetooth",
            "steam://rungameid/431960",
        ] {
            let got = resolve_with(t, &r);
            assert_eq!(got.source, ProgramSource::Absolute, "{t}");
            assert_eq!(got.path, t, "{t}");
            assert!(got.is_resolved(), "{t}");
        }
    }

    /// 空 target 原样返回，不 panic。
    #[test]
    fn empty_target_is_unresolved_not_panic() {
        let r = Fake::new(r"D:\cwd");
        let got = resolve_with("", &r);
        assert_eq!(got.source, ProgramSource::Unresolved);
        assert_eq!(got.path, "");
    }

    // ---- 外层英文引号（设置面板输入框兼容）

    #[test]
    fn strip_outer_quotes_handles_quoted_and_plain_targets() {
        assert_eq!(strip_outer_quotes(r#""D:\a b\app.exe""#), r"D:\a b\app.exe");
        assert_eq!(strip_outer_quotes(r"D:\a b\app.exe"), r"D:\a b\app.exe");
        assert_eq!(
            strip_outer_quotes(r#"  "D:\a b\app.exe"  "#),
            r"D:\a b\app.exe"
        );
        // 不配对的引号原样保留
        assert_eq!(strip_outer_quotes(r#""D:\a\app.exe"#), r#""D:\a\app.exe"#);
        assert_eq!(strip_outer_quotes(r#"D:\a\app.exe""#), r#"D:\a\app.exe""#);
        assert_eq!(strip_outer_quotes(""), "");
        assert_eq!(strip_outer_quotes("\""), "\"");
        assert_eq!(strip_outer_quotes("\"\""), "");
        // 单引号包裹同样剥除
        assert_eq!(strip_outer_quotes("'D:\\a b\\app.exe'"), r"D:\a b\app.exe");
        // 内部有同名单引号（合法文件名）不剥，避免歧义
        assert_eq!(
            strip_outer_quotes("'D:\\O'Brien\\app.exe'"),
            "'D:\\O'Brien\\app.exe'"
        );
        // 混用引号不剥
        assert_eq!(strip_outer_quotes(r#""D:\a\app.exe'"#), r#""D:\a\app.exe'"#);
        // 多段引号不是单个地址，原样保留（避免破坏命令行串）
        assert_eq!(
            strip_outer_quotes(r#""D:\a.exe" "D:\b.exe""#),
            r#""D:\a.exe" "D:\b.exe""#
        );
        assert_eq!(
            strip_outer_quotes(r#""https://example.com/a b""#),
            "https://example.com/a b"
        );
    }

    /// 带引号的绝对路径（含空格）要能命中第 2 级并返回干净路径。
    #[test]
    fn quoted_absolute_target_resolves_without_quotes() {
        let r = Fake::new(r"D:\cwd").with_file(r"D:\InstalledApps\xyz\ETAlien Booster\etalien.exe");
        let got = resolve_with(r#""D:\InstalledApps\xyz\ETAlien Booster\etalien.exe""#, &r);
        assert_eq!(got.source, ProgramSource::Absolute);
        assert_eq!(
            got.path,
            r"D:\InstalledApps\xyz\ETAlien Booster\etalien.exe"
        );
    }

    /// 带引号的相对路径仍走第 1 级（工作目录）。
    #[test]
    fn quoted_relative_target_resolves_in_workdir() {
        let r = Fake::new(r"D:\PortableApps\KeyFlux-compiled")
            .with_file(r"D:\PortableApps\KeyFlux-compiled\shortcuts\QQ.lnk");
        let got = resolve_with(r#""shortcuts\QQ.lnk""#, &r);
        assert_eq!(got.source, ProgramSource::WorkDir);
        assert_eq!(
            got.path,
            r"D:\PortableApps\KeyFlux-compiled\shortcuts\QQ.lnk"
        );
    }

    /// 带引号的裸文件名仍走第 3 级（PATH）。
    #[test]
    fn quoted_bare_name_resolves_through_path_env() {
        let r = Fake::new(r"D:\cwd")
            .with_path_dir(r"C:\Windows\System32")
            .with_file(r"C:\Windows\System32\wt.exe");
        let got = resolve_with(r#""wt.exe""#, &r);
        assert_eq!(got.source, ProgramSource::PathEnv);
        assert_eq!(got.path, r"C:\Windows\System32\wt.exe");
    }

    /// 带引号的协议目标原样通过（不把引号带进最终路径）。
    #[test]
    fn quoted_uri_scheme_passes_through_without_quotes() {
        let r = Fake::new(r"D:\cwd");
        let got = resolve_with(r#""steam://rungameid/431960""#, &r);
        assert_eq!(got.source, ProgramSource::Absolute);
        assert_eq!(got.path, "steam://rungameid/431960");
    }

    /// 带引号但四级都未命中时，Unresolved 返回的 path 也不该带引号。
    #[test]
    fn quoted_missing_target_returns_clean_path() {
        let r = Fake::new(r"D:\cwd");
        let got = resolve_with(r#""D:\nope\missing.exe""#, &r);
        assert_eq!(got.source, ProgramSource::Unresolved);
        assert_eq!(got.path, r"D:\nope\missing.exe");
    }

    /// 工作目录末尾带分隔符时不产生双分隔符。
    #[test]
    fn trailing_separator_does_not_double_up() {
        let sep = std::path::MAIN_SEPARATOR;
        let file = format!("D:{sep}cwd{sep}x.exe");
        let r = Fake::new(&format!("D:{sep}cwd{sep}")).with_file(&file);
        let got = resolve_with("x.exe", &r);
        assert_eq!(got.source, ProgramSource::WorkDir);
        assert_eq!(got.path, file);
    }

    /// 四个来源名都要有可读文本（日志要用）。
    #[test]
    fn source_names_are_all_present() {
        for s in [
            ProgramSource::WorkDir,
            ProgramSource::Absolute,
            ProgramSource::PathEnv,
            ProgramSource::AppPaths,
            ProgramSource::Unresolved,
        ] {
            assert!(!s.name().is_empty(), "{s:?}");
        }
    }
}
