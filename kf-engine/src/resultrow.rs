//! 命令框搜索的单行结果模型。
//!
//! 文件命中与内置查询 provider 的候选共用 [`ResultRow`]，由
//! `esearchcmd::SearchState` 独占持有。provider 只返回 `Vec<ResultRow>`，
//! 不再写线程局部全局队列；引擎按同一份行数据完成渲染、高亮与回车动作。

/// 候选回车后要执行的动作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowAction {
    /// 把这段文本写进剪贴板。
    Copy(String),
    /// 用默认程序打开，可带命令行参数。
    ///
    /// `target` 走 ShellExecuteW 的 lpFile，`args` 走 lpParameters。
    /// 两者分开传 —— 把 `"taskkill.exe /IM x /F"` 整串丢给 lpFile 是打不开的：
    /// ShellExecute 会把它当**文件名**去找，而不是「程序 + 参数」。
    Open {
        target: String,
        args: Option<String>,
    },
}

/// 一行的来源，决定无动作时的回落路径。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowOrigin {
    /// 本地文件索引命中：无动作时按路径打开/定位。
    File { is_dir: bool },
    /// 查询 provider 候选或提示行：只执行自身动作，不回落文件路径。
    Provider,
}

/// 一条结果行的完整信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultRow {
    pub title: String,
    pub subtitle: String,
    /// 真实路径或 URI（提示行为空）。
    pub path: String,
    pub origin: RowOrigin,
    /// 回车/点选时要执行的动作；`None` 表示文件行走路径回落或提示行空操作。
    pub action: Option<RowAction>,
}

impl ResultRow {
    /// 本地文件索引命中。
    pub fn file(name: impl Into<String>, path: impl Into<String>, is_dir: bool) -> Self {
        let path = path.into();
        let name = name.into();
        Self {
            title: name,
            subtitle: path.clone(),
            path,
            origin: RowOrigin::File { is_dir },
            action: None,
        }
    }

    /// provider 候选行（带自身动作）。
    pub fn provider(
        title: impl Into<String>,
        subtitle: impl Into<String>,
        path: impl Into<String>,
        action: Option<RowAction>,
    ) -> Self {
        Self {
            title: title.into(),
            subtitle: subtitle.into(),
            path: path.into(),
            origin: RowOrigin::Provider,
            action,
        }
    }

    /// provider 提示/错误行（不执行动作）。
    pub fn hint(title: impl Into<String>, subtitle: impl Into<String>) -> Self {
        Self::provider(title, subtitle, "", None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_row_keeps_subtitle_as_path_without_action() {
        let row = ResultRow::file("a.txt", r"C:\a.txt", false);
        assert_eq!(row.title, "a.txt");
        assert_eq!(row.subtitle, r"C:\a.txt");
        assert_eq!(row.origin, RowOrigin::File { is_dir: false });
        assert_eq!(row.action, None);
    }

    #[test]
    fn provider_row_carries_own_action() {
        let row = ResultRow::provider(
            "复制",
            "回车复制结果",
            "",
            Some(RowAction::Copy("42".into())),
        );
        assert_eq!(row.origin, RowOrigin::Provider);
        assert_eq!(row.action, Some(RowAction::Copy("42".into())));
    }
}
