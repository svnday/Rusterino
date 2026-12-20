//! The "GPUI Customization" page (Rusterino's own): the chat font (see
//! `fonts.rs`), then the colors: pick a part of the window,
//! then its color on a hue/saturation wheel with a brightness bar, or by
//! typing a hex code. The colors lie over the current look or theme. A
//! sample chat (`preview.rs`) shows them; the main window takes them on
//! Save. Model: `chatterino_session::theme_colors`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use chatterino_core::theme::{Rgba as ThemeRgba, Theme};
use chatterino_session::theme_colors::{self as model, PARTS};
use gpui::{
    AnyElement, Bounds, Context, Entity, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels,
    Point, Subscription, Window, canvas, div, fill, linear_color_stop, linear_gradient, point,
    prelude::*, px, rgba, size,
};

use chatterino_session::settings_pages::tabs::Tab;
use chatterino_session::settings_pages::view::PageContext;

use super::SettingsWindow;
use super::preview::Sample;
use super::widgets::{color, *};
use crate::input::{ChatInput, InputColors, InputEvent, Submit};
use crate::message::theme_color;
use crate::window::ChatWindow;
use crate::window::looks::Look;

/// The wheel's diameter.
const WHEEL: f32 = 200.0;
/// The size of one painted square of the wheel.
const CELL: f32 = 2.0;
const SLIDER_H: f32 = 16.0;

#[derive(Default)]
pub(super) struct ColorsPage {
    selected: usize,
    hex: Option<Entity<ChatInput>>,
    /// The part and color the hex field was last filled for.
    hex_shows: Option<(usize, ThemeRgba)>,
    /// The hue, saturation and value being picked for a part, so the hue
    /// survives dragging brightness to black.
    hsv: Option<(usize, (f32, f32, f32))>,
    wheel: Rc<Cell<Bounds<Pixels>>>,
    slider: Rc<Cell<Bounds<Pixels>>>,
    /// The part and color being dragged on the wheel or brightness bar:
    /// shown here at once, stored when the button is released, so a drag
    /// redraws only this window.
    drag: Option<(usize, ThemeRgba)>,
    /// The part the pointer is over in the list (outlined in the sample).
    hovered: Option<usize>,
    /// The sample's theme for a settings generation (finding themes reads
    /// the disk).
    cached: RefCell<Option<(u64, Look, Theme, String)>>,
    _events: Vec<Subscription>,
}

/// What the page needs from the main window.
struct Current {
    /// Each part's color with and without the custom colors.
    shown: Vec<ThemeRgba>,
    custom: Vec<bool>,
    /// The look, colors and font being edited, for the sample.
    theme: Theme,
    family: String,
    reduce_motion: bool,
}

impl SettingsWindow {
    fn colors_current(&self, cx: &gpui::App) -> Option<Current> {
        let chat = self.chat.upgrade()?;
        let chat = chat.read(cx);
        let settings = &chat.session.settings;
        let generation = settings.generation();
        let mut cached = self.colors.cached.borrow_mut();
        if cached.as_ref().is_none_or(|c| c.0 != generation) {
            let os_light = matches!(
                cx.window_appearance(),
                gpui::WindowAppearance::Light | gpui::WindowAppearance::VibrantLight
            );
            let (look, base, _, family) = ChatWindow::appearance_of(settings, settings, os_light);
            *cached = Some((generation, look, base, family));
        }
        let (_, _, base, family) = cached.as_ref()?;
        let mut custom = model::load(settings);
        if let Some((part, c)) = self.colors.drag {
            custom.insert(PARTS[part].id.to_owned(), c);
        }
        let shown = PARTS
            .iter()
            .map(|p| {
                custom
                    .get(p.id)
                    .copied()
                    .unwrap_or_else(|| p.color_in(base))
            })
            .collect();
        let mut theme = base.clone();
        model::apply(&mut theme, &custom);
        Some(Current {
            shown,
            custom: PARTS.iter().map(|p| custom.contains_key(p.id)).collect(),
            theme,
            family: family.clone(),
            reduce_motion: settings.get(&chatterino_settings::keys::REDUCE_MOTION),
        })
    }

    /// Stores the color a drag left.
    fn end_drag(&mut self, cx: &mut Context<Self>) {
        if let Some((part, c)) = self.colors.drag.take() {
            self.set_part_color(part, Some(c), cx);
        }
    }

