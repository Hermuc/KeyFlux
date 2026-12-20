//! 插件目录轮询：文件变化后让主循环重新加载插件。
//!
//! # 为什么轮询而不是 ReadDirectoryChangesW
//!
//! 插件目录是用户手改的，规模只有个位数到几十个文件；每 2 秒递归 stat 一次
//! 的成本远低于引入一个文件监听线程（后者还要处理缓冲区溢出、重命名、
//! 网络盘等一堆边界）。这里是「够用且可测」的选择：主循环只多一次
//! `Instant::elapsed`，扫描本身由本模块节流。
//!
//! # 指纹包含什么
//!
//! 只关心会被插件加载消费的文件：`plugin.json`。
//! 指纹 = (mtime_nanos, len)。mtime 分辨率不足时 len 变化兜底；
//! 同长度同纳秒的改写理论上漏报，概率可忽略（保存动作通常换 mtime）。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// 两次扫描的最小间隔。主循环每轮 5ms，本模块把开销压到 2 秒一次。
const POLL_INTERVAL: Duration = Duration::from_secs(2);

/// 插件目录监视器。
pub struct PluginWatch {
    root: PathBuf,
    last: BTreeMap<PathBuf, (u64, u64)>,
    last_check: Instant,
}

impl PluginWatch {
    /// 创建监视器并记录基线（首次 `take_changed` 不会误报启动时的文件）。
    pub fn new(root: PathBuf) -> Self {
        let last = scan(&root);
        Self {
            root,
            last,
            last_check: Instant::now(),
        }
    }

    /// 距上次检查超过 2 秒时扫描一次；有变化返回 true。
    pub fn take_changed(&mut self) -> bool {
        if self.last_check.elapsed() < POLL_INTERVAL {
            return false;
        }
        self.poll()
    }

    /// 立即扫描一次（测试用；生产走 `take_changed` 的节流）。
    pub fn poll(&mut self) -> bool {
        self.last_check = Instant::now();
        let now = scan(&self.root);
        if now != self.last {
            self.last = now;
            true
        } else {
            false
        }
    }
}

fn scan(root: &Path) -> BTreeMap<PathBuf, (u64, u64)> {
    let mut out = BTreeMap::new();
    walk(root, &mut out);
    out
}

fn walk(dir: &Path, out: &mut BTreeMap<PathBuf, (u64, u64)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            walk(&path, out);
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name != "plugin.json" {
            continue;
        }
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        out.insert(path, (mtime, meta.len()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_new_and_modified_manifests() {
        let root = std::env::temp_dir().join(format!("kf-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let mut watch = PluginWatch::new(root.clone());
        assert!(!watch.poll(), "空目录首次扫描不应报变化");

        let dir = root.join("hello");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("plugin.json");
        std::fs::write(&file, r#"{"id":"hello"}"#).unwrap();
        assert!(watch.poll(), "新增 plugin.json 应报变化");
        assert!(!watch.poll(), "无变化时不应重复报");

        std::fs::write(&file, r#"{"id":"hello","name":"x"}"#).unwrap();
        assert!(watch.poll(), "文件长度变化应报变化");

        let _ = std::fs::remove_dir_all(&root);
    }
}
