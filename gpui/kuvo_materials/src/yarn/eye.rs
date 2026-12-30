//! An eye: a small piece wound of the same yarn. It's pressed flat between its lids as they close;
//! shut, it's one strand along its middle.

use super::ball::Ball;
use super::dye::Dye;
use super::wool::{FINE, REACH, yarn};
use super::{LIT, Light};
use crate::distance::{EyePath, Local, eight, lay};
use crate::lanes::*;
use crate::scene::*;

/// How many times as high as it's wide an open one is.
pub const HIGH: f32 = 1.93;
/// How much higher than its lids are apart it's wound: they're a little squarer than it.
const TALLER: f32 = 1.06;
/// Half a strand this many pixels wide begins to show, and at the second does: an eye with finer ones
/// is cut exactly as its lids are, plain, and has a calm patch of the body around it, not a shade.
const SHOWS: (f32, f32) = (1.2, 2.2);
/// How high an eye is, in strands, where one strand has taken over, and where it begins to.
const SHUT: (f32, f32) = (1.15, 2.);
/// How thick that strand is, of one of the others.
const LAST: f32 = 0.84;
/// How far a lid bows into the eye, of half its width, where a strand begins to lie along it (under a
/// smile), and where it does.
const BOWED: (f32, f32) = (0.1, 0.35);
/// How far a strand stands out over its lids, in half strands.
const SPILLS: f32 = 0.7;
/// The shade it throws on the body: how dark, and how far it reaches toward the light and away from
/// it, in radii.
const SHADE: f32 = 0.42;
const REACHES: (f32, f32) = (0.05, 0.1);
/// The calm patch: how light, how much of it there is, and how many pixels wide.
const CALM: f32 = 0.82;
const CALM_ON_BLACK: f32 = 0.22;
const PATCH: (f32, f32) = (0.7, 2.);
/// How much of its light a plain one has: the darker, the clearer (a white one is lighter).
const PLAIN: f32 = 0.6;
/// A plain one this low, in pixels, is thickened by so many above and below, up to one that's high
/// enough: a closed one would be lost among the strands.
const LOW: (f32, f32) = (1.6, 3.6);
const THICKER: f32 = 0.3;

const COLUMNS: usize = 24;

/// The place between an eye's lids: along its width and down from its own middle, in pixels.
struct Lids {
    upper: Vec<(f32, f32)>,
    lower: Vec<(f32, f32)>,
    /// Half its width, and half of the most its lids are apart.
    half: (f32, f32),
    /// The middle between them in each column from the left, and half of how far they're apart.
    between: [(f32, f32); COLUMNS + 1],
}

impl Lids {
    /// (`r`: a radius, in pixels.)
    fn new(eye: &Eye, r: f32) -> Lids {
        let [a, b, c, d] = eye.basis.map(|part| part * r);
        // (Its points go from the middle of the upper lid all the way around.)
        let (count, lid) = (eye.points.len(), eye.points.len() / 2);
        let at = |i: usize| {
            let (x, y) = eye.points[(i + 2 * count - lid / 2) % count];
            ((x - eye.x) * a + (y - eye.y) * b, (x - eye.x) * c + (y - eye.y) * d)
        };
        let (upper, lower): (Vec<_>, Vec<_>) = (0..lid).map(|i| (at(i), at(2 * lid - 1 - i))).unzip();
        let half = eye.width / 2. * r;
        let on = |points: &[(f32, f32)], x: f32| {
            let next = points.iter().position(|p| p.0 >= x).unwrap_or(lid - 1).max(1);
            let ((x0, y0), (x1, y1)) = (points[next - 1], points[next]);
            lerp(y0, y1, clamp01((x - x0) / (x1 - x0).max(1e-6)))
        };
        let between = std::array::from_fn(|i| {
            let x = (i as f32 / COLUMNS as f32 * 2. - 1.) * half;
            let (top, bottom) = (on(&upper, x), on(&lower, x));
            ((top + bottom) / 2., ((bottom - top) / 2.).max(1e-3))
        });
        let high = between.iter().fold(0f32, |most, (_, half)| most.max(*half));
        Lids { upper, lower, half: (half, high), between }
    }

    /// The middle between the lids at `x` (half its width at 1), and half of how far they're apart.
    #[inline(always)]
    fn between(&self, x: f32) -> (f32, f32) {
        let at = clamp01((x + 1.) / 2.) * COLUMNS as f32;
        let i = (at as usize).min(COLUMNS - 1);
        let ((a, b), (c, d), t) = (self.between[i], self.between[i + 1], at - i as f32);
        (lerp(a, c, t), lerp(b, d, t))
    }

