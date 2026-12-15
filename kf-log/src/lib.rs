//! KeyFlux 零依赖日志底座（std-only）。
//!
//! 提供：级别过滤、统一格式（UTC 毫秒时间戳 + 级别 + target）、按大小轮转与保留、
//! 错误镜像、panic / 启动期致命日志、热路径有界非阻塞队列、运行期级别文件。
//! 不依赖任何第三方 crate，无 `unsafe`。

mod format;
mod level;
mod queue;
mod sink;
mod time;

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};

pub use format::DEFAULT_MAX_LINE_CHARS;
pub use level::Level;
pub use sink::RotationPolicy;

/// 主日志默认单文件上限（8 MiB）。
pub const DEFAULT_MAIN_MAX_BYTES: u64 = 8 * 1024 * 1024;
/// 错误镜像默认单文件上限（2 MiB）。
pub const DEFAULT_ERROR_MAX_BYTES: u64 = 2 * 1024 * 1024;
/// 默认保留的归档份数。
pub const DEFAULT_KEEP_BACKUPS: usize = 4;
/// 运行期/环境变量级别名。
pub const LEVEL_ENV: &str = "KF_LOG_LEVEL";

/// 日志配置。字段可公开修改，或用 builder 方法链式设置。
#[derive(Debug, Clone)]
pub struct LogConfig {
    /// 进程/组件名（target 为空时的兜底显示）。
    pub component: String,
    /// 主日志路径；None = 仅控制台（受 `mirror_console` 控制）。
    pub main_file: Option<PathBuf>,
    /// 错误镜像路径（Error 及以上同时写入）；None = 不镜像。
    pub error_file: Option<PathBuf>,
    /// 显式级别；None = 按 环境变量 > 级别文件 > 构建默认 解析。
    pub level: Option<Level>,
    pub main_rotation: RotationPolicy,
    pub error_rotation: RotationPolicy,
    pub max_line_chars: usize,
    /// 同时回显到 stdout（用 write_all，不会因 broken pipe panic）。
    pub mirror_console: bool,
    /// 每条日志立即刷盘（低频进程用；引擎主循环保持 false 走每秒批刷）。
    pub auto_flush: bool,
    /// 运行期级别文件（单行 error/warn/info/debug/trace）；None = 不监听。
    pub level_file: Option<PathBuf>,
}

impl LogConfig {
    /// 文件日志配置：自动推导 error_file=None、级别文件=`<日志目录>/log-level.txt`。
    pub fn new(component: impl Into<String>, main_file: impl Into<PathBuf>) -> Self {
        let main_file = main_file.into();
        let level_file = main_file.parent().map(|dir| dir.join("log-level.txt"));
        Self {
            component: component.into(),
            main_file: Some(main_file),
            error_file: None,
            level: None,
            main_rotation: RotationPolicy::new(DEFAULT_MAIN_MAX_BYTES, DEFAULT_KEEP_BACKUPS),
            error_rotation: RotationPolicy::new(DEFAULT_ERROR_MAX_BYTES, DEFAULT_KEEP_BACKUPS),
            max_line_chars: DEFAULT_MAX_LINE_CHARS,
            mirror_console: false,
            auto_flush: false,
            level_file,
        }
    }

    /// 仅控制台输出（无日志文件）。
    pub fn console_only(component: impl Into<String>) -> Self {
        Self {
            component: component.into(),
            main_file: None,
            error_file: None,
            level: None,
            main_rotation: RotationPolicy::unlimited(),
            error_rotation: RotationPolicy::unlimited(),
            max_line_chars: DEFAULT_MAX_LINE_CHARS,
            mirror_console: true,
            auto_flush: false,
            level_file: None,
        }
    }

    pub fn with_error_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.error_file = Some(path.into());
        self
    }

    pub fn with_level(mut self, level: Option<Level>) -> Self {
        self.level = level;
        self
    }

    pub fn with_mirror_console(mut self, mirror_console: bool) -> Self {
        self.mirror_console = mirror_console;
        self
    }

    pub fn with_auto_flush(mut self, auto_flush: bool) -> Self {
        self.auto_flush = auto_flush;
        self
    }
}

struct Logger {
    config: LogConfig,
    max_level: AtomicU8,
    state: Mutex<sink::Sink>,
    queue: queue::HotQueue,
}

