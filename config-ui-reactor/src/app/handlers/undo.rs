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
//! * 连续**文本输入**在时间窗内合并成一步，避免撤销退化成逐字符。
//!
//! # 三种记录模式（[`UndoMode`]）
//!
//! | 模式 | 适用 | 合并 | 入栈 |
//! |---|---|---|---|
//! | `Coalesce` | 逐字输入（热键框、名称、值……） | ✅ 800ms 内同类合并 | ✅ |
//! | `NoCoalesce` | **结构性操作**（开关、增删条目、移动、删分组……） | ❌ 每次独立 | ✅ |
//! | `Skip` | 撤销本身 | — | ❌ |
//!
//! 🔴 为什么结构性操作不能合并：用户快速连删两个后缀时，两条 `SaExtsEditValue`
//! 同类且在 800ms 内，会被合并成一步 —— 撤销一次两个后缀全回来了，
//! 而用户以为自己只撤销了后一次。
//!
//! 🔴 为什么 `Undo` 本身要 `Skip`：`undo_last_change` 把 config 换成旧快照后，
//! 出口处的 `record_undo` 会发现 config 变了，于是把「撤销后的状态」也入栈 ——
//! 再按一次 Ctrl+Z 就变成「重做」，用户看到的是「撤销之后又跳回去」。

use super::super::*;

/// 一条消息该如何参与撤销记录。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::app) enum UndoMode {
    /// 与上一步同类且时间相近时合并（逐字输入）。
    Coalesce,
    /// 每次都是一次独立操作，绝不与上一步合并。
    NoCoalesce,
    /// 不记录（撤销本身）。
    Skip,
}

impl Shell {
    /// 判定消息的撤销记录模式。
    ///
    /// 默认 `Coalesce`（绝大多数消息是文本输入或一次性设置）；
    /// 只有**结构性操作**才升级成 `NoCoalesce`。
    pub(in crate::app) fn undo_mode(message: &Message) -> UndoMode {
        match message {
            // 撤销本身：绝不入栈（否则再按一次变成重做）。
            Message::Undo => UndoMode::Skip,
            // 结构性操作：一次点击 = 一个可撤销步骤，不许和上一步合并。
            Message::SaEnable(..)
            | Message::SaBilibiliPrefer(..)
            | Message::SaBilibiliUseForAv(..)
            | Message::SaRemoveEntry { .. }
            | Message::SaEntryMove { .. }
            | Message::SaAddBehavior { .. }
            | Message::SaExtsAddSubmit(..)
            | Message::SaGroupDeleteConfirmed
            | Message::SaDeleteConfirmed
            | Message::ModeDeleteConfirmed
            | Message::MtNew
            | Message::MtSave(..)
            | Message::MtDelete
            | Message::BhNew
            | Message::BhSave
            | Message::BhDelete => UndoMode::NoCoalesce,
            // 其余（文本框逐字输入、下拉选择等）：允许合并。
            _ => UndoMode::Coalesce,
        }
    }

    /// 记一笔撤销点：`before` 是本次消息处理**之前**的配置。
    ///
    /// 只记「真的变了」的：导航、开关面板、加载插件目录这些消息根本不改配置，
    /// 无条件入栈会让撤销退回「上一次点导航之前」这种用户不认为是改动的状态。
    pub(in crate::app) fn record_undo(
        &mut self,
        before: Option<Config>,
        kind: std::mem::Discriminant<Message>,
        mode: UndoMode,
    ) {
        const UNDO_LIMIT: usize = 50;
        const COALESCE_MS: u64 = 800;
        if mode == UndoMode::Skip {
            // 撤销本身：还要把 `undo_last` 清掉，避免下一笔被误合并进撤销前的那一步。
            self.undo_last = None;
            return;
        }
        let (Some(before), Some(current)) = (before, self.config.as_ref()) else {
            return;
        };
        if &before == current {
            return;
        }
        if mode == UndoMode::Coalesce {
            #[allow(clippy::collapsible_if)]
            if let Some((last_kind, at)) = self.undo_last {
                if last_kind == kind && at.elapsed() < std::time::Duration::from_millis(COALESCE_MS)
                {
                    // 同一次编辑的后续按键：保留最早那份快照，只刷新时间戳。
                    self.undo_last = Some((kind, Instant::now()));
                    return;
                }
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
    ///
    /// # 焦点在输入框时不会触发
    ///
    /// gpui-kit 的 Input/Textarea 在输入上下文自带 `ctrl-z` 撤销绑定（gpui-base
    /// `input/base/state.rs`），焦点在输入框时用户按 Ctrl+Z 撤的是文字而不是配置，
    /// 根窗口的 `UndoConfig` 绑定不会接管。目前仍不接管输入框内撤销；需要撤销配置时
    /// 使用页脚撤销按钮或让焦点离开输入框。
    pub(in crate::app) fn undo_last_change(&mut self) {
        let Some(previous) = self.undo_stack.pop() else {
            self.notice = Some("没有可撤销的改动".to_string());
            self.notice_error = false;
            return;
        };
        self.config = Some(previous);
        // 撤销可能恢复/移除模式或分组：侧栏导航必须跟着重建，否则删掉的模式
        // 按 Ctrl+Z 后配置回来了、侧栏却不显示，页面也停在不存在的 tag 上。
        self.rebuild_nav();
        self.undo_last = None;
        self.exts_edit = None;
        self.exts_adding = None;
        self.mt_draft = None;
        self.mt_status = None;
        self.bh_draft = None;
        self.bh_status = None;
        self.sa_status = None;
        // 编辑态（前缀草稿 / 重名弹窗）引用的是 config 里的名称与页面：撤销后一并清掉。
        self.rename_clear();
        self.notice = Some("已撤销上一步改动".to_string());
        self.notice_error = false;
    }
}
