//! 变量系统：步骤间传递数据（动作库 L2 层）。
//!
//! # 它解决什么问题
//!
//! 没有变量时，一个命令只能「按顺序执行几个固定动作」：
//!
//! ```text
//! 步骤1: 打开百度
//! 步骤2: 发一段固定文字
//! ```
//!
//! 有变量后，才能做「拿上一步的结果做下一步的输入」：
//!
//! ```text
//! 步骤1: 取选中内容  → {selected}
//! 步骤2: 打开 https://bing.com/search?q={selected}
//! ```
//!
//! # 语法与 AHK 兼容，不是新发明
//!
//! AHK 侧已有两套占位符（`SelectionContext.ahk:43-55`）：
//!
//! | 形式 | 状态 |
//! |---|---|
//! | `{selected}` | **规范形** |
//! | `%selected%` | 兼容形，`CONTRACTS.md:183` 标为废弃但永久支持 |
//!
//! 本模块支持两者，输出统一用 `{name}`。这样现有配置不需要改写。
//!
//! # 替换时的三种保护（对应 AHK 的 RunReplaced / RunScriptWithSelected）
//!
//! 1. **未定义变量报错**，不替换成空串 —— 静默替换会让用户以为动作成功
//! 2. **`QuoteIfSpace`**：路径含空格且未加引号时自动包双引号（`Handlers.ahk:92-98`）
//! 3. **`{{` 转义**：想输出字面量 `{` 时写 `{{`

use std::collections::BTreeMap;

/// 变量的值。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// 单段文本
    Text(String),
    /// 文件列表（CF_HDROP 多选）。替换时按行拼接。
    Files(Vec<String>),
}

impl Value {
    /// 渲染成用于替换的字符串。
    ///
    /// 🔴 多文件用 `\n` 拼接 —— 与 `MatchFileExtList`（`Matching.ahk:136`）
    /// 和 `RunReplaced`（`Handlers.ahk:77`）的分隔符一致。
    pub fn render(&self) -> String {
        match self {
            Value::Text(s) => s.clone(),
            Value::Files(v) => v.join("\n"),
        }
    }
}

/// AHK `Send()` 的保留前缀，**不是变量**，展开时原样透传。
///
/// # 为什么必须特判
///
/// `{text}` 是 AHK v2 `Send()` 的语法：它让后面的内容按**字面**发送，
/// 不解析 `+^#!{}` 等修饰符。生产配置里用了 5 次（实测 `data/config.json`
/// 的 `keysToSend`）：
///
/// ```text
/// "{text}git add -A; git commit -a -m \"\"; git push origin"
/// "{text}我爱尼娅! \n{text}( 还 有 大 家 )"
/// "{text}➤ "
/// ```
///
/// 如果不特判，`expand` 会把它当成未定义变量 `text` 而**报错**，
/// 这 5 条配置全部失效。实测踩到过：`send_keys_are_not_quoted` 测试
/// 因此失败。
///
/// 🔴 类似的 AHK Send 保留字还有 `{Raw}`、`{Blind}`，但生产配置里
/// 没出现，等出现再加 —— 不预先臆测。
pub const SEND_LITERAL_PREFIX: &str = "text";

/// 替换失败的原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpandError {
    /// 模板引用了未定义的变量。
    ///
    /// 🔴 带上变量名，让错误可定位。静默替换成空串是更糟的选择：
    /// 用户会看到「动作执行了但结果不对」，而不知道该改哪里。
    UnknownVariable(String),
    /// 模板里有未闭合的 `{`。
    UnclosedBrace,
}

/// 执行上下文：变量表。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExecContext {
    vars: BTreeMap<String, Value>,
}

impl ExecContext {
    pub fn new() -> Self {
        Self::default()
    }

    /// 设置变量。同名覆盖。
    pub fn set(&mut self, name: impl Into<String>, value: Value) {
        self.vars.insert(name.into(), value);
    }

    /// 便捷方法：设置文本变量。
    pub fn set_text(&mut self, name: impl Into<String>, text: impl Into<String>) {
        self.set(name, Value::Text(text.into()));
    }

