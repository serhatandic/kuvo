//! The chat list: a conversation's messages, newest at the bottom.
//!
//! - Anchored to the bottom: a short conversation sits just above the composer.
//! - Fills the whole height, with the composer floating over its bottom: the list is padded at its
//!   end by the composer's height ([`ChatListState::floating`] measures it), so the last message
//!   scrolls clear of it while what's above scrolls under it.
//! - Follows new text while it streams, as long as you're at the bottom.
//! - Scroll up and it stays exactly where you left it while text keeps arriving.
//! - While you're away from the bottom, a button jumps back to the latest; it says "New
//!   messages" if something arrived since you scrolled up.
//! - Open or close something above what you pressed ([`ChatListState::hold`]) and what you pressed
//!   stays under the pointer. So does something that opens under itself
//!   ([`ChatListState::hold_above`]), also at the latest message.
//! - Messages can be any height and change height; only those near the view are laid out.
//!
//! The list itself is GPUI's `list` (Apache-2.0), which keeps the scroll anchored to an item and
//! can follow its tail; this block adds the conversation's behaviour and look around it.

use std::{cell::{Cell, RefCell}, ops::Range, rc::Rc};

use gpui::{
    AnyElement, App, Bounds, Context, Element, ElementId, FollowMode, GlobalElementId, InspectorElementId, LayoutId, InteractiveElement, IntoElement, ListAlignment,
    ListState, ParentElement, Pixels, RenderOnce, SharedString, Styled, Window, canvas, div, list, prelude::FluentBuilder as _, px,
};

use crate::{
    button::{Button, ButtonSize},
    icon::IconName,
    selection::{SelectionState, Spot},
    theme::{ActiveTheme, space},
};

/// Keep the original character through a whole resize. Picking a new first word at
/// each width would gradually walk backwards through a paragraph.
struct Reading {
    top: gpui::ListOffset,
    row: usize,
    spot: Option<Spot>,
    y: Pixels,
    pressed: bool,
}

/// The state of a chat list. Cheap to clone; clones share the same list.
#[derive(Clone)]
pub struct ChatListState {
    list: ListState,
    unseen: Rc<Cell<bool>>,
    reading: Rc<RefCell<Option<Reading>>>,
    /// Whether the reader has scrolled since [`Self::note_place`].
    moved: Rc<Cell<bool>>,
    /// Its messages end before the latest: the reader's further back than what's kept of them.
    apart: Rc<Cell<bool>>,
    /// A navigation waiting on older rows. Any newer user scroll supersedes it.
    pending: Rc<RefCell<Option<(String, Pixels)>>>,
    /// A line to be in view at the next layout ([`Self::show_line`]).
    line: Rc<RefCell<Option<Spot>>>,
    /// Whether the reader's at a line they went to, which stays where it is also at the latest.
    at_line: Rc<Cell<bool>>,
    /// The height of what floats over the list's bottom (the composer, and what's stacked on it).
    inset: Rc<Cell<Pixels>>,
    /// How much of that height the last message doesn't make way for ([`ChatListState::docked_holding`]).
    covered: Rc<Cell<Pixels>>,
    /// The message whose end stays where it is at the next layout, and how far down the view that is.
    held: Rc<Cell<Option<(usize, Pixels)>>>,
    /// Room over the first message, so one held in a conversation shorter than the view stays where
    /// it is. Gone once the reader's back at the latest.
    lead: Rc<Cell<Pixels>>,
    /// Whether the next layout is the first since a message was held away from the latest.
    left: Rc<Cell<bool>>,
    /// What was last opened under its line, by its [`Opened`]'s key, and how high it was as last
    /// laid out (none until it is).
    opened: Rc<RefCell<Option<(SharedString, Option<Pixels>)>>>,
    /// The room [`ChatList`] was given over the first message and under the last.
    spaces: Rc<Cell<(Pixels, Pixels)>>,
    /// Whether the first message takes the room the others leave, and how much that is.
    fills: Rc<Cell<bool>>,
    first: Rc<Cell<gpui::Size<Pixels>>>,
    /// Measures the messages again when the text size changes, while the list is kept.
    _sized: Rc<gpui::Subscription>,
}

