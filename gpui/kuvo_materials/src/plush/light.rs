//! The light on the coat, and what the wind does to it: the same for the fur that's laid down and
//! the hairs that stand on it, so neither shows as a layer.

use crate::lanes::*;
use crate::scene::*;

/// Where the light comes from on the screen (y down).
pub const FROM: (f32, f32) = (-0.559_19, -0.829_04);
const LUMA: Rgb = [0.2126, 0.7152, 0.0722];
/// How high the body's crown is, and how soft it gets towards the rim.
const CROWN: f32 = 1.26;
const RIM: f32 = 0.09;

/// The way the soft body faces at a place, and how hollow it is there.
pub type Surface = [V; 4];

#[inline(always)]
pub fn volume((x, y): (V, V), around: &[V; 4]) -> Surface {
    let radius = around[2];
    let r2 = x * x + y * y;
    let q = (r2 / (radius * radius)).sat();
    let d = mix(1., radius * radius, q);
    let lean = q * around[1] / radius;
    let (sx, sy) = ((x + y * lean) * CROWN, (y - x * lean) * CROWN);
    let z = ((1. - q) * d * d * d + r2 * RIM).sqrt();
    let long = 1. / (sx * sx + sy * sy + z * z).sqrt().max(1e-12);
    [sx * long, sy * long, z * long, around[3] * q * (2. - q)]
}

fn unit(a: Rgb) -> Rgb {
    let long = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    a.map(|x| x / long)
}

/// Everything about the light that's the same for a whole body.
pub struct Light {
    turn: (f32, f32),
    slope: (f32, f32),
    key: Rgb,
    half: Rgb,
    fill: Rgb,
    nap: f32,
    clock: f32,
    dye: Dye,
}

impl Light {
    pub fn new(color: Rgb, transform: Transform, nap: f32, pixel: f32, clock: f32) -> Light {
        let key = unit([FROM.0, FROM.1, 1.12]);
        let even = (transform.sx * transform.sy).sqrt();
        Light {
            turn: transform.roll.sin_cos(),
            slope: (even / transform.sx, even / transform.sy),
            key,
            half: unit([key[0], key[1], key[2] + 1.]),
            fill: unit([-FROM.0, -FROM.1, -0.16]),
            nap,
            clock,
            dye: Dye::new(color, pixel),
        }
    }

    pub fn clock(&self) -> f32 {
        self.clock
    }

    /// Between long fur's number and a short nap's.
    pub fn between(&self, long: f32, short: f32) -> f32 {
        lerp(long, short, self.nap)
    }

    /// How far a place on the body is moved by itself.
    #[inline(always)]
    pub fn wind(&self, x: V, y: V) -> (V, V) {
        let t = self.clock;
        let r = (x * x + y * y).min(1.);
        let along = (y * -4. + t * 2.3).sin() * 0.004 + (y * -8. + t * 1.7).sin() * 0.003;
        (along * r, (x * 9. + t * 2.1).cos() * -0.004 * r)
    }

    /// The coat's colour where the body faces this way and its hairs lie that way (as twice the
    /// angle), `height` out of the skin and `thin` as the light shines through.
    #[inline(always)]
    pub fn on(&self, surface: Surface, lies: (V, V), height: V, thin: V) -> V3 {
        let (sin, cos) = self.turn;
        let (sx, sy) = (surface[0] * self.slope.0, surface[1] * self.slope.1);
        let (nx, ny, nz) = (sx * cos - sy * sin, sx * sin + sy * cos, surface[2]);
        let long = 1. / (nx * nx + ny * ny + nz * nz).sqrt().max(1e-12);
        let (nx, ny, nz) = (nx * long, ny * long, nz * long);
        let dot = |l: Rgb| nx * l[0] + ny * l[1] + nz * l[2];
        let broad = ((dot(self.key) + 0.48) * (1. / 1.48)).sat() - 0.639;
        let away = (1. - nz).sat();
        let rim = away.powf(2.4);
        let back = dot(self.fill).sat();
        let nh = dot(self.half);
        let k = (nh + self.half[2]) / (1. + nz);
        let (hx, hy) = (self.half[0] - nx * k, self.half[1] - ny * k);
        let (hx, hy) = (hx * cos + hy * sin, hy * cos - hx * sin);
        let along = 0.5 * (hx * hx + hy * hy + lies.0 * (hx * hx - hy * hy) + lies.1 * (2. * hx * hy));
        let g2 = (1. - along).sat();
        let g2 = g2 * g2;
        let g4 = g2 * g2;
        let facing = nh.sat();
        let glint = g4 * g4 * g4 * facing * facing;
        let scatter = mix(0.44, 1., back) * (rim + thin * (1. - self.nap));
        let light = broad * self.between(1.185, 0.896) - surface[3] * self.between(0.209, 0.125)
            + glint * self.between(0.073, 0.039)
            + scatter * self.between(0.44, 0.32) * (1. - self.dye.turned);
        let light = mix(light, self.dye.toward - dot([FROM.0, FROM.1, 0.]) * self.dye.above, away.powf(self.dye.narrow) * self.dye.turned);
        self.dye.lit(light, (height - 0.525) * self.between(1.78, 1.6) * self.dye.pile)
    }
}

