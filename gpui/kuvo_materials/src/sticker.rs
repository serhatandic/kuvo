//! A sticker: a print on holographic foil, cut from white stock, one corner lifting.

use std::f32::consts::TAU;

use crate::distance::{EyePath, Local, coverage, edge_distance, eight, fill_eye, lay};
use crate::lanes::*;
use crate::scene::*;

/// The print within the outline, leaving room for its white edge.
const BODY: f32 = 0.923;
const PAPER: f32 = 0.103;
/// The colour it's printed in.
const INK: Rgb = [0.102, 0.073, 0.195];
/// The corner that lifts: which way it is, how much of it, how much that sways and how fast, and
/// how far it stays from the eyes.
const CORNER: f32 = 35.;
const DEPTH: f32 = 0.185;
const SWAY: f32 = 0.012;
const SWAYS: f32 = 1.6;
const CLEAR: f32 = 0.09;
/// Room for its shadow.
const ROOM: f32 = 0.28;

const WHITE: Rgb = [1., 0.997, 1.];
const WHITE_EDGE: Rgb = [0.785, 0.765, 0.863];
const SHADOW: Rgb = [0.11, 0.063, 0.235];
const PEARL: Rgb = [0.81, 0.78, 1.];
/// The foil's colours, and where each has taken over from the one before.
const FOIL: [(Rgb, f32, f32); 6] = [
    ([1., 0.53, 0.77], 0., 0.),
    ([0.78, 0.68, 1.], 0.015, 0.32),
    ([0.53, 0.84, 1.], 0.23, 0.51),
    ([0.51, 1., 0.87], 0.43, 0.69),
    ([1., 0.90, 0.63], 0.615, 0.86),
    ([1., 0.62, 0.75], 0.78, 1.),
];
/// The printed stars: the direction in degrees, how far out, how large, and when each is brightest.
const STARS: [[f32; 4]; 3] = [[219., 0.713, 0.093, 0.], [235., 0.759, 0.041, 1.], [111., 0.7, 0.072, 2.]];
const DOTS: f32 = 0.05;
/// The gloss: where each streak is, how wide and how bright.
const GLOSS: [[f32; 3]; 4] = [[0., 0.037, 0.81], [-0.147, 0.101, 0.64], [0.54, 0.019, 0.38], [0.66, 0.17, 0.47]];

fn step(from: f32, to: f32, x: f32) -> f32 {
    let t = clamp01((x - from) / (to - from));
    t * t * (3. - 2. * t)
}

fn blend(a: Rgb, b: Rgb, t: f32) -> Rgb {
    std::array::from_fn(|i| lerp(a[i], b[i], t))
}

#[inline(always)]
fn bell(x: V, width: f32) -> V {
    let t = x * (1. / width);
    (-(t * t)).exp()
}

/// How the foil's colours take the body's: a silver for one with none, a dye for the others.
struct Print {
    silver: f32,
    ink: f32,
    tone: f32,
    /// The colour's grey, what's left of it, and that turned a quarter about the greys.
    neutral: f32,
    along: Rgb,
    aside: Rgb,
    strength: f32,
    dyed: f32,
    /// How much of the foil's own colours play over it.
    foil: f32,
    /// How much of it is white, or white fading as nothing reaches it: mother-of-pearl, not a silver,
    /// and how bright.
    pearl: f32,
    bright: f32,
    /// How much of it is black: the foil shows as on a dark sheet.
    dark: f32,
    faded: f32,
    color: Rgb,
}

impl Print {
    /// `whole`: how much of the body's own colour it has to keep (0 to 1).
    fn new(color: Rgb, whole: f32) -> Print {
        let [r, g, b] = color;
        let (low, high) = (r.min(g).min(b), r.max(g).max(b));
        let (spread, value) = (high - low, (high + low) * 0.5);
        let silver = step(0., 0.32, value.min(1. - value));
        let pivot = lerp(value.clamp(0.46, 0.59), 0.525, step(0., 0.035, spread));
        let tone = ((value - pivot) * 0.54).min(0.05);
        let neutral = (r + g + b) / 3.;
        const AXIS: f32 = 0.577_350_26;
        Print {
            silver,
            ink: value * 0.14,
            tone: (1. - whole) * tone * if tone < 0. { step(0., 0.12, value) } else { silver },
            neutral,
            along: color.map(|c| c - neutral),
            aside: [AXIS * (b - g), AXIS * (r - b), AXIS * (g - r)],
            strength: lerp(lerp(0.595, 0.812, spread), 0.98, whole),
            dyed: lerp(step(0., 0.16, spread), 1., whole),
            foil: 1. - whole,
            pearl: step(0.7, 0.8, low) * (1. - step(0.05, 0.09, spread)),
            bright: step(0.6, 0.9, low),
            dark: blackness(color),
            faded: faded(color),
            color,
        }
    }

