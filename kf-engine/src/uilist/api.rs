//! `kf.ui.list` 的 Lua 绑定。
//!
//! # 接口设计
//!
//! ```lua
//! local picked = kf.ui.list({
//!   caption = "剪贴板",
//!   captionAlt = "剪贴板",
//!   placeholder = "搜索剪贴板内容...",
//!   tabs = {
//!     { id = "all",   label = "全部", icon = "text"  },
//!     { id = "file",  label = "文件", icon = "file"  },
//!   },
//!   activeTab = "file",
//!   group = "今天",
//!   rows = {
//!     { title = "a.mp3", time = "2 分钟前", badge = "已删除",
//!       source = "dopus.exe", sub = "[文件] a.mp3",
//!       icon = "audio", pinned = false, payload = 1 },
//!   },
//! })
//! -- picked = { payload = 1, index = 1 } 或 nil（取消）
//! ```
//!
//! # 🔴 为什么是阻塞式而不是回调式
//!
//! Lua 插件在引擎主循环里执行，无法「先返回、稍后回调」——
//! 主循环必须继续泵消息，否则浮层收不到键盘输入。
//!
//! 这里的做法是：**在 show() 内部自己跑消息泵**（`ListWindow::poll_action`
//! 里调 `PeekMessage` + `DispatchMessage`）。这样：
//!   - 浮层期间主循环被占用（用户正在选，本来也不该做别的）
//!   - 选中/取消后立刻返回，插件拿到结果
//!   - 不需要任何跨轮状态机
//!
//! 代价：浮层期间引擎的其他热键不响应（最长 30 秒空闲超时）。
//! 这与 `--clip-show` 独立进程的语义不同，但更简单且够用。

use mlua::{Lua, Table, Value};

use super::model::{ListModel, Row, Tab};
use super::window::{Action, ListWindow};

/// 插件一次最多能提交多少行。
///
/// # 🔴 为什么必须有上限（2026-12-05 自查第 7 轮）
///
/// 显示上限是 `theme::MAX_ROWS = 60`，但**数据**上限早先是无限的：
/// 插件写个 bug（或恶意插件）返回一万行，全部进内存并参与每一帧的
/// `visible_indices()` —— 那里对**每一行**做三次 `to_lowercase()` 子串匹配。
///
/// 引擎是整个 KeyFlux 的热键宿主，主循环被 `show()` 阻塞时
/// **全机热键都不响应**。一个插件的错误数据不该有这个后果。
///
/// 500 是「远大于任何人真正需要的」与「最坏情况仍可接受」之间的折中：
/// 500 行 × 3 次 lowercase ≈ 微秒级，而 60 行会显示。
const MAX_PLUGIN_ROWS: usize = 500;
const MAX_PLUGIN_TABS: usize = 16;

/// 从 Lua 表解析模型。
///
/// # 宽松解析的理由
///
/// 插件写错一个字段不该让整个浮层打不开。缺字段用默认值，
/// 类型不对就忽略该字段 —— 与 `clip_policy` 的策略解析同一哲学。
fn parse_model(t: &Table) -> ListModel {
    let caption: String = t.get("caption").unwrap_or_default();
    let caption_alt: String = t.get("captionAlt").unwrap_or_default();
    let placeholder: String = t
        .get("placeholder")
        .unwrap_or_else(|_| "搜索...".to_string());
    let group: String = t.get("group").unwrap_or_default();

    let mut tabs = Vec::new();
    if let Ok(tt) = t.get::<Table>("tabs") {
        for v in tt.sequence_values::<Table>().flatten() {
            if tabs.len() >= MAX_PLUGIN_TABS {
                crate::hooklog::push(format!(
                    "    · [ui.list] tabs 超过 {MAX_PLUGIN_TABS} 个，多余已丢弃"
                ));
                break;
            }
            tabs.push(Tab {
                id: v.get("id").unwrap_or_default(),
                label: v.get("label").unwrap_or_default(),
                icon: v.get("icon").unwrap_or_default(),
            });
        }
    }
    // activeTab 支持两种写法：下标（数字）或 id（字符串）。
    //
    // 🔴 2026-12-05 自查第 7 轮：数字写法早先**完全不工作**。
    //
    // 原实现先 `t.get::<String>("activeTab")` 取 id —— 而 mlua 的 String 转换
    // 会吃 Lua 的自动 tostring：`activeTab = 2` 得到字符串 "2"，
    // 于是 `active_id` 非空、走 id 匹配分支，而页签 id 是 "all"/"file" 这类，
    // 永远匹配不到 ⇒ 静默回落 0。文档宣称的「数字下标」形同虚设。
    //
    // 现在**先试数字**：成功且在当前页签范围内就用它；否则再按 id 匹配。
    //
    // 🔴 数字是 **1-based**（Lua 数组惯例）：`activeTab = 2` 表示「第 2 个页签」，
    //    对应 0-based 索引 1。用 0-based 判会让 `activeTab = 2` 在只有两个
    //    页签时落到 `2 < 2 == false` 而回退到 0 —— 正好差一位。
    //    越界数字回落 0，与「id 匹配失败」的行为一致。
    let active_tab = match t.get::<i64>("activeTab") {
        Ok(n) if n >= 1 && (n as usize) <= tabs.len() => (n - 1) as usize,
        Ok(_) => 0,
        Err(_) => {
            let id: String = t.get("activeTab").unwrap_or_default();
            tabs.iter().position(|x| x.id == id).unwrap_or(0)
        }
    };

    let mut rows = Vec::new();
    if let Ok(rt) = t.get::<Table>("rows") {
        for v in rt.sequence_values::<Table>().flatten() {
            if rows.len() >= MAX_PLUGIN_ROWS {
                crate::hooklog::push(format!(
                    "    · [ui.list] rows 超过 {MAX_PLUGIN_ROWS} 行，多余已丢弃"
                ));
                break;
            }
            rows.push(Row {
                title: v.get("title").unwrap_or_default(),
                time: v.get("time").unwrap_or_default(),
                badge: v.get("badge").unwrap_or_default(),
                source: v.get("source").unwrap_or_default(),
                sub: v.get("sub").unwrap_or_default(),
                icon: v.get("icon").unwrap_or_else(|_| "text".to_string()),
                pinned: v.get("pinned").unwrap_or(false),
                payload: v.get("payload").unwrap_or(0),
                // 空 = 所有页签都显示（插件不写 tabs 时的默认行为）
                tabs: v.get("tabs").unwrap_or_default(),
            });
        }
    }

    ListModel {
        caption,
        caption_alt,
        tabs,
        active_tab,
        placeholder,
        query: String::new(),
        group,
        rows,
    }
}

