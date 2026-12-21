//! 模式删除确认对话框（参考 Lucian UX/UI Prompt #436 · MIT License (c) 2026 Seokwoooo）。
//!
//! 侧栏「键盘模式」「鼠标模式」分组内模式的右键删除不再立即生效，先弹此确认框；
//! 确认后由 reactor 走现有 `delete_mode`（只改内存，点「保存」才落盘，可 Ctrl+Z 撤销）。
//!
//! 与参考组件的差异：GPUI Style 无 `scale`/`transform`，卡片入场/退场用 opacity +
//! 垂直偏移近似；图标垃圾桶用 canvas + PathBuilder 手绘，按 1.25s 关键帧分段插值。

use std::time::{Duration, Instant};

use config_ui_reactor::app::Message;
use config_ui_reactor::services::{i18n, keymap};
use gpui_kit::base::Button as BaseButton;
use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::base::animation::cubic_bezier;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::SettingsWindow;
use crate::theme;

/// 对话框动画/交互状态（由 `dialog_mode_delete` 与按钮回调维护）。
#[derive(Default)]
pub struct ModeDeleteUi {
    /// 当前对话框对应的 keymap id；变化时重置动画。
    pub id: Option<i32>,
    /// 入场动画起点。
    pub entered_at: Option<Instant>,
    /// 取消退场动画起点。
    pub closing_at: Option<Instant>,
    /// 删除图标动画起点（1.25s 后派发确认）。
    pub deleting_at: Option<Instant>,
    /// 是否已把焦点移入对话框。
    pub focused: bool,
}

