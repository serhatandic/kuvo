//! ↑ and ↓ in the composer step through the messages you sent before in this conversation, like a
//! terminal's history (#838): back from an empty composer or the caret's first line, forward from
//! its last, and past the newest what you were writing comes back; Esc puts it back at once. A
//! multi-line draft's caret moves as it always does until its first or last line. A message
//! brought back has its words and the files it went with that still exist, and goes as a new
//! message when sent. Yours waiting in the queue come first, newest first.
//!
//! What's stepped through is what the box says of the conversation (its messages, with the files
//! each carries as `attachments`, and its queue), the same for every agent: the stand-in box plays
//! it here. Keys go through the window.

use gpui::{Entity, Focusable as _, TestAppContext, VisualTestContext, px, size};
use kuvo::composer::Composer;
use kuvo::conversation::ConversationView;
use kuvo::entries::Entry;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_box::messages::Message;
use kuvo_box::queue::Queue;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;
/// The one message of yours the stand-in's conversation starts with.
const FIRST: &str = "Three dinner ideas for Saturday, vegetarian, under an hour.";

/// `ses_recipes` open, the keyboard in its composer, with `messages` of yours sent after its first.
fn open<'a>(cx: &'a mut TestAppContext, stand_in: StandIn, messages: &[Value]) -> (Entity<ConversationView>, Entity<Composer>, &'a mut VisualTestContext) {
    for message in messages {
        stand_in.add_message("ses_recipes", message.clone());
    }
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(800.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.open_read_at_once("ses_recipes", window, cx);
    });
    cx.run_until_parked();
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let composer = view.read_with(cx, |view, _| view.composer().clone());
    let field = composer.read_with(cx, |composer, _| composer.field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    cx.run_until_parked();
    (view, composer, cx)
}

/// One of yours as its box keeps it, `minutes` after the conversation's first.
fn yours(id: &str, minutes: f64, words: &str) -> Value {
    json!({ "type": "user", "id": id, "time": { "created": NOW - 5.0 * 3_600_000.0 + minutes * 60_000.0 }, "text": words, "metadata": { "kuvo": { "parts": { "words": words } } } })
}

fn press(cx: &mut VisualTestContext, keys: &str) {
    cx.simulate_keystrokes(keys);
    cx.run_until_parked();
}

/// What the composer holds: its words, and where the caret is in them.
fn written(composer: &Entity<Composer>, cx: &mut VisualTestContext) -> (String, usize) {
    composer.read_with(cx, |composer, cx| {
        let field = composer.field().read(cx);
        (field.text().to_owned(), field.selection().end)
    })
}

fn text(composer: &Entity<Composer>, cx: &mut VisualTestContext) -> String {
    written(composer, cx).0
}

#[gpui::test]
fn up_steps_back_through_what_you_sent_and_down_past_the_newest_brings_your_draft_back(cx: &mut TestAppContext) {
    let (_, composer, cx) = open(cx, StandIn::at(Replies::Never, NOW), &[yours("msg_a", 10.0, "Make the second one spicier."), yours("msg_b", 20.0, "And a dessert to go with it.")]);
    cx.simulate_input("Also a shopping li");
    cx.run_until_parked();

    press(cx, "up");
    assert_eq!(text(&composer, cx), "And a dessert to go with it.", "the newest first, from a one-line draft");
    press(cx, "up");
    assert_eq!(text(&composer, cx), "Make the second one spicier.");
    press(cx, "up");
    assert_eq!(text(&composer, cx), FIRST);
    press(cx, "up");
    assert_eq!(text(&composer, cx), FIRST, "the oldest stays");

    press(cx, "down");
    assert_eq!(text(&composer, cx), "Make the second one spicier.");
    press(cx, "down");
    assert_eq!(text(&composer, cx), "And a dessert to go with it.");
    press(cx, "down");
    assert_eq!(written(&composer, cx), ("Also a shopping li".to_owned(), "Also a shopping li".len()), "past the newest, the draft back, the caret at its end");
    press(cx, "down");
    assert_eq!(text(&composer, cx), "Also a shopping li", "nothing newer than the draft");
}