impl ChatListState {
    /// A list of `count` messages, scrolled to the latest and following it. The view that owns
    /// it is redrawn when the reader scrolls, so the jump button comes and goes.
    pub fn new<V: 'static>(count: usize, cx: &mut Context<V>) -> Self {
        let list = ListState::new(count, ListAlignment::Bottom, px(1200.));
        list.set_follow_mode(FollowMode::Tail);
        let sized = Rc::new(crate::theme::remeasure_on_text_size(&list, cx));
        let unseen = Rc::new(Cell::new(false));
        let view = cx.entity().downgrade();
        let pending = Rc::new(RefCell::new(None));
        let requested = pending.clone();
        let seen = unseen.clone();
        let moved = Rc::new(Cell::new(false));
        let scrolled = moved.clone();
        let (line, at_line) = (Rc::new(RefCell::new(None)), Rc::new(Cell::new(false)));
        let (wanted, left_line) = (line.clone(), at_line.clone());
        list.set_scroll_handler(move |event, _window, cx| {
            requested.take();
            wanted.take();
            left_line.set(false);
            scrolled.set(true);
            if event.is_following_tail {
                seen.set(false);
            }
            view.update(cx, |_, cx| cx.notify()).ok();
        });
        Self { list, unseen, reading: Rc::default(), moved, apart: Rc::default(), pending, line, at_line, inset: Rc::new(Cell::new(px(0.))), covered: Rc::default(), held: Rc::default(), lead: Rc::default(), left: Rc::default(), opened: Rc::default(), spaces: Rc::default(), fills: Rc::default(), first: Rc::default(), _sized: sized }
    }

    /// Put inside what floats over the list's bottom, filling it: measures its height as it's laid
    /// out, and pads the list's end by as much (drawn again at once where it changed, so a composer
    /// that grows never covers the last message).
    pub fn floating(&self) -> impl IntoElement {
        measured_height(self.inset.clone())
    }

    /// Lay out the floating composer first so a handoff between it and the
    /// transcript uses one frame's geometry, even when both change height.
    pub fn docked(&self, transcript: AnyElement, composer: AnyElement) -> impl IntoElement {
        self.docked_holding(transcript, composer, |_, _| px(0.))
    }

    /// The same, with the last message staying where it is as the composer grows by `hold` (asked
    /// once the composer is laid out): that much of it covers the gap under the message instead of
    /// moving it. No more than that gap, or it would cover the message's words.
    pub fn docked_holding(&self, transcript: AnyElement, composer: AnyElement, hold: impl Fn(&mut Window, &mut App) -> Pixels + 'static) -> impl IntoElement {
        Docked { transcript, composer, inset: self.inset.clone(), covered: self.covered.clone(), hold: Box::new(hold) }
    }

    /// How much of the list's bottom is under what floats over it.
    pub fn bottom_inset(&self) -> Pixels {
        self.inset.get()
    }

    /// The first message is drawn as tall as the room the ones under it leave
    /// ([`Self::first_room`]), so a conversation that has just begun fills the view from its top.
    pub fn fill_first(&self, fills: bool) {
        self.fills.set(fills);
    }

    /// How much room that is, as wide as the list, for the first message to be laid out in (0 high:
    /// the others need all of it).
    pub fn first_room(&self) -> gpui::Size<Pixels> {
        self.first.get()
    }

    /// Lays out what's under the first message, as far as there's room for more over it.
    fn measure_first(&self, bounds: Bounds<Pixels>, render: &mut RenderItem, window: &mut Window, cx: &mut App) {
        if !self.fills.get() {
            return;
        }
        let space = gpui::size(gpui::AvailableSpace::Definite(bounds.size.width), gpui::AvailableSpace::MinContent);
        let mut room = bounds.size.height - self.spaces.get().0 - self.under();
        for ix in (1..self.item_count()).rev() {
            if room <= px(0.) {
                break;
            }
            room -= render(ix, window, cx).layout_as_root(space, window, cx).height;
        }
        let room = gpui::size(bounds.size.width, room.max(px(0.)));
        if self.first.replace(room) == room || self.item_count() == 0 {
            return;
        }
        self.list.remeasure_items(0..1);
        // (Alone, and more than fits: it's read from its top.)
        if self.item_count() == 1 && self.is_following() && render(0, window, cx).layout_as_root(space, window, cx).height > room.height {
            self.left.set(true);
            self.list.scroll_to(gpui::ListOffset { item_ix: 0, offset_in_item: px(0.) });
        }
    }

    /// The room under the last message.
    fn under(&self) -> Pixels {
        (self.inset.get() + self.spaces.get().1 - self.covered.get()).max(px(0.))
    }

    /// Messages were added at the end.
    pub fn push(&self, count: usize) {
        let end = self.list.item_count();
        self.list.splice(end..end, count);
        self.note_arrival();
    }

    /// A message changed (text streamed into it, a tool result came back): measure it again.
    /// The reader's place is kept, unless they're following the latest.
    pub fn changed(&self, ix: usize) {
        // Only a change below what the reader sees is news; one above or in view isn't.
        let below = self.list.item_is_below_viewport(ix) == Some(true);
        self.list.remeasure_items(ix..ix + 1);
        if below {
            self.note_arrival();
        }
    }

    /// Message `ix` was pressed at its end, and it or those above it are about to change height: keep
    /// its end where it is. Call it before [`Self::changed`]. (At the latest it stays by itself: the
    /// list keeps to its end.)
    pub fn hold(&self, ix: usize) {
        if let Some(place) = self.place(ix) {
            self.hold_at(ix, place.end);
        }
    }

    /// Where message `ix` is, down the view from its top; none while following the latest, or where
    /// it isn't laid out.
    pub fn place(&self, ix: usize) -> Option<Range<Pixels>> {
        if self.list.is_following_tail() {
            return None;
        }
        let message = self.list.bounds_for_item(ix)?;
        let top = self.list.viewport_bounds().top() - self.lead.get();
        Some(message.top() - top..message.bottom() - top)
    }

    /// How far down the view its messages show: to what floats over its bottom.
    pub fn shown_height(&self) -> Pixels {
        self.list.viewport_bounds().size.height - self.spaces.get().0 - self.inset.get()
    }

    /// Message `ix`'s end goes `end` down the view (as [`Self::place`] says it) at the next layout:
    /// for one held through [`Self::sync_rows`].
    pub fn hold_at(&self, ix: usize, end: Pixels) {
        self.held.set(Some((ix, end)));
    }

    /// Something in a message was pressed and what's under it is about to change height: keep it,
    /// and all above it, where it is. Call it before [`Self::changed`]. (Away from the latest the
    /// list does by itself; at the latest this stops following.)
    pub fn hold_above(&self) {
        let count = self.item_count();
        if !self.list.is_following_tail() || count == 0 {
            return;
        }
        let room = self.room();
        self.list.scroll_to(gpui::ListOffset { item_ix: count, offset_in_item: px(0.) });
        self.list.scroll_by(-room);
        // (Shorter than the view, it sits at its bottom: the room over it stays.)
        let top = self.list.logical_scroll_top();
        let short = if top.item_ix == 0 && top.offset_in_item <= px(0.) {
            self.list.bounds_for_item(count - 1).map(|last| room - (last.bottom() - self.list.viewport_bounds().top()))
        } else {
            None
        };
        self.lead.set(short.unwrap_or_default().max(px(0.)));
        self.left.set(true);
    }

    /// Record the line in the last painted layout. Buttons and other non-text rows
    /// have no character, so keep the top of their row.
    fn reading_at(&self, text: &SelectionState, press: Option<gpui::Point<Pixels>>) -> Option<Reading> {
        if self.is_following() { return None; }
        let top = self.list.logical_scroll_top();
        let origin = self.list.viewport_bounds().top() + self.spaces.get().0;
        let line = text.reading_line(origin, press);
        let y = press.map(|p| p.y).or_else(|| line.as_ref().map(|(_, y)| *y)).unwrap_or(origin);
        let row = (top.item_ix..self.item_count()).find(|&ix| {
            self.place(ix).is_some_and(|r| r.end > y.max(origin) - origin)
        })?;
        let (spot, y) = match line {
            Some((spot, y)) => (Some(spot), y - origin),
            None => (None, self.place(row)?.start),
        };
        Some(Reading { top, row, spot, y, pressed: press.is_some() })
    }

    /// Lay out only from the held line back to the top. A fold holds a row's end,
    /// a width change holds the pressed line or the text at the top of the view.
    fn keep_held(&self, bounds: Bounds<Pixels>, text: Option<&SelectionState>, render: &mut RenderItem, window: &mut Window, cx: &mut App) {
        let space = gpui::size(gpui::AvailableSpace::Definite(bounds.size.width), gpui::AvailableSpace::MinContent);
        let mut reading = self.reading.borrow_mut();
        let resized = bounds.size.width != self.list.viewport_bounds().size.width;
        if self.is_following() || self.held.get().is_some() || reading.as_ref().is_some_and(|r| {
            r.top != self.list.logical_scroll_top() || r.row >= self.item_count() || r.pressed && !resized
        }) {
            *reading = None;
        }
        let (mut top, mut above) = if let Some((ix, end)) = self.held.take().filter(|(ix, _)| *ix < self.item_count()) {
            (ix, end - render(ix, window, cx).layout_as_root(space, window, cx).height)
        } else if resized && let (Some(r), Some(text)) = (reading.as_mut(), text) {
            r.pressed = false;
            let mut above = r.y;
            if let Some(spot) = &r.spot {
                let Some(line) = text.measure_line(spot, window, |window| {
                    render(r.row, window, cx).layout_as_root(space, window, cx);
                }) else {
                    *reading = None;
                    return;
                };
                above -= line.top;
            }
            (r.row, above)
        } else {
            return;
        };
        self.left.set(true);
        while top > 0 && above > px(0.) {
            top -= 1;
            above -= render(top, window, cx).layout_as_root(space, window, cx).height;
        }
        self.lead.set(above.max(px(0.)));
        self.list.scroll_to(gpui::ListOffset { item_ix: top, offset_in_item: (-above).max(px(0.)) });
    }

    /// `spot`'s line is in view from the next layout on, which measures it first: where it is, if
    /// it's in view already, else in the middle. `stay`: it's what the reader went to, so it stays
    /// there while messages come, also at the latest, until they scroll or [`Self::leave_line`].
    pub fn show_line(&self, spot: Spot, stay: bool) {
        self.pending.take();
        self.line.replace(Some(spot));
        self.at_line.set(stay);
    }

    /// The reader's done with the line they went to: at the latest, it's followed again.
    pub fn leave_line(&self) {
        self.line.take();
        self.at_line.set(false);
    }

    fn go_to_line(&self, bounds: Bounds<Pixels>, text: Option<&SelectionState>, render: &mut RenderItem, window: &mut Window, cx: &mut App) {
        let Some(text) = text else { return };
        let Some(spot) = self.line.take() else { return };
        let Some(row) = text.row_of(&spot).filter(|row| *row < self.item_count()) else { return };
        let space = gpui::size(gpui::AvailableSpace::Definite(bounds.size.width), gpui::AvailableSpace::MinContent);
        let mut drawn = render(row, window, cx);
        let mut height = px(0.);
        let line = text.measure_line(&spot, window, |window| height = drawn.layout_as_root(space, window, cx).height);
        let mut tall = |ix: usize, window: &mut Window, cx: &mut App| {
            if ix == row { height } else { render(ix, window, cx).layout_as_root(space, window, cx).height }
        };
        // Down the view from its top, what's clear of what floats over it.
        let over = self.spaces.get().0;
        let (start, end) = (over, bounds.size.height - self.inset.get());
        let at = self.row_top(row, bounds.size.height, &mut tall, window, cx);
        let (seen, top) = match &line {
            Some(line) => {
                let seen = at.is_some_and(|at| at + line.top >= start - px(0.5) && at + line.top + line.height <= end + px(0.5));
                (seen, (start + end - line.height) / 2. - line.top)
            }
            // (Its words aren't drawn: its row is as near as it gets.)
            None => (at.is_some_and(|at| at >= start && at < end), start),
        };
        if !seen {
            let (mut first, mut above) = (row, top - over);
            while first > 0 && above > px(0.) {
                first -= 1;
                above -= tall(first, window, cx);
            }
            self.lead.set(px(0.));
            self.left.set(true);
            self.list.scroll_to(gpui::ListOffset { item_ix: first, offset_in_item: (-above).max(px(0.)) });
        }
        // What it scrolls sideways in is known once it's placed: tried here, and drawn from there.
        if let Some(side) = line.and_then(|line| line.side) {
            text.trial(|| {
                let _ = window.transact(|window| {
                    drawn.prepaint_at(bounds.origin, window, cx);
                    Err::<(), ()>(())
                });
            });
            side.reveal();
        }
    }

    /// How far down a view `view` high the list is about to draw row `row`; none where that's out of it.
    fn row_top(&self, row: usize, view: Pixels, tall: &mut impl FnMut(usize, &mut Window, &mut App) -> Pixels, window: &mut Window, cx: &mut App) -> Option<Pixels> {
        let count = self.item_count();
        let end = view - self.under();
        let first = self.list.logical_scroll_top();
        if !self.is_following() && first.item_ix < count {
            let mut y = self.spaces.get().0 + self.lead.get() - first.offset_in_item;
            let mut at = None;
            for ix in first.item_ix..count {
                if y >= view {
                    return at;
                }
                if ix == row {
                    at = Some(y);
                }
                y += tall(ix, window, cx);
            }
            if y >= end {
                return at;
            }
        }
        // At the end, messages stand on it.
        let mut y = end;
        for ix in (row..count).rev() {
            if y <= px(0.) {
                return None;
            }
            y -= tall(ix, window, cx);
        }
        Some(y)
    }

    /// Something is about to open under the line that was pressed, drawn in an [`Opened`] of this
    /// `key`: the line stays where it is ([`Self::hold_above`]), or goes up just as far as what
    /// opened needs to show, then and as it grows (a command printing), until it's scrolled away.
    pub fn open_under(&self, key: impl Into<SharedString>) {
        self.hold_above();
        self.opened.replace(Some((key.into(), None)));
    }

    /// Where what floats over the list begins, in the window.
    fn shown_bottom(&self) -> Pixels {
        self.list.viewport_bounds().top() + self.spaces.get().0 + self.shown_height()
    }

    /// What opened is laid out `height` high: how high it was, if it's new (0) or grew.
    fn grew(&self, key: &SharedString, height: Pixels) -> Option<Pixels> {
        let mut opened = self.opened.borrow_mut();
        let (_, last) = opened.as_mut().filter(|(opened, _)| opened == key)?;
        let before = last.replace(height).unwrap_or_default();
        (height > before).then_some(before)
    }

    /// Scrolls just as far as shows what opened at `bounds`, its line over it still in view; not
    /// when its end, `before` high, was already scrolled away.
    fn reveal(&self, bounds: Bounds<Pixels>, before: Pixels) {
        if before > px(0.) && bounds.top() + before > self.shown_bottom() {
            return;
        }
        let top = self.list.viewport_bounds().top() + self.spaces.get().0;
        let hidden = bounds.bottom() + space::S2 - self.shown_bottom();
        let room = bounds.top() - space::S8 - top;
        let by = hidden.min(room);
        if by > px(0.) {
            self.scroll_by(by);
        }
    }

    /// Scrolls just as far as shows `bounds` (in the window) clear of what floats over the list.
    pub fn show(&self, bounds: Bounds<Pixels>) {
        let top = self.list.viewport_bounds().top() + self.spaces.get().0;
        let bottom = top + self.shown_height();
        if bounds.top() < top + space::S2 {
            self.scroll_by(bounds.top() - top - space::S2);
        } else if bounds.bottom() > bottom - space::S2 {
            self.scroll_by(bounds.bottom() - bottom + space::S2);
        }
    }

    /// Late-arriving decorations changed how rows lay out.
    pub fn remeasure(&self) {
        self.list.remeasure_items(0..self.item_count());
    }

    /// Keep GPUI's item and pixel anchor through insertions, removals and regrouping.
    /// Only splice the changed interval. If it spans the reader, edit the two sides
    /// separately so the anchored item itself never leaves the list.
    pub fn sync_rows<T>(&self, old: &[T], new: &[T], key: impl Fn(&T) -> &str, changed: impl Fn(usize, usize) -> bool) {
        debug_assert_eq!(self.item_count(), old.len());
        let top = self.list.logical_scroll_top().item_ix;
        let prefix = old.iter().zip(new).take_while(|(a, b)| key(a) == key(b)).count();
        let suffix = old[prefix..].iter().rev().zip(new[prefix..].iter().rev()).take_while(|(a, b)| key(a) == key(b)).count();
        let (end, next) = (old.len() - suffix, new.len() - suffix);
        let refresh = |before, after| {
            if changed(before, after) {
                self.changed(after);
            }
        };
        if prefix != end || prefix != next {
            self.held.take();
            if (prefix..end).contains(&top)
                && let Some(at) = (prefix..next).find(|&i| key(&new[i]) == key(&old[top]))
            {
                self.list.splice(top + 1..end, next - at - 1);
                self.list.splice(prefix..top, at - prefix);
                refresh(top, at);
            } else {
                self.list.splice(prefix..end, next - prefix);
            }
            if next > prefix && end > top {
                self.note_arrival();
            }
        }
        for i in 0..prefix {
            refresh(i, i);
        }
        for i in 0..suffix {
            refresh(end + i, next + i);
        }
    }

    /// Its messages are now a stretch from further back (`apart`), whose end isn't the latest: nothing
    /// follows it, more read on goes below without moving what's shown, and the button goes to the
    /// latest, which [`Self::is_apart`] then says. Or they go on to the latest again, the reader where
    /// they are.
    pub fn set_apart(&self, apart: bool) {
        if self.apart.replace(apart) == apart {
            return;
        }
        if apart {
            self.list.set_follow_mode(FollowMode::Normal);
        } else {
            self.stay();
            let top = self.list.logical_scroll_top();
            self.list.set_follow_mode(FollowMode::Tail);
            self.list.scroll_to(top);
        }
    }

    pub fn is_apart(&self) -> bool {
        self.apart.get()
    }

    /// From here on [`Self::has_moved`] says whether the reader scrolls themselves.
    pub fn note_place(&self) {
        self.moved.set(false);
    }

    pub fn has_moved(&self) -> bool {
        self.moved.get()
    }

    /// At the very end, the list keeps to it as messages come: from here on it keeps to what's there.
    pub fn stay(&self) {
        let count = self.item_count();
        if count > 0 && !self.list.is_following_tail() && self.list.logical_scroll_top().item_ix >= count {
            self.list.scroll_to(gpui::ListOffset { item_ix: count, offset_in_item: px(0.) });
            self.list.scroll_by(-self.room());
        }
    }

    /// Whether something came that the reader hasn't seen, where the messages here don't say.
    pub fn set_unseen(&self, unseen: bool) {
        self.unseen.set(unseen);
    }

    /// How high the part of the view is that messages show in, all of it.
    fn room(&self) -> Pixels {
        self.list.viewport_bounds().size.height - self.spaces.get().0 - self.under()
    }

    /// The messages in view, and laid out next to it.
    pub fn in_view(&self) -> Range<usize> {
        let count = self.item_count();
        let first = self.list.logical_scroll_top().item_ix;
        if first >= count {
            // (At the end: from the last one up.)
            let first = (0..count).rev().take_while(|&ix| self.list.bounds_for_item(ix).is_some()).last().unwrap_or(count);
            return first..count;
        }
        let bottom = self.list.viewport_bounds().bottom();
        let last = (first..count).take_while(|&ix| self.list.bounds_for_item(ix).is_none_or(|bounds| bounds.top() < bottom)).take(200).last().unwrap_or(first);
        first..last + 1
    }

    /// Navigate to a message or a saved reading position once it is loaded.
    pub fn request_reveal(&self, row: String, offset: Pixels) {
        self.pending.replace(Some((row, offset)));
    }

    pub fn pending_reveal(&self) -> Option<(String, Pixels)> {
        self.pending.borrow().clone()
    }

    /// What was to be brought into view isn't there.
    pub fn forget_reveal(&self) {
        self.pending.take();
    }

    pub fn reveal_at(&self, item_ix: usize) {
        if let Some((_, offset_in_item)) = self.pending.take() {
            self.leave_line();
            self.list.scroll_to(gpui::ListOffset { item_ix, offset_in_item });
        }
    }

    pub fn jump_to_latest(&self) {
        self.pending.take();
        self.leave_line();
        self.unseen.set(false);
        self.apart.set(false);
        self.list.set_follow_mode(FollowMode::Tail);
    }

    /// Whether the list is at the latest message and following it.
    pub fn is_following(&self) -> bool {
        self.list.is_following_tail()
    }

    /// Whether something arrived since the reader scrolled away from the bottom.
    pub fn has_unseen(&self) -> bool {
        self.unseen.get()
    }

    /// Scrolls by a distance (negative goes back in time), as the keyboard does.
    pub fn scroll_by(&self, distance: gpui::Pixels) {
        self.pending.take();
        self.leave_line();
        self.moved.set(true);
        let mut distance = distance;
        if self.list.logical_scroll_top().item_ix >= self.list.item_count() {
            if distance >= px(0.) {
                return; // Already at the latest.
            }
            // While following, GPUI anchors the list past its last message, so offsets count
            // from the bottom of the content; count from the top of the view instead.
            distance -= self.list.viewport_bounds().size.height;
        }
        if distance < px(0.) {
            // Leaving the bottom: stop following first, or the list snaps back to the end on
            // its next layout.
            self.list.pause_following_tail();
        }
        self.list.scroll_by(distance);
    }

    pub fn item_count(&self) -> usize {
        self.list.item_count()
    }

    /// GPUI's list state, for things this block doesn't cover yet (bounds of a message).
    pub fn list_state(&self) -> &ListState {
        &self.list
    }

    fn note_arrival(&self) {
        if !self.list.is_following_tail() && !self.apart.get() {
            self.unseen.set(true);
        }
    }

    /// Whether the reader isn't at the end: following it, they are; else, where every message's
    /// height is known, the list says; where some aren't (a long conversation, whose messages far
    /// up are measured only as they come into view), by where the last message is: not laid out
    /// at all (far below), or its end below the view's. (Asked of the whole list alone, a long
    /// conversation never knew, and the button only came with something new.)
    fn away_from_latest(&self) -> bool {
        if self.apart.get() {
            return true;
        }
        if self.list.is_following_tail() {
            return false;
        }
        if let Some(at_end) = self.list.is_scrolled_to_end() {
            return !at_end;
        }
        let count = self.list.item_count();
        if count == 0 {
            return false;
        }
        let view = self.list.viewport_bounds();
        match self.list.bounds_for_item(count - 1) {
            Some(last) => last.bottom() > view.bottom() - self.inset.get() + self.covered.get() + px(1.),
            None => true,
        }
    }
}