impl SettingsWindow {
    /// 渲染模式删除确认框（由 `render_dialogs` 在 `shell.mode_delete` 为 `Some` 时调用）。
    #[allow(clippy::too_many_lines)]
    pub fn dialog_mode_delete(
        &mut self,
        id: i32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.mode_delete_ui.id != Some(id) {
            self.mode_delete_ui = ModeDeleteUi {
                id: Some(id),
                entered_at: Some(Instant::now()),
                ..Default::default()
            };
        }
        let reduced = motion_reduced(cx);
        let now = Instant::now();
        let deleting = self.mode_delete_ui.deleting_at.is_some();
        let closing = self.mode_delete_ui.closing_at.is_some();
        let busy = deleting || closing;

        let (offset, opacity, icon_progress) =
            mode_delete_motion(&self.mode_delete_ui, now, reduced, window);

        let name = self
            .shell
            .config
            .as_ref()
            .and_then(|config| config.keymaps.iter().find(|km| km.id == id))
            .map(keymap::display_name)
            .unwrap_or_default();

        // 焦点句柄：取消按钮用于打开时自动聚焦；容器句柄用于 Tab 陷阱。
        let cancel_focus = window
            .use_keyed_state(("mode-delete-cancel-focus", id as usize), cx, |_, cx| {
                cx.focus_handle()
            })
            .read(cx)
            .clone();
        let trap_focus = window
            .use_keyed_state(("mode-delete-trap-focus", id as usize), cx, |_, cx| {
                cx.focus_handle()
            })
            .read(cx)
            .clone();
        if !self.mode_delete_ui.focused {
            self.mode_delete_ui.focused = true;
            let handle = cancel_focus.clone();
            cx.on_next_frame(window, move |_, window, cx| handle.focus(window, cx));
        }

        let title = i18n::t("2641");
        let body = i18n::t_fmt("2642", &[&name]);
        let buttons = self.mode_delete_buttons(id, busy, &cancel_focus, cx);

        // 状态文本（对应参考组件的 role=status live 区）：删除动画进行时向读屏宣告。
        let live_text = if deleting {
            i18n::t_fmt("967", &[&name])
        } else {
            String::new()
        };
        let live = div()
            .id("mode-delete-live")
            .absolute()
            .top_0()
            .left_0()
            .size(px(1.0))
            .overflow_hidden()
            .role(Role::Status)
            .aria_label(live_text);

        let card = div()
            .id("mode-delete-card")
            .occlude()
            .relative()
            .top(px(offset))
            .opacity(opacity)
            .w(px(296.0))
            .px(px(22.0))
            .pt(px(22.0))
            .pb(px(20.0))
            .rounded(px(20.0))
            .bg(theme::palette().menu)
            .border_1()
            .border_color(theme::line())
            .shadow(theme::dialog_shadow())
            .flex()
            .flex_col()
            .role(Role::AlertDialog)
            .aria_label(title.clone())
            .focus_trap(("mode-delete-trap", id as usize), &trap_focus)
            .child(mode_delete_icon(icon_progress))
            .child(
                div()
                    .text_size(px(17.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme::ink())
                    .child(title),
            )
            .child(
                div()
                    .mt(px(6.0))
                    .mb(px(20.0))
                    .text_size(px(13.0))
                    .line_height(relative(1.55))
                    .text_color(theme::ink_soft())
                    .child(body),
            )
            .child(buttons)
            .child(live);

        div()
            .size_full()
            .bg(theme::scrim())
            .flex()
            .items_center()
            .justify_center()
            .p(px(28.0))
            .child(card)
            .into_any_element()
    }

    fn mode_delete_buttons(
        &self,
        id: i32,
        busy: bool,
        cancel_focus: &FocusHandle,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cancel = BaseButton::new(("mode-delete-cancel", id as usize))
            .flex_1()
            .h(px(42.0))
            .rounded(px(12.0))
            .border_1()
            .border_color(theme::line_strong())
            .text_size(px(14.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme::ink())
            .hover(|style| style.bg(theme::ink().opacity(0.06)))
            .disabled(busy)
            .track_focus(cancel_focus)
            .accessibility_label(i18n::t("611"))
            .child(i18n::t("611"))
            .on_click(cx.listener(|this, _, _, cx| this.request_mode_delete_cancel(cx)));

        let confirm = BaseButton::new(("mode-delete-confirm", id as usize))
            .flex_1()
            .h(px(42.0))
            .rounded(px(12.0))
            .bg(theme::danger())
            .text_size(px(14.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme::palette().on_danger)
            .hover(|style| style.bg(theme::danger_hover_bg()))
            .disabled(busy)
            .accessibility_label(i18n::t("967"))
            .child(i18n::t("967"))
            .on_click(cx.listener(|this, _, _, cx| this.start_mode_delete_confirm(cx)));

        div().flex().gap(px(8.0)).child(cancel).child(confirm)
    }

    /// 取消（按钮 / Esc）：先播退场动画，再派发 `ModeDeleteCancelled`。
    pub fn request_mode_delete_cancel(&mut self, cx: &mut Context<Self>) {
        if self.mode_delete_ui.closing_at.is_some() || self.mode_delete_ui.deleting_at.is_some() {
            return;
        }
        self.mode_delete_ui.closing_at = Some(Instant::now());
        cx.notify();
        let delay = if motion_reduced(cx) { 300 } else { 900 };
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay))
                .await;
            let _ = this.update(cx, |view, cx| view.finish_mode_delete_cancel(cx));
        })
        .detach();
    }

    /// 确认删除：先播 1.25s 图标动画，再派发 `ModeDeleteConfirmed`。
    pub fn start_mode_delete_confirm(&mut self, cx: &mut Context<Self>) {
        if self.mode_delete_ui.closing_at.is_some() || self.mode_delete_ui.deleting_at.is_some() {
            return;
        }
        self.mode_delete_ui.deleting_at = Some(Instant::now());
        cx.notify();
        let delay = if motion_reduced(cx) { 200 } else { 1350 };
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay))
                .await;
            let _ = this.update(cx, |view, cx| view.finish_mode_delete_confirm(cx));
        })
        .detach();
    }

    fn finish_mode_delete_cancel(&mut self, cx: &mut Context<Self>) {
        self.mode_delete_ui = ModeDeleteUi::default();
        self.dispatch(Message::ModeDeleteCancelled, cx);
    }

    fn finish_mode_delete_confirm(&mut self, cx: &mut Context<Self>) {
        self.mode_delete_ui = ModeDeleteUi::default();
        self.dispatch(Message::ModeDeleteConfirmed, cx);
    }
}