#[gpui::test]
fn in_a_multi_line_draft_up_and_down_move_the_caret_until_its_first_or_last_line(cx: &mut TestAppContext) {
    let (_, composer, cx) = open(cx, StandIn::at(Replies::Never, NOW), &[yours("msg_a", 10.0, "Swap the rice\nfor couscous.")]);
    cx.simulate_input("one");
    press(cx, "shift-enter");
    cx.simulate_input("two");
    cx.run_until_parked();

    press(cx, "up");
    let (words, caret) = written(&composer, cx);
    assert_eq!(words, "one\ntwo", "from the last line, the caret goes up: the draft stays");
    assert!(caret <= "one".len(), "the caret on the first line: {caret}");
    press(cx, "up");
    assert_eq!(written(&composer, cx), ("Swap the rice\nfor couscous.".to_owned(), 0), "from the first line, the one before, the caret at its start");

    // (Brought back, it's a multi-line message like any: ↓ moves the caret to its last line first.)
    press(cx, "down");
    let (words, caret) = written(&composer, cx);
    assert_eq!(words, "Swap the rice\nfor couscous.", "the caret moved down within it");
    assert!(caret > "Swap the rice".len(), "the caret on its last line: {caret}");
    assert_eq!(composer.read_with(cx, |composer, cx| composer.written(cx).words), "one\ntwo", "what's kept is the draft");
    press(cx, "down");
    assert_eq!(text(&composer, cx), "one\ntwo", "from its last line, the draft back");
}

#[gpui::test]
fn esc_puts_your_draft_back_even_after_a_brought_back_message_was_changed(cx: &mut TestAppContext) {
    let (_, composer, cx) = open(cx, StandIn::at(Replies::Never, NOW), &[yours("msg_a", 10.0, "Make the second one spicier.")]);
    cx.simulate_input("half a thought");
    cx.run_until_parked();
    press(cx, "up");
    cx.simulate_input("Much ");
    cx.run_until_parked();
    assert_eq!(text(&composer, cx), "Much Make the second one spicier.");
    assert!(composer.read_with(cx, |composer, _| composer.recalling()));
    // (What's kept for the next time the app opens: the draft, and the one that was changed.)
    let kept = composer.read_with(cx, |composer, cx| composer.written(cx).words);
    assert_eq!(kept, "half a thought\n\nMuch Make the second one spicier.");

    press(cx, "escape");
    assert_eq!(text(&composer, cx), "half a thought");
    assert!(!composer.read_with(cx, |composer, _| composer.recalling()));
    press(cx, "up");
    assert_eq!(text(&composer, cx), "Make the second one spicier.", "history keeps the original");
}

#[gpui::test]
fn a_brought_back_message_sent_changed_goes_as_a_new_one_and_the_original_stays(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (view, composer, cx) = open(cx, stand_in.clone(), &[yours("msg_a", 10.0, "Make the second one spicier.")]);
    press(cx, "up");
    press(cx, "cmd-right");
    cx.simulate_input(" Much spicier.");
    press(cx, "enter");

    let sent: Vec<(String, String)> = stand_in
        .seen_at("POST", "kuvo/sessions/ses_recipes/send")
        .into_iter()
        .filter_map(|seen| seen.body)
        .map(|body: Value| (body["id"].as_str().unwrap_or_default().to_owned(), body["words"].as_str().unwrap_or_default().to_owned()))
        .collect();
    assert_eq!(sent.len(), 1, "sent once: {sent:?}");
    assert_ne!(sent[0].0, "msg_a", "a new message, under its own id");
    assert_eq!(sent[0].1, "Make the second one spicier. Much spicier.");
    assert_eq!(text(&composer, cx), "", "the composer empty after it");
    assert!(!composer.read_with(cx, |composer, _| composer.recalling()));
    let kept = view.read_with(cx, |view, _| {
        view.entries().iter().find_map(|entry| match entry {
            Entry::Message(message) => match &**message {
                Message::User(user) if user.id == "msg_a" => Some(user.parts().words),
                _ => None,
            },
            _ => None,
        })
    });
    assert_eq!(kept.as_deref(), Some("Make the second one spicier."), "the original as it was");
}

