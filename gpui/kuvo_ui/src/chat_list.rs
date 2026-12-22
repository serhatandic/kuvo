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
//!   stays under the pointer.
//! - Messages can be any height and change height; only those near the view are laid out.
//!
//! The list itself is GPUI's `list` (Apache-2.0), which keeps the scroll anchored to an item and
//! can follow its tail; this block adds the conversation's behaviour and look around it.

use std::{cell::{Cell, RefCell}, rc::Rc};

use gpui::{
    AnyElement, App, Bounds, Context, Element, ElementId, FollowMode, GlobalElementId, InspectorElementId, LayoutId, InteractiveElement, IntoElement, ListAlignment,
    ListState, ParentElement, Pixels, RenderOnce, Styled, Window, canvas, div, list, px,
};

use crate::{
    button::{Button, ButtonSize},
    icon::IconName,
    theme::{ActiveTheme, space},
};

/// The state of a chat list. Cheap to clone; clones share the same list.
#[derive(Clone)]
pub struct ChatListState {
    list: ListState,
    unseen: Rc<Cell<bool>>,
    /// A navigation waiting on older rows. Any newer user scroll supersedes it.
    pending: Rc<RefCell<Option<(String, Pixels)>>>,
    /// The height of what floats over the list's bottom (the composer, and what's stacked on it).
    inset: Rc<Cell<Pixels>>,
    /// The message whose end stays where it is at the next layout, and how far down the view that is.
    held: Rc<Cell<Option<(usize, Pixels)>>>,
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
        list.set_scroll_handler(move |event, _window, cx| {
            requested.take();
            if event.is_following_tail {
                seen.set(false);
            }
            view.update(cx, |_, cx| cx.notify()).ok();
        });
        Self { list, unseen, pending, inset: Rc::new(Cell::new(px(0.))), held: Rc::default(), _sized: sized }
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
        Docked { transcript, composer, inset: self.inset.clone() }
    }

    /// How much of the list's bottom is under what floats over it.
    pub fn bottom_inset(&self) -> Pixels {
        self.inset.get()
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
        if self.list.is_following_tail() {
            return;
        }
        if let Some(message) = self.list.bounds_for_item(ix) {
            self.held.set(Some((ix, message.bottom() - self.list.viewport_bounds().top())));
        }
    }

    /// Scrolls so the held message's end is where it was: measures from it up to the view's top, as
    /// the list keeps its place by the message there.
    fn keep_held(&self, bounds: Bounds<Pixels>, render: &mut RenderItem, window: &mut Window, cx: &mut App) {
        let Some((ix, mut above)) = self.held.take().filter(|(ix, _)| *ix < self.item_count()) else { return };
        let space = gpui::size(gpui::AvailableSpace::Definite(bounds.size.width), gpui::AvailableSpace::MinContent);
        let mut top = ix + 1;
        while top > 0 && (above > px(0.) || top > ix) {
            top -= 1;
            above -= render(top, window, cx).layout_as_root(space, window, cx).height;
        }
        self.list.scroll_to(gpui::ListOffset { item_ix: top, offset_in_item: (-above).max(px(0.)) });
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

    /// Navigate to a message or a saved reading position once it is loaded.
    pub fn request_reveal(&self, row: String, offset: Pixels) {
        self.pending.replace(Some((row, offset)));
    }

    pub fn pending_reveal(&self) -> Option<(String, Pixels)> {
        self.pending.borrow().clone()
    }

    pub fn reveal_at(&self, item_ix: usize) {
        if let Some((_, offset_in_item)) = self.pending.take() {
            self.list.scroll_to(gpui::ListOffset { item_ix, offset_in_item });
        }
    }

    pub fn jump_to_latest(&self) {
        self.pending.take();
        self.unseen.set(false);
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
        if !self.list.is_following_tail() {
            self.unseen.set(true);
        }
    }

    /// Whether the reader isn't at the end: following it, they are; else, where every message's
    /// height is known, the list says; where some aren't (a long conversation, whose messages far
    /// up are measured only as they come into view), by where the last message is: not laid out
    /// at all (far below), or its end below the view's. (Asked of the whole list alone, a long
    /// conversation never knew, and the button only came with something new.)
    fn away_from_latest(&self) -> bool {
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
            Some(last) => last.bottom() > view.bottom() - self.inset.get() + px(1.),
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
        self.transcript.prepaint_as_root(bounds.origin, bounds.size.into(), window, cx);
        self.composer.prepaint(window, cx);
    }

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, _: Bounds<Pixels>, _: &mut LayoutId, _: &mut (), window: &mut Window, cx: &mut App) {
        self.transcript.paint(window, cx);
        self.composer.paint(window, cx);
    }
}

type RenderItem = Box<dyn FnMut(usize, &mut Window, &mut App) -> AnyElement>;

/// Draws a chat list; `render` draws message `ix`.
pub fn chat_list(
    state: &ChatListState,
    render: impl FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static,
) -> ChatList {
    ChatList { state: state.clone(), render: Box::new(render), top_space: px(0.), bottom_space: px(0.) }
}

/// GPUI's list, with the held message put back in its place before it's laid out.
struct Held {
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
        self.state.keep_held(bounds, &mut self.render.borrow_mut(), window, cx);
        self.list.prepaint(id, inspector, bounds, layout, window, cx)
    }

    fn paint(&mut self, id: Option<&GlobalElementId>, inspector: Option<&InspectorElementId>, bounds: Bounds<Pixels>, layout: &mut Self::RequestLayoutState, prepaint: &mut Self::PrepaintState, window: &mut Window, cx: &mut App) {
        self.list.paint(id, inspector, bounds, layout, prepaint, window, cx);
    }
}

#[derive(IntoElement)]
pub struct ChatList {
    state: ChatListState,
    render: RenderItem,
    top_space: Pixels,
    bottom_space: Pixels,
}

impl ChatList {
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
        let away = self.state.away_from_latest();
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
            .pt(self.top_space)
            .pb(inset + self.bottom_space);
        div()
            .relative()
            .size_full()
            .child(Held { list, state: self.state.clone(), render })
            .children(jump)
    }
}
