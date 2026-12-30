//! A length of yarn made of its fibres: three plies twisted round each other, each of many fibres,
//! and loose ones across them and off the edge. It repeats end to end.
//!
//! Lengths are in half widths of the yarn: along it, across it, and up toward the eye.

use std::f32::consts::TAU;
use std::sync::OnceLock;

use super::sheet::{Levels, Sheet, texel};
use super::winding::Chance;
use crate::lanes::*;
use crate::scene::{clamp01, lerp};

/// How many pixels half its width is where it's worked out, and everything wound of it.
pub const FINE: f32 = 6.5;
/// How far to either side it's kept: its loose hairs reach past its edge.
pub const REACH: f32 = HEIGHT as f32 / FINE / 2.;
const WIDTH: usize = (LONG * FINE) as usize;
const HEIGHT: usize = 24;

const PLIES: usize = 3;
/// How long a turn of the plies is; and all of it.
const PITCH: f32 = 6.4;
const LONG: f32 = PITCH * 10.;
/// How thick a ply is, and how far out it lies; and how thick the yarn is on average, as it's
/// thicker and thinner here and there.
const PLY: (f32, f32) = (0.6, 0.4);
const THICK: f32 = 0.965;

/// How dark it is in the grooves between the plies and along the bottom of them, toward its edges,
/// and under other fibres.
const GROOVE: f32 = 0.55;
const LINE: f32 = 0.55;
const EDGES: f32 = 0.42;
const UNDER: f32 = 0.55;

fn step(from: f32, to: f32, x: f32) -> f32 {
    let t = clamp01((x - from) / (to - from));
    t * t * (3. - 2. * t)
}

/// A few waves that come round after all of its length, together from about -1 to 1.
fn waves(chance: &mut Chance, turns: (f32, f32)) -> impl Fn(f32) -> f32 + use<> {
    let waves: [[f32; 3]; 5] = std::array::from_fn(|_| [(LONG / TAU * chance.within(turns)).round().max(1.) * TAU / LONG, chance.next() * TAU, chance.within((0.5, 1.))]);
    let all = waves.iter().map(|w| w[2] * w[2] / 2.).sum::<f32>().sqrt() * 1.6;
    move |at| waves.iter().map(|[often, from, high]| high * (often * at + from).sin()).sum::<f32>() / all
}

/// Where each ply is all along it: how far across and up its middle is, and how thick it is.
struct Plies(Vec<[[f32; 3]; PLIES]>);

impl Plies {
    const STEPS: usize = 1024;

    fn new(chance: &mut Chance) -> Plies {
        let (twist, thin) = (waves(chance, (0.25, 0.9)), waves(chance, (0.15, 0.5)));
        let (size, away): ([_; PLIES], [_; PLIES]) = (std::array::from_fn(|_| waves(chance, (0.3, 1.2))), std::array::from_fn(|_| waves(chance, (0.2, 0.8))));
        Plies((0..=Self::STEPS).map(|i| {
            let at = i as f32 / Self::STEPS as f32 * LONG;
            let thick = THICK + 0.07 * thin(at);
            std::array::from_fn(|ply| {
                let turn = (at / PITCH + ply as f32 / PLIES as f32) * TAU + 0.5 * twist(at) + 0.22 * away[ply](at);
                let out = PLY.1 * (1. + 0.12 * away[(ply + 1) % PLIES](at)) * thick;
                [turn.cos() * out, turn.sin() * out, PLY.0 * (1. + 0.14 * size[ply](at)) * thick]
            })
        }).collect())
    }

    fn at(&self, along: f32) -> [[f32; 3]; PLIES] {
        let at = (along / LONG).rem_euclid(1.) * Self::STEPS as f32;
        let i = (at as usize).min(Self::STEPS - 1);
        std::array::from_fn(|ply| std::array::from_fn(|n| lerp(self.0[i][ply][n], self.0[i + 1][ply][n], at - i as f32)))
    }

    /// How far out they reach in the direction of a place: in a groove, less.
    fn reach(&self, along: f32, across: f32, up: f32) -> f32 {
        let far = across.hypot(up).max(1e-6);
        self.at(along).iter().fold(0., |most: f32, [y, z, thick]| {
            let on = (y * across + z * up) / far;
            let left = thick * thick - (y * y + z * z - on * on);
            if left > 0. { most.max(on + left.sqrt()) } else { most }
        })
    }

