//! The split's overlay window ("Popup overlay", `Split::showOverlayWindow`):
//! the channel's messages in a frameless, see-through, always-on-top
//! window, for keeping chat over a game or a stream. Dragging anywhere
//! moves it, the edges resize it, a close button shows while the mouse
//! moves over it, and in click-through mode (`toggleOverlayInertia`) the
//! mouse goes to the windows below. Not saved in the window layout
//! (`DisableLayoutSave`).
//!
//! Ported from `widgets/OverlayWindow.cpp`,
//! `widgets/helper/OverlayInteraction.cpp` and
//! `WindowManager::toggleAllOverlayInertia`; the rules are in
//! `chatterino_core::overlay`.

use chatterino_core::layout::{Split, SplitId};
use chatterino_core::overlay::{self as rules, Hit, InertiaTarget};
use chatterino_settings::hotkeys::Category;
use chatterino_settings::keys;
use eframe::egui;

use super::{ChatterinoApp, split_channel_name};
use crate::chat_view::ChatView;
use crate::popup_viewport::DialogWindow;
use crate::window_hotkeys::{self, WindowAction};
use chatterino_session::merged;
use chatterino_session::split_filters::passes as passes_split_filters;

/// How long the outline and close button stay after the mouse stopped
/// moving (`shortInteraction_`).
const SHORT_INTERACTION: f64 = 0.75;

/// An open overlay window; at most one per split (`Split::overlayWindow_`).
pub(super) struct Overlay {
    split: SplitId,
    /// The split as it was last seen: its channel (or channels) and
    /// filters stay after the split closes.
    last_split: Split,
    channel: String,
    filters: Vec<String>,
    view: ChatView,
    /// Click-through (`inert_`).
    inert: bool,
    window: DialogWindow,
    /// When the mouse last moved over it.
    last_move: f64,
}

/// What the overlays keep in the app.
#[derive(Default)]
pub(super) struct Overlays {
    open: Vec<Overlay>,
    /// The first-activation message box.
    welcome: Option<(String, DialogWindow)>,
}

impl Overlays {
    /// The splits the overlays show, as last seen, so their channels stay
    /// joined (and merged) after the split closes, like the C++ overlay
    /// keeps its channel.
    pub(super) fn splits(&self) -> impl Iterator<Item = &Split> {
        self.open.iter().map(|o| &o.last_split)
    }
}

impl ChatterinoApp {
    /// `Split::showOverlayWindow`: opens the split's overlay, or brings it
    /// to the front.
    pub(super) fn show_overlay(&mut self, split: SplitId) {
        if let Some(overlay) = self.overlays.open.iter().find(|o| o.split == split) {
            self.ctx.send_viewport_cmd_to(
                overlay_viewport(overlay.split),
                egui::ViewportCommand::Focus,
            );
            return;
        }
        let Some(found) = self.find_split(split) else {
            return;
        };
        let last_split = found.clone();
        let channel = split_channel_name(found).unwrap_or_default();
        let filters = found.filters.clone();
        let mut view = ChatView::overlay(&self.theme);
        view.follow(&self.chat_view);
        self.overlays.open.push(Overlay {
            split,
            last_split,
            channel,
            filters,
            view,
            inert: false,
            // move(QCursor::pos() - rect().center()) for 300x500.
            window: DialogWindow::at_cursor(&self.ctx, egui::vec2(150.0, 250.0)),
            last_move: f64::NEG_INFINITY,
        });
        self.trigger_first_overlay_activation();
    }

    /// `OverlayWindow::triggerFirstActivation`.
    fn trigger_first_overlay_activation(&mut self) {
        let level = self.session.settings.get(&keys::OVERLAY_KNOWLEDGE_LEVEL);
        if rules::knows_activation(level) {
            return;
        }
        self.session.settings.set(
            &keys::OVERLAY_KNOWLEDGE_LEVEL,
            rules::acquire_activation(level),
        );
        self.session.settings.save();
        let hotkeys = &self.hotkeys;
        let (shortcut, _) = rules::inertia_shortcut(&|args| {
            hotkeys
                .display_sequence(Category::Split, "toggleOverlayInertia", args)
                .to_string()
        });
        self.overlays.welcome = Some((
            rules::welcome_text(&shortcut),
            DialogWindow::at_cursor(&self.ctx, egui::vec2(200.0, 100.0)).on_top(),
        ));
    }

