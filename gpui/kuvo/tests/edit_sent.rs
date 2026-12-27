//! Edit on one of your sent messages (#5273): offered under yours only where its
//! box says the message can be edited (`canEdit`); the bubble becomes the composer's card with its
//! words, Esc or Cancel putting the bubble back; Send asks the conversation's own computer's box
//! to send the words in the message's place (`edit-resend`), and the conversation just goes on
//! from them; what the box refuses is said in the card in its words, with the edited words kept.
//! Against stand-in boxes (nothing real is reached); keys and clicks through the window.

use gpui::{Bounds, Entity, Focusable as _, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::conversation::ConversationView;
use kuvo::entries::Entry;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_box::messages::Message;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

/// 2026-11-14, 09:53 UTC.
const NOW: f64 = 1_794_650_000_000.0;
const HERE: &str = "ses_recipes";
const THERE: &str = "key_devbox";
const ON_DEVBOX: &str = "ses_releases";
const ASKED: &str = "Make the toggle remember the choice.";
const EDITED: &str = "Make the toggle remember the choice, and add a System option.";
const REFUSED: &str = "The files from before that message aren’t kept any more, so it can’t be edited.";

/// `session` on `stand_in` ends with your message `msg_first`, then `msg_edit` (its box offering to
/// edit both, the second with a file it went with), the agent's answer, and your next, `msg_later`,
/// which it doesn't offer to.
fn with_messages(stand_in: &StandIn, session: &str) {
    let user = |id: &str, at: f64, words: &str, can_edit: bool| json!({ "type": "user", "id": id, "time": { "created": at }, "text": words, "canEdit": can_edit });
    stand_in.add_message(session, user("msg_first", NOW - 400_000., "Add a dark mode to the settings page.", true));
    let mut asked = user("msg_edit", NOW - 300_000., ASKED, true);
    asked["files"] = json!([{ "type": "file", "mime": "text/plain", "filename": "notes.txt", "url": "file:///tmp/notes.txt" }]);
    stand_in.add_message(session, asked);
    stand_in.add_message(session, json!({ "type": "assistant", "id": "msg_answer", "time": { "created": NOW - 290_000., "completed": NOW - 280_000. }, "finish": "stop", "content": [{ "type": "text", "text": "Done: it's kept in local storage." }] }));
    stand_in.add_message(session, json!({ "type": "idle", "id": "msg_answer_done", "time": { "created": NOW - 280_000. }, "outcome": "succeeded" }));
    stand_in.add_message(session, user("msg_later", NOW - 200_000., "The labels are cut off on narrow screens.", false));
}

fn open<'a>(cx: &'a mut TestAppContext, stand_in: StandIn, session: &str) -> (Entity<Workspace>, Entity<ConversationView>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(1400.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once(session, window, cx));
    cx.run_until_parked();
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    (workspace, view, cx)
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn hover(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_mouse_move(at.center(), None, Modifiers::default());
    cx.run_until_parked();
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

/// The pointer on your message `id`, then Edit under it.
fn edit(cx: &mut VisualTestContext, id: &str) {
    hover(cx, &format!("entry-{id}"));
    click(cx, &format!("message-edit-{id}"));
}

/// What's written in the card, and whether the keyboard is in it.
fn card_words(view: &Entity<ConversationView>, cx: &mut VisualTestContext) -> (String, bool) {
    let field = view.read_with(cx, |view, _| view.edit_sent_field()).expect("the card's words");
    let text = field.read_with(cx, |field, _| field.text().to_owned());
    let keys = cx.update(|window, cx| field.focus_handle(cx).is_focused(window));
    (text, keys)
}

/// The words the card says why it couldn't send in.
fn card_refusal(view: &Entity<ConversationView>, cx: &mut VisualTestContext) -> Option<String> {
    let field = view.read_with(cx, |view, _| view.edit_sent_field())?;
    field.read_with(cx, |field, _| field.error().map(|error| error.to_string()))
}

/// Your messages' words as the conversation shows them, in order.
fn yours(view: &Entity<ConversationView>, cx: &mut VisualTestContext) -> Vec<(String, String)> {
    view.read_with(cx, |view, _| {
        view.entries()
            .iter()
            .filter_map(|entry| match entry {
                Entry::Message(message) => match &**message {
                    Message::User(user) => Some((user.id.clone(), user.parts().words)),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    })
}

/// The edits `stand_in` was asked for in `session`.
fn asked_edits(stand_in: &StandIn, session: &str) -> Vec<Value> {
    stand_in.seen_at("POST", &format!("kuvo/agents/api/session/{session}/edit-resend")).into_iter().filter_map(|seen| seen.body).collect()
}

/// Everything written in the card replaced with `words`.
fn rewrite(cx: &mut VisualTestContext, words: &str) {
    cx.simulate_keystrokes("secondary-a");
    cx.simulate_input(words);
    cx.run_until_parked();
}

#[gpui::test]
fn edit_shows_under_yours_only_where_its_box_says_it_can_be_edited(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    with_messages(&stand_in, HERE);
    let (_workspace, _view, cx) = open(cx, stand_in, HERE);
    hover(cx, "entry-msg_edit");
    assert!(bounds(cx, "message-copy-msg_edit").is_some() && bounds(cx, "message-quote-msg_edit").is_some(), "its time, Copy and Quote");
    let copy = bounds(cx, "message-quote-msg_edit").unwrap();
    let pencil = bounds(cx, "message-edit-msg_edit").expect("Edit, where its box offers it");
    assert!(pencil.left() > copy.left() && (pencil.center().y - copy.center().y).abs() < px(1.), "after Quote, in the same row");
    // One the box doesn't offer it on: its row as before, with nothing in Edit's place.
    hover(cx, "entry-msg_later");
    assert!(bounds(cx, "message-quote-msg_later").is_some(), "its row shows");
    assert!(bounds(cx, "message-edit-msg_later").is_none(), "no Edit");
    // Nor on the agent's answer.
    hover(cx, "entry-msg_answer");
    assert!(bounds(cx, "message-edit-msg_answer").is_none());
}

#[gpui::test]
fn esc_and_cancel_put_the_bubble_back_as_it_was(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    with_messages(&stand_in, HERE);
    let (_workspace, view, cx) = open(cx, stand_in.clone(), HERE);
    let before = yours(&view, cx);
    edit(cx, "msg_edit");
    // The bubble is the composer's card across the column, its words in it, the keyboard there.
    let card = bounds(cx, "edit-sent-card").expect("the editing card");
    let column = bounds(cx, "entry-msg_answer").expect("the answer's row");
    assert!(card.size.width > column.size.width * 0.7, "across the column: {card:?} / {column:?}");
    assert!(card.size.height >= px(100.), "at least 100 tall: {card:?}");
    assert!(bounds(cx, "message-actions-msg_edit").is_none(), "no actions under it while it's edited");
    assert_eq!(card_words(&view, cx), (ASKED.to_owned(), true));
    let (cancel, send) = (bounds(cx, "edit-sent-cancel").expect("Cancel"), bounds(cx, "edit-sent-send").expect("Send"));
    assert!(cancel.right() < send.left() && send.right() <= card.right() && send.bottom() <= card.bottom(), "Cancel then Send, at its foot on the right");
    // ⇧Return adds a line, as in the composer; nothing goes.
    cx.simulate_keystrokes("shift-enter");
    cx.run_until_parked();
    assert_eq!(card_words(&view, cx).0, format!("{ASKED}\n"));
    // Esc: the bubble back as it was, the keyboard in the composer.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(bounds(cx, "edit-sent-card").is_none(), "the card goes");
    assert_eq!(view.read_with(cx, |view, _| view.editing_sent().map(str::to_owned)), None);
    assert!(bounds(cx, "entry-msg_edit").is_some(), "the bubble's back");
    assert_eq!(yours(&view, cx), before, "as it was");
    let composer = view.read_with(cx, |view, cx| view.composer().read(cx).field().clone());
    assert!(cx.update(|window, cx| composer.focus_handle(cx).is_focused(window)), "the keyboard in the composer");
    // Cancel, the same, what was written there let go.
    edit(cx, "msg_edit");
    rewrite(cx, EDITED);
    click(cx, "edit-sent-cancel");
    assert!(bounds(cx, "edit-sent-card").is_none());
    assert_eq!(yours(&view, cx), before);
    // Opened again, it holds the message's words, not what was let go.
    edit(cx, "msg_edit");
    assert_eq!(card_words(&view, cx).0, ASKED);
    assert!(asked_edits(&stand_in, HERE).is_empty(), "nothing asked of the box");
}

#[gpui::test]
fn send_asks_the_box_to_send_the_words_in_the_messages_place_and_the_conversation_goes_on(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    with_messages(&stand_in, HERE);
    let (workspace, view, cx) = open(cx, stand_in.clone(), HERE);
    edit(cx, "msg_edit");
    rewrite(cx, EDITED);
    // Return sends, as in the composer.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let asked = asked_edits(&stand_in, HERE);
    assert_eq!(asked.len(), 1, "asked once: {asked:?}");
    let body = &asked[0];
    assert_eq!(body["messageID"], "msg_edit");
    assert_eq!(body["text"], EDITED);
    let id = body["id"].as_str().expect("the new message's id");
    assert!(!id.is_empty() && id != "msg_edit", "a new id: {id}");
    // Only the new words: what else it went with (its file) is its box's to keep (and nothing of
    // what's pasted, none being marked or pasted).
    let mut fields: Vec<&str> = body.as_object().unwrap().keys().map(String::as_str).collect();
    fields.sort();
    assert_eq!(fields, ["id", "messageID", "text"]);
    // Acceptance closes the card even when the read confirming the replacement is late.
    assert!(bounds(cx, "edit-sent-card").is_none());
    // Don't start another edit of the old transcript before the replacement arrives.
    edit(cx, "msg_first");
    assert_eq!(view.read_with(cx, |view, _| view.editing_sent().map(str::to_owned)).as_deref(), Some("msg_edit"), "the accepted edit still guards the old transcript");
    // Read again, as the box's word that it went brings: the message and all after it are gone,
    // the edited words in their place, and nothing else says so.
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once(HERE, window, cx));
    cx.run_until_parked();
    assert!(bounds(cx, "edit-sent-card").is_none(), "the card goes");
    let shown = yours(&view, cx);
    assert_eq!(shown.last(), Some(&(id.to_owned(), EDITED.to_owned())), "the edited words, last: {shown:?}");
    assert!(!shown.iter().any(|(each, _)| each == "msg_edit" || each == "msg_later"), "what it replaced is gone: {shown:?}");
    assert!(bounds(cx, "entry-msg_answer").is_none(), "with the answer to it");
    let composer = view.read_with(cx, |view, cx| view.composer().read(cx).field().clone());
    assert!(cx.update(|window, cx| composer.focus_handle(cx).is_focused(window)), "the keyboard in the composer");
}

#[gpui::test]
fn with_command_return_to_send_return_adds_a_line_and_command_return_sends(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    with_messages(&stand_in, HERE);
    let (_workspace, view, cx) = open(cx, stand_in.clone(), HERE);
    cx.update(|_, cx| kuvo::yours::change(kuvo::yours::Change::SendWith(kuvo::yours::SendWith::CommandReturn), cx));
    edit(cx, "msg_edit");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(card_words(&view, cx).0, format!("{ASKED}\n"), "Return adds a line");
    assert!(asked_edits(&stand_in, HERE).is_empty(), "nothing sent");
    cx.simulate_keystrokes("secondary-enter");
    cx.run_until_parked();
    let asked = asked_edits(&stand_in, HERE);
    assert_eq!(asked.len(), 1, "⌘Return sends");
    assert_eq!(asked[0]["text"], format!("{ASKED}\n"));
}

#[gpui::test]
fn the_card_follows_the_send_setting_changed_while_its_open(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    with_messages(&stand_in, HERE);
    let (_workspace, view, cx) = open(cx, stand_in.clone(), HERE);
    edit(cx, "msg_edit");
    cx.update(|_, cx| kuvo::yours::change(kuvo::yours::Change::SendWith(kuvo::yours::SendWith::CommandReturn), cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(card_words(&view, cx).0, format!("{ASKED}\n"), "Return adds a line now");
    assert!(asked_edits(&stand_in, HERE).is_empty());
    cx.update(|_, cx| kuvo::yours::change(kuvo::yours::Change::SendWith(kuvo::yours::SendWith::Return), cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(asked_edits(&stand_in, HERE).len(), 1, "Return sends again");
}

#[gpui::test]
fn a_refusal_is_said_in_the_card_in_the_boxs_words_and_keeps_what_was_written(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    with_messages(&stand_in, HERE);
    stand_in.refuse_edits(Some(REFUSED));
    let (_workspace, view, cx) = open(cx, stand_in.clone(), HERE);
    edit(cx, "msg_edit");
    rewrite(cx, EDITED);
    click(cx, "edit-sent-send");
    assert!(bounds(cx, "edit-sent-card").is_some(), "the card stays");
    assert_eq!(card_words(&view, cx).0, EDITED, "what was written kept");
    assert_eq!(card_refusal(&view, cx).as_deref(), Some(REFUSED), "the box's words");
    assert!(bounds(cx, "field-error").is_some(), "said in the card");
    let first = asked_edits(&stand_in, HERE)[0]["id"].clone();
    // Sent again once the box takes it: the same words go under the same id, and nothing's said.
    stand_in.refuse_edits(None);
    click(cx, "edit-sent-send");
    let asked = asked_edits(&stand_in, HERE);
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[1]["id"], first, "the same words under the same id");
    assert_eq!(card_refusal(&view, cx), None);
}

#[gpui::test]
fn an_edit_in_a_conversation_on_another_computer_goes_to_that_computer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let there = stand_in.peer_box(THERE).expect("the other computer");
    with_messages(&there, ON_DEVBOX);
    let (_workspace, view, cx) = open(cx, stand_in.clone(), ON_DEVBOX);
    edit(cx, "msg_edit");
    rewrite(cx, EDITED);
    click(cx, "edit-sent-send");
    let asked = asked_edits(&there, ON_DEVBOX);
    assert_eq!(asked.len(), 1, "asked of the other computer's box");
    assert_eq!((asked[0]["messageID"].clone(), asked[0]["text"].clone()), (json!("msg_edit"), json!(EDITED)));
    assert!(asked_edits(&stand_in, ON_DEVBOX).is_empty(), "never of this one's");
    assert_eq!(card_refusal(&view, cx), None);
}

/// A long paste, as `long_messages.rs` makes one: more lines than a message shows unfolded.
fn long_paste() -> String {
    (0..40).map(|n| format!("2026-11-30 03:{n:02}:00 Wake Requests [process=mDNSResponder]")).collect::<Vec<_>>().join("\n")
}

/// Pastes `text` where you're writing, as ⌘V does.
fn paste(cx: &mut VisualTestContext, text: &str) {
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.to_owned()));
    cx.simulate_keystrokes("secondary-v");
    cx.run_until_parked();
}

/// One of yours with only a picture (no words) has the actions row too: its time and Edit, with
/// nothing to copy or quote; Edit opens it with no words, and Send goes as it is, its box keeping
/// the picture (#5342).
#[gpui::test]
fn a_message_with_only_files_has_its_actions_row_with_edit(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    with_messages(&stand_in, HERE);
    let files = json!([{ "type": "file", "mime": "image/png", "filename": "toggle.png", "url": "file:///tmp/toggle.png" }]);
    stand_in.add_message(HERE, json!({ "type": "user", "id": "msg_files", "time": { "created": NOW - 100_000. }, "text": "", "files": files, "canEdit": true }));
    let (_workspace, view, cx) = open(cx, stand_in.clone(), HERE);
    hover(cx, "entry-msg_files");
    assert!(bounds(cx, "message-actions-msg_files").is_some(), "its actions row");
    assert!(bounds(cx, "message-time-msg_files").is_some(), "its time");
    assert!(bounds(cx, "message-copy-msg_files").is_none() && bounds(cx, "message-quote-msg_files").is_none(), "nothing to copy or quote");
    click(cx, "message-edit-msg_files");
    assert_eq!(card_words(&view, cx), (String::new(), true), "no words, the keyboard there");
    click(cx, "edit-sent-send");
    let asked = asked_edits(&stand_in, HERE);
    assert_eq!(asked.len(), 1, "sent with no words");
    assert_eq!((asked[0]["messageID"].clone(), asked[0]["text"].clone()), (json!("msg_files"), json!("")));
}

/// Every word of one with a file taken out, Send still asks its box (which keeps the file).
#[gpui::test]
fn an_edit_with_every_word_taken_out_still_sends(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    with_messages(&stand_in, HERE);
    let (_workspace, _view, cx) = open(cx, stand_in.clone(), HERE);
    edit(cx, "msg_edit");
    cx.simulate_keystrokes("secondary-a backspace");
    cx.run_until_parked();
    click(cx, "edit-sent-send");
    let asked = asked_edits(&stand_in, HERE);
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0]["text"], "");
}

/// A long paste in the card is marked pasted in what's sent, as in a send (`pasted`, by bytes in
/// the words); what the message had marked stays marked with it.
#[gpui::test]
fn text_pasted_into_the_card_is_sent_marked_pasted(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    with_messages(&stand_in, HERE);
    let (_workspace, _view, cx) = open(cx, stand_in.clone(), HERE);
    let log = long_paste();
    edit(cx, "msg_first");
    rewrite(cx, "The log: ");
    paste(cx, &log);
    cx.simulate_input(" Why?");
    click(cx, "edit-sent-send");
    let asked = asked_edits(&stand_in, HERE);
    assert_eq!(asked[0]["text"], format!("The log: {log} Why?"));
    assert_eq!(asked[0]["pasted"], json!([{ "start": 9, "end": 9 + log.len() }]), "marked where it was pasted");
}

/// A message that had a paste marked: edited around it, all its marks are sent, moved with it.
#[gpui::test]
fn what_was_marked_pasted_stays_marked_in_the_edit(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let log = long_paste();
    let words = format!("See: {log}");
    let parts = json!({ "words": words, "pasted": [{ "start": 5, "end": words.len() }] });
    stand_in.add_message(HERE, json!({ "type": "user", "id": "msg_pasted", "time": { "created": NOW - 100_000. }, "text": words, "canEdit": true, "metadata": { "kuvo": { "parts": parts } } }));
    let (_workspace, _view, cx) = open(cx, stand_in.clone(), HERE);
    edit(cx, "msg_pasted");
    // (The caret at the start: two words before it.)
    cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-up" } else { "ctrl-home" });
    cx.simulate_input("Look. ");
    cx.run_until_parked();
    click(cx, "edit-sent-send");
    let asked = asked_edits(&stand_in, HERE);
    assert_eq!(asked[0]["text"], format!("Look. {words}"));
    assert_eq!(asked[0]["pasted"], json!([{ "start": 11, "end": 6 + words.len() }]));
}

/// Recreate the store from the temporary desktop folder each time the window opens.
fn open_drafts<'a>(cx: &'a mut TestAppContext, folder: &std::path::Path, stand_in: &StandIn, session: &str) -> (Entity<ConversationView>, &'a mut VisualTestContext) {
    cx.update(|cx| kuvo::unsent::init(folder.to_owned(), None, cx));
    let (_, view, cx) = open(cx, stand_in.clone(), session);
    (view, cx)
}

fn close_drafts(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| {
        kuvo::unsent::write_now(cx).unwrap();
        window.remove_window();
    });
    cx.run_until_parked();
}

