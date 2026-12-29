//! A display of small round lights behind tinted glass, in a metal case. The eyes are the lights
//! that are on.

use crate::distance::{EyePath, Local, coverage, edge_distance, eight, lay};
use crate::lanes::*;
use crate::scene::*;

/// The display within the outline, leaving room for its case.
const BODY: f32 = 0.972;
/// At most this many lights across the body, and at least this far apart in points.
const COLUMNS: f32 = 56.;
const APART: f32 = 2.3;
/// Room for the case and its shadow, and for the eyes' glow.
const ROOM: f32 = 0.28;
const GLOW: f32 = 0.12;

const RIM: f32 = 0.034;
const TRIM: f32 = 0.009;
const THICK: f32 = 0.027;
const SHADOW: f32 = 0.065;
const GRAPHITE: Rgb = [0.034, 0.037, 0.066];
const METAL: Rgb = [0.43, 0.44, 0.52];
/// The edge of a case that stands out: its colour, how much of the lights' is in it, and how many
/// pixels it is at least.
const BRIGHT: Rgb = [0.72, 0.73, 0.80];
const BRIGHT_TINT: f32 = 0.35;
const BRIGHT_WIDTH: f32 = 1.2;
/// How much of a symbol is lit: the rest is its case.
const LIT: f32 = 0.9;
/// Which way the glass reflects.
const SKY: (f32, f32) = (-0.32, -0.95);

/// A white display's case, how much wider it is than a dark one's, how many pixels at least, and its
/// lights.
const WHITE_CASE: Rgb = [0.95, 0.965, 1.];
const BLACK_CASE: Rgb = [0.05, 0.05, 0.06];
const WHITE_WIDTH: f32 = 1.7;
const WHITE_PIXELS: f32 = 2.4;
const LIGHT: Rgb = [0.94, 0.97, 1.];

/// The colour of the lights for a body's: a dark one's bright enough to shine, one without any
/// colour a cool white.
fn emission(color: Rgb) -> Rgb {
    let [r, g, b] = color;
    let (low, peak) = (r.min(g).min(b), r.max(g).max(b));
    let (value, spread) = ((peak + low) / 2., peak - low);
    let grey = 1. - ease(spread, 0., 0.045);
    let black = grey * (1. - ease(value, 0., 0.34));
    let white = grey * ease(value, 1. - 0.34, 1.);
    let silver = (1. - black - white) * lerp(0.66, 0.92, value);
    let dyed = ease(spread, 0., 0.08);
    let gain = if peak == 0. { 0. } else { lerp(0.68, 1., peak) / peak };
    let pastel = low * (1. - ease(spread, 0., 0.16));
    std::array::from_fn(|i| {
        let neutral = [0.69, 0.84, 1.][i] * black + [0.32, 0.73, 1.][i] * white + silver;
        lerp(lerp(neutral, color[i] * gain - (peak - color[i]) * pastel, dyed), LIGHT[i], whiteness(color).max(blackness(color)))
    })
}

/// Where the lights are: how far apart, how much of that a pixel covers, and how clearly each
/// can be told from the next.
struct Grid {
    pitch: f32,
    fine: f32,
    body: f32,
    eyes: f32,
}

impl Grid {
    fn new(size: f32, pixel: f32) -> Grid {
        let pitch = (2. / COLUMNS).hypot(APART * VIEW / (size * BODY));
        let seen = ease(pitch / pixel, 1.4, 3.1);
        Grid { pitch, fine: pixel / pitch, body: seen, eyes: ease(1. / pitch, 6., 16.) * seen }
    }

    /// Where a place is within its light's cell, from its middle.
    #[inline(always)]
    fn within(&self, x: V, y: V) -> (V, V) {
        ((x * (1. / self.pitch) + 0.5).fract() - 0.5, (y * (1. / self.pitch) + 0.5).fract() - 0.5)
    }

    #[inline(always)]
    fn disk(&self, r: V, radius: f32) -> V {
        let w = 0.68 * self.fine;
        1. - smoothstep(radius - w, radius + w, r)
    }
}

#[inline(always)]
fn lens(u: V, w: V) -> V {
    let (u, w) = (u + 0.12, w + 0.12);
    1. + 0.23 * ((u * u + w * w) * -15.).exp()
}