/// 是否应跳过装饰性动画。
///
/// GPUI 的 `App::reduce_motion()` 在 Windows 后端未接入系统设置，恒为 `false`；
/// 这里同时读取系统的「在 Windows 中显示动画」开关（`SPI_GETCLIENTAREAANIMATION`），
/// 让关闭动画的用户也能得到静态终态。
fn motion_reduced(cx: &impl std::ops::Deref<Target = App>) -> bool {
    cx.reduce_motion() || !kf_win::api::client_area_animations_enabled()
}

/// 卡片/图标动画进度 → (垂直偏移, 不透明度, 图标删除进度 0..1)。
fn mode_delete_motion(
    ui: &ModeDeleteUi,
    now: Instant,
    reduced: bool,
    window: &mut Window,
) -> (f32, f32, f32) {
    let deleting = ui.deleting_at.is_some();
    if reduced {
        let (offset, opacity) = if ui.closing_at.is_some() {
            (10.0, 0.0)
        } else {
            (0.0, 1.0)
        };
        return (offset, opacity, if deleting { 1.0 } else { 0.0 });
    }
    let enter_move = cubic_bezier(0.3, 1.45, 0.5, 1.0);
    let fade = cubic_bezier(0.2, 0.8, 0.2, 1.0);
    let exit_move = cubic_bezier(0.5, 0.0, 0.75, 0.0);
    if let Some(start) = ui.closing_at {
        let elapsed = now.saturating_duration_since(start).as_secs_f32();
        let t_move = (elapsed / 0.32).min(1.0);
        let t_fade = (elapsed / 0.26).min(1.0);
        if t_move < 1.0 || t_fade < 1.0 {
            window.request_animation_frame();
        }
        return (10.0 * exit_move(t_move), 1.0 - fade(t_fade), 0.0);
    }
    let elapsed = ui
        .entered_at
        .map(|s| now.saturating_duration_since(s).as_secs_f32())
        .unwrap_or(1.0);
    let t_move = (elapsed / 0.55).min(1.0);
    let t_fade = (elapsed / 0.30).min(1.0);
    if t_move < 1.0 || t_fade < 1.0 {
        window.request_animation_frame();
    }
    let icon = ui
        .deleting_at
        .map(|s| (now.saturating_duration_since(s).as_secs_f32() / 1.25).min(1.0))
        .unwrap_or(0.0);
    if deleting && icon < 1.0 {
        window.request_animation_frame();
    }
    (14.0 * (1.0 - enter_move(t_move)), fade(t_fade), icon)
}

/// 60×60 危险色图标块 + 38×38 垃圾桶（canvas 手绘）。
fn mode_delete_icon(progress: f32) -> impl IntoElement {
    div()
        .size(px(60.0))
        .mb(px(16.0))
        .rounded(px(18.0))
        .bg(theme::danger().opacity(0.12))
        .flex()
        .items_center()
        .justify_center()
        .child(
            canvas(
                |_bounds, _window, _cx| {},
                move |bounds, _state, window, _cx| {
                    paint_trash_icon(bounds, progress, window);
                },
            )
            .w(px(38.0))
            .h(px(38.0)),
        )
}

// ── 图标绘制（32×32 viewBox 映射到 38×38 canvas） ───────────────────────────

fn stroke_builder(scale: f32) -> PathBuilder {
    PathBuilder::stroke(px(1.9 * scale)).with_style(PathStyle::Stroke(StrokeOptions {
        line_width: 1.9 * scale,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        miter_limit: 4.0,
    }))
}

