//! The chat list as a reader meets it: following a reply as it streams, keeping their place
//! when they scroll back, and getting back to the latest with the button.

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use gpui::{
    AnyElement, Bounds, Context, Entity, IntoElement, ParentElement, Pixels, Render, ScrollDelta,
    ScrollEvent, Styled, TestAppContext, VisualTestContext, Window, canvas, div, point, px, size,
};
use kuvo_ui::{
    Appearance, Theme,
    chat_list::{ChatListState, chat_list},
};

/// A conversation whose messages are blocks of a given height, in a 600 × 400 window.
struct Conversation {
    heights: Vec<f32>,
    list: ChatListState,
    /// The first message fills the room the others leave, and needs at least this much.
    fills: Option<f32>,
    /// The room under the last message.
    under: f32,
    /// Where each message was last painted, in window coordinates.
    painted: Rc<RefCell<HashMap<usize, Bounds<Pixels>>>>,
}

impl Conversation {
    fn grow(&mut self, ix: usize, by: f32, cx: &mut Context<Self>) {
        self.heights[ix] += by;
        self.list.changed(ix);
        cx.notify();
    }

    fn grow_last(&mut self, by: f32, cx: &mut Context<Self>) {
        let last = self.heights.len() - 1;
        self.heights[last] += by;
        self.list.changed(last);
        cx.notify();
    }

    fn add(&mut self, height: f32, cx: &mut Context<Self>) {
        self.heights.push(height);
        self.list.push(1);
        cx.notify();
    }
}

impl Render for Conversation {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        self.painted.borrow_mut().clear();
        let painted = self.painted.clone();
        self.list.fill_first(self.fills.is_some());
        let (list, fills) = (self.list.clone(), self.fills);
        div().size_full().child(chat_list(&self.list, move |ix, _, cx| -> AnyElement {
            let height = match fills {
                Some(least) if ix == 0 => f32::from(list.first_room().height).max(least),
                _ => view.read(cx).heights[ix],
            };
            let painted = painted.clone();
            div()
                .relative()
                .h(px(height))
                .w_full()
                .child(
                    canvas(move |bounds, _, _| painted.borrow_mut().insert(ix, bounds), |_, _, _, _| {})
                        .absolute()
                        .size_full(),
                )
                .into_any_element()
        }).bottom_space(px(self.under)))
    }
}

fn conversation(cx: &mut TestAppContext, heights: Vec<f32>) -> (Entity<Conversation>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo_ui::bind_keys(cx);
    });
    let window = cx.add_window(move |_, cx| {
        let list = ChatListState::new(heights.len(), cx);
        Conversation { heights, list, fills: None, under: 0., painted: Default::default() }
    });
    let view = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(600.), px(400.)));
    cx.run_until_parked();
    (view, cx)
}

fn painted(view: &Entity<Conversation>, ix: usize, cx: &mut VisualTestContext) -> Option<Bounds<Pixels>> {
    cx.read(|cx| view.read(cx).painted.borrow().get(&ix).copied())
}

fn item_top(view: &Entity<Conversation>, ix: usize, cx: &mut VisualTestContext) -> Option<Pixels> {
    painted(view, ix, cx).map(|b| b.top())
}

fn item_bottom(view: &Entity<Conversation>, ix: usize, cx: &mut VisualTestContext) -> Option<Pixels> {
    painted(view, ix, cx).map(|b| b.bottom())
}

fn wheel(cx: &mut VisualTestContext, dy: f32) {
    cx.simulate_event(ScrollEvent {
        position: point(px(300.), px(200.)),
        delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
        ..Default::default()
    });
    cx.run_until_parked();
}

#[gpui::test]
fn a_short_conversation_sits_at_the_bottom(cx: &mut TestAppContext) {
    let (view, cx) = conversation(cx, vec![60., 80.]);
    assert_eq!(item_bottom(&view, 1, cx), Some(px(400.)));
    assert_eq!(item_top(&view, 0, cx), Some(px(400. - 140.)));
}