    #[inline(always)]
    fn at(&self, t: V) -> V3 {
        let mut foil = v3(FOIL[0].0);
        for (color, from, to) in &FOIL[1..] {
            foil = mix3(foil, v3(*color), smoothstep(*from, *to, t));
        }
        let turn = (t - 0.5) * (1.12 * lerp(0.3, 1., self.foil));
        let (sin, cos) = (turn.sin(), turn.cos());
        let strength = self.strength + 0.062 * self.foil * (t * TAU).cos();
        std::array::from_fn(|i| {
            let silver = [0.69, 0.72, 0.79][i];
            let metal = mix(mix(foil[i], WHITE[i], self.ink), mix(silver, foil[i], 0.32), self.silver) + self.tone;
            let metal = mix(metal, mix(WHITE[i] * lerp(0.7, 1., self.bright), foil[i], 0.26 * self.bright), self.pearl);
            let shine = foil[i] * foil[i];
            let metal = mix(metal, mix(shine * 0.2 + 0.03, shine * 0.09 + self.color[i] * 0.85, self.faded), self.dark);
            let pigment = (self.neutral + cos * self.along[i] + sin * self.aside[i]).sat();
            let dye = mix(mix(WHITE[i], pigment, strength), foil[i], 0.074 * self.foil);
            mix(metal, dye, self.dyed * (1. - self.dark * self.foil))
        })
    }
}

/// The line the corner lifts along: the way it faces, and how far out it is.
fn crease(figure: &Figure) -> (f32, f32, f32) {
    let angle = CORNER.to_radians();
    let (ny, nx) = angle.sin_cos();
    let reach = (0..DIRECTIONS).fold(0f32, |reach, i| reach.max(figure.outline.0[i] * (i as f32 * TAU / DIRECTIONS as f32 - angle).cos()));
    let face = figure.eyes.iter().flat_map(|eye| &eye.points).fold(0f32, |face, p| face.max(p.0 * nx + p.1 * ny));
    let edge = reach + PAPER;
    let depth = DEPTH + SWAY * (figure.clock * SWAYS + figure.transform.roll).sin();
    // (A symbol lies flat: the corner would take half of it.)
    (nx, ny, (edge - depth).max((edge + face + CLEAR) / 2.) + 2. * DEPTH * figure.symbol)
}

struct Star {
    x: f32,
    y: f32,
    r: f32,
    /// How well it can be seen at this size.
    shown: f32,
}