fn paint_trash_icon(bounds: Bounds<Pixels>, progress: f32, window: &mut Window) {
    let scale = bounds.size.width.as_f32() / 32.0;
    let ox = bounds.origin.x.as_f32();
    let oy = bounds.origin.y.as_f32();
    let danger = theme::danger();
    let tile_dy = tile_offset(progress);

    // doc：先从盖子后层掉落（裁剪到图标框，避免越界）。
    let (doc_alpha, doc_y, doc_rot) = doc_state(progress);
    if doc_alpha > 0.0 {
        let rot = rot_translate(
            ox,
            oy,
            scale,
            16.5,
            4.0,
            doc_rot.to_radians(),
            0.0,
            doc_y + tile_dy,
        );
        // 参考组件用 clipPath 把 doc 裁到桶口上方（y < 10.5/32），让纸片落入桶内后消失。
        let clip_h = bounds.size.height.as_f32() * (10.5 / 32.0);
        let mask = ContentMask {
            bounds: Bounds::new(bounds.origin, size(bounds.size.width, px(clip_h))),
        };
        window.with_content_mask(Some(mask), |window| {
            let mut fill = PathBuilder::fill();
            doc_path(&mut fill);
            fill.transform(rot);
            if let Ok(path) = fill.build() {
                window.paint_path(path, theme::palette().menu);
            }
            let mut stroke = stroke_builder(scale);
            doc_path(&mut stroke);
            stroke.transform(rot);
            if let Ok(path) = stroke.build() {
                window.paint_path(path, danger.opacity(doc_alpha));
            }
        });
    }

    // lid：围绕 (6, 9.5) 旋转。
    let lid = rot_translate(
        ox,
        oy,
        scale,
        6.0,
        9.5,
        lid_angle(progress).to_radians(),
        0.0,
        tile_dy,
    );
    let mut pb = stroke_builder(scale);
    lid_path(&mut pb);
    pb.transform(lid);
    if let Ok(path) = pb.build() {
        window.paint_path(path, danger);
    }

    // bd：围绕 (16, 27) 挤压。
    let (sx, sy) = bd_scale(progress);
    let bd = scale_translate(ox, oy, scale, 16.0, 27.0, sx, sy, tile_dy);
    let mut pb = stroke_builder(scale);
    bd_path(&mut pb);
    pb.transform(bd);
    if let Ok(path) = pb.build() {
        window.paint_path(path, danger);
    }
}

fn doc_path(pb: &mut PathBuilder) {
    pb.move_to(point(px(12.5), px(-1.5)));
    pb.line_to(point(px(17.5), px(-1.5)));
    pb.line_to(point(px(20.5), px(1.5)));
    pb.line_to(point(px(20.5), px(9.5)));
    pb.line_to(point(px(12.5), px(9.5)));
    pb.close();
    pb.move_to(point(px(14.5), px(3.5)));
    pb.line_to(point(px(18.0), px(3.5)));
    pb.move_to(point(px(14.5), px(6.0)));
    pb.line_to(point(px(18.0), px(6.0)));
}

fn lid_path(pb: &mut PathBuilder) {
    pb.move_to(point(px(5.5), px(9.5)));
    pb.line_to(point(px(26.5), px(9.5)));
    pb.move_to(point(px(12.5), px(9.0)));
    pb.line_to(point(px(12.5), px(7.0)));
    pb.arc_to(
        point(px(1.5), px(1.5)),
        px(0.0),
        false,
        true,
        point(px(14.0), px(5.5)),
    );
    pb.line_to(point(px(18.0), px(5.5)));
    pb.arc_to(
        point(px(1.5), px(1.5)),
        px(0.0),
        false,
        true,
        point(px(19.5), px(7.0)),
    );
    pb.line_to(point(px(19.5), px(9.0)));
}

fn bd_path(pb: &mut PathBuilder) {
    pb.move_to(point(px(8.0), px(10.5)));
    pb.line_to(point(px(9.3), px(25.1)));
    pb.arc_to(
        point(px(2.4), px(2.4)),
        px(0.0),
        false,
        false,
        point(px(11.7), px(27.3)),
    );
    pb.line_to(point(px(20.3), px(27.3)));
    pb.arc_to(
        point(px(2.4), px(2.4)),
        px(0.0),
        false,
        false,
        point(px(22.7), px(25.1)),
    );
    pb.line_to(point(px(24.0), px(10.5)));
    pb.move_to(point(px(13.5), px(15.0)));
    pb.line_to(point(px(13.5), px(22.5)));
    pb.move_to(point(px(18.5), px(15.0)));
    pb.line_to(point(px(18.5), px(22.5)));
}

