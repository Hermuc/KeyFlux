//! Everything 搜索的编排层：拉起 Everything、选通道、失败回落。
//!
//! # 对应 AHK
//!
//! `plugins/examples/everything_search/src/EverythingSearch.ahk`（259 行）。
//!
//! # 通道选择（`EverythingProviders.ahk` 的三级）
//!
//! | 顺序 | 通道 | 何时用 |
//! |---|---|---|
//! | 1 | `box-ipc`（0x40C 查询桥） | 首选。命令框内嵌 Everything 客户端，~12ms |
//! | 2 | `es-cli`（spawn `es.exe`） | 桥不可用时回落。进程启动 ~130ms |
//! | 3 | `gui-launch`（打开 Everything 界面） | 连 `es.exe` 都没有时 |
//!
//! # 为什么桥是首选（`EverythingPrewarm.ahk:5-9` 实测）
//!
//! ```text
//! es.exe -version（纯启动，无查询） = 121~135ms
//! es -n 1000 -export-txt 全量查询  = 126~136ms
//! ```
//!
//! **查询本身只有 5~15ms，90% 是进程启动的固定成本。** 每次按键都启一个进程，
//! 手感是「明显卡一下」。桥把查询交给已在跑的命令框进程，正常 ~12ms。
//!
//! # Everything 未运行怎么办
//!
//! 按配置的 `everythingPath` 用 `-startup` **静默**拉起（后台托盘，不弹主窗口、不抢焦点），
//! 然后轮询探活。这是 `EverythingSearch.ahk:134-162` 的逻辑。
//!
//! 🔴 拉起后必须 `IsRunning(force=true)` **强制重探** —— 缓存里刚写的还是「未运行」，
//! 走缓存会一直等到超时（AHK 那条注释就是踩过这个坑）。

use std::path::{Path, PathBuf};

/// 默认的 Everything 主程序常见位置（用户没配置时探测）。
///
/// # 🔴 必须包含 Scoop 的 `current` 路径（2026-12-12 实测缺陷）
///
/// 真实事故：用户经 Scoop 的 `tubatools` 装了 Everything，配置里存的是
/// `tubatools\1.9.1\...\everything.exe`。Scoop 升级到 1.9.3 后那个目录消失，
/// 于是：
///
/// 1. `launch_everything` 发现路径不存在 ⇒ 直接返回 false（静默）
/// 2. `es.exe` 报 `Error 8: Everything IPC not found`
/// 3. 命令框进搜索模式后**没有任何候选**，且日志只有一句「拉起失败」
///
/// 根因是**绝对路径里带版本号**。Scoop 的 `current` 是稳定软链接，
/// 永远指向已安装版本 —— 猜它就不会随升级失效。
///
/// 探测顺序：标准安装位置优先（用户明确装过），Scoop 兜底。
pub fn guess_everything_paths() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for var in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        if let Ok(base) = std::env::var(var) {
            out.push(
                PathBuf::from(&base)
                    .join("Everything")
                    .join("Everything.exe"),
            );
        }
    }
    // Scoop：`~scoop` 与自定义根目录都可能。`current` 是稳定软链接，
    // 不随版本号变化 —— 这正是它比写死 1.9.1 可靠的原因。
    if let Ok(home) = std::env::var("USERPROFILE") {
        out.push(
            PathBuf::from(&home)
                .join("scoop")
                .join("apps")
                .join("everything")
                .join("current")
                .join("Everything.exe"),
        );
    }
    // Scoop 常被装到 D 盘（本机就是）。`SCOOP` 环境变量是官方推荐的自定义根。
    let scoop_roots: Vec<PathBuf> = std::env::var("SCOOP")
        .ok()
        .map(PathBuf::from)
        .into_iter()
        .chain(
            std::env::var("USERPROFILE")
                .ok()
                .map(|h| PathBuf::from(h).join("scoop")),
        )
        .collect();

    for root in &scoop_roots {
        // 形态 A：独立 app 包 `scoop/apps/everything/current/Everything.exe`
        out.push(
            root.join("apps")
                .join("everything")
                .join("current")
                .join("Everything.exe"),
        );
        // 形态 B：被打包在工具集里（本机实测：tubatools 把 Everything 放在
        // `app/src/Tools/其他工具/Everything/`）。这种嵌套没有稳定规律，
        // 只能枚举 `apps/*/current` 再拼已知相对路径。
        //
        // 🔴 用 `current` 而不是版本号目录 —— 那正是原缺陷的根源。
        let apps = root.join("apps");
        if let Ok(entries) = std::fs::read_dir(&apps) {
            for entry in entries.flatten() {
                let pkg = entry.path().join("current");
                for rel in [
                    "Everything.exe",
                    "app\\src\\Tools\\其他工具\\Everything\\everything.exe",
                    "app\\Everything\\Everything.exe",
                ] {
                    let candidate = pkg.join(rel);
                    if candidate.is_file() {
                        out.push(candidate);
                    }
                }
            }
        }
    }
    out
}

