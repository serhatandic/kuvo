//! Plush: a thick coat over a soft body, with eyes of felt.
//!
//! Two layers of short fur are laid down once ([`coat`]) and wrapped around any outline; over them
//! long hairs stand each on its own. The light falls on all of it as on one round body.

mod coat;
mod felt;
mod groom;
mod guards;
mod light;
mod strand;

use std::f32::consts::TAU;
use std::sync::OnceLock;

use crate::distance::{Local, eight, lay};
use crate::lanes::*;
use crate::scene::*;
use coat::{BORDER, Coat};
use light::{Light, volume};

/// Room for the fringe within the outline.
const BODY: f32 = 0.905;
/// How far under the body the floor is, and how dark its shadow gets.
const FLOOR: f32 = 0.165;
const SHADOW: f32 = 0.43;
const SHADOW_TINT: Rgb = [0.135, 0.081, 0.065];
/// The shadow right under it and the wide one: how fast each fades across and down, and how dark.
const CONTACT: [f32; 3] = [5.4, 140., 0.188];
const AMBIENT: [f32; 3] = [2.15, 45., 0.119];
/// Between these sizes of the view in points short fur turns into long.
const SHORT: f32 = 220.;
const LONG: f32 = 560.;

/// How much of the way to an icon's short nap this size is.
fn nap(figure: &Figure) -> f32 {
    let scale = (figure.transform.sx * figure.transform.sy).sqrt();
    small(figure.size * scale, (SHORT * LONG).sqrt(), 2. * 9f32.ln() / (LONG / SHORT).ln())
}

pub fn eyes(picture: &mut Picture, figure: &Figure) {
    let nap = nap(figure);
    for (i, eye) in figure.eyes.iter().enumerate() {
        felt::eye(picture, figure, eye, i, nap);
    }
}

/// What the light and the coat ask of an outline in each direction: where its edge is, and the
/// slope, radius and hollows of the soft surface under it.
pub struct Profile([[f32; 4]; DIRECTIONS]);

impl Profile {
    fn new(outline: &Outline) -> Profile {
        const SPAN: usize = 10;
        const STEP: f64 = std::f64::consts::TAU / DIRECTIONS as f64;
        let wrap = |i: usize| i & (DIRECTIONS - 1);
        // Three sliding means are nearly a bell curve.
        let mut soft: Vec<f64> = outline.0.iter().map(|&r| f64::from(r)).collect();
        for _ in 0..3 {
            let mut sum: f64 = (0..=2 * SPAN).map(|i| soft[wrap(i + DIRECTIONS - SPAN)]).sum();
            soft = (0..DIRECTIONS)
                .map(|i| {
                    let mean = sum / (2 * SPAN + 1) as f64;
                    sum += soft[wrap(i + SPAN + 1)] - soft[wrap(i + DIRECTIONS - SPAN)];
                    mean
                })
                .collect();
        }
        Profile(std::array::from_fn(|i| {
            let (r, left, right) = (soft[i], soft[wrap(i + DIRECTIONS - 1)], soft[wrap(i + 1)]);
            let slope = (right - left) / (2. * STEP);
            let second = (right + left - 2. * r) / (STEP * STEP);
            let speed = r * r + slope * slope;
            let hollow = (r * second - speed - slope * slope).max(0.);
            let hollow = if hollow > 0. { hollow / (hollow + 4. * speed * speed.sqrt()) } else { 0. };
            [outline.0[i].max(1e-5), slope as f32, r.max(1e-5) as f32, hollow as f32]
        }))
    }

    /// In a direction, in turns: the edge, the slope, the soft radius and the hollow.
    #[inline(always)]
    fn at(&self, turn: V) -> [V; 4] {
        let index = turn.fract() * DIRECTIONS as f32;
        let whole = index.floor();
        let t = index - whole;
        let mut out = [v(0.); 4];
        for i in 0..LANES {
            let n = whole.0[i] as usize;
            let (a, b) = (&self.0[n & (DIRECTIONS - 1)], &self.0[(n + 1) & (DIRECTIONS - 1)]);
            for (out, (a, b)) in out.iter_mut().zip(a.iter().zip(b)) {
                out.0[i] = a + (b - a) * t.0[i];
            }
        }
        out
    }
}

fn coat() -> &'static Coat {
    static COAT: OnceLock<Coat> = OnceLock::new();
    COAT.get_or_init(Coat::new)
}

pub fn body(picture: &mut Picture, figure: &Figure) {
    let whole = figure.transform;
    let transform = whole.scaled(BODY);
    let nap = nap(figure);
    let pixel = transform.local(picture.pixel);
    let profile = Profile::new(figure.outline);
    let light = Light::new(figure.body, transform, nap, pixel, figure.clock);
    fur(picture, figure, transform, &profile, &light, nap, pixel);
    let pixels = VIEW * (whole.sx * whole.sy).sqrt() / picture.pixel;
    guards::draw(picture, transform, &profile, &light, pixels, nap, pixel);
}

/// Under the body: the shadow it throws on the floor, once it's large enough for one.
struct Ground {
    x: f32,
    y: f32,
    wide: f32,
    depth: f32,
}

impl Ground {
    fn new(figure: &Figure, transform: Transform, nap: f32) -> Ground {
        let whole = figure.transform;
        let (sin, cos) = whole.roll.sin_cos();
        let (dx, dy) = (sin * whole.sx, cos * whole.sy);
        let floor = (0..DIRECTIONS).fold(0f32, |floor, i| {
            let (x, y) = Outline::direction(i);
            floor.max(figure.outline.0[i] * (x * dx + y * dy))
        });
        Ground { x: whole.x, y: whole.y + floor * BODY + FLOOR * transform.sy, wide: transform.sx, depth: SHADOW * (1. - nap) * clamp01(transform.sy) }
    }