/// 绕 (cx, cy) 旋转 `angle` 弧度后，再按 `scale` 缩放并平移到窗口坐标；`dy` 为 32 坐标系的竖直位移。
#[allow(clippy::too_many_arguments)]
fn rot_translate(
    ox: f32,
    oy: f32,
    scale: f32,
    cx: f32,
    cy: f32,
    angle: f32,
    dx: f32,
    dy: f32,
) -> Transform {
    let (s, c) = angle.sin_cos();
    Transform::new(
        scale * c,
        scale * s,
        -scale * s,
        scale * c,
        ox + scale * (cx - c * cx + s * cy) + dx * scale,
        oy + scale * (cy - s * cx - c * cy) + dy * scale,
    )
}

/// 绕 (cx, cy) 非等比缩放 (sx, sy)，再按 `scale` 缩放并平移到窗口坐标；`dy` 为 32 坐标系位移。
#[allow(clippy::too_many_arguments)]
fn scale_translate(
    ox: f32,
    oy: f32,
    scale: f32,
    cx: f32,
    cy: f32,
    sx: f32,
    sy: f32,
    dy: f32,
) -> Transform {
    Transform::new(
        scale * sx,
        0.0,
        0.0,
        scale * sy,
        ox + scale * (cx - sx * cx),
        oy + scale * (cy - sy * cy + dy),
    )
}

// ── 关键帧分段（对应参考 CSS keyframes u436-lid / u436-doc / u436-bd / u436-tile） ──

fn seg(p: f32, a: f32, b: f32) -> f32 {
    if b <= a {
        return if p >= b { 1.0 } else { 0.0 };
    }
    ((p - a) / (b - a)).clamp(0.0, 1.0)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn lid_angle(p: f32) -> f32 {
    // 0% 0 → 22% -38（ease-out）→ 58% 保持 → 74% 7 → 86% 回正 → 100% 0
    if p < 0.22 {
        let t = seg(p, 0.0, 0.22);
        -38.0 * (1.0 - (1.0 - t).powi(3))
    } else if p < 0.58 {
        -38.0
    } else if p < 0.74 {
        lerp(-38.0, 7.0, seg(p, 0.58, 0.74))
    } else if p < 0.86 {
        lerp(7.0, 0.0, seg(p, 0.74, 0.86))
    } else {
        0.0
    }
}

/// (不透明度, translateY, rotate 度)
fn doc_state(p: f32) -> (f32, f32, f32) {
    if p < 0.14 {
        (0.0, -14.0, -8.0)
    } else if p < 0.26 {
        let t = seg(p, 0.14, 0.26);
        (t, lerp(-14.0, -12.0, t), lerp(-8.0, -4.0, t))
    } else if p < 0.52 {
        let t = seg(p, 0.26, 0.52);
        (1.0, lerp(-12.0, 9.0, t), lerp(-4.0, 0.0, t))
    } else if p < 0.60 {
        let t = seg(p, 0.52, 0.60);
        (1.0, lerp(9.0, 14.0, t), 0.0)
    } else {
        (1.0, 14.0, 0.0)
    }
}

fn bd_scale(p: f32) -> (f32, f32) {
    if p < 0.72 {
        (1.0, 1.0)
    } else if p < 0.80 {
        let t = seg(p, 0.72, 0.80);
        (lerp(1.0, 1.07, t), lerp(1.0, 0.90, t))
    } else if p < 0.90 {
        let t = seg(p, 0.80, 0.90);
        (lerp(1.07, 0.97, t), lerp(0.90, 1.04, t))
    } else {
        let t = seg(p, 0.90, 1.0);
        (lerp(0.97, 1.0, t), lerp(1.04, 1.0, t))
    }
}

fn tile_offset(p: f32) -> f32 {
    if p < 0.74 {
        0.0
    } else if p < 0.80 {
        lerp(0.0, 2.0, seg(p, 0.74, 0.80))
    } else if p < 0.90 {
        lerp(2.0, -1.0, seg(p, 0.80, 0.90))
    } else {
        lerp(-1.0, 0.0, seg(p, 0.90, 1.0))
    }
}