/// Put inside what floats over a chat's bottom (its composer, `gap` above the bottom edge): the gap
/// under the composer, across the page, in the page's own ground, so no message shows through
/// there, cut off. The sides and what's above the composer stay the chat's.
pub fn composer_floor(gap: Pixels, cx: &App) -> impl IntoElement {
    div().debug_selector(|| "composer-floor".into()).absolute().left_0().right_0().bottom_0().h(gap).bg(cx.theme().colors.surface)
}

/// Put inside what floats over something's bottom, filling it: keeps its height in `height` as it's
/// laid out, and draws the window again where it changed (so what's padded by it follows at once).
pub fn measured_height(height: Rc<Cell<Pixels>>) -> impl IntoElement {
    div().absolute().top_0().left_0().size_full().child(
        canvas(
            move |bounds, window, cx| {
                if (height.get() - bounds.size.height).abs() > px(0.5) {
                    height.set(bounds.size.height);
                    // Drawn again once this frame is done: a refresh asked while it's being drawn
                    // is dropped, which left the last message under the composer until something
                    // else redrew the window.
                    let drawn = window.window_handle();
                    cx.defer(move |cx| {
                        drawn.update(cx, |_, window, _| window.refresh()).ok();
                    });
                }
            },
            |_, _, _, _| {},
        )
        .size_full(),
    )
}

