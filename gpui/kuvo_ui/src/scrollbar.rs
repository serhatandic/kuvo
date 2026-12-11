//! The scrollbar: a thin thumb along the edge of whatever scrolls (a list, the conversation, a
//! panel, code or a table that scrolls sideways), drawn only while there's more than fits.
//!
//! It reads where its content is from the same handle the scrolling element tracks, so it never
//! holds a position of its own. Put it beside the scrolling element in a `relative` parent the same
//! size as it (see [`Scrollbar::on`]); it covers that parent, takes clicks and drags only on its
//! track, and lets the wheel through to what scrolls.

use std::rc::Rc;

use gpui::{
    App, Bounds, DispatchPhase, InteractiveElement as _, StatefulInteractiveElement as _, ElementId, IntoElement, ListState, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, RenderOnce, ScrollHandle, Styled,
    UniformListScrollHandle, Window, canvas, div, fill, point, prelude::FluentBuilder as _, px,
};

use crate::theme::ActiveTheme;

/// Something that scrolls, as a scrollbar reads and moves it. Offsets are GPUI's: zero at the
/// start, negative as the content moves on.
pub trait ScrollSource: 'static {
    fn offset(&self) -> Point<Pixels>;
    /// How far it can scroll, each way (positive).
    fn max_offset(&self) -> Point<Pixels>;
    fn set_offset(&self, offset: Point<Pixels>);
    fn drag_started(&self) {}
    fn drag_ended(&self) {}
}

impl ScrollSource for ScrollHandle {
    fn offset(&self) -> Point<Pixels> {
        ScrollHandle::offset(self)
    }
    fn max_offset(&self) -> Point<Pixels> {
        ScrollHandle::max_offset(self)
    }
    fn set_offset(&self, offset: Point<Pixels>) {
        ScrollHandle::set_offset(self, offset)
    }
}

impl ScrollSource for UniformListScrollHandle {
    fn offset(&self) -> Point<Pixels> {
        self.0.borrow().base_handle.offset()
    }
    fn max_offset(&self) -> Point<Pixels> {
        self.0.borrow().base_handle.max_offset()
    }
    fn set_offset(&self, offset: Point<Pixels>) {
        self.0.borrow().base_handle.set_offset(offset)
    }
}

impl ScrollSource for ListState {
    fn offset(&self) -> Point<Pixels> {
        self.scroll_px_offset_for_scrollbar()
    }
    fn max_offset(&self) -> Point<Pixels> {
        self.max_offset_for_scrollbar()
    }
    fn set_offset(&self, offset: Point<Pixels>) {
        self.set_offset_from_scrollbar(offset)
    }
    fn drag_started(&self) {
        self.scrollbar_drag_started()
    }
    fn drag_ended(&self) {
        self.scrollbar_drag_ended()
    }
}

/// Which way a scrollbar runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    /// Down the right edge, for content that scrolls up and down.
    Vertical,
    /// Along the bottom edge, for code, diffs and tables that scroll sideways.
    Horizontal,
}

/// The thumb's width, its gap from the edge, the track a pointer can grab, and its shortest length.
const THUMB: Pixels = px(6.);
const INSET: Pixels = px(2.);
const TRACK: Pixels = px(10.);
const SHORTEST: Pixels = px(24.);

#[derive(Default)]
struct Grip {
    /// Where on the thumb the pointer holds it, while it's dragged.
    held: Option<Pixels>,
    /// The pointer is on the track.
    over: bool,
}

/// A scrollbar for what `source` scrolls. Its selector is its id. Whether there's more than fits
/// is read as it's painted, after what scrolls is laid out, so it's right from the first frame.
#[derive(IntoElement)]
pub struct Scrollbar {
    id: ElementId,
    axis: Axis,
    source: Rc<dyn ScrollSource>,
}

impl Scrollbar {
    pub fn vertical(id: impl Into<ElementId>, source: impl ScrollSource) -> Self {
        Self { id: id.into(), axis: Axis::Vertical, source: Rc::new(source) }
    }

    pub fn horizontal(id: impl Into<ElementId>, source: impl ScrollSource) -> Self {
        Self { id: id.into(), axis: Axis::Horizontal, source: Rc::new(source) }
    }

    /// `scroller` with this scrollbar over its edge: a `relative` parent that fills what the
    /// scroller would, holding both. The scroller should fill its parent (`size_full`).
    pub fn on(self, scroller: impl IntoElement) -> gpui::Div {
        div().relative().size_full().min_h_0().min_w_0().child(scroller).child(self)
    }
}

