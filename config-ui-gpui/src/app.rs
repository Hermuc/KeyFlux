//! GPUI 设置窗口：控制器适配、输入/下拉实体缓存、外壳与侧栏。

use std::collections::HashMap;

use config_ui_reactor::app::{
    ComponentContext, FocusTarget, MODE_NAME_SUFFIX, Message, NavGroup, PageKind, Shell,
};
use config_ui_reactor::services::i18n;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState, TextareaState};
use gpui_kit::component::searchable_list::SearchableVec;
use gpui_kit::component::select::{SelectEvent, SelectState};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IndexPath, Sizable as _, TITLE_BAR_HEIGHT, TitleBar,
    window_corner_radii,
};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::theme;
use crate::widgets;

gpui_kit::actions!(settings_window, [SaveConfig, UndoConfig, EscapeAction]);

/// 侧栏渲染行：分组标题，或带原始 `nav` 下标的条目（分组归拢后仍保留下标用于选中与 id）。
enum SidebarNavRow {
    Group(NavGroup),
    Entry(usize, config_ui_reactor::app::NavEntry),
}

/// 侧栏固定宽度（DIP）；侧栏始终展开。
const SIDEBAR_WIDTH: f32 = 208.0;
/// 侧栏菜单项行高；重命名输入框复用同一数值，保证编辑态与普通项同高。
const SIDEBAR_NAV_ROW_HEIGHT: f32 = 32.0;

/// 重命名输入框空草稿时的占位文案（页头与侧栏共用同一 `rename` 实体）。
pub(crate) const RENAME_PLACEHOLDER: &str = "请输入";

/// 重命名输入框宽度的测量文案：草稿为空时改测占位文案，
/// 保证占位字完整显示，不被按空草稿算出的最小宽度裁切。
fn rename_width_text(text: &str) -> &str {
    if text.is_empty() {
        RENAME_PLACEHOLDER
    } else {
        text
    }
}

/// 模式重命名输入框宽度：按测量文案实测宽度 + 8px 余量，钳在 `[min_width, max_width]`。
///
/// 页头（20px SEMIBOLD）与侧栏（13px）共用；输入框紧贴固定后缀「 模式」，不留大段空隙。
pub(crate) fn rename_input_width(
    window: &Window,
    text: &str,
    font_size: f32,
    min_width: f32,
    max_width: f32,
) -> f32 {
    let text = rename_width_text(text);
    let runs = [TextRun {
        len: text.len(),
        font: Font {
            weight: FontWeight::SEMIBOLD,
            ..font("MiSans")
        },
        ..Default::default()
    }];
    let measured = window
        .text_system()
        .layout_line(text, px(font_size), &runs, None)
        .width
        .as_f32();
    (measured + 8.0).clamp(min_width, max_width)
}

pub struct SettingsWindow {
    pub shell: Shell,
    pub ui: UiState,
    /// 模式删除确认对话框的交互状态（见 `delete_confirm.rs`）。
    pub mode_delete_ui: crate::delete_confirm::ModeDeleteUi,
    /// 模式重名提示对话框的交互状态（见 `rename_confirm.rs`）。
    pub rename_confirm_ui: crate::rename_confirm::RenameConfirmUi,
    pub focus_handle: FocusHandle,
    last_page: usize,
    _appearance_subscription: Subscription,
}

struct InputField {
    state: Entity<InputState>,
    value: String,
}

struct TextareaField {
    state: Entity<TextareaState>,
    value: String,
}

struct SelectField {
    state: Entity<SelectState<SearchableVec<String>>>,
    labels: Vec<String>,
    messages: Vec<Message>,
    on_none: Option<Message>,
    selected: Option<usize>,
}

#[derive(Default)]
pub struct UiState {
    inputs: HashMap<String, InputField>,
    textareas: HashMap<String, TextareaField>,
    selects: HashMap<String, SelectField>,
    subscriptions: Vec<Subscription>,
    pub pending_focus: Option<String>,
}

