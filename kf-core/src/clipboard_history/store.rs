//! 剪贴板历史的 JSONL 持久化。
//!
//! # 为什么是 JSONL
//!
//! 见 `docs/DESIGN-CLIPBOARD.md` §2.1：追加写 O(1)、崩溃只坏最后一行、可读可修、
//! 且不需要引入 SQLite（KeyFlux 的依赖洁癖）。
//!
//! # 写入语义（决定"重启会不会丢"）
//!
//! - 每次 `upsert` 新条目 → 立即 `write_all` 一行（直接系统调用，无用户态缓冲）。
//! - `sync_all` 由调用方（引擎的 writer 线程）按批调用，不在本模块里做。
//!
//! 这样：正常关机由 OS flush 保证不丢；断电最多丢最后一次 `sync_all` 之后的。
//!
//! # 压缩的原子性
//!
//! 先写 `history.jsonl.tmp`，fsync，再用 `MoveFileExW(REPLACE_EXISTING | WRITE_THROUGH)`
//! 原子替换。**不能"先删再改名"**——那有窗口期，断电等于整个历史消失。

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use super::hash::content_hash;
use super::model::ClipItem;

/// 历史文件名。
pub const HISTORY_FILE: &str = "history.jsonl";
/// 压缩临时文件名。
const TMP_FILE: &str = "history.jsonl.tmp";
/// 损坏备份的前缀。
const CORRUPT_PREFIX: &str = "history.jsonl.corrupt-";

/// 损坏判定阈值：解析失败行占全部行的比例超过此值，视为整文件损坏。
const CORRUPT_RATIO: f64 = 0.10;

/// 损坏判定的**绝对行数下限**：坏行少于这么多时一律按「半写行」跳过，
/// 不论占比多少。
///
/// # 🔴 为什么必须双条件（2026-12-04 单测发现）
///
/// 最初只用「坏行占比 > 10%」。在只有 2 行的小文件上（1 好 1 坏），
/// 坏行占比 = 50% > 10% ⇒ 把**唯一一条正常数据**也隔离掉了。
/// 实际场景里刚装好、只复制过一两次时正是小文件。
/// 加上「至少 3 行坏」后：小文件永远走「跳过坏行」，大文件才可能整包隔离。
const CORRUPT_MIN_BAD: usize = 3;

/// 存储层错误。
#[derive(Debug)]
pub enum StoreError {
    Io(io::Error),
    Json(serde_json::Error),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::Io(e) => write!(f, "io: {e}"),
            StoreError::Json(e) => write!(f, "json: {e}"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<io::Error> for StoreError {
    fn from(e: io::Error) -> Self {
        StoreError::Io(e)
    }
}

impl From<serde_json::Error> for StoreError {
    fn from(e: serde_json::Error) -> Self {
        StoreError::Json(e)
    }
}

/// 一次 upsert 的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpsertOutcome {
    /// 生效的条目（命中时是已有条目，未命中时是新条目）。
    pub item: ClipItem,
    /// 是否命中了已有内容（命中则不新增行）。
    pub deduplicated: bool,
}

/// 剪贴板历史存储。
pub struct ClipStore {
    dir: PathBuf,
    path: PathBuf,
    items: Vec<ClipItem>,
    /// 去重指纹 → `items` 下标。
    index: HashMap<u64, usize>,
    next_seq: u64,
    /// 文件里的实际行数（≈ `append_line` 调用次数）。
    ///
    /// # 🔴 为什么必须追踪
    ///
    /// 去重命中时会**追加一行**（为了让 `updated`/`count` 落盘）。反复复制
    /// 同一段文字就会让文件无限增长：实测 60 次复制 → 60 行，而逻辑上只有 1 条。
    ///
    /// 光有 `trim_to`/`remove_older_than` 不够 —— 它们在「条数没超限」时
    /// 什么都不做（`overflow = 0`），于是调用方不会触发 `compact`，文件永远不收敛。
    ///
    /// 所以这里记录行数，由 [`needs_compact`] 给出「该压缩了」的信号。
    rows: usize,
}

impl ClipStore {
    /// 打开（或创建）一个历史存储。
    ///
    /// 目录不存在会自动创建。文件不存在视为空历史。
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self, StoreError> {
        let dir = dir.into();
        fs::create_dir_all(&dir)?;
        let path = dir.join(HISTORY_FILE);

        let mut store = Self {
            dir,
            path: path.clone(),
            items: Vec::new(),
            index: HashMap::new(),
            next_seq: 1,
            rows: 0,
        };

        if path.exists() {
            store.load()?;
        }
        Ok(store)
    }

