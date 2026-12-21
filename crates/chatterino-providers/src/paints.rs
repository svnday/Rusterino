//! 7TV name paints: gradients or images drawn over a user's name.
//!
//! Ported from `providers/seventv/SeventvPaints.cpp` and `paints/*.cpp`.
//! This module parses paints, remembers who wears which, and works out
//! the color of a paint at any point of a name; drawing is the app's job.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use serde_json::Value;

/// An RGBA color.
pub type Rgba = [u8; 4];

/// `rgbaToQColor`: 7TV colors are one RGBA integer, which JSON may carry
/// as a negative number.
fn rgba(value: &Value) -> Option<Rgba> {
    let n = value
        .as_i64()
        .or_else(|| value.as_f64().map(|f| f as i64))?;
    Some((n as u32).to_be_bytes())
}

/// A gradient stop.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stop {
    /// From 0 to 1.
    pub at: f32,
    pub color: Rgba,
}

/// From this blur (the Gaussian's sigma, in pixels) on, a shadow is a
/// [`SoftShadow`].
const SOFT_SHADOW_MIN_SIGMA: f32 = 1.5;
/// How much of its color a blurred letter leaves behind its middle: the
/// share of the letter's box its ink covers.
const SOFT_SHADOW_ALPHA: f32 = 0.45;
/// A letter's ink, in ems: how far it reaches above the baseline and
/// below it (`None` for a blank). A guess from the letter's shape (GPUI
/// can't measure glyphs), close enough under a wide blur.
pub fn ink_extent(c: char) -> Option<(f32, f32)> {
    const ASCENDER: f32 = 0.74;
    const CAP: f32 = 0.71;
    const X_HEIGHT: f32 = 0.53;
    const DESCENDER: f32 = 0.22;
    if c.is_whitespace() {
        return None;
    }
    Some(match c {
        'b' | 'd' | 'f' | 'h' | 'k' | 'l' | 't' | 'i' => (ASCENDER, 0.0),
        'j' => (ASCENDER, DESCENDER),
        'g' | 'p' | 'q' | 'y' => (X_HEIGHT, DESCENDER),
        c if c.is_ascii_lowercase() => (X_HEIGHT, 0.0),
        '_' => (-0.06, 0.14),
        '-' | '~' => (0.36, -0.24),
        '.' | ',' => (0.14, 0.1),
        _ => (CAP, 0.0),
    })
}

/// The rectangles a wide-blurred shadow ([`SoftShadow`]) blurs: one over
/// each letter's ink, so the glow follows the name like a real blur, not
/// a slab under all of it. `letters` gives each letter with where it
/// starts and ends; `baseline` and the result are in the same units as
/// them, `em` is the font size. Each rectangle is `[left, top, right,
/// bottom]`.
pub fn soft_shadow_rects(
    letters: impl IntoIterator<Item = (char, f32, f32)>,
    baseline: f32,
    em: f32,
) -> Vec<[f32; 4]> {
    // Side bearings: letters' ink doesn't fill their advance.
    let inset = 0.05 * em;
    letters
        .into_iter()
        .filter_map(|(c, from, to)| {
            let (up, down) = ink_extent(c)?;
            let (left, right) = if to - from > 3.0 * inset {
                (from + inset, to - inset)
            } else {
                (from, to)
            };
            (right > left).then_some([left, baseline - up * em, right, baseline + down * em])
        })
        .collect()
}

/// A wide-blurred name (see [`DropShadow::soft`]): the rectangles of
/// [`soft_shadow_rects`] blurred, shifted by `offset`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SoftShadow {
    pub offset: [f32; 2],
    /// The blur's sigma in pixels.
    pub sigma: f32,
    /// Share of the shadow color's alpha, at the middle of a letter.
    pub alpha: f32,
}

/// `PaintDropShadow`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DropShadow {
    pub x_offset: f32,
    pub y_offset: f32,
    pub radius: f32,
    pub color: Rgba,
}

