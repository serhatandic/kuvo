//! A hair's own curve and taper, the same for the ones laid down once and the ones that move, and
//! the ribbon it's drawn as.

use std::f32::consts::TAU;

use super::groom::Hair;
use crate::lanes::*;

/// Eight hairs side by side.
pub struct Eight {
    pub root: (V, V),
    pub guide: (V, V),
    pub bend: V,
    pub phase: V,
    pub loft: V,
    pub width: V,
    pub flex: V,
    pub turn: V,
    /// The sine and cosine of where its waves start.
    wave: (V, V),
    tip: (V, V),
}

const WAVES: f32 = 8.5;
const TIP_WAVES: f32 = 1.69;

impl Eight {
    /// (Fewer than eight at the end: the last again, for whoever draws them to leave out.)
    pub fn of(hairs: &[Hair]) -> Eight {
        let take = |f: fn(&Hair) -> f32| V(std::array::from_fn(|i| f(&hairs[i.min(hairs.len() - 1)])));
        let phase = take(|h| h.phase);
        let (start, tip) = (phase * TAU, phase * TAU * TIP_WAVES);
        Eight {
            root: (take(|h| h.root[0]), take(|h| h.root[1])),
            guide: (take(|h| h.guide[0]), take(|h| h.guide[1])),
            bend: take(|h| h.bend),
            phase,
            loft: take(|h| h.loft),
            width: take(|h| h.width),
            flex: take(|h| h.flex),
            turn: take(|h| h.turn),
            wave: (start.sin(), start.cos()),
            tip: (tip.sin(), tip.cos()),
        }
    }

    /// At `t` of the way from root to tip: the place from the root, the way it runs there, and how
    /// far it stands off the skin.
    #[inline(always)]
    pub fn at(&self, t: f32, dir: (V, V), curvature: f32) -> ((V, V), (V, V), V) {
        let across = (dir.1 * curvature, -dir.0 * curvature);
        // (Of a sum of angles, one the same for all of them.)
        let ahead = |(sin, cos): (V, V), by: f32| {
            let (s, c) = by.sin_cos();
            (sin * c + cos * s, cos * c - sin * s)
        };
        let (phi_sin, phi_cos) = ahead(self.wave, t * WAVES);
        let (tip_sin, tip_cos) = ahead(self.tip, t * WAVES * TIP_WAVES);
        let (arch_sin, arch_cos) = (0.5 * TAU * t).sin_cos();
        let bend = self.bend * arch_sin + 0.024 * (phi_sin - self.wave.0) + 0.013 * t * tip_sin;
        let turn = self.bend * (0.5 * TAU * arch_cos) + 0.024 * WAVES * phi_cos + 0.013 * (tip_sin + tip_cos * (t * WAVES * TIP_WAVES));
        let limit = 1. / (1. + bend.abs() * (1. / 0.365));
        let run = turn * limit * limit;
        let tangent = (dir.0 + across.0 * run, dir.1 + across.1 * run);
        let off = bend * limit;
        let place = (dir.0 * t + across.0 * off, dir.1 * t + across.1 * off);
        let loft = self.loft + 0.165 * t + 0.025 * ahead(self.wave, t * 11.).0;
        (place, tangent, loft)
    }

    /// Its two edges about the middle at `t`, at least `pixel` to either side, and how much of that
    /// is hair. The way it runs comes back as long as 1.
    #[inline(always)]
    pub fn edges(&self, t: f32, tangent: &mut (V, V), wide: f32, pixel: f32) -> ((V, V), V) {
        let long = length(tangent.0, tangent.1).max(1e-7);
        *tangent = (tangent.0 / long, tangent.1 / long);
        let width = self.width * (wide * (1. - 0.84 * t * t));
        let span = width.max(pixel);
        ((-tangent.1 * span, tangent.0 * span), width / span)
    }
}

/// Twice the angle a way has: the same both ways along a hair.
#[inline(always)]
pub fn axis(n: (V, V)) -> (V, V) {
    (n.0 * n.0 - n.1 * n.1, 2. * n.0 * n.1)
}