impl UiState {
    pub fn input(
        &mut self,
        key: &str,
        value: impl Into<String>,
        placeholder: &str,
        window: &mut Window,
        cx: &mut Context<SettingsWindow>,
        on_change: impl Fn(String) -> Message + 'static,
    ) -> Entity<InputState> {
        self.input_ex(key, value, placeholder, window, cx, on_change, None, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn input_ex(
        &mut self,
        key: &str,
        value: impl Into<String>,
        placeholder: &str,
        window: &mut Window,
        cx: &mut Context<SettingsWindow>,
        on_change: impl Fn(String) -> Message + 'static,
        on_enter: Option<Box<dyn Fn(String) -> Message>>,
        on_blur: Option<Message>,
    ) -> Entity<InputState> {
        let value = value.into();
        if let Some(field) = self.inputs.get_mut(key) {
            if field.value != value {
                field.value = value.clone();
                let state = field.state.clone();
                state.update(cx, |state, cx| {
                    if state.value().as_ref() != value {
                        state.set_value(value.clone(), window, cx);
                    }
                });
            }
            let state = field.state.clone();
            if self.pending_focus.as_deref() == Some(key) {
                self.pending_focus = None;
                state.update(cx, |state, cx| state.focus(window, cx));
            }
            return state;
        }
        let state = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder.to_string())
                .default_value(value.clone())
        });
        let sub = cx.subscribe(
            &state,
            move |this, state, event: &InputEvent, cx| match event {
                InputEvent::Change => {
                    let text = state.read(cx).value().to_string();
                    this.dispatch(on_change(text), cx);
                }
                InputEvent::PressEnter { .. } => {
                    if let Some(on_enter) = &on_enter {
                        let text = state.read(cx).value().to_string();
                        this.dispatch(on_enter(text), cx);
                    }
                }
                InputEvent::Blur => {
                    if let Some(on_blur) = &on_blur {
                        this.dispatch(on_blur.clone(), cx);
                    }
                }
                _ => {}
            },
        );
        self.subscriptions.push(sub);
        if self.pending_focus.as_deref() == Some(key) {
            self.pending_focus = None;
            state.update(cx, |state, cx| state.focus(window, cx));
        }
        self.inputs.insert(
            key.to_string(),
            InputField {
                state: state.clone(),
                value,
            },
        );
        state
    }

    pub fn textarea(
        &mut self,
        key: &str,
        value: impl Into<String>,
        placeholder: &str,
        window: &mut Window,
        cx: &mut Context<SettingsWindow>,
        on_change: impl Fn(String) -> Message + 'static,
    ) -> Entity<TextareaState> {
        let value = value.into();
        if let Some(field) = self.textareas.get_mut(key) {
            if field.value != value {
                field.value = value.clone();
                let state = field.state.clone();
                state.update(cx, |state, cx| {
                    if state.value().as_ref() != value {
                        state.set_value(value.clone(), window, cx);
                    }
                });
            }
            return field.state.clone();
        }
        let state = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(placeholder.to_string())
                .default_value(value.clone())
        });
        let sub = cx.subscribe(&state, move |this, state, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let text = state.read(cx).value().to_string();
                this.dispatch(on_change(text), cx);
            }
        });
        self.subscriptions.push(sub);
        self.textareas.insert(
            key.to_string(),
            TextareaField {
                state: state.clone(),
                value,
            },
        );
        state
    }

    pub fn reset_input(
        &mut self,
        key: &str,
        value: &str,
        window: &mut Window,
        cx: &mut Context<SettingsWindow>,
    ) {
        if let Some(field) = self.inputs.get_mut(key) {
            let state = field.state.clone();
            state.update(cx, |state, cx| {
                if state.value().as_ref() != value {
                    state.set_value(value.to_string(), window, cx);
                }
            });
            if field.value != value {
                field.value = value.to_string();
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn select(
        &mut self,
        key: &str,
        labels: Vec<String>,
        selected: Option<usize>,
        _placeholder: &str,
        messages: Vec<Message>,
        on_none: Option<Message>,
        window: &mut Window,
        cx: &mut Context<SettingsWindow>,
    ) -> Entity<SelectState<SearchableVec<String>>> {
        if let Some(field) = self.selects.get_mut(key) {
            field.messages = messages;
            field.on_none = on_none;
            let labels_changed = field.labels != labels;
            if labels_changed {
                field.labels = labels.clone();
                let state = field.state.clone();
                state.update(cx, |state, cx| {
                    state.set_items(SearchableVec::new(labels.clone()), window, cx);
                });
            }
            if field.selected != selected || labels_changed {
                field.selected = selected;
                let state = field.state.clone();
                state.update(cx, |state, cx| {
                    state.set_selected_index(selected.map(IndexPath::new), window, cx);
                });
            }
            return field.state.clone();
        }
        let state = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(labels.clone()),
                selected.map(IndexPath::new),
                window,
                cx,
            )
        });
        let key_for_lookup = key.to_string();
        let sub = cx.subscribe(
            &state,
            move |this, _state, event: &SelectEvent<SearchableVec<String>>, cx| {
                let SelectEvent::Confirm(value) = event;
                let chosen = this
                    .ui
                    .selects
                    .get(&key_for_lookup)
                    .and_then(|field| match value {
                        Some(value) => {
                            let value_text: &str = value.as_ref();
                            field
                                .labels
                                .iter()
                                .position(|label| label == value_text)
                                .and_then(|ix| field.messages.get(ix).cloned())
                        }
                        None => field.on_none.clone(),
                    });
                if let Some(message) = chosen {
                    this.dispatch(message, cx);
                }
            },
        );
        self.subscriptions.push(sub);
        self.selects.insert(
            key.to_string(),
            SelectField {
                state: state.clone(),
                labels,
                messages,
                on_none,
                selected,
            },
        );
        state
    }
}