/// 找 `es.exe`：配置 → Everything 同目录 → 插件 `bin/` → PATH。
///
/// 对应 `EverythingSettings.ahk` 的 `esPath` 探测顺序。
pub fn resolve_es(configured: &str, everything_exe: &str) -> Option<PathBuf> {
    // 1. 配置里明确写的
    if !configured.is_empty() {
        let p = PathBuf::from(configured);
        if p.is_file() {
            return Some(p);
        }
    }
    // 2. Everything 同目录
    if !everything_exe.is_empty() {
        if let Some(dir) = Path::new(everything_exe).parent() {
            let p = dir.join("es.exe");
            if p.is_file() {
                return Some(p);
            }
        }
    }
    // 3. 插件自带的 bin/ 目录
    //
    // 🔴 这一步原来只在注释里写了，代码没实现（2026-11-30 实测发现）。
    //    注释说「配置 → Everything 同目录 → 插件 `bin/` → PATH」，
    //    但实现直接从「同目录」跳到了 PATH —— 而随包插件正是把 es.exe
    //    放在自己的 bin/ 下（`data/plugins/everything_search/bin/es.exe`）。
    //
    //    后果：用户的 everything.exe 在 Scoop 目录（同目录没有 es.exe），
    //    于是 es.exe 解析成 None，搜索通道建不起来 —— 按空格没反应。
    //
    //    传进来的 `everything_exe` 是**用户配置的 Everything 路径**，
    //    它所在目录未必有 es.exe；真正的 es.exe 在插件目录。
    if !everything_exe.is_empty() {
        // 从 Everything 路径往上找，看有没有同级的 plugins/*/bin/es.exe
        if let Some(dir) = Path::new(everything_exe).parent() {
            for candidate in guess_plugin_es_paths(dir) {
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }

    // 4. PATH
    if let Ok(path) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path) {
            let p = dir.join("es.exe");
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// 猜插件自带的 `bin/es.exe` 位置。
///
/// 从给定目录往上找最多 4 层，看有没有 `<某处>/data/plugins/<id>/bin/es.exe`。
///
/// # 为什么用「往上找」而不是硬编码绝对路径
///
/// 生产树与源码树的目录布局不同，测试用的临时目录更是随机。
/// 从 Everything 路径出发向上回溯，能覆盖这三种情况而不写死任何前缀。
fn guess_plugin_es_paths(from: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut cur = Some(from);
    for _ in 0..4 {
        let Some(d) = cur else { break };
        out.push(
            d.join("data")
                .join("plugins")
                .join("everything_search")
                .join("bin")
                .join("es.exe"),
        );
        out.push(
            d.join("plugins")
                .join("everything_search")
                .join("bin")
                .join("es.exe"),
        );
        cur = d.parent();
    }
    out
}

/// Everything 主程序是否在运行。
///
/// # 🔴 为什么必须能判断
///
/// `es.exe` 在 Everything 未运行时返回
/// `Error 8: Everything IPC not found`（实测 2026-12-01）。
/// 插件要先知道「要不要拉起」，不能每次都盲目启动一个进程。
///
/// # 用 tasklist 而不是 FindWindow
///
/// Everything 的主窗口可能被用户设成「隐藏到托盘」，
/// 那时 `FindWindow` 找不到窗口但它其实在跑（IPC 可用）。
/// 按**进程名**判断才是可靠的。
#[cfg(windows)]
pub fn is_everything_running() -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut cmd = std::process::Command::new("tasklist");
    cmd.args(["/FI", "IMAGENAME eq Everything.exe", "/NH", "/FO", "CSV"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    // 同样走 run_with_timeout：这条也在主循环里（kf.everything.ensure_running）。
    // tasklist 正常 50ms 内返回，但系统负载高时可能卡住 —— 没有理由为它
    // 留一个「无限等待」的口子。超时按 false（当作未运行）处理，
    // 上层会尝试拉起，最坏结果是多启动一个已存在的进程（Everything 自己会去重）。
    let Ok(Some(out)) = run_with_timeout(&mut cmd, ES_TIMEOUT) else {
        return false;
    };
    String::from_utf8_lossy(&out.stdout).contains("Everything.exe")
}

#[cfg(not(windows))]
pub fn is_everything_running() -> bool {
    false
}

/// 拉起 Everything 主程序（静默到托盘）。
///
/// # `-startup` 的含义
///
/// 让 Everything 以「启动时最小化」的方式起来 —— 不弹主窗口，
/// 只在托盘驻留。用户搜索时不该被一个文件管理器窗口打断。
///
/// # 返回值
///
/// 是否**成功发起**启动。进程建起来需要时间（实测 1-2 秒），
/// 所以调用方不能立刻查询，要等一等。
#[cfg(windows)]
pub fn launch_everything(everything_exe: &str) -> bool {
    // 配置的路径失效时（Scoop 升级换了版本目录是最常见的），
    // **回落到探测**而不是直接放弃 —— 否则用户看到的是「搜索没结果」，
    // 日志里只有一句「拉起失败」，完全无从排查。
    let candidate = if !everything_exe.is_empty() && Path::new(everything_exe).is_file() {
        Some(PathBuf::from(everything_exe))
    } else {
        guess_everything_paths().into_iter().find(|p| p.is_file())
    };
    let Some(exe) = candidate else {
        return false;
    };
    std::process::Command::new(exe)
        .arg("-startup")
        .spawn()
        .is_ok()
}

#[cfg(not(windows))]
pub fn launch_everything(_everything_exe: &str) -> bool {
    false
}

/// `es.exe` 查询的硬超时。
///
/// # 数值依据
///
/// 模块文档记录的实测：`es.exe -version`（纯启动，无查询）= 121~135ms。
/// 3 秒是 20 倍余量 —— 覆盖「Everything 刚启动索引还没热」的慢路径，
/// 又远小于用户能忍受的热键无响应时间。
///
/// 超过这个值不是「再等等就好」，是「引擎快假死了」：这条调用链跑在主循环里，
/// 卡住会让**所有热键失效**。
pub const ES_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(3000);

/// 轮询子进程退出的间隔。
///
/// 20ms 是折中：比 `es.exe` 正常耗时（~130ms）小一个量级，
/// 最多多等 20ms；又不至于空转烧 CPU。
const POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(20);

/// 启动子进程并在超时内等它结束；超时则 kill 掉。
///
/// # 为什么不用 `Command::output()`
///
/// `output()` 阻塞到子进程退出，没有超时。这条调用链最终跑在引擎主循环里
/// （`invoke_action` → `main.rs` 主循环，无 `thread::spawn`），
/// `es.exe` 一旦卡住，主循环停转 —— 所有热键失效，用户只能杀进程。
///
/// # 返回
///
/// * `Ok(Some(Output))` —— 进程在超时内正常结束
/// * `Ok(None)` —— 超时，进程已被 kill
/// * `Err(io::Error)` —— 进程根本没起来
///
/// # 为什么必须 kill 而不是直接返回
///
/// 不 kill 会留下孤儿 `es.exe`。虽然它最终会自己退出，
/// 但插件可能反复触发查询，几十个僵尸进程会拖慢整机。
fn run_with_timeout(
    cmd: &mut std::process::Command,
    timeout: std::time::Duration,
) -> std::io::Result<Option<std::process::Output>> {
    use std::io::Read;
    use std::time::Instant;

    let mut child = cmd.spawn()?;

    // 🔴 必须**立刻**起读线程，不能等子进程退出再读。
    //
    // # 上一版错在哪
    //
    // 上一版在 `try_wait` 返回 `Some` 之后才 `read_to_end`。看似合理，实际是死锁：
    // Windows 管道缓冲区约 64 KiB，子进程输出超过它就会**阻塞在写上**，
    // 永远不退出 ⇒ `try_wait` 永远返回 `None` ⇒ 我们判定超时并 kill。
    // 结果是「结果多的时候反而报超时」—— `run_with_timeout_handles_large_output`
    // 就是这样红的（给了 20 秒仍在写管道上卡死）。
    //
    // 正确做法：spawn 之后立刻把 stdout/stderr 交给独立线程读完，
    // 主线程只管轮询退出状态。这样管道永远有人消费，不会堵。
    //
    // 用 `Option` 而不是直接 move：超时分支也要 join 它们（否则线程泄漏），
    // 而那个分支在循环里，直接 move 会触发「循环内重复 move」编译错误。
    let mut stdout_handle = child.stdout.take().map(|mut s| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            buf
        })
    });
    let mut stderr_handle = child.stderr.take().map(|mut s| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            buf
        })
    });

    let start = Instant::now();
    loop {
        match child.try_wait()? {
            Some(status) => {
                // 进程已退出；join 读线程取回缓冲。
                let stdout = stdout_handle
                    .take()
                    .and_then(|h| h.join().ok())
                    .unwrap_or_default();
                let stderr = stderr_handle
                    .take()
                    .and_then(|h| h.join().ok())
                    .unwrap_or_default();
                return Ok(Some(std::process::Output {
                    status,
                    stdout,
                    stderr,
                }));
            }
            None => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait(); // 回收，避免僵尸
                                          // 读线程会因管道关闭而自行结束。超时场景下内容无意义，
                                          // 但必须 join —— 否则线程泄漏。
                    if let Some(h) = stdout_handle.take() {
                        let _ = h.join();
                    }
                    if let Some(h) = stderr_handle.take() {
                        let _ = h.join();
                    }
                    return Ok(None);
                }
                std::thread::sleep(POLL_INTERVAL);
            }
        }
    }
}

