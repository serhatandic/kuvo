//! Playful faces. Unknown shapes and colours from newer computers fall back to round and graphite.

use kurbo::{BezPath, ParamCurve, ParamCurveArclen};
use std::sync::OnceLock;

use gpui::{Hsla, Rgba};

use crate::theme::BotTone;

/// The bodies (the box's `shapes`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Shape {
    Round,
    Squircle,
    Pebble,
    Gem,
    Bloom,
    Loaf,
    Capsule,
    Dome,
}

impl Shape {
    pub const ALL: [Shape; 8] = [Shape::Round, Shape::Squircle, Shape::Pebble, Shape::Gem, Shape::Bloom, Shape::Loaf, Shape::Capsule, Shape::Dome];

    /// The body the box names: round for one this doesn't know.
    pub fn of(name: &str) -> Shape {
        Shape::ALL.into_iter().find(|shape| shape.name() == name).unwrap_or(Shape::Round)
    }

    pub fn name(self) -> &'static str {
        match self {
            Shape::Round => "round",
            Shape::Squircle => "squircle",
            Shape::Pebble => "pebble",
            Shape::Gem => "gem",
            Shape::Bloom => "bloom",
            Shape::Loaf => "loaf",
            Shape::Capsule => "capsule",
            Shape::Dome => "dome",
        }
    }
}

/// What a body is made of (the box's `materials`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Material {
    #[default]
    Flat,
    Plush,
    Sticker,
    Matrix,
    Yarn,
}

impl Material {
    pub const ALL: [Material; 5] = [Material::Flat, Material::Plush, Material::Sticker, Material::Matrix, Material::Yarn];

    /// The material the box names: flat for none, or one this doesn't know.
    pub fn of(name: Option<&str>) -> Material {
        Material::ALL.into_iter().find(|material| Some(material.name()) == name).unwrap_or_default()
    }

    pub fn name(self) -> &'static str {
        match self {
            Material::Flat => "flat",
            Material::Plush => "plush",
            Material::Sticker => "sticker",
            Material::Matrix => "matrix",
            Material::Yarn => "yarn",
        }
    }
}

/// Artwork in a 100-unit square. The tilt belongs to the contour. Gaze is
/// positioned independently in the resulting, centred frame.
struct Artwork {
    path: &'static str,
    tilt: f32,
    gaze: f32,
    dx: f32,
    dy: f32,
}

impl Shape {
    fn artwork(self) -> Artwork {
        let (path, tilt, gaze, dx, dy) = match self {
            Self::Round => ("M0 -50 A50 50 0 1 1 0 50 A50 50 0 1 1 0 -50Z", 0., -19., 9., -8.),
            Self::Squircle => ("M-46 -20 Q-46 -44 -25 -44 H14 Q22 -44 28 -38 L40 -24 Q46 -17 46 -6 V24 Q46 44 27 44 H-27 Q-46 44 -46 24 Z", -13., -15., 6., -3.),
            Self::Pebble => ("M-49 0 C-45 -36 -7 -59 27 -46 C57 -35 54 -6 35 5 C15 16 28 33 8 45 C-22 63 -54 39 -49 0Z", -7., 16., -9., -7.),
            Self::Gem => ("M-47 -8 Q-50 -14 -45 -20 L-23 -43 Q-19 -47 -12 -47 H21 Q27 -47 31 -42 L48 -15 Q51 -10 46 -3 L10 45 Q2 56 -7 47 Z", 9., 11., -5., -8.),
            Self::Bloom => ("M-15 -34 C-7 -57 17 -56 20 -33 C42 -44 55 -22 38 -6 C61 5 48 30 29 25 C31 49 6 57 -3 35 C-16 57 -39 43 -33 22 C-57 24 -59 -4 -38 -10 C-52 -28 -33 -47 -15 -34Z", -9., -16., 5., -3.),
            Self::Loaf => ("M-52 7 C-52 -21 -27 -46 -4 -30 C17 -53 50 -34 52 0 C56 28 38 40 15 40 H-21 Q-52 40 -52 7Z", -8., -9., 4., 1.),
            Self::Capsule => ("M-32 -17 A32 32 0 0 1 32 -17 V17 A32 32 0 0 1 -32 17 Z", 24., 21., -3., -6.),
            Self::Dome => ("M-49 26 C-44 -4 -19 -49 3 -49 C24 -49 44 1 49 27 Q53 44 34 44 H-34 Q-53 44 -49 26Z", -6., -12., 3., 7.),
        };
        Artwork { path, tilt, gaze, dx, dy }
    }

