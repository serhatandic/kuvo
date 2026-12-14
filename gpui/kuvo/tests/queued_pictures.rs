//! A message of yours handed to the agent's next step that this app didn't send (sent from the
//! queue, from another device, or before the app was opened again) is drawn from its box's queue
//! row, #5155: its pictures show as pictures, as one sent from here does, where its box says where
//! they are (`attached`); not as file names. Against the stand-in box; the queue as its follow
//! hands it over.

use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
use kuvo::conversation::ConversationView;
use kuvo::entries::Entry;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_box::attachments::How;
use kuvo_box::queue::Queue;
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.0;

fn open(cx: &mut TestAppContext) -> (Entity<ConversationView>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(StandIn::at(Replies::Never, NOW));
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(800.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.open_read_at_once("ses_signup", window, cx);
    });
    cx.run_until_parked();
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    (view, cx)
}

/// The conversation's queue with one message of yours handed to the agent's next step, as its box
/// lists it.
fn handed(item: serde_json::Value, view: &Entity<ConversationView>, cx: &mut VisualTestContext) {
    let queue: Queue = serde_json::from_value(json!({ "paused": false, "bar": { "idle": {}, "running": {} }, "held": [], "items": [item] })).unwrap();
    view.update(cx, |view, cx| view.take_queue(queue, cx));
    cx.run_until_parked();
}

/// What the conversation draws of it: its pictures' names, and its files in order, each by its
/// name and whether it's drawn as a picture.
fn drawn(view: &Entity<ConversationView>, cx: &mut VisualTestContext) -> (Vec<String>, Vec<(String, bool)>) {
    view.read_with(cx, |view, _| {
        view.entries().iter().find_map(|entry| match entry {
            Entry::Outgoing { id, pictures, files, .. } if id == "msg_handed" => Some((pictures.iter().filter_map(|picture| picture.name.clone()).collect(), files.iter().map(|file| (file.name.clone(), matches!(file.how, How::Picture(_)))).collect())),
            _ => None,
        })
    }).expect("drawn in the conversation, for the agent's next step")
}

#[gpui::test]
fn a_handed_messages_pictures_show_as_pictures_not_as_names(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let picture = "Pasted Image 2026-11-29 at 10.28.42.png";
    handed(json!({
        "id": "msg_handed", "words": "[Image 1] scrolling over the composer scrolls the chat; notes in notes.md",
        "files": [picture, "notes.md"], "from": null, "on": "engine", "delivery": "steer", "held": false,
        "shownIn": "conversation",
        "attachments": [
            { "name": picture, "kind": "picture", "kindLabel": "PNG", "file": 0 },
            { "name": "notes.md", "kind": "markdown", "kindLabel": "Markdown", "file": 1 },
        ],
        "attached": [
            { "uri": "file:///box/attachments/ses_signup/Pasted%20Image%202026-11-29%20at%2010.28.42.png", "name": picture },
            { "uri": "file:///box/attachments/ses_signup/notes.md", "name": "notes.md" },
        ],
    }), &view, cx);
    assert_eq!(drawn(&view, cx), (vec![picture.to_owned()], vec![(picture.to_owned(), true), ("notes.md".to_owned(), false)]), "the picture as a picture; the other file by name");
}
