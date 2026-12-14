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

/// AHK `Send()` 的**按键名**，不是变量，展开时原样透传。
///
/// # 为什么这份清单必须存在
///
/// 上面 `SEND_LITERAL_PREFIX` 的注释说「生产配置里没出现，等出现再加」。
/// **Round 85 全量扫描证明它们出现了** —— 81 条启用动作里 7 条因此失败：
///
/// ```text
///   CapsLock:*0       UnknownVariable("home")
///   F 模式:*m         UnknownVariable("blind")
///   F 模式:*p         UnknownVariable("tab")
///   Command:edge      UnknownVariable("enter")
///   Command:tm        UnknownVariable("esc")
///   F 模式:*w         UnknownVariable("backspace")
/// ```
///
/// # 两层职责的边界
///
/// `sendseq.rs` 是**发送层**，它认识 `{home}` / `{tab}` / `{enter}` 等
/// 按键名并翻译成 KeyDown/KeyUp。展开器是**变量层**，只管 `{selected}`
/// 这类要替换的值。
///
/// 展开器把按键名当变量报错，等于越权处理了发送层的事 —— 而且必然处理错，
/// 因为它不知道该按哪个键。
///
/// # 清单来源
///
/// 取自 `sendseq.rs` 已支持的命名键（实测覆盖生产配置的全部 7 条失败项）。
/// 新增按键名时**两处都要加**，否则又是一次「展开器报未知变量」。
pub const SEND_KEY_NAMES: &[&str] = &[
    // 编辑键
    "backspace",
    "delete",
    "del",
    "insert",
    "ins",
    "enter",
    "return",
    "tab",
    "space",
    "esc",
    "escape",
    // 方向键
    "left",
    "right",
    "up",
    "down",
    "home",
    "end",
    "pgup",
    "pgdn",
    // 修饰符（Send 里也可写作 {ctrl} 等）
    "ctrl",
    "control",
    "alt",
    "shift",
    "lwin",
    "rwin",
    "win",
    // 功能键
    "f1",
    "f2",
    "f3",
    "f4",
    "f5",
    "f6",
    "f7",
    "f8",
    "f9",
    "f10",
    "f11",
    "f12",
    // 鼠标键（Send 里也能发）
    "lbutton",
    "rbutton",
    "mbutton",
    "xbutton1",
    "xbutton2",
    // Send 的保留前缀
    "blind",
    "raw",
];