#[gpui::test]
fn a_brought_back_picture_comes_back_where_it_still_exists(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let shot = folder.path().join("shot.png");
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(4, 3).write_to(&mut png, image::ImageFormat::Png).unwrap();
    std::fs::write(&shot, png.into_inner()).unwrap();
    let gone = folder.path().join("gone.log");
    let words = "[shot.png] [gone.log] the button is cut off";
    let path = |file: &std::path::Path| file.to_string_lossy().into_owned();
    // (Its box says each file it carries, and where it keeps it: #5557.)
    let message = json!({
        "type": "user", "id": "msg_a", "time": { "created": NOW - 3_600_000.0 }, "text": words,
        "metadata": { "kuvo": { "parts": { "words": words, "paths": [path(&shot), path(&gone)] } } },
        "attachments": [
            { "name": "shot.png", "kind": "picture", "path": path(&shot), "uri": kuvo_box::pictures::file_uri(&path(&shot)), "written": { "start": 0, "end": 10 } },
            { "name": "gone.log", "kind": "text", "path": path(&gone), "uri": null, "written": { "start": 11, "end": 21 } },
        ],
    });
    let (_, composer, cx) = open(cx, StandIn::at(Replies::Never, NOW), &[message]);

    press(cx, "up");
    assert_eq!(text(&composer, cx), words);
    assert_eq!(composer.read_with(cx, |composer, _| composer.attached().to_vec()), vec![shot.clone()], "the picture back; the file that's gone isn't");
    let note = composer.read_with(cx, |composer, _| composer.note().map(|note| note.text.to_string()));
    assert_eq!(note.as_deref(), Some("“gone.log” couldn’t come back with it: attach it again to send it."), "the one that's gone said, by name");

    press(cx, "down");
    assert_eq!(text(&composer, cx), "");
    assert!(composer.read_with(cx, |composer, _| composer.attached().is_empty()), "the draft had none");
}

#[gpui::test]
fn yours_waiting_in_the_queue_come_first_newest_first(cx: &mut TestAppContext) {
    let (view, composer, cx) = open(cx, StandIn::at(Replies::Never, NOW), &[yours("msg_a", 10.0, "Make the second one spicier.")]);
    let item = |id: &str, words: &str, from: Option<&str>| json!({ "id": id, "words": words, "files": [], "from": from, "on": "engine", "delivery": "queue", "shownIn": "composer", "held": false });
    let queue: Queue = serde_json::from_value(json!({ "paused": false, "bar": { "idle": {}, "running": {} }, "held": [], "items": [
        item("msg_q1", "Then a dessert.", None),
        item("msg_q2", "Then a drink to go with it.", None),
        item("msg_letter", "A note from another agent.", Some("ses_other")),
    ] }))
    .unwrap();
    view.update(cx, |view, cx| view.take_queue(queue, cx));
    cx.run_until_parked();

    press(cx, "up");
    assert_eq!(text(&composer, cx), "Then a drink to go with it.", "the newest waiting first");
    press(cx, "up");
    assert_eq!(text(&composer, cx), "Then a dessert.");
    press(cx, "up");
    assert_eq!(text(&composer, cx), "Make the second one spicier.", "then those sent, never another agent's letter");
}

/// What a send says it carries: each file's name.
fn sends(stand_in: &StandIn) -> Vec<Value> {
    stand_in.seen_at("POST", "kuvo/sessions/ses_recipes/send").into_iter().filter_map(|seen| seen.body).collect()
}