static LOGGER: OnceLock<Logger> = OnceLock::new();
static PANIC_HOOK_INSTALLED: AtomicBool = AtomicBool::new(false);

/// 解析环境变量 `KF_LOG_LEVEL`。
pub fn level_from_env() -> Option<Level> {
    std::env::var(LEVEL_ENV)
        .ok()
        .and_then(|value| Level::parse(&value))
}

/// 从级别文件读取级别（第一条非空行；文件缺失/非法返回 None）。
pub fn level_from_file(path: &Path) -> Option<Level> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .and_then(Level::parse)
}

/// 启动级别优先级：显式参数 > 环境变量 > 级别文件 > 构建默认。
pub fn resolve_initial_level(explicit: Option<Level>, level_file: Option<&Path>) -> Level {
    explicit
        .or_else(level_from_env)
        .or_else(|| level_file.and_then(level_from_file))
        .unwrap_or_else(Level::default_for_build)
}

/// 初始化全局日志器。重复调用幂等；主日志打不开时返回 Err 但仍保留可用部分。
pub fn init(mut config: LogConfig) -> Result<(), String> {
    if LOGGER.get().is_some() {
        return Ok(());
    }
    let level = resolve_initial_level(config.level, config.level_file.as_deref());
    config.level = Some(level);
    let (sink, main_error) = sink::prepare(
        config.main_file.as_deref(),
        config.main_rotation,
        config.error_file.as_deref(),
        config.error_rotation,
    );
    let logger = Logger {
        config,
        max_level: AtomicU8::new(level as u8),
        state: Mutex::new(sink),
        queue: queue::HotQueue::new(),
    };
    if LOGGER.set(logger).is_err() {
        return Ok(());
    }
    match main_error {
        Some(message) => Err(message),
        None => Ok(()),
    }
}

/// 全局日志器是否已初始化。
pub fn is_initialized() -> bool {
    LOGGER.get().is_some()
}

/// 当前级别上限是否允许输出该级别。
pub fn enabled(level: Level) -> bool {
    LOGGER
        .get()
        .map(|logger| (level as u8) <= logger.max_level.load(Ordering::Relaxed))
        .unwrap_or(false)
}

/// 当前生效的级别（未初始化返回 None）。
pub fn current_level() -> Option<Level> {
    let logger = LOGGER.get()?;
    Level::from_u8(logger.max_level.load(Ordering::Relaxed))
}

/// 运行期修改级别上限。
pub fn set_level(level: Level) {
    if let Some(logger) = LOGGER.get() {
        logger.max_level.store(level as u8, Ordering::Relaxed);
    }
}

/// 轮询级别文件；若内容合法且发生变化则应用并返回新级别。
pub fn poll_level_file() -> Option<Level> {
    let logger = LOGGER.get()?;
    let path = logger.config.level_file.as_deref()?;
    let new_level = level_from_file(path)?;
    if current_level() == Some(new_level) {
        return None;
    }
    set_level(new_level);
    Some(new_level)
}

fn format_record(logger: &Logger, level: Level, target: &str, message: &str) -> String {
    format::format_line(
        &logger.config.component,
        level,
        target,
        message,
        logger.config.max_line_chars,
    )
}

fn mirror_line(line: &str) {
    use std::io::Write;
    let mut stdout = std::io::stdout();
    let _ = stdout.write_all(line.as_bytes());
    let _ = stdout.write_all(b"\n");
    let _ = stdout.flush();
}

fn emit_line(logger: &Logger, level: Level, line: String) {
    if logger.config.mirror_console {
        mirror_line(&line);
    }
    let mut state = logger
        .state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    state.push(level, line);
    if level == Level::Error || logger.config.auto_flush || state.should_early_flush() {
        state.flush_now(std::time::Instant::now());
    }
}

/// 直接写入一条日志（格式化参数；级别禁用时零分配）。
pub fn log(level: Level, target: &str, args: fmt::Arguments<'_>) {
    let Some(logger) = LOGGER.get() else {
        return;
    };
    if !enabled(level) {
        return;
    }
    let message = format::message_from_args(args);
    let line = format_record(logger, level, target, &message);
    emit_line(logger, level, line);
}

