//! The box retries a message, never a view's timer (docs/architecture/message-delivery.md, "Who
//! retries"). The one thing the app offers again is a message its own box never answered (the box
//! restarting, the way to it down), and only once that box is heard from again on its line (its
//! `hello` or heartbeat): however long it waits, nothing is sent on a clock of the app's own, and
//! a box heard from again and again gets it once. The boxes are stand-ins; keys go through the
//! window, and time is the test's own clock.

use std::time::Duration;

use gpui::{Entity, Focusable as _, TestAppContext, VisualTestContext, px, size};
use kuvo::composer::Composer;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::Value;

const NOW: f64 = 1_794_650_000_000.0;
/// A conversation on this computer.
const SESSION: &str = "ses_signup";

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (BoxClient, Entity<Composer>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let given = client.clone();
    let window = cx.add_window(move |window, cx| Workspace::new(given, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(800.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once(SESSION, window, cx));
    cx.run_until_parked();
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let composer = view.read_with(cx, |view, _| view.composer().clone());
    let field = composer.read_with(cx, |composer, _| composer.field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    (client, composer, cx)
}

fn wait(cx: &mut VisualTestContext, long: Duration) {
    cx.executor().advance_clock(long);
    cx.run_until_parked();
}

/// What the box was handed, by its words, in order: through `route`.
fn handed(stand_in: &StandIn, route: &str) -> Vec<String> {
    stand_in.seen_at("POST", route).into_iter()
        .filter_map(|seen| seen.body)
        .map(|body: Value| body["words"].as_str().or_else(|| body["text"].as_str()).unwrap_or_default().to_owned())
        .collect()
}

/// Sent while this computer's box is restarting, it's held here, saying so; with the box back but
/// not yet heard from, ten minutes of the app's clock send nothing; heard from, it goes, once, and
/// later heartbeats send nothing more.
fn goes_once_when_the_box_is_heard_again(cx: &mut TestAppContext, stand_in: StandIn, route: &str) {
    let (client, composer, cx) = open(cx, stand_in.clone());
    cx.simulate_input("Sent while it restarts");
    cx.run_until_parked();
    stand_in.set_down(true);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let held = composer.read_with(cx, |composer, _| composer.outgoing().iter().any(|outgoing| outgoing.words == "Sent while it restarts" && outgoing.held));
    assert!(held, "held here, on its way");
    let note = composer.read_with(cx, |composer, _| composer.note().map(|note| note.text.to_string()));
    assert!(note.as_deref().is_some_and(|note| note.contains("isn’t answering")), "one quiet line says so: {note:?}");

    // The box is back, and hasn't said so on its line yet: the app's clock sends nothing. (No line
    // runs here, so no heartbeat of the stand-in's own comes between.)
    assert_eq!(client.line().silence(), None, "a line runs");
    stand_in.set_down(false);
    wait(cx, Duration::from_secs(600));
    assert!(handed(&stand_in, route).is_empty(), "offered again on a timer of the app's own");

    // Its line says it's there: offered again, under its id, once.
    client.line().heard_from_box();
    cx.run_until_parked();
    assert_eq!(handed(&stand_in, route), ["Sent while it restarts"]);
    for _ in 0..3 {
        client.line().heard_from_box();
        wait(cx, Duration::from_secs(5));
    }
    assert_eq!(handed(&stand_in, route), ["Sent while it restarts"], "sent again");
    let note = composer.read_with(cx, |composer, _| composer.note().map(|note| note.text.to_string()));
    assert!(!note.as_deref().is_some_and(|note| note.contains("isn’t answering")), "the line goes once it answers: {note:?}");
}

/// With a box that keeps deliveries itself (`typed.delivery`): handed to it once it's heard from.
#[gpui::test]
fn sent_while_its_box_restarts_it_is_handed_to_the_box_once_the_box_is_heard_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.enable_delivery();
    goes_once_when_the_box_is_heard_again(cx, stand_in, &format!("kuvo/sessions/{SESSION}/delivery"));
}

/// With a box from before (no `typed.delivery`, no `deliveryLine`): the same, through its send.
#[gpui::test]
fn an_older_box_gets_a_message_sent_while_it_restarted_once_it_is_heard_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    goes_once_when_the_box_is_heard_again(cx, stand_in, &format!("kuvo/sessions/{SESSION}/send"));
}
