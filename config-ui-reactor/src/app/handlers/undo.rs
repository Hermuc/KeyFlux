//! 撤销栈：Ctrl+Z 撤销上一步配置改动。
//!
//! # 为什么单独一个文件
//!
//! 撤销是**横切**功能：任何域（键位、选项、选中动作、匹配类型、行为库、插件设置）
//! 的改动都应该可撤销。把它放进某个业务域会让其它域要跨模块调用；
//! 独立成文件后，记录点只有一处（`Shell::update` 的入口/出口），
//! 各业务 handler 完全不需要知道自己「被撤销了」。
//!
//! # 记录模型
//!
//! * 每次消息处理**前**克隆一份 `config`，处理完比较：真变了才入栈。
//! * 栈里存的是「变更前」的快照 ⇒ 撤销 = 弹出栈顶覆盖当前 config。
//! * 连续同类消息（逐字输入）800ms 内合并成一步，避免撤销退化成逐字符。

use super::super::*;

impl Shell {
    /// 记一笔撤销点：`before` 是本次消息处理**之前**的配置。
    ///
    /// 只记「真的变了」的：导航、开关面板、加载插件目录这些消息根本不改配置，
    /// 无条件入栈会让撤销退回「上一次点导航之前」这种用户不认为是改动的状态。
    ///
    /// 800ms 内的同类消息合并成一步：逐字输入会为每个字符产生一条消息，
    /// 不合并的话撤销一次只退一个字符。
    pub(in crate::app) fn record_undo(
        &mut self,
        before: Option<Config>,
        kind: std::mem::Discriminant<Message>,
    ) {
        const UNDO_LIMIT: usize = 50;
        const COALESCE_MS: u64 = 800;
        let (Some(before), Some(current)) = (before, self.config.as_ref()) else {
            return;
        };
        if &before == current {
            return;
        }
        #[allow(clippy::collapsible_if)]
        if let Some((last_kind, at)) = self.undo_last {
            if last_kind == kind && at.elapsed() < std::time::Duration::from_millis(COALESCE_MS) {
                self.undo_last = Some((kind, Instant::now()));
                return;
            }
        }
        if self.undo_stack.len() >= UNDO_LIMIT {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(before);
        self.undo_last = Some((kind, Instant::now()));
    }

    /// 撤销上一步配置改动（Ctrl+Z）。
    ///
    /// 清掉一批草稿态：`exts_edit` / `mt_draft` / `bh_draft` 是「正在编辑但还没
    /// 写回 config」的中间态，config 换成旧快照后它们会指向新数据，界面会显示
    /// 与配置不一致的内容。
    pub(in crate::app) fn undo_last_change(&mut self) {
        let Some(previous) = self.undo_stack.pop() else {
            self.notice = Some("没有可撤销的改动".to_string());
            self.notice_error = false;
            return;
        };
        self.config = Some(previous);
        self.undo_last = None;
        self.exts_edit = None;
        self.exts_adding = None;
        self.mt_draft = None;
        self.mt_status = None;
        self.bh_draft = None;
        self.bh_status = None;
        self.sa_status = None;
        self.notice = Some("已撤销上一步改动".to_string());
        self.notice_error = false;
    }
}
