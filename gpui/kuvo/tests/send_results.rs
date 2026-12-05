//! A message an agent sent, as its box says it went (`sendResult`, #5050), in a conversation
//! against the stand-in box: one refused before anything was sent (the agent got the call wrong)
//! is no warning, folded among its steps it isn't shown, and shown whole it's one quiet step line
//! with nothing to open to (never the tool's raw reply); red "Not delivered" is only for one sent
//! that didn't arrive. Clicks go through the window.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;
const RAW: &str = "Say what to write (text).\n\nInput schema: {\"type\":\"object\",\"properties\":{\"to\":{\"type\":\"string\"},\"text\":{\"type\":\"string\"}}}";

fn assistant(id: &str, at: f64, content: Value) -> Value {
    json!({ "type": "assistant", "id": id, "time": { "created": at, "completed": at + 1_000.0 }, "agent": "build", "finish": "stop", "content": content })
}

fn send(id: &str, outcome: &str, target: &str, words: &str, input: Value) -> Value {
    json!({ "type": "tool", "id": id, "name": "kuvo-browser_send_message", "title": "Sent a message",
        "sendResult": { "outcome": outcome, "target": target, "words": words },
        "state": { "status": "error", "input": input, "error": if outcome == "refused" { RAW } else { words } } })
}

/// A conversation where the agent read a file and sent with the wrong field (refused), tried
/// again and got it through, and later sent one that wasn't delivered.
fn stage() -> StandIn {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_facts("ses_dark", |facts| facts["title"] = json!("Foreman"));
    stand_in.add_message("ses_dark", json!({ "type": "user", "id": "u1", "time": { "created": NOW - 60_000.0 }, "text": "Tell the Rust box to ship." }));
    stand_in.add_message("ses_dark", assistant("a_try", NOW - 59_000.0, json!([
        { "type": "tool", "id": "t0", "name": "read", "state": { "status": "completed", "input": { "filePath": "/p/plan.md" }, "content": [{ "type": "text", "text": "plan" }] } },
        { "type": "tool", "id": "t0b", "name": "shell", "state": { "status": "completed", "input": { "command": "git status" }, "content": [{ "type": "text", "text": "clean" }] } },
        send("t1", "refused", "Rust box 4.8", "It had no text.", json!({ "to": "Rust box 4.8", "message": "Ship it." })),
        { "type": "tool", "id": "t2", "name": "kuvo-browser_send_message", "title": "Sent a message", "sendResult": { "outcome": "sent", "target": "Rust box 4.8", "words": "Sent." },
          "state": { "status": "completed", "input": { "to": "Rust box 4.8", "text": "Ship it." }, "content": [{ "type": "text", "text": "Sent to Rust box 4.8." }] } },
    ])));
    stand_in.add_message("ses_dark", assistant("a_fail", NOW - 40_000.0, json!([
        send("t3", "failed", "Build runner", "It wasn't delivered.", json!({ "to": "ses_build", "text": "Run the notarized build." })),
    ])));
    stand_in.add_message("ses_dark", assistant("a_twice", NOW - 30_000.0, json!([
        send("t4", "refused", "Rust box 4.8", "It had no text.", json!({ "to": "Rust box 4.8", "message": "Ship it." })),
        send("t5", "refused", "Rust box 4.8", "It had no text.", json!({ "to": "Rust box 4.8", "body": "Ship it." })),
    ])));
    stand_in.add_message("ses_dark", json!({ "type": "idle", "id": "i1", "time": { "created": NOW - 29_000.0 }, "outcome": "succeeded" }));
    stand_in
}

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

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't shown"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