pub fn body(picture: &mut Picture, figure: &Figure) {
    let transform = figure.transform.scaled(BODY);
    let pixel = transform.local(picture.pixel);
    let local = Local::new(transform, picture.pixel);
    let outline = figure.outline;
    let reach = outline.reach() + ROOM + EDGE_ROOM * pixel;
    let (xs, ys) = picture.covered(transform, (0., 0.), (reach, reach));

    let print = Print::new(figure.body, figure.symbol);
    let clock = figure.clock;
    let (nx, ny, fold) = crease(figure);
    let stars = STARS.map(|[degrees, far, r, phase]| {
        let angle = degrees.to_radians();
        let far = far * outline.at((angle / TAU * DIRECTIONS as f32).round() as i32);
        let r = r * (1. + 0.075 * (2.15 * clock + phase).sin());
        Star { x: angle.cos() * far, y: angle.sin() * far, r, shown: step(1.5, 4., r / pixel) }
    });
    let eyes: Vec<(EyePath, f32, f32, f32)> = figure
        .eyes
        .iter()
        .map(|eye| {
            let far = eye.points.iter().fold(0f32, |far, p| far.max((p.0 - eye.x).hypot(p.1 - eye.y)));
            (EyePath::new(eye), eye.x, eye.y, far)
        })
        .collect();
    let gap = 0.015f32.max(0.75 * pixel);
    let glint = (clock * 1.08).sin();
    let roll = transform.roll;
    let line = 0.027f32.max((PAPER * 0.5).min(pixel * 0.64));
    let line = lerp(line, line.max(PAPER.min(pixel * 0.9)), figure.symbol);
    let gloss = lerp(1., 0.25, figure.symbol);
    let cast = (0.008, 0.045);
    let dots_fine = pixel / DOTS;
    let dots_shown = 1. - step(0.19, 0.5, dots_fine);
    let back = blend(PEARL, figure.body.map(|c| clamp01(c + 0.32)), 0.19);

    for row in ys {
        let sy = picture.scene_y(row);
        for x in xs.clone().step_by(LANES) {
            let (px, py) = local.of(eight(picture, x), sy);
            let edge = edge_distance(outline, px, py);
            let crease = px * nx + py * ny - fold;
            let cut = (edge - PAPER).max(crease);
            if cut.least() > 0.095 + 0.0458 {
                continue;
            }

            let mut shadow = v(0.);
            let near = cut.gt(-pixel).both(cut.lt(0.095 + 0.045_705_58));
            if near.any() {
                let under = (edge_distance(outline, px - cast.0, py - cast.1) - PAPER).max(crease - (cast.0 * nx + cast.1 * ny));
                shadow = (0.23 * (1. - smoothstep(-0.095, 0.095, under)) + 0.28 * (1. - smoothstep(0., 0.034, cut))).and(near);
            }

            let mut color = mix3(v3(WHITE_EDGE), v3(WHITE), smoothstep(0., 0.012, PAPER - edge));
            let printed = coverage(edge - line, pixel);
            if printed.largest() > 0. {
                // The foil, its dots, and the light along it.
                let mut foil = print.at(px * 0.39 + py * 0.29 + (0.5 - 0.095 * glint - 0.43 * roll));
                if dots_shown > 0. {
                    let amount = smoothstep(0.09, 0.79, px * 0.31 + py * 0.95);
                    let (u, w) = (px * (1. / DOTS), py * (1. / DOTS));
                    let line = w.floor();
                    let u = u + 0.5 * (line - 2. * (line * 0.5).floor());
                    let d = length(u.fract() - 0.5, w - line - 0.5);
                    let soft = dots_fine * SOFT;
                    let dots = 1. - smoothstep(-soft, soft, d - amount * 0.28);
                    foil = mix3(foil, v3(INK), dots * amount * (dots_shown * 0.19));
                }
                let shine = px * 0.92 + py * 0.39 + (0.42 - 0.54 * glint - 1.35 * roll);
                let mut streaks = v(0.);
                for [at, wide, bright] in GLOSS {
                    streaks += bell(shine - at, wide) * bright;
                }
                foil = mix3(foil, v3(WHITE), gloss * (0.49 * streaks + 0.5 * bell(edge + 0.018, 0.018)));
                let mut around_eyes = None;
                for star in &stars {
                    let (qx, qy) = ((px - star.x).abs(), (py - star.y).abs() * (1. / 1.18));
                    if star.shown <= 0. || qx.max(qy).least() > star.r + 0.011 + pixel {
                        continue;
                    }
                    let c = star.r * 1.35;
                    let (tx, ty) = (qx.max(qy) - star.r, qx.min(qy));
                    let tip = (tx * c).gt(ty * (c - star.r));
                    let d = tip.pick(length(tx, ty), length(v(c - star.r), v(c)) - length(qx - c, qy - c));
                    let stroke = coverage(d - 0.011, pixel);
                    if stroke.largest() <= 0. {
                        continue;
                    }
                    let clear = *around_eyes.get_or_insert_with(|| {
                        let reach = gap + SOFT * pixel;
                        let mut nearest = v(reach * reach);
                        for (path, ex, ey, far) in &eyes {
                            let there = length(px - *ex, py - *ey).lt(far + reach);
                            if there.any() {
                                let (d, ..) = path.distance(px, py);
                                nearest = there.pick(nearest.min(d * d), nearest);
                            }
                        }
                        1. - coverage(nearest.sqrt() - gap, pixel)
                    });
                    let star_color = mix3(mix3(foil, v3(INK), stroke), v3(WHITE), coverage(d, pixel));
                    foil = mix3(foil, star_color, clear * star.shown);
                }
                color = mix3(color, mix3(v3(INK), foil, coverage(edge, pixel)), printed);
            }

            // The lifted corner: its back, as far as the sheet reaches when folded over the line.
            let lifted = crease.gt(-0.36).both(crease.lt(pixel));
            if lifted.any() {
                let edge = edge_distance(outline, px - crease * (2. * nx), py - crease * (2. * ny)) - PAPER;
                let shade = 0.46 * (1. - smoothstep(-0.06, 0.106, edge));
                let mut paper = mix3(v3(back), v3(WHITE), smoothstep(0., 0.089, -crease));
                paper = mix3(paper, v3(SHADOW), 0.28 * bell(crease, 0.032));
                paper = mix3(paper, v3(PEARL), 0.66 * bell(edge + 0.032, 0.032));
                paper = mix3(paper, v3(WHITE), 0.68 * bell(edge, 0.009));
                let folded = mix3(mix3(color, v3(SHADOW), shade), paper, coverage(edge, pixel));
                color = std::array::from_fn(|i| lifted.pick(folded[i], color[i]));
            }

            let lip = cut - 0.014 * smoothstep(0., 1., py);
            let alpha = coverage(lip, pixel);
            color = mix3(v3(WHITE_EDGE), color, coverage(cut, pixel));
            let shade = (1. - alpha) * shadow;
            let color: V3 = std::array::from_fn(|i| color[i] * alpha + shade * SHADOW[i]);
            lay(picture, row, x, xs.end, color, alpha + shade);
        }
    }
}

pub fn eyes(picture: &mut Picture, figure: &Figure) {
    let transform = figure.transform.scaled(BODY);
    for eye in figure.eyes {
        // (A black sheet's eyes are the light ones it's given.)
        let ink = if figure.ink[1] > 0.5 { figure.ink } else { INK };
        fill_eye(picture, transform, eye, ink, EDGE_ROOM * transform.local(picture.pixel));
    }
}