    fn set_part_color(&mut self, part: usize, c: Option<ThemeRgba>, cx: &mut Context<Self>) {
        let id = PARTS[part].id;
        self.update_settings(cx, |s| model::set(s, id, c));
    }

    /// A press or drag at `position` on the wheel or the brightness bar.
    fn pick_at(&mut self, position: Point<Pixels>, on_wheel: bool, cx: &mut Context<Self>) {
        let Some(current) = self.colors_current(cx) else {
            return;
        };
        let part = self.colors.selected;
        let (mut h, mut s, mut v) = self.part_hsv(part, current.shown[part]);
        if on_wheel {
            let b = self.colors.wheel.get();
            let r = b.size.width.as_f32() / 2.0;
            let dx = (position.x - b.origin.x).as_f32() - r;
            let dy = (position.y - b.origin.y).as_f32() - r;
            h = dy.atan2(dx).to_degrees().rem_euclid(360.0);
            s = ((dx * dx + dy * dy).sqrt() / r).min(1.0);
            // Picking a hue on a black color would stay black.
            if v < 0.05 {
                v = 1.0;
            }
        } else {
            let b = self.colors.slider.get();
            v = ((position.x - b.origin.x).as_f32() / b.size.width.as_f32()).clamp(0.0, 1.0);
        }
        self.colors.hsv = Some((part, (h, s, v)));
        self.colors.drag = Some((part, model::from_hsv(h, s, v)));
        cx.notify();
    }

    fn part_hsv(&self, part: usize, shown: ThemeRgba) -> (f32, f32, f32) {
        match self.colors.hsv {
            Some((p, hsv)) if p == part && model::from_hsv(hsv.0, hsv.1, hsv.2) == shown => hsv,
            _ => model::to_hsv(shown),
        }
    }

    /// Sets the picked part to a typed hex code, if it is one.
    fn apply_hex(&mut self, text: &str, cx: &mut Context<Self>) {
        let Some(c) = model::parse_hex(text) else {
            return;
        };
        let part = self.colors.selected;
        // Also what the field shows when another part is picked.
        let unchanged = self
            .colors_current(cx)
            .is_some_and(|current| current.shown[part] == c);
        if unchanged {
            return;
        }
        self.colors.hsv = None;
        self.set_part_color(part, Some(c), cx);
    }

    fn ensure_hex_field(&mut self, cx: &mut Context<Self>) -> Entity<ChatInput> {
        if let Some(field) = &self.colors.hex {
            return field.clone();
        }
        let colors = InputColors {
            text: color(TEXT),
            selection: rgba(0x4fc3f766),
            cursor: color(TEXT),
        };
        let field = cx.new(|cx| ChatInput::new(colors, cx));
        let events = vec![
            cx.subscribe(&field, |this, field, Submit(text), cx| {
                field.update(cx, |f, cx| f.set_text_and_cursor(text, usize::MAX, cx));
                this.apply_hex(text, cx);
            }),
            // A full code applies as it is typed or pasted, no Enter needed.
            cx.subscribe(&field, |this, field, event: &InputEvent, cx| {
                if *event != InputEvent::Edited {
                    return;
                }
                let text = field.read(cx).text().to_owned();
                let digits = text.trim().trim_start_matches('#').len();
                if digits == 6 || digits == 8 {
                    this.apply_hex(&text, cx);
                }
            }),
        ];
        self.colors.hex = Some(field.clone());
        self.colors._events = events;
        field
    }