    /// The `toggleOverlayInertia` split hotkey (`Split::addShortcuts`).
    pub(super) fn toggle_overlay_inertia(&mut self, split: SplitId, arg: Option<&str>) {
        let Some(target) = InertiaTarget::from_arg(arg) else {
            return;
        };
        let own = self.overlays.open.iter_mut().find(|o| o.split == split);
        match (target, own) {
            (InertiaTarget::This | InertiaTarget::ThisOrAll, Some(overlay)) => {
                overlay.set_inert(!overlay.inert);
            }
            (InertiaTarget::This, None) => {}
            (InertiaTarget::ThisOrAll | InertiaTarget::All, _) => self.toggle_all_overlay_inertia(),
        }
    }

    /// `WindowManager::toggleAllOverlayInertia`.
    fn toggle_all_overlay_inertia(&mut self) {
        let inert: Vec<bool> = self.overlays.open.iter().map(|o| o.inert).collect();
        let new = rules::toggle_all_inertia(&inert);
        for overlay in &mut self.overlays.open {
            overlay.set_inert(new);
        }
    }

    /// Draws every overlay window and the first-activation message.
    pub(super) fn overlays_ui(&mut self, ctx: &egui::Context) {
        if self.overlays.open.is_empty() {
            // The message box goes over the overlay.
            self.welcome_ui(ctx);
            return;
        }
        let mut overlays = std::mem::take(&mut self.overlays.open);
        let mut toggle_all = false;
        overlays.retain_mut(|overlay| {
            let (open, all) = self.overlay_ui(ctx, overlay);
            toggle_all |= all;
            open
        });
        // Overlays opened while drawing (none today) go after these.
        overlays.append(&mut self.overlays.open);
        self.overlays.open = overlays;
        if toggle_all {
            self.toggle_all_overlay_inertia();
        }
        self.welcome_ui(ctx);
    }