/// Something that scrolls, with its scrollbar (made by [`WithScrollbar`]). It takes the
/// scroller's place in its parent (its size, its share of a flex row or column, its margins and
/// where it's placed), so a scroller gains a scrollbar without being laid out again. It keeps the
/// position under the scroller's id from frame to frame, or reads the handle the screen keeps.
#[derive(IntoElement)]
pub struct ScrollArea {
    id: ElementId,
    axis: Axis,
    scroller: gpui::Stateful<gpui::Div>,
    handle: Option<ScrollHandle>,
}

/// A scrollbar for a scroller (a `Stateful<Div>` with `overflow_*_scroll`).
pub trait WithScrollbar {
    /// Up and down, the position kept by the scroll area.
    fn with_scrollbar(self) -> ScrollArea;
    /// Sideways, the position kept by the scroll area.
    fn with_sideways_scrollbar(self) -> ScrollArea;
    /// Up and down, reading the handle the scroller already tracks.
    fn with_scrollbar_of(self, handle: &ScrollHandle) -> ScrollArea;
    /// Sideways, reading the handle the scroller already tracks.
    fn with_sideways_scrollbar_of(self, handle: &ScrollHandle) -> ScrollArea;
}

impl WithScrollbar for gpui::Stateful<gpui::Div> {
    fn with_scrollbar(self) -> ScrollArea {
        ScrollArea::new(Axis::Vertical, self, None)
    }
    fn with_sideways_scrollbar(self) -> ScrollArea {
        ScrollArea::new(Axis::Horizontal, self, None)
    }
    fn with_scrollbar_of(self, handle: &ScrollHandle) -> ScrollArea {
        ScrollArea::new(Axis::Vertical, self, Some(handle.clone()))
    }
    fn with_sideways_scrollbar_of(self, handle: &ScrollHandle) -> ScrollArea {
        ScrollArea::new(Axis::Horizontal, self, Some(handle.clone()))
    }
}

impl ScrollArea {
    fn new(axis: Axis, mut scroller: gpui::Stateful<gpui::Div>, handle: Option<ScrollHandle>) -> Self {
        let id = scroller.interactivity().element_id.clone().expect("a scroller has an id");
        Self { id, axis, scroller, handle }
    }
}

impl RenderOnce for ScrollArea {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let mut scroller = self.scroller;
        let handle = match self.handle {
            Some(handle) => handle,
            None => {
                let handle = window.use_keyed_state((self.id.clone(), "scroll-position"), cx, |_, _| ScrollHandle::new()).read(cx).clone();
                scroller = scroller.track_scroll(&handle);
                handle
            }
        };
        // The area stands where the scroller stood: its size and share of the room (kept on the
        // scroller too, to fill the area), its margins and its place (moved). Inside, the scroller
        // may shrink to the area, so a cap on the area (`max_h_full`) makes it scroll.
        let mut area = div();
        {
            let (from, to) = (scroller.style(), area.style());
            to.size = from.size.clone();
            to.min_size = from.min_size.clone();
            to.max_size = from.max_size.clone();
            to.flex_grow = from.flex_grow;
            to.flex_shrink = from.flex_shrink;
            to.flex_basis = from.flex_basis;
            to.align_self = from.align_self;
            to.margin = std::mem::take(&mut from.margin);
            to.inset = std::mem::take(&mut from.inset);
            to.position = from.position.take();
            from.flex_shrink = Some(1.);
            if from.min_size.height.is_none() {
                from.min_size.height = Some(px(0.).into());
            }
            if from.min_size.width.is_none() {
                from.min_size.width = Some(px(0.).into());
            }
        }
        let bar = ElementId::Name(format!("{}-scrollbar", self.id).into());
        let scrollbar = Scrollbar { id: bar, axis: self.axis, source: Rc::new(handle) };
        let placed = area.style().position.is_some();
        area.when(!placed, |area| area.relative()).flex().flex_col().child(scroller).child(scrollbar)
    }
}

/// The thumb's start and length along a track `track` long, for an offset `at` of `max`.
fn thumb(track: Pixels, at: Pixels, max: Pixels) -> (Pixels, Pixels) {
    let content = track + max;
    let length = (track * (track / content)).max(SHORTEST).min(track);
    let share = if max > px(0.) { (-at / max).clamp(0., 1.) } else { 0. };
    ((track - length) * share, length)
}