#[gpui::test]
fn sent_edit_drafts_wait_for_edit_and_leave_the_composer_alone(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stand_in = StandIn::at(Replies::Never, NOW);
    with_messages(&stand_in, HERE);
    let (view, first) = open_drafts(cx, folder.path(), &stand_in, HERE);
    let composer = view.read_with(first, |view, cx| view.composer().read(cx).field().clone());
    composer.update(first, |field, cx| field.set_text("next message", cx));
    edit(first, "msg_edit");
    rewrite(first, EDITED);
    close_drafts(first);

    let (view, again) = open_drafts(cx, folder.path(), &stand_in, HERE);
    assert!(bounds(again, "edit-sent-card").is_none());
    assert!(yours(&view, again).contains(&("msg_edit".into(), ASKED.into())));
    let composer = view.read_with(again, |view, cx| view.composer().read(cx).field().clone());
    assert_eq!(composer.read_with(again, |field, _| field.text().to_owned()), "next message");
    edit(again, "msg_edit");
    assert_eq!(card_words(&view, again), (EDITED.into(), true));
    click(again, "edit-sent-cancel");
    close_drafts(again);

    let (view, after) = open_drafts(cx, folder.path(), &stand_in, HERE);
    edit(after, "msg_edit");
    assert_eq!(card_words(&view, after).0, ASKED);
    assert!(asked_edits(&stand_in, HERE).is_empty());
}