    /// The message box `triggerFirstActivation` opens.
    fn welcome_ui(&mut self, ctx: &egui::Context) {
        let Some((text, window)) = &mut self.overlays.welcome else {
            return;
        };
        let mut ok = false;
        let shown = crate::popup_viewport::show(
            ctx,
            "overlay-welcome",
            "Rusterino - Overlay",
            egui::vec2(420.0, 220.0),
            egui::vec2(300.0, 150.0),
            window,
            |ui| {
                for (i, paragraph) in text.split("\n\n").enumerate() {
                    if i > 0 {
                        ui.add_space(8.0);
                    }
                    ui.label(paragraph);
                }
                ui.add_space(8.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    ok = ui.button("OK").clicked();
                });
            },
        );
        if ok || shown.close() {
            self.overlays.welcome = None;
        }
    }

    /// Draws one overlay. Returns whether it stays open and whether its
    /// hotkey asked to toggle every overlay's click-through.
    fn overlay_ui(&mut self, ctx: &egui::Context, overlay: &mut Overlay) -> (bool, bool) {
        // The split's channel and filters follow the split while it lives
        // (`IndirectChannel`).
        if let Some(split) = self.find_split(overlay.split) {
            if let Some(name) = split_channel_name(split) {
                overlay.channel = name;
            }
            overlay.filters.clone_from(&split.filters);
            overlay.last_split = split.clone();
        }
        overlay.view.set_overlay_theme(&self.theme);
        overlay.view.follow(&self.chat_view);

        let scale = chatterino_settings::clamped_overlay_scale(&self.session.settings);
        let opacity = self
            .session
            .settings
            .get(&keys::OVERLAY_BACKGROUND_OPACITY)
            .clamp(0, 255) as u8;
        let shadow = self
            .session
            .settings
            .get(&keys::ENABLE_OVERLAY_SHADOW)
            .then(|| self.overlay_shadow());
        let [r, g, b, _] = self.theme.overlay_messages.background;
        let background = egui::Color32::from_rgba_unmultiplied(r, g, b, opacity);
        let top_most = egui::WindowLevel::AlwaysOnTop;

        let mut builder = egui::ViewportBuilder::default()
            .with_title("Rusterino - Overlay")
            .with_app_id("chatterino")
            .with_icon(crate::window_icon())
            .with_decorations(false)
            .with_transparent(true)
            .with_window_level(top_most)
            .with_inner_size([300.0, 500.0])
            .with_min_inner_size([2.0 * rules::BORDER + 10.0, 2.0 * rules::BORDER + 10.0])
            .with_mouse_passthrough(overlay.inert);
        if let Some(position) = overlay.window.builder_position() {
            builder = builder.with_position(position);
        }

        let merged = self.multi.of(&overlay.last_split);
        overlay.view.multi = merged::marks(&overlay.last_split);
        let records = &self.filter_records;
        let exclude_self = self
            .session
            .settings
            .get(&keys::EXCLUDE_USER_MESSAGES_FROM_FILTER);
        let me = self.session.account.as_ref().map(|a| a.login.clone());
        let hide_similar = self.session.settings.get(&keys::HIDE_SIMILAR);
        let connection = self.session.connection_hiding();
        let generation = self.applied_settings_generation;
        let window_hotkeys = &self.window_hotkeys;
        let images = &mut self.images;
        let badges = &self.session.emotes.badges;
        let badge_generation = self.session.emotes.badge_generation;
        let channel = merged.or_else(|| self.session.state.channel(&overlay.channel));
        let live = self
            .session
            .state
            .channel(&overlay.channel)
            .or(channel)
            .is_some_and(|c| c.live.status.live);
        overlay.view.multi_live = overlay.view.multi.is_some() && live;

        let mut open = true;
        let mut new_scale = None;
        let mut toggle_all = false;
        let id = overlay_viewport(overlay.split);
        ctx.show_viewport_immediate(id, builder, |ui, class| {
            let ctx = ui.ctx().clone();
            if class != egui::ViewportClass::EmbeddedWindow {
                overlay.window.place(&ctx);
            }
            let rect = ctx.content_rect();
            let (now, has_pointer, moved, pressed, hover, zoom, close_requested, focused) = ctx
                .input(|i| {
                    (
                        i.time,
                        i.pointer.has_pointer(),
                        i.pointer.delta() != egui::Vec2::ZERO,
                        i.pointer.primary_pressed(),
                        i.pointer.hover_pos(),
                        // OverlayWindow::wheelEvent: each vertical Ctrl+wheel
                        // event is one zoom step.
                        i.events
                            .iter()
                            .map(|e| match e {
                                egui::Event::MouseWheel {
                                    delta, modifiers, ..
                                } if (modifiers.ctrl || i.modifiers.ctrl)
                                    && delta.x == 0.0
                                    && delta.y != 0.0 =>
                                {
                                    delta.y.signum()
                                }
                                _ => 0.0,
                            })
                            .sum::<f32>(),
                        i.viewport().close_requested(),
                        i.viewport().focused == Some(true),
                    )
                });
            if close_requested {
                open = false;
            }

            // The channel, filters as in its split.
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(background))
                .show(ui, |_| {
                    let include = |m: &chatterino_core::Message| {
                        !(hide_similar && m.similar)
                            && !connection.hides(m)
                            && passes_split_filters(
                                records,
                                &overlay.filters,
                                exclude_self,
                                me.as_deref(),
                                live,
                                m,
                            )
                    };
                    let filter_generation = {
                        use std::hash::{Hash, Hasher};
                        let mut h = std::collections::hash_map::DefaultHasher::new();
                        overlay.filters.hash(&mut h);
                        generation.hash(&mut h);
                        me.hash(&mut h);
                        hide_similar.hash(&mut h);
                        connection.generation_key().hash(&mut h);
                        h.finish()
                    };
                    let filter: Option<crate::chat_view::MessageFilter<'_>> =
                        (!overlay.filters.is_empty() || hide_similar || connection.active())
                            .then_some((&include, filter_generation));
                    // The messages sit on a layer of their own that the
                    // mouse doesn't reach (the whole window moves it) and
                    // that is scaled by the overlay zoom.
                    let area = egui::Area::new(egui::Id::unique(("overlay-chat", overlay.split)))
                        .order(egui::Order::Middle)
                        .fixed_pos(rect.min)
                        .constrain(false)
                        .interactable(false);
                    let layer = area.layer();
                    ctx.set_transform_layer(
                        layer,
                        egui::emath::TSTransform::new(rect.min.to_vec2() * (1.0 - scale), scale),
                    );
                    area.show(&ctx, |ui| {
                        let chat_rect = egui::Rect::from_min_size(rect.min, rect.size() / scale);
                        let mut chat_ui = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(chat_rect)
                                .id_salt(("overlay-chat", overlay.split)),
                        );
                        chat_ui.set_clip_rect(chat_rect);
                        let shadow_slot = chat_ui.painter().add(egui::Shape::Noop);
                        if let Some(channel) = channel {
                            overlay.view.show(
                                &mut chat_ui,
                                overlay.split,
                                channel,
                                images,
                                badges,
                                badge_generation,
                                filter,
                            );
                        }
                        if let Some(shadow) = &shadow {
                            let shapes = ctx.graphics(|g| {
                                g.get(layer).map_or_else(Vec::new, |list| {
                                    list.all_entries()
                                        .skip(shadow_slot.0 + 1)
                                        .map(|c| c.shape.clone())
                                        .collect()
                                })
                            });
                            chat_ui
                                .painter()
                                .set(shadow_slot, egui::Shape::Vec(shadow.shapes(&shapes)));
                        }
                    });
                });

            // OverlayInteraction: the outline and close button while the
            // mouse moves over it.
            // The close button shows only if it did before this press
            // (handleNCHITTEST checks closeButton->isVisible()).
            let close_visible = !overlay.inert && now - overlay.last_move < SHORT_INTERACTION;
            if has_pointer && (moved || pressed) {
                overlay.last_move = now;
            }
            let interacting = !overlay.inert && now - overlay.last_move < SHORT_INTERACTION;
            if interacting {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(
                    (overlay.last_move + SHORT_INTERACTION - now).max(0.0),
                ));
            }
            let progress = ctx.animate_bool_with_time(
                egui::Id::unique(("overlay-interaction", overlay.split)),
                interacting,
                if interacting { 0.1 } else { 0.2 },
            );
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::unique(("overlay-outline", overlay.split)),
            ));
            let close_rect = egui::Rect::from_min_size(
                egui::pos2(rect.max.x - rules::CLOSE_BUTTON.0, rect.min.y),
                egui::vec2(rules::CLOSE_BUTTON.0, rules::CLOSE_BUTTON.1),
            );
            if progress > 0.0 {
                let alpha = ((255.0 * progress) as u8).max(50);
                let outline = egui::Color32::from_white_alpha(alpha);
                painter.rect_stroke(
                    rect.shrink(1.0),
                    0.0,
                    egui::Stroke::new(2.0, outline),
                    egui::StrokeKind::Inside,
                );
                painter.rect_filled(close_rect, 0.0, egui::Color32::from_white_alpha(alpha / 4));
            }
            if interacting {
                // TitleBarButtonStyle::Close.
                let c = close_rect.center();
                let stroke = egui::Stroke::new(1.0, egui::Color32::WHITE);
                painter.line_segment([c - egui::vec2(5.0, 5.0), c + egui::vec2(5.0, 5.0)], stroke);
                painter.line_segment(
                    [c + egui::vec2(-5.0, 5.0), c + egui::vec2(5.0, -5.0)],
                    stroke,
                );
            }

            // handleNCHITTEST: edges resize, the close button closes,
            // anything else moves the window.
            if !overlay.inert
                && let Some(pos) = hover
            {
                let local = pos - rect.min;
                let hit =
                    rules::hit_test(local.x, local.y, rect.width(), rect.height(), close_visible);
                ctx.set_cursor_icon(cursor_for(hit));
                if pressed {
                    match hit {
                        Hit::Move => ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag),
                        Hit::Close => open = false,
                        Hit::Resize { .. } => {
                            if let Some(direction) = resize_direction(hit) {
                                ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(
                                    direction,
                                ));
                            }
                        }
                    }
                }
            }

            // Ctrl+wheel and the zoom hotkeys change the overlay zoom.
            if zoom != 0.0 {
                new_scale = Some(scale + 0.1 * zoom);
            }
            if focused {
                if let Some(zoom) = crate::fonts::zoom_hotkeys(&ctx, scale) {
                    new_scale = Some(zoom);
                }
                // Its own toggleOverlayInertia shortcut.
                for action in window_hotkeys::pressed(&ctx, window_hotkeys) {
                    if let WindowAction::Split(name, args) = action
                        && name == "toggleOverlayInertia"
                    {
                        match InertiaTarget::from_arg(args.first().map(String::as_str)) {
                            Some(InertiaTarget::All) => toggle_all = true,
                            Some(_) => overlay.set_inert(!overlay.inert),
                            None => {}
                        }
                    }
                }
            }
        });
        if let Some(scale) = new_scale {
            chatterino_settings::set_clamped_overlay_scale(&mut self.session.settings, scale);
        }
        (open, toggle_all)
    }

    /// The drop shadow from the `/appearance/overlay/shadow*` settings.
    fn overlay_shadow(&self) -> Shadow {
        let s = &self.session.settings;
        let color = chatterino_core::theme::parse_color(&s.get(&keys::OVERLAY_SHADOW_COLOR))
            .map_or([0, 0, 0], |[r, g, b, _]| [r, g, b]);
        Shadow {
            color,
            opacity: s.get(&keys::OVERLAY_SHADOW_OPACITY).clamp(0, 255) as u8,
            offset: egui::vec2(
                s.get(&keys::OVERLAY_SHADOW_OFFSET_X) as f32,
                s.get(&keys::OVERLAY_SHADOW_OFFSET_Y) as f32,
            ),
            radius: s.get(&keys::OVERLAY_SHADOW_RADIUS).max(0) as f32,
        }
    }
}

