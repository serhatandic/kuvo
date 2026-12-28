//! How far a pixel is from an outline, for the materials with an edge of their own; and from an
//! eye's.

use std::f32::consts::TAU;

use crate::lanes::*;
use crate::scene::*;

const STEP: f32 = TAU / DIRECTIONS as f32;
/// Only this near the edge is the distance measured to the edge itself, so many directions to
/// either side.
const BAND: f32 = 0.35;
const SPAN: i32 = 13;

/// Full inside, nothing outside, soft over a pixel.
#[inline(always)]
pub fn coverage(distance: V, pixel: f32) -> V {
    let w = SOFT * pixel;
    1. - smoothstep(-w, w, distance)
}

#[inline(always)]
pub fn sq(x: V) -> V {
    x * x
}

/// The distance to the outline, under 0 inside.
#[inline(always)]
pub fn edge_distance(outline: &Outline, x: V, y: V) -> V {
    let index = atan2(y, x + 1e-8) * (1. / STEP);
    let mid = index.floor();
    let mids = mid.0.map(|m| m as i32);
    let r = length(x, y);
    let here = V(mids.map(|m| outline.at(m)));
    let next = V(mids.map(|m| outline.at(m + 1)));
    let delta = r - mix(here, next, index - mid);
    let near = delta.abs();
    if near.least() > BAND {
        return delta;
    }
    let (turn_sin, turn_cos) = STEP.sin_cos();
    let phase = (mid - SPAN as f32 - index) * STEP;
    let (mut ax, mut ay) = (phase.cos(), phase.sin());
    let first = V(mids.map(|m| outline.at(m - SPAN)));
    let (mut px, mut py) = (ax * first - r, ay * first);
    let mut nearest = delta * delta;
    for k in 1..=2 * SPAN + 1 {
        (ax, ay) = (ax * turn_cos - ay * turn_sin, ax * turn_sin + ay * turn_cos);
        let radius = V(mids.map(|m| outline.at(m - SPAN + k)));
        let (bx, by) = (ax * radius - r, ay * radius);
        let (ex, ey) = (bx - px, by - py);
        let t = (-(px * ex + py * ey) / (ex * ex + ey * ey).max(1e-12)).sat();
        nearest = nearest.min(sq(px + ex * t) + sq(py + ey * t));
        (px, py) = (bx, by);
    }
    near.gt(BAND).pick(delta, delta.sign() * nearest.sqrt())
}

/// An eye's outline, ready to measure to.
pub struct EyePath {
    /// Each side: where it starts, where it goes, and one over its length squared.
    sides: Vec<[f32; 5]>,
    pub middle: (f32, f32),
    pub half: (f32, f32),
}

impl EyePath {
    pub fn new(eye: &Eye) -> EyePath {
        let (mut l, mut t, mut r, mut b) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        let mut sides = Vec::with_capacity(eye.points.len());
        let mut a = *eye.points.last().expect("an eye has an outline");
        for &p in &eye.points {
            (l, t, r, b) = (l.min(p.0), t.min(p.1), r.max(p.0), b.max(p.1));
            let (ex, ey) = (p.0 - a.0, p.1 - a.1);
            // (A side of no length adds nothing: the next starts where it does.)
            if ex != 0. || ey != 0. {
                sides.push([a.0, a.1, ex, ey, 1. / (ex * ex + ey * ey).max(1e-12)]);
            }
            a = p;
        }
        EyePath { sides, middle: ((l + r) / 2., (t + b) / 2.), half: ((r - l) / 2., (b - t) / 2.) }
    }

    /// The distance to it, under 0 inside, and the way from its nearest point.
    #[inline(always)]
    pub fn distance(&self, x: V, y: V) -> (V, V, V) {
        let mut nearest = v(1e8);
        let (mut dx, mut dy) = (v(0.), v(0.));
        let mut inside = Mask([0; LANES]);
        for &[ax, ay, ex, ey, inverse] in &self.sides {
            let (qx, qy) = (x - ax, y - ay);
            let t = ((qx * ex + qy * ey) * inverse).sat();
            let (ox, oy) = (qx - ex * t, qy - ey * t);
            let squared = ox * ox + oy * oy;
            let closer = squared.lt(nearest);
            nearest = closer.pick(squared, nearest);
            dx = closer.pick(ox, dx);
            dy = closer.pick(oy, dy);
            if ey != 0. {
                let crosses = v(ay).gt(y).either(v(ay + ey).gt(y));
                inside = inside.either(crosses.both(qx.lt(qy * (ex / ey))));
            }
        }
        let distance = nearest.sqrt();
        let far = distance.gt(1e-6);
        let over = 1. / distance.max(1e-6);
        (inside.pick(-distance, distance), far.pick(dx * over, v(1.)), far.pick(dy * over, v(0.)))
    }
}

/// From the scene to the body: how a step of a pixel to the right and one down move on it.
#[derive(Clone, Copy)]
pub struct Local {
    x: f32,
    y: f32,
    pub right: (f32, f32),
    pub down: (f32, f32),
    pixel: f32,
}

impl Local {
    pub fn new(transform: Transform, pixel: f32) -> Local {
        let (sin, cos) = transform.roll.sin_cos();
        Local {
            x: transform.x,
            y: transform.y,
            right: (cos / transform.sx * pixel, -sin / transform.sy * pixel),
            down: (sin / transform.sx * pixel, cos / transform.sy * pixel),
            pixel,
        }
    }

    /// The body's own place at a place in the scene.
    #[inline(always)]
    pub fn of(&self, x: V, y: f32) -> (V, V) {
        let (x, y) = ((x - self.x) * (1. / self.pixel), (y - self.y) / self.pixel);
        (x * self.right.0 + y * self.down.0, x * self.right.1 + y * self.down.1)
    }
}

/// Where eight pixels from `x` on are in the scene.
#[inline(always)]
pub fn eight(picture: &Picture, x: usize) -> V {
    let first = picture.scene_x(x);
    V(std::array::from_fn(|i| first + i as f32 * picture.pixel))
}

/// Lays eight colours over the picture from `x` on, as far as `end`.
#[inline(always)]
pub fn lay(picture: &mut Picture, row: usize, x: usize, end: usize, color: V3, alpha: V) {
    if alpha.largest() <= 0. {
        return;
    }
    for i in 0..LANES.min(end - x) {
        picture.over(row * picture.width + x + i, [color[0].0[i], color[1].0[i], color[2].0[i], alpha.0[i]]);
    }
}

/// Fills an eye in one colour (the sticker's printed eyes).
pub fn fill_eye(picture: &mut Picture, transform: Transform, eye: &Eye, color: Rgb, margin: f32) {
    let path = EyePath::new(eye);
    let local = Local::new(transform, picture.pixel);
    let (xs, ys) = picture.covered(transform, path.middle, (path.half.0 + margin, path.half.1 + margin));
    for row in ys {
        let y = picture.scene_y(row);
        for x in xs.clone().step_by(LANES) {
            let (px, py) = local.of(eight(picture, x), y);
            let (edge, nx, ny) = path.distance(px, py);
            let pixel = length(nx * local.right.0 + ny * local.right.1, nx * local.down.0 + ny * local.down.1).max(1e-6);
            let w = SOFT * pixel;
            let mask = 1. - smoothstep(-w, w, edge);
            lay(picture, row, x, xs.end, v3(color).map(|c| c * mask), mask);
        }
    }
}
