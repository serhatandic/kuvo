//! Messages while the agent works, on a box that edits a waiting message in place (`queue.edit`,
//! #5060, #5107), against the stand-in box (nothing real is reached): a message sent with Return
//! shows in the conversation at once, with one quiet line until the agent has it; the queue over the
//! composer holds only what waits for the run; Edit changes a waiting message in its place, through
//! the composer, never sending it twice; and one the agent took first says so, the change kept to
//! send as new. Keys and clicks go through the window.

use gpui::{Bounds, Entity, Focusable as _, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use std::time::Duration;
use kuvo::composer::Composer;
use kuvo::conversation::{ConversationView, read_now};
use kuvo_box::follow::ConversationUpdate;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::Value;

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

/// A box that edits in place, `ses_signup` at work with `msg_q1` (yours) waiting for the run.
fn in_place(cx: &mut TestAppContext) -> (StandIn, Entity<Workspace>, &mut VisualTestContext, Entity<ConversationView>, Entity<Composer>) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once(SESSION, window, cx));
    cx.run_until_parked();
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let composer = view.read_with(cx, |view, _| view.composer().clone());
    focus(&composer, cx);
    (stand_in, workspace, cx, view, composer)
}

fn focus(composer: &Entity<Composer>, cx: &mut VisualTestContext) {
    let field = composer.read_with(cx, |composer, _| composer.field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

/// The queue and the conversation as their follows would hand them over now.
fn follow(view: &Entity<ConversationView>, workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    let client = workspace.read_with(cx, |workspace, _| workspace.client().clone());
    let queue = client.queue(SESSION).expect("the queue");
    let mut conversation = read_now(&client, SESSION).expect("the conversation");
    conversation.running = true;
    view.update(cx, |view, cx| {
        view.take(ConversationUpdate::Conversation(conversation), cx);
        view.take_queue(queue, cx);
    });
    cx.run_until_parked();
}

/// What was sent to the conversation, in order: each message's words and how it was to go.
fn sent(stand_in: &StandIn) -> Vec<(String, String)> {
    stand_in
        .seen_at("POST", &format!("kuvo/sessions/{SESSION}/send"))
        .into_iter()
        .filter_map(|seen| seen.body)
        .map(|body: Value| (body["words"].as_str().unwrap_or_default().to_owned(), body["delivery"].as_str().unwrap_or_default().to_owned()))
        .collect()
}

fn text(composer: &Entity<Composer>, cx: &mut VisualTestContext) -> String {
    composer.read_with(cx, |composer, cx| composer.field().read(cx).text().to_owned())
}

fn drawn_at(view: &Entity<ConversationView>, id: &str, cx: &mut VisualTestContext) -> Option<usize> {
    view.read_with(cx, |view, _| view.entries().iter().position(|entry| entry.key() == id))
}

fn set_text(composer: &Entity<Composer>, words: &str, cx: &mut VisualTestContext) {
    let field = composer.read_with(cx, |composer, _| composer.field().clone());
    field.update(cx, |field, cx| field.set_text(words, cx));
    cx.run_until_parked();
}

#[gpui::test]
fn a_message_sent_while_it_works_shows_at_once_with_one_quiet_line_until_the_agent_has_it(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx, view, _) = in_place(cx);
    cx.simulate_input("Also keep the email field's focus");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(sent(&stand_in), vec![("Also keep the email field's focus".into(), "steer".into())]);
    let id = stand_in.queue_of(SESSION).last().and_then(|item| item["id"].as_str().map(str::to_owned)).expect("it waits for the next step");
    // In the conversation at once, as your message; never in the queue over the composer.
    let at_once = drawn_at(&view, &id, cx).expect("drawn in the conversation at once");
    follow(&view, &workspace, cx);
    assert_eq!(drawn_at(&view, &id, cx), Some(at_once), "where it was, once its box listed it");
    assert!(bounds(cx, &format!("queued-{id}")).is_none(), "not in the queue");
    assert!(bounds(cx, "queued-msg_q1").is_some(), "the queue holds what waits for the run");
    // One quiet line until the agent has it, with Edit beside it.
    assert!(bounds(cx, "at-next-step").is_some());
    assert!(bounds(cx, &format!("edit-waiting-{id}")).is_some());
    // The agent took it: in the conversation as sent, the line gone.
    stand_in.deliver_waiting(SESSION, &id);
    follow(&view, &workspace, cx);
    assert!(bounds(cx, "at-next-step").is_none(), "the line goes once the agent has it");
    assert_eq!(view.read_with(cx, |view, _| view.entries().iter().filter(|entry| entry.key() == id).count()), 1, "once");
}

#[gpui::test]
fn a_queued_message_is_edited_in_its_place_and_what_was_written_comes_back(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx, view, composer) = in_place(cx);
    follow(&view, &workspace, cx);
    let before = bounds(cx, "queued-msg_q1").expect("the queued row");
    cx.simulate_input("Half a thought");
    cx.run_until_parked();
    // Edit: its words in the composer under the strip, the row saying so; what was written kept.
    click(cx, "queue-more-msg_q1");
    click(cx, "menu-item-Edit");
    assert!(bounds(cx, "editing-strip").is_some());
    assert!(bounds(cx, "editing-msg_q1").is_some(), "the row says it's being edited");
    assert!(bounds(cx, "go-msg_q1").is_none(), "nothing else is done with it meanwhile");
    assert!(bounds(cx, "editing-save").is_some(), "Send reads Save");
    assert_eq!(text(&composer, cx), "Then do the same for the password field: keep it, and say what's wrong with it");
    // Return saves it back in its place: the same id and row, still waiting; never sent anew.
    set_text(&composer, "Then do the same for the password field, and the username", cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(stand_in.queue_asked(), vec!["edit msg_q1"]);
    assert!(sent(&stand_in).is_empty(), "an edit is no send");
    let queue = stand_in.queue_of(SESSION);
    assert_eq!(queue[0]["id"], "msg_q1", "first, where it was");
    assert_eq!(queue[0]["words"], "Then do the same for the password field, and the username");
    follow(&view, &workspace, cx);
    assert_eq!(bounds(cx, "queued-msg_q1").map(|row| row.origin.y), Some(before.origin.y), "its place in the queue");
    assert!(bounds(cx, "go-msg_q1").is_some(), "still with Steer and Send Now");
    assert!(bounds(cx, "editing-strip").is_none());
    assert_eq!(text(&composer, cx), "Half a thought", "what was written comes back");

    // Esc lets an edit go: everything as it was.
    click(cx, "queue-more-msg_q1");
    click(cx, "menu-item-Edit");
    focus(&composer, cx);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(bounds(cx, "editing-strip").is_none());
    assert_eq!(text(&composer, cx), "Half a thought");
    assert_eq!(stand_in.queue_asked(), vec!["edit msg_q1", "cancel msg_q1"], "nothing saved, the edit let go");
    assert_eq!(stand_in.queue_of(SESSION)[0]["id"], "msg_q1", "the original still queued");
    assert_eq!(stand_in.queue_of(SESSION)[0]["words"], "Then do the same for the password field, and the username", "its saved words");
}

#[gpui::test]
fn an_open_edit_renews_its_hold_at_once_and_again_when_typing_after_a_pause(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx, view, _) = in_place(cx);
    follow(&view, &workspace, cx);
    click(cx, "queue-more-msg_q1");
    click(cx, "menu-item-Edit");
    cx.run_until_parked();
    assert_eq!(stand_in.queue_renewed(), vec!["renew msg_q1"], "renewed straight away on opening");
    cx.executor().advance_clock(Duration::from_secs(3));
    cx.simulate_input(" and more");
    cx.run_until_parked();
    assert_eq!(stand_in.queue_renewed(), vec!["renew msg_q1", "renew msg_q1"], "renewed straight away after the typing pause");
}