impl DropShadow {
    /// `isValid`.
    pub fn is_valid(&self) -> bool {
        self.radius > 0.0
    }

    /// A shadow whose blur is so wide that the letters melt into one soft
    /// band (what Qt's blur makes of `radius` 9, the "Emiru" glow): drawn
    /// as blurred rectangles over the letters' ink (`SoftShadow`), which is
    /// smooth, where copies of the text show ghost letters beside the
    /// name. `None` for a narrow blur, which [`Self::blur_copies`] does.
    pub fn soft(&self, large: bool) -> Option<SoftShadow> {
        let radius = if large {
            self.radius * 3.0
        } else {
            self.radius
        };
        let sigma = radius / 3.0;
        (sigma >= SOFT_SHADOW_MIN_SIGMA).then_some(SoftShadow {
            offset: [self.x_offset, self.y_offset],
            sigma,
            alpha: SOFT_SHADOW_ALPHA,
        })
    }

    /// The shadow as copies of the text, for renderers that can't blur:
    /// where each copy goes (the shadow's offset included) and its share
    /// of the shadow color's alpha. The copies sample a Gaussian blur
    /// (`QPixmapDropShadowFilter`) whose blur radius is `radius` (three
    /// times that with `large`), so thin letters get a faint glow, as in
    /// chatterino7, not a sharp second copy of the name.
    pub fn blur_copies(&self, large: bool) -> Vec<([f32; 2], f32)> {
        let radius = if large {
            self.radius * 3.0
        } else {
            self.radius
        };
        let at = |dx: f32, dy: f32| [self.x_offset + dx, self.y_offset + dy];
        // The blur reaches about three sigmas.
        let sigma = radius / 3.0;
        if sigma < 0.5 {
            return vec![(at(0.0, 0.0), 1.0)];
        }
        // A disc in the middle and rings at one and two sigmas, each
        // weighted by the Gaussian times the area it stands for.
        let rings: [(f32, usize); 2] = [(sigma, 6), (2.0 * sigma, 10)];
        let gauss = |d: f32| (-d * d / (2.0 * sigma * sigma)).exp();
        let center = std::f32::consts::PI * (sigma / 2.0).powi(2);
        let ring_weight =
            |d: f32, n: usize| std::f32::consts::TAU * d * sigma * gauss(d) / n as f32;
        let total = center
            + rings
                .iter()
                .map(|&(d, n)| ring_weight(d, n) * n as f32)
                .sum::<f32>();
        let mut copies = vec![(at(0.0, 0.0), center / total)];
        for (d, n) in rings {
            let share = ring_weight(d, n) / total;
            for i in 0..n {
                // Rings turned against each other fill the gaps.
                let angle = (i as f32 + d / sigma / 2.0) / n as f32 * std::f32::consts::TAU;
                copies.push((at(angle.cos() * d, angle.sin() * d), share));
            }
        }
        copies
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum PaintKind {
    /// `LinearGradientPaint`: CSS `linear-gradient(angle, stops)`.
    Linear {
        angle: f32,
        repeat: bool,
        stops: Vec<Stop>,
    },
    /// `RadialGradientPaint`, centered on the name.
    Radial { repeat: bool, stops: Vec<Stop> },
    /// `UrlPaint`: an image stretched over the name.
    Url { url: String },
}

/// `Paint`.
#[derive(Debug, Clone, PartialEq)]
pub struct Paint {
    pub id: String,
    pub name: String,
    pub kind: PaintKind,
    pub shadows: Vec<DropShadow>,
}

fn f32_of(v: &Value, key: &str) -> f32 {
    v.get(key).and_then(Value::as_f64).unwrap_or(0.0) as f32
}

fn array<'a>(v: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    v.get(key).and_then(Value::as_array).into_iter().flatten()
}

impl Paint {
    /// `parsePaint`: a `cosmetic.create` paint's `data`. `None` for an
    /// unknown function.
    pub fn parse(json: &Value) -> Option<Self> {
        let s = |key: &str| json.get(key).and_then(Value::as_str).unwrap_or_default();
        let repeat = json.get("repeat").and_then(Value::as_bool).unwrap_or(false);
        let stops: Vec<Stop> = array(json, "stops")
            .map(|stop| Stop {
                at: f32_of(stop, "at"),
                color: stop.get("color").and_then(rgba).unwrap_or([0; 4]),
            })
            .collect();
        let shadows = array(json, "shadows")
            .map(|shadow| DropShadow {
                x_offset: f32_of(shadow, "x_offset"),
                y_offset: f32_of(shadow, "y_offset"),
                radius: f32_of(shadow, "radius"),
                color: shadow.get("color").and_then(rgba).unwrap_or([0; 4]),
            })
            .collect();
        let kind = match s("function") {
            "LINEAR_GRADIENT" | "linear-gradient" => PaintKind::Linear {
                angle: f32_of(json, "angle"),
                repeat,
                stops,
            },
            "RADIAL_GRADIENT" | "radial-gradient" => PaintKind::Radial { repeat, stops },
            "URL" | "url" => PaintKind::Url {
                url: s("image_url").to_owned(),
            },
            _ => return None,
        };
        Some(Self {
            id: s("id").to_owned(),
            name: s("name").to_owned(),
            kind,
            shadows,
        })
    }

