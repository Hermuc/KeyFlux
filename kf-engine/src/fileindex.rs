//! 本地文件索引（`kf-index`）的引擎侧装配：启动时初始化一次，进程级共享。
//!
//! 数据目录：`<config 所在目录>\file-index`（与 `plugin-settings.json` 同源），
//! 快照按卷写 `<盘符>.kfi`。引擎退出路径调用 `save_and_shutdown` 落盘。

use std::path::Path;
use std::sync::OnceLock;

use kf_index::FileIndex;

static INDEX: OnceLock<FileIndex> = OnceLock::new();

/// 启动时调用一次（幂等）。`data_dir` 为快照目录。
pub fn init(data_dir: &Path) {
    let idx = FileIndex::open(data_dir, Vec::new());
    let _ = INDEX.set(idx);
    kf_log::try_log_owned(
        kf_log::Level::Info,
        module_path!(),
        format!("文件索引已启动（快照目录 {}）", data_dir.display()),
    );
}

/// 当前索引句柄（未初始化返回 `None`）。
pub fn get() -> Option<&'static FileIndex> {
    INDEX.get()
}

/// 退出前调用：停止后台追尾线程并写快照（`save_snapshot` 内部先停线程再落盘）。
pub fn save_and_shutdown() {
    let Some(idx) = INDEX.get() else {
        return;
    };
    if let Err(e) = idx.save_snapshot() {
        kf_log::try_log_owned(
            kf_log::Level::Error,
            module_path!(),
            format!("索引快照保存失败: {e}"),
        );
    }
}