    /// 读取变量。
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.vars.get(name)
    }

    pub fn has(&self, name: &str) -> bool {
        self.vars.contains_key(name)
    }

    pub fn len(&self) -> usize {
        self.vars.len()
    }

    pub fn is_empty(&self) -> bool {
        self.vars.is_empty()
    }

    /// 展开模板中的占位符。
    ///
    /// 支持 `{name}` 与 `%name%` 两种形式（见模块文档）。
    ///
    /// # 转义
    ///
    /// `{{` → 字面量 `{`。注意这与「变量名以 `{` 开头」不同：
    /// `{{name}}` 展开为 `{name}`，不查表。
    pub fn expand(&self, template: &str) -> Result<String, ExpandError> {
        let mut out = String::with_capacity(template.len());
        let chars: Vec<char> = template.chars().collect();
        let mut i = 0;

        while i < chars.len() {
            let c = chars[i];

            // ── {{ 与 }} 转义
            //
            // 🔴 `}}` 也必须吃掉。只处理 `{{` 时，`{{q}}` 会输出 `{q}}` ——
            //    多一个右花括号。这个 bug 是测试 `double_brace_escapes`
            //    抓出来的。
            if c == '{' && i + 1 < chars.len() && chars[i + 1] == '{' {
                out.push('{');
                i += 2;
                continue;
            }
            if c == '}' && i + 1 < chars.len() && chars[i + 1] == '}' {
                out.push('}');
                i += 2;
                continue;
            }

            // ── {name}
            if c == '{' {
                let Some(close) = find_char(&chars, i + 1, '}') else {
                    return Err(ExpandError::UnclosedBrace);
                };
                let name: String = chars[i + 1..close].iter().collect();
                // 🔴 `{text}` 是 AHK Send 的字面量前缀，原样透传，不当变量
                if name == SEND_LITERAL_PREFIX {
                    out.push_str("{text}");
                    i = close + 1;
                    continue;
                }
                let Some(v) = self.vars.get(&name) else {
                    return Err(ExpandError::UnknownVariable(name));
                };
                out.push_str(&v.render());
                i = close + 1;
                continue;
            }

            // ── %name%（兼容形）
            if c == '%' {
                if let Some(close) = find_char(&chars, i + 1, '%') {
                    let name: String = chars[i + 1..close].iter().collect();
                    if let Some(v) = self.vars.get(&name) {
                        out.push_str(&v.render());
                        i = close + 1;
                        continue;
                    }
                    // 🔴 不认识的 %name% **不报错**，原样输出。
                    //    理由：`%` 在命令行里是合法字符（Windows 批处理变量、
                    //    百分号本身），把 `100%` 当成未定义变量会让正常文本失败。
                    //    这与 `{name}` 的处理不同 —— 花括号在普通文本里罕见，
                    //    出现基本就是占位符。
                }
                out.push('%');
                i += 1;
                continue;
            }

            out.push(c);
            i += 1;
        }

        Ok(out)
    }
}

fn find_char(chars: &[char], from: usize, target: char) -> Option<usize> {
    (from..chars.len()).find(|&i| chars[i] == target)
}