pub fn body(picture: &mut Picture, figure: &Figure) {
    let transform = figure.transform.scaled(BODY);
    let pixel = transform.local(picture.pixel);
    let local = Local::new(transform, picture.pixel);
    let outline = figure.outline;
    let reach = outline.reach() + ROOM + EDGE_ROOM * pixel;
    let (xs, mut ys) = picture.covered(transform, (0., 0.), (reach, reach));
    ys.start &= !1;
    let grid = Grid::new(figure.size, pixel);
    let (black, faded) = (blackness(figure.body), faded(figure.body));
    let strong = lerp(0.4, 1., figure.body.iter().copied().fold(0., f32::max));
    let color = emission(figure.body).map(|c| c * strong);
    let metal: Rgb = std::array::from_fn(|i| METAL[i] + 0.15 * color[i]);
    let bright: Rgb = std::array::from_fn(|i| lerp(BRIGHT[i], color[i], BRIGHT_TINT));
    let rim = lerp(RIM, RIM.max(BRIGHT_WIDTH * pixel), figure.edge);
    // A white one's case is white too.
    let white = whiteness(figure.body);
    let rim = lerp(rim, (rim * WHITE_WIDTH).max(WHITE_PIXELS * pixel).min(lerp(0.12, 0.3, black * figure.symbol)), white.max(black));
    let sheen = 0.034f32.max(1.3 * pixel);
    let across = |a: V| V(std::array::from_fn(|i| a.0[i | 1] - a.0[i & !1]));

    for top in ys.step_by(2) {
        for x in xs.clone().step_by(LANES) {
            let sx = eight(picture, x);
            let rows = [0, 1].map(|n| {
                let (px, py) = local.of(sx, picture.scene_y(top + n));
                (px, py, edge_distance(outline, px, py))
            });
            let far = rim + THICK + SHADOW + pixel;
            if rows.iter().all(|row| row.2.least() > far) {
                continue;
            }
            for (n, &(px, py, edge)) in rows.iter().enumerate() {
                if top + n >= picture.height {
                    continue;
                }
                let (gx, gy) = (across(edge), rows[1].2 - rows[0].2);
                let long = 1. / length(gx, gy).max(1e-8);
                let (gx, gy) = (gx * long, gy * long);
                let facing = gx * -0.52 + gy * -0.85;
                let graze = facing.abs();
                let mut light = 0.25 + 0.42 * (0.5 + 0.5 * facing);
                let g = graze * graze;
                let g = g * g;
                let g = g * g;
                light += 0.21 * (g * g);
                let outer = edge - rim;
                let trim = coverage(outer + TRIM, pixel) - coverage(edge - TRIM, pixel);
                // (A black case has a gloss along its outside.)
                let gloss = smoothstep(-sheen, -0.25 * sheen, outer);
                let finish: V3 = std::array::from_fn(|i| {
                    let finish = (metal[i] * (light + 0.19 * graze) + trim * light * metal[i]).min(1.);
                    let finish = mix(finish, bright[i] * (0.8 + 0.2 * light), figure.edge);
                    let finish = mix(finish, mix(gloss * light * light * (1. - 0.8 * figure.symbol), gloss * (0.6 + 0.25 * light), figure.edge) + BLACK_CASE[i] + 0.12 * faded, black);
                    mix(finish, WHITE_CASE[i] * (0.8 + 0.2 * light), white)
                });
                let inside = coverage(edge, pixel);
                let mut shown = finish;
                if inside.largest() > 0. {
                    shown = mix3(finish, glass(figure, &grid, &color, px, py, edge, transform.roll), inside);
                }
                let mut side = outer;
                let below = outer.gt(-pixel).both(outer.lt(THICK + SHADOW));
                if below.any() {
                    side = below.pick(side.min(edge_distance(outline, px, py - THICK) - rim), side);
                }
                let lit = 1. - gy.max(0.);
                let over = coverage(outer, pixel);
                let mask = coverage(side, pixel);
                let shadow = 0.27 * (1. - smoothstep(-SHADOW, SHADOW, side));
                let out: V3 = std::array::from_fn(|i| {
                    let case = mix(GRAPHITE[i] + 0.048 * color[i], finish[i] * 0.31, lit);
                    let case = mix(case, WHITE_CASE[i] * 0.68, white);
                    mix(case, shown[i], over) * mask
                });
                lay(picture, top + n, x, xs.end, out, mask + (1. - mask) * shadow);
            }
        }
    }
}