struct Docked {
    transcript: AnyElement,
    composer: AnyElement,
    inset: Rc<Cell<Pixels>>,
    covered: Rc<Cell<Pixels>>,
    hold: Box<dyn Fn(&mut Window, &mut App) -> Pixels>,
}

impl Element for Docked {
    type RequestLayoutState = LayoutId;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> { None }
    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> { None }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, LayoutId) {
        let composer = self.composer.request_layout(window, cx);
        let full = gpui::relative(1.).into();
        let style = gpui::Style { size: gpui::size(full, full), ..Default::default() };
        (window.request_layout(style, [composer], cx), composer)
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, composer: &mut LayoutId, window: &mut Window, cx: &mut App) {
        // The transcript still fills the viewport and scrolls under the composer.
        // Its list reads the inset during layout, before either is painted.
        self.inset.set(window.layout_bounds(*composer).size.height);
        self.covered.set((self.hold)(window, cx));
        self.transcript.prepaint_as_root(bounds.origin, bounds.size.into(), window, cx);
        self.composer.prepaint(window, cx);
    }

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, _: Bounds<Pixels>, _: &mut LayoutId, _: &mut (), window: &mut Window, cx: &mut App) {
        self.transcript.paint(window, cx);
        self.composer.paint(window, cx);
    }
}