#[gpui::test]
fn up_then_return_at_once_sends_the_message_with_its_picture(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let shot = folder.path().join("shot.png");
    std::fs::write(&shot, b"a picture").unwrap();
    let words = "[shot.png] the button is cut off";
    let path = shot.to_string_lossy().into_owned();
    let message = json!({
        "type": "user", "id": "msg_a", "time": { "created": NOW - 3_600_000.0 }, "text": words,
        "metadata": { "kuvo": { "parts": { "words": words, "paths": [path] } } },
        "attachments": [{ "name": "shot.png", "kind": "picture", "path": path, "uri": kuvo_box::pictures::file_uri(&path), "written": { "start": 0, "end": 10 } }],
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, composer, cx) = open(cx, stand_in.clone(), &[message]);

    // (Both keys before the picture is read back: Return waits for it.)
    press(cx, "up enter");
    let sent = sends(&stand_in);
    assert_eq!(sent.len(), 1, "sent once: {sent:?}");
    assert_eq!(sent[0]["words"], words);
    let names: Vec<&str> = sent[0]["files"].as_array().map(|files| files.iter().filter_map(|file| file["name"].as_str()).collect()).unwrap_or_default();
    assert_eq!(names, ["shot.png"], "with its picture");
    assert!(composer.read_with(cx, |composer, _| composer.attached().is_empty()), "nothing left over for the next message");
}

#[gpui::test]
fn a_saved_ampersand_mention_still_has_its_chip(cx: &mut TestAppContext) {
    let words = "Ask &Mira";
    let message = json!({
        "type": "user", "id": "msg_old", "time": { "created": NOW - 3_600_000.0 }, "text": words,
        "metadata": { "kuvo": { "parts": { "words": words, "agents": [{ "name": "Mira", "session": "ses_mira" }] } } },
    });
    let (_, _, cx) = open(cx, StandIn::at(Replies::Never, NOW), &[message]);
    assert!(cx.debug_bounds("named-msg_old-ses_mira").is_some());
}

#[gpui::test]
fn a_brought_back_message_names_the_agents_it_named(cx: &mut TestAppContext) {
    let words = "@Mira check the build";
    let message = json!({
        "type": "user", "id": "msg_a", "time": { "created": NOW - 3_600_000.0 }, "text": words,
        "metadata": { "kuvo": { "parts": { "words": words, "agents": [{ "name": "Mira", "session": "ses_mira" }] } } },
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, _, cx) = open(cx, stand_in.clone(), &[message]);
    press(cx, "up");
    press(cx, "enter");
    let sent = sends(&stand_in);
    assert_eq!(sent.len(), 1, "sent once: {sent:?}");
    assert_eq!((sent[0]["words"].clone(), sent[0]["named"].clone()), (json!(words), json!(["ses_mira"])), "Mira's session named, as it was");
}

#[gpui::test]
fn sending_a_brought_back_message_puts_your_draft_back_after_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, composer, cx) = open(cx, stand_in.clone(), &[yours("msg_a", 10.0, "Make the second one spicier.")]);
    cx.simulate_input("a shopping li");
    cx.run_until_parked();
    press(cx, "up");
    press(cx, "enter");
    assert_eq!(sends(&stand_in).iter().map(|body| body["words"].clone()).collect::<Vec<_>>(), [json!("Make the second one spicier.")]);
    assert_eq!(text(&composer, cx), "a shopping li", "what you were writing, back");
    assert!(!composer.read_with(cx, |composer, _| composer.recalling()));
}

#[gpui::test]
fn changes_to_a_brought_back_message_stay_with_it_while_you_step(cx: &mut TestAppContext) {
    let (_, composer, cx) = open(cx, StandIn::at(Replies::Never, NOW), &[yours("msg_a", 10.0, "Make the second one spicier.")]);
    press(cx, "up");
    cx.simulate_input("Much ");
    cx.run_until_parked();
    press(cx, "up");
    assert_eq!(text(&composer, cx), FIRST);
    press(cx, "down");
    assert_eq!(text(&composer, cx), "Much Make the second one spicier.", "changed, as you left it");
}