/// 是否是 AHK Send 的按键名（大小写不敏感）。
///
/// AHK 的 Send 语法对按键名大小写不敏感：`{Enter}` 与 `{enter}` 等价。
///
/// # 三类都算按键名
///
/// 1. **命名键** —— `{enter}` / `{tab}` / `{xbutton1}` 等，见 [`SEND_KEY_NAMES`]
/// 2. **单字符键** —— `{f}` / `{j}` / `{3}`。AHK Send 里 `{x}` 表示按 X 键，
///    而 `x` 本身表示输入字符 x。实测生产配置用了 `{blind}{f}` 和 `{j}`。
/// 3. **带计数的键** —— `{left 47}` 形式。这里只判名字部分，计数由发送层解析。
///
/// # 为什么单字符也要算
///
/// 单字符**不是变量**，但也**不是任意字符都算** —— 只有 `chord` 认识的
/// 字母数字才映射到 VK。这里按「单字母数字」放行，其余仍走变量查找。
pub fn is_send_key_name(name: &str) -> bool {
    // `{left 47}` —— 只取空格前的名字部分
    let head = name.split_whitespace().next().unwrap_or("");
    if head.is_empty() {
        return false;
    }
    // 单字符：只有字母数字才是按键（`chord::key_name_to_vk_inner` 的口径）
    if head.chars().count() == 1 {
        return head
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric());
    }
    let lower = head.to_ascii_lowercase();
    SEND_KEY_NAMES.iter().any(|k| *k == lower)
}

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
    /// 展开模板，但把 `selected` 做 URL 编码（HK-08）。
    ///
    /// # 对应 AHK `Functions.ahk:222-224`
    ///
    /// ```ahk
    /// if InStr(args, "://") || InStr(target, "://") {
    ///   text := URIEncode(text)
    /// }
    /// ```
    ///
    /// 只在模板含 `://` 时编码 —— 普通动作（`code.exe {selected}`）
    /// 绝不能编码，否则路径里的空格会变成 `%20`，程序打不开文件。
    ///
    /// # 与 [`expand`](Self::expand) 的关系
    ///
    /// 编码的是**变量值**，不是展开后的整串 —— 所以不能用
    /// `expand` 之后再整体编码（那样 `https://` 前缀也会被编码）。
    /// 这里复制一份上下文、替换 `selected` 的值、再走正常展开。
    pub fn expand_for_url(&self, template: &str) -> Result<String, ExpandError> {
        let mut c = self.clone();
        if let Some(Value::Text(t)) = self.get("selected") {
            c.set_text("selected", crate::uriencode::uri_encode(t));
        }
        c.expand(template)
    }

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
                // 🔴 **先查变量表，查不到才当按键名**。顺序不能反。
                //
                // `{q}` 可能是变量（生产配置里 `search {q}` 就是），
                // `{f}` 是按键（`{blind}{f}` 输入字母 f）。
                // **两者名字形态无法区分** —— 都是单字符。
                //
                // 所以：变量优先。用户定义了 `q` 就该展开成它的值；
                // 没定义才交给发送层当按键。
                //
                // 反过来（按键优先）会让 `search {q}` 变成「按 q 键」，
                // 实测就是这么炸的：`expands_braces_form` 得到 `search {q}`
                // 而不是 `search rust`。
                if let Some(v) = self.vars.get(&name) {
                    out.push_str(&v.render());
                    i = close + 1;
                    continue;
                }
                // 变量表里没有 —— 是 AHK Send 的按键名吗？
                //
                // `{home}` / `{tab}` / `{enter}` / `{f}` 是**发送层**的语法，
                // 由 `sendseq.rs` 翻译成 KeyDown/KeyUp。展开器把它们当
                // 未知变量报错，等于越权处理了别人的事，而且必然处理错。
                //
                // 实测：81 条启用动作里 7 条因此失败（Round 85）。
                if is_send_key_name(&name) {
                    out.push('{');
                    out.push_str(&name);
                    out.push('}');
                    i = close + 1;
                    continue;
                }
                return Err(ExpandError::UnknownVariable(name));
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

    /// 🔴 AHK Send 的按键名必须原样透传，不能被当成变量。
    ///
    /// # 这个测试对应的真实缺陷
    ///
    /// Round 85 全量扫描 81 条启用动作，7 条失败：
    /// `{home}` / `{blind}` / `{tab}` / `{enter}` / `{esc}` / `{backspace}`
    /// 全被报成 `UnknownVariable`。
    ///
    /// 这些是**发送层**（`sendseq.rs`）认识的按键名，展开器不该碰。
    #[test]
    fn send_key_names_pass_through() {
        let c = ctx();
        // 生产配置里实际出现的六个
        assert_eq!(c.expand("{home}").unwrap(), "{home}");
        assert_eq!(c.expand("{blind}").unwrap(), "{blind}");
        assert_eq!(c.expand("{tab}").unwrap(), "{tab}");
        assert_eq!(c.expand("{enter}").unwrap(), "{enter}");
        assert_eq!(c.expand("{esc}").unwrap(), "{esc}");
        assert_eq!(c.expand("{backspace}").unwrap(), "{backspace}");
    }

    /// 🔴 **变量优先于按键名** —— 顺序反了会让变量被当成按键。
    ///
    /// `{q}` 与 `{f}` 形态完全相同（都是单字符），无法从名字区分。
    /// 唯一可靠的判据是**用户有没有定义这个变量**。
    ///
    /// 实测踩到过：按键名优先时 `search {q}` 展开成 `search {q}`
    /// 而不是 `search rust` —— 用户定义的变量被静默丢弃。
    #[test]
    fn defined_variable_wins_over_key_name() {
        let c = ctx();
        // `q` 已定义（ctx() 里设的），必须展开成值
        assert_eq!(c.expand("{q}").unwrap(), "rust");
        // `f` 未定义，必须是按键名原样透传
        assert_eq!(c.expand("{f}").unwrap(), "{f}");
        // 同一串里两种都要对
        assert_eq!(c.expand("{q}{f}").unwrap(), "rust{f}");
    }

    /// 单字符数字也是按键名（`{3}` = 按数字 3）。
    #[test]
    fn single_digit_is_a_key_name() {
        let c = ctx();
        assert_eq!(c.expand("{3}").unwrap(), "{3}");
    }

    /// 鼠标键也透传。
    #[test]
    fn mouse_button_names_pass_through() {
        let c = ctx();
        assert_eq!(c.expand("{xbutton1}").unwrap(), "{xbutton1}");
    }

    /// 带计数的键名（`{left 47}`）也透传。
    #[test]
    fn key_name_with_count_passes_through() {
        let c = ctx();
        assert_eq!(c.expand("{left 47}").unwrap(), "{left 47}");
    }

    /// 大小写不敏感 —— AHK 的 Send 语法如此。
    #[test]
    fn send_key_names_are_case_insensitive() {
        let c = ctx();
        assert_eq!(c.expand("{Enter}").unwrap(), "{Enter}");
        assert_eq!(c.expand("{TAB}").unwrap(), "{TAB}");
    }

    /// 按键名与变量混在一串时，各自正确处理。
    #[test]
    fn key_names_and_variables_mix() {
        let mut c = ctx();
        c.set_text("selected", "C:\\tmp");
        assert_eq!(
            c.expand("{text}{selected}{enter}").unwrap(),
            "{text}C:\\tmp{enter}"
        );
    }

    /// 未知的 `{xxx}` 仍然报错 —— 不能因为放行按键名就放行一切。
    #[test]
    fn unknown_variable_still_fails() {
        let c = ctx();
        assert!(matches!(
            c.expand("{notakey}"),
            Err(ExpandError::UnknownVariable(_))
        ));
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

    /// 🔴 HK-08：搜索模板必须对选中内容做 URL 编码。
    ///
    /// # 这条测试曾经断言「不编码」
    ///
    /// 修复前它写的是：
    /// ```text
    /// expand("https://bing.com/search?q=%selected%")
    ///   == "https://bing.com/search?q=中文 关键词"
    /// ```
    /// 空格与中文原样进 URL。空格会截断 URL，`&`/`#`/`%` 会破坏查询参数 ——
    /// 只是浏览器容错让「看起来能用」。
    ///
    /// 现在 `expand` 本身仍不编码（它是通用展开器，不知道语义），
    /// 编码由 `expand_for_url` 负责，调用点在 `planexpand`。
    /// 所以这里测的是 `expand_for_url`。
    #[test]
    fn real_world_search_url_is_encoded() {
        // bin/behaviors/search/behavior.json:19 的实际模板
        let mut c = ExecContext::new();
        c.set_text("selected", "中文 关键词");
        assert_eq!(
            c.expand_for_url("https://bing.com/search?q=%selected%")
                .unwrap(),
            "https://bing.com/search?q=%E4%B8%AD%E6%96%87%20%E5%85%B3%E9%94%AE%E8%AF%8D"
        );
    }

    /// 通用展开器 `expand` 保持原样 —— 它不知道语义，不该擅自编码。
    ///
    /// 这条守住「编码只发生在 URL 上下文」：如果 `expand` 也编码，
    /// `code.exe {selected}` 的路径空格会变成 `%20`，程序打不开文件。
    #[test]
    fn plain_expand_does_not_encode() {
        let mut c = ExecContext::new();
        c.set_text("selected", "中文 关键词");
        assert_eq!(
            c.expand("{selected}").unwrap(),
            "中文 关键词",
            "通用展开不该编码"
        );
    }
}