/// What a line in a list's message opened to, right under it: brought into view as it opens and
/// grows (see [`ChatListState::open_under`]).
#[derive(IntoElement)]
pub struct Opened {
    key: SharedString,
    child: AnyElement,
    list: Option<ChatListState>,
}

impl Opened {
    pub fn new(key: impl Into<SharedString>, child: AnyElement, list: Option<ChatListState>) -> Self {
        Self { key: key.into(), child, list }
    }
}

impl RenderOnce for Opened {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let key = self.key;
        let Some(list) = self.list.filter(|list| list.opened.borrow().as_ref().is_some_and(|(opened, _)| *opened == key)) else { return self.child };
        let shown = canvas(move |bounds, window, cx| {
            if let Some(before) = list.grew(&key, bounds.size.height) {
                let window = window.window_handle();
                cx.defer(move |cx| {
                    list.reveal(bounds, before);
                    window.update(cx, |_, window, _| window.refresh()).ok();
                });
            }
        }, |_, _, _, _| {});
        div().relative().w_full().min_w_0().child(self.child).child(shown.absolute().inset_0()).into_any_element()
    }
}

/// Told where something is as the keyboard reaches it.
pub type OnReach = Rc<dyn Fn(Bounds<Pixels>, &mut App)>;

/// Something in a list's message the keyboard can reach: as Tab comes to what's in it, `on_reach` is
/// told where it is, to bring it into view ([`ChatListState::show`]). A press leaves the keyboard
/// where it was.
#[derive(IntoElement)]
pub struct Reached {
    id: ElementId,
    child: AnyElement,
    on_reach: Option<OnReach>,
}

