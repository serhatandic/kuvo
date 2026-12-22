//! Opening a finished turn's steps while reading further up: the count you press stays under the
//! pointer, so the same press closes them and the chat is as it was. Against the stand-in box;
//! clicks through the window.

use gpui::{Bounds, Entity, Modifiers, Pixels, Point, TestAppContext, VisualTestContext, px, size};
use kuvo::conversation::ConversationView;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;

fn said(id: &str, at: f64, text: String) -> Value {
    json!({ "type": "assistant", "id": id, "time": { "created": NOW - at, "completed": NOW - at + 1_000.0 }, "agent": "build", "finish": "stop", "content": [{ "type": "text", "text": text }] })
}

fn paragraphs(count: usize) -> String {
    (0..count).map(|n| format!("Paragraph {n} of what it found in the release notes.")).collect::<Vec<_>>().join("\n\n")
}

/// A turn of 18 commands and a reply `reply` paragraphs long, then another question and its answer.
fn open(reply: usize, cx: &mut TestAppContext) -> (Entity<ConversationView>, &mut VisualTestContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.add_message("ses_dark", json!({ "type": "user", "id": "ask", "time": { "created": NOW - 90_000.0 }, "text": "Check the release." }));
    for n in 0..18 {
        let at = NOW - 80_000.0 + n as f64;
        stand_in.add_message("ses_dark", json!({ "type": "assistant", "id": format!("did{n}"), "time": { "created": at, "completed": at }, "agent": "build", "finish": "tool-calls", "content": [
            { "type": "tool", "id": format!("t{n}"), "name": "shell", "state": { "status": "completed", "input": { "command": format!("make check-{n}") }, "content": [{ "type": "text", "text": "ok" }] } }
        ] }));
    }
    stand_in.add_message("ses_dark", said("reply", 50_000.0, paragraphs(reply)));
    stand_in.add_message("ses_dark", json!({ "type": "user", "id": "next", "time": { "created": NOW - 40_000.0 }, "text": "And the changelog?" }));
    stand_in.add_message("ses_dark", said("later", 30_000.0, paragraphs(12)));
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1080.), px(800.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.open_read_at_once("ses_dark", window, cx);
    });
    cx.run_until_parked();
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    view.update(cx, |view, cx| {
        view.list().scroll_by(px(-300.));
        cx.notify();
    });
    cx.run_until_parked();
    (view, cx)
}

fn count(cx: &mut VisualTestContext) -> Bounds<Pixels> {
    cx.debug_bounds("steps-did0").expect("the turn's count is drawn")
}

fn press(at: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_click(at, Modifiers::default());
    cx.run_until_parked();
}

fn opens_and_closes_in_place(reply: usize, cx: &mut TestAppContext) {
    let (view, cx) = open(reply, cx);
    let before = count(cx);
    let under = cx.debug_bounds("entry-next").unwrap();
    assert!(!view.read_with(cx, |view, _| view.list().is_following()));

    press(before.center(), cx);
    assert_eq!(count(cx).origin, before.origin, "the count stays under the pointer as its steps open");
    assert_eq!(cx.debug_bounds("entry-next").unwrap(), under, "and so does what's under it");

    // The pointer hasn't moved: the same press closes them.
    press(before.center(), cx);
    assert_eq!(count(cx).origin, before.origin);
    assert!(cx.debug_bounds("tool-did17:0").is_none(), "closed again");
}

#[gpui::test]
fn the_count_stays_under_the_pointer_as_its_steps_open_and_close(cx: &mut TestAppContext) {
    opens_and_closes_in_place(3, cx);
}

#[gpui::test]
fn it_stays_there_under_a_reply_taller_than_the_window(cx: &mut TestAppContext) {
    opens_and_closes_in_place(40, cx);
}
