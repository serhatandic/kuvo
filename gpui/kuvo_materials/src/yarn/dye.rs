//! The colours of wool: four shades of each, in even steps to the eye (OKLab).

use crate::lanes::*;
use crate::scene::*;

/// From the dark under a strand to the light on it: how much darker or lighter than its colour, and
/// how much of the colour is left.
const SHADES: [(f32, f32); 4] = [(-0.38, 0.65), (-0.12, 0.92), (0.015, 1.), (0.075, 0.93)];
/// White, which can't be lighter than itself.
const WHITE: [[f32; 3]; 4] = [[0.55, -0.004, -0.02], [0.78, -0.003, -0.016], [0.945, -0.001, -0.006], [0.998, 0., 0.]];
/// Black, which can't be darker: how much lighter than itself, and how much more where its edge has
/// to stand out.
const BLACK: [(f32, f32); 4] = [(-0.12, 0.), (0., 0.01), (0.1, 0.035), (0.23, 0.05)];
/// An eye's, light or dark.
const LIGHT_INK: [(f32, f32); 4] = [(-0.42, 1.), (-0.17, 1.), (0., 1.), (0.04, 1.)];
const DARK_INK: [(f32, f32); 4] = [(-0.13, 0.8), (-0.02, 1.), (0.1, 1.15), (0.26, 1.35)];

/// The thin line around white and black, so each stands out on a ground of its own colour.
const WHITE_LINE: [f32; 3] = [0.68, -0.004, -0.02];
const BLACK_LINE: [f32; 3] = [0.61, -0.002, -0.018];

pub struct Dye {
    shades: [Rgb; 4],
    /// The line around it, and how much of that there is.
    pub line: Rgb,
    pub lined: f32,
    /// How much of a symbol of it can be in its full colour: white on a light ground is seen by its
    /// shades.
    pub full: f32,
}

impl Dye {
    /// A body's, and `edge` of the way to standing out on a dark ground.
    pub fn new(color: Rgb, edge: f32) -> Dye {
        let (white, black) = (whiteness(color), blackness(color));
        let [l, a, b] = lab(color);
        let shades = std::array::from_fn(|i| {
            let (by, much) = SHADES[i];
            let dyed = rgb([l + by, a * much, b * much]);
            let (by, more) = BLACK[i];
            let dark = rgb([(l + by + more * edge).max(0.02), -0.001, -0.008 - 0.002 * i as f32]);
            blend(blend(dyed, rgb(WHITE[i]), white), dark, black)
        });
        let line = blend(rgb(WHITE_LINE), rgb(BLACK_LINE), black);
        Dye { shades, line, lined: lerp(white * (1. - edge), (1.8 * edge).min(1.), black), full: 1. - white * (1. - edge) }
    }

    /// An eye's.
    pub fn ink(color: Rgb) -> Dye {
        let [l, a, b] = lab(color);
        let shades = if l > 0.5 { LIGHT_INK } else { DARK_INK };
        let shades = shades.map(|(by, much)| rgb([(l + by).max(0.02), a * much, b * much]));
        Dye { shades, line: color, lined: 0., full: 1. }
    }

    /// Its colour where it's this light, from 0 to 1.
    #[inline(always)]
    pub fn lit(&self, light: V) -> V3 {
        let at = light * 3.;
        let (low, middle, high) = (at.sat(), (at - 1.).sat(), (at - 2.).sat());
        let [a, b, c, d] = &self.shades;
        std::array::from_fn(|i| a[i] + low * (b[i] - a[i]) + middle * (c[i] - b[i]) + high * (d[i] - c[i]))
    }
}

fn blend(a: Rgb, b: Rgb, t: f32) -> Rgb {
    std::array::from_fn(|i| lerp(a[i], b[i], t))
}

/// A colour as how light it is and how far it is from grey, two ways; and back.
fn lab(color: Rgb) -> [f32; 3] {
    let [r, g, b] = color.map(|c| if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) });
    let l = (0.412_221_47 * r + 0.536_332_54 * g + 0.051_445_993 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_55 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_84 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

fn rgb([l, a, b]: [f32; 3]) -> Rgb {
    let cube = |x: f32| x * x * x;
    let l_ = cube(l + 0.396_337_78 * a + 0.215_803_76 * b);
    let m_ = cube(l - 0.105_561_346 * a - 0.063_854_17 * b);
    let s_ = cube(l - 0.089_484_18 * a - 1.291_485_5 * b);
    [
        4.076_741_7 * l_ - 3.307_711_6 * m_ + 0.230_969_93 * s_,
        -1.268_438 * l_ + 2.609_757_4 * m_ - 0.341_319_4 * s_,
        -0.004_196_086_3 * l_ - 0.703_418_6 * m_ + 1.707_614_7 * s_,
    ]
    .map(|c| clamp01(if c <= 0.003_130_8 { 12.92 * c } else { 1.055 * c.powf(1. / 2.4) - 0.055 }))
}
