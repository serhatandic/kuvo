//! Things put at exact places and part of the way in, for a screen that tells something once as
//! time passes (the app's first minutes). What comes with a press or repeats moves with
//! [`crate::motion`] instead.

use std::{cell::Cell, rc::Rc};

use gpui::{
    AnyElement, App, Bounds, Div, Element, ElementId, GlobalElementId, IndentAdjustment, InspectorElementId, IntoElement, LayoutId, LineFragment, ParentElement, Pixels, Styled, Window,
    div, point, px,
};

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

/// How long something has been told (`t`, in seconds), and when anything in it next moves: what's
/// drawn asks it how far each thing is, so its owner knows when to draw again, and draws nothing
/// while all of it stands still.
#[derive(Clone, Debug)]
pub struct Time {
    pub t: f32,
    next: Rc<Cell<f32>>,
}

impl Time {
    pub fn at(t: f32) -> Self {
        Self { t, next: Rc::new(Cell::new(f32::INFINITY)) }
    }

    /// Long over: everything told is there.
    pub fn over() -> Self {
        Self::at(f32::MAX)
    }

    /// The same time for what starts at `from`.
    pub fn since(&self, from: f32) -> Self {
        self.told(self.t - from)
    }

    /// Something in it that began at a moment of its own, `t` ago.
    pub fn told(&self, t: f32) -> Self {
        Self { t, next: self.next.clone() }
    }

    /// [`ramp`], noted.
    pub fn ramp(&self, from: f32, secs: f32) -> f32 {
        self.moves(from, from + secs);
        ramp(self.t, from, secs)
    }

    /// Whether it's `from` or later, noted.
    pub fn past(&self, from: f32) -> bool {
        self.moves(from, from);
        self.t >= from
    }

    /// Something that keeps its own time moves from `from` until `until`.
    pub fn moves(&self, from: f32, until: f32) {
        let next = if self.t < from { from - self.t } else if self.t < until { 0. } else { return };
        self.next.set(self.next.get().min(next));
    }

    /// In how many seconds something moves: 0 while it does, none where nothing more will.
    pub fn next(&self) -> Option<f32> {
        Some(self.next.get()).filter(|next| next.is_finite())
    }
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

/// How wide `words` are to be in `room` where they stand in its middle: all of it where they need one
/// line, else as narrow as they can be without needing another, so that no word is left by itself.
pub fn even_width(words: &str, size: Pixels, room: Pixels, cx: &App) -> Pixels {
    let mut wraps = cx.text_system().line_wrapper(gpui::font(crate::theme::UI_FONT), size);
    let mut lines = |w: Pixels| -> usize { words.lines().map(|line| wraps.wrap_line(&[LineFragment::text(line)], w, IndentAdjustment::NoIndent).count()).sum() };
    let breaks = lines(room);
    if breaks == 0 {
        return room;
    }
    let (mut under, mut enough) = (px(0.), room);
    while enough - under > px(4.) {
        let half = (under + enough) / 2.;
        if lines(half) > breaks { under = half } else { enough = half }
    }
    (enough + px(2.)).min(room)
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

/// `child` on its way to where it's laid out, `p` of the way there: it left with its top at `from`
/// on the window, and `aside` from where it goes.
pub fn arrives(from: Pixels, aside: Pixels, p: f32, child: impl IntoElement) -> Arrives {
    Arrives { from, aside, p, child: child.into_any_element() }
}

pub struct Arrives {
    from: Pixels,
    aside: Pixels,
    p: f32,
    child: AnyElement,
}

impl Element for Arrives {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), window: &mut Window, cx: &mut App) {
        let left = 1. - self.p;
        window.with_element_offset(point(self.aside * left, (self.from - bounds.origin.y) * left), |window| self.child.prepaint(window, cx));
    }

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, _: Bounds<Pixels>, _: &mut (), _: &mut (), window: &mut Window, cx: &mut App) {
        self.child.paint(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn its_owner_knows_when_to_draw_again() {
        let next = |t: f32| {
            let time = Time::at(t);
            time.since(1.).ramp(0., 0.5);
            time.past(3.);
            time.next()
        };
        assert_eq!([0., 1., 1.25, 1.5, 3., 9.].map(next), [Some(1.), Some(0.), Some(0.), Some(1.5), None, None]);
        assert_eq!((Time::over().ramp(1., 0.5), Time::over().next()), (1., None));
    }

    #[gpui::test]
    fn words_in_the_middle_leave_none_by_itself(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let (words, size) = ("From your projects on this Mac. These only read, nothing is changed.", px(13.));
            let of = |words: &str, room: f32| f32::from(even_width(words, size, px(room), cx));
            // As wide as they are they need one line: there's nothing to do.
            assert_eq!(of(words, 2_000.), 2_000.);
            let whole = (1..2_000).map(|room| room as f32).find(|room| of(words, *room) == *room && of(words, *room + 1.) == *room + 1. && of(words, *room + 40.) == *room + 40.).unwrap();
            // A little less, and there are two: about half of it each, not all but a word and that word.
            let two = of(words, whole - 6.);
            assert!(two > whole * 0.45 && two < whole * 0.65, "{two} of {whole}");
            // In room of exactly that much they stay as they are.
            assert!((of(words, two) - two).abs() <= 4., "{} in {two}", of(words, two));
            // Each paragraph has lines of its own.
            assert_eq!(of("One.\nTwo.", 400.), 400.);
        });
    }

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
