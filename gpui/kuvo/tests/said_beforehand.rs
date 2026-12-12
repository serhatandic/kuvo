//! What a box says for when it can't be asked yet, drawn by the app as said, against the stand-in
//! box (nothing real is reached): what's offered on a message on its way, before a list has it;
//! what to do with a change whose message went first; and an answer to an ask that never reached
//! its box. The words here are none the app would pick itself. A box from before says none of
//! them, and is drawn as it was.

use gpui::{Bounds, Entity, Focusable as _, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::composer::Composer;
use kuvo::conversation::ConversationView;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;
const SESSION: &str = "ses_signup";

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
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
    (workspace, cx)
}

fn open_session(workspace: &Entity<Workspace>, session: &str, cx: &mut VisualTestContext) -> (Entity<ConversationView>, Entity<Composer>) {
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once(session, window, cx));
    cx.run_until_parked();
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let composer = view.read_with(cx, |view, _| view.composer().clone());
    let field = composer.read_with(cx, |composer, _| composer.field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    (view, composer)
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

/// The queue as its follow would hand it over.
fn take(view: &Entity<ConversationView>, items: Vec<Value>, cx: &mut VisualTestContext) {
    let queue = serde_json::from_value(json!({ "paused": false, "held": [], "items": items })).unwrap();
    view.update(cx, |view, cx| view.take_queue(queue, cx));
    cx.run_until_parked();
}

/// What's offered in both states: `go` alone as the main action and the menu.
fn offers(go: &str, title: &str) -> Value {
    let state = json!({ "go": { "id": go, "title": title }, "menu": [{ "id": go, "title": title }, { "id": "remove", "title": "Take Out" }] });
    json!({ "running": state, "idle": state })
}

/// Each row drawn for `id` over the composer: its main action's title, as its box gave it (none
/// from a box that says none).
fn rows(view: &Entity<ConversationView>, id: &str, cx: &mut VisualTestContext) -> Vec<Option<String>> {
    view.read_with(cx, |view, cx| {
        view.queue_shown(cx).into_iter().filter(|item| item.id == id)
            .map(|item| item.actions.and_then(|actions| actions.now(true).go.clone()).map(|go| go.title)).collect()
    })
}

/// Queues `words` for after the run: its id, not handed to the view by its box's queue yet.
fn queue_one(stand_in: &StandIn, words: &str, cx: &mut VisualTestContext) -> String {
    cx.simulate_input(words);
    cx.simulate_keystrokes("cmd-enter");
    cx.run_until_parked();
    stand_in.queue_of(SESSION).last().and_then(|item| item["id"].as_str().map(str::to_owned)).expect("queued")
}

#[gpui::test]
fn a_message_on_its_way_offers_what_its_box_said_until_its_row_comes_and_is_sent_once(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.info_says("sendingOffer", json!({ "actions": offers("steer", "Slip It In"), "shownIn": "composer" }));
    let (workspace, cx) = open(cx, stand_in.clone());
    let (view, _) = open_session(&workspace, SESSION, cx);
    let read = stand_in.seen_at("GET", "kuvo/info").len();
    let id = queue_one(&stand_in, "Then write the changelog line", cx);
    // Offered at once, as its box said before: nothing more was asked to draw it.
    assert_eq!(rows(&view, &id, cx), [Some("Slip It In".to_owned())]);
    assert!(bounds(cx, &format!("go-{id}")).is_some());
    assert_eq!(stand_in.seen_at("GET", "kuvo/info").len(), read, "no read of its own");
    click(cx, &format!("queue-more-{id}"));
    assert!(bounds(cx, "menu-item-Take Out").is_some());
    assert!(bounds(cx, "menu-item-Edit").is_none(), "only what its box offers");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    // Its row comes: one row, with the row's own offer, the one before it gone.
    let listed = json!({ "id": id, "words": "Then write the changelog line", "files": [], "from": null, "on": "box", "delivery": "queue", "held": false,
        "shownIn": "composer", "actions": offers("now", "Off It Goes") });
    take(&view, vec![listed], cx);
    assert_eq!(rows(&view, &id, cx), [Some("Off It Goes".to_owned())]);
    // It's taken to the agent: no row, and no offer, comes back for it.
    take(&view, Vec::new(), cx);
    assert!(rows(&view, &id, cx).is_empty(), "nothing offered on one that went");
    assert!(bounds(cx, &format!("go-{id}")).is_none());
    assert_eq!(stand_in.seen_at("POST", &format!("kuvo/sessions/{SESSION}/send")).len(), 1, "sent once");
}

#[gpui::test]
fn the_offer_on_a_message_on_its_way_acts_on_that_message(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.info_says("sendingOffer", json!({ "actions": offers("steer", "Slip It In"), "shownIn": "composer" }));
    let (workspace, cx) = open(cx, stand_in.clone());
    open_session(&workspace, SESSION, cx);
    let id = queue_one(&stand_in, "Then write the changelog line", cx);
    click(cx, &format!("go-{id}"));
    assert_eq!(stand_in.queue_asked(), [format!("steer {id}")]);
    assert_eq!(stand_in.seen_at("POST", &format!("kuvo/sessions/{SESSION}/send")).len(), 1, "never sent again");
}

#[gpui::test]
fn a_message_on_its_way_to_a_box_from_before_is_offered_as_it_was(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (view, _) = open_session(&workspace, SESSION, cx);
    let id = queue_one(&stand_in, "Then write the changelog line", cx);
    assert_eq!(rows(&view, &id, cx), [None], "its box says nothing of it");
    click(cx, &format!("queue-more-{id}"));
    for item in ["Steer", "Send Now", "Edit", "Remove"] {
        assert!(bounds(cx, &format!("menu-item-{item}")).is_some(), "{item}");
    }
}

#[gpui::test]
fn a_change_whose_message_went_first_is_kept_and_says_what_its_box_says(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_edits_in_place(true);
    stand_in.note_refused_edits("The agent has it. Send this one after it.");
    let (workspace, cx) = open(cx, stand_in.clone());
    let (_, composer) = open_session(&workspace, SESSION, cx);
    click(cx, "queue-more-msg_q1");
    click(cx, "menu-item-Edit");
    stand_in.deliver_waiting(SESSION, "msg_q1");
    let field = composer.read_with(cx, |composer, _| composer.field().clone());
    field.update(cx, |field, cx| field.set_text("Then the username", cx));
    cx.run_until_parked();
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let note = composer.read_with(cx, |composer, _| composer.note().map(|note| note.text.to_string()));
    assert_eq!(note.as_deref(), Some("The agent has it. Send this one after it."));
    assert_eq!(field.read_with(cx, |field, _| field.text().to_owned()), "Then the username", "the change is kept");
    assert!(stand_in.seen_at("POST", &format!("kuvo/sessions/{SESSION}/send")).is_empty(), "nothing sent by itself");
}

/// What the card says of an answer its box, gone away meanwhile, never heard; the ask still there.
fn unheard_answer(cx: &mut TestAppContext, said: Option<&str>) -> String {
    let stand_in = StandIn::at(Replies::Never, NOW);
    if let Some(said) = said {
        stand_in.info_says("answerFailed", json!(said));
    }
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::redis_permission()]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (view, _) = open_session(&workspace, "ses_limits", cx);
    let card = view.read_with(cx, |view, _| view.asks().clone());
    stand_in.set_down(true);
    card.update_in(cx, |card, window, cx| card.choose(0, window, cx));
    cx.run_until_parked();
    assert!(bounds(cx, "ask-card").is_some(), "still asked, to answer again");
    card.read_with(cx, |card, _| card.failed().map(str::to_owned)).expect("it says why")
}

#[gpui::test]
fn an_answer_its_box_never_heard_says_so_in_the_boxs_words(cx: &mut TestAppContext) {
    let said = unheard_answer(cx, Some("Still waiting for you"));
    assert!(said.starts_with("Still waiting for you: "), "{said}");
}

#[gpui::test]
fn an_answer_a_box_from_before_never_heard_says_so_as_it_did(cx: &mut TestAppContext) {
    let said = unheard_answer(cx, None);
    assert!(said.starts_with("The answer didn’t go: "), "{said}");
}