    /// Its outline, of as many points as its pixels need.
    fn path(&self, eye: &Eye) -> EyePath {
        let every = (self.upper.len() as f32 / (0.5 * (self.half.0 + self.half.1)).max(9.)).round().max(1.) as usize;
        let last = self.upper.len() - 1;
        let some = |points: &[(f32, f32)]| (0..last).step_by(every).chain([last]).map(|i| points[i]).collect::<Vec<_>>();
        let mut points = some(&self.upper);
        points.extend(some(&self.lower).into_iter().rev());
        EyePath::new(&Eye { points, ..*eye })
    }
}

/// A single strand on an eye, along a line from one of its ends to the other.
struct Line {
    /// Each side: where it starts, where it goes, one over its length, and how far along that is.
    sides: [[f32; 6]; Line::SIDES],
    /// Half its width, how much of it there is, and where on the yarn it starts.
    half: f32,
    much: f32,
    from: f32,
}

impl Line {
    const SIDES: usize = 12;

    /// Along `at` (of the middle between the lids and half of how far they're apart), its ends so many
    /// of its half widths short of the eye's.
    fn new(lids: &Lids, at: impl Fn(f32, f32) -> f32, half: f32, ends: f32, much: f32, from: f32) -> Line {
        let end = (1. - ends * half / lids.half.0).max(0.2);
        let place = |i: usize| {
            let x = (i as f32 / Line::SIDES as f32 * 2. - 1.) * end;
            let (middle, half) = lids.between(x.clamp(-0.97, 0.97));
            (x * lids.half.0, at(middle, half))
        };
        let mut start = 0.;
        let sides = std::array::from_fn(|i| {
            let ((x, y), (to_x, to_y)) = (place(i), place(i + 1));
            let long = (to_x - x).hypot(to_y - y).max(1e-3);
            start += long;
            [x, y, to_x - x, to_y - y, 1. / long, start - long]
        });
        Line { sides, half, much, from }
    }

    /// How far a place is from its middle (under 0 above it), and how far along it, in half widths.
    #[inline(always)]
    fn near(&self, x: V, y: V) -> (V, V) {
        let (mut nearest, mut along, mut over) = (v(1e9), v(0.), v(0.));
        for &[ax, ay, ex, ey, short, start] in &self.sides {
            let (qx, qy) = (x - ax, y - ay);
            let t = ((qx * ex + qy * ey) * (short * short)).sat();
            let (ox, oy) = (qx - t * ex, qy - t * ey);
            let squared = ox * ox + oy * oy;
            let closer = squared.lt(nearest);
            nearest = closer.pick(squared, nearest);
            along = closer.pick(start + t * (1. / short), along);
            over = closer.pick(ex * oy - ey * ox, over);
        }
        let far = nearest.sqrt() * (1. / self.half);
        (over.lt(0.).pick(-far, far), along * (1. / self.half))
    }
}

