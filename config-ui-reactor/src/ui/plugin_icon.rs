//! 插件图标视图（**唯一构造点**）：把 `services::plugin_icon::IconSource` 变成一个固定尺寸的
//! WinUI `Image`，或在任何失败下变成通用占位图。
//!
//! # 为什么是一个 Component 而不是普通函数
//!
//! 图标经 `Image::source_file` 走 URI 通道异步解码（`.svg` 由 reactor 自动选
//! `SvgImageSource`，位图选 `BitmapImage`）。文件**存在**不等于**能解码**：截断的 PNG、
//! 语法错的 SVG 只会在解码完成时才报 `ImageFailed`。此时要把这张卡切到占位图 ——
//! 这是一次**局部**状态变化。用 Component 把"是否已失败"关在图标自己内部，失败信号
//! 不必冒泡成 `Shell::Message` 的一个新变体（插件页其它卡片、其它页面对此一无所知）。
//!
//! # 健壮性边界
//!
//! | 失败形态 | 在哪一步发现 | 结果 |
//! |---|---|---|
//! | 清单未声明 / 路径不安全 / 无插件根目录 | `services::plugin_icon::resolve` | 直接占位 |
//! | 文件不存在 / 空文件 / 格式不受支持 | `services::plugin_icon::check`（渲染前） | 直接占位 |
//! | 文件存在但无法解码 | WinUI `ImageFailed` 事件 | 组件切到占位并重渲 |
//!
//! 前两种由本模块在**建 `Image` 之前**问完（纯逻辑层给结论），
//! 第三种只能等异步解码回来 —— 这就是本模块必须是 Component 的唯一理由。
//!
//! 任何一种都不会 panic、不会留空白缺口；占位图与真图标**同尺寸**，卡片高度不跳。

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use windows_reactor::*;

use crate::services::plugin_icon::{self, IconSource, REASON_DECODE_FAILED};
use crate::theme;

/// 图标边长（DIP）。与 Windows 11 设置页应用列表的图标尺寸一致。
pub const ICON_SIZE: f64 = 32.0;
/// 图标圆角半径（DIP）。
const ICON_RADIUS: f64 = 7.0;

/// 占位图内的字母字号（DIP）。
const PLACEHOLDER_FONT_SIZE: f64 = 14.0;

/// `PluginIcon` 的输入。`plugin_id` 参与相等性比较：不同插件的图标是不同实例，
/// 一个插件的解码失败不会把另一个插件的图标也切成占位。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconInput {
    pub plugin_id: String,
    /// 显示名（占位图取其首字母）。
    pub display_name: String,
    /// 解析后的图标来源（已是绝对路径或占位原因）。
    pub source: IconSource,
}

/// 插件图标组件：状态只有一个布尔位 —— 是否已回退到占位图。
pub struct PluginIcon {
    fallback: bool,
}

impl Component for PluginIcon {
    type Input = IconInput;
    type Message = ();

    fn create(_input: &Self::Input, _context: &ComponentContext<Self>) -> Self {
        Self { fallback: false }
    }

    /// 输入变了（例如换了一个插件复用同一位置）⇒ 清掉上一次的失败态，重新尝试加载。
    fn input_changed(&mut self, _input: &Self::Input, _context: &ComponentContext<Self>) {
        self.fallback = false;
    }

    fn update(&mut self, _message: (), _context: &ComponentContext<Self>) {
        self.fallback = true;
    }

    fn view(&self, input: &Self::Input, context: &mut ViewContext<Self>) -> View {
        let initial = initial_of(&input.display_name);
        if self.fallback {
            note_placeholder(&input.plugin_id, REASON_DECODE_FAILED);
            return placeholder(&initial);
        }
        let path = match &input.source {
            IconSource::Declared(path) => path,
            IconSource::Placeholder(reason) => {
                note_placeholder(&input.plugin_id, reason);
                return placeholder(&initial);
            }
        };
        // 文件缺失 / 空文件 / 格式不受支持 ⇒ 直接占位，不交给 WinUI 做注定失败的解码。
        if let Err(reason) = plugin_icon::check(path) {
            note_placeholder(&input.plugin_id, reason);
            return placeholder(&initial);
        }
        match try_image(path, context) {
            Some(view) => view,
            None => {
                note_placeholder(&input.plugin_id, REASON_DECODE_FAILED);
                placeholder(&initial)
            }
        }
    }
}

/// 构造一个插件图标视图（外部唯一入口）。
pub fn icon_view(plugin_id: &str, display_name: &str, source: IconSource) -> View {
    View::component::<PluginIcon>(IconInput {
        plugin_id: plugin_id.to_string(),
        display_name: display_name.to_string(),
        source,
    })
}

/// 通用占位图（**唯一实现**）：固定尺寸、圆角、淡底、居中字形。
///
/// 用**插件名首字母**而不是图标字体：reactor 没有逐控件的字体族 builder
/// （`theme.rs` 对此有登记），Segoe Fluent Icons 在这里用不上。首字母让多张占位卡
/// 之间仍可区分，比一个通用方块更有辨识度。
pub fn placeholder(initial: &str) -> View {
    Border::new()
        .width(ICON_SIZE)
        .height(ICON_SIZE)
        .corner_radius(CornerRadius::uniform(ICON_RADIUS))
        .background(theme::sand())
        .content(
            TextBlock::new()
                .text(initial.to_string())
                .font_size(PLACEHOLDER_FONT_SIZE)
                .font_weight(FontWeight::SEMI_BOLD)
                .foreground(theme::solid(theme::SLATE_GRAY))
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Center),
        )
}

