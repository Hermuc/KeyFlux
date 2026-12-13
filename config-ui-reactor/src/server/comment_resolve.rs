//! 把 `Action.comment` 里的 `label:N` 占位符消解成文案。
//!
//! # 为什么需要它
//!
//! Go 时代的配置用 `label:N` 引用面板文案表（`resources/i18n.json`），但**全仓没有
//! 任何代码解析这个前缀**：`comment` 被原样写进 `config.json`，再被引擎当作候选备注
//! （或干脆不显示）。结果是缩写候选右侧长期空白，而 `label:19` 这种内部记号
//! 永远不会变成「关机」——侧车 `abbr-hints.gen.txt` 曾用历史生成端绕过它，
//! 那个生成端如今已不存在，侧车只会越来越旧。
//!
//! 这里在 `PUT /config` 落盘**之前**把它翻译掉，于是落盘的 `comment` 就是可直接
//! 显示的文本：引擎侧不需要读任何侧车，也不需要自己内置一份文案表。
//!
//! # 为什么在这一层，而不是 generator 或引擎
//!
//! * 文案表的唯一真源是 [`crate::services::i18n`]（编译期 `include_str!` 内嵌
//!   `resources/i18n.json`）；`generator` 是零依赖的纯逻辑层，不该反向依赖服务层。
//! * 引擎（`kf-engine`）拿不到这张表；在那里再放一份就是「同一批文案抄两份」，
//!   本仓库已为这类复制付过代价（见 `Makefile` 里 duplicate-command 的注释）。
//!
//! 这是 server 模块对 `services` 的唯一依赖，且**只读、无 IO、无全局副作用**。

use crate::generator::model::Config;
use crate::services::i18n;

/// 文案引用前缀。
const PREFIX: &str = "label:";

/// 就地消解整份配置里所有动作的 `comment`。
pub fn resolve(config: &mut Config) {
    for keymap in &mut config.keymaps {
        for actions in keymap.hotkeys.values_mut() {
            for action in actions.iter_mut() {
                action.comment = resolve_one(&action.comment);
            }
        }
    }
}

/// 单条 comment 的消解。
///
/// * 不是 `label:` 前缀 → **原样返回**（用户手写的注释不该被覆盖）
/// * 键查不到文案 → 返回空串（宁可空着，也不把 `19` 这种内部编号显示给用户）
fn resolve_one(comment: &str) -> String {
    let Some(raw_key) = comment.trim().strip_prefix(PREFIX) else {
        return comment.to_string();
    };
    let key = raw_key.trim();
    if key.is_empty() {
        return String::new();
    }
    let text = i18n::t(key);
    // `i18n::t` 对未知键会**原样返回键**（见其文档）。那不是文案，清空。
    if text == key {
        return String::new();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generator::model::{Action, Keymap};
    use std::collections::BTreeMap;

    fn config_with(comments: &[&str]) -> Config {
        let mut hotkeys: BTreeMap<String, Vec<Action>> = BTreeMap::new();
        hotkeys.insert(
            "cw".to_string(),
            comments
                .iter()
                .map(|c| Action {
                    comment: (*c).to_string(),
                    ..Default::default()
                })
                .collect(),
        );
        Config {
            keymaps: vec![Keymap {
                hotkeys,
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    /// 已知键 → 文案（与同一函数取到的值比对，避免写死中文）。
    #[test]
    fn resolves_known_label_to_text() {
        let mut cfg = config_with(&["label:19"]);
        resolve(&mut cfg);
        assert_eq!(cfg.keymaps[0].hotkeys["cw"][0].comment, i18n::t("19"));
        assert!(!cfg.keymaps[0].hotkeys["cw"][0].comment.is_empty());
    }

    /// 手写注释原样保留 —— 这是不能覆盖用户数据的那条线。
    #[test]
    fn keeps_handwritten_comment() {
        let mut cfg = config_with(&["打开 steam"]);
        resolve(&mut cfg);
        assert_eq!(cfg.keymaps[0].hotkeys["cw"][0].comment, "打开 steam");
    }

    /// 未知键清空，绝不让内部编号漏到界面上。
    #[test]
    fn clears_unknown_label() {
        let mut cfg = config_with(&["label:999999"]);
        resolve(&mut cfg);
        assert_eq!(cfg.keymaps[0].hotkeys["cw"][0].comment, "");
    }

    /// 空键同样是占位残渣。
    #[test]
    fn clears_empty_label() {
        let mut cfg = config_with(&["label:   "]);
        resolve(&mut cfg);
        assert_eq!(cfg.keymaps[0].hotkeys["cw"][0].comment, "");
    }
}
