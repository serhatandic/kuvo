//! Yarn: a ball wound of one thick thread, strand over strand, with eyes wound of the same.
//!
//! A length of yarn is made of its fibres ([`wool`]), a few balls are wound of it ([`winding`]), and
//! each is worked out once ([`ball`]): small ones of fewer and thicker strands. A bot is one of them
//! turned, squashed, lit and dyed. Its winding is the body's own, and an eye is a small piece that
//! lies on it: a blink or a glance leaves the rest exactly as it was.

mod ball;
mod dye;
mod eye;
mod sheet;
mod winding;
mod wool;

use std::f32::consts::TAU;
use std::sync::OnceLock;

use crate::distance::{Local, edge_distance, eight, lay};
use crate::lanes::*;
use crate::scene::*;
use ball::{Ball, Looks};
use dye::Dye;
use sheet::Seen;
use winding::{WINDINGS, Winding, small};
use wool::FINE;

/// Where the light comes from: the upper left, before it.
const LIGHT: [f32; 3] = [-0.448, -0.555, 0.699];
/// How light wool is that faces the eye, and how much the side its fibres and the ball itself have to
/// the light counts.
const LIT: f32 = 0.86;
const FIBRES: f32 = 0.35;
const ROUND: f32 = 0.3;
/// How much darker the outline is.
const LIMB: f32 = 0.1;
/// Strands so many pixels wide begin to run into each other, and at the second do: how much more
/// they stand apart then, around how light.
const FEW: (f32, f32) = (4.2, 1.8);
const MORE: f32 = 0.45;
const MIDDLE: f32 = 0.62;
/// How far beyond its outline a ball's strands reach.
const BUMPS: f32 = 1.1;
/// How far a body has turned into a symbol where it begins to be wound like one, and where it is: of
/// fewer strands, as a small part of a bot is wound of the same yarn.
const SYMBOL: (f32, f32) = (0.3, 0.7);
/// A body this many times as high as it's wide is a bar: wound round and round.
const BAR: f32 = 2.;
/// How much less dark a symbol is between its strands: it has no eyes to be read by.
const FULL: f32 = 0.35;
/// How wide the line around white and black is: in pixels, and at most of half the body.
const LINE: (f32, f32) = (1.5, 0.12);

/// Which way the light comes from, across and down.
struct Light(f32, f32);

impl Light {
    /// On a body turned by an angle.
    fn new(roll: f32) -> Light {
        let (sin, cos) = roll.sin_cos();
        Light(LIGHT[0] * cos + LIGHT[1] * sin, LIGHT[1] * cos - LIGHT[0] * sin)
    }

    /// How light wool is whose fibres face this way.
    #[inline(always)]
    fn on_wool(&self, seen: &Seen) -> V {
        1. + FIBRES * (seen.faces.0 * self.0 + seen.faces.1 * self.1)
    }

    /// How light it is at a place on a ball (its outline at 1).
    #[inline(always)]
    fn on(&self, seen: &Seen, (x, y): (V, V)) -> V {
        let up = (1. - (x * x + y * y).min(1.)).sqrt();
        let round = x * self.0 + y * self.1 + up * LIGHT[2] - 0.72;
        seen.light * LIT * (self.on_wool(seen) + ROUND * round)
    }
}

/// The balls and pieces, each worked out when it's first needed.
struct Wound {
    balls: [OnceLock<Ball>; WINDINGS.len()],
    eyes: [[OnceLock<Ball>; 2]; WINDINGS.len()],
    dot: OnceLock<Ball>,
    stem: OnceLock<Ball>,
}

static WOUND: Wound = Wound {
    balls: [const { OnceLock::new() }; WINDINGS.len()],
    eyes: [const { [const { OnceLock::new() }; 2] }; WINDINGS.len()],
    dot: OnceLock::new(),
    stem: OnceLock::new(),
};

fn ball(n: usize) -> &'static Ball {
    WOUND.balls[n].get_or_init(|| {
        let winding = &WINDINGS[n];
        let looks = Looks { from: 1.1, light: 0.3 * winding.soft, shade: 0.7 * (1. - 0.5 * winding.soft), hairs: 1., grooves: winding.grooves };
        Ball::new(&winding.wound(), (winding.across, winding.across), looks)
    })
}