/// A conversation that has just begun: its first message is as tall as the others leave it, down to
/// what it needs. From there it goes up like any other.
#[gpui::test]
fn the_first_message_fills_the_room_the_others_leave(cx: &mut TestAppContext) {
    let (view, cx) = conversation(cx, vec![0.]);
    view.update(cx, |c, cx| {
        c.fills = Some(150.);
        cx.notify();
    });
    cx.run_until_parked();
    let ends = |ix: usize, cx: &mut VisualTestContext| painted(&view, ix, cx).map(|at| (f32::from(at.top()), f32::from(at.bottom())));
    assert_eq!(ends(0, cx), Some((0., 400.)));
    view.update(cx, |c, cx| c.add(120., cx));
    cx.run_until_parked();
    assert_eq!((ends(0, cx), ends(1, cx)), (Some((0., 280.)), Some((280., 400.))));
    view.update(cx, |c, cx| c.add(200., cx));
    cx.run_until_parked();
    assert_eq!((ends(0, cx), ends(2, cx)), (Some((-70., 80.)), Some((200., 400.))));
}

/// Alone, one that needs more room than there is is read from its top: nothing came after it, so there's
/// no latest to go to either.
#[gpui::test]
fn a_first_message_too_tall_to_show_is_read_from_its_top(cx: &mut TestAppContext) {
    let (view, cx) = conversation(cx, vec![0.]);
    view.update(cx, |c, cx| {
        c.fills = Some(700.);
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!((item_top(&view, 0, cx), item_bottom(&view, 0, cx)), (Some(px(0.)), Some(px(700.))));
    assert!(cx.debug_bounds("jump-to-latest").is_none());
    wheel(cx, -300.);
    assert_eq!(item_bottom(&view, 0, cx), Some(px(400.)));
    wheel(cx, 120.);
    assert_eq!(item_top(&view, 0, cx), Some(px(-180.)));
    assert!(cx.debug_bounds("jump-to-latest").is_none());
    // One that comes under it is news.
    view.update(cx, |c, cx| c.add(200., cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("jump-to-latest").is_some() && item_top(&view, 0, cx) == Some(px(-180.)));
}

#[gpui::test]
fn a_streaming_reply_is_followed_while_you_are_at_the_bottom(cx: &mut TestAppContext) {
    let (view, cx) = conversation(cx, vec![300., 300., 300., 40.]);
    for _ in 0..10 {
        view.update(cx, |c, cx| c.grow_last(37., cx));
        cx.run_until_parked();
        assert_eq!(item_bottom(&view, 3, cx), Some(px(400.)));
    }
    view.update(cx, |c, cx| c.add(120., cx));
    cx.run_until_parked();
    assert_eq!(item_bottom(&view, 4, cx), Some(px(400.)));
}

#[gpui::test]
fn scrolling_up_keeps_your_place_while_the_reply_streams(cx: &mut TestAppContext) {
    let (view, cx) = conversation(cx, vec![300., 300., 300., 300., 40.]);
    wheel(cx, 450.);
    let reading = item_top(&view, 2, cx).expect("the third message is on screen");
    assert!(!cx.read(|cx| view.read(cx).list.is_following()));

    for _ in 0..5 {
        view.update(cx, |c, cx| c.grow_last(80., cx));
        cx.run_until_parked();
    }
    view.update(cx, |c, cx| c.add(200., cx));
    cx.run_until_parked();

    assert_eq!(item_top(&view, 2, cx), Some(reading), "the message being read hasn't moved");
    assert!(cx.read(|cx| view.read(cx).list.has_unseen()));
}

#[gpui::test]
fn the_jump_button_takes_you_back_to_the_latest(cx: &mut TestAppContext) {
    let (view, cx) = conversation(cx, vec![300., 300., 300., 300., 40.]);
    wheel(cx, 500.);
    view.update(cx, |c, cx| c.add(200., cx));
    cx.run_until_parked();

    // The button floats at the bottom centre of the list.
    cx.simulate_click(point(px(300.), px(400. - 16. - 12.)), Default::default());
    cx.run_until_parked();
    assert_eq!(item_bottom(&view, 5, cx), Some(px(400.)));
    assert!(cx.read(|cx| view.read(cx).list.is_following()));
    assert!(!cx.read(|cx| view.read(cx).list.has_unseen()));

    // And it follows again from there.
    view.update(cx, |c, cx| c.grow_last(90., cx));
    cx.run_until_parked();
    assert_eq!(item_bottom(&view, 5, cx), Some(px(400.)));
}

#[gpui::test]
fn scrolling_back_down_to_the_bottom_follows_again(cx: &mut TestAppContext) {
    let (view, cx) = conversation(cx, vec![300., 300., 300., 300., 40.]);
    wheel(cx, 300.);
    wheel(cx, -1000.);
    view.update(cx, |c, cx| c.grow_last(60., cx));
    cx.run_until_parked();
    assert_eq!(item_bottom(&view, 4, cx), Some(px(400.)));
}

/// Gone to at once as the room under it changes (another kind of row is the last now), the end is
/// followed like any other time.
#[gpui::test]
fn the_end_is_followed_though_the_room_under_it_just_changed(cx: &mut TestAppContext) {
    for (before, after) in [(26., 16.), (16., 26.)] {
        let (view, cx) = conversation(cx, vec![100.; 20]);
        view.update(cx, |view, cx| {
            view.under = before;
            view.list.scroll_by(px(-900.));
            cx.notify();
        });
        cx.run_until_parked();
        assert!(!view.read_with(cx, |view, _| view.list.is_following()));
        view.update(cx, |view, cx| {
            view.under = after;
            view.list.request_reveal("last".into(), px(0.));
            view.list.reveal_at(19);
            cx.notify();
        });
        cx.run_until_parked();
        assert!(view.read_with(cx, |view, _| view.list.is_following()), "{before} to {after}");
        view.update(cx, |view, cx| view.add(100., cx));
        cx.run_until_parked();
        assert_eq!(item_bottom(&view, 20, cx), Some(px(400. - after)), "and what comes is in view");
        assert!(!view.read_with(cx, |view, _| view.list.has_unseen()));
    }
}

#[gpui::test]
fn scrolling_back_from_the_keyboard_moves_by_what_was_asked(cx: &mut TestAppContext) {
    let (view, cx) = conversation(cx, vec![300., 300., 300., 300., 40.]);
    let before = item_top(&view, 3, cx).expect("the fourth message is on screen");
    view.update(cx, |c, _| c.list.scroll_by(px(-100.)));
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert_eq!(item_top(&view, 3, cx), Some(before + px(100.)));
    assert!(!cx.read(|cx| view.read(cx).list.is_following()));

    // And the place holds while the reply goes on.
    view.update(cx, |c, cx| c.grow_last(200., cx));
    cx.run_until_parked();
    assert_eq!(item_top(&view, 3, cx), Some(before + px(100.)));
}

#[gpui::test]
fn only_changes_below_the_view_count_as_new(cx: &mut TestAppContext) {
    let (view, cx) = conversation(cx, vec![300., 300., 300., 300., 300., 40.]);
    wheel(cx, 900.);
    assert!(item_top(&view, 2, cx).is_some(), "reading the third message");

    // A message above the view changing (a tool result arriving late) isn't news.
    view.update(cx, |c, cx| c.grow(0, 20., cx));
    cx.run_until_parked();
    assert!(!cx.read(|cx| view.read(cx).list.has_unseen()));

    // The reply at the bottom growing is.
    view.update(cx, |c, cx| c.grow_last(80., cx));
    cx.run_until_parked();
    assert!(cx.read(|cx| view.read(cx).list.has_unseen()));
}

#[gpui::test]
fn the_jump_button_shows_whenever_you_are_away_from_the_end_with_nothing_new(cx: &mut TestAppContext) {
    // A long conversation: most of its messages, far up, aren't measured until they come into view.
    let (view, cx) = conversation(cx, vec![300.; 60]);
    let shown = |cx: &mut VisualTestContext| cx.debug_bounds("jump-to-latest").is_some();
    assert!(!shown(cx), "at the end, no button");

    // Scrolled up a little, nothing arriving: the button is there.
    wheel(cx, 450.);
    assert!(!cx.read(|cx| view.read(cx).list.has_unseen()));
    assert!(shown(cx), "away from the end");

    // Further up still: it stays.
    wheel(cx, 3000.);
    assert!(shown(cx));

    // It takes you back, and goes.
    let at = cx.debug_bounds("jump-to-latest").unwrap().center();
    cx.simulate_click(at, Default::default());
    cx.run_until_parked();
    assert_eq!(item_bottom(&view, 59, cx), Some(px(400.)));
    assert!(!shown(cx));

    // Scrolled back down to the end by hand, it goes too.
    wheel(cx, 600.);
    assert!(shown(cx));
    wheel(cx, -5000.);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(!shown(cx), "back at the end");
}

#[gpui::test]
fn what_opens_above_the_message_you_pressed_leaves_it_where_it_is(cx: &mut TestAppContext) {
    let (view, cx) = conversation(cx, vec![300., 0., 700., 0., 500., 20., 400.]);
    view.update(cx, |view, cx| {
        view.list.scroll_by(px(-250.));
        cx.notify();
    });
    cx.run_until_parked();
    let pressed = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.painted.borrow()[&5]);
    let before = pressed(cx);
    assert!(before.top() > px(0.) && before.bottom() < px(400.), "in view: {before:?}");
    let fold = |heights: [f32; 2], cx: &mut VisualTestContext| {
        view.update(cx, |view, cx| {
            view.list.hold(5);
            for (ix, height) in [1, 3].into_iter().zip(heights) {
                view.grow(ix, height, cx);
            }
        });
        cx.run_until_parked();
    };
    // Far more than the list measures around the view, then closed again.
    fold([1800., 160.], cx);
    assert_eq!(pressed(cx), before);
    fold([-1800., -160.], cx);
    assert_eq!(pressed(cx), before);
    // What opens inside the message itself, above its end: the end stays.
    view.update(cx, |view, cx| {
        view.list.hold(5);
        view.grow(5, 700., cx);
    });
    cx.run_until_parked();
    assert_eq!(pressed(cx).bottom(), before.bottom());
}

/// Something in a message at the latest opens under itself: what's above it holds still, in a
/// conversation longer than the view and in one shorter, and closing it is as it was.
#[gpui::test]
fn what_opens_under_the_message_you_pressed_leaves_it_where_it_is_at_the_latest(cx: &mut TestAppContext) {
    for heights in [vec![300., 500., 60., 40.], vec![80., 60., 40.]] {
        let pressed = heights.len() - 2;
        let (view, cx) = conversation(cx, heights);
        let top = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.painted.borrow()[&pressed].top());
        let before = top(cx);
        for by in [150., 400.] {
            view.update(cx, |view, cx| {
                view.list.hold_above();
                view.grow(pressed, by, cx);
            });
            cx.run_until_parked();
            assert_eq!(top(cx), before, "opened by {by}");
            // Drawn again, it's still there.
            view.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            assert_eq!(top(cx), before);
            assert!(!view.read_with(cx, |view, _| view.list.is_following()), "reading what opened");
            view.update(cx, |view, cx| view.grow(pressed, -by, cx));
            cx.run_until_parked();
            assert_eq!(top(cx), before, "closed again");
            assert!(view.read_with(cx, |view, _| view.list.is_following()), "at the latest again");
        }
    }
}

/// Held near a conversation's start, with less above it than the view had: the room stays over it.
#[gpui::test]
fn a_held_message_keeps_its_place_with_nothing_left_above_it(cx: &mut TestAppContext) {
    let (view, cx) = conversation(cx, vec![600., 30., 900.]);
    view.update(cx, |view, cx| {
        view.list.scroll_by(px(-800.));
        cx.notify();
    });
    cx.run_until_parked();
    let end = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.painted.borrow()[&1].bottom());
    let before = end(cx);
    assert!(before > px(100.) && before < px(400.), "in view: {before:?}");
    view.update(cx, |view, cx| {
        view.list.hold(1);
        view.grow(0, -590., cx);
    });
    cx.run_until_parked();
    assert_eq!(end(cx), before);
    view.update(cx, |view, cx| {
        view.list.hold(1);
        view.grow(0, 590., cx);
    });
    cx.run_until_parked();
    assert_eq!(end(cx), before);
}