#[gpui::test]
fn in_one_long_wrapped_line_up_moves_the_caret_from_its_last_row_first(cx: &mut TestAppContext) {
    let (_, composer, cx) = open(cx, StandIn::at(Replies::Never, NOW), &[yours("msg_a", 10.0, "Make the second one spicier.")]);
    let long = "the dinner should be ready by seven and the dessert can wait until later ".repeat(8);
    cx.simulate_input(&long);
    cx.run_until_parked();
    press(cx, "up");
    let (words, caret) = written(&composer, cx);
    assert_eq!(words, long, "from its last row, the caret goes up a row: the draft stays");
    assert!(caret > 0 && caret < long.len(), "the caret a row up: {caret}");
}

#[gpui::test]
fn a_queued_message_comes_back_with_its_file_and_is_listed_once(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let notes = folder.path().join("notes.md");
    std::fs::write(&notes, "# notes\n").unwrap();
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (view, composer, cx) = open(cx, stand_in.clone(), &[]);
    let uri = kuvo_box::pictures::file_uri(&notes.to_string_lossy());
    let words = "[notes.md] follow these";
    let queue: Queue = serde_json::from_value(json!({ "paused": false, "bar": { "idle": {}, "running": {} }, "held": [], "items": [
        { "id": "msg_q", "words": words, "files": ["notes.md"], "from": null, "on": "engine", "delivery": "steer", "shownIn": "conversation", "held": false, "attached": [{ "uri": uri, "name": "notes.md" }] },
    ] }))
    .unwrap();
    let recall = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        press(cx, "up");
        assert_eq!(text(&composer, cx), words);
        assert_eq!(composer.read_with(cx, |composer, _| composer.attached().to_vec()), [notes.clone()], "with its file");
        press(cx, "up");
        assert_eq!(text(&composer, cx), FIRST, "listed once: next, the one before it");
        press(cx, "escape");
    };
    view.update(cx, |view, cx| view.take_queue(queue.clone(), cx));
    recall(cx);

    // Once delivered, the conversation carries the file even if the queue is behind.
    let mut message = yours("msg_q", 10.0, words);
    message["attachments"] = json!([{ "name": "notes.md", "kind": "markdown", "path": notes, "uri": uri, "written": { "start": 0, "end": 10 } }]);
    stand_in.add_message("ses_recipes", message);
    let conversation = kuvo::conversation::read_now(&BoxClient::new(stand_in), "ses_recipes").unwrap();
    view.update(cx, |view, cx| {
        view.take(kuvo_box::ConversationUpdate::Conversation(conversation), cx);
        view.take_queue(queue, cx);
    });
    recall(cx);
}

#[gpui::test]
fn a_message_that_couldnt_go_taken_back_to_edit_while_recalling_keeps_its_words(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.refuse_sends("It can't take messages now.");
    let (_, composer, cx) = open(cx, stand_in, &[]);
    cx.simulate_input("Add a salad");
    press(cx, "enter");
    let id = composer.read_with(cx, |composer, _| composer.outgoing().first().map(|outgoing| outgoing.id.clone())).expect("it stays, Not sent");

    press(cx, "up");
    assert!(composer.read_with(cx, |composer, _| composer.recalling()));
    composer.update(cx, |composer, cx| composer.edit_unsent(&id, cx));
    cx.run_until_parked();
    assert_eq!(text(&composer, cx), "Add a salad", "its words back, in place of the one brought back");
    press(cx, "escape");
    assert_eq!(text(&composer, cx), "Add a salad", "and kept");
}

/// One of yours that carried `shot.png` on its box's disk, and `gone.log`, which is gone now.
fn with_a_lost_file(folder: &std::path::Path) -> Value {
    let shot = folder.join("shot.png");
    std::fs::write(&shot, b"a picture").unwrap();
    let (shot, gone) = (shot.to_string_lossy().into_owned(), folder.join("gone.log").to_string_lossy().into_owned());
    let words = "[shot.png] [gone.log] the button is cut off";
    json!({
        "type": "user", "id": "msg_a", "time": { "created": NOW - 3_600_000.0 }, "text": words,
        "metadata": { "kuvo": { "parts": { "words": words, "paths": [shot, gone] } } },
        "attachments": [
            { "name": "shot.png", "kind": "picture", "path": shot, "uri": kuvo_box::pictures::file_uri(&shot), "written": { "start": 0, "end": 10 } },
            { "name": "gone.log", "kind": "text", "path": gone, "uri": null, "written": { "start": 11, "end": 21 } },
        ],
    })
}

