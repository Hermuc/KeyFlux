//! GPUI 页面路由与各页面实现的公共入口。

use config_ui_reactor::app::PageKind;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::SettingsWindow;
use crate::widgets;

pub mod abbr;
pub mod action_editor;
pub mod guide;
pub mod keymap;
pub mod plugins;
pub mod selected_action;
pub mod settings;

impl SettingsWindow {
    pub fn render_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(entry) = self.shell.nav.get(self.shell.page_index) else {
            return widgets::empty_state("（无导航项）").into_any_element();
        };
        match entry.kind {
            PageKind::Guide => self.page_guide(window, cx),
            PageKind::SelectedAction => self.page_selected_action(window, cx),
            PageKind::Plugins => self.page_plugins(window, cx),
            PageKind::Settings => self.page_settings(window, cx),
            PageKind::Abbr(id) => self.page_abbr(id, window, cx),
            PageKind::Keymap(id) => self.page_keymap(id, window, cx),
        }
    }
}
