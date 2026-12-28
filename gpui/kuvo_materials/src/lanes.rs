//! Eight numbers at a time, so the compiler can use the processor's vector instructions on every
//! system without a crate or intrinsics for each.

use std::ops::{Add, AddAssign, Div, Mul, MulAssign, Neg, Sub, SubAssign};

pub const LANES: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(align(32))]
pub struct V(pub [f32; LANES]);

/// Which of the eight something holds for: all bits set or none.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(align(32))]
pub struct Mask(pub [u32; LANES]);

#[inline(always)]
pub fn v(x: f32) -> V {
    V([x; LANES])
}

macro_rules! each {
    ($i:ident => $e:expr) => {{
        let mut out = [Default::default(); LANES];
        let mut $i = 0;
        while $i < LANES {
            out[$i] = $e;
            $i += 1;
        }
        out
    }};
}

macro_rules! operator {
    ($trait:ident, $method:ident, $op:tt) => {
        impl $trait for V {
            type Output = V;
            #[inline(always)]
            fn $method(self, o: V) -> V {
                V(each!(i => self.0[i] $op o.0[i]))
            }
        }
        impl $trait<f32> for V {
            type Output = V;
            #[inline(always)]
            fn $method(self, o: f32) -> V {
                V(each!(i => self.0[i] $op o))
            }
        }
        impl $trait<V> for f32 {
            type Output = V;
            #[inline(always)]
            fn $method(self, o: V) -> V {
                V(each!(i => self $op o.0[i]))
            }
        }
    };
}
operator!(Add, add, +);
operator!(Sub, sub, -);
operator!(Mul, mul, *);
operator!(Div, div, /);

impl Neg for V {
    type Output = V;
    #[inline(always)]
    fn neg(self) -> V {
        V(each!(i => -self.0[i]))
    }
}

impl<T> AddAssign<T> for V where V: Add<T, Output = V> {
    #[inline(always)]
    fn add_assign(&mut self, o: T) {
        *self = *self + o;
    }
}

impl<T> SubAssign<T> for V where V: Sub<T, Output = V> {
    #[inline(always)]
    fn sub_assign(&mut self, o: T) {
        *self = *self - o;
    }
}

impl<T> MulAssign<T> for V where V: Mul<T, Output = V> {
    #[inline(always)]
    fn mul_assign(&mut self, o: T) {
        *self = *self * o;
    }
}

impl From<f32> for V {
    #[inline(always)]
    fn from(x: f32) -> V {
        v(x)
    }
}

impl V {
    #[inline(always)]
    pub fn min(self, o: impl Into<V>) -> V {
        let o = o.into();
        V(each!(i => if self.0[i] < o.0[i] { self.0[i] } else { o.0[i] }))
    }

    #[inline(always)]
    pub fn max(self, o: impl Into<V>) -> V {
        let o = o.into();
        V(each!(i => if self.0[i] > o.0[i] { self.0[i] } else { o.0[i] }))
    }

    #[inline(always)]
    pub fn clamp(self, lo: f32, hi: f32) -> V {
        self.max(lo).min(hi)
    }

    /// Between 0 and 1.
    #[inline(always)]
    pub fn sat(self) -> V {
        self.clamp(0., 1.)
    }

    #[inline(always)]
    pub fn abs(self) -> V {
        V(each!(i => self.0[i].abs()))
    }

    #[inline(always)]
    pub fn sqrt(self) -> V {
        V(each!(i => self.0[i].sqrt()))
    }

    /// (By way of whole numbers: `f32::floor` is a call on the oldest processors. Good to 2^31.)
    #[inline(always)]
    pub fn floor(self) -> V {
        V(each!(i => {
            let whole = self.0[i] as i32 as f32;
            whole - if whole > self.0[i] { 1. } else { 0. }
        }))
    }

    #[inline(always)]
    pub fn fract(self) -> V {
        self - self.floor()
    }

    /// 1, 0 or -1.
    #[inline(always)]
    pub fn sign(self) -> V {
        V(each!(i => if self.0[i] > 0. { 1. } else if self.0[i] < 0. { -1. } else { 0. }))
    }

    #[inline(always)]
    pub fn lt(self, o: impl Into<V>) -> Mask {
        let o = o.into();
        Mask(each!(i => if self.0[i] < o.0[i] { u32::MAX } else { 0 }))
    }

    #[inline(always)]
    pub fn gt(self, o: impl Into<V>) -> Mask {
        o.into().lt(self)
    }

    /// The sine, to about 2e-7 for the angles used here (some hundred turns at most).
    #[inline(always)]
    pub fn sin(self) -> V {
        // To half a turn about 0, then folded to a quarter.
        let turns = self * std::f32::consts::FRAC_1_PI;
        let k = (turns + 0.5).floor();
        // (Pi in two parts: the first is exact when multiplied by a small whole number.)
        let x = self - k * 3.140_625 - k * 9.676_535_9e-4;
        let odd = k - (k * 0.5).floor() * 2.;
        let x2 = x * x;
        let s = x + x * x2 * (-1.666_585_2e-1 + x2 * (8.313_950_2e-3 + x2 * -1.852_467e-4));
        s * (1. - 2. * odd)
    }

    #[inline(always)]
    pub fn cos(self) -> V {
        (self + std::f32::consts::FRAC_PI_2).sin()
    }

    /// `e` to this power.
    #[inline(always)]
    pub fn exp(self) -> V {
        (self * std::f32::consts::LOG2_E).exp2()
    }