#[gpui::test]
fn return_waiting_for_files_that_cant_come_back_sends_nothing_and_says_so(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, composer, cx) = open(cx, stand_in.clone(), &[with_a_lost_file(folder.path())]);
    press(cx, "up enter");
    assert!(sends(&stand_in).is_empty(), "not sent without its file");
    assert_eq!(text(&composer, cx), "[shot.png] [gone.log] the button is cut off", "it stays to send");
    let note = composer.read_with(cx, |composer, _| composer.note().map(|note| note.text.to_string()));
    assert_eq!(note.as_deref(), Some("“gone.log” couldn’t come back with it: attach it again to send it."));
}

#[gpui::test]
fn writing_on_cancels_a_send_waiting_for_its_files(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let shot = folder.path().join("shot.png");
    std::fs::write(&shot, b"a picture").unwrap();
    let path = shot.to_string_lossy().into_owned();
    let words = "[shot.png] the button is cut off";
    let message = json!({
        "type": "user", "id": "msg_a", "time": { "created": NOW - 3_600_000.0 }, "text": words,
        "metadata": { "kuvo": { "parts": { "words": words, "paths": [path] } } },
        "attachments": [{ "name": "shot.png", "kind": "picture", "path": path, "uri": kuvo_box::pictures::file_uri(&path), "written": { "start": 0, "end": 10 } }],
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, composer, cx) = open(cx, stand_in.clone(), &[message]);
    // (Return, then more written before the picture is back: the words aren't sent half done.)
    press(cx, "up enter x");
    assert!(sends(&stand_in).is_empty(), "nothing sent");
    assert_eq!(composer.read_with(cx, |composer, _| composer.attached().to_vec()), vec![shot], "its picture back");
}

#[gpui::test]
fn a_file_carried_inside_the_message_comes_back(cx: &mut TestAppContext) {
    let pasted = tempfile::tempdir().unwrap();
    use base64::Engine as _;
    let words = "[notes.txt] go through these";
    let message = json!({
        "type": "user", "id": "msg_a", "time": { "created": NOW - 3_600_000.0 }, "text": words,
        "files": [{ "mime": "text/plain", "name": "notes.txt", "url": format!("data:text/plain;base64,{}", base64::engine::general_purpose::STANDARD.encode(b"buy basil")) }],
        "metadata": { "kuvo": { "parts": { "words": words } } },
        "attachments": [{ "name": "notes.txt", "kind": "text", "file": 0, "uri": null, "written": { "start": 0, "end": 11 } }],
    });
    let (_, composer, cx) = open(cx, StandIn::at(Replies::Never, NOW), &[message]);
    cx.update(|_, cx| cx.set_global(kuvo::pasted::PastedFolder(pasted.path().to_path_buf())));
    press(cx, "up");
    let attached = composer.read_with(cx, |composer, _| composer.attached().to_vec());
    assert_eq!(attached.len(), 1, "its file back: {attached:?}");
    assert_eq!(std::fs::read(&attached[0]).unwrap(), b"buy basil", "with what it held");
    assert!(attached[0].starts_with(pasted.path()), "a copy in the app's own folder");
}

// MARK: By the addresses its box gives (#5597)

/// Its box says where each file it carries is opened (`uri`): one it keeps on its disk by that
/// address, which is where it's read from (not where the message's path said it was); one carried
/// inside the message by none, its own file holding its bytes (here as a coding agent's row keeps
/// one: `data` with its type). The tests above are a box from before, which says no `uri`: each is
/// found by its `path` or its `file`, as then.
#[gpui::test]
fn a_brought_back_message_takes_its_files_by_the_addresses_its_box_gives(cx: &mut TestAppContext) {
    use base64::Engine as _;
    let folder = tempfile::tempdir().unwrap();
    let pasted = tempfile::tempdir().unwrap();
    let kept = folder.path().join("attachments/ses_recipes/shot.png");
    std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
    std::fs::write(&kept, b"a picture").unwrap();
    let address = kuvo_box::pictures::file_uri(&kept.to_string_lossy());
    let moved = folder.path().join("Desktop/shot.png").to_string_lossy().into_owned();
    let words = "[shot.png] [notes.txt] the button is cut off";
    let message = json!({
        "type": "user", "id": "msg_a", "time": { "created": NOW - 3_600_000.0 }, "text": words,
        "files": [{ "mime": "text/plain", "name": "notes.txt", "data": base64::engine::general_purpose::STANDARD.encode(b"buy basil"), "source": { "type": "inline" } }],
        "metadata": { "kuvo": { "parts": { "words": words, "paths": [moved] } } },
        "attachments": [
            { "name": "shot.png", "kind": "picture", "path": moved, "uri": address, "written": { "start": 0, "end": 10 } },
            { "name": "notes.txt", "kind": "text", "file": 0, "uri": null, "written": { "start": 11, "end": 22 } },
        ],
    });
    let (_, composer, cx) = open(cx, StandIn::at(Replies::Never, NOW), &[message]);
    cx.update(|_, cx| cx.set_global(kuvo::pasted::PastedFolder(pasted.path().to_path_buf())));

    press(cx, "up");
    assert_eq!(text(&composer, cx), words);
    let attached = composer.read_with(cx, |composer, _| composer.attached().to_vec());
    assert_eq!(attached.len(), 2, "both back: {attached:?}");
    assert_eq!(attached[0], kept, "the picture from where its box keeps it");
    assert_eq!(std::fs::read(&attached[1]).unwrap(), b"buy basil", "the file from the message's own bytes");
    let note = composer.read_with(cx, |composer, _| composer.note().map(|note| note.text.to_string()));
    assert_eq!(note, None, "nothing left behind");
}

/// From a box that says where it keeps each file: one it keeps nowhere (gone since, here) has no
/// address, and is said by name as one that couldn't come back; Return doesn't send without it,
/// as with a box from before (`return_waiting_for_files_that_cant_come_back_sends_nothing_and_says_so`).
#[gpui::test]
fn a_file_its_box_keeps_nowhere_is_said_and_isnt_sent_without(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let shot = folder.path().join("shot.png");
    std::fs::write(&shot, b"a picture").unwrap();
    let (path, gone) = (shot.to_string_lossy().into_owned(), folder.path().join("gone.log").to_string_lossy().into_owned());
    let words = "[shot.png] [gone.log] the button is cut off";
    let message = json!({
        "type": "user", "id": "msg_a", "time": { "created": NOW - 3_600_000.0 }, "text": words,
        "metadata": { "kuvo": { "parts": { "words": words, "paths": [path, gone] } } },
        "attachments": [
            { "name": "shot.png", "kind": "picture", "path": path, "uri": kuvo_box::pictures::file_uri(&path), "written": { "start": 0, "end": 10 } },
            { "name": "gone.log", "kind": "text", "path": gone, "uri": null, "written": { "start": 11, "end": 21 } },
        ],
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, composer, cx) = open(cx, stand_in.clone(), &[message]);
    press(cx, "up enter");
    assert!(sends(&stand_in).is_empty(), "not sent without its file");
    assert_eq!(text(&composer, cx), words, "it stays to send");
    assert_eq!(composer.read_with(cx, |composer, _| composer.attached().to_vec()), vec![shot], "the picture back");
    let note = composer.read_with(cx, |composer, _| composer.note().map(|note| note.text.to_string()));
    assert_eq!(note.as_deref(), Some("“gone.log” couldn’t come back with it: attach it again to send it."));
}

// MARK: Past the oldest read (#838)

fn live_history(cx: &mut TestAppContext) -> (Entity<kuvo::conversation::ConversationView>, StandIn, &mut VisualTestContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, true, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(800.)));
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session("ses_lighthouse", window, cx));
    until_told(cx, &workspace, |cx| workspace.read_with(cx, |workspace, _| workspace.conversation().is_some()));
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    until_told(cx, &view, |cx| view.read_with(cx, |view, _| !view.entries().is_empty()));
    let composer = view.read_with(cx, |view, _| view.composer().clone());
    let field = composer.read_with(cx, |composer, _| composer.field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    cx.run_until_parked();
    (view, stand_in, cx)
}