/// 尝试用真图标构建 `Image`；文件不存在 / 路径无法转 URI 时返回 `None`。
///
/// ⚠️ `source_file` 返回 `Result` ⇒ 必须是链式调用的**最后一步**。
fn try_image(path: &Path, context: &mut ViewContext<PluginIcon>) -> Option<View> {
    // 存在性与格式已由 `services::plugin_icon::check` 把过关，
    // 这里只处理"文件在、但内容解不开"这一种情况（异步 `ImageFailed`）。
    // 解码失败 ⇒ 给自己发一条消息 ⇒ update 置 fallback ⇒ 下次 view 返回占位图。
    // `context.message(())` 返回 `Callback<()>`，恰好是 `on_failed` 要的 unit callback。
    let on_failed = context.message(());
    Image::new()
        .width(ICON_SIZE)
        .height(ICON_SIZE)
        .stretch(Stretch::Uniform)
        .on_failed(on_failed)
        .source_file(path)
        .ok()
        .map(View::from)
}

/// 占位原因的**去重诊断日志**：每个插件 × 每种原因只记一次。
///
/// 为什么必须去重：`view` 每次重建都会走到占位分支，不去重会把
/// `%TEMP%\keyflux-panel-dev.log` 刷满，反而埋掉真正有用的现场。
/// 为什么用 `HashSet` 而不是计数：要区分「哪个插件的哪种原因」，
/// 才能一眼看出是某个插件坏了、还是某类文件普遍不受支持。
/// 返回是否**首次**记录（`true` = 本次真的写了一行日志）——抽成返回值是为了让
/// 「去重」这个语义可以被单测断言，而不是只能靠肉眼看日志。
fn note_placeholder(plugin_id: &str, reason: &str) -> bool {
    static NOTED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let noted = NOTED.get_or_init(|| Mutex::new(HashSet::new()));
    // 锁中毒也要能继续画界面：诊断失败不能变成渲染失败。
    let Ok(mut guard) = noted.lock() else {
        return false;
    };
    // `\u{1}` 作分隔符：插件 id 与原因都不会包含它，拼接无歧义。
    let first = guard.insert(format!("{plugin_id}\u{1}{reason}"));
    if first {
        crate::devlog!("[plugin-icon] {plugin_id}: {reason} ⇒ 显示占位图");
    }
    first
}

/// 取显示用的首字母：按字符（不是字节）取第一个，避免把中文/emoji 切成半个。
fn initial_of(name: &str) -> String {
    name.trim()
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// 占位图与真图标同尺寸：卡片高度不会因某张卡退回占位而跳变。
    #[test]
    fn icon_size_is_fixed() {
        assert_eq!(ICON_SIZE, 32.0);
    }

    /// 输入相等性含 plugin_id：两个插件即使指向同一个图标文件也是不同实例。
    #[test]
    fn input_identity_includes_plugin_id() {
        let a = IconInput {
            plugin_id: "a".into(),
            display_name: "A".into(),
            source: IconSource::Declared(PathBuf::from("/x/a.svg")),
        };
        let b = IconInput {
            plugin_id: "b".into(),
            display_name: "B".into(),
            source: IconSource::Declared(PathBuf::from("/x/a.svg")),
        };
        assert_ne!(a, b);
    }

    /// A1：「占位原因有出口」—— 每次走占位分支都会尝试记录，且**同插件同原因只记一次**。
    ///
    /// ⚠️ 本用例会真的往 `%TEMP%\keyflux-panel-dev.log` 写 3 行（id 前缀 `test-plugin-`）。
    /// 这是**有意的**：要证明的就是「端到端写到盘上了」，而不是只测一个 HashSet。
    /// 看到日志里有 `test-plugin-*` 行即是本测试留下的，不是产品缺陷。
    ///
    /// 这条用例守的是自查发现的缺陷：`REASON_*` 曾是一组无人读取的常量，
    /// 占位原因只活在枚举里、到不了任何日志。
    #[test]
    fn placeholder_reasons_are_noted_and_deduplicated() {
        use crate::services::plugin_icon::{REASON_UNDECLARED, REASON_UNSAFE};

        assert!(
            note_placeholder("test-plugin-a", REASON_UNDECLARED),
            "首次出现必须真的写日志"
        );
        assert!(
            !note_placeholder("test-plugin-a", REASON_UNDECLARED),
            "同插件 × 同原因：第二次起不重复刷日志"
        );
        assert!(
            note_placeholder("test-plugin-a", REASON_UNSAFE),
            "同插件 × 不同原因：必须分别记录（否则看不出换了哪类问题）"
        );
        assert!(
            note_placeholder("test-plugin-b", REASON_UNDECLARED),
            "不同插件 × 同原因：必须分别记录（才能定位是哪个插件坏了）"
        );
    }

    /// 首字母按**字符**取：中文名不被切碎、小写转大写、空白名退空串。
    #[test]
    fn initial_is_first_char_uppercased() {
        assert_eq!(initial_of("everything_search"), "E");
        assert_eq!(initial_of("快速切换"), "快");
        assert_eq!(initial_of("  appsearch"), "A");
        assert_eq!(initial_of(""), "");
        assert_eq!(initial_of("   "), "");
    }
}
