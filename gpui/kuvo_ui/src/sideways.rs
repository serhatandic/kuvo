//! What scrolls sideways inside something that scrolls up and down: a wide code block in a chat, a
//! row of tabs. A trackpad's movement is never quite straight, and gpui offers each event to every
//! scroller under the pointer, so the chat would take the little that's up or down in a sideways
//! swipe. Here a gesture belongs to the direction it began in, until the fingers are off and its
//! glide has ended: sideways, only this moves, also at its ends; up or down, this doesn't.
//!
//! A mouse wheel is one step at a time and stays gpui's.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    App, Bounds, DispatchPhase, Div, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId, Pixels, Point,
    ScrollEvent, ScrollHandle, Stateful, StatefulInteractiveElement, TouchPhase, Window, point, px,
};

/// How far the fingers go before the direction is settled. Until then it follows whichever way
/// they've gone further, so a first touch that's a pixel off doesn't decide for the whole swipe.
const SETTLES: Pixels = px(8.);

/// Without word that fingers are down (a glide; a touchpad on Linux), a pause this long ends the
/// gesture. Slow fingers send events closer together than this, and nobody lifts and starts again
/// within it.
const PAUSE: Duration = Duration::from_millis(150);

/// `.sideways()`, last on a div with an id: it scrolls sideways, also where something around it
/// scrolls up and down. Use it instead of `overflow_x_scroll`.
pub trait ScrollsSideways {
    fn sideways(self) -> Sideways;
}

impl ScrollsSideways for Stateful<Div> {
    fn sideways(self) -> Sideways {
        Sideways { area: Some(self), scroll: None, wheel: false }
    }
}

pub struct Sideways {
    /// (Taken only while it's given its scroll position.)
    area: Option<Stateful<Div>>,
    scroll: Option<ScrollHandle>,
    wheel: bool,
}

impl Sideways {
    /// Keeps its position in `scroll`, for an owner that reads or sets it. Otherwise it keeps its own.
    pub fn track_scroll(mut self, scroll: &ScrollHandle) -> Self {
        self.scroll = Some(scroll.clone());
        self
    }

    /// A plain mouse wheel moves it too, without Shift: a row of tabs or chips.
    pub fn with_wheel(mut self) -> Self {
        self.wheel = true;
        self
    }

    fn area(&mut self) -> &mut Stateful<Div> {
        self.area.as_mut().expect("only taken within request_layout")
    }
}

/// What's kept from frame to frame.
#[derive(Clone, Default)]
pub struct Kept {
    scroll: ScrollHandle,
    gesture: Rc<RefCell<Gesture>>,
}

/// The trackpad gesture going on anywhere in the window, as one sideways scroller sees it.
#[derive(Default)]
struct Gesture {
    last: Option<Instant>,
    /// The system said fingers are down, and not yet that they lifted: however long they rest, it goes on.
    held: bool,
    /// Whether it began over this scroller, and this had something to scroll. Known from its first movement.
    here: Option<bool>,
    /// Where this scroller was then.
    from: Pixels,
    /// How far the fingers went, until that settled the direction.
    moved: Point<Pixels>,
    settled: bool,
}

/// What an event means for the scroller.
#[derive(Debug, PartialEq)]
enum Step {
    /// It's the scroller's alone, which goes here.
    Taken(Pixels),
    /// It's for whatever is around it. The scroller stays here.
    Left(Pixels),
}

impl Gesture {
    fn step(&mut self, by: Point<Pixels>, phase: TouchPhase, now: Instant, offset: Pixels, begins_here: impl FnOnce() -> bool) -> Step {
        let still = by == Point::default();
        let paused = !self.held && self.last.is_none_or(|last| now.duration_since(last) >= PAUSE);
        if phase == TouchPhase::Started || paused {
            // (Fingers only laid down may lift again without a word: held from the first movement.)
            *self = Self { held: phase == TouchPhase::Started && !still, ..Self::default() };
        }
        self.last = Some(now);
        if matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled) {
            // (On a Mac the glide comes after this, and is still the same gesture.)
            self.held = false;
        }
        if self.here.is_none() && !still {
            self.here = Some(begins_here());
            self.from = offset;
        }
        if self.here != Some(true) {
            return Step::Left(offset);
        }
        if self.settled {
            return if self.goes_sideways() { Step::Taken(offset + by.x) } else { Step::Left(offset) };
        }
        self.moved += by;
        self.settled = self.moved.x.abs().max(self.moved.y.abs()) >= SETTLES;
        // From where it began, so what came before the direction was clear isn't lost, or is undone.
        if self.goes_sideways() { Step::Taken(self.from + self.moved.x) } else { Step::Left(self.from) }
    }

    fn goes_sideways(&self) -> bool {
        self.moved.x.abs() > self.moved.y.abs()
    }
}