    /// How high they are at a place across it.
    fn top(&self, along: f32, across: f32) -> f32 {
        self.at(along).iter().fold(0., |most: f32, [y, z, thick]| {
            let left = thick * thick - (across - y) * (across - y);
            if left > 0. { most.max(z + left.sqrt()) } else { most }
        })
    }
}

/// A place on a fibre: along, across and up, and the angle it's at round its ply.
type Place = [f32; 4];

/// A short piece of a fibre, and what's seen of it.
struct Piece {
    from: Place,
    to: Place,
    up: f32,
    wide: f32,
    light: f32,
    faces: (f32, f32),
    covers: f32,
}

/// The fibres of a length of yarn, as they're spun.
struct Spinner {
    chance: Chance,
    plies: Plies,
    pieces: Vec<Piece>,
}

impl Spinner {
    /// A fibre so long and wide along `path` (which goes from 0 to 1), thinner over the first and
    /// last `ends` of it. `seen` says how light it is at a place and which way it faces.
    fn fibre(&mut self, long: f32, wide: f32, covers: f32, ends: f32, path: impl Fn(&Plies, f32) -> Place, seen: impl Fn(&Plies, Place) -> (f32, (f32, f32))) {
        let count = (long / 0.3).ceil().max(3.);
        let mut from = path(&self.plies, 0.);
        for i in 0..count as usize {
            let (to, middle) = (path(&self.plies, (i + 1) as f32 / count), (i as f32 + 0.5) / count);
            let covers = covers * step(0., ends, middle) * step(0., ends, 1. - middle);
            if covers > 0.02 && from[2].max(to[2]) > -0.35 {
                let at: Place = std::array::from_fn(|n| (from[n] + to[n]) / 2.);
                let (light, faces) = seen(&self.plies, at);
                self.pieces.push(Piece { from, to, up: at[2], wide, light: light * (1. - EDGES * step(0.55, 1.05, at[1].abs())), faces, covers });
            }
            from = to;
        }
    }

    /// One of a ply's own, turning against it.
    fn in_ply(&mut self, ply: usize) {
        let r = &mut self.chance;
        let (long, start) = (r.within((7., 16.)), r.next() * LONG);
        let (deep, from) = (r.within((0.45, 1.)).sqrt(), r.next() * TAU);
        let turn = -TAU / PITCH * 0.55 * r.within((0.6, 1.4)) * long;
        let (slow, fast) = ((r.within((0.5, 1.4)) * long, r.next() * TAU), (r.within((1.5, 3.2)) * long, r.next() * TAU));
        let stray = 0.15 * r.within((0.4, 1.6));
        let (wide, tone) = (0.085 * r.within((0.7, 1.3)), r.about(1.));
        self.fibre(long, wide, 0.9, 0.12, |plies, t| {
            let at = start + t * long;
            let [y, z, thick] = plies.at(at)[ply];
            let angle = from + turn * t + 2. * stray * (fast.0 * t + fast.1).sin();
            // (Its ends lie deeper.)
            let out = thick * (deep * (1. - 0.35 * (2. * t - 1.).powi(6)) + stray * (slow.0 * t + slow.1).sin());
            [at, y + angle.cos() * out, z + angle.sin() * out, angle]
        }, |plies, [at, y, z, angle]| {
            let (reach, far) = (plies.reach(at, y, z), y.hypot(z));
            let (groove, under) = (clamp01((THICK - reach) / 0.4), clamp01((reach - far) / 0.4));
            // It faces the way its ply and the yarn do, and is slanted as it's twisted.
            let (down, up) = (0.62 * angle.cos() + 0.38 * y / far.max(0.2), 0.62 * angle.sin() + 0.38 * z / far.max(0.2));
            let whole = 1. / down.hypot(up).max(0.2);
            let (down, up) = (down * whole, up * whole);
            let along = (down * z - up * y) * TAU / PITCH * 0.75;
            let whole = 1. / 1f32.hypot(along);
            let light = (1. - GROOVE * groove) * (1. - LINE * step(0.55, 0.95, groove)) * (1. - UNDER * under);
            (light * (0.68 + 0.4 * clamp01(up * whole * 0.9 + 0.1)) * (1. + 0.26 * tone), (along * whole, down * whole))
        });
    }