#[gpui::test]
fn sent_edit_drafts_survive_refusal_and_clear_on_acceptance(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stand_in = StandIn::at(Replies::Never, NOW);
    with_messages(&stand_in, HERE);
    stand_in.refuse_edits(Some(REFUSED));
    let (_, first) = open_drafts(cx, folder.path(), &stand_in, HERE);
    edit(first, "msg_edit");
    rewrite(first, EDITED);
    paste(first, &long_paste());
    click(first, "edit-sent-send");
    close_drafts(first);

    stand_in.refuse_edits(None);
    let (view, again) = open_drafts(cx, folder.path(), &stand_in, HERE);
    edit(again, "msg_edit");
    assert_eq!(card_words(&view, again).0, format!("{EDITED}{}", long_paste()));
    assert_eq!(asked_edits(&stand_in, HERE).len(), 1);
    click(again, "edit-sent-send");
    let sent = asked_edits(&stand_in, HERE);
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1]["pasted"], json!([{ "start": EDITED.len(), "end": EDITED.len() + long_paste().len() }]));
    close_drafts(again);

    // Even if the original is shown again before a fresh transcript arrives.
    let original = StandIn::at(Replies::Never, NOW);
    with_messages(&original, HERE);
    let (view, after) = open_drafts(cx, folder.path(), &original, HERE);
    edit(after, "msg_edit");
    assert_eq!(card_words(&view, after).0, ASKED);
}