impl Reached {
    pub fn new(id: impl Into<ElementId>, child: AnyElement, on_reach: Option<OnReach>) -> Self {
        Self { id: id.into(), child, on_reach }
    }
}

impl RenderOnce for Reached {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Some(on_reach) = self.on_reach else { return self.child };
        let state = window.use_keyed_state(self.id.clone(), cx, |_, cx| (cx.focus_handle(), false));
        let (focus, was) = state.read(cx).clone();
        let reached = focus.contains_focused(window, cx);
        if reached != was {
            state.update(cx, |state, _| state.1 = reached);
        }
        let tell = reached && !was && window.last_input_was_keyboard();
        div()
            .id((self.id, "reached"))
            .track_focus(&focus)
            .on_mouse_down(gpui::MouseButton::Left, |_, window, _| window.prevent_default())
            .relative()
            .w_full()
            .min_w_0()
            .child(self.child)
            .when(tell, |d| {
                let told = canvas(move |bounds, window, cx| {
                    let window = window.window_handle();
                    cx.defer(move |cx| {
                        on_reach(bounds, cx);
                        window.update(cx, |_, window, _| window.refresh()).ok();
                    });
                }, |_, _, _, _| {});
                d.child(told.absolute().inset_0())
            })
            .into_any_element()
    }
}

