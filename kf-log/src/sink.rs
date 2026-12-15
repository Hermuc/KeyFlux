//! 文件 sink：追加写、按大小轮转、保留固定份数归档、错误镜像。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::level::Level;
use crate::time;

/// 轮转策略：`max_bytes == 0` 表示不轮转；`keep_backups == 0` 表示归档时只保留当前文件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RotationPolicy {
    pub max_bytes: u64,
    pub keep_backups: usize,
}

impl RotationPolicy {
    pub const fn new(max_bytes: u64, keep_backups: usize) -> Self {
        Self {
            max_bytes,
            keep_backups,
        }
    }

    pub const fn unlimited() -> Self {
        Self {
            max_bytes: 0,
            keep_backups: 0,
        }
    }
}

const FLUSH_INTERVAL: Duration = Duration::from_secs(1);
const EARLY_FLUSH_BYTES: usize = 256 * 1024;

struct FileTarget {
    path: PathBuf,
    bytes: u64,
    policy: RotationPolicy,
    warned_rotate: bool,
}

impl FileTarget {
    fn new(path: PathBuf, bytes: u64, policy: RotationPolicy) -> Self {
        Self {
            path,
            bytes,
            policy,
            warned_rotate: false,
        }
    }

    fn write_batch(&mut self, lines: &[String]) {
        if lines.is_empty() {
            return;
        }
        let batch_bytes: u64 = lines.iter().map(|line| line.len() as u64 + 1).sum();
        // 触发条件两种都要覆盖：
        //   ① 现有文件 + 本批 > 上限（正常增长到阈值）；
        //   ② 现有文件**已**超上限（上次轮转失败/外部写入/单批超大）——
        //      旧实现额外要求 `self.bytes > 0`，空文件写入超大单批时永不轮转，
        //      之后每批都只会继续撑大同一个文件。
        if self.policy.max_bytes > 0
            && (self.bytes.saturating_add(batch_bytes) > self.policy.max_bytes
                || self.bytes > self.policy.max_bytes)
        {
            self.rotate();
        }
        let Ok(mut file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        else {
            return;
        };
        let mut written = 0u64;
        for line in lines {
            if file.write_all(line.as_bytes()).is_err() || file.write_all(b"\n").is_err() {
                break;
            }
            written = written.saturating_add(line.len() as u64 + 1);
        }
        let _ = file.flush();
        self.bytes = self.bytes.saturating_add(written);
    }

    fn rotate(&mut self) {
        match fs::metadata(&self.path) {
            Ok(meta) if meta.len() > 0 => {}
            _ => return,
        }
        let Some(archive) = self.archive_path() else {
            return;
        };
        match fs::rename(&self.path, &archive) {
            Ok(()) => {
                self.bytes = 0;
                self.warned_rotate = false;
                self.prune_backups();
            }
            Err(e) => {
                if !self.warned_rotate {
                    self.warned_rotate = true;
                    let line = format!(
                        "{} [WARN ] [kf-log] 日志轮转失败（{}）: {e}; 继续写入当前文件",
                        time::now_stamp(),
                        self.path.display()
                    );
                    if let Ok(mut file) = OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&self.path)
                    {
                        let _ = file.write_all(line.as_bytes());
                        let _ = file.write_all(b"\n");
                        self.bytes = self.bytes.saturating_add(line.len() as u64 + 1);
                    }
                }
            }
        }
    }

    fn split_name(path: &Path) -> (String, String) {
        let name = path
            .file_name()
            .and_then(|part| part.to_str())
            .unwrap_or("log");
        match name.rsplit_once('.') {
            Some((stem, ext)) => (stem.to_string(), format!(".{ext}")),
            None => (name.to_string(), String::new()),
        }
    }