#[gpui::test]
fn sent_edit_drafts_never_replace_newer_words_under_the_same_id(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stand_in = StandIn::at(Replies::Never, NOW);
    with_messages(&stand_in, HERE);
    let (_, first) = open_drafts(cx, folder.path(), &stand_in, HERE);
    edit(first, "msg_edit");
    rewrite(first, EDITED);
    close_drafts(first);

    let mut newer = stand_in.messages_of(HERE).into_iter().find(|message| message["id"] == "msg_edit").unwrap();
    newer["text"] = json!("A newer version");
    stand_in.replace_message(HERE, newer.clone());
    let (view, again) = open_drafts(cx, folder.path(), &stand_in, HERE);
    edit(again, "msg_edit");
    assert_eq!(card_words(&view, again).0, "A newer version");
    rewrite(again, "an unfinished edit");
    newer["text"] = json!("Changed again while editing");
    stand_in.replace_message(HERE, newer);
    let conversation = kuvo::conversation::read_now(&BoxClient::new(stand_in.clone()), HERE).unwrap();
    view.update(again, |view, cx| view.take(kuvo_box::ConversationUpdate::Conversation(conversation), cx));
    again.run_until_parked();
    assert!(bounds(again, "edit-sent-card").is_none());
    edit(again, "msg_edit");
    assert_eq!(card_words(&view, again).0, "Changed again while editing");
    assert!(asked_edits(&stand_in, HERE).is_empty());
}