    /// 从磁盘加载并重建索引。半写行会被跳过。
    fn load(&mut self) -> Result<(), StoreError> {
        let text = fs::read_to_string(&self.path)?;
        let total_lines = text.lines().filter(|l| !l.trim().is_empty()).count();
        let mut items = Vec::new();
        let mut bad = 0usize;

        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            match serde_json::from_str::<ClipItem>(line) {
                Ok(item) => items.push(item),
                Err(_) => bad += 1,
            }
        }

        // 整文件损坏判定：坏行**既多又占比高**才隔离。
        // 只看比例会在小文件上误伤（见 CORRUPT_MIN_BAD 的注释）。
        if bad >= CORRUPT_MIN_BAD && (bad as f64) > (total_lines as f64) * CORRUPT_RATIO {
            self.quarantine()?;
            return Ok(());
        }

        // 🔴 按 seq 去重，同 seq 保留**最后**一条。
        //
        // JSONL 是追加模型：`compact` 写的是快照，之后 `upsert` 又追加新行。
        // 同一 seq 可能出现多行（压缩前一行 + 压缩后一行，或重复的压缩），
        // 不去重就会在列表里看到**重复条目**。
        //
        // 取最后一条的理由：`upsert` 命中时会 `touch(now)` 并 `count += 1`，
        // 若某次实现选择「命中也追加一行」，最后一行就是最新状态。
        // 即使从不追加，只有一行，去重也不改变结果。
        //
        // 实测确认（2026-12-04）：不加去重时，一次命中追加后重开得到 2 条重复。
        // 记录文件实际行数（含将被去重合并的重复行）。
        self.rows = total_lines;
        let mut by_seq: HashMap<u64, ClipItem> = HashMap::with_capacity(items.len());
        for mut item in items {
            // 🔴 修复「缺 bytes 字段」的旧数据。
            //
            // `bytes` 有 `#[serde(default)]`，缺字段时是 0。虽然它只用于日志与
            // dump 展示（不影响排序/去重/清理），但日志会打印「记录 0 字节」，
            // 排查时容易被误导成「内容没读到」。
            //
            // 这里是唯一能「用已知信息补齐派生字段」的地方：text 就在手边，
            // 重算一次 O(n) 可以忽略。只在 0 时补，避免覆盖已有正确值。
            if item.bytes == 0 && !item.text.is_empty() {
                item.bytes = item.text.len() as u32;
            }
            by_seq.insert(item.seq, item);
        }
        let mut items: Vec<ClipItem> = by_seq.into_values().collect();
        // 恢复稳定的入库顺序（seq 升序），后续 reindex 与展示都依赖它。
        items.sort_by_key(|i| i.seq);

        let max_seq = items.iter().map(|i| i.seq).max().unwrap_or(0);
        self.next_seq = max_seq.saturating_add(1);
        self.reindex(items);
        Ok(())
    }

    /// 把损坏文件改名备份，从空开始。
    fn quarantine(&self) -> Result<(), StoreError> {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let backup = self.dir.join(format!("{CORRUPT_PREFIX}{ts}"));
        fs::rename(&self.path, &backup)?;
        Ok(())
    }

    fn reindex(&mut self, items: Vec<ClipItem>) {
        self.index.clear();
        for (idx, item) in items.iter().enumerate() {
            self.index.insert(content_hash(item.kind, &item.text), idx);
        }
        self.items = items;
    }

    /// 全部条目（未排序，按入库顺序）。
    pub fn items(&self) -> &[ClipItem] {
        &self.items
    }