impl Element for Sideways {
    type RequestLayoutState = (<Stateful<Div> as Element>::RequestLayoutState, Kept);
    type PrepaintState = <Stateful<Div> as Element>::PrepaintState;

    fn id(&self) -> Option<ElementId> {
        self.area.as_ref().and_then(Element::id)
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        self.area.as_ref().and_then(Element::source_location)
    }

    fn request_layout(&mut self, id: Option<&GlobalElementId>, inspector: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, Self::RequestLayoutState) {
        let mut kept = window.with_element_state(id.expect("a stateful div has an id"), |kept: Option<Kept>, _| {
            let kept = kept.unwrap_or_default();
            (kept.clone(), kept)
        });
        if let Some(scroll) = &self.scroll {
            kept.scroll = scroll.clone();
        }
        let wheel = self.wheel;
        self.area = self.area.take().map(|area| {
            let area = area.overflow_x_scroll().track_scroll(&kept.scroll);
            if wheel { area } else { area.restrict_scroll_to_axis() }
        });
        let (layout, area) = self.area().request_layout(id, inspector, window, cx);
        (layout, (area, kept))
    }

    fn prepaint(&mut self, id: Option<&GlobalElementId>, inspector: Option<&InspectorElementId>, bounds: Bounds<Pixels>, state: &mut Self::RequestLayoutState, window: &mut Window, cx: &mut App) -> Self::PrepaintState {
        self.area().prepaint(id, inspector, bounds, &mut state.0, window, cx)
    }

    fn paint(&mut self, id: Option<&GlobalElementId>, inspector: Option<&InspectorElementId>, bounds: Bounds<Pixels>, state: &mut Self::RequestLayoutState, hitbox: &mut Self::PrepaintState, window: &mut Window, cx: &mut App) {
        let Kept { scroll, gesture } = state.1.clone();
        let area = hitbox.clone();
        let view = window.current_view();
        let stays: Rc<Cell<Option<Pixels>>> = Rc::default();

        // Listeners run from the last painted to the first. This one is the last of this scroller's:
        // gpui's own has just moved it by its share of an event that isn't its.
        window.on_mouse_event({
            let (scroll, stays) = (scroll.clone(), stays.clone());
            move |_: &ScrollEvent, phase, _, _| {
                if phase == DispatchPhase::Bubble && let Some(x) = stays.take() {
                    scroll.set_offset(point(x, scroll.offset().y));
                }
            }
        });
        self.area().paint(id, inspector, bounds, &mut state.0, hitbox, window, cx);
        // And this one the first, before gpui's own and whatever is around it.
        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            stays.set(None);
            if phase != DispatchPhase::Bubble || !event.delta.precise() {
                return;
            }
            let (at, most) = (scroll.offset(), scroll.max_offset().x);
            let begins_here = || most >= px(1.) && area.as_ref().is_some_and(|area| area.should_handle_scroll(window));
            let by = event.delta.pixel_delta(window.line_height());
            let step = gesture.borrow_mut().step(by, event.touch_phase, cx.background_executor().now(), at.x, begins_here);
            let (Step::Taken(x) | Step::Left(x)) = step;
            let x = x.clamp(-most, px(0.));
            if x != at.x {
                scroll.set_offset(point(x, at.y));
                cx.notify(view);
            }
            match step {
                Step::Taken(_) => cx.stop_propagation(),
                Step::Left(_) => stays.set(Some(x)),
            }
        });
    }
}