/// 构造 `es.exe` 的参数表（纯函数，可单测）。
///
/// # 🔴 为什么单独抽出来
///
/// `-n <max>` 是**必须**的：不带上限时英文短词会导出数万条
/// （实测 `"ge"` = 72,870 条 / 9.4 MB），逐行处理会拖死引擎线程。
///
/// 这条约束原来由一个 AHK 探针守护（`max_results_probe.ahk`）。
/// AHK 退场后探针被删 —— 若这里没有对应测试，就是**净损失**。
/// 抽成纯函数后可以直接断言参数表，不需要真的启动 es.exe。
///
/// # 参数顺序不能变
///
/// `-sort` 必须在检索词**之前**：`normalize_query` 可能给检索词前置 `--`，
/// es.exe 把 `--` 之后的一切当位置参数 —— 排在后面的 `-sort` 会被当成
/// 要搜索的文字。顺序错了不会报错，只会**搜不到东西**。
fn build_es_args(
    max: u32,
    sort: Option<&crate::essort::EsSortArgs>,
    normalized: &str,
) -> Vec<String> {
    let mut argv: Vec<String> = vec![
        "-n".to_string(),
        max.to_string(),
        // 只输出完整路径（一行一条），避免解析多列。
        "-full-path-and-name".to_string(),
        // 连路径一起匹配 —— 与主通道（0x40C / IPC3 MATCH_PATH）保持一致。
        //
        // 2026-12-05 实测：`-p` **不增加耗时**（hexora 125ms→112ms、
        // keyflux 113ms→115ms；ecopaste 107ms→200ms 只是因为要多返回 1000 条而非 3 条）。
        //
        // 为什么必须一致：两条通道对同一查询给出不同结果集，用户会看到
        // 「搜索时好时坏」。实测 `keyfluxsource` 在回落通道 = 0 条、
        // 主通道 = 2 条 —— 这类不一致必须消灭。
        "-p".to_string(),
    ];
    if let Some(s) = sort {
        argv.extend(s.to_args());
    }
    // `--` 已在 `normalize_query` 里按需前置，这里作为**单个参数**传入。
    // es.exe 把 `-- -setup` 视为一个位置参数（含空格），
    // 与 AHK 拼命令行 `-- "-setup"` 等价。
    argv.push(normalized.to_string());
    argv
}