#[gpui::test]
fn sent_edit_drafts_stay_with_one_computer_conversation_and_message(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let there = stand_in.peer_box(THERE).unwrap();
    with_messages(&there, ON_DEVBOX);
    with_messages(&there, "ses_invoices");
    let (_, first) = open_drafts(cx, folder.path(), &stand_in, ON_DEVBOX);
    edit(first, "msg_edit");
    rewrite(first, EDITED);
    close_drafts(first);

    let (view, other) = open_drafts(cx, folder.path(), &stand_in, "ses_invoices");
    edit(other, "msg_edit");
    assert_eq!(card_words(&view, other).0, ASKED);
    close_drafts(other);

    let (view, again) = open_drafts(cx, folder.path(), &stand_in, ON_DEVBOX);
    edit(again, "msg_first");
    assert_eq!(card_words(&view, again).0, "Add a dark mode to the settings page.");
    click(again, "edit-sent-cancel");
    edit(again, "msg_edit");
    assert_eq!(card_words(&view, again).0, EDITED);
    close_drafts(again);

    there.set_elsewhere(false);
    let (view, local) = open_drafts(cx, folder.path(), &there, ON_DEVBOX);
    edit(local, "msg_edit");
    assert_eq!(card_words(&view, local).0, ASKED);
    assert!(asked_edits(&there, ON_DEVBOX).is_empty());
}

