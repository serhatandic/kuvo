//! A message that hasn't left this computer says so under it, in its box's words (#5281): the box
//! gives each such waiting message a `deliveryLine` ("Not sent yet · waiting to reach mini-local"),
//! and the app draws it as it is, under the message in the conversation and in its row over the
//! composer; one without it draws nothing more. The boxes are stand-ins; keys go through the window.

use std::time::Duration;

use gpui::{Entity, Focusable as _, TestAppContext, VisualTestContext, px, size};
use kuvo::conversation::ConversationView;
use kuvo::entries::Entry;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_box::queue::Queue;
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.0;
const LINE: &str = "Not sent yet · waiting to reach mini-local";

fn open<'a>(cx: &'a mut TestAppContext, stand_in: StandIn, session: &str) -> (Entity<ConversationView>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(800.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once(session, window, cx));
    cx.run_until_parked();
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    (view, cx)
}

/// The line the conversation draws under each of yours on its way, by id.
fn lines(view: &Entity<ConversationView>, cx: &mut VisualTestContext) -> Vec<(String, Option<String>)> {
    view.read_with(cx, |view, _| view.entries().iter().filter_map(|entry| match entry {
        Entry::Outgoing { id, delivery_line, .. } => Some((id.clone(), delivery_line.clone())),
        _ => None,
    }).collect())
}

fn queue(items: serde_json::Value) -> Queue {
    serde_json::from_value(json!({ "paused": false, "items": items })).unwrap()
}

#[gpui::test]
fn an_unsent_message_says_so_under_it_in_its_boxs_words_and_nothing_once_it_has_left(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    // (A box that draws a message for the agent's next step in the conversation.)
    stand_in.set_edits_in_place(true);
    let (view, cx) = open(cx, stand_in, "ses_signup");

    // Two of yours still here, its computer away (one for the agent's next step, one for after the
    // run), and one already in its computer's engine.
    view.update(cx, |view, cx| view.take_queue(queue(json!([
        { "id": "msg_next", "words": "Check the error copy too", "on": "box", "delivery": "steer", "held": false, "keyword": null, "from": null, "deliveryLine": LINE },
        { "id": "msg_after", "words": "Then the password field", "on": "box", "delivery": "queue", "held": false, "keyword": null, "from": null, "deliveryLine": LINE },
        { "id": "msg_there", "words": "And the footer", "on": "engine", "delivery": "steer", "held": false, "keyword": null, "from": null },
    ])), cx));
    cx.run_until_parked();
    assert_eq!(lines(&view, cx), vec![("msg_next".into(), Some(LINE.into())), ("msg_there".into(), None)]);
    assert!(cx.debug_bounds("delivery-line").is_some(), "the box's line under the unsent message");
    assert!(cx.debug_bounds("delivery-line-msg_after").is_some(), "and in its row over the composer");

    // It's left: the box says nothing more, and nothing more is drawn.
    view.update(cx, |view, cx| view.take_queue(queue(json!([
        { "id": "msg_next", "words": "Check the error copy too", "on": "engine", "delivery": "steer", "held": false, "keyword": null, "from": null },
        { "id": "msg_after", "words": "Then the password field", "on": "engine", "delivery": "queue", "held": false, "keyword": null, "from": null },
        { "id": "msg_there", "words": "And the footer", "on": "engine", "delivery": "steer", "held": false, "keyword": null, "from": null },
    ])), cx));
    cx.run_until_parked();
    assert_eq!(lines(&view, cx), vec![("msg_next".into(), None), ("msg_there".into(), None)]);
    assert!(cx.debug_bounds("delivery-line").is_none());
    assert!(cx.debug_bounds("delivery-line-msg_after").is_none());
}