/// 把用户输入的检索词归一成 es.exe 能安全接受的形式。
///
/// 对应 `EverythingProviders.ahk:246-254` 的 `_QuerySuffix`：
///
/// ```ahk
/// _QuerySuffix(query) {
///   q := Trim(RegExReplace(query, "\s+", " "), " ")   ; ① 折叠空白
///   q := StrReplace(q, '"', " ")                        ; ② 双引号换空格
///   if (q = "")
///     return ""
///   if (SubStr(q, 1, 1) = "-")
///     return ' -- "' q '"'                              ; ③ 以 - 开头则前置 --
///   return ' "' q '"'
/// }
/// ```
///
/// # 🔴 为什么必须做（实测 2026-11-29）
///
/// 直接传 `-setup` 给 es.exe：
///
/// ```text
/// es.exe -n 3 -full-path-and-name -setup
/// → Error 6: Unknown switch.      (exit 6)
/// ```
///
/// 加 `--` 之后：
///
/// ```text
/// es.exe -n 3 -full-path-and-name -- -setup
/// → Error 8: Everything IPC not found.   (exit 8)
/// ```
///
/// 第二个错误是「Everything 没运行」，与检索词无关 —— 说明 `-setup`
/// 已经被正确当成**检索词**而不是开关。这就是 `--` 的作用：
/// 官方约定的「到此为止，后面都是位置参数」。
///
/// # 三步各自的理由
///
/// 1. **折叠空白**：`Command::arg` 不会把参数拆成多个，但用户从别处
///    粘贴的检索词常带换行/制表符，Everything 的匹配语义里它们是普通
///    分隔符，折叠成单个空格才与 AHK 一致。
/// 2. **双引号换空格**：命令行里我们**自己**会加一对引号包住检索词，
///    用户输入里的引号会提前闭合，让后面的内容变成新的命令行参数。
///    换成空格而不是直接删掉，是为了不把 `foo"bar` 粘成 `foobar`。
/// 3. **前置 `--`**：见上面的实测。
///
/// # 返回空串的含义
///
/// 归一后为空（用户只输了空格或引号）⇒ 返回空串，调用方**不该调用 es.exe**。
/// 空检索词会让 es.exe 导出全部文件。
pub fn normalize_query(q: &str) -> String {
    // ① 折叠空白：把任意空白序列压成单个空格，再掐掉首尾
    let collapsed = q.split_whitespace().collect::<Vec<_>>().join(" ");
    // ② 双引号换空格
    let unquoted = collapsed.replace('"', " ");
    // 再折叠一次：上一步可能造出连续空格
    let cleaned = unquoted.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() {
        return String::new();
    }
    // ③ 以 `-` 开头时前置 `--`，告诉 es.exe「后面不是开关」
    if cleaned.starts_with('-') {
        format!("-- {cleaned}")
    } else {
        cleaned
    }
}
/// 用 `es.exe` 查一次（降级通道）。
///
/// # 参数
///
/// - `es`：`es.exe` 路径
/// - `query`：检索词
/// - `max`：条数上限（AHK 用 1000，见 `esession::MAX_RESULTS` 的注释）
///
/// # 返回
///
/// `(name, path, is_folder)` 三元组列表。路径来自 `es.exe -full-path-and-name`。
///
/// 🔴 **必须带 `-n` 上限**：不带的话英文短词会导出数万条（实测 `"ge"` = 72,870 条 / 9.4 MB），
/// 逐行处理会拖死引擎线程（`main.ahk:44-47` 的实测记录）。
pub fn query_es(
    es: &Path,
    query: &str,
    max: u32,
) -> Result<Vec<(String, String, bool)>, crate::esmessages::EsError> {
    query_es_sorted(es, query, max, None)
}