pub fn draw(picture: &mut Picture, figure: &Figure, eye: &Eye, which: usize, piece: &Ball) {
    let transform = figure.transform;
    let r = (transform.sx * transform.sy).sqrt() / picture.pixel;
    let lids = Lids::new(eye, r);
    let (wide, high) = lids.half;
    let (path, local) = (lids.path(eye), Local::new(transform, picture.pixel));
    // Half a strand, in pixels.
    let strand = FINE / piece.radius.0 * wide;
    let shows = ease(strand, SHOWS.0, SHOWS.1);
    let open = ease(high / strand, SHUT.0, SHUT.1);
    let low = (1. - ease(2. * high, LOW.0, LOW.1)) * (1. - shows);
    let thicker = THICKER * low;
    // One strand along its middle once it's low, and one along a lid that's bowed into it.
    let start = 2. + 7. * which as f32;
    let last = (open < 1.).then(|| {
        let half = lerp((strand * 1.05).min(high), strand * LAST, shows);
        Line::new(&lids, |middle, _| middle, half, 0.55, 1. - open, start)
    });
    let hems = [1., -1.].map(|side| {
        let lid = |x: f32| {
            let (middle, half) = lids.between(x);
            side * middle + half
        };
        let much = open * ease(((lid(-0.75) + lid(0.75)) / 2. - lid(0.)) / wide, BOWED.0, BOWED.1);
        (much > 0.).then(|| Line::new(&lids, |middle, half| middle + side * (half - 0.95 * strand).max(0.), strand, 0.8, much, start + 5.))
    });
    let wool = &yarn().levels;
    let pale = figure.ink.into_iter().fold(0., f32::max) > 0.5;
    let bright = lerp(PLAIN, 1., shows) * (1. - 0.7 * low);
    let (dye, calm) = (Dye::ink(figure.ink), Dye::new(figure.body, figure.edge).lit(v(if pale { CALM_ON_BLACK } else { CALM })));
    // The light and the body as they are from the eye.
    let [a, b, c, d] = eye.basis;
    let on_body = Light::new(transform.roll);
    let light = Light(on_body.0 * a + on_body.1 * b, on_body.0 * c + on_body.1 * d);
    let flat = 0.5 / light.0.hypot(light.1);
    // How much of the piece a pixel takes in, across and down.
    let takes = (piece.radius.0 / wide, piece.radius.1 / (high * TALLER));
    let level = piece.levels.level(takes.0);
    let room = (REACHES.1 * r * shows).max(PATCH.1 + 1.);
    let tall = lids.upper.iter().chain(&lids.lower).fold(0f32, |most, p| most.max(p.1.abs()));
    let half = (((a * wide).abs() + (c * tall).abs() + room) / r, ((b * wide).abs() + (d * tall).abs() + room) / r);
    let (xs, ys) = picture.covered(transform, (eye.x, eye.y), half);
    for row in ys {
        let sy = picture.scene_y(row);
        for x in xs.clone().step_by(LANES) {
            let (px, py) = local.of(eight(picture, x), sy);
            let (px, py) = ((px - eye.x) * r, (py - eye.y) * r);
            let (x_, y_) = (px * a + py * b, px * c + py * d);
            // (Past its corners.)
            if (x_.abs() - wide).max(y_.abs() - tall).least() > room {
                continue;
            }
            let (edge, nx, ny) = path.distance(x_, y_);
            // (No longer than it was, or the two would meet.)
            let far = if thicker > 0. { (edge - thicker).max(x_.abs() - wide) } else { edge };
            if far.least() > room {
                continue;
            }
            let (mut covers, mut shine, mut out) = (v(0.), v(0.), far);
            if open > 0. && far.least() < 0.5 + SPILLS * strand {
                let across = x_ * (1. / wide);
                let middle = V(across.0.map(|x| lids.between(x).0));
                let at = (across, (y_ - middle) * (1. / (high * TALLER)));
                let seen = piece.levels.at(level, piece.place(at.0, at.1), v(takes.0), v(takes.1));
                shine = light.on(&seen, at).sat();
                let wound = seen.covered * (0.5 - far + SPILLS * strand).sat() * ease(high / strand, 0.75, 1.3);
                covers = mix((0.5 - far).sat(), wound, shows);
            }
            for (line, on_lid) in last.iter().map(|line| (line, false)).chain(hems.iter().flatten().map(|line| (line, true))) {
                let (side, along) = line.near(x_, y_);
                let (off, beyond) = (side.abs(), (side.abs() - 1.) * line.half);
                if !on_lid {
                    out = mix(far, mix(beyond.min(far), far, open), shows);
                }
                let near = 1. - ((off - 0.85) * (1. / 1.3)).sat();
                shine *= 1. - 0.55 * line.much * near * (0.5 + 0.5 * near);
                let takes = FINE / line.half;
                let seen = wool.at(wool.level(takes), ((along + line.from) * FINE, (side + REACH) * FINE), v(takes), v(takes));
                let cut = if on_lid { far.max(beyond) } else { far };
                let much = mix((0.5 - cut).sat(), seen.covered, shows) * line.much;
                let lit = (seen.light * LIT * light.on_wool(&seen)).sat();
                let both = much + covers * (1. - much);
                shine = mix(shine, lit, much / both.max(1e-6));
                covers = both;
            }
            // Under it the shade it throws, farther away from the light; or the calm patch.
            let away = 0.5 - (nx * light.0 + ny * light.1) * flat;
            let reach = (mix(REACHES.0, REACHES.1, away) * r).max(1.5);
            let near = 1. - (out.max(0.) / reach).sat();
            let shade = near * (0.25 + 0.75 * near) * mix(0.5, 1., away) * (SHADE * shows);
            let patch = (1. - ((far - 0.5) * (1. / PATCH.1)).sat()) * (PATCH.0 * (1. - shows));
            let shine = if pale { 1. - (1. - shine) * bright } else { shine * bright };
            let (ink, left) = (dye.lit(shine), (1. - shade) * (1. - covers));
            let color = std::array::from_fn(|i| calm[i] * patch * left + ink[i] * covers);
            lay(picture, row, x, xs.end, color, 1. - (1. - patch) * left);
        }
    }
}
