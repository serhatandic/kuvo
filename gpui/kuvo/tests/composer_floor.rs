//! The composer owns the bottom of a conversation: a wheel's turn over it scrolls only what's in
//! it (never the conversation behind it), and the gap under it is the page's own ground, so no
//! message shows through there. Against the stand-in box; the wheel through the window.

use gpui::{Bounds, Entity, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::conversation::ConversationView;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{ActiveTheme as _, Appearance, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.0;

fn open(cx: &mut TestAppContext, session: &str) -> (Entity<ConversationView>, &'static mut VisualTestContext) {
    open_with(cx, session, StandIn::at(Replies::Never, NOW))
}

fn open_with(cx: &mut TestAppContext, session: &str, stand_in: StandIn) -> (Entity<ConversationView>, &'static mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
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
    let bots = session == "ses_mira";
    workspace.update_in(cx, |workspace, window, cx| {
        if bots {
            workspace.show_area(kuvo::area::Area::Bots, window, cx);
            workspace.open_bot_chat("bot_mira", &session, None, window, cx);
        } else {
            workspace.open_read_at_once(&session, window, cx);
        }
    });
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let view = workspace.read_with(cx, |workspace, _| if bots { workspace.bot_chat().unwrap().1.clone() } else { workspace.conversation().unwrap().clone() });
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

/// Whether what's in `area` is the page's own ground, or painted over it, wherever one of your
/// bubbles was painted before.
fn hides_the_thread(cx: &mut VisualTestContext, area: Bounds<Pixels>) -> bool {
    cx.update(|window, cx| {
        let c = &cx.theme().colors;
        let area = area.scale(window.scale_factor());
        let quads = window.painted_quads();
        let bubble = quads.iter().rposition(|quad| quad.background.as_solid() == Some(c.bubble) && quad.bounds.intersects(&area)).expect("a bubble behind it");
        quads[bubble + 1..].iter().any(|quad| quad.background.as_solid() == Some(c.surface) && quad.bounds.intersect(&area) == area && quad.corner_radii == Default::default())
    })
}

/// The message box is round, and your bubble ends where it does at the right: scrolled behind it,
/// none of the bubble shows round its corners, nor round those of what waits or asks over it. In a
/// session and in a bot's chat, light and dark.
#[gpui::test]
fn nothing_shows_round_the_composers_corners(cx: &mut TestAppContext) {
    let words = "A message of mine, long enough to be as wide as a bubble gets. ".repeat(20);
    let waits = json!({ "id": "msg_next", "words": "Then the billing page", "files": [], "from": null, "on": "box", "delivery": "queue", "held": false });
    for (session, waiting, asked) in [("ses_dark", false, false), ("ses_dark", true, false), ("ses_dark", false, true), ("ses_mira", true, false)] {
        let case = format!("{session}, waiting: {waiting}, asked: {asked}");
        let stand_in = StandIn::at(Replies::Never, NOW);
        let read = |id: &str, at: f64, lines: usize| json!({ "type": "assistant", "id": id, "time": { "created": at, "completed": at + 1. }, "agent": "build", "finish": "stop",
            "content": [{ "type": "text", "text": "Read once.\n\n".repeat(lines) }] });
        stand_in.add_message(session, read("a0", NOW - 70_000., 40));
        stand_in.add_message(session, json!({ "type": "user", "id": "u1", "time": { "created": NOW - 60_000. }, "text": words, "metadata": { "kuvo": { "person": true } } }));
        stand_in.add_message(session, read("a1", NOW - 59_000., 12));
        stand_in.set_queue(session, if waiting { vec![waits.clone()] } else { Vec::new() });
        stand_in.set_asks(session, if asked { vec![kuvo::stand_in::redis_permission()] } else { Vec::new() });
        let (_view, cx) = open_with(cx, session, stand_in);
        // (High enough that your message is on screen over what's read after it.)
        cx.simulate_resize(size(px(1200.), px(1300.)));
        cx.run_until_parked();
        let (stack, card) = (bounds(cx, "composer-stack").expect("the stack"), bounds(cx, "composer-card").expect("the composer"));
        assert_eq!(stack.top() < card.top() - px(8.), waiting || asked, "{case}: {stack:?} over {card:?}");
        assert_eq!(bounds(cx, "ask-card").is_some(), asked, "{case}");
        // (The top edges of the box and of what's over it, and the box's foot.)
        let edges = [stack.top() + px(8.), card.top() + px(8.), card.bottom() - px(8.)];
        for appearance in [Appearance::Light, Appearance::Dark] {
            cx.update(|window, cx| {
                Theme::init(appearance, cx);
                window.refresh();
            });
            cx.run_until_parked();
            for edge in edges {
                // (Its middle at each edge in turn: your message is the one bubble that wide.)
                let place = |cx: &mut VisualTestContext| (0..99).filter_map(|ix| bounds(cx, &format!("bubble-{ix}"))).max_by(|a, b| f32::from(a.size.height).total_cmp(&f32::from(b.size.height))).expect("your message");
                let at = place(cx);
                wheel(cx, gpui::point(card.center().x, px(200.)), f32::from(edge - at.center().y));
                let at = place(cx);
                assert!(at.top() < edge - px(8.) && at.bottom() > edge + px(8.) && at.right() == card.right(), "{case}: {at:?} is behind {card:?} at {edge:?}");
                let corner = Bounds::centered_at(gpui::point(card.right() - px(8.), edge), size(px(16.), px(16.)));
                assert!(hides_the_thread(cx, corner), "{case}, {appearance:?}, at {edge:?}");
            }
        }
    }
}
