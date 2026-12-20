//! Paints a bot in a pose: its body, its eyes (with their lids), and a symbol where the state has
//! one. Everything is filled paths; GPUI only clips to rectangles, so nothing here clips.

use std::f32::consts::{PI, TAU};

use gpui::{Background, Bounds, Hsla, PathBuilder, Pixels, Point, Window, linear_color_stop, linear_gradient, point, px};

use super::look::{Shape, paints};
use super::motion::{DOT_PERIOD, Pose};
use crate::theme::BotTone;

/// The body's radius in a square of `size` points: room is left above for a hop.
pub fn radius(size: f32) -> f32 {
    size * 0.42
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
    center: (f32, f32),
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
        let cx = f32::from(bounds.origin.x) + size / 2.;
        let cy = f32::from(bounds.origin.y) + size / 2. + size * 0.035;
        let sy = pose.sy.clamp(0.6, 1.4);
        Frame {
            center: (cx, cy),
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
        point(px(self.center.0 + x * self.r), px(self.center.1 + y * self.r))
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
}

const COLUMNS: usize = 36;

impl Eye {
    /// The eye's outline about its centre: along the top lid, back along the bottom one. Each
    /// column is cut by a straight upper lid (slanted per state) and a curved lower lid, and a
    /// shutting eye closes along its own lids.
    fn outline(&self) -> Vec<(f32, f32)> {
        let h = self.h * self.open.max(1.);
        let shut = (1. - self.open).clamp(0., 1.);
        let columns: Vec<(f32, f32, f32)> = (0..=COLUMNS)
            .map(|i| {
                let u = -1. + 2. * i as f32 / COLUMNS as f32;
                let half = h / 2. * (1. - u.abs().powf(self.q)).max(0.).powf(1. / self.q);
                let meet = h * (0.1 + 0.3 * self.curve * (1. - u * u));
                let top_lid = lerp(-h / 2., meet, shut) + self.slant * 0.34 * h * (self.side * u);
                let bottom_lid = lerp(h / 2. - self.squint * h * (0.64 - 0.3 * u * u), meet, shut);
                let mut top = (-half).max(top_lid);
                let mut bottom = half.min(bottom_lid);
                let thin = self.min * (1. - u * u).max(0.).powf(0.35);
                if bottom - top < thin {
                    let mid = if shut > 0.5 { meet.clamp(-half.max(thin), half.max(thin)) } else { (top + bottom) / 2. };
                    top = mid - thin / 2.;
                    bottom = mid + thin / 2.;
                }
                (u * self.w / 2., top, bottom)
            })
            .collect();
        let mut points: Vec<(f32, f32)> = columns.iter().map(|&(x, t, _)| (x, t)).collect();
        points.extend(columns.iter().rev().map(|&(x, _, b)| (x, b)));
        points
    }
}

/// Paints a bot of `shape` and `color` (the box's names) in `pose`, filling a square `bounds`.
pub fn paint_bot(bounds: Bounds<Pixels>, shape: Shape, color: &str, pose: &Pose, tone: &BotTone, window: &mut Window) {
    paint_in_frame(bounds, shape, color, pose, tone, Frame::new(bounds, pose), window);
}

/// Paint a resting profile avatar without the motion clearance used elsewhere.
/// The silhouette retains its proportions within the square.
pub fn paint_profile_bot(bounds: Bounds<Pixels>, shape: Shape, color: &str, pose: &Pose, tone: &BotTone, window: &mut Window) {
    let (left, top, right, bottom) = shape.outline().iter().copied().fold(
        (0f32, 0f32, 0f32, 0f32),
        |(left, top, right, bottom), (x, y)| (left.min(x), top.min(y), right.max(x), bottom.max(y)),
    );
    let scale = f32::from(bounds.size.width) / (right - left).max(bottom - top);
    let frame = Frame {
        center: (f32::from(bounds.left()) - left * scale, f32::from(bounds.top()) - top * scale),
        r: scale,
        ..Frame::new(bounds, pose)
    };
    paint_in_frame(bounds, shape, color, pose, tone, frame, window);
}

/// Paint a resting profile avatar centered inside `bounds`, optionally painting an expanded
/// silhouette halo in `cutout` behind the body so overlapping bots separate cleanly in their
/// exact shape.
pub fn paint_profile_bot_cutout(bounds: Bounds<Pixels>, shape: Shape, color: &str, pose: &Pose, cutout: Option<(Hsla, f32)>, tone: &BotTone, window: &mut Window) {
    let (left, top, right, bottom) = shape.outline().iter().copied().fold(
        (0f32, 0f32, 0f32, 0f32),
        |(left, top, right, bottom), (x, y)| (left.min(x), top.min(y), right.max(x), bottom.max(y)),
    );
    let span = (right - left).max(bottom - top);
    let scale = f32::from(bounds.size.width) / span;
    let cx = f32::from(bounds.left()) + f32::from(bounds.size.width) / 2. - (left + right) / 2. * scale;
    let cy = f32::from(bounds.top()) + f32::from(bounds.size.height) / 2. - (top + bottom) / 2. * scale;
    let frame = Frame {
        center: (cx, cy),
        r: scale,
        ..Frame::new(bounds, pose)
    };
    if let Some((bg, halo)) = cutout
        && halo > 0.
        && scale > 0.
    {
        let expand = 1. + halo / (scale * (span / 2.).max(0.5));
        let ring: Vec<Point<Pixels>> = shape.outline().iter().map(|&(x, y)| frame.map((x * expand, y * expand))).collect();
        fill(window, &ring, bg);
    }
    paint_in_frame(bounds, shape, color, pose, tone, frame, window);
}

fn paint_in_frame(bounds: Bounds<Pixels>, shape: Shape, color: &str, pose: &Pose, tone: &BotTone, frame: Frame, window: &mut Window) {
    let size = f32::from(bounds.size.width);
    let p = paints(color, tone, pose.color, pose.alpha);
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
    fill(window, &body, linear_gradient(180., linear_color_stop(p.body_top.opacity(fade), 0.), linear_color_stop(p.body_bottom.opacity(fade), 1.)));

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
            fill(window, &points, p.body_top.opacity(grow * opacity));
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
        fill(window, &stem, p.body_top.opacity(grow));
    }

    // Done's sparks: a fan of small dots thrown up off the body, shrinking as they go.
    if pose.burst > 0. {
        let level = Frame { spin: (0., 1.), lean: (0., 1.), ..frame };
        let b = pose.burst;
        let out = 1. - (1. - b) * (1. - b);
        for k in 0..7 {
            let a = -PI / 2. + (k as f32 - 3.) * 0.42;
            let d = 1.04 + 0.6 * out * pose.reach;
            let r = 0.085 * (b * 12.).min(1.) * (1. - b).powf(0.7) * if k % 2 == 0 { 1. } else { 0.75 };
            let at = (d * a.cos(), 0.15 + d * a.sin());
            let dots: Vec<Point<Pixels>> = (0..16)
                .map(|i| {
                    let t = TAU * i as f32 / 16.;
                    level.map((at.0 + r * t.cos(), at.1 + r * t.sin()))
                })
                .collect();
            fill(window, &dots, if k % 2 == 0 { p.body_top } else { p.body_bottom });
        }
    }

    eyes(shape, pose, size, |points| {
        let points: Vec<_> = points.into_iter().map(body_point).collect();
        fill(window, &points, p.eye);
    });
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

fn eyes(shape: Shape, pose: &Pose, size: f32, mut draw: impl FnMut(Vec<(f32, f32)>)) {
    let visible = (1. - 2. * pose.glyph_amt).max(0.);
    if visible <= 0.001 { return }
    let optical = 1. + 0.3 * ((44. - size) / 28.).clamp(0., 1.);
    let scale = pose.scale * optical * visible;
    let cy = shape.eye_height() + pose.gy;
    let min = (1.15 / radius(size)).max(0.04) * visible;
    let half = 0.185 * scale * pose.open[0].max(pose.open[1]).max(1.) + min * 0.5;
    let (left, right) = span(shape, cy - half, cy + half);
    let margin = (0.65 / radius(size)).clamp(0.025, 0.09);
    let radius = (right - left) * 0.5 - margin;
    let base = (0.33 / radius).min(1.).asin();
    for (i, side) in [-1., 1.].into_iter().enumerate() {
        // Project the eye around the head. It narrows edge-on, then passes behind it.
        let (s, depth) = (pose.turn + base * side).sin_cos();
        if depth <= 0.001 { continue }
        let w = 0.25 * scale * depth / base.cos().max(0.5);
        let eye = Eye { w, h: 0.37 * scale, q: 2., open: pose.open[i], squint: pose.squint,
            slant: pose.slant, curve: pose.curve, side, min };
        let inset = margin + w * 0.5;
        let cx = (radius * s + pose.gx).clamp(left + inset, right - inset);
        draw(eye.outline().into_iter().map(|(x, y)| (cx + x, cy + y)).collect());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bot::{Motion, State};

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

    #[test]
    fn both_eyes_stay_inside_every_body_even_when_a_turn_is_interrupted() {
        for shape in Shape::ALL {
            for size in [16., 22., 28., 64.] {
                let check = |pose: Pose| {
                    eyes(shape, &pose, size, |eye| {
                        for point in eye {
                            assert!(inside(shape.outline(), point), "{shape:?} {size} {point:?} {pose:?}");
                        }
                    });
                };
                for &from in State::ALL {
                    // Include the complete celebration, the working turn and the
                    // transition from each settled state into every other state.
                    let mut motion = Motion::new(42, "bright");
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