/// ↑ past the oldest of yours the conversation has read asks its box for the page before, as
/// scrolling back to the top does, and goes on into it once it's here. Followed live, as the app
/// follows it.
#[gpui::test]
fn up_past_the_oldest_read_asks_for_the_page_before_and_goes_on_into_it(cx: &mut TestAppContext) {
    let (view, stand_in, cx) = live_history(cx);
    let composer = view.read_with(cx, |view, _| view.composer().clone());
    let earlier = || stand_in.seen_at("GET", "api/session/ses_lighthouse/message").into_iter().filter(|seen| seen.path.contains("cursor=")).count();
    assert_eq!(earlier(), 0, "its newest page only, so far");
    let read = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.entries().iter().any(|entry| entry.key() == "msg_h036a"));
    assert!(!read(cx), "the one before the oldest read isn't");

    // Back through those read, to the oldest of them: nothing asked for yet.
    let mut steps = 0;
    while text(&composer, cx) != "Look at the fonts next (pass 7)." {
        press(cx, "up");
        steps += 1;
        assert!(steps <= 40, "the oldest read, msg_h037a, not reached: {}", text(&composer, cx));
    }
    assert_eq!(earlier(), 0, "not asked for before it's needed");
    // One more: the page before is asked for, once; once it's here, ↑ goes on into it.
    press(cx, "up");
    until_told(cx, &view, read);
    assert_eq!(earlier(), 1, "the page before, asked for once");
    press(cx, "up");
    assert_eq!(text(&composer, cx), "Look at the images next (pass 7).", "the newest of the page before");
}