/// A small piece, so many half strands wide and high.
fn piece(seed: u32, half: (f32, f32), crossing: usize, slanted: usize, grooves: f32) -> Ball {
    // (Its strands lie within it, and are as thick as those of a ball.)
    let on = (half.0 - 0.8, half.1 - 0.8);
    Ball::new(&small(seed, half, crossing, slanted), on, Looks { from: 0.1, light: 0.15, shade: 0.55, hairs: 0.35, grooves })
}

fn wound_eye(n: usize, which: usize) -> &'static Ball {
    WOUND.eyes[n][which].get_or_init(|| {
        let Winding { eyes: (across, crossing, seeds), grooves, .. } = WINDINGS[n];
        piece(seeds[which] * 101 + which as u32 * 13, (across, across * eye::HIGH), crossing, 0, grooves)
    })
}

fn dot() -> &'static Ball {
    WOUND.dot.get_or_init(|| piece(8, (5., 5.), 6, 0, 1.5))
}

/// The upper part of a "!".
fn stem() -> &'static Ball {
    WOUND.stem.get_or_init(|| piece(13, (4., 14.), 2, 8, 1.5))
}

/// The winding for a body: a larger one has thicker strands, but by less than it's larger, so a small
/// one has just a few. None is under 3.7 pixels wide: finer ones would only be noise.
fn winding(picture: &Picture, figure: &Figure) -> usize {
    let points = (figure.size * 2. / VIEW).clamp(4., 94.);
    let across = (1.24 * points.powf(0.64)).min(2. / picture.pixel / 3.7);
    WINDINGS.iter().position(|winding| across < winding.up_to).unwrap_or(WINDINGS.len() - 1)
}

/// How an outline lies on a ball.
enum Laid<'a> {
    /// Each direction as far out as the outline is there; in the middle, as with its corners and dents
    /// evened out.
    Round(&'a Outline, Outline),
    /// Each row as wide as it is, and how high all of it is.
    Bar(&'a Outline, [f32; 65], f32),
}

impl Laid<'_> {
    fn new(outline: &Outline) -> Laid<'_> {
        let side = |i: usize| outline.0[i * DIRECTIONS / 4];
        let high = side(1).max(side(3));
        if high < BAR * side(0).max(side(2)) {
            return Laid::Round(outline, smoothed(&smoothed(outline)));
        }
        let mut rows = [0f32; 65];
        for i in 0..DIRECTIONS {
            let ((x, y), far) = (Outline::direction(i), outline.0[i]);
            let row = ((y * far / high + 1.) * 32.).round() as usize;
            rows[row] = rows[row].max((x * far).abs());
        }
        // (Its sides are straight, so a row that no direction meets is between those that one does.)
        let met: Vec<usize> = (0..65).filter(|&row| rows[row] > 0.).collect();
        for pair in met.windows(2) {
            for row in pair[0]..pair[1] {
                rows[row] = lerp(rows[pair[0]], rows[pair[1]], (row - pair[0]) as f32 / (pair[1] - pair[0]) as f32);
            }
        }
        Laid::Bar(outline, rows, high)
    }

    /// Where a place on the body is on a ball, and how much larger or smaller it is there, across and
    /// down.
    #[inline(always)]
    fn on_ball(&self, x: V, y: V) -> ((V, V), (V, V)) {
        match self {
            Laid::Round(outline, even) => {
                let index = atan2(y, x + 1e-8) * (DIRECTIONS as f32 / TAU);
                let from = index.floor();
                let (part, from) = (index - from, from.0.map(|i| i as i32));
                let reach = |outline: &Outline| mix(V(from.map(|i| outline.at(i))), V(from.map(|i| outline.at(i + 1))), part);
                let plain = reach(outline);
                let to = 1. / mix(reach(even), plain, smoothstep(0.45, 1., length(x, y) / plain));
                ((x * to, y * to), (to, to))
            }
            Laid::Bar(_, rows, high) => {
                let down = y * (0.9 / high);
                let at = ((y * (1. / high) + 1.) * 32.).clamp(0., 63.99);
                let wide = V(std::array::from_fn(|i| {
                    let row = at.0[i] as usize;
                    lerp(rows[row], rows[row + 1], at.0[i] - row as f32)
                }));
                let to = (1. - down * down).max(0.0025).sqrt() / wide.max(0.3 * rows[32]);
                ((x * to, down), (to, v(0.9 / high)))
            }
        }
    }
}

/// The same outline, each direction as far as those around it are on average.
fn smoothed(outline: &Outline) -> Outline {
    const WIDE: i32 = 26;
    let mut sum: f32 = (-WIDE..=WIDE).map(|i| outline.at(i)).sum();
    let mut even = outline.clone();
    for i in 0..DIRECTIONS as i32 {
        even.0[i as usize] = sum / (2 * WIDE + 1) as f32;
        sum += outline.at(i + WIDE + 1) - outline.at(i - WIDE);
    }
    even
}

