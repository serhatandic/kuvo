//! Paints a bot in a pose: its body, its eyes (with their lids), and a symbol where the state has
//! one. Everything is filled paths; GPUI only clips to rectangles, so nothing here clips.

use std::f32::consts::{PI, TAU};

use gpui::{Background, Bounds, Hsla, PathBuilder, Pixels, Point, Window, point, px};

use super::look::{Shape, body};
use super::motion::{DOT_PERIOD, Pose};
use crate::theme::BotTone;

/// The body's radius in a square of `size` points: gestures fit to their own bounds.
pub fn radius(size: f32) -> f32 {
    size * 0.49
}

fn fill(window: &mut Window, points: &[Point<Pixels>], color: impl Into<Background>) {
    if points.len() < 3 {
        return;
    }
    let mut path = PathBuilder::fill();
    path.move_to(points[0]);
    for p in &points[1..] {
        path.line_to(*p);
    }
    path.close();
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

/// From the body's own units (radius 1, y down) to the window: squash towards the floor, the
/// flip about the body's middle, the lean about its foot, then the offset.
#[derive(Clone, Copy)]
struct Frame {
    r: f32,
    sy: f32,
    sx: f32,
    spin: (f32, f32),
    spin_c: f32,
    lean: (f32, f32),
    offset: (f32, f32),
}

impl Frame {
    fn new(bounds: Bounds<Pixels>, pose: &Pose) -> Self {
        let size = f32::from(bounds.size.width);

        let sy = pose.sy.clamp(0.6, 1.4);
        Frame {
            r: radius(size),
            sy,
            sx: 1. + (1. - sy) * 0.4,
            spin: (pose.spin.sin(), pose.spin.cos()),
            spin_c: 1. - sy,
            lean: (pose.lean.sin(), pose.lean.cos()),
            offset: (pose.x, pose.y),
        }
    }

    fn map(&self, (x, y): (f32, f32)) -> Point<Pixels> {
        let (mut x, mut y) = (x * self.sx, 1. + (y - 1.) * self.sy);
        let (s, c) = self.spin;
        let dy = y - self.spin_c;
        (x, y) = (x * c - dy * s, self.spin_c + x * s + dy * c);
        let (s, c) = self.lean;
        let dy = y - 0.95;
        (x, y) = (x * c - dy * s, 0.95 + x * s + dy * c);
        let (x, y) = (x + self.offset.0, y + self.offset.1);
        point(px(x * self.r), px(y * self.r))
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// One eye's shape, before it's placed: its size and lids.
#[derive(Clone, Copy, Debug)]
struct Eye {
    w: f32,
    h: f32,
    /// Corner sharpness: 2 an ellipse, higher squarer.
    q: f32,
    open: f32,
    squint: f32,
    slant: f32,
    curve: f32,
    /// -1 the left eye, 1 the right: which way is outer.
    side: f32,
    /// The thinnest a shut eye gets, so it reads as a lid line, not nothing.
    min: f32,
    /// How much of a shutting eye flattens and bends instead of being cut by its lids: on a large
    /// face the cut's corners show.
    flat: f32,
}

const COLUMNS: usize = 72;

impl Eye {
    /// The eye's outline about its centre: along the top lid, back along the bottom one. Each
    /// column is cut by a straight upper lid (slanted per state) and a curved lower lid, and a
    /// shutting eye closes along its own lids.
    fn outline(&self) -> Vec<(f32, f32)> {
        let shut = (1. - self.open).clamp(0., 1.);
        let flat = shut * self.flat;
        let lids = shut - flat;
        let whole = self.h * self.open.max(1.);
        let h = lerp(whole, self.min.min(whole), flat);
        let columns: Vec<(f32, f32, f32)> = (0..=COLUMNS)
            .map(|i| {
                // (Closer together at the ends, where the outline turns.)
                let u = -(PI * i as f32 / COLUMNS as f32).cos();
                let round = (1. - u.abs().powf(self.q)).max(0.).powf(1. / self.q);
                let (half, open_half) = (h / 2. * round, whole / 2. * round);
                let thin = self.min * (1. - u * u).max(0.).powf(0.35);
                let meet = whole * (0.1 + 0.3 * self.curve * (1. - u * u));
                let shut_at = meet.clamp(-open_half.max(thin), open_half.max(thin));
                let top_lid = lerp(-h / 2., meet, lids) + self.slant * 0.34 * h * (self.side * u);
                let bottom_lid = lerp(h / 2. - self.squint * h * (0.64 - 0.3 * u * u), meet, lids);
                let mut top = (-half).max(top_lid);
                let mut bottom = half.min(bottom_lid);
                if bottom - top < thin {
                    // (From where its lids are to where they meet as less is left between them.)
                    let left = ((bottom - top) / thin).clamp(0., 1.);
                    let mid = if lids > 0.5 { lerp(shut_at, (top + bottom) / 2., left) } else { (top + bottom) / 2. };
                    top = mid - thin / 2.;
                    bottom = mid + thin / 2.;
                }
                (u * self.w / 2., top + shut_at * flat, bottom + shut_at * flat)
            })
            .collect();
        let mut points: Vec<(f32, f32)> = columns.iter().map(|&(x, t, _)| (x, t)).collect();
        points.extend(columns.iter().rev().map(|&(x, _, b)| (x, b)));
        points
    }
}

/// Paints a bot of `shape` and `color` (the box's names) in `pose`, filling a square `bounds`.
pub fn paint_bot(bounds: Bounds<Pixels>, shape: Shape, color: &str, pose: &Pose, tone: &BotTone, window: &mut Window) {
    paint_profile_bot_cutout(bounds, shape, color, pose, None, tone, window);
}

/// Group photos can separate overlapping silhouettes with a halo.
pub fn paint_profile_bot_cutout(bounds: Bounds<Pixels>, shape: Shape, color: &str, pose: &Pose, cutout: Option<(Hsla, f32)>, tone: &BotTone, window: &mut Window) {
    draw_bot(bounds, shape, color, pose, cutout, tone, |points, ink| fill(window, points, ink));
}

fn draw_bot(
    bounds: Bounds<Pixels>, shape: Shape, color: &str, pose: &Pose, cutout: Option<(Hsla, f32)>,
    tone: &BotTone, mut draw: impl FnMut(&[Point<Pixels>], Hsla),
) {
    let size = f32::from(bounds.size.width);
    let paint = body(shape, color, tone, pose.color).opacity(pose.alpha);
    let mut paths = Vec::with_capacity(3);
    let frame = Frame::new(bounds, pose);
    let mut push = |points, color| paths.push((points, color));
    let g = pose.glyph_amt;
    let dots = g * pose.dots;
    let alert = g - dots;
    // The body itself shrinks into the middle or bottom dot. Its eyes travel in
    // the same coordinate system, including on an interrupted change of symbol.
    let pulse = |index: usize| {
        if pose.still {
            return (1., 0., 1.);
        }
        let phase = pose.glyph_t / DOT_PERIOD + 0.119 - index as f32 / 3.;
        let beat = (-(phase - phase.round()).powi(2) / 0.045).exp();
        (0.84 + 0.22 * beat, -0.079 * beat, 0.5 + 0.5 * beat)
    };
    let boost = 1. + 0.5 * ((134. - size) / 90.).clamp(0., 1.);
    let (pop, lift, opacity) = pulse(1);
    let scale = 1. - g + dots * 0.2 * boost * pop + alert * 0.14;
    let center = (0., dots * lift * boost + alert * 0.54);
    let body_point = |(x, y): (f32, f32)| frame.map((center.0 + x * scale, center.1 + y * scale));
    let body: Vec<_> = shape.outline().iter().copied().map(body_point).collect();
    let fade = lerp(1., opacity, dots);
    push(body, paint.opacity(fade));

    if dots > 0.001 {
        for (i, side, delay) in [(0, -1., 0.), (2, 1., 0.12)] {
            let progress = ((dots - delay) / (1. - delay)).max(0.);
            let remaining = 1. - progress;
            let spread = 1. + remaining.powi(2) * (1.7 - 2.7 * remaining);
            let grow = 1. - remaining.powi(3);
            let (pop, lift, opacity) = pulse(i);
            let r = 0.2 * grow * pop;
            let points: Vec<_> = shape.outline().iter().map(|&(x, y)| {
                frame.map((boost * (0.54 * side * spread + r * x), boost * (lift * dots + r * y)))
            }).collect();
            push(points, paint.opacity(grow * opacity));
        }
    }
    if alert > 0.001 {
        let t = pose.alert_t;
        let shake = if pose.still { 0. } else { 2.2_f32.to_radians() * (42. * t).sin() * (-5.5 * t).exp() };
        let (sin, cos) = shake.sin_cos();
        let grow = (alert * 1.2).min(1.);
        let drop = 0.6 * (1. - 1.1 * alert).max(0.).powi(3);
        let stem: Vec<_> = (0..32).map(|i| {
            let angle = TAU * i as f32 / 32.;
            let (s, c) = angle.sin_cos();
            let x = (0.14 - 0.03 * s) * c;
            let y = 0.14 * s + if i < 16 { 0.35 } else { -0.35 };
            frame.map((grow * (x * cos - y * sin), grow * (x * sin + y * cos) - 0.26 - drop))
        }).collect();
        push(stem, paint.opacity(grow));
    }

    // Done's sparks: a fan of small dots thrown up off the body, shrinking as they go.
    if pose.burst > 0. {
        let level = Frame { spin: (0., 1.), lean: (0., 1.), ..frame };
        let b = pose.burst;
        // Ease the space for the sparks back out before the last one
        // disappears, so the face returns to full size without a jump.
        let out = (1. - (1. - b) * (1. - b)) * ((1. - b) * 4.).min(1.);
        for k in 0..7 {
            let a = -PI / 2. + (k as f32 - 3.) * 0.42;
            let d = 1. + 0.6 * out * pose.reach;
            let r = 0.085 * (b * 12.).min(1.) * (1. - b).powf(0.7) * if k % 2 == 0 { 1. } else { 0.75 };
            let at = (d * a.cos(), 0.15 + d * a.sin());
            let dots: Vec<Point<Pixels>> = (0..16)
                .map(|i| {
                    let t = TAU * i as f32 / 16.;
                    level.map((at.0 + r * t.cos(), at.1 + r * t.sin()))
                })
                .collect();
            push(dots, paint);
        }
    }

    let fit = Fit::new(bounds, pose, paths.iter().flat_map(|(path, _)| path));
    if let Some((background, halo)) = cutout.filter(|(_, h)| *h > 0.) {
        let ring: Vec<_> = paths[0].0.iter().map(|p| fit.map(*p * (1. + halo / frame.r))).collect();
        draw(&ring, background);
    }
    for (mut path, color) in paths {
        for point in &mut path {
            *point = fit.map(*point);
        }
        draw(&path, color);
    }
    eyes(shape, color, pose, size, |points| {
        let points: Vec<_> = points.into_iter().map(|p| fit.map(body_point(p))).collect();
        draw(&points, tone.eye.opacity(pose.alpha));
    });
}

/// One transform for the silhouette, sparks, symbols and eyes. Include the
/// floor during a hop so centring a full-size body doesn't cancel its lift.
struct Fit {
    center: Point<Pixels>,
    scale: f32,
}

impl Fit {
    fn new<'a>(bounds: Bounds<Pixels>, pose: &Pose, points: impl Iterator<Item = &'a Point<Pixels>>) -> Self {
        let size = f32::from(bounds.size.width);
        let floor = if pose.y < -0.02 { radius(size) } else { 0. };
        let (mut l, mut t, mut r, mut b) = (0f32, 0f32, 0f32, floor);
        for p in points {
            let (x, y) = (f32::from(p.x), f32::from(p.y));
            (l, t, r, b) = (l.min(x), t.min(y), r.max(x), b.max(y));
        }
        let room = (size - 0.5).max(0.);
        let scale = (room / (r - l).max(b - t)).min(1.);
        let shift = |a: f32, b: f32| px(0f32.max(-room / 2. - a * scale).min(room / 2. - b * scale));
        Self { center: bounds.center() + point(shift(l, r), shift(t, b)), scale }
    }

    fn map(&self, point: Point<Pixels>) -> Point<Pixels> {
        self.center + point * self.scale
    }
}

/// Narrowest horizontal span across a lid's entire height. On each straight
/// edge the limiting x is at an endpoint or where it crosses the band. This
/// also covers the inward curves of Bloom and the sloping sides of Gem.
fn span(shape: Shape, top: f32, bottom: f32) -> (f32, f32) {
    let mut left = -1_f32;
    let mut right = 1_f32;
    let outline = shape.outline();
    let mut prev = outline[outline.len() - 1];
    for &(x, y) in outline {
        let (u, v) = prev;
        prev = (x, y);
        if y.max(v) < top || y.min(v) > bottom {
            continue;
        }
        let mut limit = |x: f32| {
            if x < 0. { left = left.max(x) } else { right = right.min(x) }
        };
        if (top..=bottom).contains(&y) {
            limit(x);
        }
        for edge in [top, bottom] {
            if (y > edge) != (v > edge) {
                limit(lerp(x, u, (edge - y) / (v - y)));
            }
        }
    }
    (left, right)
}

pub(super) fn eyes(shape: Shape, color: &str, pose: &Pose, size: f32, mut draw: impl FnMut(Vec<(f32, f32)>)) {
    let visible = (1. - 2. * pose.glyph_amt).max(0.);
    if visible <= 0.001 { return }
    let optical = 1. + 0.16 * ((44. - size) / 28.).clamp(0., 1.);
    let scale = pose.scale * optical * visible;
    let min = (1.4 / radius(size)).max(0.065) * visible;
    let (angle, dx, dy) = shape.gaze(color);
    let home = 1. - pose.focused;
    let (sin, cos) = (home * angle + pose.gaze_angle).sin_cos();
    let shift = pose.gx + home * dx;
    let cy = pose.gy + home * (dy + 0.05);
    let base = (0.254f32 / 0.81).asin();
    let mut pair = Vec::with_capacity(2);
    for (i, side) in [-1., 1.].into_iter().enumerate() {
        let (s, depth) = (pose.turn + base * side).sin_cos();
        if depth <= 0.001 { continue }
        let eye = Eye {
            w: 0.283 * scale * depth / base.cos(), h: 0.568 * scale, q: 2.45,
            open: pose.open[i], squint: pose.squint, slant: pose.slant, curve: pose.curve, side, min,
            flat: ((size - 160.) / 240.).clamp(0., 1.),
        };
        let mut points = eye.outline();
        for (x, y) in &mut points {
            let u = *x + 0.81 * s;
            (*x, *y) = (u * cos - *y * sin, cy + u * sin + *y * cos);
        }
        pair.push(points);
    }

    // Constrain both rotated lids as one so a glance never merges the eyes.
    // Use short strips of the real outline, including Pebble's inward curve.
    let margin = (0.65 / radius(size)).clamp(0.025, 0.09);
    let mut shrink = 1.;
    while shrink > 0.01 {
        let (mut lo, mut hi) = (-2f32, 2f32);
        for &(x, y) in pair.iter().flatten() {
            let (left, right) = shape.eye_span(y * shrink);
            lo = lo.max(left + margin - x * shrink);
            hi = hi.min(right - margin - x * shrink);
        }
        if lo <= hi {
            let offset = shift.clamp(lo, hi);
            for mut eye in pair {
                for (x, y) in &mut eye {
                    *x = *x * shrink + offset;
                    *y *= shrink;
                }
                draw(eye);
            }
            break;
        }
        shrink *= 0.96;
    }
}

impl Shape {
    fn eye_span(self, y: f32) -> (f32, f32) {
        use std::sync::OnceLock;
        const STRIPS: usize = 256;
        static SPANS: OnceLock<[Vec<(f32, f32)>; 8]> = OnceLock::new();
        let spans = SPANS.get_or_init(|| Shape::ALL.map(|shape| {
            let step = 2. / STRIPS as f32;
            (0..STRIPS).map(|i| {
                let y = i as f32 * step - 1.;
                span(shape, y, y + step)
            }).collect()
        }));
        spans[self as usize][(((y + 1.) * 0.5 * STRIPS as f32) as usize).min(STRIPS - 1)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bot::{Manner, Motion, State};

    fn inside(outline: &[(f32, f32)], (x, y): (f32, f32)) -> bool {
        let mut inside = false;
        let mut prev = *outline.last().unwrap();
        for &(u, v) in outline {
            if (prev.1 > y) != (v > y) && x < u + (prev.0 - u) * (y - v) / (prev.1 - v) {
                inside = !inside;
            }
            prev = (u, v);
        }
        inside
    }

    /// How a face this size can move: a small one both ways, since pointing at it wakes it.
    fn manners(size: f32) -> impl Iterator<Item = Manner> {
        [Manner::Calm, Manner::Lively].into_iter().skip(usize::from(Manner::at(size) == Manner::Lively))
    }

    #[test]
    fn resting_faces_fill_the_sidebar_slot() {
        for shape in Shape::ALL {
            let extent = shape.outline().iter().fold(0f32, |r, (x, y)| r.max(x.abs()).max(y.abs()));
            assert!((2. * radius(40.) * extent - 39.2).abs() < 0.01, "{shape:?}");
        }
    }

    #[test]
    fn every_gesture_fits_the_slot_including_sparks_and_symbols() {
        let tone = crate::Theme::new(crate::Appearance::Light).colors.art.bot;
        for size in [14., 16., 18., 22., 36., 40., 56., 96.] {
            let bounds = Bounds::new(point(px(12.), px(34.)), gpui::size(px(size), px(size)));
            for (shape, manner) in Shape::ALL.into_iter().flat_map(|shape| manners(size).map(move |manner| (shape, manner))) {
                let mut motion = Motion::new(42, "bright", manner);
                for &state in State::ALL {
                    motion.set_state(state);
                    for _ in 0..90 {
                        motion.step(1. / 24.);
                        let pose = motion.pose(size);
                        draw_bot(bounds, shape, "sky", &pose, None, &tone, |points, _| {
                            for point in points {
                                assert!(bounds.contains(point), "{shape:?} {size} {point:?} {pose:?}");
                            }
                        });
                    }
                }
            }
        }
    }

    #[test]
    fn both_eyes_stay_inside_every_body_even_when_a_turn_is_interrupted() {
        for shape in Shape::ALL {
            for size in [14., 16., 18., 22., 36., 40., 56., 96.] {
                let check = |pose: Pose| {
                    eyes(shape, if shape == Shape::Round { "indigo" } else { "sky" }, &pose, size, |eye| {
                        for point in eye {
                            assert!(inside(shape.outline(), point), "{shape:?} {size} {point:?} {pose:?}");
                        }
                    });
                };
                for (&from, manner) in State::ALL.iter().flat_map(|from| manners(size).map(move |manner| (from, manner))) {
                    // Include the complete celebration, the working turn and the
                    // transition from each settled state into every other state.
                    let mut motion = Motion::new(42, "bright", manner);
                    motion.set_state(from);
                    for _ in 0..180 {
                        motion.step(1. / 30.);
                        check(motion.pose(size));
                    }
                    for &to in State::ALL {
                        let mut m = motion.clone();
                        m.set_state(to);
                        for _ in 0..24 {
                            m.step(1. / 30.);
                            check(m.pose(size));
                        }
                        m.set_state(State::NeedsYou);
                        for _ in 0..8 {
                            m.step(1. / 30.);
                            check(m.pose(size));
                        }
                    }
                }
            }
        }
    }
}