/// 内容含空格且未加引号时自动包双引号（`Handlers.ahk:92-98` 的 `QuoteIfSpace`）。
///
/// # 为什么需要
///
/// 用户选中 `C:\Program Files\a.txt` 后走「用程序打开」路径，命令模板是
/// `code.exe {selected}`。不包引号的话，命令行会被拆成两个参数，程序打不开文件。
///
/// # 边界
///
/// - 不含空格 → 原样返回（不加多余引号，否则 `"a.txt"` 在某些程序里会失败）
/// - 已以 `"` 开头 → 原样返回（用户自己加了引号，不要重复加）
pub fn quote_if_space(text: &str) -> String {
    if text.contains(' ') && !text.starts_with('"') {
        format!("\"{text}\"")
    } else {
        text.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> ExecContext {
        let mut c = ExecContext::new();
        c.set_text("selected", "hello");
        c.set_text("q", "rust");
        c
    }

    #[test]
    fn expands_braces_form() {
        assert_eq!(ctx().expand("search {q}").unwrap(), "search rust");
    }

    #[test]
    fn expands_percent_form() {
        // 兼容形：AHK 配置里大量使用 %selected%
        assert_eq!(ctx().expand("search %q%").unwrap(), "search rust");
    }

    #[test]
    fn both_forms_in_one_template() {
        assert_eq!(
            ctx().expand("{selected} and %selected%").unwrap(),
            "hello and hello"
        );
    }

    #[test]
    fn unknown_brace_variable_is_an_error() {
        // 🔴 静默替换成空串会让用户以为动作成功
        assert_eq!(
            ctx().expand("{nope}"),
            Err(ExpandError::UnknownVariable("nope".into()))
        );
    }

    #[test]
    fn send_literal_prefix_passes_through() {
        // 🔴 {text} 是 AHK Send 的字面量前缀，不是变量。
        //    生产配置用了 5 次，报错会让它们全部失效。
        assert_eq!(ctx().expand("{text}hello").unwrap(), "{text}hello");
        assert_eq!(ctx().expand("{text}").unwrap(), "{text}");
    }

    #[test]
    fn send_literal_prefix_mixes_with_variables() {
        // 生产配置的真实形态（bin/behaviors/send_keys/behavior.json:7 建议）
        let mut c = ExecContext::new();
        c.set_text("selected", "选中的文字");
        assert_eq!(c.expand("{text}%selected%").unwrap(), "{text}选中的文字");
    }

    #[test]
    fn real_config_keys_to_send_forms() {
        // data/config.json:2111 的真实形态
        let mut c = ExecContext::new();
        c.set_text("selected", "X");
        assert_eq!(
            c.expand("{text}我爱尼娅! \n{text}( 还 有 大 家 )").unwrap(),
            "{text}我爱尼娅! \n{text}( 还 有 大 家 )"
        );
    }

    #[test]
    fn unknown_percent_variable_is_left_alone() {
        // `%` 在命令行里合法（100%、批处理变量），不能报错
        assert_eq!(ctx().expand("100% done").unwrap(), "100% done");
    }

    #[test]
    fn lone_percent_is_left_alone() {
        assert_eq!(ctx().expand("50%").unwrap(), "50%");
    }

    #[test]
    fn double_brace_escapes() {
        assert_eq!(ctx().expand("{{q}}").unwrap(), "{q}");
        assert_eq!(ctx().expand("{{}}").unwrap(), "{}");
    }

    #[test]
    fn double_close_brace_escapes() {
        // 🔴 单独验证 `}}` —— 只处理 `{{` 时会多输出一个 `}`
        assert_eq!(ctx().expand("a}}b").unwrap(), "a}b");
    }

    #[test]
    fn escape_does_not_look_up_variables() {
        // {{selected}} 是字面量，不是查表
        assert_eq!(ctx().expand("{{selected}}").unwrap(), "{selected}");
    }

    #[test]
    fn unclosed_brace_is_an_error() {
        assert_eq!(ctx().expand("open {q"), Err(ExpandError::UnclosedBrace));
    }

    #[test]
    fn files_render_with_newline() {
        let mut c = ExecContext::new();
        c.set("files", Value::Files(vec!["a.txt".into(), "b.txt".into()]));
        assert_eq!(c.expand("{files}").unwrap(), "a.txt\nb.txt");
    }

    #[test]
    fn empty_context_passes_through_plain_text() {
        let c = ExecContext::new();
        assert_eq!(
            c.expand("no placeholders here").unwrap(),
            "no placeholders here"
        );
    }

    #[test]
    fn set_overwrites() {
        let mut c = ExecContext::new();
        c.set_text("x", "1");
        c.set_text("x", "2");
        assert_eq!(c.get("x"), Some(&Value::Text("2".into())));
    }

    #[test]
    fn quote_if_space_adds_quotes() {
        assert_eq!(
            quote_if_space("C:\\Program Files\\a.txt"),
            "\"C:\\Program Files\\a.txt\""
        );
    }

    #[test]
    fn quote_if_space_leaves_clean_paths() {
        assert_eq!(quote_if_space("C:\\a.txt"), "C:\\a.txt");
    }

    #[test]
    fn quote_if_space_respects_existing_quotes() {
        // 用户自己加了引号，不要变成 ""...""
        assert_eq!(quote_if_space("\"a b\""), "\"a b\"");
    }

    #[test]
    fn real_world_search_url() {
        // bin/behaviors/search/behavior.json:19 的实际模板
        let mut c = ExecContext::new();
        c.set_text("selected", "中文 关键词");
        assert_eq!(
            c.expand("https://bing.com/search?q=%selected%").unwrap(),
            "https://bing.com/search?q=中文 关键词"
        );
    }
}