/// 显示列表并等待用户选择。返回选中的行下标（`model.rows` 里的位置）或 `None`。
pub fn show(model: ListModel) -> Option<usize> {
    let mut win = ListWindow::new();
    let mut model = model;
    if win.show(model.clone()).is_none() {
        crate::hooklog::push(format!(
            "    · [ui.list] 窗口创建失败（rows={} tabs={}）",
            model.rows.len(),
            model.tabs.len()
        ));
        return None;
    }

    loop {
        match win.poll_action() {
            Some(Action::Confirm(idx)) => {
                win.hide();
                win.destroy();
                return Some(idx);
            }
            Some(Action::Cancel) => {
                win.hide();
                win.destroy();
                return None;
            }
            Some(Action::TabChanged(i)) => {
                // 切页签：更新高亮，把新下标回传调用方前先刷新界面
                model.active_tab = i;
                win.set_model(model.clone());
            }
            Some(Action::QueryChanged(q)) => {
                // 搜索串变了：控件内部过滤，这里只需同步模型
                model.query = q;
                win.set_model(model.clone());
            }
            None => {}
        }
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
}

/// 把结果包成 Lua 表。
pub fn result_table(lua: &Lua, model: &ListModel, idx: usize) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("index", idx + 1)?;
    if let Some(row) = model.rows.get(idx) {
        t.set("payload", row.payload)?;
        t.set("title", row.title.as_str())?;
    }
    Ok(t)
}