#[gpui::test]
fn a_queued_message_open_for_editing_is_held_at_turn_end_and_saves_its_change_once(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx, view, composer) = in_place(cx);
    follow(&view, &workspace, cx);
    click(cx, "queue-more-msg_q1");
    click(cx, "menu-item-Edit");
    // The turn ends while it's open: the box keeps it queued, not handed over.
    stand_in.deliver_waiting(SESSION, "msg_q1");
    assert_eq!(stand_in.queue_of(SESSION).iter().filter(|row| row["id"] == "msg_q1").count(), 1, "still queued while edited");
    assert!(stand_in.messages_of(SESSION).iter().all(|row| row["id"] != "msg_q1"), "not delivered meanwhile");
    // Saved with the turn ended: the changed words go in its place, once.
    stand_in.set_running(SESSION, false);
    set_text(&composer, "Then do the same for the password field, now", cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(stand_in.queue_asked(), vec!["edit msg_q1"], "saved in place");
    assert!(stand_in.queue_of(SESSION).iter().all(|row| row["id"] != "msg_q1"), "left the queue once");
    let rows: Vec<_> = stand_in.messages_of(SESSION).into_iter().filter(|row| row["id"] == "msg_q1").collect();
    assert_eq!(rows.len(), 1, "delivered once");
    assert_eq!(rows[0]["text"], "Then do the same for the password field, now");
    follow(&view, &workspace, cx);
    assert_eq!(view.read_with(cx, |view, _| view.entries().iter().filter(|entry| entry.key() == "msg_q1").count()), 1, "once in the conversation");
    assert!(bounds(cx, "editing-strip").is_none());
}