impl SettingsWindow {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let shell = Shell::new_controller();
        let ctx = ComponentContext::<Shell>::new();
        shell.start_backend(&ctx);
        let weak = cx.entity().downgrade();
        let appearance_subscription = window.observe_window_appearance(move |_, cx| {
            let _ = weak.update(cx, |_, cx| cx.notify());
        });
        let this = Self {
            shell,
            ui: UiState::default(),
            mode_delete_ui: crate::delete_confirm::ModeDeleteUi::default(),
            rename_confirm_ui: crate::rename_confirm::RenameConfirmUi::default(),
            focus_handle: cx.focus_handle(),
            last_page: 0,
            _appearance_subscription: appearance_subscription,
        };
        this.spawn_tasks(ctx.take_tasks(), cx);
        window.set_window_title("KeyFlux Settings");
        this
    }

    fn spawn_tasks(
        &self,
        tasks: Vec<Box<dyn FnOnce() -> Message + Send + 'static>>,
        cx: &mut Context<Self>,
    ) {
        for task in tasks {
            cx.spawn(async move |this, cx| {
                let message = cx.background_spawn(async move { task() }).await;
                let _ = this.update(cx, |view, cx| view.dispatch(message, cx));
            })
            .detach();
        }
    }

    pub fn dispatch(&mut self, message: Message, cx: &mut Context<Self>) {
        let ctx = ComponentContext::<Shell>::new();
        self.shell.apply(message, &ctx);
        let tasks = ctx.take_tasks();
        if let Some(target) = self.shell.take_focus_request() {
            self.ui.pending_focus = Some(match target {
                FocusTarget::Rename => "rename".to_string(),
                FocusTarget::ExtsAdd => format!(
                    "sa.exts.add.{}",
                    self.shell.exts_adding.unwrap_or(usize::MAX)
                ),
            });
        }
        self.last_page = self.shell.page_index;
        self.spawn_tasks(tasks, cx);
        cx.notify();
    }

    /// 模式重命名输入框：页头与侧栏共用同一个 `rename` 实体（文本/光标天然同步）。
    ///
    /// `on_enter` 提交前缀草稿；失焦走 `RenameBlur`（重名弹窗打开导致的失焦由 reactor 忽略）。
    pub(crate) fn rename_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let value = self.shell.rename_text.clone();
        self.ui.input_ex(
            "rename",
            value,
            RENAME_PLACEHOLDER,
            window,
            cx,
            Message::RenameText,
            Some(Box::new(|text: String| {
                Message::RenameSubmit(text.trim_end_matches(['\r', '\n']).to_string())
            })),
            Some(Message::RenameBlur),
        )
    }

    fn on_save(&mut self, _: &SaveConfig, _: &mut Window, cx: &mut Context<Self>) {
        self.dispatch(Message::Save, cx);
    }

    fn on_undo(&mut self, _: &UndoConfig, _: &mut Window, cx: &mut Context<Self>) {
        self.dispatch(Message::Undo, cx);
    }

    fn on_escape(&mut self, _: &EscapeAction, _: &mut Window, cx: &mut Context<Self>) {
        // 模式删除确认框：Esc 取消（由对话框 UI 负责派发 Cancelled）。
        if self.shell.mode_delete.is_some() {
            self.request_mode_delete_cancel(cx);
            return;
        }
        // 重名提示弹窗：Esc 只关弹窗并回焦输入框，不取消编辑（草稿保留）。
        if self.shell.rename_conflict.is_some() {
            self.request_rename_duplicate_dismiss(cx);
            return;
        }
        let message = if self.shell.sa_delete_confirm {
            Some(Message::SaDeleteCancelled)
        } else if self.shell.sa_group_delete.is_some() {
            Some(Message::SaGroupDeleteCancelled)
        } else if self.shell.sa_add.is_some() {
            Some(Message::SaAddCancel)
        } else if self.shell.mt_dialog {
            Some(Message::MatchTypesClose)
        } else if self.shell.bh_dialog {
            Some(Message::BehaviorsClose)
        } else if self.shell.guide_edit_open {
            Some(Message::GuideEditClose)
        } else if self.shell.hotkey_editor_row.is_some() {
            Some(Message::CustomHotkeyEditClose)
        } else if self.shell.market_open {
            Some(Message::MarketClosed)
        } else if self.shell.renaming.is_some() {
            Some(Message::RenameCancel)
        } else {
            None
        };
        if let Some(message) = message {
            self.dispatch(message, cx);
        }
    }

    fn sidebar_icon(&self, entry: &config_ui_reactor::app::NavEntry) -> IconName {
        match entry.kind {
            PageKind::Guide => IconName::BookOpen,
            PageKind::SelectedAction => IconName::MousePointer2,
            PageKind::Plugins => IconName::Puzzle,
            PageKind::Settings => IconName::Settings,
            PageKind::Abbr(_) => IconName::Link,
            PageKind::Keymap(_) => match entry.group {
                Some(NavGroup::MouseModes) => IconName::Mouse,
                _ => IconName::Keyboard,
            },
        }
    }

    #[allow(clippy::too_many_lines)]
    fn render_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let mut sidebar = div()
            .id("sidebar")
            .w(px(SIDEBAR_WIDTH))
            .h_full()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .bg(theme::sidebar_bg())
            .border_r_1()
            .border_color(theme::line_soft());

        let brand = div()
            .h(px(48.0))
            .px(px(14.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                gpui_kit::component::Icon::new(IconName::Settings)
                    .small()
                    .text_color(theme::accent()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::ink())
                            .child("KeyFlux"),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme::muted())
                            .child("Settings"),
                    ),
            );
        sidebar = sidebar.child(brand);

        let mut nav_list = div()
            .id("nav-list")
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .py(px(10.0))
            .px(px(8.0))
            .flex()
            .flex_col()
            .gap(px(4.0));

        // 渲染层分组归拢：顶层项按原顺序输出；组首次出现时输出标题并紧接着输出该组全部成员，
        // 成员按 nav 原顺序并保留各自原下标（选中判定与 id 仍用原始 index）。
        let mut rows: Vec<SidebarNavRow> = Vec::with_capacity(self.shell.nav.len() + 2);
        let mut emitted_groups: Vec<NavGroup> = Vec::new();
        for (index, entry) in self.shell.nav.iter().enumerate() {
            let Some(group) = entry.group else {
                rows.push(SidebarNavRow::Entry(index, entry.clone()));
                continue;
            };
            if emitted_groups.contains(&group) {
                continue;
            }
            emitted_groups.push(group);
            rows.push(SidebarNavRow::Group(group));
            for (member_index, member) in self.shell.nav.iter().enumerate() {
                if member.group == Some(group) {
                    rows.push(SidebarNavRow::Entry(member_index, member.clone()));
                }
            }
        }

        for row in rows {
            match row {
                SidebarNavRow::Group(group) => {
                    let label = i18n::t(group.label_key());
                    let collapsed = self.shell.nav_group_collapsed[group.index()];
                    let mut group_row = div()
                        .id(("nav-group", group.index()))
                        .h(px(28.0))
                        .flex_shrink_0()
                        .px(px(8.0))
                        .mt(px(6.0))
                        .mb(px(0.0))
                        .flex()
                        .items_center()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::muted())
                        .child(
                            div()
                                .id(("nav-group-toggle", group.index()))
                                .flex()
                                .flex_1()
                                .min_w(px(0.0))
                                .h(px(24.0))
                                // 左内边距 2 + 组行 8 = 10，与普通菜单项图标（行 px 10）同列。
                                .pl(px(2.0))
                                .pr(px(4.0))
                                .items_center()
                                // gap 9 与普通菜单项行一致（图标 14 后接文字），标题文字同列。
                                .gap(px(9.0))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.dispatch(Message::NavGroupToggle(group), cx);
                                }))
                                .child(
                                    Icon::new(if collapsed {
                                        IconName::ChevronRight
                                    } else {
                                        IconName::ChevronDown
                                    })
                                    .small()
                                    .text_color(theme::muted()),
                                )
                                .child(div().flex_1().min_w(px(0.0)).truncate().child(label)),
                        );
                    if matches!(group, NavGroup::KeyboardModes) {
                        group_row = group_row.child(
                            widgets::icon_button(
                                ("add-mode", group.index()),
                                IconName::Plus,
                                "新增模式",
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dispatch(Message::AddMode, cx);
                            })),
                        );
                    }
                    nav_list = nav_list.child(group_row);
                }
                SidebarNavRow::Entry(index, entry) => {
                    // 重命名中的条目即使所在组折叠也要渲染输入框，避免延迟聚焦指向不存在的元素。
                    let renaming = matches!(entry.kind, PageKind::Keymap(id) if Some(id) == self.shell.renaming);
                    if !renaming
                        && entry
                            .group
                            .is_some_and(|g| self.shell.nav_group_collapsed[g.index()])
                    {
                        continue;
                    }

                    let selected = index == self.shell.page_index;
                    let label = entry.label.clone();
                    let tag = entry.tag.clone();
                    let icon = self.sidebar_icon(&entry);
                    let enabled = entry.enabled;
                    let is_group_child = entry.group.is_some();
                    let text_color = if !enabled {
                        theme::faint()
                    } else if selected {
                        theme::ink()
                    } else {
                        theme::ink_soft()
                    };
                    // 重命名输入框共用同一套行外壳（行高 / 缩进 / 圆角 / 图标 / 文字起点），
                    // 只把标签区换成无自身边框的 Input，编辑态与普通菜单项同高同形。
                    // 输入实体与页头共用同一个 `rename` 实体 ⇒ 两边文本/光标实时同步。
                    let rename_input = if renaming {
                        Some(self.rename_input(window, cx))
                    } else {
                        None
                    };
                    let mut row = div()
                        .id(("nav-item", index))
                        .w_full()
                        .h(px(SIDEBAR_NAV_ROW_HEIGHT))
                        .flex_shrink_0()
                        .px(px(10.0))
                        .flex()
                        .items_center()
                        .gap(px(9.0))
                        .rounded(px(8.0))
                        .text_size(px(13.0))
                        .text_color(text_color)
                        .when(selected, |this| {
                            this.bg(theme::nav_active_bg())
                                .font_weight(FontWeight::MEDIUM)
                        })
                        .when(!selected, |this| {
                            this.hover(|style| style.bg(theme::palette().nav_hover))
                        });
                    // 点击整行（含重命名中的输入框）都走同一条选中路径：Input 只在
                    // mouse_down 聚焦并 prevent_default，不阻止父级 click 事件冒泡。
                    row = row
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.dispatch(Message::Nav(Some(tag.clone())), cx);
                        }));
                    // 重命名输入框也属于模式行：右键统一走模式删除确认，
                    // 不能让输入框弹出系统文本菜单。
                    if is_group_child && matches!(entry.kind, PageKind::Keymap(_)) {
                        let label_for_delete = label.clone();
                        row = row.on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, _, _, cx| {
                                this.dispatch(
                                    Message::NavMenu(format!(
                                        "{}「{}」",
                                        i18n::t("2633"),
                                        label_for_delete
                                    )),
                                    cx,
                                );
                            }),
                        );
                    }
                    let icon_color = if !enabled {
                        theme::faint()
                    } else if selected {
                        theme::ink()
                    } else {
                        theme::muted()
                    };
                    row = row.child(Icon::new(icon).small().text_color(icon_color));
                    if let Some(input) = rename_input {
                        // Input 的 inherent `h()` 只作用于多行模式；这里用 Styled 的高度
                        // 覆盖，padding 清零让文字起点与普通项的标签同列。
                        // context_menu 返回空菜单，禁用输入框自带的剪切/复制/粘贴菜单。
                        // 宽度随草稿实测自适应（同页头），固定后缀紧贴在输入框右侧。
                        let width =
                            rename_input_width(window, &self.shell.rename_text, 13.0, 20.0, 100.0);
                        let editor = Styled::h(
                            Input::new(&input).context_menu(|menu, _window, _cx| menu),
                            px(SIDEBAR_NAV_ROW_HEIGHT),
                        )
                        .appearance(false)
                        .bordered(false)
                        .focus_bordered(false)
                        .w(px(width))
                        .min_w(px(0.0))
                        .px(px(0.0))
                        .py(px(0.0))
                        .text_size(px(13.0))
                        .text_color(text_color);
                        row = row.child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .h_full()
                                .flex()
                                .items_center()
                                .child(editor)
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(px(13.0))
                                        .text_color(text_color)
                                        .child(MODE_NAME_SUFFIX),
                                ),
                        );
                    } else {
                        row = row.child(div().flex_1().min_w(px(0.0)).truncate().child(label));
                    }
                    if is_group_child {
                        // 用 wrapper 的 padding 做缩进；直接给 w_full 行加 ml 会额外占宽，导致右侧贴边/被裁。
                        nav_list = nav_list.child(
                            div()
                                .w_full()
                                .min_w(px(0.0))
                                .flex_shrink_0()
                                .pl(px(10.0))
                                .child(row),
                        );
                    } else {
                        nav_list = nav_list.child(row);
                    }
                }
            }
        }
        sidebar = sidebar.child(nav_list);

        let mut footer = div().flex().flex_col().gap(px(8.0)).p(px(12.0));
        if let Some(notice) = self.shell.notice.clone() {
            let color = if self.shell.notice_error {
                theme::danger()
            } else {
                theme::success()
            };
            footer = footer.child(div().text_size(px(11.5)).text_color(color).child(notice));
        }
        if self.shell.has_unsaved_mode_changes() {
            footer = footer.child(
                div()
                    .text_size(px(11.0))
                    .text_color(theme::accent_text())
                    .child(i18n::t("2632")),
            );
        }
        let save_label = i18n::t("507");
        let dirty = self.shell.has_unsaved_mode_changes();
        let save = if dirty {
            widgets::primary_button(cx, ("save", 0usize), save_label.clone()).icon(IconName::Save)
        } else {
            widgets::secondary_button(("save", 0usize), save_label.clone()).icon(IconName::Save)
        }
        .tooltip(format!("{save_label} (Ctrl+S)"))
        .w_full()
        .on_click(cx.listener(|this, _, _, cx| this.dispatch(Message::Save, cx)));
        footer = footer.child(
            div()
                .flex()
                .flex_row()
                .gap(px(6.0))
                .w_full()
                .items_center()
                .child(
                    widgets::icon_button(("undo", 0usize), IconName::Undo2, "撤销 (Ctrl+Z)")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dispatch(Message::Undo, cx);
                        })),
                )
                .child(div().flex_1().child(save)),
        );
        sidebar = sidebar.child(footer);
        sidebar.into_any_element()
    }

    fn render_content(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let mut root = div()
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .flex()
            .flex_col()
            .bg(theme::palette().window.opacity(0.0));
        if self.shell.loading {
            root = root.child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(px(15.0))
                            .text_color(theme::ink())
                            .child(i18n::t("917")),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme::muted())
                            .child("正在连接设置后端…"),
                    ),
            );
            return root.into_any_element();
        }
        if let Some(error) = self.shell.error.clone() {
            root = root.child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(12.0))
                    .p(px(24.0))
                    .child(
                        div()
                            .text_size(px(18.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::ink())
                            .child(i18n::t("919")),
                    )
                    .child(
                        div()
                            .max_w(px(520.0))
                            .text_size(px(12.5))
                            .text_color(theme::muted())
                            .child(error),
                    )
                    .child(
                        widgets::primary_button(cx, ("retry", 0usize), i18n::t("920")).on_click(
                            cx.listener(|this, _, _, cx| this.dispatch(Message::Retry, cx)),
                        ),
                    ),
            );
            return root.into_any_element();
        }
        root = root.child(self.render_page(window, cx));
        root.into_any_element()
    }
}

