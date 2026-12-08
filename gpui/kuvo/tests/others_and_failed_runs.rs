//! Two ways a conversation said the wrong thing (#5631), as someone reads it: another agent's
//! message waiting for the agent's next step was drawn as if you wrote it, with no sender; and
//! failed steps of one kind, one after another, were a row each. Now the first is drawn as every
//! message from another agent is ("From Mira"), and the second as one row, as its box puts them
//! together, that opens to each step by a click through the window. Against the stand-in box.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::entries::Entry;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_box::messages::Message;
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.0;

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1080.), px(1400.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.open_read_at_once("ses_dark", window, cx);
    });
    cx.run_until_parked();
    (workspace, cx)
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

#[gpui::test]
fn another_agents_message_for_the_next_step_is_drawn_from_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.add_message("ses_dark", json!({ "type": "user", "id": "u1", "time": { "created": NOW - 60_000.0 }, "text": "Check the toggle." }));
    stand_in.set_queue("ses_dark", vec![json!({ "id": "msg_mira", "words": "Leave the toggle's markup to me.", "files": [], "from": "Mira",
        "fromSession": "ses_signup", "on": "engine", "delivery": "steer", "held": false, "shownIn": "conversation" })]);
    let (workspace, cx) = open(cx, stand_in);
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let drawn: Vec<(String, Option<String>)> = view.read_with(cx, |view, _| view.entries().iter().filter_map(|entry| match entry {
        Entry::Message(message) => match &**message {
            Message::User(user) if user.id == "msg_mira" => Some(("message".to_owned(), user.parts().mail.map(|mail| format!("{} {}", mail.name, mail.session)))),
            _ => None,
        },
        Entry::Outgoing { id, .. } if id == "msg_mira" => Some(("as yours".to_owned(), None)),
        _ => None,
    }).collect());
    assert_eq!(drawn, [("message".to_owned(), Some("Mira ses_signup".to_owned()))]);
}

#[gpui::test]
fn failed_reads_one_after_another_are_one_row_that_opens_to_each(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let failed = |n: usize| json!({ "type": "tool", "id": format!("t{n}"), "name": "read",
        "state": { "status": "error", "input": { "filePath": format!("/w/file{n}.ts") }, "error": { "type": "tool", "message": "Tool execution failed" } },
        "failure": { "line": "Read 1 file · failed", "reason": "failed", "error": "Tool execution failed" } });
    let mut content = vec![json!({ "type": "text", "text": "Reading." })];
    content.extend((1..=6).map(failed));
    content.push(json!({ "type": "text", "text": "None could be read." }));
    stand_in.add_message("ses_dark", json!({ "type": "user", "id": "u1", "time": { "created": NOW - 60_000.0 }, "text": "Read them." }));
    // (As its box groups them: the six reads one group, and one run of failed reads in it.)
    stand_in.add_message("ses_dark", json!({ "type": "assistant", "id": "a1", "time": { "created": NOW - 59_000.0, "completed": NOW - 50_000.0 }, "agent": "build", "finish": "stop",
        "metadata": { "kuvo": { "stepGroups": [{ "key": "a1#1", "parts": [1, 2, 3, 4, 5, 6], "line": "Read 6 files", "done": "Read 6 files",
            "failed": [{ "key": "a1#1", "line": "Read 6 files", "parts": [1, 2, 3, 4, 5, 6] }] }] } },
        "content": content }));
    let (_workspace, cx) = open(cx, stand_in);
    assert!(bounds(cx, "failed-a1#1").is_some(), "the run is one row");
    let each = |cx: &mut VisualTestContext| (1..=6).filter(|n| bounds(cx, &format!("tool-a1:{n}")).is_some()).count();
    assert_eq!(each(cx), 0, "no read has a row of its own while the run is closed");
    let at = bounds(cx, "failed-a1#1").unwrap();
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
    assert_eq!(each(cx), 6, "opened, it shows each read");
}