/// 直接写入一条已格式化的日志（兼容旧调用点：`format!` 在调用侧完成）。
pub fn log_owned(level: Level, target: &str, message: impl Into<String>) {
    let Some(logger) = LOGGER.get() else {
        return;
    };
    if !enabled(level) {
        return;
    }
    let message = message.into();
    let line = format_record(logger, level, target, &message);
    emit_line(logger, level, line);
}

/// 非阻塞入队一条日志（钩子回调/热路径用；禁用时零分配）。
pub fn enqueue(level: Level, target: &str, args: fmt::Arguments<'_>) {
    let Some(logger) = LOGGER.get() else {
        return;
    };
    if !enabled(level) {
        return;
    }
    let message = format::message_from_args(args);
    let line = format_record(logger, level, target, &message);
    logger.queue.try_push(level, line);
}

/// 非阻塞入队一条已格式化日志（兼容旧调用点）。
///
/// 🔴 调用方在热路径（低级键盘钩子回调）里不要用本函数配 `format!`：
/// 参数在调用前就已求值，级别禁用时那一次 `format!` 仍然会分配。
/// 热路径请用 [`try_log_owned_lazy`]（或 `kf_log::try_log_*!` 宏）。
pub fn try_log_owned(level: Level, target: &str, message: impl Into<String>) {
    let Some(logger) = LOGGER.get() else {
        return;
    };
    if !enabled(level) {
        return;
    }
    let message = message.into();
    let line = format_record(logger, level, target, &message);
    logger.queue.try_push(level, line);
}

/// 非阻塞入队，消息由闭包惰性生成：**级别禁用时闭包不执行、不分配**。
///
/// 这是低级键盘钩子回调里唯一安全的“带格式化”入口。
pub fn try_log_owned_lazy(level: Level, target: &str, make: impl FnOnce() -> String) {
    let Some(logger) = LOGGER.get() else {
        return;
    };
    if !enabled(level) {
        return;
    }
    let message = make();
    let line = format_record(logger, level, target, &message);
    logger.queue.try_push(level, line);
}

/// 主循环取出队列并写入 sink；队列溢出会补一条 WARN 汇总。
pub fn drain() {
    let Some(logger) = LOGGER.get() else {
        return;
    };
    let (mut entries, dropped) = logger.queue.take();
    if entries.is_empty() && dropped == 0 {
        return;
    }
    if dropped > 0 {
        let message =
            format!("日志队列溢出，丢弃 {dropped} 行（钩子热路径不阻塞，宁可丢日志不丢按键）");
        let line = format_record(logger, Level::Warn, "kf-log", &message);
        entries.push((Level::Warn, line));
    }
    if logger.config.mirror_console {
        for (_, line) in &entries {
            mirror_line(line);
        }
    }
    let mut state = logger
        .state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut flush_now = false;
    for (level, line) in entries {
        if level == Level::Error {
            flush_now = true;
        }
        state.push(level, line);
    }
    if flush_now || logger.config.auto_flush || state.should_early_flush() {
        state.flush_now(std::time::Instant::now());
    }
}

/// 到点才刷盘（主循环调用）。
pub fn flush_if_due() {
    let Some(logger) = LOGGER.get() else {
        return;
    };
    let mut state = logger
        .state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    state.flush_if_due(std::time::Instant::now());
}

/// 无条件把队列与缓冲全部刷盘（退出/关键节点调用）。
pub fn flush() {
    let Some(logger) = LOGGER.get() else {
        return;
    };
    drain();
    let mut state = logger
        .state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    state.flush_now(std::time::Instant::now());
}

fn append_direct(path: &Path, line: &str) {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(dir);
        }
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = file.write_all(line.as_bytes());
        let _ = file.write_all(b"\n");
        let _ = file.flush();
    }
}

/// 启动早期（全局日志器未初始化/不可用）的致命/错误日志直写：主日志 + 错误镜像。
/// 尽力而为，失败静默，绝不 panic。
pub fn write_early_error(
    main_file: Option<&Path>,
    error_file: Option<&Path>,
    component: &str,
    target: &str,
    message: &str,
) {
    let line = format::format_line(
        component,
        Level::Error,
        target,
        message,
        DEFAULT_MAX_LINE_CHARS,
    );
    if let Some(main) = main_file {
        append_direct(main, &line);
    }
    if let Some(error) = error_file {
        append_direct(error, &line);
    }
}