#[gpui::test]
fn sent_edit_drafts_remember_removing_all_words_until_escape(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stand_in = StandIn::at(Replies::Never, NOW);
    with_messages(&stand_in, HERE);
    let (_, first) = open_drafts(cx, folder.path(), &stand_in, HERE);
    edit(first, "msg_edit");
    first.simulate_keystrokes("secondary-a backspace");
    close_drafts(first);

    let (view, again) = open_drafts(cx, folder.path(), &stand_in, HERE);
    edit(again, "msg_edit");
    assert_eq!(card_words(&view, again).0, "");
    again.simulate_keystrokes("escape");
    close_drafts(again);

    let (view, after) = open_drafts(cx, folder.path(), &stand_in, HERE);
    edit(after, "msg_edit");
    assert_eq!(card_words(&view, after).0, ASKED);
    assert!(asked_edits(&stand_in, HERE).is_empty());
}

#[gpui::test]
fn resending_the_first_failed_message_leaves_one_bubble_when_the_reply_streams_first(cx: &mut TestAppContext) {
    use kuvo_box::{ConversationUpdate, Where, messages::Conversation};
    let stand_in = StandIn::at(Replies::Never, NOW);
    let user = |id: &str| json!({"type":"user","id":id,"time":{"created":NOW},"text":ASKED,"canEdit":true});
    stand_in.add_message(HERE, user("msg_failed"));
    let (_workspace, view, cx) = open(cx, stand_in.clone(), HERE);
    let mut chat = Conversation::new(HERE, Where::Agents);
    chat.catch_up(serde_json::from_value(json!([
        {"type":"idle","id":"failure","time":{"created":NOW},"outcome":"failed","line":"Update required","tone":"danger"},
        user("msg_failed")
    ])).unwrap(), None, &[], Some(false));
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(chat.clone()), cx));
    cx.run_until_parked();
    edit(cx, "msg_failed");
    click(cx, "edit-sent-send");
    let sent = asked_edits(&stand_in, HERE)[0]["id"].as_str().unwrap().to_owned();
    // A step arrives before the next read, giving the old and rewritten transcripts a shared id.
    chat.apply(&json!({"type":"session.step.started","data":{"sessionID":HERE,"assistantMessageID":"reply"}}));
    chat.catch_up(serde_json::from_value(json!([
        {"type":"assistant","id":"reply","time":{"created":NOW},"content":[{"type":"text","text":"Here it is"}]},
        user(&sent)
    ])).unwrap(), None, &[], Some(true));
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(chat), cx));
    cx.run_until_parked();
    assert!(bounds(cx, "edit-sent-card").is_none(), "the accepted edit is closed");
    assert_eq!(yours(&view, cx), [(sent, ASKED.to_owned())]);
    assert!(bounds(cx, "entry-failure").is_none());
}