/// Until `done`, waking as `entity` says it changed: what the live follow hands on. A guard, not a
/// clock the test leans on: a follow that never hands anything on ends the run, saying so, rather
/// than leaving it hanging unseen.
fn until_told<T: 'static>(cx: &mut VisualTestContext, entity: &Entity<T>, done: impl Fn(&mut VisualTestContext) -> bool) {
    use futures::StreamExt as _;
    let mut told = cx.notifications(entity);
    let (finished, guard) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        if guard.recv_timeout(std::time::Duration::from_secs(60)) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            eprintln!("the live follow handed nothing on for a minute: the test stops here");
            std::process::exit(101);
        }
    });
    let _finished = finished;
    loop {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        cx.foreground_executor().block_test(told.next());
    }
}

#[gpui::test]
fn selection_find_reaches_the_oldest_message_without_reading_every_page(cx: &mut TestAppContext) {
    let (view, stand_in, cx) = live_history(cx);
    let asked = |what: &str| stand_in.seen_at("GET", "api/session/ses_lighthouse/message").into_iter().filter(|seen| seen.path.contains(what)).count();
    let read = |cx: &mut VisualTestContext, key: &str| view.read_with(cx, |view, _| view.entries().iter().any(|entry| entry.key() == key));
    assert!(!read(cx, "msg_h036a"), "the one before the oldest read isn't");
    cx.simulate_keystrokes("cmd-f i m a g e s");
    assert!(cx.debug_bounds("conversation-find").is_some());
    until_told(cx, &view, |cx| cx.debug_bounds("find-24-of-24").is_some());
    // From the newest on round to the oldest.
    cx.simulate_keystrokes("shift-enter");
    until_told(cx, &view, |cx| cx.debug_bounds("find-1-of-24").is_some() && read(cx, "msg_h000a"));
    assert!(view.read_with(cx, |view, _| view.selection().point_for(&kuvo_ui::selection::UnitId::new("msg_h000a", &[0]), 12).is_some()));
    assert_eq!(asked("around="), 1, "read round it");
}
