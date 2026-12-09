//! 搜索结果「打开」动作策略（从 `esearchcmd` 抽离的单一真相）。
//!
//! # 为什么单独成模块
//!
//! 历史实现把「**何时**打开」与「**怎么**打开」写在同一个函数里
//! （`esearchcmd::esearch_open_selected`），而它对**文件**一律走
//! `explorer.exe /select,<path>` —— 效果是「跳到父目录并选中该文件」。
//!
//! 键盘回车这么干是有意的（进目录看上下文），但**鼠标单击**是用户指着
//! 列表里「这一行」说「我要它」，期望的是把文件打开。两者共用一个实现
//! ⇒ 点一下只跳目录，用户得再双击一次。
//!
//! 抽成模块后职责切开：
//!
//! | 关注点 | 归属 |
//! |---|---|
//! | 何时打开（会话状态 / 去抖 / 路径存在性 / 插件自定义动作） | `esearchcmd` |
//! | 怎么打开（跳目录 `Reveal` / 开文件 `Open`） | 本模块 |
//!
//! 两条路径共用同一条守卫链，只在最后「交给谁执行」这一处分叉 ——
//! 守卫链与执行动作分离，避免两套逻辑各写一份、迟早漂移。
//!
//! # 怎么改行为
//!
//! [`OpenMode::CLICK`] 与 [`OpenMode::ENTER`] 是**具名策略常量**，调用方引用
//! 常量而不是散落的布尔值。要把回车也改成「开文件」，只需把
//! [`OpenMode::ENTER`] 改成 [`OpenMode::Open`]，其余一行都不用动。

/// 打开搜索结果条目时的执行方式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenMode {
    /// 打开**父目录并选中该文件**（`explorer.exe /select,<path>`）。
    ///
    /// 键盘回车用：进目录看上下文，与改动前的行为逐字节一致。
    Reveal,
    /// **直接打开该文件**，交给 Shell 关联程序。
    ///
    /// 鼠标单击用：点哪一行就开哪一个。
    Open,
}

impl OpenMode {
    /// 鼠标**单击**结果行时的策略 —— 直接打开该文件。
    pub(crate) const CLICK: OpenMode = OpenMode::Open;

    /// 键盘**回车**时的策略 —— 保持历史的「跳到目录并选中」。
    pub(crate) const ENTER: OpenMode = OpenMode::Reveal;

    /// 纯函数：算出该模式下要交给 Shell 的 `(target, args)`。
    ///
    /// 抽出来是为了能在**不真起进程**的前提下单测「单击开文件、回车跳目录」——
    /// [`exec`](Self::exec) 只是把这里的结果丢给 `shell_execute_in`。
    ///
    /// # 文件夹
    ///
    /// 两种模式同义：都是进入该目录。`/select,` 对目录没有「选中」语义，
    /// 单独分支只会多一条走不到的路。
    ///
    /// # 🔴 `/select,` 与路径必须在同一个参数里
    ///
    /// 逗号后**不能有空格** —— 这是 explorer 的解析规则，拆成两个参数会把
    /// 路径当成要打开的目录（`esearchcmd` 的历史注释已记录这个坑）。
    pub(crate) fn shell_call(self, path: &str, is_folder: bool) -> (String, Option<String>) {
        if is_folder {
            return (path.to_string(), None);
        }
        match self {
            OpenMode::Reveal => ("explorer.exe".to_string(), Some(format!("/select,{path}"))),
            OpenMode::Open => (path.to_string(), None),
        }
    }

    /// 按策略真正执行「打开」。
    ///
    /// 目标与参数一律走 `winexec::shell_execute_in` —— 与插件动作
    /// `SuggestAction::Open` 同一条通道，不另发明一套「打开文件」的做法。
    pub(crate) fn exec(self, path: &str, is_folder: bool) -> Result<(), String> {
        let (target, args) = self.shell_call(path, is_folder);
        crate::winexec::shell_execute_in(&target, args.as_deref(), "")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = r"C:\dir\report.txt";
    const DIR: &str = r"C:\dir";

    #[test]
    fn click_opens_the_file_itself() {
        let (target, args) = OpenMode::CLICK.shell_call(FILE, false);
        assert_eq!(target, FILE, "单击应把文件本身交给 Shell");
        assert_eq!(args, None, "不带 /select, —— 带上了就是跳目录");
    }

    #[test]
    fn enter_reveals_in_parent_dir() {
        let (target, args) = OpenMode::ENTER.shell_call(FILE, false);
        assert_eq!(target, "explorer.exe");
        assert_eq!(args.as_deref(), Some(r"/select,C:\dir\report.txt"));
    }

    #[test]
    fn click_and_enter_differ() {
        assert_ne!(
            OpenMode::CLICK,
            OpenMode::ENTER,
            "两种入口必须走不同策略，否则本模块没有存在意义"
        );
        assert_eq!(OpenMode::CLICK, OpenMode::Open);
        assert_eq!(OpenMode::ENTER, OpenMode::Reveal);
    }

    #[test]
    fn select_switch_has_no_space_after_comma() {
        let (_, args) = OpenMode::Reveal.shell_call(FILE, false);
        let args = args.expect("Reveal 必须带参数");
        assert!(
            args.starts_with("/select,"),
            "前缀必须是 /select,（无空格）"
        );
        assert!(
            !args.starts_with("/select, "),
            "逗号后有空格会让 explorer 把路径当成要打开的目录"
        );
    }

    #[test]
    fn folders_behave_the_same_in_both_modes() {
        for mode in [OpenMode::Reveal, OpenMode::Open] {
            let (target, args) = mode.shell_call(DIR, true);
            assert_eq!(target, DIR, "文件夹：直接进入该目录");
            assert_eq!(args, None, "文件夹不带 /select,（对目录没有选中语义）");
        }
    }

    #[test]
    fn path_with_spaces_stays_one_argument() {
        let p = r"C:\my dir\a b.txt";
        let (target, args) = OpenMode::Reveal.shell_call(p, false);
        assert_eq!(target, "explorer.exe");
        assert_eq!(args.as_deref(), Some(r"/select,C:\my dir\a b.txt"));
        assert!(
            !args.unwrap().contains(", "),
            "路径里的空格不能被拆成第二个参数"
        );
    }
}