    /// Whether the paint's color changes across a name (`x`) and down it
    /// (`y`). Renderers that can't fill text with a brush color it in
    /// small cells, and need cells only along the axes that change: a
    /// left-to-right gradient needs thin columns, not a grid.
    pub fn varies(&self) -> (bool, bool) {
        match &self.kind {
            PaintKind::Linear { angle, stops, .. } => {
                if stops.windows(2).all(|p| p[0].color == p[1].color) {
                    return (false, false);
                }
                let (sin, cos) = angle.to_radians().sin_cos();
                (sin.abs() > 1e-3, cos.abs() > 1e-3)
            }
            PaintKind::Radial { .. } | PaintKind::Url { .. } => (true, true),
        }
    }

    /// How big the cells that color a name `w` by `h` should be, across
    /// and down, in the units of `w` and `h`; `pixel` is one screen pixel
    /// there. A third of the paint's smallest detail (a stripe, the gap
    /// between two stops) keeps stripes sharp; smooth gradients get cells
    /// up to four pixels, since their color hardly changes across one.
    /// Along an axis the paint doesn't change, a cell spans the name.
    pub fn cell_size(&self, w: f32, h: f32, pixel: f32) -> [f32; 2] {
        let (varies_x, varies_y) = self.varies();
        let span = |varies: bool, side: f32, cell: f32| {
            if varies {
                cell.clamp(pixel, (4.0 * pixel).max(pixel))
            } else {
                side.max(pixel)
            }
        };
        // The smallest gap between stops, along the gradient.
        let smallest = |stops: &[Stop], length: f32| {
            let gap = stops
                .windows(2)
                .map(|p| p[1].at - p[0].at)
                .filter(|gap| *gap > 1e-4)
                .fold(1.0_f32, f32::min);
            gap * length / 3.0
        };
        let cell = match &self.kind {
            PaintKind::Linear { angle, stops, .. } => {
                let (sin, cos) = angle.to_radians().sin_cos();
                let c = smallest(stops, (w * sin).abs() + (h * cos).abs());
                [c, c]
            }
            PaintKind::Radial { stops, .. } => {
                let c = smallest(stops, w.max(h) / 2.0);
                [c, c]
            }
            // As fine as the image's samples.
            PaintKind::Url { .. } => [w / 32.0, h / 4.0],
        };
        [span(varies_x, w, cell[0]), span(varies_y, h, cell[1])]
    }