impl Overlay {
    /// `OverlayWindow::setInert`: click-through or not.
    fn set_inert(&mut self, inert: bool) {
        self.inert = inert;
        // endInteraction.
        self.last_move = f64::NEG_INFINITY;
    }
}

fn overlay_viewport(split: SplitId) -> egui::ViewportId {
    egui::ViewportId::from_hash_of(("chatterino.overlay", split))
}

fn cursor_for(hit: Hit) -> egui::CursorIcon {
    use egui::CursorIcon as C;
    match hit {
        Hit::Move => C::Move,
        Hit::Close => C::PointingHand,
        Hit::Resize {
            left,
            right,
            top,
            bottom,
        } => match (left || right, top || bottom) {
            (true, true) if (left && top) || (right && bottom) => C::ResizeNwSe,
            (true, true) => C::ResizeNeSw,
            (true, false) => C::ResizeHorizontal,
            _ => C::ResizeVertical,
        },
    }
}

fn resize_direction(hit: Hit) -> Option<egui::ResizeDirection> {
    use egui::ResizeDirection as D;
    let Hit::Resize {
        left,
        right,
        top,
        bottom,
    } = hit
    else {
        return None;
    };
    Some(match (left, right, top, bottom) {
        (true, _, true, _) => D::NorthWest,
        (_, true, true, _) => D::NorthEast,
        (true, _, _, true) => D::SouthWest,
        (_, true, _, true) => D::SouthEast,
        (true, ..) => D::West,
        (_, true, ..) => D::East,
        (_, _, true, _) => D::North,
        _ => D::South,
    })
}

