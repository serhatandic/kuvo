//! An eye of felt, sewn onto the fur: a soft edge, a bevel, fibres, and the shade it throws.

use super::light::FROM;
use crate::distance::{EyePath, Local, eight, lay};
use crate::lanes::*;
use crate::scene::*;

/// How far its shade reaches, in radii.
const ROOM: f32 = 0.08;
/// How fine the fibres are: so many across an eye this wide and high.
const FIBRES: f32 = 177.;
const PATCH: (f32, f32) = (0.28, 0.32);
/// Where each eye is cut from.
const CUT: [(f32, f32); 2] = [(13.71, 37.83), (79.17, 11.59)];

#[inline(always)]
fn hash(x: V, y: V) -> V {
    let (a, b, c) = ((x * 0.1031).fract(), (y * 0.1030).fract(), (x * 0.0973).fract());
    let d = a * (b + 33.33) + b * (c + 33.33) + c * (a + 33.33);
    ((a + d + b + d) * (c + d)).fract()
}

#[inline(always)]
fn noise(x: V, y: V) -> V {
    let (ix, iy) = (x.floor(), y.floor());
    let soft = |f: V| f * f * (3. - 2. * f);
    let (fx, fy) = (soft(x - ix), soft(y - iy));
    mix(mix(hash(ix, iy), hash(ix + 1., iy), fx), mix(hash(ix, iy + 1.), hash(ix + 1., iy + 1.), fx), fy)
}

fn step(from: f32, to: f32, x: f32) -> f32 {
    let t = clamp01((x - from) / (to - from));
    t * t * (3. - 2. * t)
}

/// From the body to the eye's own cloth: turned with it, and bent where its lids are.
struct Cloth {
    middle: (f32, f32),
    inverse: [f32; 4],
    size: (f32, f32),
    cut: (f32, f32),
    /// Half its rise, half its span, the curve and the angle at its ends (0 where it's straight).
    arc: [f32; 4],
}

impl Cloth {
    fn new(eye: &Eye, index: usize) -> Cloth {
        let [a, b, c, d] = eye.basis;
        let det = a * d - b * c;
        let inv = if det.abs() > 1e-9 { 1. / det } else { 0. };
        let (top, bottom) = (eye.points[0], eye.points[eye.points.len() / 2]);
        let rise = ((top.0 + bottom.0 - 2. * eye.x) * b - (top.1 + bottom.1 - 2. * eye.y) * a) * inv;
        let half = (eye.width - eye.height) / 2.;
        let curved = half > 0. && rise.abs() > 1e-6;
        let arc = if curved { [rise / 2., half, 2. * rise / (half * half + rise * rise), 2. * (rise / half).atan()] } else { [0.; 4] };
        Cloth { middle: (eye.x, eye.y), inverse: [d * inv, -b * inv, -c * inv, a * inv], size: (eye.width, eye.height), cut: CUT[index & 1], arc }
    }

    fn scale(&self) -> (f32, f32) {
        (PATCH.0 * FIBRES / self.size.0, PATCH.1 * FIBRES / self.size.1)
    }

    #[inline(always)]
    fn at(&self, x: V, y: V) -> (V, V) {
        let (x, y) = (x - self.middle.0, y - self.middle.1);
        let [a, b, c, d] = self.inverse;
        let (mut u, mut w) = (x * a + y * c, x * b + y * d);
        let [lift, half, curve, angle] = self.arc;
        if angle != 0. {
            w += lift;
            let t = (atan2(u * curve, 1. - w * curve) * (1. / angle)).clamp(-1., 1.);
            let (sin, cos) = ((t * angle).sin(), (t * angle).cos());
            let along = sin * (1. / curve);
            let (du, dw) = (u - along, w - sin / (cos + 1.) * along);
            (u, w) = (t * half + du * cos + dw * sin, dw * cos - du * sin);
        }
        let (across, down) = self.scale();
        (u * across + self.cut.0, w * down + self.cut.1)
    }

    /// How many of its fibres a pixel covers.
    fn footprint(&self, local: &Local) -> f32 {
        let [a, b, c, d] = self.inverse;
        let (across, down) = self.scale();
        let of = |(x, y): (f32, f32)| ((x * a + y * c) * across).hypot((x * b + y * d) * down);
        of(local.right).max(of(local.down))
    }
}

pub fn eye(picture: &mut Picture, figure: &Figure, eye: &Eye, index: usize, nap: f32) {
    let transform = figure.transform;
    let path = EyePath::new(eye);
    let local = Local::new(transform, picture.pixel);
    let room = ROOM.max(2. * picture.pixel / transform.sx.min(transform.sy));
    let (xs, ys) = picture.covered(transform, path.middle, (path.half.0 + room, path.half.1 + room));
    let cloth = Cloth::new(eye, index);
    let detail = 1. - step(0.77, 1.78, cloth.footprint(&local));
    let thin = eye.width.min(eye.height);
    for row in ys {
        let y = picture.scene_y(row);
        for x in xs.clone().step_by(LANES) {
            let (px, py) = local.of(eight(picture, x), y);
            let (edge, nx, ny) = path.distance(px, py);
            let outward = edge.lt(0.).pick(v(-1.), v(1.));
            let (nx, ny) = (nx * outward, ny * outward);
            let (gx, gy) = (nx * local.right.0 + ny * local.right.1, nx * local.down.0 + ny * local.down.1);
            let pixel = length(gx, gy).max(1e-6);
            let soft = mix(1.12, 0.652, smoothstep(0.008, 0.044, pixel)) * pixel;
            // Too thin to see its stitches, it's drawn a little wider instead.
            let sewn = smoothstep(1., 2.4, thin / pixel);
            let cover = 1. - smoothstep(-soft, soft, edge - 0.18 * (1. - sewn) * pixel);
            let facing = (gx * FROM.0 + gy * FROM.1) / pixel;
            let away = 0.5 - 0.5 * facing;
            let depth = mix(0.1, 0.225, away) * (1. + nap * 0.12);
            let shade = depth * (1. - smoothstep(0., mix(0.025, 0.072, away).max(1.5 * pixel), edge));
            let mut thread = sewn * (0.051 * facing - 0.044) * smoothstep(-0.042, 0., edge);
            if detail > 0. && edge.least() < 0. {
                let (u, w) = cloth.at(px, py);
                let tuft = noise(u * 0.28, w * 0.28);
                let grain = noise(u + tuft * 1.7, w * 0.62 + tuft * 1.7) - 0.5 + 0.63 * (noise(w * 0.94 - tuft * 1.3, u * 0.59 - tuft * 1.3) - 0.5);
                thread += detail * 0.075 * grain * smoothstep(0., 1.65 * soft, -edge);
            }
            let color = v3(figure.ink).map(|c| (c + thread).sat() * cover);
            lay(picture, row, x, xs.end, color, cover + shade * (1. - cover));
        }
    }
}