/// A ball as a body looks at it.
struct Look {
    ball: &'static Ball,
    /// The copy of it to take, and how wide a pixel is there, across and down, where the body is as
    /// large as the ball.
    level: usize,
    takes: (f32, f32),
    /// How many pixels wide a strand is.
    strand: f32,
}

impl Look {
    /// What's at a place on it, of a body so much larger or smaller there.
    #[inline(always)]
    fn at(&self, (x, y): (V, V), larger: (V, V)) -> Seen {
        self.ball.levels.at(self.level, self.ball.place(x, y), larger.0 * self.takes.0, larger.1 * self.takes.1)
    }
}

pub fn body(picture: &mut Picture, figure: &Figure) {
    let transform = figure.transform;
    let (local, light, dye) = (Local::new(transform, picture.pixel), Light::new(transform.roll), Dye::new(figure.body, figure.edge));
    let laid = Laid::new(figure.outline);
    let pixel = (picture.pixel / transform.sx, picture.pixel / transform.sy);
    // A face that breathes or squashes keeps its copy of the ball, so its wool never turns finer or
    // coarser. (A symbol is made of smaller bodies.)
    let nominal = if figure.symbol > 0. { (pixel.0 * pixel.1).sqrt() } else { picture.pixel };
    let (small, half, turned) = match &laid {
        Laid::Round(..) => (dot as fn() -> _, 1., ease(figure.symbol, SYMBOL.0, SYMBOL.1)),
        Laid::Bar(_, rows, _) => (stem as fn() -> _, rows[32], 1.),
    };
    let look = |ball: &'static Ball| {
        let wide = nominal * ball.radius.0 / half;
        Look { ball, level: ball.levels.level(wide), takes: (pixel.0 * ball.radius.0, pixel.1 * ball.radius.1), strand: 2. * FINE / wide }
    };
    let first = look(if turned < 1. { ball(winding(picture, figure)) } else { small() });
    let second = (turned > 0. && turned < 1.).then(|| look(small()));
    let seen_at = |at: (V, V), larger: (V, V)| {
        let seen = first.at(at, larger);
        match &second {
            Some(second) => seen.mixed(second.at(at, larger), turned),
            None => seen,
        }
    };
    let strand = second.as_ref().unwrap_or(&first).strand;
    let few = 1. - ease(strand, FEW.1, FEW.0);
    let line = (LINE.0 * nominal).min(LINE.1 * half);
    let reach = figure.outline.reach() * BUMPS;
    let (xs, ys) = picture.covered(transform, (0., 0.), (reach, reach));
    for row in ys {
        let sy = picture.scene_y(row);
        for x in xs.clone().step_by(LANES) {
            let (px, py) = local.of(eight(picture, x), sy);
            let ((bx, by), larger) = laid.on_ball(px, py);
            let mut seen = seen_at((bx, by), larger);
            if seen.covered.largest() <= 0.002 {
                continue;
            }
            if let Laid::Bar(outline, ..) = &laid {
                // (Its strands' ends would stick out of it.)
                seen.covered *= (0.5 - edge_distance(outline, px, py) * (1. / nominal) + 0.3 * strand).sat();
            }
            seen.light = MIDDLE + (seen.light - MIDDLE) * (1. + MORE * few);
            let far = length(bx, by);
            let light = light.on(&seen, (bx, by)) * (1. - LIMB * smoothstep(0.86, 1.04, far));
            let light = 1. - (1. - light.sat()) * (1. - FULL * turned * dye.full);
            let mut color = dye.lit(light);
            if dye.lined > 0. {
                // (Where there's no ball any more a little farther out.)
                let out = 1. + line * larger.0 / far.max(0.5);
                let much = ((1. - seen_at((bx * out, by * out), larger).covered) * 1.7).min(1.);
                color = mix3(color, v3(dye.line), much * dye.lined);
            }
            lay(picture, row, x, xs.end, color.map(|c| c * seen.covered), seen.covered);
        }
    }
}

pub fn eyes(picture: &mut Picture, figure: &Figure) {
    let n = winding(picture, figure);
    for (i, eye) in figure.eyes.iter().enumerate() {
        eye::draw(picture, figure, eye, i & 1, wound_eye(n, i & 1));
    }
}