    /// One lying loosely over it, at an angle of its own.
    fn across(&mut self) {
        let r = &mut self.chance;
        let (long, start, middle) = (r.within((1.2, 4.)), r.next() * LONG, r.about(0.9));
        let (lean, bow) = ((r.about(0.6) - 0.12) * long, r.about(0.3));
        let wave = (r.within((0.8, 2.)) * long, r.next() * TAU);
        let (wide, tone) = (0.051 * r.within((0.7, 1.3)), r.within((-0.6, 1.4)));
        self.fibre(long, wide, 0.6, 0.2, |plies, t| {
            let (at, off) = (start + t * long, t - 0.5);
            let y = middle + off * lean + bow * (4. * off * off - 0.5) + 0.05 * (wave.0 * t + wave.1).sin();
            [at, y, plies.top(at, y) + 0.05, 0.]
        }, |_, [_, y, ..]| (0.96 * (1. + 0.24 * (tone - 0.4)), (0., 0.7 * y)));
    }

    /// A short one standing off its edge.
    fn off_edge(&mut self) {
        let r = &mut self.chance;
        let (side, way) = (r.about(1.).signum(), r.about(1.).signum());
        let (long, start, up) = (r.within((0.7, 2.4)), r.next() * LONG, r.within((-0.3, 0.5)));
        let out = 0.48 * r.next().powf(1.5) + 0.12;
        let (wide, tone) = (0.085 * r.within((0.4, 0.75)), r.within((-0.3, 1.)));
        self.fibre(long, wide, 0.55, 0.3, |plies, t| {
            let at = start + t * long * way;
            [at, side * (plies.reach(at, side, 0.02).min(1.) - 0.12 + out * (2.2 * t).sin()), up, 0.]
        }, |_, _| (0.92 * (1. + 0.24 * (tone - 0.4)), (0., 0.)));
    }

    /// A long one that curls away from it.
    fn hair(&mut self) {
        let r = &mut self.chance;
        let (side, way) = (r.about(1.).signum(), r.about(1.).signum());
        let (long, start, out) = (r.within((1.6, 4.5)), r.next() * LONG, 0.8 * r.within((0.35, 1.)) + 0.2);
        let curl = (r.within((1.2, 3.)) * long, r.next() * TAU);
        let (wide, tone) = (0.085 * r.within((0.35, 0.6)), r.within((0.3, 1.4)));
        self.fibre(long, wide, 0.6, 0.18, |_, t| {
            let at = start + (t * long + 0.18 * (curl.0 * t + curl.1).sin()) * way * (1. - 0.25 * t);
            [at, side * (0.8 + out * (1.9 * t).sin() + 0.07 * (1.7 * curl.0 * t + curl.1).sin()), 0.6, 0.]
        }, |_, _| (0.92 * (1. + 0.24 * (tone - 0.4)), (0., 0.)));
    }

    /// All of them laid one over another, the lowest first.
    fn laid(mut self) -> Vec<[f32; 4]> {
        self.pieces.sort_by(|a, b| a.up.total_cmp(&b.up));
        let mut texels = vec![[0f32; 4]; WIDTH * HEIGHT];
        for Piece { from, to, wide, light, faces, covers, .. } in &self.pieces {
            let at = |p: &Place| (p[0] * FINE, p[1] * FINE + HEIGHT as f32 / 2.);
            let ((x0, y0), (x1, y1)) = (at(from), at(to));
            let half = (wide * FINE / 2.).max(0.5);
            let covers = covers * (wide * FINE).min(1.);
            let (dx, dy) = (x1 - x0, y1 - y0);
            let long = (dx * dx + dy * dy).max(1e-9);
            let rows = (y0.min(y1) - half - 1.).max(0.) as usize..((y0.max(y1) + half + 1.).ceil() as usize + 1).min(HEIGHT);
            for row in rows {
                for column in (x0.min(x1) - half - 1.).floor() as i32..=(x0.max(x1) + half + 1.).ceil() as i32 {
                    let (px, py) = (column as f32 + 0.5 - x0, row as f32 + 0.5 - y0);
                    // (Each piece its own stretch, so no place is covered twice.)
                    if !(0. ..1.).contains(&((px * dx + py * dy) / long)) {
                        continue;
                    }
                    let off = (px * dy - py * dx).abs() / long.sqrt();
                    let much = clamp01(half + 0.5 - off) * covers;
                    let over = [light * (1. - 0.12 * (off / half).powi(2)), faces.0, faces.1, 1.];
                    let under = &mut texels[row * WIDTH + column.rem_euclid(WIDTH as i32) as usize];
                    under.iter_mut().zip(over).for_each(|(under, over)| *under = lerp(*under, over, much));
                }
            }
        }
        texels
    }
}

