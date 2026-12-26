//! Things put at exact places and part of the way in, for a screen that tells something once as
//! time passes (the app's first minutes). What comes with a press or repeats moves with
//! [`crate::motion`] instead.

use gpui::{AnyElement, Bounds, Div, IntoElement, ParentElement, Pixels, Styled, div, px};

pub fn lerp(a: f32, b: f32, p: f32) -> f32 {
    a + (b - a) * p
}

/// How far (0 to 1) what starts at `from` and takes `secs` is at `t`.
pub fn ramp(t: f32, from: f32, secs: f32) -> f32 {
    ((t - from) / secs).clamp(0., 1.)
}

pub fn ease_out(p: f32) -> f32 {
    1. - (1. - p).powi(3)
}

pub fn ease_in_out(p: f32) -> f32 {
    if p < 0.5 { 4. * p * p * p } else { 1. - (-2. * p + 2.).powi(3) / 2. }
}

/// A place on the window, in points.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Place {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Place {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// `p` of the way from here to there.
    pub fn to(self, there: Place, p: f32) -> Place {
        Place { x: lerp(self.x, there.x, p), y: lerp(self.y, there.y, p), w: lerp(self.w, there.w, p), h: lerp(self.h, there.h, p) }
    }

    pub fn middle(self) -> [f32; 2] {
        [self.x + self.w / 2., self.y + self.h / 2.]
    }

    pub fn moved(self, x: f32, y: f32) -> Place {
        Place { x: self.x + x, y: self.y + y, ..self }
    }

    /// A box at this place.
    pub fn frame(self) -> Div {
        div().absolute().left(px(self.x)).top(px(self.y)).w(px(self.w)).h(px(self.h))
    }
}

impl From<Bounds<Pixels>> for Place {
    fn from(at: Bounds<Pixels>) -> Self {
        Place { x: at.origin.x.into(), y: at.origin.y.into(), w: at.size.width.into(), h: at.size.height.into() }
    }
}

/// `child`, `w` wide at a place, `p` of the way in: it comes up a little as it shows. Not there at
/// all before.
pub fn comes(x: f32, y: f32, w: f32, p: f32, child: impl IntoElement) -> Option<AnyElement> {
    shows(x, y + (1. - p) * 6., w, p, child)
}

/// The same without coming up: as strong as `p`.
pub fn shows(x: f32, y: f32, w: f32, p: f32, child: impl IntoElement) -> Option<AnyElement> {
    (p > 0.001).then(|| div().absolute().left(px(x)).top(px(y)).w(px(w)).opacity(p.min(1.)).child(child).into_any_element())
}

/// `now` in place of `before`, `p` of the way. With `turns`, the first is gone before the second
/// comes: two lines of words never stand in each other.
pub fn crosses(p: f32, turns: bool, before: impl IntoElement, now: impl IntoElement) -> Div {
    let (goes, comes) = if turns { (ramp(p, 0., 0.45), ramp(p, 0.5, 0.5)) } else { (p, p) };
    div()
        .relative()
        .child(div().opacity(1. - goes).child(before))
        .children((comes > 0.).then(|| div().absolute().left_0().top_0().size_full().opacity(comes).child(now)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_way_starts_and_ends_where_it_says() {
        for ease in [ease_out, ease_in_out] {
            assert_eq!([ease(0.), ease(1.)], [0., 1.]);
            assert!((0..100).all(|step| ease(step as f32 / 100.) <= ease((step + 1) as f32 / 100.)));
        }
        assert_eq!([ramp(1., 2., 4.), ramp(4., 2., 4.), ramp(9., 2., 4.)], [0., 0.5, 1.]);
        let (a, b) = (Place::new(0., 10., 100., 20.), Place::new(50., 30., 200., 60.));
        assert_eq!([a.to(b, 0.), a.to(b, 1.)], [a, b]);
        assert_eq!(a.to(b, 0.5).middle(), [100., 40.]);
    }
}