impl Focusable for SettingsWindow {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        theme::sync(window, cx, self.shell.theme_preference);

        // 标题栏保留拖拽区，系统控制只绘制最小化与关闭；最大化按钮不再提供。
        let corner_radius = window_corner_radii(window, cx).top_right;
        // 预留右侧两个 34px 按钮的宽度，避免拖拽区命中框盖住窗口控制按钮。
        let title_bar = TitleBar::new()
            .window_controls(false)
            .pr(TITLE_BAR_HEIGHT * 2.0);
        let window_controls = div()
            .absolute()
            .top_0()
            .right_0()
            .flex()
            .flex_row()
            .items_center()
            .h(TITLE_BAR_HEIGHT)
            .child(title_bar_button(
                "settings-minimize",
                IconName::WindowMinimize,
                i18n::t("10"),
                WindowControlArea::Min,
                false,
                corner_radius,
                cx,
            ))
            .child(title_bar_button(
                "settings-close",
                IconName::WindowClose,
                i18n::t("1"),
                WindowControlArea::Close,
                true,
                corner_radius,
                cx,
            ));

        let content = div()
            .flex()
            .flex_row()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .child(self.render_sidebar(window, cx))
            .child(self.render_content(window, cx));

        let mut root = div()
            .id("settings-root")
            .key_context("SettingsWindow")
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::veil())
            .text_color(theme::ink())
            .text_size(px(13.0))
            .on_action(cx.listener(Self::on_save))
            .on_action(cx.listener(Self::on_undo))
            .on_action(cx.listener(Self::on_escape))
            .child(title_bar)
            .child(window_controls)
            .child(content);

        if let Some(dialog) = self.render_dialogs(window, cx) {
            root = root.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .occlude()
                    .child(dialog),
            );
        }
        root
    }
}

#[allow(clippy::too_many_arguments)]
fn title_bar_button(
    id: &'static str,
    icon: IconName,
    label: String,
    area: WindowControlArea,
    is_close: bool,
    corner_radius: Pixels,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let hover_fg = if is_close {
        theme.danger_foreground
    } else {
        theme.secondary_foreground
    };
    let hover_bg = if is_close {
        theme.danger
    } else {
        theme.secondary_hover
    };
    let active_bg = if is_close {
        theme.danger_active
    } else {
        theme.secondary_active
    };
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .flex()
        .w(TITLE_BAR_HEIGHT)
        .h_full()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded_tr(if is_close { corner_radius } else { px(0.0) })
        .hover(move |style| style.bg(hover_bg).text_color(hover_fg))
        .active(move |style| style.bg(active_bg).text_color(hover_fg))
        .window_control_area(area)
        .child(Icon::new(icon).small())
}

#[cfg(test)]
mod tests {
    use super::{RENAME_PLACEHOLDER, rename_width_text};

    #[test]
    fn rename_width_measures_placeholder_when_draft_is_empty() {
        assert_eq!(rename_width_text(""), RENAME_PLACEHOLDER);
        assert_eq!(rename_width_text("分号"), "分号");
    }
}