#[gpui::test]
fn a_failed_resend_on_another_computer_opens_your_accounts(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let there = stand_in.peer_box(THERE).unwrap();
    there.add_message(ON_DEVBOX, json!({
        "type":"idle","id":"engine","time":{"created":NOW},"outcome":"failed","tone":"danger",
        "line":"Update required","metadata":{"kuvo":{"stop":{"actions":[{"id":"openAccounts","label":"Open Accounts"}]}}}
    }));
    let (workspace, _view, cx) = open(cx, stand_in, ON_DEVBOX);
    click(cx, "continue-engine-0");
    workspace.read_with(cx, |workspace, cx| {
        let settings = workspace.area_view(kuvo::area::Area::Settings).unwrap().read(cx).settings().unwrap().read(cx);
        assert_eq!(settings.place(), kuvo::settings::ACCOUNTS);
    });
}

#[gpui::test]
fn resending_the_first_failed_message_drops_the_old_turn_before_live_delivery(cx: &mut TestAppContext) {
    use kuvo_box::{ConversationUpdate, Where, Conversation};
    let stand_in = StandIn::at(Replies::Never, NOW);
    let user = |id: &str| json!({"type":"user","id":id,"time":{"created":NOW},"text":ASKED,"canEdit":true});
    stand_in.add_message(HERE, user("old"));
    let (_workspace, view, cx) = open(cx, stand_in, HERE);
    let mut chat = Conversation::new(HERE, Where::Agents);
    chat.catch_up(vec![serde_json::from_value(user("old")).unwrap()], None, &[], Some(false));
    chat.apply(&json!({"type":"session.revert.committed","data":{"sessionID":HERE,"to":"old"}}));
    chat.apply(&json!({"type":"session.inbox.delivered","data":{"sessionID":HERE,"inboxID":"new","message":user("new")}}));
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(chat), cx));
    cx.run_until_parked();
    assert_eq!(yours(&view, cx), [("new".to_owned(), ASKED.to_owned())]);
}

#[gpui::test]
fn separate_sends_with_identical_words_survive_a_paged_read(cx: &mut TestAppContext) {
    use kuvo_box::{Conversation, ConversationUpdate, Where};
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, view, cx) = open(cx, stand_in, HERE);
    let user = |id: &str| serde_json::from_value(json!({"type":"user","id":id,"time":{"created":NOW},"text":ASKED})).unwrap();
    let mut chat = Conversation::new(HERE, Where::Agents);
    chat.catch_up(vec![user("second")], Some("before".into()), &[], Some(false));
    chat.take_earlier(vec![user("first")], None);
    chat.catch_up(vec![user("second")], Some("before".into()), &[], Some(false));
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(chat), cx));
    cx.run_until_parked();
    assert_eq!(yours(&view, cx), [("first".to_owned(), ASKED.to_owned()), ("second".to_owned(), ASKED.to_owned())]);
}
