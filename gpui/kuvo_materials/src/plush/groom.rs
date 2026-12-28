//! Where every hair grows, how long it is and which way it lies: always the same ones.

use std::f64::consts::TAU;

/// One hair on a disk of radius 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hair {
    pub root: [f32; 2],
    /// From its root to its tip, were it straight.
    pub guide: [f32; 2],
    pub bend: f32,
    pub phase: f32,
    pub loft: f32,
    pub width: f32,
    pub flex: f32,
    /// The direction its root is in, in turns.
    pub turn: f32,
}

/// The three layers, from the skin outwards.
#[derive(Clone, Copy, PartialEq)]
pub enum Layer {
    Underfur,
    Pile,
    /// The long ones, drawn each on its own and moving. Any number of them from the first is an
    /// even coat.
    Guard,
}

struct Random(u32);

impl Random {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        f64::from(self.0) / 4_294_967_296.
    }
}

pub fn hairs(count: usize, layer: Layer) -> Vec<Hair> {
    let (seed, longer, wider) = match layer {
        Layer::Underfur => (562, 0.455, 1.38),
        Layer::Pile => (8955, 0.93, 1.),
        Layer::Guard => (17348, 1.11, 0.76),
    };
    let live = layer == Layer::Guard;
    let mut random = Random(seed);
    // An irrational step, so any number of them from the first covers the whole depth.
    let depth_step = (5f64.sqrt() - 1.) / 2.;
    (0..count)
        .map(|i| {
            let t = if live { ((i as f64 + 0.5) * depth_step) % 1. } else { (i as f64 + random.next()) / count as f64 };
            let depth = t * if live { 0.235 + 0.765 * t } else { 0.46 + 0.54 * t };
            let (z, r) = (depth.sqrt(), (1. - depth).sqrt());
            let turn = 1. - random.next();
            let (y, x) = ((turn * TAU).sin() * r, (turn * TAU).cos() * r);
            // Bent at three scales, so hairs near each other gather in locks.
            let m = x + 0.063 * (3. * x - 4. * y).sin() + 0.019 * (15. * y + 6. * x).cos();
            let n = -y + 0.054 * (5. * x + y).cos() + 0.018 * (11. * x - 12. * y).sin();
            let flow = 0.52 * (9. * m - 6. * n).sin() + 0.33 * (14. * n + 5. * m).cos() + 0.18 * (22. * m + 17. * n).sin();
            let locks = 0.62 * (32. * m - 15. * n + 3. * flow).cos() + 0.38 * (51. * n + 23. * m + 2. * flow).sin();
            let wisps = (83. * m + 17. * n + 4. * locks).sin() * (61. * n - 39. * m).cos() + 0.43 * (133. * m + 94. * n).cos();
            let tuft = 0.74 * locks + 0.26 * wisps;
            let wave = 0.245 * flow + 0.14 * tuft;
            let loft = 0.05 * flow + 0.11 * tuft;

            let vx = x * (0.46 + 0.54 * r) + (0.24 + 0.48 * flow) * z;
            let vy = y * r * r + (1.22 + 0.18 * (3. * x).cos()) * z;
            // A few grow past the others, thin and any way they like.
            let stray = live && random.next() < 0.035;
            let (longer, wider, spread) = if stray { (1.34, 0.47, 1.28) } else { (longer, wider, 0.55) };
            let angle = vy.atan2(vx) - wave - (random.next() - 0.5) * spread;
            let bend = 0.058 * tuft + 0.049 * flow + (random.next() - 0.5) * 0.16;
            let length = (0.068 + 0.088 * random.next() + 0.047 * random.next()) * (0.766 + 0.294 * r * r);
            let reach = length * (1. + loft) * longer;
            let width = (0.001_19 + 0.002_48 * random.next()) * wider;
            let shade = 0.05 * flow + 0.055 * locks + 0.024 * wisps + 0.38 * loft + 0.333 * (random.next() - 0.5);
            let phase = random.next();
            let flex = random.next();
            Hair {
                root: [x as f32, y as f32],
                guide: [(reach * angle.cos()) as f32, (reach * angle.sin()) as f32],
                bend: bend as f32,
                phase: phase as f32,
                loft: (0.427 + 0.49 * shade + 0.096 * flex.powi(7)) as f32,
                width: width as f32,
                flex: flex as f32,
                turn: turn as f32,
            }
        })
        .collect()
}