    fn archive_path(&self) -> Option<PathBuf> {
        let dir = self.path.parent()?;
        let (stem, ext) = Self::split_name(&self.path);
        let stamp = time::archive_stamp();
        let base = format!("{stem}.{stamp}");
        let mut candidate = dir.join(format!("{base}{ext}"));
        let mut seq = 1u32;
        while candidate.exists() {
            candidate = dir.join(format!("{base}-{seq}{ext}"));
            seq += 1;
            if seq > 10_000 {
                return None;
            }
        }
        Some(candidate)
    }

    fn is_archive_of(&self, candidate: &str) -> bool {
        let (stem, ext) = Self::split_name(&self.path);
        let active_name = self
            .path
            .file_name()
            .and_then(|part| part.to_str())
            .unwrap_or("");
        candidate != active_name
            && candidate.starts_with(&format!("{stem}."))
            && candidate.ends_with(&ext)
            && is_timestamp_middle(candidate, stem.len() + 1, ext.len())
    }

    /// 归档排序键：(19 字符时间戳, 序号)；无 `-N` 后缀的 base 序号为 0。
    fn archive_sort_key(&self, name: &str) -> (String, u32) {
        let (stem, ext) = Self::split_name(&self.path);
        let start = stem.len() + 1;
        if name.len() < start + 19 + ext.len() {
            return (name.to_string(), 0);
        }
        let body = &name[start..name.len() - ext.len()];
        let stamp = body[..19].to_string();
        let seq = if body.len() == 19 {
            0
        } else {
            body[19..]
                .strip_prefix('-')
                .and_then(|digits| digits.parse::<u32>().ok())
                .unwrap_or(u32::MAX)
        };
        (stamp, seq)
    }

    fn prune_backups(&self) {
        let Some(dir) = self.path.parent() else {
            return;
        };
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        let mut names: Vec<String> = entries
            .filter_map(|entry| entry.ok())
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| self.is_archive_of(name))
            .collect();
        // 归档名固定为 `<stem>.<YYYYMMDD-HHMMSS-mmm>[-N].<ext>`。
        // 不能直接按字符串排序：同毫秒时 base `...000.log` 与 `...000-1.log`
        // 的字典序里 `-`(45) < `.`(46)，会把**最新的** `-N` 排到 base 前面，
        // 从而在保留 N 份时删错文件。按 (时间戳, 数字序号) 排序才是时间序。
        names.sort_by_key(|name| self.archive_sort_key(name));
        let keep = self.policy.keep_backups;
        if names.len() > keep {
            for name in names.iter().take(names.len() - keep) {
                let _ = fs::remove_file(dir.join(name));
            }
        }
    }
}

/// 归档名中的时间戳必须是 19 字符 `YYYYMMDD-HHMMSS-mmm`（可带 `-N` 序号）。
fn is_timestamp_middle(name: &str, start: usize, ext_len: usize) -> bool {
    if name.len() < start + 19 + ext_len {
        return false;
    }
    let body = &name[start..name.len() - ext_len];
    let bytes = body.as_bytes();
    if bytes.len() < 19 || bytes[8] != b'-' || bytes[15] != b'-' {
        return false;
    }
    let digit_ranges = [0..8usize, 9..15, 16..19];
    for range in digit_ranges {
        if !bytes[range].iter().all(|b| b.is_ascii_digit()) {
            return false;
        }
    }
    let rest = &body[19..];
    if rest.is_empty() {
        return true;
    }
    let Some(seq) = rest.strip_prefix('-') else {
        return false;
    };
    !seq.is_empty() && seq.bytes().all(|b| b.is_ascii_digit())
}

/// 进程内日志写盘状态：主日志缓冲写，错误日志即时镜像。
pub struct Sink {
    main: Option<FileTarget>,
    error: Option<FileTarget>,
    pending: Vec<String>,
    pending_bytes: usize,
    last_flush: Instant,
}