#[gpui::test]
fn a_refused_send_is_quiet_and_only_one_not_delivered_is_red(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, stage());
    // The refused one: no message line and no warning; folded among its steps, not shown.
    assert!(bounds(cx, "letter-a_try#2-0").is_none(), "no message line for what wasn't sent");
    assert!(bounds(cx, "group-a_try").is_some(), "its steps folded to their line");
    assert!(bounds(cx, "tool-a_try:2").is_none(), "no warning while folded");
    // The retry that got through: its line, no warning.
    assert!(bounds(cx, "letter-a_try#3-0").is_some());
    assert!(bounds(cx, "letter-a_try#3-0-error-icon").is_none());
    // Shown whole: the refused one is one step line, with nothing under it or to open.
    click(cx, "group-a_try");
    let line = bounds(cx, "tool-a_try:2").expect("the refused send, among its steps");
    let read = bounds(cx, "tool-a_try:0").expect("the step before it");
    assert_eq!(line.size.height, read.size.height, "one line, as a step");
    let whole = bounds(cx, "entry-a_try").expect("its steps").size.height;
    click(cx, "tool-a_try:2");
    assert!(bounds(cx, "step-error").is_none(), "no error under it: never the tool's raw reply");
    assert_eq!(bounds(cx, "entry-a_try").unwrap().size.height, whole, "nothing opens under it");
    // Sent and not delivered: red "Not delivered", the only one.
    assert!(bounds(cx, "letter-a_fail-0-error-icon").is_some(), "Not delivered");
    // Two refused in a row, nothing else: each its quiet line, never summed up as sent.
    assert!(bounds(cx, "group-a_twice").is_none(), "not folded to a line that says they were sent");
    assert!(bounds(cx, "tool-a_twice:0").is_some() && bounds(cx, "tool-a_twice:1").is_some());
    assert!(bounds(cx, "letter-a_twice-0").is_none() && bounds(cx, "letter-a_twice#1-0").is_none());
}

/// A send its box couldn't confirm (#5347, `sendResult.unconfirmed`, even on a step that
/// completed): folded, it's its line as any message sent; shown whole, its box's words sit under
/// its text, one quiet line, never "Not delivered" (the words themselves: `entries`' own test).
/// One its box confirmed has nothing under it.
#[gpui::test]
fn an_unconfirmed_send_says_so_quietly_once_shown_whole(cx: &mut TestAppContext) {
    let stand_in = stage();
    let mut unsure = send("t6", "sent", "Mira", "Its delivery couldn't be confirmed.", json!({ "to": "ses_mira", "text": "Taking a look now." }));
    unsure["sendResult"]["unconfirmed"] = json!(true);
    unsure["state"] = json!({ "status": "completed", "input": { "to": "ses_mira", "text": "Taking a look now." }, "content": [{ "type": "text", "text": "Saved the message to Mira, but its delivery couldn't be confirmed." }] });
    stand_in.add_message("ses_dark", assistant("a_unsure", NOW - 20_000.0, json!([unsure])));
    let (_, cx) = open(cx, stand_in);
    let letter = "letter-a_unsure-0";
    assert!(bounds(cx, letter).is_some(), "its message line");
    assert!(bounds(cx, &format!("{letter}-note")).is_none(), "folded: only its line");
    assert!(bounds(cx, &format!("{letter}-error-icon")).is_none(), "no warning");
    click(cx, &format!("{letter}-line"));
    let said = bounds(cx, &format!("{letter}-said")).expect("shown whole");
    let note = bounds(cx, &format!("{letter}-note")).expect("its box's words under it");
    assert!(note.top() >= said.bottom(), "under its text: {note:?} {said:?}");
    assert!(note.size.height < px(24.), "one quiet line: {note:?}");
    assert!(bounds(cx, &format!("{letter}-error-icon")).is_none(), "never Not delivered");
    // One its box confirmed ("Sent."): nothing under it, shown whole too.
    click(cx, "letter-a_try#3-0-line");
    assert!(bounds(cx, "letter-a_try#3-0-said").is_some());
    assert!(bounds(cx, "letter-a_try#3-0-note").is_none(), "a confirmed send says nothing more");
}