/// Sent from here while the conversation's computer is away, for the agent's next step: the
/// message drawn in the conversation says it isn't sent yet, in its box's words, under it.
#[gpui::test]
fn yours_sent_from_here_for_the_next_step_says_not_sent_yet_under_it(cx: &mut TestAppContext) {
    const SESSION: &str = "ses_releases";
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    stand_in.enable_delivery();
    stand_in.set_edits_in_place(true);
    let there = stand_in.peer_box("key_devbox").unwrap();
    there.set_edits_in_place(true);
    let (view, cx) = open(cx, stand_in.clone(), SESSION);
    let composer = view.read_with(cx, |view, _| view.composer().clone());
    let field = composer.read_with(cx, |composer, _| composer.field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    there.set_down(true);

    cx.simulate_input("Sent while it's away");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let id = composer.read_with(cx, |composer, _| composer.outgoing().iter().find(|outgoing| outgoing.words == "Sent while it's away").map(|outgoing| outgoing.id.clone()))
        .expect("on its way from here");
    // Its box lists it for the agent's next step, still here, saying so.
    view.update(cx, |view, cx| view.take_queue(queue(json!([
        { "id": id, "words": "Sent while it's away", "on": "box", "delivery": "steer", "held": false, "keyword": null, "from": null, "deliveryLine": LINE },
    ])), cx));
    cx.run_until_parked();
    assert_eq!(lines(&view, cx), vec![(id.clone(), Some(LINE.into()))]);
    assert!(cx.debug_bounds("delivery-line").is_some(), "drawn under it");

    // It's left: nothing more under it.
    view.update(cx, |view, cx| view.take_queue(queue(json!([
        { "id": id, "words": "Sent while it's away", "on": "engine", "delivery": "steer", "held": false, "keyword": null, "from": null },
    ])), cx));
    cx.run_until_parked();
    assert_eq!(lines(&view, cx), vec![(id, None)]);
    assert!(cx.debug_bounds("delivery-line").is_none());
}

/// Written while the conversation's computer is away: its row says it isn't sent yet, in the
/// box's words, until it has gone.
#[gpui::test]
fn written_while_its_computer_is_away_it_says_not_sent_yet_until_it_goes(cx: &mut TestAppContext) {
    const SESSION: &str = "ses_releases";
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    stand_in.enable_delivery();
    let there = stand_in.peer_box("key_devbox").unwrap();
    let (view, cx) = open(cx, stand_in.clone(), SESSION);
    let composer = view.read_with(cx, |view, _| view.composer().clone());
    let field = composer.read_with(cx, |composer, _| composer.field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    there.set_down(true);
    let read_queue = |cx: &mut VisualTestContext| {
        let queue = BoxClient::new(stand_in.clone()).get(&format!("kuvo/sessions/{SESSION}/delivery?computer=key_devbox")).unwrap();
        view.update(cx, |view, cx| view.take_queue(queue, cx));
        cx.run_until_parked();
    };

    cx.simulate_input("Written while it's away");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    stand_in.delivery_round();
    read_queue(cx);
    let said = view.read_with(cx, |view, _| view.queued().iter().map(|item| (item.words.clone(), item.delivery_line.clone())).collect::<Vec<_>>());
    let [(words, Some(line))] = said.as_slice() else { panic!("one waiting, saying where it is: {said:?}") };
    assert_eq!(words, "Written while it's away");
    assert!(line.starts_with("Not sent yet · waiting to reach "), "{line}");
    let id = view.read_with(cx, |view, _| view.queued()[0].id.clone());
    let selector: &'static str = Box::leak(format!("delivery-line-{id}").into_boxed_str());
    assert!(cx.debug_bounds(selector).is_some(), "drawn with it");

    // Its computer back: it goes, and says nothing more.
    there.set_down(false);
    stand_in.delivery_round();
    read_queue(cx);
    cx.executor().advance_clock(Duration::from_secs(30));
    cx.run_until_parked();
    assert!(view.read_with(cx, |view, _| view.queued().iter().all(|item| item.delivery_line.is_none())));
    assert!(cx.debug_bounds(selector).is_none());
}