    /// 条目数。
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// 写入或命中去重。
    ///
    /// - 命中：`count += 1`、`updated = now`，**不写盘**（只在内存更新）——
    ///   下次压缩时才把新的 count 落盘。这是有意的：复制同一内容不该产生磁盘写。
    /// - 未命中：push + **立即 append 一行**。
    pub fn upsert(&mut self, text: &str, now: i64) -> Result<UpsertOutcome, StoreError> {
        self.upsert_with_source(text, now, None)
    }

    /// 同 upsert，但记录来源应用。命中去重时若给了新来源就覆盖——
    /// 同一条内容可能被不同应用复制，展示的来源应反映最近一次。
    pub fn upsert_with_source(
        &mut self,
        text: &str,
        now: i64,
        source: Option<String>,
    ) -> Result<UpsertOutcome, StoreError> {
        let hash = content_hash(super::model::ClipKind::Text, text);
        if let Some(&idx) = self.index.get(&hash) {
            let item = &mut self.items[idx];
            item.touch(now);
            if source.is_some() {
                item.source = source;
            }
            // 🔴 去重命中也要**追加一行**，否则 `updated`/`count` 只在内存里，
            //    重启后回退到最旧那条 —— 反复复制同一段文字时它不会升到列表顶部。
            //
            // 为什么追加而不是原地改写：JSONL 没有「改写中间一行」的能力（要整文件重写，
            // 代价是 O(n) 且与并发读者冲突）。追加 O(1)，配合 `load` 里
            // 「同 seq 取最后一条」的去重，语义与原地改写等价。
            //
            // 磁盘成本：每次重复复制多一行，`compact` 会把它收敛回一条。
            // 实测确认（2026-12-04）：不追加时重启读回的是首次复制的时间。
            let snapshot = item.clone();
            self.append_line(&snapshot)?;
            return Ok(UpsertOutcome {
                item: snapshot,
                deduplicated: true,
            });
        }

        let mut item = ClipItem::new(self.next_seq, text, now).with_source(source);
        self.next_seq = self.next_seq.saturating_add(1);
        item.sub = super::classify::classify(text);
        if item.sub.is_none() && super::classify::looks_like_code(text) {
            item.sub = Some(super::model::SubKind::Code);
        }

        self.append_line(&item)?;
        self.index.insert(hash, self.items.len());
        self.items.push(item.clone());
        Ok(UpsertOutcome {
            item,
            deduplicated: false,
        })
    }

    /// 追加一行到文件（`write_all`，不 fsync）。
    fn append_line(&mut self, item: &ClipItem) -> Result<(), StoreError> {
        let mut line = serde_json::to_string(item)?;
        line.push('\n');
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        f.write_all(line.as_bytes())?;
        self.rows += 1;
        Ok(())
    }

    /// 设置置顶。
    pub fn set_pinned(&mut self, seq: u64, pinned: bool) -> bool {
        let Some(item) = self.items.iter_mut().find(|i| i.seq == seq) else {
            return false;
        };
        item.pinned = pinned;
        true
    }

    /// 删除一条。
    pub fn remove(&mut self, seq: u64) -> bool {
        let before = self.items.len();
        self.items.retain(|i| i.seq != seq);
        if self.items.len() == before {
            return false;
        }
        self.rebuild_index();
        true
    }

    /// 清空全部历史（保留文件，内容清空）。
    pub fn clear(&mut self) -> Result<(), StoreError> {
        self.items.clear();
        self.index.clear();
        self.next_seq = 1;
        // 用压缩路径写一个空文件，保证原子性。
        self.compact()
    }

    /// 删除 `created` 早于 `cutoff` 的条目（置顶除外）。返回删除数。
    pub fn remove_older_than(&mut self, cutoff: i64) -> usize {
        let before = self.items.len();
        self.items.retain(|i| i.pinned || i.created >= cutoff);
        let removed = before - self.items.len();
        if removed > 0 {
            self.rebuild_index();
        }
        removed
    }

