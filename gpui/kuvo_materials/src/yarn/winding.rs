//! How a ball is wound: strand over strand from the inside out, each a circle round it that wanders.
//! Chance lays them, the same way every time: a winding's `seed` is one that was looked at and picked.

use std::f32::consts::{PI, TAU};

use crate::lanes::*;
use crate::scene::lerp;

/// Chance that's the same every time it starts from the same number.
pub struct Chance(pub u32);

impl Chance {
    /// From 0 to 1.
    pub fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(0x9e37_79b9);
        let t = (self.0 ^ self.0 >> 16).wrapping_mul(0x21f0_aaad);
        let t = (t ^ t >> 15).wrapping_mul(0x735a_2d97);
        (t ^ t >> 15) as f32 / 4_294_967_296.
    }

    pub fn within(&mut self, (from, to): (f32, f32)) -> f32 {
        lerp(from, to, self.next())
    }

    /// Up to `by` to either side of 0.
    pub fn about(&mut self, by: f32) -> f32 {
        self.within((-by, by))
    }

    fn side(&mut self) -> f32 {
        if self.next() < 0.5 { -1. } else { 1. }
    }
}

type Way = [f32; 3];

fn along(from: Way, to: Way, by: f32) -> Way {
    std::array::from_fn(|i| from[i] + to[i] * by)
}

fn unit(a: Way) -> Way {
    let long = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    a.map(|x| x / long)
}