/// 同 [`query_es`]，但带排序参数（ESE-05）。
///
/// # 为什么单独一个函数而不是给 `query_es` 加参数
///
/// `query_es` 已被 `esearchcmd` 与若干测试调用。加一个 `Option` 参数会让
/// 每个调用点都要写 `None`，而那些调用点**本来就该带排序** ——
/// 真正的默认是「从 ini 读排序」，不是「不排序」。
///
/// 所以保留 `query_es` 作为「不带排序」的显式形式（测试用），
/// 生产路径走本函数。
pub fn query_es_sorted(
    es: &Path,
    query: &str,
    max: u32,
    sort: Option<crate::essort::EsSortArgs>,
) -> Result<Vec<(String, String, bool)>, crate::esmessages::EsError> {
    use std::process::{Command, Stdio};

    // Windows 上隐藏控制台窗口 —— 不加的话每查一次闪一个黑框。
    #[cfg(windows)]
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    // 🔴 ESE-07（2026-11-29 审计）：检索词必须先归一。
    //
    // 不归一时 `-setup` 会被 es.exe 当成开关（实测 `Error 6: Unknown switch`）；
    // 含双引号时会让命令行解析歧义。见 `normalize_query` 的文档。
    let normalized = normalize_query(query);
    // 归一后为空 = 用户只输了空白/引号。空检索词会让 es.exe 导出全部文件，
    // 所以直接返回空结果，不启动进程。
    if normalized.is_empty() {
        return Ok(Vec::new());
    }

    // 🔴 ESE-05（2026-11-29 审计）：把 GUI 的排序设置传给 es.exe。
    //
    // 不传时 es 默认名称升序，而 Everything GUI 默认「最近修改降序」。
    // 配合 `-n` 截断，两组前 N 条完全不同 —— 这正是 2026-09-25 的报障：
    // 「命令框结果与 Everything GUI 不一致」。
    //
    // # 参数顺序
    //
    // `-sort` 必须在**检索词之前**：`normalize_query` 可能给检索词前置 `--`，
    // 而 es.exe 把 `--` 之后的一切都当位置参数 —— 排在后面的 `-sort` 会
    // 变成检索词的一部分，被当成要搜索的文字。
    //
    // 所以先攒参数再一次性 `args()`，而不是边算边 `arg()`。
    let argv = build_es_args(max, sort.as_ref(), &normalized);

    let mut cmd = Command::new(es);
    cmd.args(&argv)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    // 🔴 ESE-08（2026-11-29 审计）：按退出码分类，而不是统一一句「失败」。
    //
    // 旧实现只判 `status.success()`，把「Everything 没运行」和「导出文件写不进去」
    // 压成同一句错误 —— 而用户要做的事完全不同：前者去启动 Everything，
    // 后者查磁盘权限。分类见 `esmessages::EsError::from_exit_code`。
    //
    // 启动异常（找不到 exe）单独归为 `NotFound`：`Command::output` 失败
    // 说明进程根本没起来，与「起来了但退出码非 0」是两种故障。
    // 🔴 主循环阻塞防护：es.exe 卡住时必须能超时放弃。
    //
    // # 为什么不能直接用 cmd.output()
    //
    // `output()` 会一直等到子进程退出。而这条调用链最终跑在**主循环里**：
    //   kf.everything.query → invoke_action（main.rs:2426，无 thread::spawn）→ 主循环
    // es.exe 一旦不返回，主循环停转 —— 所有热键失效，用户只能杀进程。
    //
    // 真实会发生的场景：Everything 正在重建索引（百万文件可达数十秒）、
    // 磁盘忙或机械盘休眠唤醒、es.exe 版本不兼容等 IPC 响应。
    //
    // 正常耗时实测 121~136ms（见模块文档），3 秒是 20 倍余量：
    // 真卡住时宁可返回「超时」让插件走回落，也不能让引擎假死。
    let out = match run_with_timeout(&mut cmd, ES_TIMEOUT) {
        Ok(Some(o)) => o,
        Ok(None) => return Err(crate::esmessages::EsError::Timeout),
        Err(_) => return Err(crate::esmessages::EsError::NotFound),
    };
    if let Some(err) = crate::esmessages::EsError::from_exit_code(out.status.code().unwrap_or(-1)) {
        return Err(err);
    }

    let text = String::from_utf8_lossy(&out.stdout);
    let mut hits = Vec::new();
    for line in text.lines() {
        let path = line.trim();
        if path.is_empty() {
            continue;
        }
        // 文件名 = 最后一个分隔符之后。
        let name = path.rsplit(['\\', '/']).next().unwrap_or(path).to_string();
        // 目录判定：Everything 的 -full-path-and-name 不标类型，
        // 用文件系统探测（这也是 AHK 的做法，逐行 FileExist）。
        let is_folder = Path::new(path).is_dir();
        hits.push((name, path.to_string(), is_folder));
    }
    Ok(hits)
}

