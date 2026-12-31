//! Wool as it was worked out once: seen from straight above, and kept with smaller copies of itself.

use crate::lanes::*;

/// How light a texel can be: a light one's facing the light may make it lighter still.
const BRIGHT: f32 = 1.2;

/// Each texel is how light it is and which way it faces (right and down, from -1 to 1), all times how
/// much is covered; and that.
pub struct Sheet {
    pub width: usize,
    pub height: usize,
    pub texels: Vec<[u8; 4]>,
}

/// What's seen at a place, for eight of them: how much is covered, how light, and which way it faces.
#[derive(Clone, Copy)]
pub struct Seen {
    pub covered: V,
    pub light: V,
    pub faces: (V, V),
}

/// How it's kept: from light, facing and cover, the first two as they're seen.
pub fn texel([light, right, down, covered]: [f32; 4]) -> [u8; 4] {
    [light / BRIGHT * covered, (right * 0.5 + 0.5) * covered, (down * 0.5 + 0.5) * covered, covered].map(|c| (c * 255. + 0.5) as u8)
}

impl Seen {
    #[inline(always)]
    pub fn of([light, right, down, covered]: [V; 4]) -> Seen {
        let whole = 1. / covered.max(1e-3);
        Seen { covered: covered * (1. / 255.), light: light * whole * BRIGHT, faces: (right * whole * 2. - 1., down * whole * 2. - 1.) }
    }

    /// Between this and another, `t` of the way.
    #[inline(always)]
    pub fn mixed(self, o: Seen, t: f32) -> Seen {
        // (Each counts as much as it covers.)
        let covered = mix(self.covered, o.covered, t);
        let part = o.covered * t / covered.max(1e-3);
        Seen { covered, light: mix(self.light, o.light, part), faces: (mix(self.faces.0, o.faces.0, part), mix(self.faces.1, o.faces.1, part)) }
    }
}

impl Sheet {
    /// Half as large, and two empty texels more: a pixel at its edge looks at those too.
    fn halved(&self) -> Sheet {
        let (width, height) = (self.width / 2 + 2, self.height / 2 + 2);
        let at = |x: usize, y: usize| if x < self.width && y < self.height { self.texels[y * self.width + x].map(u32::from) } else { [0; 4] };
        let texels = (0..width * height).map(|i| {
            let (x, y) = (i % width * 2, i / width * 2);
            let (a, b, c, d) = (at(x, y), at(x + 1, y), at(x, y + 1), at(x + 1, y + 1));
            std::array::from_fn(|i| ((a[i] + b[i] + c[i] + d[i] + 2) / 4) as u8)
        });
        Sheet { width, height, texels: texels.collect() }
    }
}

/// A sheet and three copies, each half as large as the one before.
pub struct Levels([Sheet; 4]);

impl Levels {
    pub fn new(first: Sheet) -> Levels {
        let second = first.halved();
        let third = second.halved();
        let fourth = third.halved();
        Levels([first, second, third, fourth])
    }

    /// The copy to take where a pixel is this many of the first one's texels wide.
    pub fn level(&self, wide: f32) -> usize {
        ((wide * 1.08).max(1.).log2() as usize).min(self.0.len() - 1)
    }

    /// What's at eight places (in the first one's texels), each this wide and high, in the copy `level`.
    #[inline(always)]
    pub fn at(&self, level: usize, place: (V, V), wide: V, high: V) -> Seen {
        let Sheet { width, height, texels } = &self.0[level];
        let k = 1. / (1 << level) as f32;
        let ((ix, across), (iy, down)) = (three(place.0 * k - 0.5, wide * k), three(place.1 * k - 0.5, high * k));
        let mut sum = [v(0.); 4];
        for i in 0..LANES {
            let (x, y) = (ix.0[i] as i32, iy.0[i] as i32);
            if x < 0 || y < 0 || x + 3 > *width as i32 || y + 3 > *height as i32 {
                continue;
            }
            let mut one = [0f32; 4];
            let mut from = y as usize * width + x as usize;
            for down in &down {
                for (texel, across) in texels[from..from + 3].iter().zip(&across) {
                    let much = down.0[i] * across.0[i];
                    for (one, texel) in one.iter_mut().zip(texel) {
                        *one += f32::from(*texel) * much;
                    }
                }
                from += width;
            }
            for (sum, one) in sum.iter_mut().zip(one) {
                sum.0[i] = one;
            }
        }
        Seen::of(sum)
    }
}

/// The three texels next to each other that a pixel `wide` of them covers, and how much each counts:
/// two soft places side by side, farther apart for a wider one.
#[inline(always)]
fn three(at: V, wide: V) -> (V, [V; 3]) {
    let apart = ((wide - 0.9) * 0.25).clamp(0., 0.5);
    let first = (at - apart).floor();
    let (a, b) = (at - apart - first, at + apart - first);
    let much = |n: f32| ((1. - (a - n).abs()).max(0.) + (1. - (b - n).abs()).max(0.)) * 0.5;
    (first, [much(0.), much(1.), much(2.)])
}
