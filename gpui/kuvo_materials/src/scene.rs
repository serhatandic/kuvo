//! What's drawn, and the picture it's drawn in.
//!
//! Lengths are in body radii, y down, with the body's own middle at 0. Colours are the display's,
//! 0 to 1. A picture's middle is the scene's 0; `pixel` is how much of a radius one of its pixels
//! covers.

use crate::lanes::V;
use std::f32::consts::TAU;

/// How many directions an outline is measured in (a power of two: directions wrap by their bits).
pub const DIRECTIONS: usize = 512;
/// The view these materials were drawn for, in radii across: sizes are said as this view's.
pub const VIEW: f32 = 3.05;
/// Room for a soft edge, in pixels.
pub const EDGE_ROOM: f32 = 1.5;
/// Half the width of a soft edge, in pixels.
pub const SOFT: f32 = 0.69;

pub type Rgb = [f32; 3];

/// How far out a body reaches in each direction, clockwise from the x axis.
#[derive(Clone, Debug, PartialEq)]
pub struct Outline(pub Box<[f32; DIRECTIONS]>);

impl Outline {
    /// From a closed run of points around the middle: the outermost edge in each direction.
    pub fn of(points: &[(f32, f32)]) -> Outline {
        let mut radii = Box::new([0f32; DIRECTIONS]);
        for (i, radius) in radii.iter_mut().enumerate() {
            let (dy, dx) = (f64::from(i as u32) / DIRECTIONS as f64 * std::f64::consts::TAU).sin_cos();
            let mut prev = points[points.len() - 1];
            for &next in points {
                let at = |p: (f32, f32)| (f64::from(p.0) * dx + f64::from(p.1) * dy, f64::from(p.0) * dy - f64::from(p.1) * dx);
                let ((along, across), (to_along, to_across)) = (at(prev), at(next));
                if across * to_across <= 0. && across != to_across {
                    let t = across / (across - to_across);
                    *radius = radius.max((along + t * (to_along - along)) as f32);
                }
                prev = next;
            }
        }
        Outline(radii)
    }

    pub fn circle() -> Outline {
        Outline(Box::new([1.; DIRECTIONS]))
    }

    pub fn reach(&self) -> f32 {
        self.0.iter().copied().fold(0., f32::max)
    }

    #[inline(always)]
    pub fn at(&self, i: i32) -> f32 {
        self.0[i as usize & (DIRECTIONS - 1)]
    }

    pub fn direction(i: usize) -> (f32, f32) {
        let (sin, cos) = (i as f32 / DIRECTIONS as f32 * TAU).sin_cos();
        (cos, sin)
    }
}

/// Where a body stands: stretched, then turned (clockwise), then moved.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform {
    pub x: f32,
    pub y: f32,
    pub sx: f32,
    pub sy: f32,
    pub roll: f32,
}

impl Transform {
    pub const REST: Transform = Transform { x: 0., y: 0., sx: 1., sy: 1., roll: 0. };

    pub fn scaled(self, by: f32) -> Transform {
        Transform { sx: self.sx * by, sy: self.sy * by, ..self }
    }

    /// The size of a pixel on the body.
    pub fn local(self, pixel: f32) -> f32 {
        pixel / self.sx.min(self.sy)
    }
}

/// An eye on the body: its outline (from the middle of its upper edge, all the way around), and its own frame (middle, size, and the directions its width
/// and height lie in) for what's woven into it.
#[derive(Clone, Debug, PartialEq)]
pub struct Eye {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub basis: [f32; 4],
    pub points: Vec<(f32, f32)>,
}

/// One body with its eyes, in its colours.
#[derive(Clone, Copy)]
pub struct Figure<'a> {
    pub outline: &'a Outline,
    pub transform: Transform,
    pub eyes: &'a [Eye],
    pub body: Rgb,
    pub ink: Rgb,
    /// The size of the whole [`VIEW`] in points: how fine a material is drawn follows it.
    pub size: f32,
    /// How long it has moved, in seconds: what stirs by itself is where this says.
    pub clock: f32,
    /// How far it's a symbol and not a face (0 to 1). A symbol has no eyes to be read by, so it's
    /// in the body's full colour: a sticker lies flat with less foil, a display lights it, and yarn is
    /// less dark between its strands.
    pub symbol: f32,
    /// How much a dark body stands out by its edge (0 to 1), for a small one on a dark ground.
    pub edge: f32,
}