/// 从选中内容里提取搜索种子（ESE-02）。
///
/// # 对应 AHK
///
/// `EverythingSession.ahk:286`：
/// ```ahk
/// seed := (sel.type = "file") ? this._FirstBaseName(sel.content) : sel.content
/// ```
/// 然后 `:292` 做 `Trim(seed, " `t`r`n")`。
///
/// # 语义
///
/// - **文件选中**（资源管理器里选了一个文件）：取**首个** basename。
///   用户在 Everything 里想找的是文件名，不是整条路径。
/// - **文本选中**：原样使用（用户选了什么就搜什么）。
/// - 两者都做首尾空白裁剪（含 `\r\n`）。
///
/// 多选文件时只取第一个：AHK 的 `_FirstBaseName` 也是只取首行，
/// 因为检索框里塞多个文件名只会搜不到任何东西。
pub fn seed_from_selection(kind: crate::selection::SelectionKind, content: &str) -> String {
    use crate::selection::SelectionKind;
    let raw = match kind {
        SelectionKind::File => {
            // 多选时 content 是换行分隔的路径列表，取首行。
            let first = content.lines().next().unwrap_or("");
            first.rsplit(['\\', '/']).next().unwrap_or(first)
        }
        SelectionKind::Text => content,
    };
    // 与 AHK `Trim(seed, " `t`r`n")` 同口径：只裁首尾的这几种字符。
    raw.trim_matches(|c| c == ' ' || c == '\t' || c == '\r' || c == '\n')
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_es_prefers_configured_path() {
        // 配置里给了存在的文件就用它。
        let tmp = std::env::temp_dir().join("kf-es-test.exe");
        std::fs::write(&tmp, b"x").unwrap();
        let got = resolve_es(&tmp.to_string_lossy(), "");
        assert_eq!(got.as_deref(), Some(tmp.as_path()));
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn resolve_es_ignores_nonexistent_configured_path() {
        // 配置写了但文件不存在 → 继续往下探，不能返回一个不存在的路径。
        let got = resolve_es("Z:\\nope\\es.exe", "");
        assert!(got.is_none() || got.as_deref() != Some(Path::new("Z:\\nope\\es.exe")));
    }

    /// ESE-02：文件选中取**首个 basename**（不是整条路径）。
    ///
    /// AHK `EverythingSession.ahk:286`：`(sel.type = "file") ? this._FirstBaseName(...)`。
    /// 用户选中 `C:\Users\a\report.docx` 后按空格，检索词应是 `report.docx`。
    #[test]
    fn seed_from_file_selection_takes_first_basename() {
        use crate::selection::SelectionKind;
        assert_eq!(
            seed_from_selection(SelectionKind::File, r"C:\Users\a\report.docx"),
            "report.docx"
        );
        // 正斜杠也要认（用户配置/不同来源可能混用）。
        assert_eq!(
            seed_from_selection(SelectionKind::File, "C:/a/b.txt"),
            "b.txt"
        );
        // 裸文件名（没有分隔符）原样返回。
        assert_eq!(
            seed_from_selection(SelectionKind::File, "plain.txt"),
            "plain.txt"
        );
    }

    /// 多选文件只取第一个 —— 检索框里塞多个文件名搜不到任何东西。
    #[test]
    fn seed_from_multi_file_selection_takes_only_the_first() {
        use crate::selection::SelectionKind;
        let content = "C:\\a\\one.txt\nC:\\b\\two.txt\nC:\\c\\three.txt";
        assert_eq!(seed_from_selection(SelectionKind::File, content), "one.txt");
    }

    /// 文本选中原样使用，只裁首尾空白（含 `\r\n`，AHK 的 Trim 口径）。
    #[test]
    fn seed_from_text_selection_is_trimmed_but_not_split() {
        use crate::selection::SelectionKind;
        assert_eq!(
            seed_from_selection(SelectionKind::Text, "  hello world  "),
            "hello world",
            "中间的空格必须保留"
        );
        assert_eq!(
            seed_from_selection(SelectionKind::Text, "\r\n  foo\t\r\n"),
            "foo"
        );
        // 多行文本**不**截断（文本选中与文件选中的语义不同）。
        assert_eq!(
            seed_from_selection(SelectionKind::Text, "line1\nline2"),
            "line1\nline2"
        );
    }

    /// 空选中得到空种子 —— 调用方据此「什么都不做」。
    #[test]
    fn seed_from_empty_selection_is_empty() {
        use crate::selection::SelectionKind;
        assert_eq!(seed_from_selection(SelectionKind::File, ""), "");
        assert_eq!(seed_from_selection(SelectionKind::Text, "   "), "");
    }
    #[test]
    fn name_is_extracted_from_both_separators() {
        // es.exe 输出用反斜杠，但用户配置里可能混正斜杠。
        let cases = [
            ("C:\\a\\b.txt", "b.txt"),
            ("C:/a/b.txt", "b.txt"),
            ("b.txt", "b.txt"),
        ];
        for (path, want) in cases {
            let got = path.rsplit(['\\', '/']).next().unwrap();
            assert_eq!(got, want, "路径 {path}");
        }
    }

    // ── ESE-07：检索词归一

    /// 以 `-` 开头的检索词必须前置 `--`。
    ///
    /// 实测：不前置时 `es.exe ... -setup` 返回 `Error 6: Unknown switch`。
    #[test]
    fn leading_dash_gets_double_dash_prefix() {
        assert_eq!(normalize_query("-setup"), "-- -setup");
        assert_eq!(normalize_query("--help"), "-- --help");
        assert_eq!(normalize_query("-a -b"), "-- -a -b");
    }

    /// 不以 `-` 开头时不加前缀。
    #[test]
    fn plain_query_has_no_prefix() {
        assert_eq!(normalize_query("setup"), "setup");
        assert_eq!(normalize_query("a b c"), "a b c");
        assert_eq!(normalize_query("文件 名"), "文件 名");
    }

    /// 空白折叠：连续空白压成一个空格，首尾掐掉。
    #[test]
    fn whitespace_is_collapsed() {
        assert_eq!(normalize_query("  a   b  "), "a b");
        assert_eq!(normalize_query("a\tb"), "a b", "制表符也是空白");
        assert_eq!(normalize_query("a\nb"), "a b", "换行也是空白");
        assert_eq!(normalize_query("a\r\nb"), "a b");
    }

    /// 双引号换成空格，不是直接删掉。
    ///
    /// 直接删会让 `foo\"bar` 粘成 `foobar` —— 两个词的匹配语义变成
    /// 一个不存在的词，结果为空且用户无从理解。
    #[test]
    fn double_quotes_become_spaces_not_removed() {
        assert_eq!(normalize_query("\"foo bar\""), "foo bar");
        assert_eq!(normalize_query("foo\"bar"), "foo bar", "不能粘成 foobar");
        assert_eq!(normalize_query("a\"\"b"), "a b", "连续引号也折叠");
    }

    /// 只含空白或引号时返回空串。
    ///
    /// 调用方据此**不启动 es.exe** —— 空检索词会让它导出全部文件。
    #[test]
    fn blank_query_becomes_empty() {
        assert_eq!(normalize_query(""), "");
        assert_eq!(normalize_query("   "), "");
        assert_eq!(normalize_query("\t\n"), "");
        assert_eq!(normalize_query("\"\""), "");
        assert_eq!(normalize_query("  \"  \"  "), "");
    }

    /// 归一后以 `-` 开头才加 `--`，不是看原始输入。
    ///
    /// `  -setup` 原始输入首字符是空格，但归一后是 `-setup`，必须加前缀。
    #[test]
    fn prefix_check_happens_after_trimming() {
        assert_eq!(normalize_query("  -setup"), "-- -setup");
        assert_eq!(normalize_query("\t-setup\n"), "-- -setup");
    }

    /// 引号归一后可能露出 `-`，也要加前缀。
    #[test]
    fn prefix_check_happens_after_quote_replacement() {
        // `"-setup` → 引号换空格 → ` -setup` → 折叠 → `-setup` → 加前缀
        assert_eq!(normalize_query("\"-setup"), "-- -setup");
    }

    /// 中文检索词不受影响（回归保护）。
    #[test]
    fn chinese_query_passes_through() {
        assert_eq!(normalize_query("项目 方案"), "项目 方案");
        assert_eq!(normalize_query(" 报告.pdf "), "报告.pdf");
    }

    /// 🔴 resolve_es 必须能找到插件自带的 bin/es.exe。
    ///
    /// 这条守护 2026-11-30 实测到的缺陷：注释写了「插件 bin/」这一步，
    /// 实现却漏了，导致用户的 Everything 装在别处（Scoop）时
    /// es.exe 解析成 None —— 搜索通道建不起来，按空格没反应。
    #[test]
    fn resolve_es_finds_plugin_bundled_copy() {
        let root = std::env::temp_dir().join(format!(
            "kf-es-{:?}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let bin = root
            .join("data")
            .join("plugins")
            .join("everything_search")
            .join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let es = bin.join("es.exe");
        std::fs::write(&es, b"stub").unwrap();

        // Everything 装在别处（同目录没有 es.exe）—— 模拟 Scoop 布局
        let ev = root.join("tools").join("Everything").join("everything.exe");
        std::fs::create_dir_all(ev.parent().unwrap()).unwrap();
        std::fs::write(&ev, b"stub").unwrap();

        let found = resolve_es("", ev.to_string_lossy().as_ref());
        assert!(
            found.is_some(),
            "应从插件 bin/ 找到 es.exe，实际 None（root={})",
            root.display()
        );
        assert_eq!(found.unwrap(), es);

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 配置里明确写了的优先于插件 bin/。
    #[test]
    fn configured_es_wins_over_bundled() {
        let root = std::env::temp_dir().join(format!(
            "kf-es2-{:?}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let bin = root
            .join("data")
            .join("plugins")
            .join("everything_search")
            .join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("es.exe"), b"stub").unwrap();

        let custom = root.join("custom").join("es.exe");
        std::fs::create_dir_all(custom.parent().unwrap()).unwrap();
        std::fs::write(&custom, b"stub").unwrap();

        let ev = root.join("Everything").join("everything.exe");
        std::fs::create_dir_all(ev.parent().unwrap()).unwrap();
        std::fs::write(&ev, b"stub").unwrap();

        let found = resolve_es(
            custom.to_string_lossy().as_ref(),
            ev.to_string_lossy().as_ref(),
        );
        assert_eq!(found.unwrap(), custom, "配置的路径优先");

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 🔴 `-n <max>` 必须出现在参数表里 —— 这是「英文短词导出数万条」
    /// 那次事故的守门测试。
    ///
    /// 原来由 `data/plugins/everything_search/tests/max_results_probe.ahk` 守护。
    /// AHK 退场、探针删除后，这条测试接替它。
    #[test]
    fn args_always_carry_result_limit() {
        let a = build_es_args(1000, None, "ge");
        assert_eq!(a[0], "-n", "第一个参数必须是 -n");
        assert_eq!(a[1], "1000", "-n 后面跟条数");
        assert!(a.contains(&"-full-path-and-name".to_string()));

        // 不同上限都要正确带入
        let b = build_es_args(3, None, "x");
        assert_eq!(b[1], "3");
        let c = build_es_args(kf_max(), None, "y");
        assert_eq!(c[1], kf_max().to_string());
    }

    /// 回落通道必须带 `-p`，与主通道的 MATCH_PATH 保持一致。
    ///
    /// 守护的是「两条通道对同一查询给出同一结果集」——缺了 `-p`，
    /// 路径关键词（如目录名）在回落时全部搜不到，用户看到「搜索时好时坏」。
    #[test]
    fn args_always_match_path() {
        let a = build_es_args(1000, None, "ge");
        assert!(a.contains(&"-p".to_string()), "回落通道必须带 -p：{a:?}");
        // 加了 -p 也不能破坏「检索词在最后」这条铁律。
        assert_eq!(a.last().unwrap(), "ge", "检索词必须仍是最后一个参数：{a:?}");
    }

    fn kf_max() -> u32 {
        crate::esession::MAX_RESULTS
    }

    /// 🔴 检索词必须是**最后一个**参数。
    ///
    /// 顺序错了不会报错，只会搜不到东西：`normalize_query` 可能前置 `--`，
    /// es.exe 把 `--` 之后的一切当位置参数 —— 排在检索词后面的开关
    /// 会被当成要搜索的文字。
    /// 🔴 超时必须真的杀掉子进程并返回 None，而不是一直等。
    ///
    /// 用一个必然超时的命令（ping 一个不存在的主机 / 长 sleep）验证。
    /// 这条守护的是「主循环不会被 es.exe 卡死」——引擎假死的根因之一。
    #[test]
    #[cfg(windows)]
    fn run_with_timeout_kills_long_running_child() {
        use std::process::Command;
        use std::time::{Duration, Instant};

        // `ping -n 10 127.0.0.1` 约 9 秒；给 300ms 超时，必然触发 kill
        let mut cmd = Command::new("ping");
        cmd.args(["-n", "10", "127.0.0.1"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        let start = Instant::now();
        let r = run_with_timeout(&mut cmd, Duration::from_millis(300));
        let elapsed = start.elapsed();

        assert!(r.is_ok(), "启动应成功: {r:?}");
        assert!(r.unwrap().is_none(), "超时应返回 None");
        assert!(
            elapsed < Duration::from_secs(3),
            "必须在超时附近返回，不能等满 9 秒: {elapsed:?}"
        );
    }

    /// 正常结束的子进程应返回 Some(Output)，且 stdout 内容完整。
    ///
    /// 负向对照：若实现把「任何结束」都当超时，这条会红。
    #[test]
    #[cfg(windows)]
    fn run_with_timeout_returns_output_for_fast_child() {
        use std::process::Command;
        use std::time::Duration;

        let mut cmd = Command::new("cmd");
        cmd.args(["/c", "echo kf-timeout-probe"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        let r = run_with_timeout(&mut cmd, Duration::from_secs(10));
        let out = r.expect("启动应成功").expect("应正常结束，不该超时");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            text.contains("kf-timeout-probe"),
            "stdout 应完整读到: {text:?}"
        );
    }

    /// 大量输出时不能因为管道写满而死锁。
    ///
    /// Windows 管道缓冲区约 64 KiB。若实现只在进程退出后才读 stdout，
    /// 输出超过缓冲区时子进程会阻塞在写上，双方互等 ⇒ 误判超时。
    #[test]
    #[cfg(windows)]
    fn run_with_timeout_handles_large_output() {
        use std::process::Command;
        use std::time::Duration;

        // 造 ~200 KiB 输出，远超 64 KiB 管道缓冲
        let mut cmd = Command::new("cmd");
        cmd.args([
            "/c",
            "for /L %i in (1,1,5000) do @echo 0123456789012345678901234567890123456789",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());

        let r = run_with_timeout(&mut cmd, Duration::from_secs(20));
        let out = r.expect("启动应成功").expect("大输出不该被误判为超时");
        assert!(
            out.stdout.len() > 64 * 1024,
            "应读到超过管道缓冲的数据，实际 {} 字节",
            out.stdout.len()
        );
    }

    #[test]
    fn query_is_always_the_last_argument() {
        let a = build_es_args(100, None, "-- -setup");
        assert_eq!(a.last().unwrap(), "-- -setup");
        // 不硬编码个数：开关会增减（例如后来加的 -p），
        // 唯一不变量是「检索词在最后、且恰好出现一次」。
        assert_eq!(
            a.iter().filter(|x| *x == "-- -setup").count(),
            1,
            "检索词只能出现一次：{a:?}"
        );
        assert!(
            !a[..a.len() - 1].contains(&"-- -setup".to_string()),
            "检索词之前不得有它"
        );

        let b = build_es_args(100, None, "普通词");
        assert_eq!(b.last().unwrap(), "普通词");
    }

    /// 探测路径必须包含 Scoop 的 `current` 形态。
    ///
    /// 真实事故（2026-12-12）：配置存的是 `tubatools\1.9.1\...`，
    /// Scoop 升级到 1.9.3 后目录消失，命令框进搜索模式后完全没有候选。
    /// 根因是绝对路径里带版本号 —— `current` 是稳定软链接，不会失效。
    #[test]
    fn guess_includes_scoop_current_paths() {
        let paths = guess_everything_paths();
        let has_scoop = paths.iter().any(|p| {
            p.to_string_lossy().contains("scoop")
                && p.to_string_lossy().contains("current")
                && p.file_name()
                    .map(|n| n.eq_ignore_ascii_case("everything.exe"))
                    == Some(true)
        });
        assert!(
            has_scoop,
            "探测路径应包含 Scoop current 形态，实际: {paths:?}"
        );
    }

    /// 探测路径不得包含带版本号的 Scoop 目录（那正是失效根源）。
    #[test]
    fn guess_has_no_version_pinned_scoop_path() {
        let paths = guess_everything_paths();
        for p in &paths {
            let s = p.to_string_lossy();
            // `apps\everything\1.2.3\` 这种形态一律不允许出现在探测结果里。
            let versioned = s
                .split(['\\', '/'])
                .any(|seg| seg.starts_with('1') || seg.starts_with('2'))
                && s.contains("apps");
            assert!(
                !versioned || s.contains("current"),
                "探测路径不该带版本号: {s}"
            );
        }
    }

    /// 配置路径失效时，`launch_everything` 应回落到探测而不是直接 false。
    ///
    /// 无法断言「真的拉起了」（CI 没有 Everything），但可以断言
    /// **不会因为路径是垃圾就崩溃**，且返回值是 bool 而非 panic。
    #[test]
    fn launch_with_bogus_path_does_not_panic() {
        let r = launch_everything("Z:\\nonexistent\\Everything.exe");
        // 返回值本身不重要；重要的是不 panic、不卡住。
        let _ = r;
    }

    /// 空路径同样不能 panic。
    #[test]
    fn launch_with_empty_path_does_not_panic() {
        let _ = launch_everything("");
    }

    /// 本机实测回归：探测必须能找到「被打包在工具集里」的 Everything。
    ///
    /// 真实事故（2026-12-12）：Everything 被 tubatools 打包在
    /// `app/src/Tools/其他工具/Everything/` 下，既不在标准 Program Files，
    /// 也不在 `scoop/apps/everything/current`。探测只覆盖前两种形态时，
    /// 用户看到「命令框进搜索模式后完全没有候选」。
    ///
    /// 本测试只在真能找到时断言（CI 无 Everything 时跳过），
    /// 避免把环境差异变成假红。
    #[test]
    fn guess_finds_actually_installed_everything() {
        let paths = guess_everything_paths();
        let found = paths.iter().find(|p| p.is_file());
        if found.is_none() {
            // CI / 未安装环境：跳过（不是失败）。
            return;
        }
        let p = found.unwrap();
        assert!(
            p.file_name()
                .map(|n| n.to_string_lossy().eq_ignore_ascii_case("everything.exe"))
                == Some(true),
            "找到的应是 everything.exe，实际 {p:?}"
        );
    }

    /// 端到端：配置路径失效时，探测必须能给出可用的 Everything 路径。
    ///
    /// 这是用户报障的直接复现：配置里存的是失效的版本号路径，
    /// 引擎必须靠探测找到真货，否则搜索模式永远空白。
    #[test]
    fn stale_config_falls_back_to_discovered_path() {
        // 模拟用户的失效配置
        let stale = "D:\\PortableApps\\Scoop\\apps\\tubatools\\1.9.1\\app\\src\\Tools\\其他工具\\Everything\\everything.exe";
        assert!(!Path::new(stale).is_file(), "前提：这个旧路径应已失效");

        // 探测必须给出一个真实存在的路径（本机装了 Everything 时）
        let discovered = guess_everything_paths().into_iter().find(|p| p.is_file());
        if discovered.is_none() {
            return; // 未安装环境跳过
        }
        let found = discovered.unwrap();
        assert!(found.is_file(), "探测结果必须是真实文件: {found:?}");
        assert!(
            !found.to_string_lossy().contains("1.9.1"),
            "探测不该返回带旧版本号的路径: {found:?}"
        );
    }
}
