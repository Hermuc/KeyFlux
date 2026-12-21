//! 使用指南 Markdown 的 GPUI 渲染层（复用共享 `services::markdown` 块模型）。

use config_ui_reactor::services::markdown::{MdBlock, MdInline, MdInlineKind};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::Sizable as _;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::theme;

/// 将 Markdown 块渲染为 GPUI 元素。
pub fn render_blocks(
    blocks: &[MdBlock],
    _cx: &mut Context<crate::app::SettingsWindow>,
) -> Vec<AnyElement> {
    let mut out = Vec::new();
    for block in blocks {
        match block {
            MdBlock::Heading { level, text } => {
                let size = match level {
                    1 => 24.0,
                    2 => 19.0,
                    3 => 16.0,
                    _ => 14.5,
                };
                out.push(
                    div()
                        .mt(if *level == 1 { px(4.0) } else { px(12.0) })
                        .mb(px(4.0))
                        .text_size(px(size))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::ink())
                        .child(text.clone())
                        .into_any_element(),
                );
            }
            MdBlock::Paragraph { inlines } => {
                out.push(render_inline_paragraph(inlines, 13.5).into_any_element());
            }
            MdBlock::List { items } => {
                let mut list = div().flex().flex_col().gap(px(4.0)).my(px(4.0));
                for item in items {
                    let indent = (item.level.saturating_sub(1) as f32) * 18.0;
                    let marker = if item.ordered {
                        format!("{}.", item.ordinal)
                    } else {
                        "•".to_string()
                    };
                    list = list.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_start()
                            .gap(px(8.0))
                            .pl(px(indent))
                            .child(
                                div()
                                    .w(px(18.0))
                                    .text_size(px(13.0))
                                    .text_color(theme::muted())
                                    .child(marker),
                            )
                            .child(render_inlines_flex(&item.inlines)),
                    );
                }
                out.push(list.into_any_element());
            }
            MdBlock::Image { src, alt } => {
                let resolved = resolve_image_source(src);
                let mut image_box = div()
                    .my(px(8.0))
                    .w_full()
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(theme::line())
                    .bg(theme::control())
                    .p(px(8.0))
                    .flex()
                    .justify_center();
                if let Some(src) = resolved {
                    image_box = image_box
                        .child(img(src).max_w(px(720.0)).max_h(px(520.0)).rounded(px(6.0)));
                } else {
                    image_box = image_box.child(
                        div()
                            .py(px(18.0))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .text_color(theme::muted())
                            .child(Icon::new(IconName::Image).small())
                            .child(if alt.is_empty() {
                                "图片".to_string()
                            } else {
                                alt.clone()
                            }),
                    );
                }
                out.push(image_box.into_any_element());
            }
        }
    }
    out
}

fn render_inlines_flex(inlines: &[MdInline]) -> Div {
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(4.0))
        .flex_1()
        .min_w(px(0.0))
        .child(render_inline_paragraph(inlines, 13.0))
}

fn render_inline_paragraph(inlines: &[MdInline], size: f32) -> Div {
    let mut row = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(4.0))
        .text_size(px(size))
        .text_color(theme::ink_soft());
    for inline in inlines {
        match inline.kind {
            MdInlineKind::Code => {
                row = row.child(
                    div()
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded(px(5.0))
                        .bg(theme::layer())
                        .border_1()
                        .border_color(theme::line_soft())
                        .font_family("Consolas")
                        .text_size(px(size - 1.0))
                        .text_color(theme::ink_soft())
                        .child(inline.text.clone()),
                );
            }
            MdInlineKind::Link => {
                let url = inline.url.clone();
                row = row.child(
                    div()
                        .id(url.clone())
                        .text_color(theme::accent_text())
                        .cursor_pointer()
                        .hover(|style| style.text_color(theme::accent_text_hover()))
                        .on_click(move |_, _, cx| {
                            let target = resolve_link_url(&url);
                            cx.open_url(&target);
                        })
                        .child(inline.text.clone()),
                );
            }
            MdInlineKind::Text => {
                row = row.child(div().child(inline.text.clone()));
            }
        }
    }
    row
}

fn resolve_image_source(src: &str) -> Option<ImageSource> {
    if src.starts_with("http://") || src.starts_with("https://") {
        return Some(ImageSource::from(src.to_string()));
    }
    if let Some(path) = config_ui_reactor::services::doc_assets::asset_path(src) {
        return Some(ImageSource::from(path));
    }
    None
}

fn resolve_link_url(url: &str) -> String {
    if url.starts_with("http://") || url.starts_with("https://") || url.starts_with("mailto:") {
        return url.to_string();
    }
    if url.starts_with('/') {
        if let Some(path) = config_ui_reactor::services::doc_assets::asset_path(url) {
            return config_ui_reactor::services::doc_assets::file_uri(&path);
        }
        return format!("http://127.0.0.1:12333{url}");
    }
    url.to_string()
}
