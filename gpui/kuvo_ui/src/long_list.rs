//! Rows in a list that scrolls and may grow to thousands: they're drawn in stretches, and one far
//! off screen only keeps its place, as tall as it was when it was last drawn. Any row may be any
//! height; the list scrolls and looks as if all of them were drawn.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{AnyElement, IntoElement, ParentElement, Pixels, ScrollHandle, Styled, canvas, div, px};

/// How many rows a stretch has.
const STRETCH: usize = 20;
/// How far past the edges of what shows rows are still drawn: a flick doesn't outrun them.
const PAST: Pixels = px(800.);

/// Where a stretch was, from the top of all that scrolls, and how tall.
type Place = Option<(Pixels, Pixels)>;

/// What a long list keeps between draws: where each stretch was.
#[derive(Clone, Default)]
pub struct LongList {
    places: Rc<RefCell<Vec<Place>>>,
}

impl LongList {
    /// `count` rows, each made by `row`, in what `scroll` scrolls.
    pub fn rows(&self, scroll: &ScrollHandle, count: usize, mut row: impl FnMut(usize) -> AnyElement) -> Vec<AnyElement> {
        let stretches = count.div_ceil(STRETCH);
        self.places.borrow_mut().resize(stretches, None);
        let (top, tall) = (-scroll.offset().y, scroll.bounds().size.height);
        (0..stretches)
            .map(|at| {
                let rows = at * STRETCH..count.min((at + 1) * STRETCH);
                // (The last one may have grown since.)
                let known = self.places.borrow()[at].filter(|_| tall > px(0.) && at + 1 < stretches);
                let far = known.filter(|(start, height)| *start + *height < top - PAST || *start > top + tall + PAST);
                let (places, scroll) = (self.places.clone(), scroll.clone());
                let measure = canvas(
                    move |bounds, _, _| {
                        if let Some(place) = places.borrow_mut().get_mut(at) {
                            *place = Some((bounds.top() - scroll.bounds().top() - scroll.offset().y, bounds.size.height));
                        }
                    },
                    |_, _, _, _| {},
                );
                let stretch = div().relative().flex_none().w_full().min_w_0().flex().flex_col().child(measure.absolute().size_full());
                match far {
                    Some((_, height)) => stretch.h(height).into_any_element(),
                    None => stretch.children(rows.map(&mut row)).into_any_element(),
                }
            })
            .collect()
    }
}

/// Whether what `scroll` scrolls was scrolled to near its end.
pub fn is_near_end(scroll: &ScrollHandle) -> bool {
    let (at, most) = (-scroll.offset().y, scroll.max_offset().y);
    at > px(0.) && most - at < px(240.)
}