type RenderItem = Box<dyn FnMut(usize, &mut Window, &mut App) -> AnyElement>;

/// Draws a chat list; `render` draws message `ix`.
pub fn chat_list(
    state: &ChatListState,
    render: impl FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static,
) -> ChatList {
    ChatList { state: state.clone(), text: None, render: Box::new(render), top_space: px(0.), bottom_space: px(0.) }
}

/// GPUI's list, with the held message put back in its place before it's laid out.
struct Held {
    text: Option<SelectionState>,
    list: gpui::List,
    state: ChatListState,
    render: Rc<RefCell<RenderItem>>,
}

impl Element for Held {
    type RequestLayoutState = <gpui::List as Element>::RequestLayoutState;
    type PrepaintState = <gpui::List as Element>::PrepaintState;

    fn id(&self) -> Option<ElementId> { None }
    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> { None }

    fn request_layout(&mut self, id: Option<&GlobalElementId>, inspector: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, Self::RequestLayoutState) {
        self.list.request_layout(id, inspector, window, cx)
    }

    fn prepaint(&mut self, id: Option<&GlobalElementId>, inspector: Option<&InspectorElementId>, bounds: Bounds<Pixels>, layout: &mut Self::RequestLayoutState, window: &mut Window, cx: &mut App) -> Self::PrepaintState {
        self.state.keep_held(bounds, self.text.as_ref(), &mut self.render.borrow_mut(), window, cx);
        self.state.measure_first(bounds, &mut self.render.borrow_mut(), window, cx);
        self.state.go_to_line(bounds, self.text.as_ref(), &mut self.render.borrow_mut(), window, cx);
        self.list.style().padding.top = Some((self.state.spaces.get().0 + self.state.lead.get()).into());
        let held = self.state.left.take().then(|| self.state.list.logical_scroll_top());
        let state = self.list.prepaint(id, inspector, bounds, layout, window, cx);
        // (GPUI's list takes the room over it into account a layout late, and may have taken this for
        // the latest.)
        if let Some(top) = held && self.state.list.is_following_tail() && self.state.list.is_scrolled_to_end() == Some(false) {
            self.state.list.scroll_to(top);
        }
        // (The room under it as well: brought to its very end as that room changed, it didn't take it
        // for the latest, and wouldn't go on with what comes.)
        if held.is_none() && !self.state.is_following() && self.state.item_count() > 0 && self.state.list.logical_scroll_top().item_ix >= self.state.item_count() {
            self.state.list.set_follow_mode(FollowMode::Tail);
        }
        // (GPUI's list follows the latest again as soon as it's there.)
        if self.state.at_line.get() {
            self.state.hold_above();
        }
        if let Some(text) = &self.text {
            let mut reading = self.state.reading.borrow_mut();
            if self.state.is_following() {
                *reading = None;
            } else if let Some(r) = reading.as_mut() {
                r.top = self.state.list.logical_scroll_top();
            } else {
                *reading = self.state.reading_at(text, None);
            }
        }
        state
    }