#[gpui::test]
fn an_edit_the_agent_beat_says_it_already_went_and_keeps_the_change_to_send_as_new(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx, view, composer) = in_place(cx);
    follow(&view, &workspace, cx);
    cx.simulate_input("Half a thought");
    cx.run_until_parked();
    click(cx, "queue-more-msg_q1");
    click(cx, "menu-item-Edit");
    // The run ends and its box hands it to the agent while it's being edited (already out).
    stand_in.deliver_waiting_anyway(SESSION, "msg_q1");
    set_text(&composer, "Then do the same for the username", cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    // Never twice: nothing sent, and it says plainly it went; the change stays to send as new.
    assert!(sent(&stand_in).is_empty());
    let note = composer.read_with(cx, |composer, _| composer.note().map(|note| note.text.to_string()));
    assert_eq!(note.as_deref(), Some("It already went to the agent · Send your change as a new message"));
    assert!(bounds(cx, "editing-strip").is_none());
    assert_eq!(text(&composer, cx), "Then do the same for the username Half a thought");
    set_text(&composer, "Then do the same for the username", cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(sent(&stand_in), vec![("Then do the same for the username".into(), "steer".into())], "sent as a new message");
}

#[gpui::test]
fn a_sent_message_is_edited_in_place_while_it_waits_for_the_next_step(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx, view, composer) = in_place(cx);
    cx.simulate_input("Also keep the email field's focus");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let id = stand_in.queue_of(SESSION).last().and_then(|item| item["id"].as_str().map(str::to_owned)).unwrap();
    follow(&view, &workspace, cx);
    click(cx, &format!("edit-waiting-{id}"));
    assert!(bounds(cx, "editing-waiting").is_some(), "the bubble says it's being edited");
    assert!(bounds(cx, "at-next-step").is_none());
    set_text(&composer, "Also keep the email field's focus on errors", cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(stand_in.queue_asked(), vec![format!("edit {id}")]);
    assert_eq!(sent(&stand_in).len(), 1, "sent once");
    follow(&view, &workspace, cx);
    let words = view.read_with(cx, |view, _| view.entries().iter().find(|entry| entry.key() == id).map(|entry| format!("{entry:?}")));
    assert!(words.is_some_and(|words| words.contains("on errors")), "drawn as edited, in its place");
    assert!(bounds(cx, "at-next-step").is_some(), "still waiting for the next step");
}

#[gpui::test]
fn editing_another_message_while_one_is_open_asks_to_save_or_discard_it_first(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx, view, composer) = in_place(cx);
    cx.simulate_input("Then write the changelog line");
    cx.simulate_keystrokes("secondary-enter");
    cx.run_until_parked();
    let second = stand_in.queue_of(SESSION).last().and_then(|item| item["id"].as_str().map(str::to_owned)).unwrap();
    follow(&view, &workspace, cx);
    click(cx, "queue-more-msg_q1");
    click(cx, "menu-item-Edit");
    set_text(&composer, "Changed, not saved", cx);
    click(cx, &format!("queue-more-{second}"));
    click(cx, "menu-item-Edit");
    assert!(bounds(cx, "editing-ask").is_some(), "asks first");
    click(cx, "editing-ask-discard");
    assert_eq!(text(&composer, cx), "Then write the changelog line", "the other one open");
    assert_eq!(stand_in.queue_asked(), vec!["cancel msg_q1"], "the first let go unsaved");
    assert!(bounds(cx, &format!("editing-{second}")).is_some());
}
