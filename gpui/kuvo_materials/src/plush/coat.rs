//! The two lower layers, laid down once on a disk and kept with smaller copies of themselves, so a
//! small face sees the same fur from further away.
//!
//! Each texel is the way the hair there lies (as twice its angle), how high it stands, and its
//! opacity.

use super::groom::{Layer, hairs};
use super::strand::{Cut, Eight, axis, ribbon};
use crate::lanes::*;

/// Half the coat's width in radii of the disk: its fringe reaches past the edge.
pub const BORDER: f32 = 1.34;
const SIZE: usize = 832;
const UNDERFUR: usize = 9664;
const PILE: usize = 20536;
const SEGMENTS: usize = 5;
const WIDE: f32 = 1.59;

struct Level {
    size: usize,
    texels: Vec<[u8; 4]>,
}

pub struct Coat {
    levels: Vec<Level>,
}

impl Coat {
    /// Its texels across a radius of the disk.
    pub const TEXELS: f32 = SIZE as f32 / (2. * BORDER);

    pub fn new() -> Coat {
        let texel = 2. * BORDER / SIZE as f32;
        let mut texels = vec![[0f32; 4]; SIZE * SIZE];
        for (i, under) in texels.iter_mut().enumerate() {
            let at = |n: usize| (n as f32 + 0.5) * texel - BORDER;
            let edge = at(i % SIZE).hypot(at(i / SIZE)) - 1.;
            let t = ((edge + 0.07) / 0.082).clamp(0., 1.);
            let alpha = 1. - t * t * (3. - 2. * t);
            *under = [0.5 * alpha, 0.5 * alpha, 0.485 * alpha, alpha].map(|c| (c * 255. + 0.5).floor());
        }
        // In bands side by side: each draws every hair in order, as far as it's in the band.
        let layers = [hairs(UNDERFUR, Layer::Underfur), hairs(PILE, Layer::Pile)];
        let bands = std::thread::available_parallelism().map_or(1, usize::from).clamp(1, 8);
        let rows = SIZE.div_ceil(bands);
        std::thread::scope(|scope| {
            for (band, texels) in texels.chunks_mut(rows * SIZE).enumerate() {
                let layers = &layers;
                scope.spawn(move || {
                    let first = band * rows;
                    let rows = first..first + texels.len() / SIZE;
                    layers.iter().for_each(|hairs| lay(hairs, texel, &rows, texels));
                });
            }
        });
        let mut levels = vec![Level { size: SIZE, texels: texels.into_iter().map(|t| t.map(|c| c as u8)).collect() }];
        while levels[levels.len() - 1].size > 1 {
            let next = halved(&levels[levels.len() - 1]);
            levels.push(next);
        }
        Coat { levels }
    }

    /// The coat at a place on the disk, from as far away as `level` says (each one half the size).
    #[inline(always)]
    pub fn sample(&self, x: f32, y: f32, level: f32) -> [f32; 4] {
        let level = level.clamp(0., (self.levels.len() - 1) as f32);
        let near = level as usize;
        let t = level - near as f32;
        let (u, v) = (0.5 + x / (2. * BORDER), 0.5 + y / (2. * BORDER));
        let a = self.levels[near].at(u, v);
        if t == 0. {
            return a;
        }
        let b = self.levels[near + 1].at(u, v);
        std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
    }
}

impl Level {
    #[inline(always)]
    fn at(&self, u: f32, v: f32) -> [f32; 4] {
        let last = self.size as i32 - 1;
        let (x, y) = (u * self.size as f32 + 0.5, v * self.size as f32 + 0.5);
        // (Never under 0 where it's asked: a place off the disk is kept to its edge.)
        let (x, y) = (x.max(0.), y.max(0.));
        let (ix, iy) = (x as i32, y as i32);
        let (fx, fy) = (x - ix as f32, y - iy as f32);
        let at = |n: i32| n.clamp(0, last) as usize;
        let (x0, x1, y0, y1) = (at(ix - 1), at(ix), at(iy - 1) * self.size, at(iy) * self.size);
        let (a, b, c, d) = (self.texels[y0 + x0], self.texels[y0 + x1], self.texels[y1 + x0], self.texels[y1 + x1]);
        let (wa, wb, wc, wd) = ((1. - fx) * (1. - fy), fx * (1. - fy), (1. - fx) * fy, fx * fy);
        std::array::from_fn(|i| (f32::from(a[i]) * wa + f32::from(b[i]) * wb + f32::from(c[i]) * wc + f32::from(d[i]) * wd) * (1. / 255.))
    }
}

fn halved(of: &Level) -> Level {
    let size = (of.size / 2).max(1);
    let texels = (0..size * size)
        .map(|i| {
            let (x, y) = (i % size * 2, i / size * 2);
            std::array::from_fn(|c| {
                let at = |x: usize, y: usize| u32::from(of.texels[y.min(of.size - 1) * of.size + x.min(of.size - 1)][c]);
                ((at(x, y) + at(x + 1, y) + at(x, y + 1) + at(x + 1, y + 1) + 2) / 4) as u8
            })
        })
        .collect();
    Level { size, texels }
}

fn lay(hairs: &[super::groom::Hair], texel: f32, rows: &std::ops::Range<usize>, texels: &mut [[f32; 4]]) {
    let mut cuts = [[Cut::default(); SEGMENTS + 1]; LANES];
    for some in hairs.chunks(LANES) {
        let eight = Eight::of(some);
        for s in 0..=SEGMENTS {
            let t = s as f32 / SEGMENTS as f32;
            let (place, mut tangent, loft) = eight.at(t, eight.guide, 1.);
            let (off, hair) = eight.edges(t, &mut tangent, WIDE, texel);
            let (x, y) = ((eight.root.0 + place.0 + BORDER) / texel, (eight.root.1 + place.1 + BORDER) / texel);
            let off = (off.0 / texel, off.1 / texel);
            let lies = axis(tangent);
            let (r, g, b, a) = (lies.0 * 0.5 + 0.5, lies.1 * 0.5 + 0.5, loft.sat(), hair * (0.92 - 0.29 * t * t));
            for (i, cuts) in cuts.iter_mut().enumerate() {
                cuts[s] = Cut {
                    edges: [[x.0[i] - off.0.0[i], y.0[i] - off.1.0[i]], [x.0[i] + off.0.0[i], y.0[i] + off.1.0[i]]],
                    color: [r.0[i], g.0[i], b.0[i], a.0[i]],
                };
            }
        }
        for cuts in &cuts[..some.len()] {
            let tall = cuts.iter().fold((f32::MAX, f32::MIN), |(lo, hi), cut| {
                let (a, b) = (cut.edges[0][1], cut.edges[1][1]);
                (lo.min(a).min(b), hi.max(a).max(b))
            });
            if tall.1 < rows.start as f32 || tall.0 > rows.end as f32 {
                continue;
            }
            ribbon(cuts, (0.48, 1.04), SIZE, rows, |x, y, color| {
                let under = &mut texels[(y - rows.start) * SIZE + x];
                let left = 1. - color[3];
                for (under, color) in under.iter_mut().zip(color) {
                    *under = ((color * 255. + *under * left + 0.5) as i32) as f32;
                }
            });
        }
    }
}
