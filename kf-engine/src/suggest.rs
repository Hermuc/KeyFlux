//! 插件候选（suggest）与剪贴板策略的共享数据结构。
//!
//! # 为什么单独一个模块
//!
//! 这些类型原来住在 luahost.rs 里 —— 那时它们是「Lua 插件的输出」。
//! 现在插件已全部内置为 Rust provider（builtinquery/clippolicy），
//! Lua 运行时正在移除，而这些**数据结构本身与 Lua 无关**：
//! 内置 provider 直接往队列里投递，引擎照旧消费。
//!
//! 留在 luahost 会让「删 Lua」变成「删掉生产数据通路」，所以先抽出来。

use std::cell::{Cell, RefCell};

/// 剪贴板收录策略。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipPolicy {
    /// 接受，用默认分组。
    Accept,
    /// 接受，但归到指定分组。
    AcceptWithGroup(String),
    /// 拒绝入库。
    Reject(String),
}

/// 候选回车后要执行的动作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SuggestAction {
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

/// 一条候选的完整信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuggestRow {
    pub title: String,
    pub subtitle: String,
    /// 真实路径（可为空）。
    pub path: String,
    pub is_folder: bool,
}

thread_local! {
    static SUGGEST_CLAIMED: Cell<bool> = const { Cell::new(false) };
    static SUGGEST_ACTIONS: RefCell<Vec<Option<SuggestAction>>> = const { RefCell::new(Vec::new()) };
    static SUGGEST_ROWS: RefCell<Vec<SuggestRow>> = const { RefCell::new(Vec::new()) };
}

/// 记录本轮候选行。
pub fn set_rows(rows: Vec<SuggestRow>) {
    SUGGEST_ROWS.with(|c| *c.borrow_mut() = rows);
}

/// 内置 provider 直接投递候选（行 + 动作 + 认领标志）。
pub fn set_builtin(rows: Vec<SuggestRow>, actions: Vec<Option<SuggestAction>>) {
    set_rows(rows);
    SUGGEST_ACTIONS.with(|c| *c.borrow_mut() = actions);
    SUGGEST_CLAIMED.with(|c| c.set(true));
}

/// 取第 index 条候选行。
#[allow(dead_code)] // 预览派发已随 Lua 移除
pub fn row(index: usize) -> Option<SuggestRow> {
    SUGGEST_ROWS.with(|c| c.borrow().get(index).cloned())
}

/// 清空候选行表。
pub fn clear_rows() {
    SUGGEST_ROWS.with(|c| c.borrow_mut().clear());
}

/// 取走第 index 条候选动作（取走即清空整表）。
pub fn take_action(index: usize) -> Option<SuggestAction> {
    SUGGEST_ACTIONS.with(|c| {
        let mut v = c.borrow_mut();
        let got = v.get(index).and_then(|x| x.clone());
        v.clear();
        got
    })
}

/// 清空候选动作表。
pub fn clear_actions() {
    SUGGEST_ACTIONS.with(|c| c.borrow_mut().clear());
}

/// 本轮投递了多少条候选。
pub fn action_count() -> usize {
    SUGGEST_ACTIONS.with(|c| c.borrow().len())
}

/// 读取并复位「本轮已被认领」标志。
pub fn take_claimed() -> bool {
    SUGGEST_CLAIMED.with(|c| c.replace(false))
}

/// 复位认领标志。
pub fn clear_claimed() {
    SUGGEST_CLAIMED.with(|c| c.set(false));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_suggest_roundtrip() {
        clear_rows();
        clear_actions();
        clear_claimed();
        set_builtin(
            vec![SuggestRow {
                title: "t".into(),
                subtitle: "s".into(),
                path: "p".into(),
                is_folder: false,
            }],
            vec![Some(SuggestAction::Copy("c".into()))],
        );
        assert_eq!(row(0).unwrap().title, "t");
        assert_eq!(action_count(), 1);
        assert!(take_claimed());
        assert_eq!(take_action(0), Some(SuggestAction::Copy("c".into())));
        assert_eq!(action_count(), 0);
    }
}