    pub(super) fn colors_page(
        &mut self,
        page_ctx: &PageContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme_items = self.theme_items.clone();
        let theme_row = self.rows(Tab::GpuiColors, &theme_items, false, page_ctx, window, cx);
        let Some(current) = self.colors_current(cx) else {
            return div().into_any_element();
        };
        let selected = self.colors.selected.min(PARTS.len() - 1);
        let shown = current.shown[selected];
        let (h, s, v) = self.part_hsv(selected, shown);
        // Keep the hex field in step with the color, unless it already is.
        let field = self.ensure_hex_field(cx);
        if self.colors.hex_shows != Some((selected, shown)) {
            self.colors.hex_shows = Some((selected, shown));
            let text = model::to_hex(shown);
            field.update(cx, |f, cx| f.set_text_and_cursor(&text, usize::MAX, cx));
        }

        let swatch = |c: ThemeRgba, size_px: f32| {
            div()
                .flex_none()
                .size(px(size_px))
                .rounded(px(4.0))
                .border_1()
                .border_color(color(BORDER))
                .bg(theme_color(c))
        };

        // The parts, each with its color.
        let mut list = div()
            .id("color-parts")
            .flex_none()
            .w(px(230.0))
            .h_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.0));
        for (i, part) in PARTS.iter().enumerate() {
            let is_selected = i == selected;
            list = list.child(
                div()
                    .id(("color-part", i))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(8.0))
                    .py(px(5.0))
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .when(is_selected, |d| d.bg(color(0x1e5a75)))
                    .when(!is_selected, |d| d.hover(|s| s.bg(color(CONTROL_HOVER))))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.colors.selected = i;
                        cx.notify();
                    }))
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        if *hovered {
                            this.colors.hovered = Some(i);
                        } else if this.colors.hovered == Some(i) {
                            this.colors.hovered = None;
                        }
                        cx.notify();
                    }))
                    .child(swatch(current.shown[i], 16.0))
                    .child(div().flex_1().child(part.label))
                    .when(current.custom[i], |d| {
                        d.child(div().text_color(color(DESCRIPTION)).child("custom"))
                    }),
            );
        }

        // The wheel at the current brightness, and where the color is.
        let wheel_bounds = self.colors.wheel.clone();
        let wheel = canvas(
            move |bounds, _, _| wheel_bounds.set(bounds),
            move |bounds, (), window, _| paint_wheel(bounds, v, window),
        )
        .size(px(WHEEL));
        let r = WHEEL / 2.0;
        let (mx, my) = (
            r + h.to_radians().cos() * s * r,
            r + h.to_radians().sin() * s * r,
        );
        let marker = div()
            .absolute()
            .left(px(mx - 7.0))
            .top(px(my - 7.0))
            .size(px(14.0))
            .rounded_full()
            .border_2()
            .border_color(gpui::white())
            .bg(theme_color(shown))
            .shadow_md();
        let wheel = div()
            .id("color-wheel")
            .relative()
            .size(px(WHEEL))
            .cursor_crosshair()
            .child(wheel)
            .child(marker)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, _, cx| this.pick_at(e.position, true, cx)),
            )
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                if e.pressed_button == Some(MouseButton::Left)
                    && this.colors.wheel.get().contains(&e.position)
                {
                    this.pick_at(e.position, true, cx);
                } else if e.pressed_button.is_none() {
                    this.end_drag(cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.end_drag(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.end_drag(cx)),
            );

        // Brightness: black to the full color.
        let bright = theme_color(model::from_hsv(h, s, 1.0));
        let slider_bounds = self.colors.slider.clone();
        let slider = div()
            .id("color-brightness")
            .relative()
            .w(px(WHEEL))
            .h(px(SLIDER_H))
            .rounded(px(SLIDER_H / 2.0))
            .border_1()
            .border_color(color(BORDER))
            .bg(linear_gradient(
                90.0,
                linear_color_stop(gpui::black(), 0.0),
                linear_color_stop(bright, 1.0),
            ))
            .cursor_pointer()
            .child(
                canvas(
                    move |bounds, _, _| slider_bounds.set(bounds),
                    |_, (), _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .top(px(-3.0))
                    .left(px(v * WHEEL - 5.0))
                    .w(px(10.0))
                    .h(px(SLIDER_H + 4.0))
                    .rounded(px(3.0))
                    .border_2()
                    .border_color(gpui::white()),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, _, cx| this.pick_at(e.position, false, cx)),
            )
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                if e.pressed_button == Some(MouseButton::Left) {
                    this.pick_at(e.position, false, cx);
                } else if e.pressed_button.is_none() {
                    this.end_drag(cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.end_drag(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.end_drag(cx)),
            );

        // One click for black, white and the grays between: hard to hit
        // exactly on the wheel, whose center is the only gray.
        let mut grays = div().flex().gap(px(3.0));
        for (n, level) in GRAYS.iter().enumerate() {
            let c = [*level, *level, *level, 255];
            grays = grays.child(
                div()
                    .id(("color-gray", n))
                    .size(px(16.0))
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(if shown == c {
                        gpui::white().into()
                    } else {
                        color(BORDER)
                    })
                    .bg(gpui::rgb(u32::from(*level) * 0x010101))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.colors.hsv = None;
                        this.set_part_color(selected, Some(c), cx);
                    })),
            );
        }

        let sample = Sample {
            theme: &current.theme,
            family: &current.family,
            hovered: self.colors.hovered.map(|i| PARTS[i].id),
            still: current.reduce_motion,
        }
        .render();

        let part = &PARTS[selected];
        let editor = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(swatch(shown, 28.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(div().text_color(color(TITLE)).child(part.label))
                            .child(div().text_color(color(DESCRIPTION)).child(part.hint)),
                    ),
            )
            .child(sample)
            .child(
                div().flex().gap(px(16.0)).child(wheel).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(div().text_color(color(DESCRIPTION)).child("Brightness"))
                        .child(slider)
                        .child(div().text_color(color(DESCRIPTION)).child("Grays"))
                        .child(grays)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child("Hex")
                                .child(
                                    div()
                                        .w(px(110.0))
                                        .px(px(6.0))
                                        .py(px(3.0))
                                        .rounded(px(3.0))
                                        .border_1()
                                        .border_color(color(BORDER))
                                        .bg(color(CONTROL_BG))
                                        .child(field),
                                )
                                .child(
                                    div()
                                        .text_color(color(DESCRIPTION))
                                        .child("#RRGGBB, applies as you type"),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(8.0))
                                .child(
                                    button(
                                        "color-reset-part",
                                        "Reset this part",
                                        current.custom[selected],
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.colors.hsv = None;
                                            this.set_part_color(selected, None, cx);
                                        },
                                    )),
                                )
                                .child(
                                    button(
                                        "color-reset-all",
                                        "Reset all colors",
                                        current.custom.iter().any(|c| *c),
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.colors.hsv = None;
                                            this.update_settings(cx, model::reset);
                                        },
                                    )),
                                ),
                        ),
                ),
            );

        div()
            .id("customization-page")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .text_color(color(TITLE))
                    .text_size(px(16.0))
                    .child("GPUI Customization"),
            )
            .child(div().flex_none().h(px(28.0)).child(theme_row))
            .child(self.saved_looks_section(cx))
            .child(self.transparency_section(cx))
            .child(self.shape_section(cx))
            .child(self.font_section(cx))
            .child(div().text_color(color(TITLE)).child("Colors"))
            .child(div().text_color(color(DESCRIPTION)).child(
                "Recolor any part of the window. Your colors go over the theme picked above. The sample shows your changes (hover a part to see where it is); the main window changes when you press Save. GPUI renderer only.",
            ))
            .child(
                div()
                    .flex_none()
                    .h(px(500.0))
                    .flex()
                    .gap(px(20.0))
                    // The list scrolls on its own, not the page.
                    .child(div().h_full().on_scroll(|_, _, cx| cx.stop_propagation()).child(list))
                    .child(editor),
            )
            .into_any_element()
    }
}

