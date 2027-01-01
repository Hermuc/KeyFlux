//! 系统文件选择对话框（rfd 安全封装）。

use std::path::PathBuf;

/// 把 Win32 双零结尾 filter 拆成 rfd 的 (说明, 扩展名列表) 对。
///
/// 例如 `"插件包 (*.zip)\0*.zip\0所有文件 (*.*)\0*.*\0\0"`。
fn parse_filter(filter: &str) -> Vec<(String, Vec<String>)> {
    let parts: Vec<&str> = filter.split('\0').filter(|s| !s.is_empty()).collect();
    let mut out = Vec::new();
    for pair in parts.as_chunks::<2>().0 {
        let exts: Vec<String> = pair[1]
            .split(';')
            .map(|p| p.trim().trim_start_matches("*.").trim_start_matches('*'))
            .filter(|e| !e.is_empty())
            .map(str::to_owned)
            .collect();
        if !exts.is_empty() {
            out.push((pair[0].to_owned(), exts));
        }
    }
    out
}

/// 弹出「打开文件」对话框，返回所选路径（用户取消时为 `None`）。
///
/// `filter` 采用 Win32 双零结尾格式，例如 `"插件包 (*.zip)\0*.zip\0所有文件 (*.*)\0*.*\0\0"`。
pub fn pick_open_file(title: &str, filter: &str) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new();
    if !title.is_empty() {
        dialog = dialog.set_title(title);
    }
    for (name, exts) in parse_filter(filter) {
        dialog = dialog.add_filter(name, &exts);
    }
    dialog.pick_file()
}
