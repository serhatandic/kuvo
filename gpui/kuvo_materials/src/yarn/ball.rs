//! A wound ball worked out once: each strand a tube of yarn round it, met where the eye meets it. To
//! draw it is then only to turn, squash and light what's kept here.

use std::ops::Range;

use super::sheet::{Levels, Sheet, texel};
use super::winding::Strand;
use super::wool::{FINE, REACH, Yarn, yarn};
use crate::lanes::*;
use crate::scene::lerp;

/// How far a strand's shade reaches, in half strands, how fast it fades, and how much less far it does
/// on the side toward the light.
const SHADE: (f32, f32, f32) = (1.5, 1.4, 0.35);
/// The way the light comes from, as it's seen.
const FROM: (f32, f32) = (-0.628, -0.778);
/// How much thicker and thinner a strand gets along itself.
const SWELL: f32 = 0.06;
/// Which strands pass a place is known for squares of so many pixels.
const SQUARE: usize = LANES;

/// How a ball looks: how far in from its outline its inside begins (in half strands) and how light
/// that is, how dark it gets under a strand, how much of the strands' loose hairs stands off them, and
/// how much deeper their grooves are than the yarn's own.
pub struct Looks {
    pub from: f32,
    pub light: f32,
    pub shade: f32,
    pub hairs: f32,
    pub grooves: f32,
}

pub struct Ball {
    pub levels: Levels,
    /// From its middle to its corner, and to its outline.
    middle: (f32, f32),
    pub radius: (f32, f32),
}

/// Where eight pixels meet a strand.
struct Met {
    /// Which of them pass it behind the ball's middle.
    behind: Mask,
    /// How far from the strand's middle they are, in half widths, as it's seen and across it.
    off: V,
    across: V,
    along: V,
    /// How much of its length a pixel takes in.
    wide: V,
    /// How much of it and of its shade is seen, past what lies before it.
    seen: V,
    shades: V,
    /// The way it goes, and the way across it.
    goes: (V, V),
    side: (V, V),
    /// How far the shade it throws reaches.
    reach: V,
}

/// What's seen of eight pixels, from the top down: so far; and how much of the light and of the pixel
/// is left for what's under that.
struct Down {
    sum: [V; 3],
    lit: V,
    open: V,
}

struct Making<'a> {
    yarn: &'static Yarn,
    strands: &'a [Strand],
    looks: Looks,
    radii: [f32; 3],
    middle: (f32, f32),
    size: (usize, usize),
    /// The strands that pass each square, and how long each is up to each of its 64 parts.
    near: Vec<Vec<u16>>,
    long: Vec<[f32; 65]>,
}

impl Ball {
    /// `strands` around a ball so many half strands wide and high (each side of its middle).
    pub fn new(strands: &[Strand], half: (f32, f32), looks: Looks) -> Ball {
        let making = Making::new(strands, half, looks);
        let (width, height) = making.size;
        let mut texels = vec![[0u8; 4]; width * height];
        let bands = std::thread::available_parallelism().map_or(1, usize::from).clamp(1, 8);
        let rows = height.div_ceil(bands).next_multiple_of(SQUARE);
        std::thread::scope(|scope| {
            for (band, texels) in texels.chunks_mut(rows * width).enumerate() {
                let making = &making;
                scope.spawn(move || making.draw(band * rows..band * rows + texels.len() / width, texels));
            }
        });
        // (Its strands' bumps make it larger than what they're wound on: it's kept for as large as it is.)
        let covered = texels.iter().map(|t| u32::from(t[3])).sum::<u32>() as f32 / 255.;
        let [rx, ry, _] = making.radii;
        let larger = (covered / (std::f32::consts::PI * rx * ry)).sqrt();
        Ball { levels: Levels::new(Sheet { width, height, texels }), middle: making.middle, radius: (rx * larger, ry * larger) }
    }

    /// Where a place is in its texels, its outline at 1.
    #[inline(always)]
    pub fn place(&self, x: V, y: V) -> (V, V) {
        (x * self.radius.0 + self.middle.0, y * self.radius.1 + self.middle.1)
    }
}