    /// The paint's color at `(x, y)` in a name of size `w` by `h`, laid
    /// over the user's own color (`asBrush` with `overlayColors`). `None`
    /// for image paints, whose colors come from their image.
    pub fn color_at(&self, x: f32, y: f32, w: f32, h: f32, user: [u8; 3]) -> Option<[u8; 3]> {
        let (repeat, stops, t) = match &self.kind {
            PaintKind::Linear {
                angle,
                repeat,
                stops,
            } => (*repeat, stops, linear_position(*angle, x, y, w, h)),
            PaintKind::Radial { repeat, stops } => {
                let radius = w.max(h) / 2.0;
                let t = if radius > 0.0 {
                    (x - w / 2.0).hypot(y - h / 2.0) / radius
                } else {
                    0.0
                };
                (*repeat, stops, t)
            }
            PaintKind::Url { .. } => return None,
        };
        let color = gradient_color(stops, repeat, t)?;
        Some(overlay(user, color))
    }
}

/// Where `(x, y)` falls on a CSS linear gradient's line, from 0 at its
/// start to 1 at its end: the line runs through the center at `angle`
/// degrees clockwise from "to top", long enough for the corners to reach
/// both ends (what `LinearGradientPaint::asBrush` builds with Qt).
fn linear_position(angle: f32, x: f32, y: f32, w: f32, h: f32) -> f32 {
    let (sin, cos) = angle.to_radians().sin_cos();
    let length = (w * sin).abs() + (h * cos).abs();
    if length <= f32::EPSILON {
        return 0.0;
    }
    ((x - w / 2.0) * sin - (y - h / 2.0) * cos) / length + 0.5
}

/// The stops' color at `t`. Repeating gradients repeat the span from the
/// first stop to the last (`offsetRepeatingStopPosition` with
/// `RepeatSpread`); others keep the end colors (`PadSpread`).
fn gradient_color(stops: &[Stop], repeat: bool, t: f32) -> Option<Rgba> {
    let first = stops.first()?;
    let last = stops.last()?;
    let t = if repeat && last.at > first.at {
        let span = last.at - first.at;
        first.at + (t - first.at).rem_euclid(span)
    } else {
        t
    };
    if t <= first.at {
        return Some(first.color);
    }
    for pair in stops.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if t > b.at {
            continue;
        }
        // Two stops at one position make a hard edge.
        if b.at <= a.at {
            return Some(b.color);
        }
        let f = (t - a.at) / (b.at - a.at);
        let mix = |i: usize| {
            let (x, y) = (f32::from(a.color[i]), f32::from(b.color[i]));
            (x + (y - x) * f).round() as u8
        };
        return Some([mix(0), mix(1), mix(2), mix(3)]);
    }
    Some(last.color)
}

/// `Paint::overlayColors`: `top` over `bottom`, by `top`'s alpha.
pub fn overlay(bottom: [u8; 3], top: Rgba) -> [u8; 3] {
    let alpha = f32::from(top[3]) / 255.0;
    let mix = |i: usize| ((1.0 - alpha) * f32::from(bottom[i]) + alpha * f32::from(top[i])) as u8;
    [mix(0), mix(1), mix(2)]
}

/// An image paint's first frame shrunk to a small grid of average
/// colors, for renderers that color text cell by cell instead of
/// clipping the image to the glyphs.
#[derive(Debug, Clone)]
pub struct Samples {
    width: usize,
    height: usize,
    pixels: Vec<Rgba>,
}

impl Samples {
    const WIDTH: usize = 32;
    const HEIGHT: usize = 4;

    /// From an image `iw` by `ih` pixels; `pixel(i)` is the unmultiplied
    /// RGBA of pixel `i`, row by row.
    pub fn from_pixels(iw: usize, ih: usize, pixel: impl Fn(usize) -> Rgba) -> Self {
        let (width, height) = (Self::WIDTH.min(iw.max(1)), Self::HEIGHT.min(ih.max(1)));
        let mut pixels = Vec::with_capacity(width * height);
        for gy in 0..height {
            for gx in 0..width {
                let (x0, x1) = (
                    gx * iw / width,
                    ((gx + 1) * iw / width).max(gx * iw / width + 1),
                );
                let (y0, y1) = (
                    gy * ih / height,
                    ((gy + 1) * ih / height).max(gy * ih / height + 1),
                );
                let mut sum = [0u64; 4];
                let mut n = 0u64;
                for y in y0..y1.min(ih) {
                    for x in x0..x1.min(iw) {
                        for (s, v) in sum.iter_mut().zip(pixel(y * iw + x)) {
                            *s += u64::from(v);
                        }
                        n += 1;
                    }
                }
                let n = n.max(1);
                pixels.push(sum.map(|s| (s / n) as u8));
            }
        }
        Self {
            width,
            height,
            pixels,
        }
    }