/// 尝试准备文件目标；主日志打不开时返回可读错误信息但仍返回可用的 Sink（不 panic）。
pub fn prepare(
    main_file: Option<&Path>,
    main_policy: RotationPolicy,
    error_file: Option<&Path>,
    error_policy: RotationPolicy,
) -> (Sink, Option<String>) {
    let mut main_error = None;
    let main = match main_file {
        Some(path) => match open_target(path, main_policy) {
            Ok(target) => Some(target),
            Err(e) => {
                main_error = Some(format!(
                    "无法打开日志文件，本次运行不会记录主日志。\n\n路径：{}\n错误：{e}\n\n不影响使用，但出问题时将难以排查。",
                    path.display()
                ));
                None
            }
        },
        None => None,
    };
    let mut error_error = None;
    let error = match error_file {
        Some(path) => match open_target(path, error_policy) {
            Ok(target) => Some(target),
            Err(e) => {
                error_error = Some(format!(
                    "无法打开错误镜像日志：{}（{e}）；本次只写主日志。",
                    path.display()
                ));
                None
            }
        },
        None => None,
    };
    let sink = Sink {
        main,
        error,
        pending: Vec::new(),
        pending_bytes: 0,
        last_flush: Instant::now(),
    };
    let combined = match (main_error, error_error) {
        (Some(a), Some(b)) => Some(format!("{a}\n{b}")),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };
    (sink, combined)
}

fn open_target(path: &Path, policy: RotationPolicy) -> std::io::Result<FileTarget> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            fs::create_dir_all(dir)?;
        }
    }
    let file = OpenOptions::new().create(true).append(true).open(path)?;
    let bytes = file.metadata().map(|meta| meta.len()).unwrap_or(0);
    drop(file);
    Ok(FileTarget::new(path.to_path_buf(), bytes, policy))
}

impl Sink {
    pub fn push(&mut self, level: Level, line: String) {
        if level == Level::Error {
            if let Some(err) = self.error.as_mut() {
                err.write_batch(std::slice::from_ref(&line));
            }
        }
        self.pending_bytes = self.pending_bytes.saturating_add(line.len() + 1);
        self.pending.push(line);
    }

    pub fn should_early_flush(&self) -> bool {
        self.pending_bytes >= EARLY_FLUSH_BYTES
    }

    pub fn flush_if_due(&mut self, now: Instant) {
        if now.duration_since(self.last_flush) >= FLUSH_INTERVAL {
            self.flush_now(now);
        }
    }