impl Making<'_> {
    fn new(strands: &[Strand], half: (f32, f32), looks: Looks) -> Making<'_> {
        let radii = [half.0 * FINE, half.1 * FINE, half.0.min(half.1) * FINE];
        let room = (FINE * 1.6).ceil() + 2.;
        let middle = ((radii[0] + room).ceil(), (radii[1] + room).ceil());
        let size = (2 * middle.0 as usize, 2 * middle.1 as usize);
        let across = size.0.div_ceil(SQUARE);
        let mut near = vec![Vec::new(); across * size.1.div_ceil(SQUARE)];
        let mut long = Vec::with_capacity(strands.len());
        for (n, strand) in strands.iter().enumerate() {
            const STEPS: usize = 160;
            let reach = FINE * strand.wide * (1. + SWELL) * REACH.max(1. + SHADE.0 * (1. + SHADE.2)) + SQUARE as f32;
            for from in (0..STEPS).step_by(LANES) {
                let angle = V(std::array::from_fn(|i| (from + i) as f32 / STEPS as f32 * std::f32::consts::TAU));
                let ([x, y, z], _) = strand.at((angle.cos(), angle.sin()), radii);
                for i in (0..LANES).filter(|&i| z.0[i] > -0.45 * radii[2]) {
                    let squares = |at: f32, count: usize| {
                        let on = |at: f32| (at / SQUARE as f32).floor().max(0.) as usize;
                        on(at - reach)..(on(at + reach) + 1).min(count)
                    };
                    for row in squares(y.0[i] + middle.1, size.1.div_ceil(SQUARE)) {
                        for column in squares(x.0[i] + middle.0, across) {
                            let near = &mut near[row * across + column];
                            if near.last() != Some(&(n as u16)) {
                                near.push(n as u16);
                            }
                        }
                    }
                }
            }
            let mut so_far = [0f32; 65];
            let mut was = [0f32; 3];
            for (i, far) in so_far.iter_mut().enumerate() {
                let angle = v(i as f32 / 64. * std::f32::consts::TAU);
                let at = strand.at((angle.cos(), angle.sin()), radii).0.map(|x| x.0[0]);
                let step = if i == 0 { 0. } else { at.iter().zip(was).map(|(a, b)| (a - b) * (a - b)).sum::<f32>().sqrt() / FINE };
                (*far, was) = (step, at);
            }
            (1..65).for_each(|i| so_far[i] += so_far[i - 1]);
            long.push(so_far);
        }
        Making { yarn: yarn(), strands, looks, radii, middle, size, near, long }
    }

    fn draw(&self, rows: Range<usize>, texels: &mut [[u8; 4]]) {
        let width = self.size.0;
        let mut behind = Vec::new();
        for (row, line) in rows.zip(texels.chunks_mut(width)) {
            for (square, eight) in line.chunks_mut(LANES).enumerate() {
                let near = &self.near[row / SQUARE * width.div_ceil(SQUARE) + square];
                if near.is_empty() {
                    continue;
                }
                let x = V(std::array::from_fn(|i| (square * LANES + i) as f32 + 0.5 - self.middle.0));
                let seen = self.seen(x, v(row as f32 + 0.5 - self.middle.1), near, &mut behind);
                for (i, texel_) in eight.iter_mut().enumerate() {
                    *texel_ = texel(seen.map(|c| c.0[i]));
                }
            }
        }
    }

    fn seen(&self, x: V, y: V, near: &[u16], behind: &mut Vec<(usize, Met)>) -> [V; 4] {
        let [rx, ry, rz] = self.radii;
        let Looks { from, light, shade, .. } = self.looks;
        let far = length(x * (1. / rx), y * (1. / ry));
        let edge = smoothstep(0.8, 1., far);
        let inner = length(x * (1. / (rx - from * FINE)), y * (1. / (ry - from * FINE)));
        // (As far down as anything's looked for: to the inside, or just past the ball's middle.)
        let bottom = inner.lt(1.).pick((rz - from * FINE) * (1. - inner * inner).max(0.).sqrt(), v(-0.3 * rz));
        let dark = shade * (1. - 0.35 * edge);
        let mut down = Down { sum: [v(0.); 3], lit: v(1.), open: v(1.) };
        behind.clear();
        // The last one wound is on top. What passes behind the ball lies under all of it.
        for &n in near.iter().rev() {
            let n = usize::from(n);
            let Some(met) = self.meet(n, x, y, far, bottom) else { continue };
            self.lay(&mut down, n, &met, 1. - v(1.).and(met.behind), dark, edge);
            if met.behind.any() {
                behind.push((n, met));
            }
            if down.open.largest() < 0.004 {
                break;
            }
        }
        for (n, met) in behind.iter() {
            self.lay(&mut down, *n, met, v(1.).and(met.behind), dark, edge);
        }
        let covered = ((1. - inner) * (rz - from * FINE) + 0.5).sat();
        [down.sum[0] + down.lit * mix(light, 0.25, edge), down.sum[1], down.sum[2], 1. - down.open * (1. - covered)]
    }

    /// Goes down onto a strand from above it, as far as it's surely still off it each time.
    #[inline(always)]
    fn meet(&self, n: usize, x: V, y: V, far: V, bottom: V) -> Option<Met> {
        let (strand, radii) = (&self.strands[n], self.radii);
        let half = FINE * strand.wide;
        let mut z = radii[2] * ((1. + 1.6 * FINE / radii[2]).powi(2) - far * far).max(0.).sqrt() + FINE * 0.5;
        let (mut least, mut up, mut at) = (v(1e9), z, (v(1.), v(0.)));
        let (mut going, mut hit) = (Mask([u32::MAX; LANES]), Mask([0; LANES]));
        for _ in 0..48 {
            going = going.both(z.gt(bottom - 1.5 * FINE));
            if !going.any() {
                break;
            }
            let (mut c, mut s) = strand.toward([x, y, z], radii);
            let ([cx, cy, cz], [gx, gy, gz]) = strand.at((c, s), radii);
            let on = (((x - cx) * gx + (y - cy) * gy + (z - cz) * gz) / (gx * gx + gy * gy + gz * gz)).clamp(-0.3, 0.3);
            (c, s) = (c - s * on, s + c * on);
            let over = 1. / length(c, s);
            (c, s) = (c * over, s * over);
            let ([cx, cy, cz], _) = strand.at((c, s), radii);
            let (dx, dy, dz) = (x - cx, y - cy, z - cz);
            let off = (dx * dx + dy * dy + dz * dz).sqrt() - half;
            let closer = going.both(off.lt(least));
            (least, up) = (closer.pick(off, least), closer.pick(z, up));
            at = (closer.pick(c, at.0), closer.pick(s, at.1));
            let met = going.both(off.lt(0.02 * FINE));
            (hit, going) = (hit.either(met), going.either(met));
            z -= (off * 0.92).max(0.04 * FINE);
        }
        if least.least() > FINE * (REACH - 1.).max(SHADE.0 * (1. + SHADE.2)) {
            return None;
        }
        let ([cx, cy, cz], [gx, gy, gz]) = strand.at(at, radii);
        let over = 1. / (gx * gx + gy * gy + gz * gz).sqrt().max(1e-9);
        let (gx, gy, gz) = (gx * over, gy * over, gz * over);
        let (nx, ny, nz) = (x - cx, y - cy, up - cz);
        let over = 1. / (nx * nx + ny * ny + nz * nz).sqrt().max(1e-9);
        let (nx, ny, nz) = (nx * over, ny * over, nz * over);
        // Toward the edge the eye looks along the ball, past the wool lying before it: only what
        // stands out above that is seen.
        let (ox, oy, oz) = (cx * (1. / radii[0].powi(2)), cy * (1. / radii[1].powi(2)), cz * (1. / radii[2].powi(2)));
        let over = 1. / (ox * ox + oy * oy + oz * oz).sqrt().max(1e-9);
        let out = (nx * ox + ny * oy + nz * oz) * over;
        let low = mix(0.3, -1.4, smoothstep(0.2, 0.62, oz * over));
        let shades = smoothstep(low - 1.2, low - 0.1, out);
        if shades.largest() <= 0. {
            return None;
        }
        let (sx, sy) = strand.stands(radii);
        let (sx, sy) = (0.06 * sx - gy, 0.06 * sy + gx);
        let over = 1. / length(sx, sy).max(1e-9);
        let side = (sx * over, sy * over);
        // (Where on it that is, in half strands.)
        let turn = atan2(at.1, at.0) * (64. / std::f32::consts::TAU);
        let along = V(std::array::from_fn(|i| {
            let turn = if turn.0[i] < 0. { turn.0[i] + 64. } else { turn.0[i] };
            let from = (turn as usize).min(63);
            lerp(self.long[n][from], self.long[n][from + 1], turn - from as f32)
        }));
        let swell = 1. + SWELL * ((along * 0.31 + strand.phase).sin() + (along * 0.73 + 2. * strand.phase).sin());
        let flat = hit.pick(length(nx, ny), 1. + least.max(0.) / half);
        let across = ((nx * side.0 + ny * side.1) * hit.pick(v(1.), flat)).clamp(-REACH, REACH);
        let steep = nz.max(0.12);
        let wide = length(gx - gz * nx / steep, gy - gz * ny / steep);
        let facing = (nx * FROM.0 + ny * FROM.1).and(flat.gt(0.5));
        let over = 1. / length(gx, gy).max(1e-9);
        Some(Met {
            behind: up.lt(0.), off: flat / swell, across: across / swell, along: along + strand.phase, wide,
            seen: smoothstep(low - 0.3, low + 0.12, out), shades, goes: (gx * over, gy * over), side, reach: half * SHADE.0 * (1. - SHADE.2 * facing),
        })
    }

    /// Lays a strand under all that's over it, where `here` says.
    #[inline(always)]
    fn lay(&self, down: &mut Down, n: usize, met: &Met, here: V, dark: V, edge: V) {
        let strand = &self.strands[n];
        let Met { off, across, .. } = *met;
        let [light, along, sideways, covered] = self.yarn.at(met.along, across, met.wide);
        let mut covers = covered;
        // (Seen from its end, it's as far from its middle as it's seen to be.)
        let ends = (off - across.abs()).gt(0.04);
        if ends.any() {
            let there = self.yarn.at(met.along, across.lt(0.).pick(-off, off), met.wide)[3];
            covers = ends.pick(off.gt(1.).pick(there, there.and(covered.gt(0.))), covers);
        }
        let hairs = smoothstep(0.25, 0.8, across.abs() / off.max(1e-6)) * mix(1., self.looks.hairs, smoothstep(1., 1.15, off));
        let covers = covers * (1. / 255.) * met.seen * off.gt(1.).pick(hairs, v(1.)) * here;
        let seen = super::sheet::Seen::of([light, along, sideways, covered]);
        let round = |off: V| 1. - 0.3 * smoothstep(0.5, 1.05, off);
        let even = self.yarn.even(across);
        let light = (even + (seen.light - even) * self.looks.grooves + strand.tone).max(0.) * (round(off) / round(across.abs())) * mix(strand.dim, 0.97, edge * 0.8);
        let across = seen.faces.1 + 0.24 * across;
        let over = [light, seen.faces.0 * met.goes.0 + across * met.side.0, seen.faces.0 * met.goes.1 + across * met.side.1];
        for (i, (sum, over)) in down.sum.iter_mut().zip(over).enumerate() {
            *sum += covers * over * if i == 0 { down.lit } else { down.open };
        }
        let near = 1. - ((off - 0.85) * (FINE * strand.wide) / met.reach).sat();
        let left = 1. - covers;
        down.lit = down.lit * left * (1. - met.shades * dark * near.powf(SHADE.1) * here);
        down.open = down.open * left;
    }
}