    fn paint(&mut self, id: Option<&GlobalElementId>, inspector: Option<&InspectorElementId>, bounds: Bounds<Pixels>, layout: &mut Self::RequestLayoutState, prepaint: &mut Self::PrepaintState, window: &mut Window, cx: &mut App) {
        self.list.paint(id, inspector, bounds, layout, prepaint, window, cx);
    }
}

#[derive(IntoElement)]
pub struct ChatList {
    text: Option<SelectionState>,
    state: ChatListState,
    render: RenderItem,
    top_space: Pixels,
    bottom_space: Pixels,
}

impl ChatList {
    /// Use the transcript's laid-out text to keep the same words in view as it rewraps.
    pub fn track_text(mut self, text: &SelectionState) -> Self {
        self.text = Some(text.clone());
        self
    }

    /// Leave room above the first row for controls floating over the transcript.
    pub fn top_space(mut self, space: Pixels) -> Self {
        self.top_space = space;
        self
    }

    /// Room below the last row, included in the scrollable content.
    pub fn bottom_space(mut self, space: Pixels) -> Self {
        self.bottom_space = space;
        self
    }
}

impl RenderOnce for ChatList {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        self.state.spaces.set((self.top_space, self.bottom_space));
        if self.state.is_following() {
            self.state.lead.set(px(0.));
        }
        // (One that fills the view by itself has nothing under it to go to.)
        let away = self.state.away_from_latest() && !(self.state.fills.get() && self.state.item_count() == 1);
        let unseen = self.state.has_unseen();
        let state = self.state.clone();
        let inset = self.state.inset.get();
        let surface = cx.theme().colors.surface;
        let shadow = cx.theme().elevated_shadow();
        let jump = away.then(|| {
            let button = if unseen {
                Button::new("jump-to-latest", "New messages")
                    .icon(IconName::ArrowDown)
                    .pill()
                    .size(ButtonSize::Small)
            } else {
                Button::icon_only("jump-to-latest", IconName::ArrowDown, "Jump to latest")
                    .style(crate::button::ButtonStyle::Secondary)
                    .pill()
            };
            div()
                .absolute()
                .bottom(inset + space::S4)
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .id("jump-holder")
                        .debug_selector(|| "jump-to-latest".into())
                        .rounded_full()
                        .bg(surface)
                        .shadow(shadow)
                        .child(button.on_click(move |_, window, _| {
                            state.jump_to_latest();
                            window.refresh();
                        })),
                )
        });
        let render = Rc::new(RefCell::new(self.render));
        let row = render.clone();
        let list = list(self.state.list.clone(), move |ix, window, cx| (row.borrow_mut())(ix, window, cx))
            .size_full()
            .pb(self.state.under());
        div()
            .relative()
            .size_full()
            .when_some(self.text.clone(), |d, text| {
                let state = self.state.clone();
                d.capture_any_mouse_up(move |event, _, _| {
                    if event.button == gpui::MouseButton::Left {
                        *state.reading.borrow_mut() = state.reading_at(&text, Some(event.position));
                    }
                })
            })
            .child(Held { list, state: self.state.clone(), render, text: self.text })
            .children(jump)
    }
}