#[inline(always)]
fn roll_off(delta: V, span: V) -> V {
    delta * span / (span * span + delta * delta).max(1e-6).sqrt()
}

/// The body's colour as fur takes it: how far light and shade can carry it, and how it keeps its
/// colour in the dark.
struct Dye {
    color: Rgb,
    luma: f32,
    center: f32,
    gain: f32,
    contrast: f32,
    /// How much a shade adds to the colour's strength, and the most each end of it leaves room for.
    chroma: f32,
    room: (f32, f32),
    bend: Rgb,
    /// How dark white fur gets where it turns away, on a page as light as it is.
    turned: f32,
    /// How light it is there, and how much of that is from above.
    toward: f32,
    above: f32,
    /// How close to the edge it stays.
    narrow: f32,
    /// How clearly its hairs show.
    pile: f32,
}

/// White fur's shade is a cool one, and on a light page its edge turns into it, as dark on every side,
/// where other fur has the light from behind.
const COOL: Rgb = [-0.1, -0.02, 0.12];
const TURNED: f32 = -2.3;
/// Black fur has the light in its edge instead, most from above, and on a dark page more of it:
/// on a large one, and on a small one, whose edge is a few pixels.
const LIFTED: (f32, f32) = (3., 9.);

impl Dye {
    fn new(color: Rgb, pixel: f32) -> Dye {
        let [r, g, b] = color;
        let ease = |from: f32, to: f32, x: f32| {
            let t = clamp01((x - from) / (to - from));
            t * t * (3. - 2. * t)
        };
        let luma: f32 = (0..3).map(|i| color[i] * LUMA[i]).sum();
        let (low, high) = (r.min(g).min(b), r.max(g).max(b));
        let weight = ease(0.6, 1., high - low);
        let white = whiteness(color);
        let black = blackness(color);
        let left: f32 = (0..3).map(|i| LUMA[i] * color[i] * (1. - color[i])).sum();
        let recovery = weight * (0.4 + 3. * left).min(0.95);
        Dye {
            color,
            luma,
            center: (luma - 0.06 * low.powi(4)).max(0.06),
            gain: (0.37 * ease(-0.06, 0.42, luma)).max(0.24),
            contrast: 1. + 0.3 * weight,
            chroma: ease(0.87, 1., high) * lerp(1.7, 0.8, weight),
            room: (1. / (luma - low).max(1e-6), 1. / (high - luma).max(1e-6)),
            bend: std::array::from_fn(|i| {
                let c = color[i];
                let axis = (2. * c - luma - 0.5 * (high + low)).clamp(-1., 1.);
                recovery * lerp(axis, axis * axis * axis, 0.7) + COOL[i] * white
            }),
            turned: white * ease(0.92, 0.98, low) + black * lerp(0.3, 1., ease(0.115, 0.135, luma)),
            toward: lerp(TURNED, lerp(LIFTED.0, LIFTED.1, ease(0.01, 0.024, pixel)), black),
            above: -0.5 * black,
            narrow: 3. + black,
            pile: 1. + 0.5 * black,
        }
    }

    #[inline(always)]
    fn lit(&self, light: V, detail: V) -> V3 {
        let light = light * self.contrast;
        let span = light.gt(0.).pick(v(0.46 * (1. - self.center)), v(self.center));
        let tone = self.center + roll_off(light * self.gain, span) + detail * (self.contrast * self.gain);
        let mid = tone.clamp(0.12, 0.88);
        let tone = mid + roll_off(tone - mid, v(0.12));
        let chroma = 1. + (self.luma - tone).max(0.) * self.chroma;
        let chroma = chroma.min((tone * self.room.0).min((1. - tone) * self.room.1));
        std::array::from_fn(|i| {
            let c = tone + chroma * (self.color[i] - self.luma);
            c + c * (1. - c) * self.bend[i]
        })
    }
}
