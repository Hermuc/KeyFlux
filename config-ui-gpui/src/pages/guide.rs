//! 使用指南页：标题 + 空态/加载态 + 共享 Markdown 块模型渲染 + 编辑入口。
//!
//! 文档来自 `shell.doc_md`（自定义 `overviewDocMd` 优先，否则是出厂 `config_doc.md`）。
//! 链接/图片的内部路径按后端端口拼接（已登记本地静态站时保留 `/…`，由
//! `crate::markdown` 转成本地资源路径）。

use config_ui_reactor::app::Message;
use config_ui_reactor::services::markdown::{self, MdBlock, MdInline, MdInlineKind};
use config_ui_reactor::services::{doc_assets, i18n};
use gpui_kit::assets::IconName;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::SettingsWindow;
use crate::widgets;

impl SettingsWindow {
    pub fn page_guide(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let title = self.current_page_title();
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .w_full()
            .max_w(px(920.0))
            .child(widgets::page_title(title, None));

        if self.shell.loading {
            body = body.child(widgets::empty_state(i18n::t("917")));
            return guide_scroll(body);
        }

        let Some(port) = self.shell.port else {
            body = body.child(widgets::empty_state("后端未连接"));
            return guide_scroll(body);
        };

        if self.shell.doc_md.trim().is_empty() {
            body = body.child(self.guide_empty_state(cx));
            return guide_scroll(body);
        }

        let mut blocks = markdown::parse(&self.shell.doc_md);
        resolve_doc_links(&mut blocks, port);
        let rendered = crate::markdown::render_blocks(&blocks, cx);

        let doc = widgets::card_padded()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .children(rendered);

        // 页脚来源说明 + 「编辑使用指南」入口。
        let footer = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .w_full()
            .child(widgets::caption(i18n::t("931")))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        widgets::secondary_button("guide-edit", i18n::t("2406"))
                            .icon(IconName::SquarePen)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dispatch(Message::GuideEditOpen, cx);
                            })),
                    )
                    .child(widgets::caption(i18n::t("2407"))),
            );

        body = body.child(doc).child(footer);
        guide_scroll(body)
    }

    /// 空文档态：帮助文档不可用提示 + 快速上手引导 + 编辑入口。
    fn guide_empty_state(&self, cx: &mut Context<Self>) -> AnyElement {
        widgets::card_padded()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(widgets::heading(i18n::t("932")))
            .child(widgets::body_text(i18n::t("934")))
            .child(widgets::heading(i18n::t("935")))
            .child(widgets::body_text(i18n::t("936")))
            .child(widgets::body_text(i18n::t("937")))
            .child(widgets::body_text(i18n::t("938")))
            .child(
                widgets::primary_button(cx, "guide-edit-empty", i18n::t("2406"))
                    .icon(IconName::SquarePen)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dispatch(Message::GuideEditOpen, cx);
                    })),
            )
            .into_any_element()
    }

    /// 当前页标题：静态页取 `PageKind::title()`，键位/缩写页回退侧栏标签。
    fn current_page_title(&self) -> String {
        match self.shell.nav.get(self.shell.page_index) {
            Some(entry) => {
                let title = entry.kind.title();
                if title.is_empty() {
                    entry.label.clone()
                } else {
                    title
                }
            }
            None => i18n::t("913"),
        }
    }
}

/// 带独立 id 的页面滚动容器（与其它页面的 `page-scroll` 隔离，避免 id 冲突）。
fn guide_scroll(body: Div) -> AnyElement {
    div()
        .id("guide-page-scroll")
        .size_full()
        .overflow_y_scroll()
        .px(px(28.0))
        .py(px(24.0))
        .child(body)
        .into_any_element()
}

/// 把内部链接/图片路径按后端端口拼成 `http://127.0.0.1:{port}/…`。
///
/// 已登记本地静态站（`doc_assets::site_dir`）时保留原 `/…` 路径，交给
/// `crate::markdown` 走本地资源；未登记时才退回后端静态站端口。
fn resolve_doc_links(blocks: &mut [MdBlock], port: u16) {
    for block in blocks {
        match block {
            MdBlock::Paragraph { inlines } => resolve_inlines(inlines, port),
            MdBlock::List { items } => {
                for item in items {
                    resolve_inlines(&mut item.inlines, port);
                }
            }
            MdBlock::Image { src, .. } => {
                let is_external = src.starts_with("http://") || src.starts_with("https://");
                if !is_external && doc_assets::asset_path(src).is_none() {
                    *src = format!("http://127.0.0.1:{port}/{}", src.trim_start_matches('/'));
                }
            }
            MdBlock::Heading { .. } => {}
        }
    }
}

fn resolve_inlines(inlines: &mut [MdInline], port: u16) {
    for inline in inlines {
        if inline.kind == MdInlineKind::Link
            && inline.url.starts_with('/')
            && doc_assets::asset_path(&inline.url).is_none()
        {
            inline.url = format!("http://127.0.0.1:{port}{}", inline.url);
        }
    }
}