    /// The color at `u`, `v` (0 to 1 across and down).
    pub fn at(&self, u: f32, v: f32) -> Rgba {
        let index = |t: f32, n: usize| ((t.clamp(0.0, 1.0) * n as f32) as usize).min(n - 1);
        self.pixels[index(v, self.height) * self.width + index(u, self.width)]
    }
}

/// `SeventvPaints`: known paints, and who wears which (by Twitch login).
#[derive(Debug, Default)]
pub struct Paints {
    known: HashMap<String, Arc<Paint>>,
    users: HashMap<String, Arc<Paint>>,
    /// Bumped whenever a paint is assigned or cleared.
    generation: u64,
}

/// Shared by every channel, like the badge registry.
pub type SharedPaints = Arc<RwLock<Paints>>;

impl Paints {
    /// `addPaint`: a `cosmetic.create` paint. Known paints are kept.
    pub fn add(&mut self, json: &Value) {
        let id = json.get("id").and_then(Value::as_str).unwrap_or_default();
        if id.is_empty() || self.known.contains_key(id) {
            return;
        }
        if let Some(paint) = Paint::parse(json) {
            self.known.insert(id.to_owned(), Arc::new(paint));
        }
    }

    /// `assignPaintToUsers`; a user wears one paint at a time.
    pub fn assign(&mut self, paint_id: &str, login: &str) {
        let Some(paint) = self.known.get(paint_id) else {
            return;
        };
        let login = login.to_lowercase();
        if self
            .users
            .get(&login)
            .is_some_and(|p| Arc::ptr_eq(p, paint))
        {
            return;
        }
        self.users.insert(login, paint.clone());
        self.generation += 1;
    }

    /// `clearPaintFromUsers`: only if they still wear that paint.
    pub fn clear(&mut self, paint_id: &str, login: &str) {
        let login = login.to_lowercase();
        if self.users.get(&login).is_some_and(|p| p.id == paint_id) {
            self.users.remove(&login);
            self.generation += 1;
        }
    }