fn cross(a: Way, b: Way) -> Way {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// Two ways across `a` and each other.
fn across(a: Way) -> (Way, Way) {
    let u = unit(cross(if a[2].abs() < 0.9 { [0., 0., 1.] } else { [1., 0., 0.] }, a));
    (u, cross(a, u))
}

/// So far round and out, on this side of the ball or (-1) the other.
fn round(turn: f32, out: f32, side: f32) -> Way {
    let (sin, cos) = turn.sin_cos();
    [cos * out, sin * out, (1. - out * out).sqrt() * side]
}

/// A strand on a ball of radius 1.
pub struct Strand {
    /// What its circle stands on, and the two ways it goes round that.
    axis: Way,
    ways: (Way, Way),
    /// How far its circle is from the ball's middle, and how it wanders from there, twice and three
    /// times in a turn.
    off: f32,
    bend: [f32; 4],
    /// How far from the middle it lies.
    out: f32,
    /// How thick it is, of one like the others.
    pub wide: f32,
    /// How much lighter it is than the others, and how much of its light the ones over it leave.
    pub tone: f32,
    pub dim: f32,
    /// Where on the yarn it starts.
    pub phase: f32,
}

/// How strands differ: how far each wanders, how unevenly thick they are, and how unevenly light.
#[derive(Clone, Copy)]
struct Kind {
    wander: f32,
    uneven: f32,
    shades: f32,
}

impl Strand {
    fn new(chance: &mut Chance, axis: Way, off: f32, kind: Kind, dim: f32) -> Strand {
        let axis = unit(axis);
        let twice = [chance.about(kind.wander), chance.about(kind.wander)];
        let thrice = [chance.about(kind.wander * 0.6), chance.about(kind.wander * 0.6)];
        let wide = 1. + chance.about(kind.uneven);
        let phase = chance.next() * 370.;
        Strand { axis, ways: across(axis), off, bend: [twice[0], twice[1], thrice[0], thrice[1]], out: 1., wide, tone: chance.about(kind.shades), dim, phase }
    }

    /// Where it is at an angle (its cosine and sine) on a ball of these radii, and where it's going.
    #[inline(always)]
    pub fn at(&self, (c, s): (V, V), radii: Way) -> (V3, V3) {
        let (c2, s2) = (c * c - s * s, 2. * s * c);
        let (c3, s3) = (c * c2 - s * s2, s * c2 + c * s2);
        let [b0, b1, b2, b3] = self.bend;
        let off = self.off + c2 * b0 + s2 * b1 + c3 * b2 + s3 * b3;
        let off_goes = 2. * (c2 * b1 - s2 * b0) + 3. * (c3 * b3 - s3 * b2);
        let ring = (1. - off * off).max(0.05).sqrt();
        let ring_goes = -(off * off_goes) / ring;
        let mut place = [(v(0.), v(0.)); 3];
        for (i, place) in place.iter_mut().enumerate() {
            let (a, u, w, k) = (self.axis[i], self.ways.0[i], self.ways.1[i], radii[i] * self.out);
            let (here, on) = (c * u + s * w, c * w - s * u);
            *place = (k * (off * a + ring * here), k * (off_goes * a + ring_goes * here + ring * on));
        }
        (place.map(|p| p.0), place.map(|p| p.1))
    }

    /// The angle a place is at, seen from the ball's middle.
    #[inline(always)]
    pub fn toward(&self, place: V3, radii: Way) -> (V, V) {
        let dot = |way: Way| place[0] * (way[0] / radii[0]) + place[1] * (way[1] / radii[1]) + place[2] * (way[2] / radii[2]);
        let (c, s) = (dot(self.ways.0), dot(self.ways.1));
        let over = 1. / length(c, s).max(1e-9);
        (c * over, s * over)
    }

    /// Which way across the ball its circle stands, as it's seen.
    pub fn stands(&self, radii: Way) -> (f32, f32) {
        let a = unit(std::array::from_fn(|i| self.axis[i] / radii[i]));
        (a[0], a[1])
    }
}

/// How a ball so many strands across is wound.
pub struct Winding {
    /// The largest ball it's for, in strands across; and how many it has.
    pub up_to: f32,
    pub across: f32,
    seed: u32,
    /// Groups side by side that fill it, how many strands each has, and how many run along its outline.
    fill: usize,
    fill_of: (f32, f32),
    along: usize,
    /// Loose groups over those, each its own way, and again some along the outline.
    loose: usize,
    loose_of: (f32, f32),
    over: usize,
    /// Single ones on top, and how many of them have another beside them.
    singles: usize,
    pairs: f32,
    wander: f32,
    /// How far under the outline the last ones lie, in half strands (under 0: over it).
    last: f32,
    /// How much less dark it is under a strand: a ball of a few thick ones would look torn.
    pub soft: f32,
    /// How much deeper the grooves of its yarn are: from farther away they'd be lost, and it would be
    /// a smooth cord.
    pub grooves: f32,
    /// Its eyes: how many strands across, how many cross on top, and the seed of each.
    pub eyes: (f32, usize, [u32; 2]),
}

/// The fewer pixels a ball has, the fewer strands: each is still seen as one.
pub const WINDINGS: [Winding; 4] = [
    Winding { up_to: 10.8, across: 8.5, seed: 237, fill: 3, fill_of: (2., 4.), along: 3, loose: 4, loose_of: (1., 2.), over: 3, singles: 4, pairs: 0., wander: 0.055, last: 0.3, soft: 0.25, grooves: 2., eyes: (2., 2, [7, 8]) },
    Winding { up_to: 15.2, across: 13., seed: 407, fill: 5, fill_of: (3., 5.), along: 4, loose: 6, loose_of: (2., 3.), over: 4, singles: 5, pairs: 0.3, wander: 0.06, last: 0.1, soft: 0.1, grooves: 2., eyes: (2.7, 3, [7, 12]) },
    Winding { up_to: 19.8, across: 17.5, seed: 298, fill: 6, fill_of: (5., 7.), along: 5, loose: 7, loose_of: (2.4, 4.), over: 5, singles: 6, pairs: 0.4, wander: 0.063, last: -0.05, soft: 0.04, grooves: 1.6, eyes: (3.2, 4, [16, 19]) },
    Winding { up_to: f32::MAX, across: 22., seed: 202, fill: 7, fill_of: (6., 9.), along: 5, loose: 8, loose_of: (2.6, 4.6), over: 5, singles: 7, pairs: 0.4, wander: 0.065, last: -0.15, soft: 0., grooves: 1.45, eyes: (3.6, 4, [14, 18]) },
];
/// A turn that never comes round to where one was before.
const GOLDEN: f32 = 0.618;

/// A ball while it's wound.
struct Winder {
    chance: Chance,
    /// Half a strand's width.
    half: f32,
    strands: Vec<Strand>,
    /// Where on the outline the last one along it was.
    edge: f32,
}

impl Winder {
    fn lay(&mut self, axis: Way, off: f32, kind: Kind, dim: f32) {
        let strand = Strand::new(&mut self.chance, axis, off, kind, dim);
        self.strands.push(strand);
    }

    /// One along the outline: as far off the middle as it leans, so it's in front all the way.
    fn along(&mut self, lean: (f32, f32), kind: Kind, dim: f32) {
        self.edge += GOLDEN;
        let lean = self.chance.within(lean);
        let off = (lean + self.chance.within((0.06, 0.26))).sin();
        self.lay(round(self.edge * TAU, lean.sin(), 1.), off, Kind { wander: kind.wander * 0.7, ..kind }, dim);
    }

    /// A few turns one after the other, `gap` strands apart: side by side (`fan` 0), or all through
    /// nearly the same two places (1).
    fn turns(&mut self, pole: Way, from: f32, count: usize, gap: f32, fan: f32, kind: Kind, dim: f32) {
        let (u, w) = across(pole);
        let mut at = vec![0.];
        for i in 1..count {
            at.push(at[i - 1] + 2. * self.half * gap * (1. + self.chance.about(0.35)));
        }
        let middle = at[at.len() - 1] / 2.;
        for at in at {
            let (sin, cos) = (from + (at - middle) * fan).sin_cos();
            let axis = along(along(u.map(|x| x * cos), w, sin), pole, self.chance.about(0.12));
            let off = ((at - middle) * (1. - fan)).sin() + self.chance.about(0.3 * self.half);
            self.lay(axis, off, kind, dim);
        }
    }

    fn near(&mut self, way: Way, by: f32) -> Way {
        let off = [self.chance.about(1.), self.chance.about(1.), self.chance.about(1.)];
        along(way, off, by)
    }
}

/// How far `i` is on the way from the first of `count` to the last.
fn part(i: usize, count: usize) -> f32 {
    i as f32 / (count.max(2) - 1) as f32
}

/// The middle of the `i`th of `count` side by side, from -1 to 1.
fn beside(i: usize, count: usize) -> f32 {
    (i as f32 + 0.5) / count as f32 * 2. - 1.
}

impl Winding {
    pub fn wound(&self) -> Vec<Strand> {
        let half = 1. / self.across;
        let kind = Kind { wander: self.wander, uneven: 0.1, shades: 0.035 };
        let mut on = Winder { chance: Chance(self.seed), half, strands: Vec::new(), edge: 0. };
        // Under it all, side by side from end to end.
        let under = (self.across / 1.02).ceil() as usize;
        let pole = round(on.chance.next() * TAU, on.chance.within((0.8, 0.97)), 1.);
        for i in 0..under {
            let axis = on.near(pole, 0.05);
            on.lay(axis, beside(i, under) * 0.97, kind, 0.45);
        }
        on.edge = on.chance.next();
        for _ in 0..self.along {
            on.along((0.05, 0.3), kind, 0.62);
        }
        for i in 0..self.fill {
            let (turn, out, side) = (on.chance.next() * TAU, on.chance.within((0.75, 1.)), on.chance.side());
            let (from, count, fan) = (on.chance.next() * TAU, on.chance.within(self.fill_of).round() as usize, on.chance.within((0., 0.8)));
            on.turns(round(turn, out, side), from, count, 1.12, fan, kind, lerp(0.55, 0.78, part(i, self.fill)));
        }
        // Spread evenly round it, so no side is left out and they're never all one way.
        let (mut turn, mut single) = (on.chance.next(), on.chance.next());
        let mut done = 0;
        for i in 0..self.loose {
            turn += GOLDEN;
            let dim = lerp(0.82, 0.97, part(i, self.loose));
            let (out, count, from) = (on.chance.within((0.8, 1.)), on.chance.within(self.loose_of).round() as usize, on.chance.next() * TAU);
            let (gap, fan) = (1.35 * on.chance.within((0.85, 1.2)), on.chance.within((0.2, 1.)));
            on.turns(round(turn * TAU, out, 1.), from, count, gap, fan, kind, dim);
            while done < ((i + 1) as f32 / self.loose as f32 * self.over as f32).round() as usize {
                on.along((0.06, 0.36), kind, dim);
                done += 1;
            }
        }
        // Each right across it.
        let freely = Kind { wander: self.wander * 1.2, ..kind };
        for _ in 0..self.singles {
            single += GOLDEN;
            let up = on.chance.within((0.08, 0.6));
            let axis = round(single * PI, (1. - up * up).sqrt(), on.chance.side());
            let off = on.chance.about(0.05);
            on.lay(axis, off, freely, 1.);
            if on.chance.next() < self.pairs {
                let axis = on.near(axis, half * 2.1);
                let off = on.chance.about(0.05);
                on.lay(axis, off, freely, 1.);
            }
        }
        // Each lies a little farther out than all before it, so it ends at the outline and never on
        // the ball; the last ones stand out.
        let steps: Vec<f32> = (0..on.strands.len()).map(|i| if i < under { 0.05 } else { 0.2 + on.chance.next().powi(2) * 1.6 }).collect();
        let all: f32 = steps.iter().sum();
        let mut at = 0.;
        for (strand, step) in on.strands.iter_mut().zip(steps) {
            at += step / all;
            strand.out = 1. - half * lerp(1., self.last, at.powf(1.2));
        }
        on.strands
    }
}

/// A small piece wound of the same yarn, half as wide and high as `size` says in half strands: turns
/// around it, `crossing` strands over those at every angle, and `slanted` turns on top, for a long one.
pub fn small(seed: u32, size: (f32, f32), crossing: usize, slanted: usize) -> Vec<Strand> {
    let kind = Kind { wander: 0.04, uneven: 0.08, shades: 0.05 };
    let mut on = Winder { chance: Chance(seed), half: 0., strands: Vec::new(), edge: 0. };
    let under = ((size.1 * 2. / 1.9).round() as usize).max(3);
    for i in 0..under {
        let axis = [0.2 + on.chance.about(0.1), 1., on.chance.about(0.1)];
        on.lay(axis, beside(i, under) * 0.94, kind, 0.8);
    }
    let mut turn = on.chance.next();
    for i in 0..crossing {
        turn += GOLDEN * 0.5 + 0.25;
        let up = on.chance.within((0.05, 0.5)) * if i % 2 == 0 { -1. } else { 1. };
        let off = on.chance.about(0.08);
        on.lay([(turn * PI).cos(), (turn * PI).sin(), up], off, kind, lerp(0.88, 1., part(i, crossing)));
    }
    let mut lean = -on.chance.side();
    let mut order: Vec<(f32, usize)> = (0..slanted).map(|i| (on.chance.next(), i)).collect();
    order.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (_, i) in order {
        lean = -lean;
        let axis = [lean * on.chance.within((0.35, 0.9)) * size.0 / size.1, 1., on.chance.about(0.06)];
        let off = beside(i, slanted) * 0.9 + on.chance.about(0.05);
        let dim = on.chance.within((0.93, 1.));
        on.lay(axis, off, kind, dim);
    }
    let count = on.strands.len();
    for (i, strand) in on.strands.iter_mut().enumerate() {
        strand.out = 1. - lerp(0.3, 0., part(i, count)) / size.0.min(size.1);
    }
    on.strands
}