impl RenderOnce for Scrollbar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let grip = window.use_keyed_state(self.id.clone(), cx, |_, _| Grip::default());
        let (held, over) = {
            let grip = grip.read(cx);
            (grip.held, grip.over)
        };
        let color = cx.theme().colors.text_faint.opacity(if held.is_some() || over { 0.7 } else { 0.4 });
        let axis = self.axis;
        let source = self.source;
        let selector = self.id.to_string();
        let along = move |p: Point<Pixels>| if axis == Axis::Vertical { p.y } else { p.x };
        div()
            .debug_selector(move || selector)
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds: Bounds<Pixels>, _, window, _| {
                        let max = along(source.max_offset());
                        if max <= px(0.5) {
                            return;
                        }
                        let (track_start, track_len) = match axis {
                            Axis::Vertical => (bounds.origin.y, bounds.size.height),
                            Axis::Horizontal => (bounds.origin.x, bounds.size.width),
                        };
                        let track = match axis {
                            Axis::Vertical => Bounds::new(point(bounds.right() - TRACK, bounds.origin.y), gpui::size(TRACK, bounds.size.height)),
                            Axis::Horizontal => Bounds::new(point(bounds.origin.x, bounds.bottom() - TRACK), gpui::size(bounds.size.width, TRACK)),
                        };
                        let (start, length) = thumb(track_len, along(source.offset()), max);
                        let quad = match axis {
                            Axis::Vertical => Bounds::new(point(bounds.right() - INSET - THUMB, track_start + start), gpui::size(THUMB, length)),
                            Axis::Horizontal => Bounds::new(point(track_start + start, bounds.bottom() - INSET - THUMB), gpui::size(length, THUMB)),
                        };
                        window.paint_quad(fill(quad, color).corner_radii(THUMB / 2.));

                        // Moves the thumb's start to `to` along the track, and the content with it.
                        let go = {
                            let source = source.clone();
                            move |to: Pixels| {
                                let room = track_len - length;
                                let share = if room > px(0.) { ((to - track_start) / room).clamp(0., 1.) } else { 0. };
                                let max_now = along(source.max_offset());
                                let at = -max_now * share;
                                let mut offset = source.offset();
                                match axis {
                                    Axis::Vertical => offset.y = at,
                                    Axis::Horizontal => offset.x = at,
                                }
                                source.set_offset(offset);
                            }
                        };
                        let thumb_start = track_start + start;
                        {
                            let grip = grip.clone();
                            let source = source.clone();
                            let go = go.clone();
                            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                                if phase != DispatchPhase::Bubble || event.button != MouseButton::Left || !track.contains(&event.position) {
                                    return;
                                }
                                let at = along(event.position);
                                let hold = if at >= thumb_start && at <= thumb_start + length { at - thumb_start } else { length / 2. };
                                source.drag_started();
                                go(at - hold);
                                grip.update(cx, |grip, cx| {
                                    grip.held = Some(hold);
                                    cx.notify();
                                });
                                cx.stop_propagation();
                                window.refresh();
                            });
                        }
                        {
                            let grip = grip.clone();
                            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                                if phase != DispatchPhase::Bubble {
                                    return;
                                }
                                let (was_held, was_over) = {
                                    let grip = grip.read(cx);
                                    (grip.held, grip.over)
                                };
                                if let Some(hold) = was_held.filter(|_| event.dragging()) {
                                    go(along(event.position) - hold);
                                    window.refresh();
                                }
                                let over = track.contains(&event.position);
                                if over != was_over {
                                    grip.update(cx, |grip, cx| {
                                        grip.over = over;
                                        cx.notify();
                                    });
                                }
                            });
                        }
                        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                            if phase != DispatchPhase::Bubble || grip.read(cx).held.is_none() {
                                return;
                            }
                            source.drag_ended();
                            grip.update(cx, |grip, cx| {
                                grip.held = None;
                                cx.notify();
                            });
                        });
                    },
                )
                .size_full(),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_thumb_is_the_share_shown_and_moves_with_the_offset() {
        // 100 of 400 shown: a quarter of the track, at the start, then at the end.
        assert_eq!(thumb(px(100.), px(0.), px(300.)), (px(0.), px(25.)));
        assert_eq!(thumb(px(100.), px(-300.), px(300.)), (px(75.), px(25.)));
        // A long list's thumb keeps its shortest length.
        assert_eq!(thumb(px(100.), px(0.), px(100_000.)).1, SHORTEST);
    }
}