/// 安装全局 panic hook：保留既有 stderr 输出，并把 `[panic]` 同步写入主日志与错误镜像。
/// 幂等；锁不可用时走独立句柄直写，绝不再加锁。
pub fn install_panic_hook() {
    if PANIC_HOOK_INSTALLED.swap(true, Ordering::SeqCst) {
        return;
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        previous(info);
        write_panic(info);
    }));
}

fn write_panic(info: &std::panic::PanicHookInfo<'_>) {
    let payload = if let Some(text) = info.payload().downcast_ref::<&str>() {
        (*text).to_string()
    } else if let Some(text) = info.payload().downcast_ref::<String>() {
        text.clone()
    } else {
        "<non-string panic payload>".to_string()
    };
    let location = match info.location() {
        Some(loc) => format!("{}:{}:{}", loc.file(), loc.line(), loc.column()),
        None => "<unknown>".to_string(),
    };
    let thread = std::thread::current();
    let thread_name = thread.name().unwrap_or("<unnamed>");
    let message = format!("thread={thread_name} at {location}\n    {payload}");

    let Some(logger) = LOGGER.get() else {
        return;
    };
    let line = format_record(logger, Level::Error, "panic", &message);
    if let Ok(mut state) = logger.state.try_lock() {
        if logger.config.mirror_console {
            mirror_line(&line);
        }
        state.push(Level::Error, line.clone());
        state.flush_now(std::time::Instant::now());
        return;
    }
    if let Some(main) = logger.config.main_file.as_deref() {
        append_direct(main, &line);
    }
    if let Some(error) = logger.config.error_file.as_deref() {
        append_direct(error, &line);
    }
}

/// 直接写一条日志（格式化参数；级别禁用时零分配）。
#[macro_export]
macro_rules! log_error {
    (target: $target:expr, $($arg:tt)*) => {{
        if $crate::enabled($crate::Level::Error) {
            $crate::log($crate::Level::Error, $target, format_args!($($arg)*));
        }
    }};
    ($($arg:tt)*) => {{
        if $crate::enabled($crate::Level::Error) {
            $crate::log($crate::Level::Error, module_path!(), format_args!($($arg)*));
        }
    }};
}

#[macro_export]
macro_rules! log_warn {
    (target: $target:expr, $($arg:tt)*) => {{
        if $crate::enabled($crate::Level::Warn) {
            $crate::log($crate::Level::Warn, $target, format_args!($($arg)*));
        }
    }};
    ($($arg:tt)*) => {{
        if $crate::enabled($crate::Level::Warn) {
            $crate::log($crate::Level::Warn, module_path!(), format_args!($($arg)*));
        }
    }};
}

#[macro_export]
macro_rules! log_info {
    (target: $target:expr, $($arg:tt)*) => {{
        if $crate::enabled($crate::Level::Info) {
            $crate::log($crate::Level::Info, $target, format_args!($($arg)*));
        }
    }};
    ($($arg:tt)*) => {{
        if $crate::enabled($crate::Level::Info) {
            $crate::log($crate::Level::Info, module_path!(), format_args!($($arg)*));
        }
    }};
}

#[macro_export]
macro_rules! log_debug {
    (target: $target:expr, $($arg:tt)*) => {{
        if $crate::enabled($crate::Level::Debug) {
            $crate::log($crate::Level::Debug, $target, format_args!($($arg)*));
        }
    }};
    ($($arg:tt)*) => {{
        if $crate::enabled($crate::Level::Debug) {
            $crate::log($crate::Level::Debug, module_path!(), format_args!($($arg)*));
        }
    }};
}

#[macro_export]
macro_rules! log_trace {
    (target: $target:expr, $($arg:tt)*) => {{
        if $crate::enabled($crate::Level::Trace) {
            $crate::log($crate::Level::Trace, $target, format_args!($($arg)*));
        }
    }};
    ($($arg:tt)*) => {{
        if $crate::enabled($crate::Level::Trace) {
            $crate::log($crate::Level::Trace, module_path!(), format_args!($($arg)*));
        }
    }};
}

/// 非阻塞入队（热路径用；队列满/锁竞争即丢弃并计数）。
#[macro_export]
macro_rules! try_log_error {
    (target: $target:expr, $($arg:tt)*) => {{
        if $crate::enabled($crate::Level::Error) {
            $crate::enqueue($crate::Level::Error, $target, format_args!($($arg)*));
        }
    }};
    ($($arg:tt)*) => {{
        if $crate::enabled($crate::Level::Error) {
            $crate::enqueue($crate::Level::Error, module_path!(), format_args!($($arg)*));
        }
    }};
}