/// The gray swatches under the brightness bar, black to white.
const GRAYS: [u8; 12] = [
    0x00, 0x0d, 0x1a, 0x26, 0x33, 0x4d, 0x66, 0x80, 0x99, 0xb3, 0xd9, 0xff,
];

/// Paints the hue (angle) and saturation (distance) disc at brightness `v`.
fn paint_wheel(bounds: Bounds<Pixels>, v: f32, window: &mut gpui::Window) {
    let r = bounds.size.width.as_f32() / 2.0;
    let steps = (bounds.size.width.as_f32() / CELL).ceil() as i32;
    for iy in 0..steps {
        for ix in 0..steps {
            let cx = (ix as f32 + 0.5) * CELL - r;
            let cy = (iy as f32 + 0.5) * CELL - r;
            let d = (cx * cx + cy * cy).sqrt();
            // Cells reaching past the edge too: the mask below trims them.
            if d > r + CELL {
                continue;
            }
            let h = cy.atan2(cx).to_degrees();
            let c = model::from_hsv(h, d / r, v);
            let origin = bounds.origin + point(px(ix as f32 * CELL), px(iy as f32 * CELL));
            window.paint_quad(fill(
                Bounds::new(origin, size(px(CELL), px(CELL))),
                theme_color(c),
            ));
        }
    }
    // A smooth edge: an anti-aliased ring in the page color over the
    // stair-stepped cells, its inner edge exactly on the circle.
    let pad = CELL * 2.0;
    let ring = Bounds::new(
        bounds.origin - point(px(pad), px(pad)),
        size(px(2.0 * (r + pad)), px(2.0 * (r + pad))),
    );
    window.paint_quad(
        gpui::outline(ring, color(PAGE_BG), gpui::BorderStyle::Solid)
            .border_widths(px(pad))
            .corner_radii(px(r + pad)),
    );
}