    pub(super) fn gaze(self, color: &str) -> (f32, f32, f32) {
        let a = self.artwork();
        if self == Self::Round && color == "indigo" {
            (0.28, -0.14, a.dy / 50.)
        } else {
            (a.gaze.to_radians(), a.dx / 50., a.dy / 50.)
        }
    }

    pub fn outline(self) -> &'static [(f32, f32)] {
        static OUTLINES: OnceLock<[Vec<(f32, f32)>; 8]> = OnceLock::new();
        &OUTLINES.get_or_init(|| Self::ALL.map(Self::make_outline))[self as usize]
    }

    // Sample at equal distances, then centre and fit the rotated bounds.
    fn make_outline(self) -> Vec<(f32, f32)> {
        let art = self.artwork();
        let path = BezPath::from_svg(art.path).expect("bot outline");
        let (sin, cos) = art.tilt.to_radians().sin_cos();
        const N: usize = 240;
        let step = path.segments().map(|seg| seg.arclen(0.001)).sum::<f64>() / N as f64;
        let mut points = Vec::with_capacity(N);
        let (mut l, mut t, mut r, mut b) = (0f32, 0f32, 0f32, 0f32);
        let mut at = 0.;
        for seg in path.segments() {
            let len = seg.arclen(0.001);
            while at < len && points.len() < N {
                let p = seg.eval(seg.inv_arclen(at, 0.001));
                let (x, y) = (p.x as f32 * cos - p.y as f32 * sin, p.x as f32 * sin + p.y as f32 * cos);
                (l, t, r, b) = (l.min(x), t.min(y), r.max(x), b.max(y));
                points.push((x, y));
                at += step;
            }
            at -= len;
        }
        let scale = 2. / (r - l).max(b - t);
        for (x, y) in &mut points {
            *x = (*x - (l + r) / 2.) * scale;
            *y = (*y - (t + b) / 2.) * scale;
        }
        points
    }
}

/// OKLCH to sRGB, so the palette's colours are even in lightness by construction.
pub fn oklch(l: f32, c: f32, h: f32, alpha: f32) -> Hsla {
    let h = h.to_radians();
    let (a, b) = (c * h.cos(), c * h.sin());
    let l_ = l + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = l - 0.105_561_346 * a - 0.063_854_17 * b;
    let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;
    let (l3, m3, s3) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);
    let r = 4.076_741_7 * l3 - 3.307_711_6 * m3 + 0.230_969_94 * s3;
    let g = -1.268_438 * l3 + 2.609_757_4 * m3 - 0.341_319_38 * s3;
    let bl = -0.004_196_086_3 * l3 - 0.703_418_6 * m3 + 1.707_614_7 * s3;
    let enc = |x: f32| {
        let x = x.clamp(0., 1.);
        if x <= 0.003_130_8 { 12.92 * x } else { 1.055 * x.powf(1. / 2.4) - 0.055 }
    };
    Rgba { r: enc(r), g: enc(g), b: enc(bl), a: alpha }.into()
}

/// The colours' hues, by the box's names (graphite, white, black, and one this doesn't know, have none).
pub fn hue(name: &str) -> Option<f32> {
    Some(match name {
        "mint" => 172.,
        "sky" => 238.,
        "indigo" => 272.,
        "violet" => 300.,
        "pink" => 350.,
        "coral" => 28.,
        "orange" => 58.,
        "amber" => 86.,
        "lime" => 128.,
        _ => return None,
    })
}