/// A length of yarn, and how it looks from farther away: along itself only, where it turns away at a
/// ball's edge, and all of it.
pub struct Yarn {
    /// Over one pixel along it, two, four and eight.
    blurred: [Vec<[u8; 4]>; 4],
    /// How light it is on average, in each row across it.
    even: [f32; HEIGHT],
    pub levels: Levels,
}

pub fn yarn() -> &'static Yarn {
    static YARN: OnceLock<Yarn> = OnceLock::new();
    YARN.get_or_init(|| {
        let mut chance = Chance(1);
        let mut spinner = Spinner { plies: Plies::new(&mut chance), chance, pieces: Vec::new() };
        // (So many for its length.)
        let many = |each: f32| (each * LONG) as usize;
        (0..PLIES * many(13.)).for_each(|i| spinner.in_ply(i % PLIES));
        (0..many(15.)).for_each(|_| spinner.across());
        (0..many(52.)).for_each(|_| spinner.off_edge());
        (0..many(0.7)).for_each(|_| spinner.hair());
        let laid = spinner.laid();
        let blurred = [1, 2, 4, 8].map(|wide| {
            (0..laid.len()).map(|i| {
                let (row, column) = (i / WIDTH * WIDTH, i % WIDTH + WIDTH - wide / 2);
                let over = (column..column + wide).map(|x| laid[row + x % WIDTH].map(|c| c / wide as f32));
                texel(over.fold([0.; 4], |sum, one| std::array::from_fn(|n| sum[n] + one[n])))
            }).collect::<Vec<_>>()
        });
        let levels = Levels::new(Sheet { width: WIDTH, height: HEIGHT, texels: blurred[0].clone() });
        let even = std::array::from_fn(|row| {
            let (light, covered) = laid[row * WIDTH..(row + 1) * WIDTH].iter().fold((0., 0.), |sum, texel| (sum.0 + texel[0] * texel[3], sum.1 + texel[3]));
            light / covered.max(1e-3)
        });
        Yarn { blurred, even, levels }
    })
}

impl Yarn {
    /// How light it is on average at a place across it.
    #[inline(always)]
    pub fn even(&self, across: V) -> V {
        let row = ((across + REACH) * FINE - 0.5).clamp(0., HEIGHT as f32 - 1.001);
        V(std::array::from_fn(|i| {
            let from = row.0[i] as usize;
            lerp(self.even[from], self.even[from + 1], row.0[i] - from as f32)
        }))
    }

    /// The yarn at places along and across it, each over so many of its pixels along it.
    #[inline(always)]
    pub fn at(&self, along: V, across: V, wide: V) -> [V; 4] {
        let (u, w) = (along * FINE - 0.5, (across + REACH) * FINE - 0.5);
        let (column, row) = (u.floor(), w.floor());
        let (a, b) = (u - column, w - row);
        let level = wide.max(1.).log2().min(3.);
        let near = level.floor().min(2.);
        let farther = level - near;
        let mut out = [v(0.); 4];
        for i in 0..LANES {
            let row = row.0[i] as i32;
            if row < 0 || row + 2 > HEIGHT as i32 {
                continue;
            }
            let (row, column) = (row as usize * WIDTH, (column.0[i] as i32).rem_euclid(WIDTH as i32) as usize);
            let next = if column + 1 == WIDTH { 0 } else { column + 1 };
            let corners = [(row + column, (1. - a.0[i]) * (1. - b.0[i])), (row + next, a.0[i] * (1. - b.0[i])), (row + WIDTH + column, (1. - a.0[i]) * b.0[i]), (row + WIDTH + next, a.0[i] * b.0[i])];
            let mut one = [0f32; 4];
            for (level, much) in [(near.0[i] as usize, 1. - farther.0[i]), (near.0[i] as usize + 1, farther.0[i])] {
                for (at, corner) in corners {
                    let texel = self.blurred[level][at];
                    one.iter_mut().zip(texel).for_each(|(one, texel)| *one += f32::from(texel) * corner * much);
                }
            }
            (0..4).for_each(|n| out[n].0[i] = one[n]);
        }
        out
    }
}