/// 注册 `kf.ui.list`。
///
/// # 权限
///
/// 需要 `settings` 权限（与 `kf.ui.panel` 一致）：能弹全屏浮层的插件
/// 应当显式声明，否则任何插件都能打断用户。
/// # 🔴 必须传入**已构建好的** `kf.ui` 表，不能自己从 `kf` 里取
///
/// 早先的实现是 `kf.get("ui")` 拿不到就新建一个并挂回 `kf` ——
/// 但调用方随后会执行 `kf.set("ui", ui)`，把新建的那个表**整个覆盖**，
/// 于是 `kf.ui.list` 变成 nil。实测报错：
/// `attempt to index a nil value (field 'list')`。
///
/// 正确做法：由调用方传入它即将挂载的那张表，本函数只往里加字段。
pub fn install(lua: &Lua, ui: &Table, allowed: bool) -> mlua::Result<()> {
    let f = lua.create_function(move |lua, opts: Table| {
        if !allowed {
            crate::hooklog::push("    · [lua deny] ui.list: 插件未申请 settings 权限".to_string());
            return Ok(Value::Nil);
        }
        let model = parse_model(&opts);
        match show(model.clone()) {
            Some(idx) => {
                let t = result_table(lua, &model, idx)?;
                Ok(Value::Table(t))
            }
            None => Ok(Value::Nil),
        }
    })?;

    ui.set("list", f)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lua() -> Lua {
        Lua::new()
    }

    /// 完全空的表：所有字段用默认值，不能 panic。
    #[test]
    fn empty_table_yields_defaults() {
        let l = lua();
        let t = l.create_table().unwrap();
        let m = parse_model(&t);
        assert_eq!(m.caption, "");
        assert!(m.tabs.is_empty());
        assert!(m.rows.is_empty());
        assert_eq!(m.active_tab, 0);
        assert_eq!(m.placeholder, "搜索...", "缺省占位文案应有回退值");
    }

    /// 完整表：逐字段核对。
    #[test]
    fn full_table_parses_all_fields() {
        let l = lua();
        let code = r#"
            return {
                caption = '剪贴板',
                captionAlt = '剪贴板',
                placeholder = '搜一下',
                group = '今天',
                activeTab = 'file',
                tabs = {
                    { id = 'all',  label = '全部', icon = 'text' },
                    { id = 'file', label = '文件', icon = 'file' },
                },
                rows = {
                    { title = 'a.mp3', time = '2 分钟前', badge = '已删除',
                      source = 'dopus.exe', sub = '[文件] a.mp3',
                      icon = 'audio', pinned = true, payload = 42,
                      tabs = { 'file' } },
                },
            }
        "#;
        let t: Table = l.load(code).eval().unwrap();
        let m = parse_model(&t);
        assert_eq!(m.caption, "剪贴板");
        assert_eq!(m.caption_alt, "剪贴板");
        assert_eq!(m.group, "今天");
        assert_eq!(m.active_tab, 1, "activeTab='file' 应解析为下标 1");
        assert_eq!(m.tabs.len(), 2);
        assert_eq!(m.rows.len(), 1);
        let r = &m.rows[0];
        assert_eq!(r.payload, 42);
        assert!(r.pinned);
        assert_eq!(r.tabs, vec!["file".to_string()]);
    }

    /// 🔴 2026-12-05 自查第 7 轮：行数超上限必须被截断。
    #[test]
    fn rows_are_capped() {
        let l = lua();
        let t = l.create_table().unwrap();
        let rows = l.create_table().unwrap();
        for i in 0..(MAX_PLUGIN_ROWS + 100) {
            let r = l.create_table().unwrap();
            r.set("title", format!("row{i}")).unwrap();
            rows.set(i + 1, r).unwrap();
        }
        t.set("rows", rows).unwrap();
        let m = parse_model(&t);
        assert_eq!(m.rows.len(), MAX_PLUGIN_ROWS, "超限行应被丢弃");
        assert_eq!(m.rows[0].title, "row0", "保留的是前面的行");
    }

    /// 页签数超上限必须被截断（页签栏放不下更多）。
    #[test]
    fn tabs_are_capped() {
        let l = lua();
        let t = l.create_table().unwrap();
        let tabs = l.create_table().unwrap();
        for i in 0..(MAX_PLUGIN_TABS + 5) {
            let x = l.create_table().unwrap();
            x.set("id", format!("t{i}")).unwrap();
            tabs.set(i + 1, x).unwrap();
        }
        t.set("tabs", tabs).unwrap();
        let m = parse_model(&t);
        assert_eq!(m.tabs.len(), MAX_PLUGIN_TABS);
    }

    /// 字段类型错误时用默认值，不能 panic。
    #[test]
    fn wrong_types_fall_back() {
        let l = lua();
        let code = r#"
            return {
                caption = 12345,
                tabs = 'not a table',
                rows = 'not a table',
                activeTab = {},
            }
        "#;
        let t: Table = l.load(code).eval().unwrap();
        let m = parse_model(&t);
        // mlua 的 String 转换会吃 Lua 的自动 tostring：数字 12345 → "12345"。
        // 这是「宽松解析」的一部分，不是缺陷。
        assert_eq!(m.caption, "12345");
        assert!(m.tabs.is_empty(), "非表的 tabs 应被忽略");
        assert!(m.rows.is_empty(), "非表的 rows 应被忽略");
    }

    /// activeTab 数字越界时回落到 0（显示全部），不能清空列表。
    #[test]
    fn out_of_range_active_tab_falls_back() {
        let l = lua();
        let code = r#"
            return {
                activeTab = 999,
                tabs = { { id = 'all', label = '全部' } },
                rows = { { title = 'x' } },
            }
        "#;
        let t: Table = l.load(code).eval().unwrap();
        let m = parse_model(&t);
        // 越界数字会被 mlua 转成字符串 "999"，匹配不到任何 id ⇒ 回落第一个页签。
        assert_eq!(
            m.active_tab_id(),
            "all",
            "越界 activeTab 应回落到第一个页签"
        );
        assert_eq!(m.visible_indices(), vec![0], "越界页签不应把列表清空");
    }

    /// 🔴 2026-12-05 自查第 7 轮：文档说 activeTab 支持数字下标，实测不工作。
    ///
    /// 根因：`t.get::<String>("activeTab")` 会对 Lua 数字做自动 tostring，
    /// `activeTab = 2` 得到字符串 "2"，随后走 id 字符串匹配分支，
    /// 而页签 id 是 "all"/"file" 这类，永远匹配不到 ⇒ 静默回落 0。
    #[test]
    fn numeric_active_tab_should_select_by_index() {
        let l = lua();
        let code = r#"
            return {
                activeTab = 2,
                tabs = {
                    { id = 'all',  label = '全部' },
                    { id = 'file', label = '文件' },
                },
                rows = { { title = 'x', tabs = { 'file' } } },
            }
        "#;
        let t: Table = l.load(code).eval().unwrap();
        let m = parse_model(&t);
        assert_eq!(m.active_tab, 1, "activeTab=2 应选中第 2 个页签（下标 1）");
    }
}