    #[inline(always)]
    fn at(&self, x: V, y: f32) -> V {
        let (qx, qy) = ((x - self.x) * (1. / self.wide), (y - self.y) / self.wide);
        let (qx, qy) = (qx * qx, qy * qy);
        let of = |[across, down, dark]: [f32; 3]| (-(qx * across + qy * down)).exp() * dark;
        (of(CONTACT) + of(AMBIENT)) * self.depth
    }
}

/// How rough the coat is at a place: how far its hairs stand out there, and what shows between.
#[inline(always)]
fn relief(coat: &Coat, disk: (V, V), height: V, level: f32, toward: (f32, f32)) -> (V, V) {
    let mut out = (v(0.), v(0.));
    for i in 0..LANES {
        let (x, y) = (disk.0.0[i], disk.1.0[i]);
        let here = coat.sample(x, y, level);
        let ahead = coat.sample(x + toward.0, y + toward.1, level);
        let loft = here[2] / here[3].max(0.001);
        let slope = loft * ahead[3] - ahead[2];
        let height = height.0[i];
        out.0.0[i] = height + 0.18 * (height - loft) - (loft - height).max(0.) * 0.34 + slope * 0.5;
        out.1.0[i] = 1. - here[3];
    }
    out
}

fn fur(picture: &mut Picture, figure: &Figure, transform: Transform, profile: &Profile, light: &Light, nap: f32, pixel: f32) {
    let coat = coat();
    let ground = Ground::new(figure, transform, nap);
    let local = Local::new(transform, picture.pixel);
    let reach = figure.outline.reach() * BORDER;
    let (mut xs, mut ys) = picture.covered(transform, (0., 0.), (reach, reach));
    if ground.depth > 0.001 {
        (xs, ys) = (0..picture.width, 0..picture.height);
    }
    // A pixel's colours come in fours, as a graphics card has them: how the coat changes across
    // four says from how far away it's seen.
    ys.start &= !1;
    let level = (pixel.max(0.0284) * Coat::TEXELS).log2();
    let (sin, cos) = transform.roll.sin_cos();
    let toward = ((cos * light::FROM.0 + sin * light::FROM.1) * 0.044, (cos * light::FROM.1 - sin * light::FROM.0) * 0.044);
    for top in ys.clone().step_by(2) {
        for x in xs.clone().step_by(LANES) {
            let sx = eight(picture, x);
            let rows = [0, 1].map(|n| {
                let sy = picture.scene_y(top + n);
                let (px, py) = local.of(sx, sy);
                let (wind_x, wind_y) = light.wind(px, py);
                let (mx, my) = (px - wind_x, py - wind_y);
                let around = profile.at(atan2(my, mx + 1e-8) * (1. / TAU));
                let far = length(mx, my);
                let inward = 1. / mix(1., around[0], (far / around[0]).sat());
                let disk = (mx * inward, my * inward);
                (sy, (mx, my), around, disk, length(disk.0, disk.1))
            });
            let across = |a: V| V(std::array::from_fn(|i| a.0[i | 1] - a.0[i & !1]));
            for n in 0..2 {
                let row = top + n;
                if row >= picture.height {
                    continue;
                }
                let (sy, material, around, disk, r) = &rows[n];
                let mut color = v3([0.; 3]);
                let mut alpha = v(0.);
                if r.least() < BORDER {
                    let fine = v(pixel) / around[0];
                    let rough = {
                        let down = |f: fn(&(f32, (V, V), [V; 4], (V, V), V)) -> V| f(&rows[1]) - f(&rows[0]);
                        let aside = length(across(disk.0), across(disk.1));
                        let below = length(down(|r| r.3.0), down(|r| r.3.1));
                        (aside.max(below), length(across(*r), down(|r| r.4)))
                    };
                    let from = (rough.0.max(1e-9) * Coat::TEXELS).log2() - 1.03 * nap;
                    let mut texel = [v(0.); 4];
                    for i in 0..LANES {
                        if r.0[i] < BORDER {
                            let t = coat.sample(disk.0.0[i], disk.1.0[i], from.0[i]);
                            (0..4).for_each(|c| texel[c].0[i] = t[c]);
                        }
                    }
                    let soft = fine.max(rough.1) * 0.81;
                    let covered = 1. - smoothstep(-soft, soft, *r - 1.055);
                    let blend = mix(nap * 0.25, 1., smoothstep(0.045, 0.22, fine));
                    alpha = mix(texel[3], covered, blend);
                    alpha = alpha.and(alpha.gt(0.001));
                    if alpha.largest() > 0. {
                        let whole = 1. / texel[3].max(0.001);
                        let (raised, thin) = relief(coat, *disk, texel[2] * whole, level, toward);
                        let surface = volume(*material, around);
                        let lies = (texel[0] * whole * 2. - 1., texel[1] * whole * 2. - 1.);
                        color = light.on(surface, lies, raised, thin).map(|c| c * alpha);
                    }
                }
                if ground.depth > 0.001 {
                    let dark = ground.at(sx, *sy) * (1. - alpha);
                    for (color, tint) in color.iter_mut().zip(SHADOW_TINT) {
                        *color += dark * tint;
                    }
                    alpha += dark;
                }
                lay(picture, row, x, xs.end, color, alpha);
            }
        }
    }
}