#[macro_export]
macro_rules! try_log_warn {
    (target: $target:expr, $($arg:tt)*) => {{
        if $crate::enabled($crate::Level::Warn) {
            $crate::enqueue($crate::Level::Warn, $target, format_args!($($arg)*));
        }
    }};
    ($($arg:tt)*) => {{
        if $crate::enabled($crate::Level::Warn) {
            $crate::enqueue($crate::Level::Warn, module_path!(), format_args!($($arg)*));
        }
    }};
}

#[macro_export]
macro_rules! try_log_info {
    (target: $target:expr, $($arg:tt)*) => {{
        if $crate::enabled($crate::Level::Info) {
            $crate::enqueue($crate::Level::Info, $target, format_args!($($arg)*));
        }
    }};
    ($($arg:tt)*) => {{
        if $crate::enabled($crate::Level::Info) {
            $crate::enqueue($crate::Level::Info, module_path!(), format_args!($($arg)*));
        }
    }};
}

#[macro_export]
macro_rules! try_log_debug {
    (target: $target:expr, $($arg:tt)*) => {{
        if $crate::enabled($crate::Level::Debug) {
            $crate::enqueue($crate::Level::Debug, $target, format_args!($($arg)*));
        }
    }};
    ($($arg:tt)*) => {{
        if $crate::enabled($crate::Level::Debug) {
            $crate::enqueue($crate::Level::Debug, module_path!(), format_args!($($arg)*));
        }
    }};
}

#[macro_export]
macro_rules! try_log_trace {
    (target: $target:expr, $($arg:tt)*) => {{
        if $crate::enabled($crate::Level::Trace) {
            $crate::enqueue($crate::Level::Trace, $target, format_args!($($arg)*));
        }
    }};
    ($($arg:tt)*) => {{
        if $crate::enabled($crate::Level::Trace) {
            $crate::enqueue($crate::Level::Trace, module_path!(), format_args!($($arg)*));
        }
    }};
}

/// 热路径惰性入队：级别禁用时闭包不执行（零分配）。
///
/// ```ignore
/// kf_log::try_log_lazy!(kf_log::Level::Info, "engine/key", "vk=0x{:02X}", vk);
/// ```
#[macro_export]
macro_rules! try_log_lazy {
    ($level:expr, $target:expr, $($arg:tt)*) => {{
        $crate::try_log_owned_lazy($level, $target, || format!($($arg)*));
    }};
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_file_reads_first_nonempty_line() {
        let dir = std::env::temp_dir().join(format!("kf-log-level-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("创建测试目录");
        let path = dir.join("log-level.txt");
        std::fs::write(&path, "\n  debug  \nignored\n").expect("写级别文件");
        assert_eq!(level_from_file(&path), Some(Level::Debug));
        std::fs::write(&path, "not-a-level\n").expect("写非法级别");
        assert_eq!(level_from_file(&path), None);
        let missing = dir.join("missing.txt");
        assert_eq!(level_from_file(&missing), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 惰性入口：级别禁用时闭包不被执行（热路径零分配契约）。
    #[test]
    fn lazy_log_skips_closure_when_level_disabled() {
        // 未初始化全局日志器 ⇒ enabled() 恒为 false，等价于级别禁用。
        let called = std::cell::Cell::new(false);
        try_log_owned_lazy(Level::Error, "test", || {
            called.set(true);
            "boom".to_string()
        });
        try_log_owned_lazy(Level::Trace, "test", || {
            called.set(true);
            "boom".to_string()
        });
        assert!(!called.get(), "禁用级别不得执行消息闭包（否则仍会分配）");
    }

    #[test]
    fn explicit_level_beats_file() {
        let dir =
            std::env::temp_dir().join(format!("kf-log-level-precedence-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("创建测试目录");
        let path = dir.join("log-level.txt");
        std::fs::write(&path, "trace\n").expect("写级别文件");
        assert_eq!(
            resolve_initial_level(Some(Level::Warn), Some(&path)),
            Level::Warn
        );
        assert_eq!(resolve_initial_level(None, Some(&path)), Level::Trace);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