/// `QGraphicsDropShadowEffect` on the messages: a tinted, offset copy of
/// everything drawn under it, softened by a few copies around the offset
/// for the blur radius.
struct Shadow {
    color: [u8; 3],
    opacity: u8,
    offset: egui::Vec2,
    radius: f32,
}

impl Shadow {
    fn shapes(&self, shapes: &[egui::Shape]) -> Vec<egui::Shape> {
        // (offset, share of the opacity) for each copy.
        let copies: Vec<(egui::Vec2, f32)> = if self.radius <= 1.0 {
            vec![(egui::Vec2::ZERO, 1.0)]
        } else {
            let d = self.radius / 4.0;
            let mut copies = vec![(egui::Vec2::ZERO, 0.6)];
            for (x, y) in [(-d, -d), (d, -d), (-d, d), (d, d)] {
                copies.push((egui::vec2(x, y), 0.1));
            }
            copies
        };
        let mut out = Vec::new();
        for (spread, share) in copies {
            let alpha = f32::from(self.opacity) * share;
            for shape in shapes {
                let mut shape = shape.clone();
                if tint(&mut shape, self.color, alpha) {
                    shape.translate(self.offset + spread);
                    out.push(shape);
                }
            }
        }
        out
    }
}

/// Paints `shape` in `color` with its own alpha times `alpha` / 255.
/// Returns false for shapes that cast no shadow.
fn tint(shape: &mut egui::Shape, [r, g, b]: [u8; 3], alpha: f32) -> bool {
    let recolor = |c: egui::Color32| {
        let a = (f32::from(c.a()) * alpha / 255.0).round() as u8;
        egui::Color32::from_rgba_unmultiplied(r, g, b, a)
    };
    match shape {
        egui::Shape::Vec(shapes) => {
            shapes.retain_mut(|s| tint(s, [r, g, b], alpha));
            !shapes.is_empty()
        }
        egui::Shape::Text(text) => {
            let color = recolor(egui::Color32::WHITE);
            text.override_text_color = Some(color);
            text.fallback_color = color;
            if text.underline.color != egui::Color32::TRANSPARENT {
                text.underline.color = color;
            }
            true
        }
        egui::Shape::Mesh(mesh) => {
            let mesh = std::sync::Arc::make_mut(mesh);
            for v in &mut mesh.vertices {
                v.color = recolor(v.color);
            }
            true
        }
        egui::Shape::Rect(rect) => {
            rect.fill = recolor(rect.fill);
            rect.stroke.color = recolor(rect.stroke.color);
            true
        }
        egui::Shape::LineSegment { stroke, .. } => {
            stroke.color = recolor(stroke.color);
            true
        }
        egui::Shape::Path(path) => {
            path.fill = recolor(path.fill);
            if let egui::epaint::ColorMode::Solid(c) = &mut path.stroke.color {
                *c = recolor(*c);
            }
            true
        }
        egui::Shape::Circle(circle) => {
            circle.fill = recolor(circle.fill);
            circle.stroke.color = recolor(circle.stroke.color);
            true
        }
        _ => false,
    }
}