    pub fn flush_now(&mut self, now: Instant) {
        if !self.pending.is_empty() {
            if let Some(main) = self.main.as_mut() {
                main.write_batch(&self.pending);
            }
            self.pending.clear();
            self.pending_bytes = 0;
        }
        self.last_flush = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("kf-log-test-{label}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("创建测试目录");
        dir
    }

    #[test]
    fn rotates_by_size_and_keeps_backup_count() {
        let dir = temp_dir("rotate");
        let main = dir.join("app.log");
        let policy = RotationPolicy::new(100, 2);
        let (mut sink, err) = prepare(Some(&main), policy, None, RotationPolicy::unlimited());
        assert!(err.is_none());
        for i in 0..12 {
            sink.push(
                Level::Info,
                format!("line-{i:02}-abcdefghijklmnopqrstuvwxyz"),
            );
            sink.flush_now(Instant::now());
        }
        let names: Vec<String> = fs::read_dir(&dir)
            .expect("读目录")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            names.iter().any(|name| name == "app.log"),
            "活动文件必须存在: {names:?}"
        );
        let archives = names
            .iter()
            .filter(|name| {
                name.as_str() != "app.log" && name.starts_with("app.") && name.ends_with(".log")
            })
            .count();
        assert_eq!(archives, 2, "应只保留两份归档: {names:?}");
        let content = fs::read_to_string(&main).expect("读活动文件");
        assert!(!content.is_empty(), "活动文件应包含最新内容");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn error_lines_go_to_error_mirror_only_for_errors() {
        let dir = temp_dir("mirror");
        let main = dir.join("engine.log");
        let error = dir.join("engine_error.log");
        let (mut sink, err) = prepare(
            Some(&main),
            RotationPolicy::unlimited(),
            Some(&error),
            RotationPolicy::unlimited(),
        );
        assert!(err.is_none());
        sink.push(Level::Info, "info-line".to_string());
        sink.push(Level::Error, "error-line".to_string());
        sink.flush_now(Instant::now());
        let main_text = fs::read_to_string(&main).expect("读主日志");
        let err_text = fs::read_to_string(&error).expect("读错误日志");
        assert!(main_text.contains("info-line"));
        assert!(main_text.contains("error-line"));
        assert!(err_text.contains("error-line"));
        assert!(!err_text.contains("info-line"));
        let _ = fs::remove_dir_all(&dir);
    }

    /// 已有文件超过上限时必须轮转（即便本批很小）。
    #[test]
    fn rotates_when_current_file_already_exceeds_limit() {
        let dir = temp_dir("overlimit");
        let main = dir.join("big.log");
        let policy = RotationPolicy::new(50, 2);
        std::fs::write(&main, "x".repeat(500)).expect("预置超限文件");
        let (mut sink, err) = prepare(Some(&main), policy, None, RotationPolicy::unlimited());
        assert!(err.is_none());
        sink.push(Level::Info, "after".to_string());
        sink.flush_now(Instant::now());
        let names: Vec<String> = fs::read_dir(&dir)
            .expect("读目录")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            names
                .iter()
                .any(|name| name.starts_with("big.") && name != "big.log"),
            "超限文件应被归档: {names:?}"
        );
        let active = fs::read_to_string(&main).expect("读活动文件");
        assert!(active.contains("after"), "新内容应写入新建的活动文件");
        assert!(active.len() < 500, "活动文件应是轮转后的新文件: {active:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// 同毫秒归档必须按数字序号删除最旧的 base，而不是按字典序误删新归档。
    #[test]
    fn prune_orders_same_millisecond_archives_numerically() {
        let dir = temp_dir("order");
        let main = dir.join("app.log");
        fs::write(&main, "active").expect("写活动文件");
        let archives = [
            "app.20260101-000000-000.log",
            "app.20260101-000000-000-1.log",
            "app.20260101-000000-000-2.log",
        ];
        for name in archives {
            fs::write(dir.join(name), "x").expect("写归档");
        }
        let target = FileTarget::new(main.clone(), 0, RotationPolicy::new(100, 2));
        target.prune_backups();
        assert!(!dir.join(archives[0]).exists(), "最旧的 base 应被删除");
        assert!(dir.join(archives[1]).exists(), "较新的 -1 应保留");
        assert!(dir.join(archives[2]).exists(), "最新的 -2 应保留");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unwritable_error_mirror_reports_error_but_keeps_main() {
        let dir = temp_dir("errmirror");
        let main = dir.join("engine.log");
        let bad_error = dir.join("not-a-file");
        fs::create_dir_all(&bad_error).expect("建目录占位");
        let (mut sink, err) = prepare(
            Some(&main),
            RotationPolicy::unlimited(),
            Some(&bad_error),
            RotationPolicy::unlimited(),
        );
        assert!(err.is_some(), "错误镜像打不开时应返回错误说明");
        sink.push(Level::Error, "still-main".to_string());
        sink.flush_now(Instant::now());
        let main_text = fs::read_to_string(&main).expect("读主日志");
        assert!(main_text.contains("still-main"), "主日志必须继续工作");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unwritable_main_path_returns_error_not_panic() {
        let dir = temp_dir("fail");
        let (mut sink, err) = prepare(
            Some(&dir),
            RotationPolicy::unlimited(),
            None,
            RotationPolicy::unlimited(),
        );
        assert!(err.is_some(), "目录路径应打不开并返回错误说明");
        sink.push(Level::Error, "still-safe".to_string());
        sink.flush_now(Instant::now());
        let _ = fs::remove_dir_all(&dir);
    }
}