    /// 2 to this power (0 far below what a picture can show).
    #[inline(always)]
    pub fn exp2(self) -> V {
        let x = self.clamp(-126., 126.);
        let whole = x.floor();
        let f = x - whole;
        let p = 1. + f * (0.693_147 + f * (0.240_230_12 + f * (5.548_138e-2 + f * (9.683_567e-3 + f * (1.239_133e-3 + f * 2.188_085_6e-4)))));
        V(each!(i => p.0[i] * f32::from_bits(((whole.0[i] as i32 + 127) as u32) << 23)))
    }

    /// The logarithm to base 2, of a number over 0.
    #[inline(always)]
    pub fn log2(self) -> V {
        let bits: [u32; LANES] = each!(i => self.0[i].to_bits());
        // (The mantissa between the root of a half and the root of 2, around 1.)
        let shifted: [u32; LANES] = each!(i => bits[i].wrapping_sub(0x3f35_04f3));
        let e = V(each!(i => (shifted[i] as i32 >> 23) as f32));
        let m = V(each!(i => f32::from_bits((shifted[i] & 0x007f_ffff) + 0x3f35_04f3)));
        let t = (m - 1.) / (m + 1.);
        let t2 = t * t;
        e + t * (2.885_390_1 + t2 * (0.961_796_7 + t2 * (0.577_078 + t2 * 0.412_198_6)))
    }

    /// This, at least 0, to the power `p`.
    #[inline(always)]
    pub fn powf(self, p: f32) -> V {
        (self.max(1e-30).log2() * p).exp2().and(self.gt(0.))
    }

    /// The same where `mask` holds, 0 elsewhere.
    #[inline(always)]
    pub fn and(self, mask: Mask) -> V {
        V(each!(i => f32::from_bits(self.0[i].to_bits() & mask.0[i])))
    }

    #[inline(always)]
    pub fn largest(self) -> f32 {
        self.0.into_iter().fold(f32::MIN, f32::max)
    }

    #[inline(always)]
    pub fn least(self) -> f32 {
        self.0.into_iter().fold(f32::MAX, f32::min)
    }
}

impl Mask {
    #[inline(always)]
    pub fn pick(self, yes: V, no: V) -> V {
        V(each!(i => f32::from_bits((yes.0[i].to_bits() & self.0[i]) | (no.0[i].to_bits() & !self.0[i]))))
    }

    #[inline(always)]
    pub fn both(self, o: Mask) -> Mask {
        Mask(each!(i => self.0[i] & o.0[i]))
    }

    #[inline(always)]
    pub fn either(self, o: Mask) -> Mask {
        Mask(each!(i => self.0[i] ^ o.0[i]))
    }

    #[inline(always)]
    pub fn any(self) -> bool {
        self.0.into_iter().fold(0, |a, b| a | b) != 0
    }
}

#[inline(always)]
pub fn mix(a: impl Into<V>, b: impl Into<V>, t: impl Into<V>) -> V {
    let (a, b) = (a.into(), b.into());
    a + (b - a) * t.into()
}

#[inline(always)]
pub fn smoothstep(from: impl Into<V>, to: impl Into<V>, x: impl Into<V>) -> V {
    let from = from.into();
    let t = ((x.into() - from) / (to.into() - from)).sat();
    t * t * (3. - 2. * t)
}

/// The angle of a point from the x axis, between minus and plus half a turn.
#[inline(always)]
pub fn atan2(y: V, x: V) -> V {
    let (ax, ay) = (x.abs(), y.abs());
    let steep = ay.gt(ax);
    let t = steep.pick(ax, ay) / steep.pick(ay, ax).max(1e-30);
    let t2 = t * t;
    let a = t * (1. + t2 * (-0.333_331_45 + t2 * (0.199_935_51 + t2 * (-0.142_089 + t2 * (0.106_562_64 + t2 * (-0.075_289_64 + t2 * (0.042_909_61 + t2 * (-0.016_165_737 + t2 * 0.002_866_225_7))))))));
    let a = steep.pick(std::f32::consts::FRAC_PI_2 - a, a);
    let a = x.lt(0.).pick(std::f32::consts::PI - a, a);
    y.lt(0.).pick(-a, a)
}

#[inline(always)]
pub fn length(x: V, y: V) -> V {
    (x * x + y * y).sqrt()
}

/// A colour, or any three numbers.
pub type V3 = [V; 3];

#[inline(always)]
pub fn v3(c: [f32; 3]) -> V3 {
    c.map(v)
}

#[inline(always)]
pub fn mix3(a: V3, b: V3, t: V) -> V3 {
    [mix(a[0], b[0], t), mix(a[1], b[1], t), mix(a[2], b[2], t)]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(what: &str, lanes: impl Fn(V) -> V, exact: impl Fn(f64) -> f64, from: f32, to: f32, by: f64) {
        let mut worst = (0f64, 0f32);
        for i in 0..4000 {
            let x = from + (to - from) * i as f32 / 3999.;
            let off = (f64::from(lanes(v(x)).0[3]) - exact(f64::from(x))).abs();
            if off > worst.0 {
                worst = (off, x);
            }
        }
        assert!(worst.0 < by, "{what} is off by {} at {}", worst.0, worst.1);
    }

    #[test]
    fn the_functions_are_as_exact_as_a_picture_needs() {
        near("sin", V::sin, f64::sin, -60., 60., 6e-6);
        near("cos", V::cos, f64::cos, -60., 60., 8e-6);
        near("exp", V::exp, f64::exp, -30., 1., 3e-6);
        near("log2", V::log2, f64::log2, 0.001, 8., 4e-6);
        near("powf", |x| x.powf(2.4), |x| x.powf(2.4), 0., 1., 3e-6);
        near("floor", V::floor, f64::floor, -9., 9., 1e-9);
        near("atan2", |a| atan2(a.sin() * 2., a.cos() * 2.), |a| a, -3.14, 3.14, 3e-6);
    }
}