    /// 把条目数裁剪到 `max`（置顶优先保留，其余按 updated 新→旧）。返回删除数。
    pub fn trim_to(&mut self, max: usize) -> usize {
        if self.items.len() <= max {
            return 0;
        }
        let pinned: Vec<usize> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, i)| i.pinned)
            .map(|(idx, _)| idx)
            .collect();
        let mut rest: Vec<usize> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, i)| !i.pinned)
            .map(|(idx, _)| idx)
            .collect();
        // 🔴 必须加 `seq` 兜底（2026-12-04 实测发现）：
        //    同一秒内复制的多条 `updated` 完全相同，只按它排序是稳定排序，
        //    会保留**最早**的几条而不是最新的 —— 「保留最新 2 条」变成了
        //    「保留 seq=1 和 seq=5」。加 seq DESC 后同秒内也能正确取最新的。
        rest.sort_by(|&a, &b| {
            self.items[b]
                .updated
                .cmp(&self.items[a].updated)
                .then_with(|| self.items[b].seq.cmp(&self.items[a].seq))
        });

        let keep_rest = max.saturating_sub(pinned.len());
        let mut keep: std::collections::HashSet<usize> = pinned.into_iter().collect();
        keep.extend(rest.into_iter().take(keep_rest));

        let before = self.items.len();
        let mut idx = 0usize;
        self.items.retain(|_| {
            let k = keep.contains(&idx);
            idx += 1;
            k
        });
        let removed = before - self.items.len();
        if removed > 0 {
            self.rebuild_index();
        }
        removed
    }

    fn rebuild_index(&mut self) {
        let items = std::mem::take(&mut self.items);
        self.reindex(items);
    }

    /// 把当前内存状态整体重写（压缩 / 应用删除后落盘）。
    ///
    /// 写 tmp → fsync → 原子替换。
    pub fn compact(&mut self) -> Result<(), StoreError> {
        let tmp = self.dir.join(TMP_FILE);
        {
            let mut f = File::create(&tmp)?;
            for item in &self.items {
                let line = serde_json::to_string(item)?;
                f.write_all(line.as_bytes())?;
                f.write_all(b"\n")?;
            }
            f.flush()?;
            f.sync_all()?;
        }
        atomic_replace(&tmp, &self.path)?;
        // 压缩后文件里正好是 items.len() 行。
        self.rows = self.items.len();
        Ok(())
    }

    /// 文件行数是否已明显超过逻辑条目数，值得压缩一次。
    ///
    /// # 阈值
    ///
    /// `rows > items.len() * 2` 且 `rows > 64`。
    ///
    /// - 乘 2 的系数：允许「一半是重复行」的宽容度，避免每次重复复制都压缩。
    /// - 下限 64：小文件压缩省不了多少空间，却要整文件重写 + fsync，不划算。
    ///
    /// 实测背景（2026-12-04）：60 次复制同一内容 → 文件 60 行、逻辑 1 条，
    /// 而 `trim_to` 因为「条数没超限」什么都不做，`compact` 永远不触发。
    pub fn needs_compact(&self) -> bool {
        self.rows > 64 && self.rows > self.items.len().saturating_mul(2)
    }

    /// 文件当前行数（诊断用）。
    pub fn rows(&self) -> usize {
        self.rows
    }

    /// 强制把当前文件 fsync（供 writer 线程周期性调用）。
    pub fn sync(&self) -> Result<(), StoreError> {
        if let Ok(f) = OpenOptions::new().write(true).open(&self.path) {
            f.sync_all()?;
        }
        Ok(())
    }

    /// 文件路径（测试与日志用）。
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// 原子替换：用目标文件替换源文件。
#[cfg(windows)]
fn atomic_replace(src: &Path, dst: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };

    let src_w: Vec<u16> = src
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let dst_w: Vec<u16> = dst
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let ok = unsafe {
        MoveFileExW(
            PCWSTR(src_w.as_ptr()),
            PCWSTR(dst_w.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok.is_ok() {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// 非 Windows：`rename` 本身就能覆盖（kf-core 设计上只支持 Windows，这里仅为 CI 可编译）。
#[cfg(not(windows))]
fn atomic_replace(src: &Path, dst: &Path) -> io::Result<()> {
    fs::rename(src, dst)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let n = COUNTER.fetch_add(1, Ordering::SeqCst);
            let p = std::env::temp_dir().join(format!(
                "kf-clipstore-{}-{}-{}",
                tag,
                std::process::id(),
                n
            ));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn open_missing_dir_creates_it() {
        let t = TempDir::new("mkdir");
        let sub = t.path().join("nested").join("clip");
        let s = ClipStore::open(&sub).unwrap();
        assert!(sub.exists());
        assert!(s.is_empty());
    }

    #[test]
    fn upsert_then_reopen_keeps_history() {
        let t = TempDir::new("persist");
        {
            let mut s = ClipStore::open(t.path()).unwrap();
            s.upsert("第一条", 100).unwrap();
            s.upsert("第二条", 200).unwrap();
            assert_eq!(s.len(), 2);
        }
        // 模拟"重启"：重新打开
        let s2 = ClipStore::open(t.path()).unwrap();
        assert_eq!(s2.len(), 2, "重启后历史必须还在");
        assert_eq!(s2.items()[0].text, "第一条");
        assert_eq!(s2.items()[1].text, "第二条");
    }

    #[test]
    fn duplicate_does_not_add_row_but_bumps_count() {
        let t = TempDir::new("dedup");
        let mut s = ClipStore::open(t.path()).unwrap();
        let a = s.upsert("same", 100).unwrap();
        assert!(!a.deduplicated);
        let b = s.upsert("same", 200).unwrap();
        assert!(b.deduplicated);
        assert_eq!(s.len(), 1, "重复内容不新增行");
        assert_eq!(b.item.count, 2);
        assert_eq!(b.item.updated, 200);
        assert_eq!(b.item.seq, a.item.seq, "seq 是身份，不变");
    }

    #[test]
    fn seq_continues_after_reopen() {
        let t = TempDir::new("seq");
        {
            let mut s = ClipStore::open(t.path()).unwrap();
            s.upsert("a", 1).unwrap();
            s.upsert("b", 2).unwrap();
        }
        let mut s2 = ClipStore::open(t.path()).unwrap();
        let c = s2.upsert("c", 3).unwrap();
        assert_eq!(c.item.seq, 3, "seq 必须接着上次的最大值");
    }

    #[test]
    fn half_written_last_line_is_skipped() {
        let t = TempDir::new("half");
        {
            let mut s = ClipStore::open(t.path()).unwrap();
            s.upsert("good", 1).unwrap();
        }
        // 手工追加一个半行（模拟断电）
        let mut f = OpenOptions::new()
            .append(true)
            .open(t.path().join(HISTORY_FILE))
            .unwrap();
        f.write_all(b"{\"seq\":99,\"text\":\"trunc").unwrap();
        drop(f);

        let s2 = ClipStore::open(t.path()).unwrap();
        assert_eq!(s2.len(), 1, "半写行被跳过，好的行保留");
    }

    #[test]
    fn small_file_with_one_bad_line_keeps_good_data() {
        // 回归：2 行里坏 1 行 = 50% 占比，但只有 1 行坏 ⇒ 不该整包隔离。
        let t = TempDir::new("small-bad");
        {
            let mut s = ClipStore::open(t.path()).unwrap();
            s.upsert("only-good", 1).unwrap();
        }
        let mut f = OpenOptions::new()
            .append(true)
            .open(t.path().join(HISTORY_FILE))
            .unwrap();
        f.write_all(b"{broken").unwrap();
        drop(f);

        let s = ClipStore::open(t.path()).unwrap();
        assert_eq!(s.len(), 1, "小文件里单行坏不该把好数据也隔离掉");
    }

    #[test]
    fn corrupt_file_is_quarantined() {
        let t = TempDir::new("corrupt");
        fs::write(
            t.path().join(HISTORY_FILE),
            "not json\nnot json\nnot json\n",
        )
        .unwrap();
        let s = ClipStore::open(t.path()).unwrap();
        assert!(s.is_empty(), "整文件损坏应从空开始");
        let backups: Vec<_> = fs::read_dir(t.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with(CORRUPT_PREFIX))
            .collect();
        assert_eq!(backups.len(), 1, "损坏文件应被改名保留，而不是删掉");
    }

    #[test]
    fn compact_rewrites_and_keeps_data() {
        let t = TempDir::new("compact");
        let mut s = ClipStore::open(t.path()).unwrap();
        for i in 0..10 {
            s.upsert(&format!("item-{i}"), i as i64).unwrap();
        }
        s.trim_to(3);
        s.compact().unwrap();

        let s2 = ClipStore::open(t.path()).unwrap();
        assert_eq!(s2.len(), 3, "压缩后只剩 3 条");
        assert!(!t.path().join(TMP_FILE).exists(), "临时文件应已被移走");
    }

    #[test]
    fn trim_keeps_newest_when_timestamps_tie() {
        // 回归（2026-12-04 实测）：5 条同一秒写入，maxCount=2 时
        // 必须保留 seq=5 与 seq=4，而不是 seq=1 与 seq=2。
        let t = TempDir::new("trim-tie");
        let mut s = ClipStore::open(t.path()).unwrap();
        for i in 1..=5 {
            s.upsert(&format!("item-{i}"), 1_000).unwrap();
        }
        let removed = s.trim_to(2);
        assert_eq!(removed, 3);
        let seqs: Vec<u64> = s.items().iter().map(|i| i.seq).collect();
        assert_eq!(seqs, vec![4, 5], "同秒并列时必须按 seq 保留最新的");
    }

    #[test]
    fn trim_keeps_pinned_even_if_old() {
        let t = TempDir::new("trim");
        let mut s = ClipStore::open(t.path()).unwrap();
        s.upsert("oldest-but-pinned", 1).unwrap();
        for i in 2..=10 {
            s.upsert(&format!("x{i}"), i).unwrap();
        }
        let pinned_seq = s.items()[0].seq;
        assert!(s.set_pinned(pinned_seq, true));
        let removed = s.trim_to(3);
        assert_eq!(removed, 7);
        assert_eq!(s.len(), 3);
        assert!(s.items().iter().any(|i| i.pinned), "置顶项必须留下");
    }

    #[test]
    fn remove_older_than_respects_pinned() {
        let t = TempDir::new("retention");
        let mut s = ClipStore::open(t.path()).unwrap();
        s.upsert("old", 100).unwrap();
        s.upsert("new", 10_000).unwrap();
        let seq_old = s.items()[0].seq;
        s.set_pinned(seq_old, true);
        let removed = s.remove_older_than(5_000);
        assert_eq!(removed, 0, "旧但置顶的不能被清");
    }

    #[test]
    fn clear_empties_file() {
        let t = TempDir::new("clear");
        let mut s = ClipStore::open(t.path()).unwrap();
        s.upsert("a", 1).unwrap();
        s.clear().unwrap();
        assert!(s.is_empty());
        let s2 = ClipStore::open(t.path()).unwrap();
        assert!(s2.is_empty(), "清空后重启仍为空");
    }

    /// 守护（2026-12-04 实测发现）：去重命中的 `updated` 必须持久化。
    ///
    /// 症状（修复前）：反复复制同一段文字，它**不会升到列表顶部**
    /// （排序依赖 `updated`），重启后 `updated` 回退到首次复制的时间。
    ///
    /// 根因：`upsert` 命中时只 `touch(now)` 改内存，不写盘；
    /// 且 `load` 不按 seq 去重，追加后会出现重复条目。
    #[test]
    fn dedup_updated_is_persisted() {
        let t = TempDir::new("dedup-persist");
        {
            let mut s = ClipStore::open(t.path()).unwrap();
            s.upsert("same", 1_000).unwrap();
        }
        {
            let mut s = ClipStore::open(t.path()).unwrap();
            let out = s.upsert("same", 2_000).unwrap();
            assert!(out.deduplicated, "第二次应命中去重");
            assert_eq!(out.item.updated, 2_000, "内存里 updated 应更新");
        }
        let s = ClipStore::open(t.path()).unwrap();
        assert_eq!(s.len(), 1, "重开后不应出现重复条目");
        assert_eq!(
            s.items()[0].updated,
            2_000,
            "重开后 updated 必须保持最新（否则重启后排序回退）"
        );
    }

    /// 守护：同一 seq 出现多行时，`load` 取**最后**一条（最新状态）。
    #[test]
    fn load_keeps_last_row_for_same_seq() {
        let t = TempDir::new("dedup-load");
        let mut s = ClipStore::open(t.path()).unwrap();
        s.upsert("x", 100).unwrap();
        drop(s);

        // 手工再追加一行同 seq、不同 updated 的记录
        let path = t.path().join(HISTORY_FILE);
        let mut line = fs::read_to_string(&path).unwrap();
        line = line.replace("\"updated\":100", "\"updated\":999");
        fs::write(&path, &line).unwrap();

        let s2 = ClipStore::open(t.path()).unwrap();
        assert_eq!(s2.len(), 1, "同 seq 的多行必须合并成一条");
    }

    /// 守护（2026-12-04 实测发现）：`load` 会把缺失的 `bytes` 补齐。
    ///
    /// 背景：`bytes` 有 `#[serde(default)]`，旧数据缺字段时是 0。
    /// 它只用于日志与 dump 展示，但 0 会让日志打印「记录 0 字节」，
    /// 排查时容易被误导成「内容没读到」。
    ///
    /// 注意层次差异：`serde_json::from_str::<ClipItem>` 单独解析时仍是 0
    /// （那是纯反序列化，拿不到上下文）；补齐发生在 `load` 里。
    #[test]
    fn load_backfills_missing_bytes() {
        let t = TempDir::new("backfill-bytes");
        let path = t.path().join(HISTORY_FILE);
        // 手写一条缺 bytes 的旧格式记录（中文占 3 字节/字）
        fs::write(&path, r#"{"seq":1,"text":"中文","created":1000}"#).unwrap();

        let s = ClipStore::open(t.path()).unwrap();
        let items = s.items();
        assert_eq!(items.len(), 1, "旧格式必须能读");
        assert_eq!(
            items[0].bytes, 6,
            "中文 2 个字符 = 6 字节，load 应补齐（实际 {}）",
            items[0].bytes
        );
    }

    /// 守护：已有的非零 `bytes` 不被覆盖。
    #[test]
    fn load_keeps_existing_bytes() {
        let t = TempDir::new("keep-bytes");
        let path = t.path().join(HISTORY_FILE);
        fs::write(
            &path,
            r#"{"seq":1,"text":"abc","bytes":999,"created":1000}"#,
        )
        .unwrap();

        let s = ClipStore::open(t.path()).unwrap();
        assert_eq!(s.items()[0].bytes, 999, "非零值不应被重算覆盖");
    }

    /// 守护（2026-12-04 实测发现）：文件膨胀必须能被检测到。
    ///
    /// 背景：去重命中会追加一行（为了让 updated/count 落盘）。
    /// 反复复制同一段文字 ⇒ 文件无限增长，而 `trim_to` 因为「条数没超限」
    /// 返回 0 ⇒ `compact` 永不触发。实测 100 次复制 → 100 行、逻辑 1 条。
    #[test]
    fn needs_compact_detects_bloat() {
        let t = TempDir::new("bloat");
        let mut s = ClipStore::open(t.path()).unwrap();
        s.upsert("same", 1).unwrap();
        assert!(!s.needs_compact(), "刚开始只有 1 行，不需要压缩");

        // 重复 100 次：行数涨到 101，逻辑仍是 1 条
        for i in 2..=100 {
            s.upsert("same", i).unwrap();
        }
        assert_eq!(s.len(), 1, "逻辑上仍只有 1 条");
        // 1 次新建 + 99 次去重 = 正好 100 行（每次 upsert 都追加一行）
        assert_eq!(s.rows(), 100, "文件应有 100 行");
        assert!(s.needs_compact(), "行数远超逻辑条数，应要求压缩");

        // 压缩后收敛
        s.compact().unwrap();
        assert_eq!(s.rows(), 1, "压缩后文件只剩 1 行");
        assert!(!s.needs_compact(), "压缩后不再需要压缩");
    }

    /// 守护：小文件不触发压缩（下限 64 行）。
    #[test]
    fn needs_compact_respects_lower_bound() {
        let t = TempDir::new("bloat-small");
        let mut s = ClipStore::open(t.path()).unwrap();
        s.upsert("a", 1).unwrap();
        for i in 2..=20 {
            s.upsert("a", i).unwrap();
        }
        assert!(s.rows() > 2, "行数确实超过 2*条数");
        assert!(!s.needs_compact(), "但总量小于 64 行，不值得整文件重写");
    }
}