/// One cut through a ribbon: its two edges in pixels, and its colour and opacity there.
#[derive(Clone, Copy, Default)]
pub struct Cut {
    pub edges: [[f32; 2]; 2],
    pub color: [f32; 4],
}

/// Corners lie on this fine a grid, as a graphics card has it, so what two triangles share is the
/// same for both and no pixel is drawn twice or missed.
const GRID: f32 = 256.;

/// Draws the ribbon through `cuts` within a picture `width` wide and the `rows` of it given,
/// handing on each pixel's colour and opacity, faded towards its edges from `fade.0` to `fade.1`.
#[inline(always)]
pub fn ribbon(cuts: &[Cut], fade: (f32, f32), width: usize, rows: &std::ops::Range<usize>, mut put: impl FnMut(usize, usize, [f32; 4])) {
    let fixed = |p: [f32; 2]| [(p[0] * GRID).round_ties_even() as i32, (p[1] * GRID).round_ties_even() as i32];
    let mut a = [fixed(cuts[0].edges[0]), fixed(cuts[0].edges[1])];
    let across = 1. / (fade.1 - fade.0);
    for pair in cuts.windows(2) {
        let b = [fixed(pair[1].edges[0]), fixed(pair[1].edges[1])];
        let (from, to) = (pair[0].color, pair[1].color);
        // Each half: its corners, and how a corner's share says where a pixel is along and across.
        for (corners, second) in [([a[0], a[1], b[0]], false), ([a[1], b[0], b[1]], true)] {
            let [p, q, r] = corners;
            let area = (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0]);
            if area == 0 {
                continue;
            }
            let flip = area.signum();
            let half = GRID as i32 / 2;
            // The pixels whose middles are within its bounds.
            let low = |n: i32| (n - half + GRID as i32 - 1).div_euclid(GRID as i32);
            let high = |n: i32| (n - half).div_euclid(GRID as i32);
            let x0 = low(p[0].min(q[0]).min(r[0])).max(0);
            let x1 = high(p[0].max(q[0]).max(r[0])).min(width as i32 - 1);
            let y0 = low(p[1].min(q[1]).min(r[1])).max(rows.start as i32);
            let y1 = high(p[1].max(q[1]).max(r[1])).min(rows.end as i32 - 1);
            if x0 > x1 || y0 > y1 {
                continue;
            }
            // How far a pixel's middle is over a side: whole numbers, so none is on both sides.
            let side = |m: [i32; 2], n: [i32; 2]| {
                let (dx, dy) = ((n[0] - m[0]) * flip, (n[1] - m[1]) * flip);
                // (On the side itself: only a top or a left one has it.)
                let own = i32::from(!(dy < 0 || (dy == 0 && dx > 0)));
                (dx, dy, dx * (y0 * GRID as i32 + half - m[1]) - dy * (x0 * GRID as i32 + half - m[0]), own)
            };
            let (s0, s1, s2) = (side(q, r), side(r, p), side(p, q));
            let whole = 1. / area.abs() as f32;
            let step = GRID as i32;
            for y in y0..=y1 {
                let down = (y - y0) * step;
                let (mut w0, mut w1, mut w2) = (s0.2 + s0.0 * down, s1.2 + s1.0 * down, s2.2 + s2.0 * down);
                for x in x0..=x1 {
                    if w0 >= s0.3 && w1 >= s1.3 && w2 >= s2.3 {
                        let (along, over) = if second {
                            (1. - w0 as f32 * whole, 1. - 2. * w1 as f32 * whole)
                        } else {
                            (w2 as f32 * whole, 2. * w1 as f32 * whole - 1.)
                        };
                        let u = ((over.abs() - fade.0) * across).clamp(0., 1.);
                        let mix = |i: usize| from[i] + (to[i] - from[i]) * along;
                        let alpha = mix(3) * (1. - u * u * (3. - 2. * u));
                        put(x as usize, y as usize, [mix(0) * alpha, mix(1) * alpha, mix(2) * alpha, alpha]);
                    }
                    w0 -= s0.1 * step;
                    w1 -= s1.1 * step;
                    w2 -= s2.1 * step;
                }
            }
        }
        a = b;
    }
}