/// A picture being drawn: colour times opacity, then opacity, each 0 to 255 and kept whole as a
/// screen's own memory would.
#[derive(Clone)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub pixel: f32,
    pub data: Vec<[f32; 4]>,
}

impl Picture {
    pub fn new(width: usize, height: usize, pixel: f32) -> Picture {
        Picture { width, height, pixel, data: vec![[0.; 4]; width * height] }
    }

    /// The scene's place at a pixel's middle.
    #[inline(always)]
    pub fn scene_x(&self, x: usize) -> f32 {
        (x as f32 + 0.5 - self.width as f32 * 0.5) * self.pixel
    }

    #[inline(always)]
    pub fn scene_y(&self, y: usize) -> f32 {
        (y as f32 + 0.5 - self.height as f32 * 0.5) * self.pixel
    }

    /// The pixels that cover a rectangle on the body (its middle and half its size), wherever the
    /// body stands: x and y ranges, x from an even pixel.
    pub fn covered(&self, transform: Transform, middle: (f32, f32), half: (f32, f32)) -> (std::ops::Range<usize>, std::ops::Range<usize>) {
        let (sin, cos) = transform.roll.sin_cos();
        let at = (transform.x + cos * middle.0 * transform.sx - sin * middle.1 * transform.sy, transform.y + sin * middle.0 * transform.sx + cos * middle.1 * transform.sy);
        let reach = (
            (cos * half.0 * transform.sx).abs() + (sin * half.1 * transform.sy).abs(),
            (sin * half.0 * transform.sx).abs() + (cos * half.1 * transform.sy).abs(),
        );
        let range = |at: f32, reach: f32, count: usize| {
            let middle = at / self.pixel + count as f32 * 0.5;
            let reach = reach / self.pixel;
            let from = (middle - reach).floor().clamp(0., count as f32) as usize;
            let to = (middle + reach).ceil().clamp(0., count as f32) as usize;
            (from & !1)..to.max(from & !1)
        };
        (range(at.0, reach.0, self.width), range(at.1, reach.1, self.height))
    }

    /// Lays a colour (times its opacity, 0 to 1) over what's there.
    #[inline(always)]
    pub fn over(&mut self, at: usize, color: [f32; 4]) {
        let under = &mut self.data[at];
        let left = 1. - color[3];
        for (under, color) in under.iter_mut().zip(color) {
            *under = round(color * 255. + *under * left);
        }
    }

    /// Lays another picture of the same size over this one, as see-through as `opacity` says.
    pub fn lay(&mut self, other: &Picture, opacity: f32) {
        for (at, color) in other.data.iter().enumerate().filter(|(_, color)| color[3] > 0.) {
            self.over(at, color.map(|c| c * opacity / 255.));
        }
    }

    /// The picture of a body that stood as `from`, as it looks standing as `to`: moved, turned and
    /// stretched, not drawn again. For a small move, as light and fur stay as they were.
    pub fn moved(&self, from: Transform, to: Transform) -> Picture {
        // Where a pixel's place in the new picture was in this one: x and y for a step right, a
        // step down, and the middle.
        let was = |x: f32, y: f32| {
            let (sin, cos) = to.roll.sin_cos();
            let (x, y) = (x - to.x, y - to.y);
            let (x, y) = ((x * cos + y * sin) / to.sx * from.sx, (y * cos - x * sin) / to.sy * from.sy);
            let (sin, cos) = from.roll.sin_cos();
            (x * cos - y * sin + from.x, x * sin + y * cos + from.y)
        };
        let middle = was(0., 0.);
        let step = |x, y| {
            let at = was(x, y);
            (at.0 - middle.0, at.1 - middle.1)
        };
        let (right, down) = (step(1., 0.), step(0., 1.));
        let (width, height) = (self.width, self.height);
        let (half_x, half_y) = (width as f32 / 2., height as f32 / 2.);
        let mut out = Picture::new(width, height, self.pixel);
        for (row, line) in out.data.chunks_exact_mut(width).enumerate() {
            let y = row as f32 + 0.5 - half_y;
            let first = 0.5 - half_x;
            let (x0, y0) = (middle.0 / self.pixel + first * right.0 + y * down.0 + half_x - 0.5, middle.1 / self.pixel + first * right.1 + y * down.1 + half_y - 0.5);
            for (column, pixel) in line.iter_mut().enumerate() {
                let (x, y) = (x0 + column as f32 * right.0, y0 + column as f32 * right.1);
                let (ix, iy) = (x.floor(), y.floor());
                // (Its edge pixels are empty: a material leaves itself room.)
                if ix < 1. || iy < 1. || ix as usize + 2 >= width || iy as usize + 2 >= height {
                    continue;
                }
                let at = iy as usize * width + ix as usize;
                if self.data[at][3] == 0. && self.data[at + width + 1][3] == 0. && self.data[at + 1][3] == 0. && self.data[at + width][3] == 0. {
                    continue;
                }
                let (across, along) = (weights(x - ix), weights(y - iy));
                let near = &self.data[at - width - 1..at + 2 * width + 3];
                // Two lines at a time.
                let lines = |line: usize| {
                    let (upper, lower): (&[_; 4], &[_; 4]) = (near[line * width..][..4].try_into().expect("four"), near[(line + 1) * width..][..4].try_into().expect("four"));
                    (two(upper[0], lower[0]) * across[0] + two(upper[1], lower[1]) * across[1]) + (two(upper[2], lower[2]) * across[2] + two(upper[3], lower[3]) * across[3])
                };
                let sum = lines(0) * two([along[0]; 4], [along[1]; 4]) + lines(2) * two([along[2]; 4], [along[3]; 4]);
                let sum = sum + two([sum.0[4], sum.0[5], sum.0[6], sum.0[7]], [0.; 4]);
                let opacity = sum.0[3].clamp(0., 255.);
                let color = sum.clamp(0., opacity);
                *pixel = [color.0[0], color.0[1], color.0[2], color.0[3]];
            }
        }
        out
    }