#[inline(always)]
fn glass(figure: &Figure, grid: &Grid, color: &Rgb, px: V, py: V, edge: V, roll: f32) -> V3 {
    let (u, w) = grid.within(px, py);
    let toward = px * SKY.0 + py * SKY.1;
    let sweep = toward - (0.38 + roll);
    let shine = 0.088 * (smoothstep(0., 1., sweep) + 0.29 * (sweep * sweep * -10.).exp()) + 0.039 * smoothstep(0., 1., -toward);
    let seen = smoothstep(0.03, 0.10, -edge);
    let lamp = grid.disk(length(u, w), 0.342) * lens(u, w);
    let contrast = 1. + 0.22 * (toward - (u * SKY.0 + w * SKY.1) * grid.pitch);
    let lamps = contrast * seen * mix(0.38, lamp, grid.body);
    let depth = mix(0.52, 1., smoothstep(0., 0.10, -edge));
    // (A black one's lights show while they're off, white dots on black.)
    let black = blackness(figure.body) * (1. - faded(figure.body));
    let (ground, dots) = (1. - black, 1. + 2.6 * black);
    std::array::from_fn(|i| ((GRAPHITE[i] + color[i] * 0.064) * ground + shine + lamps * (0.031 + color[i] * 0.044) * dots) * depth)
}

pub fn eyes(picture: &mut Picture, figure: &Figure) {
    let transform = figure.transform.scaled(BODY);
    let pixel = transform.local(picture.pixel);
    let local = Local::new(transform, picture.pixel);
    let grid = Grid::new(figure.size, pixel);
    let tint = emission(figure.body).map(|c| c * (1. - 0.35 * blackness(figure.body) * faded(figure.body)));
    let peak = tint.iter().copied().fold(0., f32::max);
    let detail = grid.eyes;
    let soft = lerp(SOFT * pixel, 0.76 * grid.pitch, detail);
    // A symbol is lit whole, from its middle on as the eyes have gone.
    let lit = LIT * (2. * figure.symbol - 1.);
    let symbol = (lit > 0.).then(|| {
        let points = (0..DIRECTIONS).step_by(4).map(|i| {
            let ((x, y), far) = (Outline::direction(i), lit * figure.outline.0[i]);
            (x * far, y * far)
        });
        Eye { x: 0., y: 0., width: 2. * lit, height: 2. * lit, basis: [1., 0., 0., 1.], points: points.collect() }
    });
    // (An eye's lights are nearly white in their middle; a symbol's keep the colour.)
    let (white, core) = (lerp(0.64, 0.12, figure.symbol), lerp(1., 0.3, figure.symbol));
    for eye in figure.eyes.iter().chain(&symbol) {
        let path = EyePath::new(eye);
        let room = GLOW + pixel;
        let (xs, ys) = picture.covered(transform, path.middle, (path.half.0 + room, path.half.1 + room));
        for row in ys {
            let sy = picture.scene_y(row);
            for x in xs.clone().step_by(LANES) {
                let (px, py) = local.of(eight(picture, x), sy);
                let (u, w) = grid.within(px, py);
                // Whether a light is on is asked at its middle; its glow is smooth between them.
                let (ox, oy) = (u * (grid.pitch * detail), w * (grid.pitch * detail));
                let (edge, nx, ny) = path.distance(px - ox, py - oy);
                let shell = (edge + edge.sign() * (nx * ox + ny * oy)).max(0.);
                let power = 1. - smoothstep(-soft, soft, edge - (1. - detail) * 0.13 * pixel);
                let r = length(u, w);
                let bloom = 1. - smoothstep(0., GLOW, shell);
                let glow = 0.21 * bloom * bloom + 0.092 * (1. - smoothstep(0., 0.044, shell));
                let led = power * mix(1., grid.disk(r, 0.389), detail);
                let hot = core * (0.61 * power * mix(1., (r * r * -9.).exp(), detail) + 0.235 * power);
                let bright = 0.99 * lens(u, w);
                let color: V3 = std::array::from_fn(|i| {
                    let light = mix(bright * tint[i], peak, hot);
                    mix(glow * tint[i], mix(lerp(tint[i], peak, white), light, detail), led)
                });
                lay(picture, row, x, xs.end, color, glow + led * (1. - glow));
            }
        }
    }
}