/// The picker and the face share the same palette. Sky on Loaf is bluer.
pub(super) fn face_fill(shape: Shape, color: &str, tone: &BotTone) -> Hsla {
    body(shape, color, tone, 1.)
}

/// What a body has along its edge: white the shade beneath it, black the light from above. Each is
/// as light or as dark as the page can be, and shows by that.
#[derive(Clone, Copy)]
pub(crate) struct Edge {
    pub paint: Hsla,
    pub from_above: bool,
}

impl Edge {
    pub fn opacity(self, by: f32) -> Edge {
        Edge { paint: self.paint.opacity(by), ..self }
    }
}

pub(crate) fn edge(color: &str, tone: &BotTone, colored: f32) -> Option<Edge> {
    use crate::theme::{APCA_MARK, ensure_minimum_contrast};
    let (paint, offline, from_above) = match color {
        "white" => (tone.white_edge, tone.offline_lightness - 0.06, false),
        "black" => (tone.black_edge, offline_lightness(color, tone) + 0.12, true),
        _ => return None,
    };
    let paint = paint.blend(oklch(offline, 0.007, 255., 1.).opacity(1. - colored));
    Some(Edge { paint: ensure_minimum_contrast(paint, tone.selected_row, APCA_MARK), from_above })
}

/// The colour of the eyes on a body.
pub(crate) fn eye_ink(color: &str, tone: &BotTone) -> Hsla {
    if color == "black" { tone.light_eye } else { tone.eye }
}

/// How light a bot no one can reach is. (White and black fade less: they would be graphite.)
fn offline_lightness(color: &str, tone: &BotTone) -> f32 {
    match color {
        "white" => (1. + tone.offline_lightness) / 2.,
        "black" => tone.offline_lightness * 0.6,
        _ => tone.offline_lightness,
    }
}

/// A body with its symbol: a black one's, which has no eyes to be seen by, is as light as it must be
/// to show on the page.
pub(crate) fn worn(shape: Shape, color: &str, tone: &BotTone, pose: &super::motion::Pose) -> Hsla {
    let paint = body(shape, color, tone, pose.color);
    if color == "black" { paint.blend(spark(color, paint, tone).opacity(pose.glyph_amt.clamp(0., 1.))) } else { paint }
}

/// What flies off a body, and its symbols.
pub(crate) fn spark(color: &str, paint: Hsla, tone: &BotTone) -> Hsla {
    use crate::theme::{APCA_MARK, ensure_minimum_contrast};
    if color == "black" { ensure_minimum_contrast(Hsla { s: paint.s * 0.5, ..paint }, tone.selected_row, APCA_MARK + 10.) } else { paint }
}

pub(crate) fn body(shape: Shape, color: &str, tone: &BotTone, colored: f32) -> Hsla {
    use crate::theme::{APCA_MARK, ensure_minimum_contrast};
    let index = match color {
        "mint" => 0,
        "sky" if shape == Shape::Loaf => 10,
        "sky" => 1,
        "indigo" => 2,
        "violet" => 3,
        "pink" => 4,
        "coral" => 5,
        "orange" => 6,
        "amber" => 7,
        "lime" => 8,
        "white" => 11,
        "black" => 12,
        _ => 9,
    };
    let mut paint = tone.palette[index];
    if colored < 1. {
        let h = hue(color);
        let offline = oklch(offline_lightness(color, tone), if h.is_some() { 0.024 } else { 0.007 }, h.unwrap_or(255.), 1.);
        paint = paint.blend(offline.opacity(1. - colored));
    }
    // (White and black stand out by their edge, and would be grey if they had to by themselves.)
    if matches!(color, "white" | "black") { paint } else { ensure_minimum_contrast(paint, tone.selected_row, APCA_MARK) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_material_only_a_newer_version_has_is_drawn_flat() {
        for material in Material::ALL {
            assert_eq!(Material::of(Some(material.name())), material);
        }
        // (As `yarn` was to the versions before it.)
        for unknown in [None, Some("glass"), Some("Yarn"), Some("")] {
            assert_eq!(Material::of(unknown), Material::Flat, "{unknown:?}");
        }
    }
}