    /// The picture as bytes: blue, green, red and opacity, the colour not multiplied by it.
    pub fn bgra(&self) -> Vec<u8> {
        self.data
            .iter()
            .flat_map(|&[r, g, b, a]| {
                let whole = if a > 0. { 255. / a } else { 0. };
                [round(b * whole) as u8, round(g * whole) as u8, round(r * whole) as u8, round(a) as u8]
            })
            .collect()
    }

    /// The picture as bytes: red, green, blue (times opacity) and opacity.
    pub fn premultiplied(&self) -> Vec<u8> {
        self.data.iter().flat_map(|p| p.map(|c| round(c) as u8)).collect()
    }
}

/// Two colours side by side.
#[inline(always)]
fn two(a: [f32; 4], b: [f32; 4]) -> V {
    V([a[0], a[1], a[2], a[3], b[0], b[1], b[2], b[3]])
}

/// How much each of four pixels in a row counts at `t` between the middle two: sharp, and exactly
/// the pixel itself at 0.
#[inline(always)]
fn weights(t: f32) -> [f32; 4] {
    let (t2, t3) = (t * t, t * t * t);
    [0.5 * (2. * t2 - t - t3), 0.5 * (3. * t3 - 5. * t2 + 2.), 0.5 * (4. * t2 - 3. * t3 + t), 0.5 * (t3 - t2)]
}

#[inline(always)]
fn round(x: f32) -> f32 {
    ((x + 0.5) as i32).clamp(0, 255) as f32
}

pub fn clamp01(x: f32) -> f32 {
    x.clamp(0., 1.)
}

/// How much of a body's colour is plain black (0 to 1).
pub fn blackness(color: Rgb) -> f32 {
    clamp01((0.5 - color.into_iter().fold(0., f32::max)) / 0.1)
}

/// How much of a black one's colour has gone to grey, as no one can reach it (0 to 1).
pub fn faded(color: Rgb) -> f32 {
    clamp01((color.into_iter().fold(0., f32::max) - 0.22) / 0.05)
}

/// How much of a body's colour is plain white (0 to 1): a material shades that by itself, as there's
/// no colour to.
pub fn whiteness(color: Rgb) -> f32 {
    let [r, g, b] = color;
    let (low, high) = (r.min(g).min(b), r.max(g).max(b));
    clamp01((low - 0.84) / 0.06) * clamp01((0.09 - (high - low)) / 0.04)
}

pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// From 0 at `from` to 1 at `to`, at rest at both ends.
pub fn ease(t: f32, from: f32, to: f32) -> f32 {
    let u = clamp01((t - from) / (to - from));
    let x = u.min(1. - u);
    let rise = x * x * x * (10. + x * (6. * x - 15.));
    if u <= 0.5 { rise } else { 1. - rise }
}

/// How much a detail for small sizes counts at `size` points: half at `middle`.
pub fn small(size: f32, middle: f32, slope: f32) -> f32 {
    1. / (1. + (size / middle).powf(slope))
}