    /// `getPaint`: the paint `login` wears.
    pub fn get(&self, login: &str) -> Option<&Arc<Paint>> {
        self.users.get(login)
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn soft_shadow_rects_follow_the_letters() {
        let rects = soft_shadow_rects(
            [('a', 0.0, 10.0), (' ', 10.0, 14.0), ('y', 14.0, 22.0)],
            20.0,
            20.0,
        );
        assert_eq!(rects.len(), 2);
        let [l, t, r, b] = rects[0];
        assert!(l > 0.0 && r < 10.0);
        assert!(t > 20.0 - 0.6 * 20.0 && b == 20.0);
        // A descender reaches below the baseline.
        assert!(rects[1][3] > 20.0);
    }
    use super::*;
    use serde_json::json;

    fn linear(angle: f32, repeat: bool, stops: &[(f32, u32)]) -> Paint {
        Paint::parse(&json!({
            "id": "p", "name": "Test", "function": "LINEAR_GRADIENT",
            "angle": angle, "repeat": repeat,
            "stops": stops.iter().map(|(at, c)| json!({"at": at, "color": *c as i32})).collect::<Vec<_>>(),
            "shadows": [],
        }))
        .unwrap()
    }

    const RED: u32 = 0xFF00_00FF;
    const BLUE: u32 = 0x0000_FFFF;

    #[test]
    fn parses_paints() {
        let paint = Paint::parse(&json!({
            "id": "01", "name": "Sunset", "function": "RADIAL_GRADIENT", "repeat": true,
            "stops": [{"at": 0, "color": -16776961}, {"at": 0.5, "color": 255}],
            "shadows": [{"x_offset": 1, "y_offset": 2, "radius": 3, "color": -1}],
        }))
        .unwrap();
        assert_eq!(
            paint.kind,
            PaintKind::Radial {
                repeat: true,
                stops: vec![
                    Stop {
                        at: 0.0,
                        color: [255, 0, 0, 255]
                    },
                    Stop {
                        at: 0.5,
                        color: [0, 0, 0, 255]
                    },
                ]
            }
        );
        assert_eq!(
            paint.shadows,
            [DropShadow {
                x_offset: 1.0,
                y_offset: 2.0,
                radius: 3.0,
                color: [255; 4]
            }]
        );
        let url =
            Paint::parse(&json!({"id": "u", "function": "URL", "image_url": "https://x/1x.webp"}));
        assert_eq!(
            url.unwrap().kind,
            PaintKind::Url {
                url: "https://x/1x.webp".into()
            }
        );
        assert!(Paint::parse(&json!({"id": "x", "function": "CONIC"})).is_none());
    }

    #[test]
    fn linear_gradients_follow_css() {
        let user = [0, 255, 0];
        // 90deg: left to right.
        let p = linear(90.0, false, &[(0.0, RED), (1.0, BLUE)]);
        assert_eq!(p.color_at(0.0, 5.0, 100.0, 10.0, user), Some([255, 0, 0]));
        assert_eq!(p.color_at(100.0, 5.0, 100.0, 10.0, user), Some([0, 0, 255]));
        assert_eq!(
            p.color_at(50.0, 0.0, 100.0, 10.0, user),
            Some([128, 0, 128])
        );
        // 0deg: bottom to top.
        let p = linear(0.0, false, &[(0.0, RED), (1.0, BLUE)]);
        assert_eq!(p.color_at(0.0, 10.0, 100.0, 10.0, user), Some([255, 0, 0]));
        assert_eq!(p.color_at(0.0, 0.0, 100.0, 10.0, user), Some([0, 0, 255]));
        // Past the stops: the end colors.
        let p = linear(90.0, false, &[(0.25, RED), (0.75, BLUE)]);
        assert_eq!(p.color_at(0.0, 0.0, 100.0, 10.0, user), Some([255, 0, 0]));
        assert_eq!(p.color_at(100.0, 0.0, 100.0, 10.0, user), Some([0, 0, 255]));
    }

    #[test]
    fn repeating_gradients_and_hard_edges() {
        let user = [0, 0, 0];
        let p = linear(
            90.0,
            true,
            &[(0.0, RED), (0.1, RED), (0.1, BLUE), (0.2, BLUE)],
        );
        let at = |x: f32| p.color_at(x, 0.0, 100.0, 10.0, user).unwrap();
        assert_eq!(at(5.0), [255, 0, 0]);
        assert_eq!(at(15.0), [0, 0, 255]);
        assert_eq!(at(25.0), [255, 0, 0]);
        assert_eq!(at(95.0), [0, 0, 255]);
    }

    #[test]
    fn transparent_stops_show_the_user_color() {
        let p = linear(90.0, false, &[(0.0, 0xFF00_0000), (1.0, 0xFF00_0080)]);
        assert_eq!(
            p.color_at(0.0, 0.0, 10.0, 10.0, [0, 0, 200]),
            Some([0, 0, 200])
        );
        assert_eq!(
            p.color_at(10.0, 0.0, 10.0, 10.0, [0, 0, 200]),
            Some([128, 0, 99])
        );
    }

    #[test]
    fn varies_along_the_gradient() {
        assert_eq!(
            linear(90.0, false, &[(0.0, RED), (1.0, BLUE)]).varies(),
            (true, false)
        );
        assert_eq!(
            linear(180.0, false, &[(0.0, RED), (1.0, BLUE)]).varies(),
            (false, true)
        );
        assert_eq!(
            linear(45.0, true, &[(0.0, RED), (1.0, BLUE)]).varies(),
            (true, true)
        );
        assert_eq!(
            linear(45.0, false, &[(0.0, RED), (1.0, RED)]).varies(),
            (false, false)
        );
    }

    #[test]
    fn cells_follow_the_smallest_detail() {
        // A smooth gradient: cells of four pixels, across only.
        let smooth = linear(90.0, false, &[(0.0, RED), (1.0, BLUE)]);
        assert_eq!(smooth.cell_size(100.0, 10.0, 1.0), [4.0, 10.0]);
        // Diagonal stripes 2.4 px wide: one-pixel cells both ways, and a
        // third of a stripe on a sharper screen.
        let stripes = linear(
            45.0,
            true,
            &[(0.0, RED), (0.06, RED), (0.06, BLUE), (0.12, BLUE)],
        );
        assert_eq!(stripes.cell_size(40.0, 17.0, 1.0), [1.0, 1.0]);
        let [x, y] = stripes.cell_size(40.0, 17.0, 0.25);
        assert!((x - 0.806).abs() < 0.01 && x == y, "{x} {y}");
    }

    #[test]
    fn shadows_blur_into_faint_copies() {
        let shadow = DropShadow {
            x_offset: 1.0,
            y_offset: 0.0,
            radius: 3.0,
            color: [255; 4],
        };
        // A tiny blur is one copy at the offset.
        assert_eq!(
            DropShadow {
                radius: 1.0,
                ..shadow
            }
            .blur_copies(false),
            [([1.0, 0.0], 1.0)]
        );
        let copies = shadow.blur_copies(true);
        assert_eq!(copies.len(), 17);
        let sum: f32 = copies.iter().map(|c| c.1).sum();
        assert!((sum - 1.0).abs() < 1e-4);
        // No copy is strong enough to read as a second name, and the
        // farthest are 6 px (two sigmas of a 9 px blur) from the offset.
        assert!(copies.iter().all(|c| c.1 < 0.15), "{copies:?}");
        let far = copies
            .iter()
            .map(|([x, y], _)| (x - 1.0).hypot(*y))
            .fold(0.0, f32::max);
        assert!((far - 6.0).abs() < 1e-3, "{far}");
    }

    #[test]
    fn wide_blurs_are_soft_bands_narrow_ones_copies() {
        let shadow = |radius| DropShadow {
            x_offset: 1.0,
            y_offset: 0.0,
            radius,
            color: [255, 144, 192, 255],
        };
        // The "Emiru" glow: radius 3, three times that when large.
        let band = shadow(3.0).soft(true).expect("a wide blur");
        assert!((band.sigma - 3.0).abs() < 1e-6);
        assert_eq!(band.offset, [1.0, 0.0]);
        assert!(shadow(3.0).soft(false).is_none(), "sigma 1 stays copies");
        assert!(shadow(1.0).soft(true).is_none(), "sigma 1 stays copies");
    }

    #[test]
    fn users_wear_one_paint() {
        let mut paints = Paints::default();
        paints.assign("a", "Someone");
        assert!(
            paints.get("someone").is_none(),
            "unknown paints are ignored"
        );
        for id in ["a", "b"] {
            paints.add(&json!({"id": id, "name": id, "function": "LINEAR_GRADIENT", "stops": []}));
        }
        paints.assign("a", "Someone");
        assert_eq!(paints.get("someone").unwrap().id, "a");
        let generation = paints.generation();
        paints.assign("a", "someone");
        assert_eq!(paints.generation(), generation);
        paints.assign("b", "someone");
        paints.clear("a", "someone");
        assert_eq!(paints.get("someone").unwrap().id, "b");
        paints.clear("b", "someone");
        assert!(paints.get("someone").is_none());
    }
}
