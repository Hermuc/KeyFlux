//! 模板渲染 —— `CommandInputSkin.tmpl` 的逐字改写。
//!
//! 渲染入口：[`render_command_input_skin`] ⇒ `bin/CommandInputSkin.txt`。
//!
//! 字节口径（由 `tools/parity` 的 `skin` 基线守护）：
//! 1. **CRLF**：统一在末尾做 `\r\n→\n→\r\n` 归一。
//! 2. **BOM**：`CommandInputSkin.tmpl` 无 BOM ⇒ 产物无 BOM。

use crate::generator::model::Config;

/// Go `SaveAHK` 的行尾归一：先 `\r\n`→`\n`，再 `\n`→`\r\n`。
fn normalize_to_crlf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\n', "\r\n")
}

/// 渲染 `CommandInputSkin.tmpl` ⇒ `CommandInputSkin.txt` 的字节（CRLF，**无** BOM）。
///
/// Go 模板头部是一行 `{{/* 注释 */}}`，渲染为空串但**保留其后的换行** ⇒ 产物以空行开头；
/// 18 个字段各是一对 `{{ if 值 }}{{ 值 }}{{ else }}默认{{ end }}`（空串走默认值）。
pub fn render_command_input_skin(config: &Config) -> String {
    let skin = &config.options.command_input_skin;
    let mut out = String::new();

    // 首行模板注释渲染为空 + 其换行 ⇒ 产物首字符是换行。
    out.push('\n');

    // 逐字段：字面前缀（含对齐空格）严格照抄模板，值空则用默认字面量。
    let fields: [(&str, &str, &str); 18] = [
        (
            "backgroundColor         = ",
            &skin.background_color,
            "#FFFFFF",
        ),
        (
            "backgroundOpacity       = ",
            &skin.background_opacity,
            "0.9",
        ),
        ("borderWidth             = ", &skin.border_width, "3"),
        ("borderColor             = ", &skin.border_color, "#FFFFFF"),
        ("borderOpacity           = ", &skin.border_opacity, "1.0"),
        ("borderRadius            = ", &skin.border_radius, "10"),
        ("cornerColor             = ", &skin.corner_color, "#000000"),
        ("cornerOpacity           = ", &skin.corner_opacity, "0.0"),
        (
            "gridlineColor           = ",
            &skin.gridline_color,
            "#2843AD",
        ),
        ("gridlineOpacity         = ", &skin.gridline_opacity, "0.04"),
        ("keyColor                = ", &skin.key_color, "#000000"),
        ("keyOpacity              = ", &skin.key_opacity, "1.0"),
        (
            "hideAnimationDuration   = ",
            &skin.hide_animation_duration,
            "0.34",
        ),
        ("windowYPos              = ", &skin.window_y_pos, "0.25"),
        ("windowWidth             = ", &skin.window_width, "700"),
        (
            "windowShadowColor       = ",
            &skin.window_shadow_color,
            "#000000",
        ),
        (
            "windowShadowOpacity     = ",
            &skin.window_shadow_opacity,
            "0.5",
        ),
        (
            "windowShadowSize        = ",
            &skin.window_shadow_size,
            "3.0",
        ),
    ];
    for (index, (prefix, value, default)) in fields.iter().enumerate() {
        out.push_str(prefix);
        if value.is_empty() {
            out.push_str(default);
        } else {
            out.push_str(value);
        }
        // 末行无换行（模板最后一行 `{{ end }}` 后无换行）。
        if index + 1 < fields.len() {
            out.push('\n');
        }
    }

    normalize_to_crlf(&out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generator::config as config_parse;
    use std::path::PathBuf;

    fn parse(corpus: &str) -> Config {
        let path = PathBuf::from(format!("../tools/parity/corpus/{corpus}/config.json"));
        config_parse::parse_config(&path, "").expect("语料应可解析")
    }

    fn reference(name: &str) -> Vec<u8> {
        std::fs::read(format!("../tools/parity/reference/{name}"))
            .unwrap_or_else(|error| panic!("读取基线 {name} 失败: {error}"))
    }

    /// 皮肤产物：**无** BOM + CRLF；空皮肤段走模板 else 默认字面量。
    #[test]
    fn skin_factory_matches_go_reference() {
        let config = parse("factory");
        assert_eq!(
            render_command_input_skin(&config).into_bytes(),
            reference("factory.skin.txt")
        );
    }

    /// 皮肤产物不含 BOM。
    #[test]
    fn skin_has_no_bom() {
        let config = parse("factory");
        let bytes = render_command_input_skin(&config).into_bytes();
        assert!(!bytes.starts_with(&[0xEF, 0xBB, 0xBF]));
    }
}
