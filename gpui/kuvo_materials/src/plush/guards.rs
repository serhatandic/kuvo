//! The long hairs over the coat, each drawn on its own and stirring a little.

use std::f32::consts::TAU;
use std::sync::OnceLock;

use super::Profile;
use super::groom::{Hair, Layer, hairs};
use super::light::{Light, volume};
use super::strand::{Cut, Eight, axis, ribbon};
use crate::lanes::*;
use crate::scene::*;

const MOST: usize = 10800;
const SEGMENTS: usize = 8;
/// The size of the view in pixels at which every hair is drawn, and under which none can be seen.
const EVERY: f32 = 880.;
const LEAST: f32 = 18.;

fn guards() -> &'static [Hair] {
    static HAIRS: OnceLock<Vec<Hair>> = OnceLock::new();
    HAIRS.get_or_init(|| hairs(MOST, Layer::Guard))
}

/// `pixels` is how many the whole view is across.
pub fn draw(picture: &mut Picture, transform: Transform, profile: &Profile, light: &Light, pixels: f32, nap: f32, pixel: f32) {
    if pixels <= LEAST {
        return;
    }
    // Fewer on a small body, where how long its edge is counts more than how large it is, and each
    // wide enough to see.
    let count = MOST as f32 * clamp01(pixels / EVERY).powf(lerp(1.36, 1., nap)) * ease(pixels, LEAST, 2. * LEAST);
    let least = 0.45 * VIEW / (0.001_85 * pixels);
    let wide = (1.1f32.powi(4) + least.powi(4)).powf(0.25);
    let fade = (0.12 * count).max(1.);

    let (sin, cos) = transform.roll.sin_cos();
    let whole = 1. / picture.pixel;
    let middle = (picture.width as f32 * 0.5, picture.height as f32 * 0.5);
    let on_screen = |x: V, y: V| {
        let (x, y) = (x * transform.sx, y * transform.sy);
        ((x * cos - y * sin + transform.x) * whole + middle.0, (x * sin + y * cos + transform.y) * whole + middle.1)
    };
    let curvature = light.between(1.12, 0.74);
    let clock = light.clock();
    let (width, rows) = (picture.width, 0..picture.height);
    let mut cuts = [[Cut::default(); SEGMENTS + 1]; LANES];
    let drawn = &guards()[..(count.ceil() as usize).min(MOST)];
    for (first, some) in drawn.chunks(LANES).enumerate().map(|(i, some)| (i * LANES, some)) {
        let hair = Eight::of(some);
        let around = profile.at(hair.turn);
        let out = around[0] / mix(around[0], 1., length(hair.root.0, hair.root.1));
        let base = (hair.root.0 * out, hair.root.1 * out);
        let surface = volume(base, &around);
        let long = length(hair.guide.0, hair.guide.1) * 0.84;
        let dir = (hair.guide.0 + (surface[0] - hair.root.0) * long, hair.guide.1 + (surface[1] - hair.root.1) * long);
        // A short nap lies any way.
        let aside = (hair.phase - 0.5) * 1.28;
        let dir = (mix(dir.0, dir.0 * 0.72 + dir.1 * aside, nap), mix(dir.1, dir.1 * 0.72 - dir.0 * aside, nap));
        let flex = 0.52 + 0.73 * hair.flex;
        let beat = (hair.flex + 1.24) * clock + hair.phase * TAU;
        let flutter = ((beat - base.1 * 3.).sin() * 0.0055, (beat * 1.17 + base.0 * 4.).cos() * -0.0055);
        let strong = 0.35 + 0.48 * hair.flex;
        for s in 0..=SEGMENTS {
            let t = s as f32 / SEGMENTS as f32;
            let (place, mut tangent, loft) = hair.at(t, dir, curvature);
            let puff = 0.007 * (clock * 2.45 - 0.73 * t).sin();
            let loose = ((flutter.0 + surface[0] * puff) * flex, (flutter.1 + surface[1] * puff) * flex);
            let (x, y) = (base.0 + place.0, base.1 + place.1);
            let wind = light.wind(x, y);
            let (x, y) = (x + wind.0 + loose.0 * (t * t), y + wind.1 + loose.1 * (t * t));
            tangent = (tangent.0 + loose.0 * (2. * t), tangent.1 + loose.1 * (2. * t));
            let (off, shown) = hair.edges(t, &mut tangent, wide, pixel * 0.9);
            let [r, g, b] = light.on(surface, axis(tangent), loft + 0.047 * t, v(t * 0.37));
            let alpha = strong * shown * (1. - 0.29 * t * t);
            let (ax, ay) = on_screen(x - off.0, y - off.1);
            let (bx, by) = on_screen(x + off.0, y + off.1);
            for (i, cuts) in cuts.iter_mut().enumerate() {
                cuts[s] = Cut { edges: [[ax.0[i], ay.0[i]], [bx.0[i], by.0[i]]], color: [r.0[i], g.0[i], b.0[i], alpha.0[i]] };
            }
        }
        for (i, cuts) in cuts.iter_mut().take(some.len()).enumerate() {
            // The last few come in one by one as the body grows.
            let u = clamp01((count - (first + i) as f32) / fade);
            let there = u * u * (3. - 2. * u);
            cuts.iter_mut().for_each(|cut| cut.color[3] *= there);
            ribbon(cuts, (0.32, 1.04), width, &rows, |x, y, color| picture.over(y * width + x, color));
        }
    }
}
