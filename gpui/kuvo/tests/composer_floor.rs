//! The composer owns the bottom of a conversation: a wheel's turn over it scrolls only what's in
//! it (never the conversation behind it), and the gap under it is the page's own ground, so no
//! message shows through there. Against the stand-in box; the wheel through the window.

use gpui::{Bounds, Entity, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::conversation::ConversationView;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};

const NOW: f64 = 1_794_650_000_000.0;

fn open(cx: &mut TestAppContext, session: &str) -> (Entity<ConversationView>, &'static mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(StandIn::at(Replies::Never, NOW));
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(700.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    cx.run_until_parked();
    let session = session.to_owned();
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once(&session, window, cx));
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    (view, cx)
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

/// A wheel's turn at `at` (up: positive), as the window routes it.
fn wheel(cx: &mut VisualTestContext, at: gpui::Point<Pixels>, up: f32) {
    cx.simulate_event(gpui::ScrollEvent { position: at, delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(up))), ..Default::default() });
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
}

/// Where the conversation is read from: its top row and how far into it.
fn reading(view: &Entity<ConversationView>, cx: &mut VisualTestContext) -> (usize, Pixels) {
    view.read_with(cx, |view, _| {
        let top = view.list().list_state().logical_scroll_top();
        (top.item_ix, top.offset_in_item)
    })
}

#[gpui::test]
fn a_wheel_over_the_composer_leaves_the_conversation_where_it_is(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, "ses_lighthouse");
    let card = bounds(cx, "composer-card").expect("the composer");
    let before = reading(&view, cx);
    wheel(cx, card.center(), 300.);
    assert_eq!(reading(&view, cx), before, "the conversation behind the composer stays put");
    // (Over the messages, the same turn reads up: the conversation does scroll.)
    let above = gpui::point(card.center().x, card.top() - px(120.));
    wheel(cx, above, 300.);
    assert_ne!(reading(&view, cx), before, "a turn over the messages scrolls them");
}

#[gpui::test]
fn the_gap_under_the_composer_is_the_pages_own_ground(cx: &mut TestAppContext) {
    let (_view, cx) = open(cx, "ses_lighthouse");
    let card = bounds(cx, "composer-card").expect("the composer");
    let floor = bounds(cx, "composer-floor").expect("a floor under the composer");
    let page = bounds(cx, "conversation-page").expect("the conversation");
    // From the composer's bottom edge to the page's, across the whole page: nothing of the
    // conversation shows under the composer.
    assert!(floor.top() <= card.bottom(), "it meets the composer: {floor:?} under {card:?}");
    assert_eq!(floor.bottom(), page.bottom());
    assert_eq!((floor.left(), floor.right()), (page.left(), page.right()));
    // Only the gap under it: the sides and the area above stay the conversation's.
    assert!(floor.top() > card.center().y, "only under the composer, not beside it");
}
